use std::{cell::Cell, cmp::Ordering};

use tantivy::{
    DocAddress, DocId, DocSet, Score, Searcher, SegmentReader, TERMINATED,
    index::SegmentId,
    query::{Query, Weight},
};

use super::{
    Request,
    best_first::BestFirst,
    near::Ranges,
    rank_window::{RankKey, RankKeys, SegmentFocus, SegmentRankKeys},
};
use crate::error::Result;

const CHECK_EVERY: usize = 4_096;
const LEAD_ROOM: u64 = CHECK_EVERY as u64;

#[derive(Clone, Copy)]
pub(super) struct Leads<'a> {
    listed: Option<(&'a BestFirst, &'a dyn Query)>,
}

impl<'a> Leads<'a> {
    #[cfg(test)]
    pub(super) const NONE: Self = Self { listed: None };

    pub(super) fn of(lists: Option<&'a BestFirst>, query: &'a dyn Query) -> Self {
        Self {
            listed: lists.map(|lists| (lists, query)),
        }
    }

    fn documents(&self, segment: &SegmentReader) -> Result<Vec<DocId>> {
        match self.listed {
            Some((lists, query)) if lists.lists(segment) => lists.of_query(query, segment),
            _ => Ok(Vec::new()),
        }
    }
}

thread_local! {
    static PASSED: Cell<u64> = const { Cell::new(0) };
    static ROOM: Cell<u64> = const { Cell::new(u64::MAX) };
    static READ_LIMIT: Cell<u64> = const { Cell::new(u64::MAX) };
}

pub(super) fn pass(documents: u64) -> bool {
    let passed = PASSED.get().saturating_add(documents);
    PASSED.set(passed);
    passed < ROOM.get() && crate::pack::record_store::reads() < READ_LIMIT.get()
}

pub(super) struct Top<K> {
    entries: Vec<(K, DocAddress)>,
    worst: Option<K>,
    window: usize,
}

impl<K: PartialOrd + Clone> Top<K> {
    pub(super) fn new(window: usize) -> Self {
        Self {
            entries: Vec::new(),
            worst: None,
            window,
        }
    }

    pub(super) fn admits(&self, key: &K) -> bool {
        self.window > 0
            && self
                .worst
                .as_ref()
                .is_none_or(|worst| key.partial_cmp(worst) == Some(Ordering::Greater))
    }

    pub(super) fn offer(&mut self, key: K, address: DocAddress) {
        if !self.admits(&key) {
            return;
        }
        self.entries.push((key, address));
        if self.entries.len() >= 2 * self.window {
            self.settle();
            self.worst = self.entries.last().map(|(key, _)| key.clone());
        }
    }

    pub(super) fn into_sorted(mut self) -> Vec<(K, DocAddress)> {
        self.settle();
        self.entries
    }

    fn settle(&mut self) {
        self.entries.sort_by(|(left, left_at), (right, right_at)| {
            right
                .partial_cmp(left)
                .unwrap_or(Ordering::Equal)
                .then_with(|| left_at.cmp(right_at))
        });
        self.entries.truncate(self.window);
    }
}

pub(super) struct Ranked<'a> {
    keys: &'a RankKeys<'a>,
    searcher: &'a Searcher,
    top: Top<RankKey>,
    bound: Option<RankKey>,
    segment: Option<(u32, SegmentRankKeys, Option<SegmentFocus>)>,
}

impl<'a> Ranked<'a> {
    pub(super) fn new(keys: &'a RankKeys<'a>, searcher: &'a Searcher, window: usize) -> Self {
        let ranking = keys.ranking;
        let plain = !(ranking.near_first || ranking.fame_first);
        Self {
            keys,
            searcher,
            top: Top::new(window),
            bound: plain.then(|| bound(0.0, !ranking.postcode.forms.is_empty())),
            segment: None,
        }
    }

    pub(super) fn offer_blocks(&mut self, candidates: &[(Score, DocAddress)]) -> Result<()> {
        for block in candidates.chunks(64) {
            if let Some(bound) = &mut self.bound
                && self.top.worst.is_some()
            {
                bound.text_score = block
                    .iter()
                    .fold(Score::NEG_INFINITY, |best, (score, _)| best.max(*score));
                if !self.top.admits(bound) {
                    continue;
                }
            }
            for &(score, address) in block {
                self.offer(address, score)?;
            }
        }
        Ok(())
    }

