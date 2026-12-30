use super::{
    Label, LatticeTagger, ParsedQuery, PlaceNesting, Tagged, Tokens,
    dictionary::Field,
    features::{Shape, TokenShape},
    is_unspaced, names_a_place_of, nested, postcode,
};
use crate::util::street_words::expand_street_name;

const FIELDS: std::ops::RangeInclusive<usize> = 2..=4;
const MAX_NUMBER_CHARS: usize = 5;
const AREAS: [(Field, Label); 3] = [
    (Field::Locality, Label::Locality),
    (Field::Region, Label::Region),
    (Field::Country, Label::Country),
];

struct Written<'a> {
    words: &'a [String],
    infos: &'a [TokenShape],
}

impl Written<'_> {
    fn part(&self, start: usize, end: usize) -> Written<'_> {
        Written {
            words: &self.words[start..end],
            infos: &self.infos[start..end],
        }
    }

    fn is_spelt_out(&self) -> bool {
        !self.words.is_empty() && self.infos.iter().all(|info| info.shape == Shape::Alpha)
    }

    fn key(&self) -> String {
        self.words.join(" ")
    }
}

impl LatticeTagger {
    pub(crate) fn plain(&self, query: &str) -> Option<ParsedQuery> {
        if (query.is_ascii() && !query.contains(super::FIELD_BREAKS))
            || query.contains('#')
            || query.chars().any(is_unspaced)
        {
            return None;
        }
        let tokens = Tokens::new(query);
        let mut starts = vec![0];
        starts.extend((1..tokens.len()).filter(|&at| tokens.breaks[at]));
        if !FIELDS.contains(&starts.len()) {
            return None;
        }
        let infos = tokens
            .words
            .iter()
            .map(|word| TokenShape::new(word))
            .collect::<Vec<_>>();
        let joined = |at: usize| match tokens.joiners[at] {
            None => true,
            Some('-') => at > 0 && !infos[at - 1].has_digit && !infos[at].has_digit,
            Some(_) => false,
        };
        if !(0..tokens.len()).all(joined) {
            return None;
        }
        let written = Written {
            words: &tokens.words,
            infos: &infos,
        };
        let mut labels = Vec::with_capacity(tokens.len());
        let mut areas = AREAS.as_slice();
        for (field, &start) in starts.iter().enumerate() {
            let end = starts.get(field + 1).copied().unwrap_or(tokens.len());
            let part = written.part(start, end);
            if field == 1
                && labels.last() == Some(&Label::HouseNumber)
                && part.infos.iter().all(|info| info.shape.is_number())
            {
                return None;
            }
            labels.extend(if field == 0 {
                self.plain_street(&part)?
            } else {
                self.plain_place(&part, &mut areas)?
            });
        }
        let nesting = self.plain_nesting(&tokens.words, &labels)?;
        let tagged = tokens
            .words
            .into_iter()
            .zip(labels)
            .map(|(token, label)| Tagged { token, label })
            .collect::<Vec<_>>();
        Some(ParsedQuery {
            corrections: vec![None; tagged.len()],
            pieces: tagged.clone(),
            tokens: tagged,
            country: None,
            score: 0.0,
            nesting,
            towns_apart: false,
        })
    }

    fn plain_street(&self, field: &Written<'_>) -> Option<Vec<Label>> {
        let last = field.words.len().checked_sub(1).filter(|&last| last > 0)?;
        let (number, street) = if field.infos[0].shape.is_number() {
            (0, field.part(1, last + 1))
        } else {
            (last, field.part(0, last))
        };
        let info = &field.infos[number];
        if !info.shape.is_number() || info.chars > MAX_NUMBER_CHARS || !street.is_spelt_out() {
            return None;
        }
        let names_part = |word: &String| {
            [Field::Unit, Field::Level, Field::PoBox, Field::Building]
                .into_iter()
                .any(|part| self.dictionaries.contains(part, word))
        };
        let key = street.key();
        if street.words.iter().any(names_part)
            || !(self.dictionaries.contains(Field::Street, &key)
                || self
                    .dictionaries
                    .contains(Field::Street, &expand_street_name(&key)))
        {
            return None;
        }
        let mut labels = vec![Label::Street; field.words.len()];
        labels[number] = Label::HouseNumber;
        Some(labels)
    }

    fn plain_place(
        &self,
        field: &Written<'_>,
        areas: &mut &[(Field, Label)],
    ) -> Option<Vec<Label>> {
        let len = field.words.len();
        if field.is_spelt_out() {
            let (label, wider) = self.plain_area(field, areas)?;
            *areas = wider;
            return Some(vec![label; len]);
        }
        let mut found = None;
        for size in 1..=postcode::MAX_TOKENS.min(len) {
            let ends = [(0, size), (len - size, len)];
            for &(start, end) in &ends[..if size == len { 1 } else { 2 }] {
                let code = field.part(start, end);
                let area = if start == 0 {
                    field.part(end, len)
                } else {
                    field.part(0, start)
                };
                if !code.infos.iter().any(|info| info.has_digit)
                    || !(area.words.is_empty() || area.is_spelt_out())
                    || self.postcodes.matches(&code.key()).is_empty()
                {
                    continue;
                }
                let mut labels = vec![Label::Postcode; len];
                let mut left = *areas;
                if !area.words.is_empty() {
                    let Some((label, wider)) = self.plain_area(&area, areas) else {
                        continue;
                    };
                    left = wider;
                    let at = if start == 0 { end..len } else { 0..start };
                    labels[at].fill(label);
                }
                if found.replace((labels, left)).is_some() {
                    return None;
                }
            }
        }
        let (labels, left) = found?;
        *areas = left;
        Some(labels)
    }

    fn plain_area<'a>(
        &self,
        words: &Written<'_>,
        areas: &'a [(Field, Label)],
    ) -> Option<(Label, &'a [(Field, Label)])> {
        let key = words.key();
        let at = areas
            .iter()
            .position(|(field, _)| self.dictionaries.contains(*field, &key))?;
        Some((areas[at].1, &areas[at + 1..]))
    }

    fn plain_nesting(&self, words: &[String], labels: &[Label]) -> Option<PlaceNesting> {
        let mut areas = Vec::new();
        for label in [
            Label::Locality,
            Label::Region,
            Label::Country,
            Label::Postcode,
        ] {
            let at = |index: &usize| labels[*index] == label;
            let Some(start) = (0..labels.len()).find(at) else {
                continue;
            };
            let end = (0..labels.len()).rfind(at)? + 1;
            if labels[start..end].iter().any(|held| *held != label) {
                return None;
            }
            if label != Label::Postcode {
                areas.push((label, start..end));
            }
        }
        if areas.len() < 2 {
            return Some(PlaceNesting::Unchecked);
        }
        let mut placed = Vec::new();
        for (label, range) in areas {
            let mut ids = self.place_ids(&words[range].join(" "));
            ids.retain(|&id| {
                self.places.as_ref().is_some_and(|table| {
                    table
                        .entry(id)
                        .is_ok_and(|entry| names_a_place_of(label, entry.tier))
                })
            });
            if !ids.is_empty() {
                placed.push(ids);
            }
        }
        let table = self.places.as_deref();
        let nest = placed.iter().enumerate().all(|(at, left)| {
            placed[at + 1..]
                .iter()
                .all(|right| nested(table, left, right))
        });
        match (placed.len() < 2, nest) {
            (true, _) => Some(PlaceNesting::Unchecked),
            (false, true) => Some(PlaceNesting::Nested),
            (false, false) => None,
        }
    }
}
