use std::sync::{Arc, OnceLock};

use tantivy::{
    DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError,
    columnar::Column,
    query::{ConstScorer, EnableScoring, Explanation, Query, Scorer, Weight},
};

use super::{HashMap, SegmentColumns, SegmentId, context::explain_match};

const WIDTH: u32 = 64;

#[derive(Clone, Default)]
pub(super) struct Directory(Arc<OnceLock<Vec<Block>>>);

struct Block {
    last: DocId,
    bands: u64,
}

fn band(number: u64) -> u32 {
    if number < 2 {
        return number as u32;
    }
    let power = number.ilog2();
    (2 * power + ((number >> (power - 1)) & 1) as u32).min(63)
}

fn mask(low: u64, high: u64) -> u64 {
    (u64::MAX << band(low)) & (u64::MAX >> (63 - band(high)))
}

impl Directory {
    fn blocks(&self, start: &Column, end: &Column) -> &[Block] {
        self.0.get_or_init(|| {
            let count = start.values.num_vals();
            let mut last: Vec<_> = (0..count.div_ceil(WIDTH))
                .map(|i| (i * WIDTH).saturating_add(WIDTH - 1).min(count - 1))
                .collect();
            start.index.select_batch_in_place(0, &mut last);
            last.into_iter()
                .enumerate()
                .map(|(i, last)| {
                    let first = i as u32 * WIDTH;
                    let bands = (first..first.saturating_add(WIDTH).min(count))
                        .fold(0, |bits, row| {
                            bits | mask(start.values.get_val(row), end.values.get_val(row))
                        });
                    Block { last, bands }
                })
                .collect()
        })
    }
}

#[derive(Clone)]
pub(super) struct Houses {
    number: u64,
    columns: Arc<HashMap<SegmentId, SegmentColumns>>,
}

impl std::fmt::Debug for Houses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("HouseRanges").field(&self.number).finish()
    }
}

impl Houses {
    pub(super) fn new(number: u32, columns: &Arc<HashMap<SegmentId, SegmentColumns>>) -> Self {
        Self {
            number: number.into(),
            columns: Arc::clone(columns),
        }
    }
}

impl Query for Houses {
    fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        Ok(Box::new(self.clone()))
    }
}

impl Weight for Houses {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let columns = self
            .columns
            .get(&reader.segment_id())
            .ok_or_else(|| TantivyError::InvalidArgument("missing house range columns".into()))?;
        let start = columns.interpolation_start.clone();
        let end = columns.interpolation_end.clone();
        if start.values.num_vals() != end.values.num_vals() {
            return Err(TantivyError::InvalidArgument(
                "unpaired house range endpoints".into(),
            ));
        }
        let mut cursor = Cursor {
            start,
            end,
            number: self.number,
            directory: columns.house_ranges.clone(),
            next: 0,
            docs: Vec::new(),
            pos: 0,
        };
        cursor.refill(0);
        Ok(Box::new(ConstScorer::new(cursor, boost)))
    }

    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        explain_match(self, reader, doc, "HouseRanges")
    }
}

struct Cursor {
    start: Column,
    end: Column,
    number: u64,
    directory: Directory,
    next: usize,
    docs: Vec<DocId>,
    pos: usize,
}

impl Cursor {
    fn refill(&mut self, target: DocId) -> DocId {
        self.docs.clear();
        self.pos = 0;
        let blocks = self.directory.blocks(&self.start, &self.end);
        if blocks
            .get(self.next)
            .is_some_and(|block| block.last < target)
        {
            self.next += blocks[self.next..].partition_point(|block| block.last < target);
        }
        let bit = 1 << band(self.number);
        while let Some(block) = blocks.get(self.next) {
            let first = self.next as u32 * WIDTH;
            self.next += 1;
            if block.bands & bit == 0 {
                continue;
            }
            let end = first
                .saturating_add(WIDTH)
                .min(self.start.values.num_vals());
            for row in first..end {
                if self.start.values.get_val(row) <= self.number
                    && self.number <= self.end.values.get_val(row)
                {
                    self.docs.push(row);
                }
            }
            if self.docs.is_empty() {
                continue;
            }
            self.start.index.select_batch_in_place(0, &mut self.docs);
            self.pos = self.docs.partition_point(|&doc| doc < target);
            if self.pos < self.docs.len() {
                return self.docs[self.pos];
            }
            self.docs.clear();
        }
        TERMINATED
    }
}

impl DocSet for Cursor {
    fn doc(&self) -> DocId {
        self.docs.get(self.pos).copied().unwrap_or(TERMINATED)
    }
    fn advance(&mut self) -> DocId {
        self.pos += 1;
        if self.pos < self.docs.len() {
            self.docs[self.pos]
        } else {
            self.refill(0)
        }
    }
    fn seek(&mut self, target: DocId) -> DocId {
        if self.doc() >= target {
            return self.doc();
        }
        self.pos = self.docs.partition_point(|&doc| doc < target);
        if self.pos < self.docs.len() {
            self.docs[self.pos]
        } else {
            self.refill(target)
        }
    }
    fn size_hint(&self) -> u32 {
        self.start.num_docs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tantivy::{
        Index, TantivyDocument,
        schema::{FAST, Schema},
    };

    #[test]
    fn sparse_blocks_match_exhaustive_ranges_after_seeks() -> tantivy::Result<()> {
        let mut schema = Schema::builder();
        let start = schema.add_u64_field("start", FAST);
        let end = schema.add_u64_field("end", FAST);
        let index = Index::create_in_ram(schema.build());
        let mut writer = index.writer_with_num_threads::<TantivyDocument>(1, 16_000_000)?;
        let mut spans = Vec::new();
        for doc in 0..521u32 {
            let mut row = TantivyDocument::default();
            if doc % 3 == 1 {
                let low = if doc < 200 {
                    u64::from(doc)
                } else {
                    10_000 + u64::from(doc)
                };
                let high = if doc == 520 {
                    u64::from(u32::MAX)
                } else {
                    low + 16
                };
                row.add_u64(start, low);
                row.add_u64(end, high);
                spans.push((doc, low, high));
            }
            writer.add_document(row)?;
        }
        writer.commit()?;
        let searcher = index.reader()?.searcher();
        let fields = searcher.segment_reader(0).fast_fields();
        let directory = Directory::default();
        for number in [
            0,
            1,
            16,
            192,
            203,
            777,
            10203,
            10394,
            10520,
            u64::from(u32::MAX),
        ] {
            for offset in [0, 1, 64, 191, 192, 390, 520, 521] {
                let mut cursor = Cursor {
                    start: fields.u64("start")?,
                    end: fields.u64("end")?,
                    directory: directory.clone(),
                    number,
                    docs: Vec::new(),
                    pos: 0,
                    next: 0,
                };
                cursor.refill(0);
                let mut got = Vec::new();
                let mut doc = cursor.seek(offset);
                while doc != TERMINATED {
                    got.push(doc);
                    doc = cursor.advance();
                }
                let expected: Vec<_> = spans
                    .iter()
                    .filter_map(|&(id, lo, hi)| {
                        (id >= offset && lo <= number && number <= hi).then_some(id)
                    })
                    .collect();
                assert_eq!(got, expected);
            }
        }
        Ok(())
    }
}
