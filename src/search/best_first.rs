use std::{
    collections::HashMap,
    io::{BufWriter, Write},
    sync::Arc,
};

use fst::{Map, MapBuilder};
use rayon::prelude::*;
use tantivy::{
    DocAddress, DocId, DocSet, Searcher, SegmentReader, TERMINATED, Term,
    index::{InvertedIndexReader, SegmentId},
    postings::{Postings, TermInfo},
    query::Query,
    schema::{Field, IndexRecordOption},
};

use super::{
    Ranking, SegmentColumns,
    prefix_lists::{keyed_parts, keyed_section},
    rank_window::RankKeys,
    top::Top,
};
use crate::{
    container::{Bytes, Container},
    error::{Error, Result},
    extsort::{Scratch, ScratchFile, flushed},
    pack::{self, candidates::Rows},
    text_index::open_text_index,
};

const SECTION: &str = "best_first";
const VERSION: u32 = 1;
const LABEL: &str = "best-first";

const LISTED_FROM: u32 = 4_096;
const LIST_LEN: usize = 256;
const LISTED_LEADS: usize = 2_048;
const RARE_LEADS: usize = 4_096;
const BATCH_TERMS: usize = 1_024;
const DOC_BYTES: usize = 4;
const COUNT_BITS: u32 = 16;

fn key(field: Field, term: &[u8]) -> Vec<u8> {
    let mut key = Vec::with_capacity(4 + term.len());
    key.extend_from_slice(&field.field_id().to_be_bytes());
    key.extend_from_slice(term);
    key
}

fn one_segment(searcher: &Searcher) -> Result<Option<&SegmentReader>> {
    match searcher.segment_readers() {
        [] => Ok(None),
        [segment] => Ok(Some(segment)),
        segments => Err(Error::Inconsistent(format!(
            "the text index of a Pack has {} segments",
            segments.len()
        ))),
    }
}

pub fn add_to(sealed: &mut pack::SealedPack, scratch: &Arc<Scratch>) -> Result<()> {
    let section = {
        let pack = pack::Reader::open(sealed.path())?;
        let index = open_text_index(pack.container())?;
        let searcher = index.reader()?.searcher();
        write(scratch, pack.container(), &searcher)?
    };
    sealed.add_section_files(&[(SECTION, VERSION, section.path().to_path_buf())])
}

fn write(
    scratch: &Arc<Scratch>,
    container: &Container,
    searcher: &Searcher,
) -> Result<ScratchFile> {
    let mut keys = MapBuilder::new(BufWriter::new(ScratchFile::create(
        scratch,
        LABEL,
        "best-first.keys",
    )?))?;
    let mut lists = BufWriter::new(ScratchFile::create(scratch, LABEL, "best-first.lists")?);
    if let Some(segment) = one_segment(searcher)? {
        let rows = Rows::open(container, segment.max_doc())?;
        let columns = HashMap::from([(segment.segment_id(), SegmentColumns::read(segment, rows)?)]);
        let mut at = 0u64;
        for (field, entry) in searcher.schema().fields() {
            let scored = entry
                .field_type()
                .get_index_record_option()
                .is_some_and(IndexRecordOption::has_freq);
            if !scored {
                continue;
            }
            let index = segment.inverted_index(field)?;
            let mut common = Vec::new();
            let mut terms = index.terms().stream()?;
            while terms.advance() {
                if terms.value().doc_freq >= LISTED_FROM {
                    common.push((key(field, terms.key()), terms.value().clone()));
                }
            }
            for batch in common.chunks(BATCH_TERMS) {
                let best = batch
                    .par_iter()
                    .map(|(_, term)| best_of(segment, &index, &columns, term))
                    .collect::<Result<Vec<_>>>()?;
                for ((key, _), docs) in batch.iter().zip(best) {
                    keys.insert(key, (at << COUNT_BITS) | docs.len() as u64)?;
                    for doc in &docs {
                        lists.write_all(&doc.to_le_bytes())?;
                    }
                    at += docs.len() as u64;
                }
            }
        }
    }
    keyed_section(scratch, LABEL, "best-first.section", keys, &flushed(lists)?)
}

