use std::{fmt, io::Write, ops::Range, path::Path, sync::Arc};

use rayon::prelude::*;
use tantivy::{
    DocId, SegmentReader,
    columnar::Column,
    directory::{Directory, ManagedDirectory, MmapDirectory, TerminatingWrite, footer::Footer},
};
use tantivy_sstable::{Dictionary, RangeSSTable};

use crate::{
    container::{Bytes, Container},
    error::{Error, Result},
    pack::text_index::{
        MAX_LAT_FIELD, MAX_LON_FIELD, MIN_LAT_FIELD, MIN_LON_FIELD, RECORD_ID_FIELD,
    },
    record::RowIndex,
};

pub(crate) const ROWS_SECTION: &str = "candidates/rows";
pub(crate) const WIDE_SECTION: &str = "candidates/wide";
pub(crate) const BOXES_SECTION: &str = "candidates/boxes";
pub(crate) const CANDIDATES_VERSION: u32 = 2;

pub(crate) const BLOCK_DOCS: u32 = 1_024;
const BATCH_BLOCKS: u32 = 1_024;
const HEAD_BYTES: usize = 32;
const WORD_BYTES: usize = 8;
const ROW_SPAN: usize = 24;
const BOX_BYTES: usize = 16;
const NO_BOX: [i32; 4] = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];

const WIDE_FROM: u32 = (1 << 24) - 1;

const PACKED_FIELDS: [&str; 5] = [
    RECORD_ID_FIELD,
    MIN_LON_FIELD,
    MIN_LAT_FIELD,
    MAX_LON_FIELD,
    MAX_LAT_FIELD,
];

#[derive(Clone, Copy, Default)]
struct Head {
    at: u64,
    lon: i32,
    lat: i32,
    record: u32,
    wide: u32,
    bits: Bits,
}

#[derive(Clone, Copy, Default)]
struct Bits {
    lon: u8,
    lat: u8,
    width: u8,
    height: u8,
    record: u8,
}

impl Bits {
    fn row(self) -> u64 {
        [self.lon, self.lat, self.width, self.height, self.record]
            .into_iter()
            .map(u64::from)
            .sum()
    }
}

impl Head {
    fn get(bytes: &[u8; HEAD_BYTES]) -> Self {
        let four = |at: usize| [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
        let [low, high] = [four(0), four(4)].map(u32::from_le_bytes);
        Self {
            at: (u64::from(high) << 32) | u64::from(low),
            lon: i32::from_le_bytes(four(8)),
            lat: i32::from_le_bytes(four(12)),
            record: u32::from_le_bytes(four(16)),
            wide: u32::from_le_bytes(four(20)),
            bits: Bits {
                lon: bytes[24],
                lat: bytes[25],
                width: bytes[26],
                height: bytes[27],
                record: bytes[28],
            },
        }
    }

    fn put(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.at.to_le_bytes());
        out.extend_from_slice(&self.lon.to_le_bytes());
        out.extend_from_slice(&self.lat.to_le_bytes());
        out.extend_from_slice(&self.record.to_le_bytes());
        out.extend_from_slice(&self.wide.to_le_bytes());
        let Bits {
            lon,
            lat,
            width,
            height,
            record,
        } = self.bits;
        out.extend_from_slice(&[lon, lat, width, height, record, 0, 0, 0]);
    }
}

#[derive(Clone, Copy)]
struct Field {
    at: u8,
    mask: u32,
}

impl Field {
    #[inline]
    fn of(self, row: &[u8; ROW_SPAN], shift: usize) -> u32 {
        let bit = shift + usize::from(self.at);
        let at = (bit / 8).min(ROW_SPAN - WORD_BYTES);
        let word = row[at..at + WORD_BYTES]
            .first_chunk()
            .map_or(0, |word| u64::from_le_bytes(*word));
        (word >> (bit % 8)) as u32 & self.mask
    }
}

struct Layout {
    bit: u64,
    row: u32,
    lon: i32,
    lat: i32,
    record: u32,
    wide: u32,
    fields: [Field; 5],
}

