use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fs::File,
    io::ErrorKind,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use memmap2::Mmap;
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, IoPathExt, Result},
    memory::{Budget, Reservation},
    pinned,
    search::structured::cell,
};

use super::{
    super::{boundary::BoundaryCandidate, containment::fixed},
    AtomBlock, atom_block_key,
    block::{Cell, CoordinateUse},
    frame::{self, Frame},
};

pub(super) const CACHE_SHARDS: usize = 16;
const MAX_CACHE_BYTES: usize = 1024 * 1024 * 1024;
const AREA_ENTRY_BYTES: usize = 3 * size_of::<((u8, i64), u32)>();
const CACHE_ENTRY_BYTES: usize = 3 * std::mem::size_of::<([u32; 2], CachedGeometry, usize)>();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in super::super) struct CachedBlock {
    pub(super) sha256: String,
    pub(super) decoded_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in super::super) struct AtomFiles {
    pub(super) blocks: Vec<CachedBlock>,
    pub(super) footprint_frames: BTreeSet<[u32; 2]>,
}

impl CachedBlock {
    pub(super) fn workspace(&self, budget: &Arc<Budget>) -> Reservation {
        Reservation::forced(
            budget,
            usize::try_from(self.decoded_bytes).map_or(usize::MAX, |bytes| 2 * bytes),
        )
    }

    pub(super) fn map(&self, cache: &Path) -> Result<Mmap> {
        let (path, file) = self.open(cache)?;
        // SAFETY: a cached block is named by its checksum and never written
        // again once it is in place.
        let bytes = unsafe { Mmap::map(&file) }.at("failed to map", &path)?;
        if pinned::sha256_hex(&bytes) != self.sha256 {
            return Err(Error::BadInput(format!(
                "the admin area atom block at {} no longer matches SHA-256 {}. Restore it to resume, or remove the file and rebuild with --fresh",
                path.display(),
                self.sha256,
            )));
        }
        Ok(bytes)
    }

    fn open(&self, cache: &Path) -> Result<(PathBuf, File)> {
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::Decode("invalid cached admin area atom checksum"));
        }
        let path = cache.join(&self.sha256);
        let file = File::open(&path).map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                Error::BadInput(format!(
                    "the cached admin area atom block at {} is missing. Restore it to resume, or rebuild with --fresh",
                    path.display(),
                ))
            } else {
                Error::io_path("failed to open", &path, error)
            }
        })?;
        Ok((path, file))
    }
}