fn best_of(
    segment: &SegmentReader,
    index: &InvertedIndexReader,
    columns: &HashMap<SegmentId, SegmentColumns>,
    term: &TermInfo,
) -> Result<Vec<DocId>> {
    let by_text = Ranking::default();
    let by_fame = Ranking {
        fame_first: true,
        ..Ranking::default()
    };
    let mut orders = Vec::with_capacity(2);
    for ranking in [&by_text, &by_fame] {
        let keys = RankKeys { ranking, columns }.segment(segment)?;
        orders.push((keys, Top::new(LIST_LEN)));
    }
    let mut postings = index.read_postings_from_terminfo(term, IndexRecordOption::WithFreqs)?;
    let mut doc = postings.doc();
    while doc != TERMINATED {
        let frequency = postings.term_freq() as f32;
        for (keys, top) in &mut orders {
            top.offer(keys.score(doc, frequency), DocAddress::new(0, doc));
        }
        doc = postings.advance();
    }
    let mut orders = orders
        .into_iter()
        .map(|(_, top)| top.into_sorted().into_iter());
    let (Some(mut by_text), Some(mut by_fame)) = (orders.next(), orders.next()) else {
        return Ok(Vec::new());
    };
    let mut docs = Vec::with_capacity(LIST_LEN * 2);
    loop {
        let pair = [by_text.next(), by_fame.next()];
        if pair.iter().all(Option::is_none) {
            break;
        }
        for (_, address) in pair.into_iter().flatten() {
            if !docs.contains(&address.doc_id) {
                docs.push(address.doc_id);
            }
        }
    }
    Ok(docs)
}

pub struct BestFirst {
    keys: Map<Bytes>,
    lists: Bytes,
    segment: SegmentId,
    documents: DocId,
}

impl std::fmt::Debug for BestFirst {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BestFirst")
            .field("terms", &self.keys.len())
            .finish_non_exhaustive()
    }
}

impl BestFirst {
    pub fn open(container: &Container, searcher: &Searcher) -> Result<Option<Self>> {
        if !container.sections().contains_key(SECTION) {
            return Ok(None);
        }
        let Some(segment) = one_segment(searcher)? else {
            return Ok(None);
        };
        let (keys, lists) = keyed_parts(&container.section(SECTION, VERSION)?, SECTION)?;
        Ok(Some(Self {
            keys,
            lists,
            segment: segment.segment_id(),
            documents: segment.max_doc(),
        }))
    }

    pub(super) fn lists(&self, segment: &SegmentReader) -> bool {
        self.segment == segment.segment_id()
    }

    pub(super) fn of_query(
        &self,
        query: &dyn Query,
        segment: &SegmentReader,
    ) -> Result<Vec<DocId>> {
        let mut lists = Vec::new();
        let mut rare = Vec::new();
        query.query_terms(&mut |term: &Term, _| match self
            .keys
            .get(key(term.field(), term.serialized_value_bytes()))
        {
            Some(list) => lists.push(list),
            None => rare.push(term),
        });
        lists.sort_unstable();
        lists.dedup();
        let mut found = Vec::new();
        let each = (LISTED_LEADS / lists.len().max(1)).max(1);
        for list in lists {
            self.read(list, each, &mut found)?;
        }
        let mut unlisted = Vec::with_capacity(rare.len());
        for term in rare {
            let index = segment.inverted_index(term.field())?;
            if let Some(info) = index.get_term_info(term)? {
                unlisted.push((info.doc_freq, index, info));
            }
        }
        unlisted.sort_unstable_by_key(|(documents, ..)| *documents);
        let mut room = RARE_LEADS;
        for (documents, index, info) in unlisted {
            let Some(left) = room.checked_sub(documents as usize) else {
                break;
            };
            room = left;
            let mut postings =
                index.read_postings_from_terminfo(&info, IndexRecordOption::Basic)?;
            let mut doc = postings.doc();
            while doc != TERMINATED {
                found.push(doc);
                doc = postings.advance();
            }
        }
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    fn read(&self, list: u64, best: usize, found: &mut Vec<DocId>) -> Result<()> {
        let corrupt = |detail: String| Error::Inconsistent(format!("{SECTION} {detail}"));
        let count = (list & ((1 << COUNT_BITS) - 1)).min(best as u64);
        let docs = usize::try_from(list >> COUNT_BITS)
            .ok()
            .zip(usize::try_from(count).ok())
            .and_then(|(start, count)| {
                let start = start.checked_mul(DOC_BYTES)?;
                let end = start.checked_add(count.checked_mul(DOC_BYTES)?)?;
                self.lists.get(start..end)
            })
            .ok_or_else(|| {
                corrupt(format!(
                    "keeps a list of {count} documents at {}, past its {} bytes of lists",
                    list >> COUNT_BITS,
                    self.lists.len()
                ))
            })?;
        for doc in docs.as_chunks::<DOC_BYTES>().0 {
            let doc = DocId::from_le_bytes(*doc);
            if doc >= self.documents {
                return Err(corrupt(format!(
                    "lists document {doc}, but the text index has {} documents",
                    self.documents
                )));
            }
            found.push(doc);
        }
        Ok(())
    }
}
