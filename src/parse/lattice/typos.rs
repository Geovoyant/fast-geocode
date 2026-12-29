use rustc_hash::FxHashMap;

const MOST_EDITS: usize = 2;
const MAX_CHARS: usize = 63;

pub(super) struct Typos {
    ascii: [u64; 128],
    others: FxHashMap<char, u64>,
    chars: usize,
    edits: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct State {
    within: [u64; MOST_EDITS + 1],
    before: [u64; MOST_EDITS],
    letter: u64,
    code: u32,
    missing: u32,
}

impl State {
    pub(super) fn is_dead(&self) -> bool {
        self.within[MOST_EDITS] == 0
    }
}

impl Typos {
    pub(super) fn new(word: &str, edits: u8) -> Option<Self> {
        let edits = usize::from(edits);
        let chars = word.chars().count();
        if chars > MAX_CHARS || edits > MOST_EDITS {
            return None;
        }
        let mut ascii = [0; 128];
        let mut others = FxHashMap::default();
        for (at, letter) in word.chars().enumerate() {
            *match ascii.get_mut(letter as usize) {
                Some(places) => places,
                None => others.entry(letter).or_default(),
            } |= 1 << at;
        }
        Some(Self {
            ascii,
            others,
            chars,
            edits,
        })
    }

    pub(super) fn start(&self) -> State {
        let whole = u64::MAX >> (MAX_CHARS - self.chars);
        State {
            within: std::array::from_fn(|edits| ((2 << edits.min(self.edits)) - 1) & whole),
            before: [0; MOST_EDITS],
            letter: 0,
            code: 0,
            missing: 0,
        }
    }

    pub(super) fn step(&self, state: &State, byte: u8) -> State {
        let (code, missing) = match byte {
            0x00..=0x7f => return self.letter(state, self.ascii[usize::from(byte)]),
            0x80..=0xbf => (
                (state.code << 6) | u32::from(byte & 0x3f),
                state.missing.saturating_sub(1),
            ),
            0xc0..=0xdf => (u32::from(byte & 0x1f), 1),
            0xe0..=0xef => (u32::from(byte & 0x0f), 2),
            0xf0..=0xff => (u32::from(byte & 0x07), 3),
        };
        if missing > 0 {
            return State {
                code,
                missing,
                ..*state
            };
        }
        let places = char::from_u32(code).and_then(|letter| self.others.get(&letter));
        self.letter(state, places.copied().unwrap_or(0))
    }

    fn letter(&self, state: &State, letter: u64) -> State {
        let whole = u64::MAX >> (MAX_CHARS - self.chars);
        let mut within = [0; MOST_EDITS + 1];
        within[0] = (state.within[0] & letter) << 1;
        for edits in 1..=MOST_EDITS {
            within[edits] = if edits > self.edits {
                within[edits - 1]
            } else {
                let fewer = state.within[edits - 1];
                let same = (state.within[edits] & letter) << 1;
                let added = fewer;
                let changed = fewer << 1;
                let dropped = within[edits - 1] << 1;
                let swapped = (state.before[edits - 1] & letter & (state.letter >> 1)) << 2;
                (within[edits - 1] | same | added | changed | dropped | swapped) & whole
            };
        }
        State {
            within,
            before: [state.within[0], state.within[1]],
            letter,
            code: 0,
            missing: 0,
        }
    }

    pub(super) fn edits(&self, state: &State) -> Option<u8> {
        (0..=self.edits)
            .find(|&edits| (state.within[edits] >> self.chars) & 1 == 1)
            .map(|edits| edits as u8)
    }
}

#[cfg(test)]
mod tests {
    use levenshtein_automata::Distance;

    use super::*;
    use crate::parse::lattice::automaton_builder;

    #[test]
    fn typos_are_counted_as_the_automaton_counts_them() {
        let words = [
            "a",
            "aabba",
            "michael",
            "strasse",
            "københavn",
            "москва",
            "東京都千代田区",
            "กรุงเทพ",
            "😀smiling",
            &"abcdefg".repeat(9),
        ];
        let letters = ['a', 'b', 'ø', '京', 'ข', '😀', '\u{7f}'];
        let edited = |word: &str| {
            let chars = word.chars().collect::<Vec<_>>();
            let mut near = vec![word.to_string()];
            for at in 0..=chars.len() {
                for letter in letters {
                    let mut added = chars.clone();
                    added.insert(at, letter);
                    near.push(added.iter().collect());
                }
                if at < chars.len() {
                    for letter in letters {
                        let mut changed = chars.clone();
                        changed[at] = letter;
                        near.push(changed.iter().collect());
                    }
                    let mut dropped = chars.clone();
                    dropped.remove(at);
                    near.push(dropped.iter().collect());
                }
                if at + 1 < chars.len() {
                    let mut swapped = chars.clone();
                    swapped.swap(at, at + 1);
                    near.push(swapped.iter().collect());
                }
            }
            near
        };
        for word in words {
            let once = edited(word);
            let twice = once
                .iter()
                .step_by(once.len() / 40 + 1)
                .flat_map(|near| edited(near));
            let others = once
                .iter()
                .cloned()
                .chain(twice)
                .chain(words.map(str::to_string))
                .chain([String::new()])
                .collect::<Vec<_>>();
            for most in [1, 2] {
                let dfa = automaton_builder(most).build_dfa(word);
                let typos = Typos::new(word, most).expect("a short word");
                for other in &others {
                    let mut state = typos.start();
                    for byte in other.bytes() {
                        state = typos.step(&state, byte);
                    }
                    let counted = match dfa.eval(other) {
                        Distance::Exact(edits) => Some(edits),
                        Distance::AtLeast(_) => None,
                    };
                    assert_eq!(typos.edits(&state), counted, "{word} {other} {most}");
                    assert!(counted.is_none() || !state.is_dead());
                }
            }
        }
        assert!(Typos::new(&"a".repeat(64), 1).is_none());
    }
}