    pub(super) fn offer(&mut self, address: DocAddress, score: Score) -> Result<()> {
        if let Some(bound) = &mut self.bound {
            bound.text_score = score;
            if !self.top.admits(bound) {
                return Ok(());
            }
        }
        if self
            .segment
            .as_ref()
            .is_none_or(|(ord, _, _)| *ord != address.segment_ord)
        {
            let mut keys = self
                .keys
                .segment(self.searcher.segment_reader(address.segment_ord))?;
            let focus = if self.keys.ranking.near_first {
                None
            } else {
                keys.focus.take()
            };
            self.segment = Some((address.segment_ord, keys, focus));
        }
        let Some((_, keys, focus)) = &mut self.segment else {
            return Ok(());
        };
        let worst = self.bound.as_ref().and(self.top.worst.as_ref());
        let minimum = worst
            .filter(|key| key.house_level)
            .map_or(0, |key| key.postcode_agreement);
        let key = keys.address_key(address.doc_id, score, minimum);
        if worst.is_some_and(|worst| key.cmp_evidence(worst).is_lt()) {
            return Ok(());
        }
        let mut key = keys.complete(address.doc_id, key);
        if let Some(focus) = focus {
            key.nearness = u8::MAX;
            if !self.top.admits(&key) {
                return Ok(());
            }
            key.nearness = focus.nearness(address.doc_id);
        }
        self.top.offer(key, address);
        Ok(())
    }

    pub(super) fn into_sorted(self) -> Vec<(RankKey, DocAddress)> {
        self.top.into_sorted()
    }
}

pub(super) fn bound(text_score: Score, postcode: bool) -> RankKey {
    let mut bound = RankKey::text(text_score);
    bound.postcode_agreement = if postcode { u8::MAX } else { 0 };
    bound.name_words = 0;
    bound.prominence = u64::MAX;
    bound.place_rank = 0;
    bound.nearness = u8::MAX;
    bound.poi_prominence = u64::MAX;
    bound
}

pub(super) fn walk(
    searcher: &Searcher,
    weight: &dyn Weight,
    ranges: Option<&Ranges>,
    request: &Request,
    leads: Leads<'_>,
    mut visit: impl FnMut(DocAddress, Score) -> Result<()>,
) -> Result<bool> {
    struct Restore(u64, u64, u64);
    impl Drop for Restore {
        fn drop(&mut self) {
            PASSED.set(self.0);
            ROOM.set(self.1);
            READ_LIMIT.set(self.2);
        }
    }
    let _restore = Restore(
        PASSED.replace(0),
        ROOM.replace(room(request)),
        READ_LIMIT.replace(request.read_limit()),
    );
    let charge = |documents: usize| {
        request.walk(documents);
        request.walk(usize::try_from(PASSED.replace(0)).unwrap_or(usize::MAX));
        ROOM.set(room(request));
    };
    let every = [(0, TERMINATED)];
    let runs_of = |segment: &SegmentId| -> &[(DocId, DocId)] {
        match ranges {
            Some(ranges) => ranges.runs(segment),
            None => &every,
        }
    };
    let mut outside = false;
    let mut seen = 0usize;
    let mut charged = 0usize;
    let mut unwalked = vec![0; searcher.segment_readers().len()];
    let mut cut = false;
    'segments: {
        for (ord, reader) in searcher.segment_readers().iter().enumerate() {
            let runs = runs_of(&reader.segment_id());
            if runs.is_empty() {
                outside = true;
                continue;
            }
            let alive = reader.alive_bitset();
            let mut scorer = weight.scorer(reader, 1.0)?;
            let mut doc = scorer.doc();
            for &(start, end) in runs {
                if doc < start {
                    outside = true;
                    doc = scorer.seek(start);
                }
                while doc < end {
                    if seen.is_multiple_of(CHECK_EVERY) {
                        crate::stop::check()?;
                        charge(seen - charged);
                        charged = seen;
                        if request.spent() {
                            unwalked[ord] = doc;
                            cut = true;
                            break 'segments;
                        }
                    }
                    seen += 1;
                    if alive.is_none_or(|alive| alive.is_alive(doc)) {
                        visit(DocAddress::new(ord as u32, doc), scorer.score())?;
                    }
                    doc = scorer.advance();
                }
            }
            if doc != TERMINATED {
                outside = true;
            }
            unwalked[ord] = TERMINATED;
        }
    }
    charge(seen - charged);
    if cut {
        for (ord, reader) in searcher.segment_readers().iter().enumerate() {
            let runs = runs_of(&reader.segment_id());
            let leads = leads.documents(reader)?;
            if leads.is_empty() {
                continue;
            }
            PASSED.set(0);
            ROOM.set(LEAD_ROOM);
            let alive = reader.alive_bitset();
            let mut scorer = weight.scorer(reader, 1.0)?;
            let mut doc = scorer.doc();
            for &lead in leads.iter().filter(|lead| {
                **lead >= unwalked[ord]
                    && runs
                        .get(runs.partition_point(|(_, end)| end <= *lead))
                        .is_some_and(|(start, _)| start <= *lead)
            }) {
                if doc < lead {
                    doc = scorer.seek(lead);
                }
                if doc == TERMINATED {
                    break;
                }
                if doc == lead && alive.is_none_or(|alive| alive.is_alive(doc)) {
                    visit(DocAddress::new(ord as u32, doc), scorer.score())?;
                }
            }
        }
    }
    Ok(outside)
}

