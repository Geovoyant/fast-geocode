use std::{io::BufRead, path::Path, sync::Arc};

use crate::{
    error::{Error, Result},
    memory::{Budget, Reservation},
};

const PAGE_ITEMS: usize = 1 << 16;
const WORD_ITEMS: usize = u64::BITS as usize;
const PAGES: usize = 1 << (u32::BITS - PAGE_ITEMS.ilog2());

#[derive(Debug)]
struct Page {
    ranked: Box<[(u64, u32)]>,
    importance: Box<[u8]>,
}

impl Page {
    fn of(values: &[u8]) -> Self {
        let mut before = 0;
        let ranked = values
            .chunks(WORD_ITEMS)
            .map(|values| {
                let word = values
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| **value > 0)
                    .fold(0, |word, (bit, _)| word | (1_u64 << bit));
                let start = before;
                before += word.count_ones();
                (word, start)
            })
            .collect();
        let importance = values.iter().copied().filter(|value| *value > 0).collect();
        Self { ranked, importance }
    }

    fn get(&self, item: usize) -> u8 {
        let (word, start) = self.ranked[item / WORD_ITEMS];
        let bit = 1_u64 << (item % WORD_ITEMS);
        if word & bit == 0 {
            return 0;
        }
        self.importance[start as usize + (word & (bit - 1)).count_ones() as usize]
    }

    fn bytes(&self) -> usize {
        size_of_val(&*self.ranked) + self.importance.len()
    }
}

#[derive(Debug)]
pub struct QRank {
    pages: Vec<Option<Page>>,
    len: usize,
    _memory: Reservation,
}

impl QRank {
    pub fn load(path: &Path, budget: &Arc<Budget>) -> Result<Self> {
        Self::read(super::addresses::open(path)?, budget)
    }

    fn read(mut reader: impl BufRead, budget: &Arc<Budget>) -> Result<Self> {
        let malformed = || Error::Decode("a QRank row is not Entity,QRank");
        let mut values: Vec<Option<Box<[u8]>>> = vec![None; PAGES];
        let mut value_memory = Reservation::empty(budget);
        let mut line = String::new();
        let mut first = true;
        while reader.read_line(&mut line)? > 0 {
            let row = line.trim_end();
            if !(std::mem::take(&mut first) && row.starts_with("Entity")) {
                let (entity, rank) = row.split_once(',').ok_or_else(malformed)?;
                let item = entity
                    .strip_prefix('Q')
                    .and_then(|item| item.parse::<u32>().ok())
                    .ok_or_else(malformed)? as usize;
                let rank = rank.trim().parse().map_err(|_| malformed())?;
                let page = values[item / PAGE_ITEMS].get_or_insert_with(|| {
                    value_memory.force_grow(PAGE_ITEMS);
                    vec![0; PAGE_ITEMS].into()
                });
                page[item % PAGE_ITEMS] = importance(rank);
            }
            line.clear();
        }
        let pages: Vec<_> = values
            .into_iter()
            .map(|values| values.map(|values| Page::of(&values)))
            .collect();
        let loaded = || pages.iter().flatten();
        Ok(Self {
            len: loaded().map(|page| page.importance.len()).sum(),
            _memory: Reservation::forced(budget, loaded().map(Page::bytes).sum()),
            pages,
        })
    }

    pub fn importance(&self, item: u32) -> u8 {
        let item = item as usize;
        self.pages[item / PAGE_ITEMS]
            .as_ref()
            .map_or(0, |page| page.get(item % PAGE_ITEMS))
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

fn importance(rank: u64) -> u8 {
    let doublings = (rank as f64 + 1.0).log2();
    (1.0 + doublings * 7.5).clamp(1.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_items_by_their_page_views_on_a_log_scale() {
        let csv = "Entity,QRank\nQ5296,4958942240\nQ90,1000000\nQ7,0\nQ4294967295,3\n";
        let qrank = QRank::read(csv.as_bytes(), &Budget::unlimited()).expect("qrank");
        assert_eq!(qrank.len(), 4);
        assert!(qrank.importance(5296) > qrank.importance(90));
        assert!(qrank.importance(90) > qrank.importance(7));
        assert_eq!(qrank.importance(7), 1, "ranked, however little read");
        assert!(qrank.importance(u32::MAX) > qrank.importance(7));
        assert_eq!(qrank.importance(8), 0, "not ranked");
        assert_eq!(qrank.importance(u32::MAX - 1), 0, "not ranked");
        assert!(QRank::read(b"Q1;5\n".as_slice(), &Budget::unlimited()).is_err());
    }
}
