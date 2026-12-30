use std::{cell::RefCell, collections::HashMap, ops::RangeInclusive, rc::Rc};

use levenshtein_automata::{DFA, Distance, SINK_STATE};

use super::{allowed_edits, first_chars};
use crate::parse::lattice::automaton_builder;

const MAX_CACHED: usize = 4_096;

const MAX_CACHED_BYTES: usize = 1 << 20;

const ALIKE_BYTES: [RangeInclusive<u8>; 4] = [0x00..=0xbf, 0xc0..=0xdf, 0xe0..=0xef, 0xf0..=0xff];

pub(super) struct TypoTable {
    columns: [u8; 256],
    width: usize,
    next: Box<[u16]>,
    edits: Box<[Option<u8>]>,
    start: u16,
}

impl TypoTable {
    fn of(word: &str) -> Option<Self> {
        let dfa = automaton_builder(allowed_edits(word)?).build_dfa(word);
        u16::try_from(dfa.num_states())
            .is_ok()
            .then(|| Self::packed(word, &dfa))
    }

    fn packed(word: &str, dfa: &DFA) -> Self {
        let mut columns = [0; 256];
        let mut shown = Vec::new();
        for mut alike in ALIKE_BYTES {
            columns[usize::from(*alike.start())..].fill(shown.len() as u8);
            let first = *alike.start();
            shown.push(
                alike
                    .find(|byte| !word.as_bytes().contains(byte))
                    .unwrap_or(first),
            );
        }
        for &byte in word.as_bytes() {
            if !shown[ALIKE_BYTES.len()..].contains(&byte) {
                columns[usize::from(byte)] = shown.len() as u8;
                shown.push(byte);
            }
        }
        let narrow = |state: u32| u16::try_from(state).expect("a word has few states");
        let states = 0..dfa.num_states() as u32;
        let next = states.clone().flat_map(|state| {
            shown
                .iter()
                .map(move |&byte| narrow(dfa.transition(state, byte)))
        });
        Self {
            columns,
            width: shown.len(),
            next: next.collect(),
            edits: states
                .map(|state| match dfa.distance(state) {
                    Distance::Exact(edits) => Some(edits),
                    Distance::AtLeast(_) => None,
                })
                .collect(),
            start: narrow(dfa.initial_state()),
        }
    }

    pub(super) fn edits(&self, other: &str) -> Option<u8> {
        let state = other
            .bytes()
            .fold(self.start, |state, byte| self.step(state, byte));
        self.edits[usize::from(state)]
    }

    fn step(&self, state: u16, byte: u8) -> u16 {
        let column = usize::from(self.columns[usize::from(byte)]);
        self.next[usize::from(state) * self.width + column]
    }

    fn bytes(&self) -> usize {
        size_of::<Self>() + size_of_val(&*self.next) + size_of_val(&*self.edits)
    }
}

impl fst::Automaton for TypoTable {
    type State = u16;

    fn start(&self) -> u16 {
        self.start
    }

    fn is_match(&self, state: &u16) -> bool {
        self.edits[usize::from(*state)].is_some()
    }

    fn can_match(&self, state: &u16) -> bool {
        u32::from(*state) != SINK_STATE
    }

    fn accept(&self, state: &u16, byte: u8) -> u16 {
        self.step(*state, byte)
    }
}

#[derive(Default)]
struct Tables {
    of_word: HashMap<String, Option<Rc<TypoTable>>>,
    bytes: usize,
}

pub(super) fn typo_table(word: &str) -> Option<Rc<TypoTable>> {
    thread_local! {
        static TABLES: RefCell<Tables> = RefCell::default();
    }
    TABLES.with(|cache| {
        let Tables { of_word, bytes } = &mut *cache.borrow_mut();
        if let Some(table) = of_word.get(word) {
            return table.clone();
        }
        let table = TypoTable::of(word).map(Rc::new);
        let added = table.as_ref().map_or(0, |table| table.bytes());
        if of_word.len() >= MAX_CACHED || *bytes + added > MAX_CACHED_BYTES {
            of_word.clear();
            *bytes = 0;
        }
        of_word.insert(word.to_string(), table.clone());
        *bytes += added;
        table
    })
}

pub(super) fn typo_distance(word: &str, other: &str) -> Option<u8> {
    if !other.starts_with(first_chars(word)) {
        return None;
    }
    let gap = word.chars().count().abs_diff(other.chars().count());
    if gap > 1 && gap > usize::from(allowed_edits(word)?) {
        return None;
    }
    typo_table(word)?.edits(other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::exact_edits;

    #[test]
    fn a_packed_table_counts_the_edits_its_automaton_does() {
        let words = [
            "michael",
            "strasse",
            "københavn",
            "москва",
            "東京都千代田区",
            "กรุงเทพ",
            "h\u{fffd}lsingborg",
            "😀smiling",
        ];
        let others = words.map(|word| {
            let chars: Vec<char> = word.chars().collect();
            let mut near = vec![String::new(), format!("{word}é"), format!("ж{word}")];
            for at in 0..chars.len() {
                for new in ['a', 'ø', '京', 'ข', '😀', '\u{7f}'] {
                    let mut edited = chars.clone();
                    edited[at] = new;
                    near.push(edited.iter().collect());
                    edited.insert(at, new);
                    near.push(edited.iter().collect());
                }
                let mut edited = chars.clone();
                edited.swap(at, chars.len() - 1 - at);
                near.push(edited.iter().collect());
                edited.remove(at);
                near.push(edited.iter().collect());
            }
            near
        });
        for word in words {
            for most in [1, 2] {
                let dfa = automaton_builder(most).build_dfa(word);
                let table = TypoTable::packed(word, &dfa);
                for other in others.iter().flatten().map(String::as_str).chain(words) {
                    assert_eq!(
                        table.edits(other),
                        exact_edits(&dfa, other),
                        "{word} {other}"
                    );
                }
            }
        }
    }

    #[test]
    fn extra_letters_cost_one_edit_each_including_multibyte_letters() {
        for (word, other, expected) in [
            ("michael", "michael町", Some(1)),
            ("michael", "michael町町", Some(2)),
            ("michael", "michael町町町", None),
            ("michael", "micha", Some(2)),
            ("michael", "mich", None),
            ("baker", "bakers", Some(1)),
            ("baker", "bakerst", None),
        ] {
            assert_eq!(typo_distance(word, other), expected, "{word} {other}");
        }
    }

    #[test]
    fn a_word_too_long_for_a_table_has_no_typos() {
        assert!(TypoTable::of(&"ab".repeat(100)).is_some());
        assert!(TypoTable::of(&"ab".repeat(1_700)).is_none());
    }
}
