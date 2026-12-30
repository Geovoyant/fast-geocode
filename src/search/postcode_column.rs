use std::{
    ops::{Bound, Range},
    sync::Arc,
};

use tantivy::{DocId, columnar::StrColumn};

use super::{Memo, QueryPostcode, utf8_prefix_end};
use crate::error::Result;

#[derive(Clone)]
pub(super) struct PostcodeColumn {
    column: StrColumn,
    prefixes: Arc<Memo<Box<str>, Prefix, 4_096>>,
}

#[derive(Clone, Copy)]
struct Prefix {
    first: u64,
    end: u64,
    is_postcode: bool,
}

pub(super) struct StatedPostcode {
    column: StrColumn,
    forms: Vec<Vec<Range<u64>>>,
    held: Vec<Range<u64>>,
}

impl QueryPostcode {
    pub(super) fn compare_directly(&self, documents: usize) -> bool {
        documents
            <= self
                .forms
                .iter()
                .map(|form| form.chars().count())
                .sum::<usize>()
    }
}

impl PostcodeColumn {
    pub(super) fn new(column: StrColumn) -> Self {
        Self {
            column,
            prefixes: Arc::default(),
        }
    }

    pub(super) fn stated(&self, postcode: &QueryPostcode) -> Result<StatedPostcode> {
        let mut held = Vec::new();
        let mut forms = Vec::with_capacity(postcode.forms.len());
        for form in &postcode.forms {
            let mut ranges = Vec::with_capacity(form.len());
            for (index, character) in form.char_indices() {
                let end = index + character.len_utf8();
                let prefix = self.prefix(&form[..end])?;
                if end == form.len() {
                    held.push(prefix.first..prefix.end);
                } else if prefix.is_postcode {
                    held.push(prefix.first..prefix.first + 1);
                }
                ranges.push(prefix.first..prefix.end);
            }
            forms.push(ranges);
        }
        Ok(StatedPostcode {
            column: self.column.clone(),
            forms,
            held,
        })
    }

    pub(super) fn agreement(
        &self,
        postcode: &QueryPostcode,
        doc: DocId,
        most: usize,
        documents: usize,
    ) -> Result<Option<(bool, u8)>> {
        let mut ords = self.column.term_ords(doc).take(most);
        let Some(ord) = ords.next() else {
            return Ok(None);
        };
        if postcode.compare_directly(documents) && ords.next().is_none() {
            let mut written = String::new();
            if self.column.ord_to_str(ord, &mut written)? {
                return Ok(Some((
                    postcode.holds(&written),
                    postcode.agreement(&written),
                )));
            }
        }
        Ok(self.stated(postcode)?.agreement(doc, most))
    }

    fn prefix(&self, prefix: &str) -> Result<Prefix> {
        self.prefixes.get_or(prefix.into(), || {
            let (first, end) = self.column.dictionary().term_bounds_to_ord(
                Bound::Excluded(prefix.as_bytes().to_vec()),
                Bound::Excluded(utf8_prefix_end(prefix)),
            )?;
            let is_postcode = matches!(first, Bound::Excluded(_));
            let (
                Bound::Included(first) | Bound::Excluded(first),
                Bound::Included(end) | Bound::Excluded(end),
            ) = (first, end)
            else {
                return Ok(Prefix {
                    first: 0,
                    end: 0,
                    is_postcode: false,
                });
            };
            Ok(Prefix {
                first,
                end,
                is_postcode,
            })
        })
    }
}

impl StatedPostcode {
    pub(super) fn agreement(&self, doc: DocId, most: usize) -> Option<(bool, u8)> {
        self.column
            .term_ords(doc)
            .take(most)
            .map(|ord| {
                let shared = self
                    .forms
                    .iter()
                    .map(|form| form.iter().take_while(|range| range.contains(&ord)).count())
                    .max()
                    .unwrap_or(0);
                (
                    self.held.iter().any(|held| held.contains(&ord)),
                    shared.min(u8::MAX.into()) as u8,
                )
            })
            .reduce(|(left_held, left), (right_held, right)| {
                (left_held || right_held, left.max(right))
            })
    }
}

#[cfg(test)]
mod tests {
    use tantivy::schema::{FAST, STRING, Schema};

    use super::*;

    #[test]
    fn postcodes_agree_by_their_order_as_they_do_letter_by_letter() {
        let postcodes = [
            "1", "10", "1000", "1001", "10115", "1012ab", "20", "2000", "999", "9990", "é1", "ée",
        ];
        let mut schema = Schema::builder();
        let field = schema.add_text_field("postcode", STRING | FAST);
        let index = tantivy::Index::create_in_ram(schema.build());
        let mut writer: tantivy::IndexWriter = index
            .writer_with_num_threads(1, 15_000_000)
            .expect("writer");
        for pair in postcodes.windows(2) {
            let mut document = tantivy::TantivyDocument::default();
            document.add_text(field, pair[0]);
            document.add_text(field, pair[1]);
            writer.add_document(document).expect("add");
        }
        writer.commit().expect("commit");
        let searcher = index.reader().expect("reader").searcher();
        let column = searcher
            .segment_reader(0)
            .fast_fields()
            .str("postcode")
            .expect("column")
            .expect("postcodes");
        let column = PostcodeColumn::new(column);
        for asked in postcodes
            .iter()
            .chain(&["100", "101", "10x", "é", "zz", "0"])
        {
            let stated = QueryPostcode {
                forms: vec![(*asked).into(), "1000".into()],
                ..QueryPostcode::default()
            };
            for _ in 0..2 {
                let ranked = column.stated(&stated).expect("stated");
                for (doc, pair) in postcodes.windows(2).enumerate() {
                    let expected = (
                        pair.iter().any(|postcode| stated.holds(postcode)),
                        pair.iter()
                            .map(|postcode| stated.agreement(postcode))
                            .max()
                            .unwrap_or_default(),
                    );
                    for most in [1, usize::MAX] {
                        assert_eq!(
                            column
                                .agreement(&stated, doc as DocId, most, 1)
                                .expect("one document"),
                            ranked.agreement(doc as DocId, most),
                            "{asked:?} {pair:?} {most}"
                        );
                    }
                    assert_eq!(
                        ranked.agreement(doc as DocId, usize::MAX),
                        Some(expected),
                        "{asked:?} {pair:?}"
                    );
                }
            }
        }
    }
}
