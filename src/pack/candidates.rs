use std::{fmt, io::Write, ops::Range, path::Path};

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
pub(crate) const CANDIDATES_VERSION: u32 = 1;

pub(crate) const BLOCK_DOCS: u32 = 1_024;
const BATCH_BLOCKS: u32 = 1_024;
const ROW_BYTES: usize = 18;
const BOX_BYTES: usize = 16;
const NO_BOX: [i32; 4] = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];

const ELSEWHERE: u32 = (1 << 24) - 1;
const NOWHERE: u32 = u32::MAX;

const PACKED_FIELDS: [&str; 5] = [
    RECORD_ID_FIELD,
    MIN_LON_FIELD,
    MIN_LAT_FIELD,
    MAX_LON_FIELD,
    MAX_LAT_FIELD,
];

#[derive(Clone)]
pub(crate) struct Rows {
    rows: Bytes,
    wide: Bytes,
    boxes: Bytes,
}

impl fmt::Debug for Rows {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Rows")
            .field("documents", &(self.rows.len() / ROW_BYTES))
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
        if rows.len() != documents as usize * ROW_BYTES
            || boxes.len() != documents.div_ceil(BLOCK_DOCS) as usize * BOX_BYTES
            || !wide.len().is_multiple_of(BOX_BYTES)
        {
            return Err(Error::Inconsistent(
                "candidate rows do not cover the text index documents".into(),
            ));
        }
        Ok(Self { rows, wide, boxes })
    }

    #[inline]
    fn bytes(&self, doc: DocId) -> &[u8; ROW_BYTES] {
        &self.rows.as_chunks::<ROW_BYTES>().0[doc as usize]
    }

    #[inline]
    pub(crate) fn record_id(&self, doc: DocId) -> RowIndex {
        let bytes = self.bytes(doc);
        u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]).into()
    }

    #[inline]
    pub(crate) fn extent(&self, doc: DocId) -> Option<[i32; 4]> {
        let bytes = self.bytes(doc);
        let lon = [bytes[0], bytes[1], bytes[2], bytes[3]];
        let width = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], 0]);
        if width == ELSEWHERE {
            let at = u32::from_le_bytes(lon);
            return (at != NOWHERE)
                .then(|| get_box(&self.wide.as_chunks::<BOX_BYTES>().0[at as usize]));
        }
        let lon = i32::from_le_bytes(lon);
        let lat = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let height = u32::from_le_bytes([bytes[11], bytes[12], bytes[13], 0]);
        Some([
            lon,
            lat,
            lon.wrapping_add_unsigned(width),
            lat.wrapping_add_unsigned(height),
        ])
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
        let mut block = Block {
            rows: Vec::with_capacity(docs.len() * ROW_BYTES),
            wide: Vec::new(),
            held: NO_BOX,
        };
        for doc in docs {
            block.add(self, doc)?;
        }
        Ok(block)
    }
}

struct Block {
    rows: Vec<u8>,
    wide: Vec<(usize, [i32; 4])>,
    held: [i32; 4],
}

impl Block {
    fn add(&mut self, columns: &Columns, doc: DocId) -> Result<()> {
        let record_id = columns
            .record_id
            .first(doc)
            .ok_or_else(|| Error::Inconsistent("a text index document names no record".into()))?;
        let mut place = [u8::MAX; 14];
        if let Some(extent) = columns.extent(doc)? {
            let [min_lon, min_lat, max_lon, max_lat] = extent;
            let [a, b, c, d] = self.held;
            self.held = [
                a.min(min_lon),
                b.min(min_lat),
                c.max(max_lon),
                d.max(max_lat),
            ];
            let span = |low: i32, high: i32| {
                u32::try_from(i64::from(high) - i64::from(low))
                    .ok()
                    .filter(|span| *span < ELSEWHERE)
            };
            if let (Some(width), Some(height)) = (span(min_lon, max_lon), span(min_lat, max_lat)) {
                place[..4].copy_from_slice(&min_lon.to_le_bytes());
                place[4..8].copy_from_slice(&min_lat.to_le_bytes());
                place[8..11].copy_from_slice(&width.to_le_bytes()[..3]);
                place[11..].copy_from_slice(&height.to_le_bytes()[..3]);
            } else {
                self.wide.push((self.rows.len(), extent));
            }
        }
        self.rows.extend_from_slice(&place);
        self.rows
            .extend_from_slice(&u32::try_from(record_id)?.to_le_bytes());
        Ok(())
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
    for first in (0..blocks).step_by(BATCH_BLOCKS as usize) {
        let batch = (first..blocks.min(first + BATCH_BLOCKS))
            .into_par_iter()
            .map(|block| {
                let start = block * BLOCK_DOCS;
                columns.block(start..documents.min(start + BLOCK_DOCS))
            })
            .collect::<Result<Vec<_>>>()?;
        for mut block in batch {
            for (at, extent) in block.wide {
                let index = u32::try_from(built.wide.len() / BOX_BYTES)?;
                block.rows[at..at + 4].copy_from_slice(&index.to_le_bytes());
                put_box(&mut built.wide, extent);
            }
            put_box(&mut built.boxes, block.held);
            out.write_all(&block.rows)?;
        }
    }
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
        let limit = ELSEWHERE as i32;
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
        assert!(Rows::new(rows.rows.clone(), rows.wide.clone(), rows.boxes, BLOCK_DOCS).is_err());
    }
}
