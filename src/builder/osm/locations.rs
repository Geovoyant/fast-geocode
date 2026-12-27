use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use osmpbf::{Element, PrimitiveBlock};
use rayon::prelude::*;

use serde::{Deserialize, Serialize};

use crate::{
    builder::progress::{BuildStage, Progress},
    error::{Error, Result},
    extsort::{RunState, Scratch, Spill, Spool, SpoolFile},
    memory::{Budget, Reservation},
    util::codec::{get_i64, get_string, get_u64, put_i64, put_str, put_u64},
};

use super::{
    address::{collect_addr_tags_from_map, collect_clean_tags},
    buckets::{BucketFile, BucketState, BucketWriter, Item, items},
    checkpoint::{get_tags, put_tags, tags_bytes},
    pbf::for_each_block,
};

const ID_LIMIT: u64 = 1 << 36;
const NODE_BITS: u32 = 22;
const POSITION_BITS: u32 = 19;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Location {
    pub lat_e7: i32,
    pub lon_e7: i32,
}

impl Location {
    const MISSING: Self = Self {
        lat_e7: i32::MIN,
        lon_e7: i32::MIN,
    };

    pub(crate) fn lat(self) -> f64 {
        degrees(self.lat_e7)
    }

    pub(crate) fn lon(self) -> f64 {
        degrees(self.lon_e7)
    }
}