impl AtomFiles {
    pub(in super::super) fn open(
        &self,
        cache: &Path,
        budget: &Arc<Budget>,
        check: impl Fn() -> Result<()>,
    ) -> Result<(AtomIndex, Reservation)> {
        let mut areas = Vec::new();
        let mut area_at = HashMap::new();
        let mut blocks = BTreeMap::new();
        let mut cache_sizes = [CacheSize::default(); CACHE_SHARDS];
        let mut memory = Reservation::empty(budget);
        let decoder_bytes = zstd::zstd_safe::DCtx::try_create()
            .ok_or_else(|| {
                Error::OutOfResources("could not allocate an atom frame decoder".into())
            })?
            .sizeof();
        for block in &self.blocks {
            check()?;
            let _working = block.workspace(budget);
            let bytes = block.map(cache)?;
            let (rows, frames) = frame::open(&bytes, block.decoded_bytes)?;
            let key = frame::asset_key(frames[0].key);
            let row_count =
                u32::try_from(rows.len()).map_err(|_| Error::Decode("too many atom area rows"))?;
            let size = &mut cache_sizes[shard(key)];
            let frames = frames
                .iter()
                .map(|frame| {
                    if frame::asset_key(frame.key) != key {
                        return Err(Error::Decode("mixed coarse keys in atom block"));
                    }
                    let shape = decode(frame, row_count)?;
                    if shape.cells.iter().any(|span| {
                        frame::frame_key(span.first) != frame.key
                            || frame::frame_key(span.last) != frame.key
                    }) || shape
                        .vertices
                        .iter()
                        .any(|&([lon, lat], _)| frame::frame_key(cell(lon, lat)) != frame.key)
                    {
                        return Err(Error::Decode("atom geometry lies outside its frame"));
                    }
                    let resident = geometry_bytes(&shape).saturating_add(CACHE_ENTRY_BYTES);
                    size.add(resident, frame.decoded);
                    let start = frame.bytes.as_ptr() as usize - bytes.as_ptr() as usize;
                    Ok(Packed {
                        key: frame.key,
                        decoded: frame.decoded,
                        bytes: start..start + frame.bytes.len(),
                        resident,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let mut grown = 0;
            let rows = rows
                .into_iter()
                .map(|area| {
                    *area_at.entry(area.atom_source()).or_insert_with(|| {
                        grown += area.heap_bytes() + AREA_ENTRY_BYTES;
                        areas.push(area);
                        areas.len() as u32 - 1
                    })
                })
                .collect();
            let stored = StoredBlock {
                rows,
                frames,
                bytes,
            };
            memory.force_grow(grown + stored.heap_bytes());
            if blocks.insert(key, stored).is_some() {
                return Err(Error::Decode(
                    "duplicate coarse block in the admin area asset",
                ));
            }
        }
        let cache = share_caches(&cache_sizes, decoder_bytes, budget, &mut memory);
        let index = AtomIndex {
            areas,
            blocks,
            cache,
        };
        Ok((index, memory))
    }
}

fn share_caches(
    sizes: &[CacheSize; CACHE_SHARDS],
    decoder_bytes: usize,
    budget: &Arc<Budget>,
    memory: &mut Reservation,
) -> Vec<RwLock<Decoded>> {
    let capacity = (budget.limit() / 16).min(MAX_CACHE_BYTES);
    let total = sizes.iter().map(|size| size.total).sum::<usize>();
    let mut caches = CACHE_SHARDS;
    loop {
        let planned = sizes
            .chunks(CACHE_SHARDS / caches)
            .map(|sizes| {
                let size = sizes.iter().fold(CacheSize::default(), CacheSize::with);
                let allocated = if total <= capacity {
                    size.total
                } else {
                    size.total.min((capacity / caches).max(size.largest))
                };
                (allocated, size.workspace_bytes(allocated, decoder_bytes))
            })
            .collect::<Vec<_>>();
        let bytes = planned.iter().map(|(held, workspace)| held + workspace);
        let bytes = bytes.sum::<usize>();
        if caches == 1 || bytes <= budget.limit() / 4 {
            memory.force_grow(bytes);
            return planned
                .into_iter()
                .map(|(capacity, _)| {
                    RwLock::new(Decoded {
                        capacity,
                        ..Decoded::default()
                    })
                })
                .collect();
        }
        caches /= 2;
    }
}

struct Packed {
    key: [u32; 2],
    decoded: usize,
    bytes: Range<usize>,
    resident: usize,
}

struct StoredBlock {
    rows: Box<[u32]>,
    frames: Vec<Packed>,
    bytes: Mmap,
}

impl StoredBlock {
    fn frame(&self, key: [u32; 2]) -> Option<&Packed> {
        let at = self
            .frames
            .binary_search_by_key(&key, |frame| frame.key)
            .ok()?;
        self.frames.get(at)
    }

    fn heap_bytes(&self) -> usize {
        size_of::<Self>() + size_of_val(&*self.rows) + self.frames.capacity() * size_of::<Packed>()
    }
}

fn decode(frame: &Frame<'_>, rows: u32) -> Result<AtomBlock<u32>> {
    frame::decode_geometry(
        (0..rows).collect(),
        std::slice::from_ref(frame),
        CoordinateUse::Crossing,
    )
}

#[derive(Clone, Copy, Default)]
struct CacheSize {
    total: usize,
    largest: usize,
    smallest: Option<usize>,
    frames: usize,
    workspace: usize,
}

impl CacheSize {
    fn add(&mut self, resident: usize, decoded: usize) {
        *self = self.with(&Self {
            total: resident,
            largest: resident,
            smallest: Some(resident),
            frames: 1,
            workspace: decoded,
        });
    }

    fn with(self, other: &Self) -> Self {
        Self {
            total: self.total.saturating_add(other.total),
            largest: self.largest.max(other.largest),
            smallest: self.smallest.into_iter().chain(other.smallest).min(),
            frames: self.frames + other.frames,
            workspace: self.workspace.max(other.workspace),
        }
    }

    fn workspace_bytes(&self, capacity: usize, decoder_bytes: usize) -> usize {
        let Some(smallest) = self.smallest else {
            return 0;
        };
        let queue = self.frames.min(capacity / smallest) * size_of::<[u32; 2]>();
        self.workspace + decoder_bytes + queue
    }
}

struct CachedGeometry {
    block: Box<AtomBlock<u32>>,
    bytes: usize,
    used: AtomicBool,
}

#[derive(Default)]
struct Decoded {
    capacity: usize,
    used: usize,
    frames: BTreeMap<[u32; 2], CachedGeometry>,
    eviction: VecDeque<[u32; 2]>,
}

impl Decoded {
    fn get(&self, key: [u32; 2]) -> Option<&AtomBlock<u32>> {
        let entry = self.frames.get(&key)?;
        if !entry.used.load(Ordering::Relaxed) {
            entry.used.store(true, Ordering::Relaxed);
        }
        Some(&entry.block)
    }

    fn load(&mut self, block: &StoredBlock, source: &Packed) -> &AtomBlock<u32> {
        let key = source.key;
        if !self.frames.contains_key(&key) {
            while self.used + source.resident > self.capacity {
                let oldest = self
                    .eviction
                    .pop_front()
                    .expect("the cache fits its largest frame");
                let entry = self
                    .frames
                    .get_mut(&oldest)
                    .expect("the eviction queue tracks cached frames");
                if std::mem::take(entry.used.get_mut()) {
                    self.eviction.push_back(oldest);
                } else {
                    self.used -= entry.bytes;
                    self.frames.remove(&oldest);
                }
            }
            let frame = Frame {
                key,
                decoded: source.decoded,
                bytes: &block.bytes[source.bytes.clone()],
            };
            let block =
                decode(&frame, block.rows.len() as u32).expect("validated immutable atom frame");
            self.used += source.resident;
            self.eviction.push_back(key);
            self.frames.insert(
                key,
                CachedGeometry {
                    block: Box::new(block),
                    bytes: source.resident,
                    used: AtomicBool::default(),
                },
            );
            return &self
                .frames
                .get(&key)
                .expect("the loaded frame is cached")
                .block;
        }
        self.get(key).expect("the requested frame is cached")
    }
}

pub(super) fn shard([row, column]: [u32; 2]) -> usize {
    (row ^ column) as usize % CACHE_SHARDS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in super::super) struct CacheOrder {
    shard: usize,
    block: [u32; 2],
    frame: [u32; 2],
}

impl CacheOrder {
    fn for_cell(cell: u32) -> Self {
        let block = atom_block_key(cell);
        Self {
            shard: shard(block),
            block,
            frame: frame::frame_key(cell),
        }
    }
}

pub(in super::super) struct AtomIndex<A = BoundaryCandidate> {
    areas: Vec<A>,
    blocks: BTreeMap<[u32; 2], StoredBlock>,
    cache: Vec<RwLock<Decoded>>,
}

impl Default for AtomIndex {
    fn default() -> Self {
        Self {
            areas: Vec::new(),
            blocks: BTreeMap::new(),
            cache: Vec::new(),
        }
    }
}

impl<A> std::fmt::Debug for AtomIndex<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AtomIndex")
            .field("blocks", &self.blocks.len())
            .finish()
    }
}

impl AtomIndex {
    pub(in super::super) fn cache_order([lon, lat]: [f64; 2]) -> CacheOrder {
        CacheOrder::for_cell(cell(fixed(lon), fixed(lat)))
    }

    pub(in super::super) fn rows(&self) -> impl Iterator<Item = &BoundaryCandidate> {
        self.areas.iter()
    }

    pub(in super::super) fn map_rows<B>(
        self,
        map: impl FnMut(BoundaryCandidate) -> B,
    ) -> AtomIndex<B> {
        AtomIndex {
            areas: self.areas.into_iter().map(map).collect(),
            blocks: self.blocks,
            cache: self.cache,
        }
    }
}

impl<A> AtomIndex<A> {
    pub(in super::super) fn share_cache(&self, one: CacheOrder, other: CacheOrder) -> bool {
        let cache = |order: CacheOrder| order.shard * self.cache.len() / CACHE_SHARDS;
        cache(one) == cache(other)
    }

    fn with_frame<T>(
        cache: &RwLock<Decoded>,
        block: &StoredBlock,
        frame: &Packed,
        select: impl FnOnce(&AtomBlock<u32>) -> T,
    ) -> T {
        let read = cache.read().expect("atom geometry cache lock");
        if let Some(shape) = read.get(frame.key) {
            return select(shape);
        }
        drop(read);
        let mut write = cache.write().expect("atom geometry cache lock");
        select(write.load(block, frame))
    }

    pub(in super::super) fn at<'a, T>(
        &'a self,
        [lon, lat]: [f64; 2],
        select: impl FnOnce(&mut dyn Iterator<Item = &'a A>) -> T,
    ) -> Option<T> {
        let [lon, lat] = [lon, lat].map(fixed);
        if !(-1_800_000_000..=1_800_000_000).contains(&lon)
            || !(-900_000_000..=900_000_000).contains(&lat)
        {
            return None;
        }
        let CacheOrder {
            shard,
            block,
            frame,
        } = CacheOrder::for_cell(cell(lon, lat));
        let source = self.blocks.get(&block)?;
        let Some(frame) = source.frame(frame) else {
            return Some(select(&mut std::iter::empty()));
        };
        Some(Self::with_frame(
            &self.cache[shard * self.cache.len() / CACHE_SHARDS],
            source,
            frame,
            |shape| {
                let ids = shape.containing_area_ids(lon, lat).unwrap_or_default();
                select(
                    &mut ids
                        .iter()
                        .map(|&id| &self.areas[source.rows[id as usize] as usize]),
                )
            },
        ))
    }
}

pub(super) fn geometry_bytes<A>(block: &AtomBlock<A>) -> usize {
    fn cell_bytes(cell: &Cell) -> usize {
        match cell {
            Cell::Interior(_) => 0,
            Cell::Split { children, .. } => {
                std::mem::size_of_val(children.as_ref())
                    + children.iter().map(cell_bytes).sum::<usize>()
            }
            Cell::Border { east, edges } => {
                east.capacity() * std::mem::size_of::<(i32, u32)>()
                    + edges.capacity() * std::mem::size_of::<u32>()
            }
        }
    }
    std::mem::size_of::<AtomBlock<A>>()
        + block.areas.capacity() * std::mem::size_of::<A>()
        + block.chains.capacity() * std::mem::size_of::<Vec<u32>>()
        + block
            .chains
            .iter()
            .map(|chain| chain.capacity() * std::mem::size_of::<u32>())
            .sum::<usize>()
        + block.atoms.capacity() * std::mem::size_of::<super::block::Atom>()
        + block.vertices.capacity() * std::mem::size_of::<([i32; 2], u32)>()
        + block.edges.capacity() * std::mem::size_of::<super::block::Edge>()
        + block
            .edges
            .iter()
            .map(super::block::Edge::coordinate_bytes)
            .sum::<usize>()
        + block.cells.capacity() * std::mem::size_of::<super::block::Span>()
        + block
            .cells
            .iter()
            .map(|span| cell_bytes(&span.cell))
            .sum::<usize>()
}