fn room(request: &Request) -> u64 {
    u64::try_from(request.room()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::random::SplitMix64;

    fn shuffled(count: u32) -> Vec<(u32, DocAddress)> {
        let mut random = SplitMix64(7);
        let mut entries = (0..count)
            .map(|at| (random.below(37) as u32, DocAddress::new(at / 500, at % 500)))
            .collect::<Vec<_>>();
        random.shuffle(&mut entries);
        entries
    }

    #[test]
    fn keeps_what_a_full_sort_keeps() {
        let entries = shuffled(3_000);
        let mut arrived = entries.clone();
        arrived.sort_by_key(|(_, address)| *address);
        for window in [1, 2, 7, 64, 1_024, 5_000] {
            let mut top = Top::new(window);
            for (key, address) in &arrived {
                top.offer(*key, *address);
            }
            let mut expected = entries.clone();
            expected.sort_by(|(left, left_at), (right, right_at)| {
                right.cmp(left).then_with(|| left_at.cmp(right_at))
            });
            expected.truncate(window);
            assert_eq!(top.into_sorted(), expected, "window {window}");
        }
    }

    #[test]
    fn an_empty_window_keeps_nothing() {
        let mut top = Top::new(0);
        top.offer(1u32, DocAddress::new(0, 0));
        assert!(top.into_sorted().is_empty());
    }

    #[test]
    fn the_text_bound_is_never_below_a_plain_key() {
        let mut random = SplitMix64(7);
        for numbered in [false, true] {
            for postcode in [false, true] {
                for _ in 0..20_000 {
                    let text_score = (random.next() % 1_000) as Score / 7.0;
                    let mut key = RankKey::text(text_score);
                    key.name_words = random.next() as u8;
                    key.place_rank = random.next() as u8;
                    key.nearness = random.next() as u8;
                    match random.next() % 2 {
                        0 => key.prominence = random.next() >> (random.next() % 64),
                        _ => key.poi_prominence = random.next() >> (random.next() % 64),
                    }
                    if numbered && random.next().is_multiple_of(2) {
                        key.house_level = random.next().is_multiple_of(2);
                        key.stated = false;
                    }
                    if postcode {
                        key.postcode_agreement = random.next() as u8;
                    }
                    let bound = bound(text_score, postcode);
                    assert!(
                        bound.partial_cmp(&key).is_some_and(Ordering::is_ge),
                        "{bound:?} is below {key:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn tantivy_top_docs_misses_the_best_hit_of_a_term_on_a_field_without_fieldnorms() {
        use tantivy::{
            Index, IndexWriter, Term,
            collector::TopDocs,
            doc,
            query::{BooleanQuery, EnableScoring, Occur, Query, TermQuery},
            schema::{IndexRecordOption, Schema, TextFieldIndexing, TextOptions},
        };

        const DOCUMENTS: u32 = 1_000;
        const BEST: u32 = 700;
        let mut schema = Schema::builder();
        let text = schema.add_text_field(
            "text",
            TextOptions::default().set_indexing_options(
                TextFieldIndexing::default()
                    .set_tokenizer("default")
                    .set_index_option(IndexRecordOption::WithFreqs)
                    .set_fieldnorms(false),
            ),
        );
        let index = Index::create_in_ram(schema.build());
        let mut writer: IndexWriter = index
            .writer_with_num_threads(1, 20_000_000)
            .expect("writer");
        for at in 0..DOCUMENTS {
            let words = if at == BEST {
                "main main main north"
            } else {
                "main north"
            };
            writer.add_document(doc!(text => words)).expect("document");
        }
        writer.commit().expect("commit");
        let searcher = index.reader().expect("reader").searcher();
        assert_eq!(searcher.segment_readers().len(), 1);

        let term = |word: &str| -> Box<dyn Query> {
            Box::new(TermQuery::new(
                Term::from_field_text(text, word),
                IndexRecordOption::WithFreqs,
            ))
        };
        let either = BooleanQuery::new(vec![
            (Occur::Should, term("main")),
            (Occur::Should, term("north")),
        ]);
        let walked = |query: &dyn Query| {
            let weight = query
                .weight(EnableScoring::enabled_from_searcher(&searcher))
                .expect("weight");
            let mut best = (0.0, 0);
            weight
                .for_each(&searcher.segment_readers()[0], &mut |doc, score| {
                    if score > best.0 {
                        best = (score, doc);
                    }
                })
                .expect("walk");
            best.1
        };
        let pruned = |query: &dyn Query| {
            searcher
                .search(query, &TopDocs::with_limit(1))
                .expect("search")[0]
                .1
                .doc_id
        };

        assert_eq!(walked(&*term("main")), BEST);
        assert_eq!(walked(&either), BEST);
        assert_eq!(pruned(&*term("main")), 0);
        assert_eq!(pruned(&either), 0);
    }
}