pub(crate) fn degrees(value: i32) -> f64 {
    1e-9 * (i64::from(value) * 100) as f64
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct NodeRef {
    position: u64,
    node: u64,
}

impl Item for NodeRef {
    const LABEL: &'static str = "node-refs";

    fn bucket(&self) -> u32 {
        (self.node >> NODE_BITS) as u32
    }

    fn put(&self, last: &Self, out: &mut Vec<u8>) {
        put_u64(out, self.position - last.position);
        put_i64(out, self.node.wrapping_sub(last.node) as i64);
    }

    fn get(last: &Self, input: &mut &[u8]) -> Result<Self> {
        Ok(Self {
            position: last.position.wrapping_add(get_u64(input)?),
            node: last.node.wrapping_add(get_i64(input)? as u64),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Located {
    position: u64,
    location: Location,
}

impl Item for Located {
    const LABEL: &'static str = "way-locations";

    fn bucket(&self) -> u32 {
        (self.position >> POSITION_BITS) as u32
    }

    fn put(&self, last: &Self, out: &mut Vec<u8>) {
        let (at, from) = (self.location, last.location);
        put_i64(out, self.position.wrapping_sub(last.position) as i64);
        put_i64(out, i64::from(at.lat_e7) - i64::from(from.lat_e7));
        put_i64(out, i64::from(at.lon_e7) - i64::from(from.lon_e7));
    }

    fn get(last: &Self, input: &mut &[u8]) -> Result<Self> {
        let position = last.position.wrapping_add(get_i64(input)? as u64);
        let mut moved = |from: i32| {
            Ok::<_, Error>(i32::try_from(
                i64::from(from).wrapping_add(get_i64(input)?),
            )?)
        };
        Ok(Self {
            position,
            location: Location {
                lat_e7: moved(last.location.lat_e7)?,
                lon_e7: moved(last.location.lon_e7)?,
            },
        })
    }
}

#[derive(Debug)]
pub(super) struct NodeRefs {
    writer: BucketWriter<NodeRef>,
    next: u64,
}

impl NodeRefs {
    pub(super) fn create(scratch: &Arc<Scratch>, memory: &Arc<Budget>, next: u64) -> Result<Self> {
        Ok(Self {
            writer: BucketWriter::create(scratch, memory)?,
            next,
        })
    }

    pub(super) fn next(&self) -> u64 {
        self.next
    }

    pub(super) fn push(&mut self, refs: &[i64]) -> Result<()> {
        for &id in refs {
            let node = node_id(id).ok_or_else(|| {
                Error::BadInput(format!(
                    "a way references node {id}, outside the node ids 0 to {ID_LIMIT} a build \
                     can hold; ids below 0 are edits never uploaded to OSM"
                ))
            })?;
            self.writer.push(NodeRef {
                position: self.next,
                node,
            })?;
            self.next += 1;
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<BucketFile<NodeRef>> {
        self.writer.finish()
    }
}

fn node_id(id: i64) -> Option<u64> {
    u64::try_from(id).ok().filter(|id| *id < ID_LIMIT)
}

#[derive(Debug, Default)]
struct Entrances {
    ids: Vec<i64>,
    kinds: Vec<u32>,
    values: Vec<String>,
    index: HashMap<String, u32>,
}

impl Entrances {
    fn push(&mut self, id: i64, kind: &str) {
        let kind = if let Some(kind) = self.index.get(kind) {
            *kind
        } else {
            let next = self.values.len() as u32;
            self.values.push(kind.to_string());
            self.index.insert(kind.to_string(), next);
            next
        };
        self.ids.push(id);
        self.kinds.push(kind);
    }

    fn get(&self, id: i64) -> Option<&str> {
        let at = self.ids.binary_search(&id).ok()?;
        Some(&self.values[self.kinds[at] as usize])
    }

    fn iter(&self) -> impl Iterator<Item = (i64, &str)> {
        self.ids
            .iter()
            .zip(&self.kinds)
            .map(|(id, kind)| (*id, self.values[*kind as usize].as_str()))
    }
}

#[derive(Debug, Default)]
struct NodeTags {
    ids: Vec<i64>,
    ends: Vec<usize>,
    bytes: Vec<u8>,
}

impl NodeTags {
    fn push(&mut self, id: i64, tags: &BTreeMap<String, String>) {
        put_tags(&mut self.bytes, tags);
        self.ids.push(id);
        self.ends.push(self.bytes.len());
    }

    fn shrink(&mut self) {
        self.ids.shrink_to_fit();
        self.ends.shrink_to_fit();
        self.bytes.shrink_to_fit();
    }

    fn at(&self, at: usize) -> Result<BTreeMap<String, String>> {
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        get_tags(&mut &self.bytes[start..self.ends[at]])
    }

    fn get(&self, id: i64) -> Result<Option<BTreeMap<String, String>>> {
        self.ids
            .binary_search(&id)
            .ok()
            .map(|at| self.at(at))
            .transpose()
    }

    fn resident_bytes(&self) -> usize {
        self.ids.len() * (size_of::<i64>() + size_of::<usize>()) + self.bytes.len()
    }
}

type Window = Arc<Mutex<Option<Arc<[Location]>>>>;

#[derive(Debug)]
pub(crate) struct Locations {
    located: BucketFile<Located>,
    windows: Mutex<VecDeque<(u32, Window)>>,
    kept_windows: usize,
    _memory: Reservation,
    tags: NodeTags,
    entrances: Entrances,
    saved: Option<Saved>,
}

#[derive(Debug)]
struct Saved {
    tags: SpoolFile<Tagged>,
    entrances: SpoolFile<EntranceNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocationsState {
    located: BucketState,
    tags: RunState,
    entrances: RunState,
}

impl LocationsState {
    pub(crate) fn files<'a>(&'a self, scratch: &'a Scratch) -> impl Iterator<Item = PathBuf> + 'a {
        std::iter::once(self.located.file(scratch))
            .chain(self.tags.files(scratch))
            .chain(self.entrances.files(scratch))
    }
}

#[derive(Debug)]
pub(crate) struct Tagged(i64, BTreeMap<String, String>);

impl Spill for Tagged {
    fn encode(&self, out: &mut Vec<u8>) {
        put_i64(out, self.0);
        put_tags(out, &self.1);
    }

    fn decode(input: &mut &[u8]) -> Result<Self> {
        Ok(Self(get_i64(input)?, get_tags(input)?))
    }

    fn resident_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + tags_bytes(&self.1)
    }
}

#[derive(Debug)]
pub(crate) struct EntranceNode(i64, String);

impl Spill for EntranceNode {
    fn encode(&self, out: &mut Vec<u8>) {
        put_i64(out, self.0);
        put_str(out, &self.1);
    }

    fn decode(input: &mut &[u8]) -> Result<Self> {
        Ok(Self(get_i64(input)?, get_string(input)?))
    }

    fn resident_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.1.len()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LoadStats {
    pub needed: u64,
    pub stored: u64,
    pub ref_bytes: u64,
    pub location_bytes: u64,
    pub tagged: u64,
    pub entrances: u64,
    pub read_bytes: u64,
}

impl Locations {
    fn new(
        located: BucketFile<Located>,
        mut tags: NodeTags,
        entrances: Entrances,
        memory: &Arc<Budget>,
    ) -> Self {
        let kept_windows = 2 * rayon::current_num_threads() + 2;
        let window_bytes = size_of::<Location>() << POSITION_BITS;
        let windows = located.buckets().count().min(kept_windows);
        tags.shrink();
        let bytes = windows * window_bytes + tags.resident_bytes();
        Self {
            located,
            windows: Mutex::default(),
            kept_windows,
            _memory: Reservation::forced(memory, bytes),
            tags,
            entrances,
            saved: None,
        }
    }

    pub(crate) fn save(&mut self, scratch: &Arc<Scratch>) -> Result<LocationsState> {
        if self.saved.is_none() {
            let mut tags = Spool::create(scratch, "node-tags")?;
            for (at, id) in self.tags.ids.iter().enumerate() {
                tags.write(&Tagged(*id, self.tags.at(at)?))?;
            }
            let mut entrances = Spool::create(scratch, "node-entrances")?;
            for (id, kind) in self.entrances.iter() {
                entrances.write(&EntranceNode(id, kind.to_string()))?;
            }
            self.saved = Some(Saved {
                tags: tags.finish()?,
                entrances: entrances.finish()?,
            });
        }
        let saved = self.saved.as_ref().expect("saved");
        Ok(LocationsState {
            located: self.located.state(),
            tags: saved.tags.state(),
            entrances: saved.entrances.state(),
        })
    }

    pub(crate) fn restore(
        scratch: &Arc<Scratch>,
        memory: &Arc<Budget>,
        state: &LocationsState,
    ) -> Result<Self> {
        let tags_file = SpoolFile::<Tagged>::restore(scratch, &state.tags)?;
        let mut tags = NodeTags::default();
        for tagged in tags_file.reader()? {
            let Tagged(id, values) = tagged?;
            tags.push(id, &values);
        }
        let entrances_file = SpoolFile::<EntranceNode>::restore(scratch, &state.entrances)?;
        let mut entrances = Entrances::default();
        for entrance in entrances_file.reader()? {
            let EntranceNode(id, kind) = entrance?;
            entrances.push(id, &kind);
        }
        let located = BucketFile::restore(scratch, &state.located)?;
        let mut locations = Self::new(located, tags, entrances, memory);
        locations.saved = Some(Saved {
            tags: tags_file,
            entrances: entrances_file,
        });
        Ok(locations)
    }

    fn window(&self, bucket: u32) -> Result<Arc<[Location]>> {
        let window = {
            let mut windows = self.windows.lock().expect("windows lock");
            let kept = windows.iter().position(|(kept, _)| *kept == bucket);
            let window = kept
                .and_then(|at| windows.remove(at))
                .map_or_else(Window::default, |(_, window)| window);
            windows.push_back((bucket, Arc::clone(&window)));
            if windows.len() > self.kept_windows {
                windows.pop_front();
            }
            window
        };
        let mut window = window.lock().expect("window lock");
        if let Some(window) = &*window {
            return Ok(Arc::clone(window));
        }
        let mut read =
            std::iter::repeat_n(Location::MISSING, 1 << POSITION_BITS).collect::<Arc<[Location]>>();
        let slots = Arc::get_mut(&mut read).expect("not shared yet");
        for block in self.located.bucket(bucket) {
            for located in items::<Located>(block) {
                let Located { position, location } = located?;
                slots[offset(position, POSITION_BITS)] = location;
            }
        }
        Ok(Arc::clone(window.insert(read)))
    }

    pub(crate) fn from(&self, position: u64) -> LocationReader<'_> {
        LocationReader {
            locations: self,
            position,
            window: None,
        }
    }

    pub(crate) fn entrance(&self, id: i64) -> Option<&str> {
        self.entrances.get(id)
    }

    pub(crate) fn tags(&self, id: i64) -> Result<Option<BTreeMap<String, String>>> {
        self.tags.get(id)
    }
}

pub(crate) struct LocationReader<'a> {
    locations: &'a Locations,
    position: u64,
    window: Option<(u32, Arc<[Location]>)>,
}

impl LocationReader<'_> {
    pub(crate) fn read(&mut self) -> Result<Option<Location>> {
        let bucket = (self.position >> POSITION_BITS) as u32;
        let at = offset(self.position, POSITION_BITS);
        self.position += 1;
        let window = match &mut self.window {
            Some((held, window)) if *held == bucket => window,
            held => &mut held.insert((bucket, self.locations.window(bucket)?)).1,
        };
        Ok(Some(window[at]).filter(|location| *location != Location::MISSING))
    }
}

fn offset(value: u64, bits: u32) -> usize {
    (value & ((1 << bits) - 1)) as usize
}

#[derive(Debug, Default)]
struct Found {
    nodes: Vec<(u64, Location)>,
    tags: Vec<(i64, BTreeMap<String, String>)>,
    entrances: Vec<(u64, String)>,
    first: Option<i64>,
    last: Option<i64>,
    unsorted: Option<(i64, i64)>,
}

fn find(block: &PrimitiveBlock, mut tag_ids: &[i64]) -> Found {
    let mut found = Found::default();
    let mut visit = |id: i64,
                     lat_e7: i32,
                     lon_e7: i32,
                     tags: &dyn Fn() -> BTreeMap<String, String>,
                     entrance: &dyn Fn() -> Option<String>| {
        if let Some(last) = found.last
            && id <= last
            && found.unsorted.is_none()
        {
            found.unsorted = Some((last, id));
        }
        if found.first.is_none() {
            found.first = Some(id);
            tag_ids = &tag_ids[tag_ids.partition_point(|tag_id| *tag_id < id)..];
        }
        found.last = Some(id);
        let Some(node) = node_id(id) else {
            return;
        };
        found.nodes.push((node, Location { lat_e7, lon_e7 }));
        if let Some(kind) = entrance() {
            found.entrances.push((node, kind));
        }
        while tag_ids.first().is_some_and(|tag_id| *tag_id < id) {
            tag_ids = &tag_ids[1..];
        }
        if tag_ids.first() == Some(&id) {
            let tags = tags();
            if !tags.is_empty() {
                found.tags.push((id, tags));
            }
        }
    };
    for element in block.elements() {
        match element {
            Element::DenseNode(node) => visit(
                node.id(),
                node.decimicro_lat(),
                node.decimicro_lon(),
                &|| addr_tags(|| node.tags()),
                &|| entrance_kind(node.tags()),
            ),
            Element::Node(node) => visit(
                node.id(),
                node.decimicro_lat(),
                node.decimicro_lon(),
                &|| addr_tags(|| node.tags()),
                &|| entrance_kind(node.tags()),
            ),
            Element::Way(_) | Element::Relation(_) => {}
        }
    }
    found
}

pub(crate) fn entrance_kind<'a>(
    mut tags: impl Iterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    tags.find(|(key, _)| *key == "entrance")
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn addr_tags<'a, I: Iterator<Item = (&'a str, &'a str)>>(
    tags: impl Fn() -> I,
) -> BTreeMap<String, String> {
    if !tags().any(|(key, _)| key.starts_with("addr:")) {
        return BTreeMap::new();
    }
    collect_addr_tags_from_map(&collect_clean_tags(tags()))
}

fn unsorted(earlier: i64, later: i64) -> Error {
    Error::BadInput(format!(
        "node {later} follows node {earlier}: the input PBF must be sorted by id \
         (sort it with `osmium sort`)"
    ))
}

struct Join<'a> {
    refs: &'a [BucketFile<NodeRef>],
    buckets: std::iter::Peekable<std::vec::IntoIter<u32>>,
    nodes: Vec<Location>,
    present: Vec<u64>,
    waiting: Vec<(u64, String)>,
    entrances: Entrances,
    located: BucketWriter<Located>,
    seen: Vec<AtomicU64>,
    needed: u64,
    stored: u64,
}

impl Join<'_> {
    fn nodes(&mut self, found: &[(u64, Location)]) -> Result<bool> {
        let bucket = (found[0].0 >> NODE_BITS) as u32;
        while self.buckets.peek().is_some_and(|next| *next < bucket) {
            self.resolve()?;
        }
        let wanted = self.buckets.peek() == Some(&bucket);
        if wanted {
            for (id, location) in found {
                let at = offset(*id, NODE_BITS);
                self.nodes[at] = *location;
                self.present[at / 64] |= 1 << (at % 64);
            }
        }
        Ok(wanted)
    }

    fn resolve(&mut self) -> Result<()> {
        let bucket = self.buckets.next().expect("a bucket is open");
        let (nodes, present, seen) = (&self.nodes, &self.present, &self.seen);
        let batch = rayon::current_num_threads() * 4;
        for refs in self.refs {
            for blocks in refs.bucket(bucket).chunks(batch) {
                let located = blocks
                    .par_iter()
                    .map(|block| {
                        let mut located = Vec::new();
                        for item in items::<NodeRef>(block) {
                            let NodeRef { position, node } = item?;
                            let at = offset(node, NODE_BITS);
                            let bit = 1 << (at % 64);
                            seen[at / 64].fetch_or(bit, Ordering::Relaxed);
                            if present[at / 64] & bit != 0 {
                                located.push(Located {
                                    position,
                                    location: nodes[at],
                                });
                            }
                        }
                        Ok(located)
                    })
                    .collect::<Result<Vec<_>>>()?;
                for located in located.into_iter().flatten() {
                    self.located.push(located)?;
                }
            }
        }
        for (id, kind) in self.waiting.drain(..) {
            let at = offset(id, NODE_BITS);
            if self.seen[at / 64].load(Ordering::Relaxed) & (1 << (at % 64)) != 0 {
                self.entrances.push(id as i64, &kind);
            }
        }
        for (seen, present) in self.seen.iter_mut().zip(&mut self.present) {
            let seen = std::mem::take(seen.get_mut());
            self.needed += u64::from(seen.count_ones());
            self.stored += u64::from((seen & std::mem::take(present)).count_ones());
        }
        Ok(())
    }
}

pub(super) fn load(
    input: &Path,
    node_blobs: &[u64],
    refs: &[BucketFile<NodeRef>],
    tag_ids: &[i64],
    scratch: &Arc<Scratch>,
    memory: &Arc<Budget>,
    progress: &Progress,
) -> Result<(Locations, LoadStats)> {
    let mut buckets = refs
        .iter()
        .flat_map(BucketFile::buckets)
        .collect::<Vec<_>>();
    buckets.sort_unstable();
    buckets.dedup();
    let _window = Reservation::forced(memory, size_of::<Location>() << NODE_BITS);
    let words = (1 << NODE_BITS) / u64::BITS as usize;
    let mut join = Join {
        refs,
        buckets: buckets.into_iter().peekable(),
        nodes: vec![Location::default(); 1 << NODE_BITS],
        present: vec![0; words],
        waiting: Vec::new(),
        entrances: Entrances::default(),
        located: BucketWriter::create(scratch, memory)?,
        seen: (0..words).map(|_| AtomicU64::default()).collect(),
        needed: 0,
        stored: 0,
    };
    let mut tags = NodeTags::default();
    let mut last: Option<i64> = None;
    let read_bytes = for_each_block(
        input,
        progress,
        BuildStage::NodeJoin,
        Some(node_blobs),
        |_, block| Ok(find(&block, tag_ids)),
        |found| {
            if let Some((earlier, later)) = found.unsorted {
                return Err(unsorted(earlier, later));
            }
            if let (Some(last), Some(first)) = (last, found.first)
                && first <= last
            {
                return Err(unsorted(last, first));
            }
            last = found.last.or(last);
            for (id, values) in &found.tags {
                tags.push(*id, values);
            }
            let mut entrances = found.entrances.into_iter().peekable();
            for nodes in found
                .nodes
                .chunk_by(|(one, _), (next, _)| one >> NODE_BITS == next >> NODE_BITS)
            {
                let wanted = join.nodes(nodes)?;
                let last = nodes[nodes.len() - 1].0;
                while let Some(entrance) = entrances.next_if(|(id, _)| *id <= last) {
                    if wanted {
                        join.waiting.push(entrance);
                    }
                }
            }
            Ok(())
        },
    )?;
    while join.buckets.peek().is_some() {
        join.resolve()?;
    }
    let located = join.located.finish()?;
    let stats = LoadStats {
        needed: join.needed,
        stored: join.stored,
        ref_bytes: refs.iter().map(BucketFile::written_bytes).sum(),
        location_bytes: located.written_bytes(),
        tagged: tags.ids.len() as u64,
        entrances: join.entrances.ids.len() as u64,
        read_bytes,
    };
    Ok((Locations::new(located, tags, join.entrances, memory), stats))
}

#[cfg(test)]
mod tests {
    use super::{
        super::test_pbf::{node, write_pbf},
        *,
    };
    use crate::{builder::progress::TerminalObserver, test_support::TempDir};

    fn refs(scratch: &Arc<Scratch>, start: u64, ids: &[i64]) -> BucketFile<NodeRef> {
        let mut refs = NodeRefs::create(scratch, &Budget::new(0), start).expect("refs");
        refs.push(ids).expect("push");
        assert_eq!(refs.next(), start + ids.len() as u64);
        refs.finish().expect("finish")
    }

    #[test]
    fn refs_get_their_nodes_back_in_the_order_they_were_written() {
        let dir = TempDir::new("node-join");
        let input = dir.join("nodes.osm.pbf");
        let far = 1 << 33;
        let ids = [1, 2, 64, (1 << 22) - 1, 1 << 22, 3 << 22, far];
        let nodes = ids.map(|id| {
            let tags: &[(&str, &str)] = match id {
                1 => &[("addr:housenumber", "1")],
                2 | 64 => &[("entrance", "main")],
                far_id if far_id == far => &[("addr:housenumber", "9"), ("shop", "tea")],
                _ => &[],
            };
            node(id, (id % 97) as f64 / 10.0, -((id % 89) as f64), tags)
        });
        write_pbf(&input, &[nodes.into()]);
        let scratch = Scratch::create(dir.join("scratch")).expect("scratch");
        let memory = Budget::new(0);
        let missing = [3, 9 << 22, (1 << 36) - 1];
        let ways = [far, 1, missing[0], 1 << 22, missing[1], 64, 1, 3 << 22];
        let members = [missing[2], (1 << 22) - 1, 64];
        let written = [
            refs(&scratch, 0, &ways),
            refs(&scratch, ways.len() as u64, &members),
        ];
        let progress = Progress::new(Arc::new(TerminalObserver::new()), Arc::default());
        let mut blobs = Vec::new();
        for_each_block(
            &input,
            &progress,
            BuildStage::Scan,
            None,
            |offset, _| Ok(offset),
            |offset| {
                blobs.push(offset);
                Ok(())
            },
        )
        .expect("scan");
        let (mut locations, stats) = load(
            &input,
            &blobs,
            &written,
            &[1, 64, far],
            &scratch,
            &memory,
            &progress,
        )
        .expect("load");
        assert_eq!((stats.needed, stats.stored, stats.entrances), (9, 6, 1));
        let state = locations.save(&scratch).expect("save");
        let restored = Locations::restore(&scratch, &memory, &state).expect("restore");
        for locations in [&locations, &restored] {
            let mut reader = locations.from(0);
            for wanted in [&ways[..], &members] {
                for id in wanted {
                    let found = reader.read().expect("read");
                    let expected = (!missing.contains(id)).then(|| Location {
                        lat_e7: (id % 97) as i32 * 1_000_000,
                        lon_e7: -(id % 89) as i32 * 10_000_000,
                    });
                    assert_eq!(found, expected, "{id}");
                }
            }
            assert_eq!(locations.entrance(64), Some("main"));
            assert_eq!(locations.entrance(2), None, "no way uses it");
            let number = |id| {
                let tags = locations.tags(id).expect("tags")?;
                assert_eq!(tags.len(), 1, "address tags only");
                tags.get("addr:housenumber").cloned()
            };
            assert_eq!(
                [1, 64, far].map(number),
                [Some("1".into()), None, Some("9".into())]
            );
        }
        drop((locations, restored));
        assert_eq!(memory.used(), 0);
    }

    #[test]
    fn a_node_id_no_build_can_hold_is_refused() {
        let dir = TempDir::new("node-ids");
        let scratch = Scratch::create(dir.join("scratch")).expect("scratch");
        let mut refs = NodeRefs::create(&scratch, &Budget::new(0), 0).expect("refs");
        assert!(refs.push(&[-1]).is_err());
        assert!(refs.push(&[1 << 36]).is_err());
    }

    #[test]
    fn degrees_match_what_osmpbf_reads_off_a_node() {
        let dir = TempDir::new("degrees");
        let path = dir.join("node.osm.pbf");
        write_pbf(&path, &[vec![node(1, -36.848_459_7, 174.763_331_5, &[])]]);
        let mut seen = 0;
        osmpbf::ElementReader::from_path(&path)
            .expect("open")
            .for_each(|element| {
                let (raw, read) = match element {
                    Element::Node(node) => (
                        [node.decimicro_lat(), node.decimicro_lon()],
                        [node.lat(), node.lon()],
                    ),
                    Element::DenseNode(node) => (
                        [node.decimicro_lat(), node.decimicro_lon()],
                        [node.lat(), node.lon()],
                    ),
                    _ => return,
                };
                for (raw, read) in raw.into_iter().zip(read) {
                    assert_eq!(degrees(raw).to_bits(), read.to_bits());
                }
                seen += 1;
            })
            .expect("read");
        assert_eq!(seen, 1);
    }
}