impl Layout {
    fn of(head: &Head) -> Self {
        let Bits {
            lon,
            lat,
            width,
            height,
            record,
        } = head.bits;
        let mut at = 0;
        Self {
            bit: head.at.saturating_mul(8),
            row: head.bits.row() as u32,
            lon: head.lon,
            lat: head.lat,
            record: head.record,
            wide: head.wide,
            fields: [lon, lat, width, height, record].map(|bits| {
                let field = Field {
                    at,
                    mask: ((1u64 << bits) - 1) as u32,
                };
                at += bits;
                field
            }),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Rows {
    rows: Bytes,
    blocks: Arc<[Layout]>,
    wide: Bytes,
    boxes: Bytes,
}

impl fmt::Debug for Rows {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Rows")
            .field("blocks", &(self.boxes.len() / BOX_BYTES))
            .finish_non_exhaustive()
    }
}

impl Rows {
    pub(crate) fn open(container: &Container, documents: DocId) -> Result<Self> {
        let section = |name| container.section(name, CANDIDATES_VERSION);
        Self::new(
            section(ROWS_SECTION)?,
            section(WIDE_SECTION)?,
            section(BOXES_SECTION)?,
            documents,
        )
    }

    fn new(rows: Bytes, wide: Bytes, boxes: Bytes, documents: DocId) -> Result<Self> {
        let uncovered =
            || Error::Inconsistent("candidate rows do not cover the text index documents".into());
        let blocks = documents.div_ceil(BLOCK_DOCS) as usize;
        let (body, stated) = rows
            .split_last_chunk::<WORD_BYTES>()
            .ok_or_else(uncovered)?;
        let heads = body
            .len()
            .checked_sub(blocks * HEAD_BYTES)
            .ok_or_else(uncovered)?;
        if u64::from_le_bytes(*stated) != u64::from(documents)
            || boxes.len() != blocks * BOX_BYTES
            || !wide.len().is_multiple_of(BOX_BYTES)
        {
            return Err(uncovered());
        }
        let mut left = u64::from(documents);
        let mut parsed = Vec::with_capacity(blocks);
        for head in body[heads..].as_chunks::<HEAD_BYTES>().0 {
            let head = Head::get(head);
            let Bits {
                lon,
                lat,
                width,
                height,
                record,
            } = head.bits;
            let held = left.min(u64::from(BLOCK_DOCS));
            left -= held;
            let fits = [lon, lat, width, height, record]
                .iter()
                .all(|bits| *bits <= 32)
                && held
                    .checked_mul(head.bits.row())
                    .and_then(|bits| head.at.checked_add(bits.div_ceil(8)))
                    .and_then(|end| end.checked_add(ROW_SPAN as u64))
                    .is_some_and(|end| end <= heads as u64);
            if !fits {
                return Err(uncovered());
            }
            parsed.push(Layout::of(&head));
        }
        Ok(Self {
            rows,
            blocks: parsed.into(),
            wide,
            boxes,
        })
    }

    #[inline]
    fn row(&self, doc: DocId) -> Option<(&Layout, &[u8; ROW_SPAN], usize)> {
        let block = self.blocks.get((doc / BLOCK_DOCS) as usize)?;
        let bit = block.bit + u64::from(doc % BLOCK_DOCS) * u64::from(block.row);
        let row = self.rows.get((bit / 8) as usize..)?.first_chunk()?;
        Some((block, row, (bit % 8) as usize))
    }

    #[inline]
    pub(crate) fn record_id(&self, doc: DocId) -> RowIndex {
        let Some((block, row, shift)) = self.row(doc) else {
            return RowIndex::from(u32::MAX);
        };
        let [.., record] = block.fields;
        block.record.wrapping_add(record.of(row, shift)).into()
    }

    #[inline]
    pub(crate) fn extent(&self, doc: DocId) -> Option<[i32; 4]> {
        let (block, row, shift) = self.row(doc)?;
        let [lon, lat, width, height, _] = block.fields.map(|field| field.of(row, shift));
        if height == block.fields[3].mask {
            let at = block.wide as usize + (lon as usize).checked_sub(1)?;
            return self.wide.as_chunks::<BOX_BYTES>().0.get(at).map(get_box);
        }
        let lon = block.lon.wrapping_add_unsigned(lon);
        let lat = block.lat.wrapping_add_unsigned(lat);
        Some([
            lon,
            lat,
            lon.wrapping_add_unsigned(width),
            lat.wrapping_add_unsigned(height),
        ])
    }

    #[inline]
    pub(crate) fn narrow_block_extent(&self, doc: DocId) -> Option<[i32; 4]> {
        let block = (doc / BLOCK_DOCS) as usize;
        let start = self.blocks.get(block)?.wide as usize;
        let end = self
            .blocks
            .get(block + 1)
            .map_or(self.wide.len() / BOX_BYTES, |next| next.wide as usize);
        if start != end {
            return None;
        }
        self.boxes
            .as_chunks::<BOX_BYTES>()
            .0
            .get(block)
            .map(get_box)
    }

    pub(crate) fn boxes(&self) -> Vec<[i32; 4]> {
        self.boxes
            .as_chunks::<BOX_BYTES>()
            .0
            .iter()
            .map(get_box)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn of_segment(segment: &SegmentReader) -> Self {
        let mut rows = Vec::new();
        let Built { wide, boxes } = write(segment, &mut rows).expect("candidate rows");
        Self::new(
            Bytes::new(rows),
            Bytes::new(wide),
            Bytes::new(boxes),
            segment.max_doc(),
        )
        .expect("candidate rows")
    }
}

fn get_box(bytes: &[u8; BOX_BYTES]) -> [i32; 4] {
    let sides = bytes.as_chunks::<4>().0;
    [0, 1, 2, 3].map(|side| i32::from_le_bytes(sides[side]))
}

fn put_box(out: &mut Vec<u8>, sides: [i32; 4]) {
    for side in sides {
        out.extend_from_slice(&side.to_le_bytes());
    }
}

struct Columns {
    record_id: Column<u64>,
    extent: [Column<i64>; 4],
}

impl Columns {
    fn read(segment: &SegmentReader) -> tantivy::Result<Self> {
        let fields = segment.fast_fields();
        Ok(Self {
            record_id: fields.u64(RECORD_ID_FIELD)?,
            extent: [
                fields.i64(MIN_LON_FIELD)?,
                fields.i64(MIN_LAT_FIELD)?,
                fields.i64(MAX_LON_FIELD)?,
                fields.i64(MAX_LAT_FIELD)?,
            ],
        })
    }

    fn extent(&self, doc: DocId) -> Result<Option<[i32; 4]>> {
        let mut sides = [0; 4];
        for (side, column) in sides.iter_mut().zip(&self.extent) {
            let Some(value) = column.first(doc) else {
                return Ok(None);
            };
            *side = i32::try_from(value)?;
        }
        Ok(Some(sides))
    }

    fn block(&self, docs: Range<DocId>) -> Result<Block> {
        let mut places = Vec::with_capacity(docs.len());
        let mut held = NO_BOX;
        for doc in docs {
            let record = self.record_id.first(doc).ok_or_else(|| {
                Error::Inconsistent("a text index document names no record".into())
            })?;
            let place = match self.extent(doc)? {
                None => Place::Nowhere,
                Some(extent) => {
                    let [min_lon, min_lat, max_lon, max_lat] = extent;
                    let [a, b, c, d] = held;
                    held = [
                        a.min(min_lon),
                        b.min(min_lat),
                        c.max(max_lon),
                        d.max(max_lat),
                    ];
                    let span = |low: i32, high: i32| {
                        u32::try_from(i64::from(high) - i64::from(low))
                            .ok()
                            .filter(|span| *span < WIDE_FROM)
                    };
                    match (span(min_lon, max_lon), span(min_lat, max_lat)) {
                        (Some(width), Some(height)) => Place::Narrow {
                            lon: min_lon,
                            lat: min_lat,
                            width,
                            height,
                        },
                        _ => Place::Wide(extent),
                    }
                }
            };
            places.push((place, u32::try_from(record)?));
        }
        Ok(Block::pack(&places, held))
    }
}

#[derive(Clone, Copy)]
enum Place {
    Nowhere,
    Wide([i32; 4]),
    Narrow {
        lon: i32,
        lat: i32,
        width: u32,
        height: u32,
    },
}

struct Block {
    head: Head,
    rows: Vec<u8>,
    wide: Vec<[i32; 4]>,
    held: [i32; 4],
}

fn bits_for(largest: u64) -> u8 {
    (u64::BITS - largest.leading_zeros()) as u8
}

impl Block {
    fn pack(places: &[(Place, u32)], held: [i32; 4]) -> Self {
        let narrow = || {
            places.iter().filter_map(|(place, _)| match *place {
                Place::Narrow {
                    lon,
                    lat,
                    width,
                    height,
                } => Some((lon, lat, width, height)),
                _ => None,
            })
        };
        let west = narrow().map(|(lon, ..)| lon).min().unwrap_or(0);
        let south = narrow().map(|(_, lat, ..)| lat).min().unwrap_or(0);
        let first = places.iter().map(|(_, record)| *record).min().unwrap_or(0);
        let wide = places
            .iter()
            .filter(|(place, _)| matches!(place, Place::Wide(_)))
            .count();
        let largest = |of: fn((i32, i32, u32, u32)) -> u64| narrow().map(of).max().unwrap_or(0);
        let lon_of = |lon: i32| (i64::from(lon) - i64::from(west)) as u64;
        let lat_of = |lat: i32| (i64::from(lat) - i64::from(south)) as u64;
        let bits = Bits {
            lon: bits_for(
                narrow()
                    .map(|(lon, ..)| lon_of(lon))
                    .max()
                    .unwrap_or(0)
                    .max(wide as u64),
            ),
            lat: bits_for(narrow().map(|(_, lat, ..)| lat_of(lat)).max().unwrap_or(0)),
            width: bits_for(largest(|(_, _, width, _)| u64::from(width))),
            height: bits_for(largest(|(.., height)| u64::from(height)) + 1),
            record: bits_for(
                places
                    .iter()
                    .map(|(_, record)| u64::from(record - first))
                    .max()
                    .unwrap_or(0),
            ),
        };
        let elsewhere = (1u64 << bits.height) - 1;
        let mut block = Self {
            head: Head {
                at: 0,
                lon: west,
                lat: south,
                record: first,
                wide: 0,
                bits,
            },
            rows: Vec::with_capacity((places.len() as u64 * bits.row()).div_ceil(8) as usize),
            wide: Vec::with_capacity(wide),
            held,
        };
        let mut word = 0u128;
        let mut filled = 0u32;
        for (place, record) in places {
            let (lon, lat, width, height) = match *place {
                Place::Nowhere => (0, 0, 0, elsewhere),
                Place::Wide(extent) => {
                    block.wide.push(extent);
                    (block.wide.len() as u64, 0, 0, elsewhere)
                }
                Place::Narrow {
                    lon,
                    lat,
                    width,
                    height,
                } => (
                    lon_of(lon),
                    lat_of(lat),
                    u64::from(width),
                    u64::from(height),
                ),
            };
            for (value, bits) in [
                (lon, bits.lon),
                (lat, bits.lat),
                (width, bits.width),
                (height, bits.height),
                (u64::from(record - first), bits.record),
            ] {
                word |= u128::from(value) << filled;
                filled += u32::from(bits);
                while filled >= 8 {
                    block.rows.push(word as u8);
                    word >>= 8;
                    filled -= 8;
                }
            }
        }
        if filled > 0 {
            block.rows.push(word as u8);
        }
        block
    }
}

pub(crate) struct Built {
    pub(crate) wide: Vec<u8>,
    pub(crate) boxes: Vec<u8>,
}

pub(crate) fn write(segment: &SegmentReader, out: &mut impl Write) -> Result<Built> {
    let columns = Columns::read(segment)?;
    let documents = segment.max_doc();
    let blocks = documents.div_ceil(BLOCK_DOCS);
    let mut built = Built {
        wide: Vec::new(),
        boxes: Vec::with_capacity(blocks as usize * BOX_BYTES),
    };
    let mut heads = Vec::with_capacity(blocks as usize * HEAD_BYTES);
    let mut at = 0;
    for first in (0..blocks).step_by(BATCH_BLOCKS as usize) {
        let batch = (first..blocks.min(first + BATCH_BLOCKS))
            .into_par_iter()
            .map(|block| {
                let start = block * BLOCK_DOCS;
                columns.block(start..documents.min(start + BLOCK_DOCS))
            })
            .collect::<Result<Vec<_>>>()?;
        for block in batch {
            Head {
                at,
                wide: u32::try_from(built.wide.len() / BOX_BYTES)?,
                ..block.head
            }
            .put(&mut heads);
            for extent in block.wide {
                put_box(&mut built.wide, extent);
            }
            put_box(&mut built.boxes, block.held);
            out.write_all(&block.rows)?;
            at += u64::try_from(block.rows.len())?;
        }
    }
    out.write_all(&[0; ROW_SPAN])?;
    out.write_all(&heads)?;
    out.write_all(&u64::from(documents).to_le_bytes())?;
    Ok(built)
}

pub(crate) fn drop_columns(
    source: &MmapDirectory,
    target: &ManagedDirectory,
    file: &Path,
) -> Result<()> {
    let unreadable =
        |error: &dyn fmt::Display| Error::Inconsistent(format!("text index file: {error}"));
    let opened = source.open_read(file).map_err(|error| unreadable(&error))?;
    let (_, body) = Footer::extract_footer(opened)?;
    let body = body.read_bytes()?;
    let malformed = || Error::Decode("a text index column file is malformed");
    let (rest, tail) = body
        .as_slice()
        .split_last_chunk::<20>()
        .ok_or_else(malformed)?;
    let (names_len, tail) = tail.split_first_chunk::<8>().ok_or_else(malformed)?;
    let names_at = usize::try_from(u64::from_le_bytes(*names_len))
        .ok()
        .and_then(|len| rest.len().checked_sub(len))
        .ok_or_else(malformed)?;
    let names = Dictionary::<RangeSSTable>::from_bytes(body.slice(names_at..rest.len()))?;
    let mut write = target
        .open_write(file)
        .map_err(|error| unreadable(&error))?;
    let mut kept = Dictionary::<RangeSSTable>::builder(Vec::new())?;
    let mut written = 0;
    let mut stream = names.stream()?;
    while stream.advance() {
        let name = stream
            .key()
            .split_last_chunk::<2>()
            .ok_or_else(malformed)?
            .0;
        if PACKED_FIELDS.iter().any(|field| field.as_bytes() == name) {
            continue;
        }
        let range = stream.value();
        let data = usize::try_from(range.start)
            .ok()
            .zip(usize::try_from(range.end).ok())
            .and_then(|(start, end)| rest[..names_at].get(start..end))
            .ok_or_else(malformed)?;
        write.write_all(data)?;
        let end = written + u64::try_from(data.len())?;
        kept.insert(stream.key(), &(written..end))?;
        written = end;
    }
    let kept = kept.finish()?;
    write.write_all(&kept)?;
    write.write_all(&u64::try_from(kept.len())?.to_le_bytes())?;
    write.write_all(tail)?;
    write.terminate()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tantivy::{Index, IndexWriter, TantivyDocument, schema::FAST};

    #[test]
    fn rows_give_back_every_place_and_record_whatever_its_size() {
        let limit = WIDE_FROM as i32;
        let extents = [
            Some([1, 2, 1, 2]),
            None,
            Some([-10, -20, -10 + limit - 1, -20 + limit - 1]),
            Some([-10, -20, -10 + limit, -20]),
            Some([-10, -20, -10, -20 + limit]),
            Some([-1_800_000_000, -900_000_000, 1_800_000_000, 900_000_000]),
            Some([1_799_999_000, 5, -1_799_999_000, 6]),
        ];
        let mut schema = tantivy::schema::Schema::builder();
        let record = schema.add_u64_field(RECORD_ID_FIELD, FAST);
        let sides = [MIN_LON_FIELD, MIN_LAT_FIELD, MAX_LON_FIELD, MAX_LAT_FIELD]
            .map(|name| schema.add_i64_field(name, FAST));
        let index = Index::create_in_ram(schema.build());
        let mut writer: IndexWriter = index
            .writer_with_num_threads(1, 15_000_000)
            .expect("writer");
        for doc in 0..BLOCK_DOCS + 7 {
            let mut document = TantivyDocument::default();
            document.add_u64(record, u64::from(doc) * 3);
            if let Some(extent) = extents[doc as usize % 7] {
                for (field, side) in sides.into_iter().zip(extent) {
                    document.add_i64(field, side.into());
                }
            }
            writer.add_document(document).expect("add");
        }
        writer.commit().expect("commit");
        let searcher = index.reader().expect("reader").searcher();
        let rows = Rows::of_segment(searcher.segment_reader(0));
        for doc in 0..BLOCK_DOCS + 7 {
            assert_eq!(rows.record_id(doc), u64::from(doc) * 3);
            assert_eq!(rows.extent(doc), extents[doc as usize % 7], "{doc}");
        }
        assert_eq!(rows.boxes().len(), 2);
        assert_eq!(rows.narrow_block_extent(0), None);
        assert_eq!(rows.narrow_block_extent(BLOCK_DOCS), None);
        assert!(Rows::new(rows.rows.clone(), rows.wide.clone(), rows.boxes, BLOCK_DOCS).is_err());
    }
}
