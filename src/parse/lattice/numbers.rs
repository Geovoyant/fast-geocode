use std::sync::OnceLock;

use rustc_hash::FxHashMap;

use crate::util::fold::search_key;

const STREET_NUMBERS: &str = include_str!("data/street_numbers.txt");
const MAX_ROMAN: u32 = 39;
const DIGIT_ENDINGS: [&str; 7] = ["st", "nd", "rd", "th", "ro", "er", "o"];

#[derive(Default)]
struct Numbers {
    of: FxHashMap<String, u32>,
    words: FxHashMap<u32, Vec<String>>,
}

fn numbers() -> &'static Numbers {
    static TABLE: OnceLock<Numbers> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Numbers::default();
        for line in STREET_NUMBERS.lines().filter(|line| !line.starts_with('#')) {
            let Some((number, words)) = line.split_once('|') else {
                continue;
            };
            let Ok(number) = number.parse() else {
                continue;
            };
            for word in words.split('|').filter_map(search_key) {
                table.words.entry(number).or_default().push(word.clone());
                table.of.insert(word, number);
            }
        }
        table
    })
}

fn roman(mut number: u32) -> String {
    let mut text = String::new();
    for (value, letters) in [(10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
        while number >= value {
            text.push_str(letters);
            number -= value;
        }
    }
    text
}

fn roman_number(word: &str) -> Option<u32> {
    if word.is_empty() || !word.bytes().all(|letter| b"ivx".contains(&letter)) {
        return None;
    }
    (1..=MAX_ROMAN).find(|number| roman(*number) == word)
}

fn digits(word: &str) -> Option<u32> {
    let end = word
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(word.len());
    let (number, ending) = word.split_at(end);
    (ending.is_empty() || DIGIT_ENDINGS.contains(&ending))
        .then(|| number.parse().ok())
        .flatten()
}

pub(crate) fn number_at(words: &[&str], at: usize) -> Option<u32> {
    if words.len() < 2 {
        return None;
    }
    let word = words[at];
    let after_a_name = || {
        at + 1 == words.len()
            && at
                .checked_sub(1)
                .is_some_and(|before| !super::is_street_type(words[before]))
    };
    digits(word)
        .or_else(|| numbers().of.get(word).copied())
        .or_else(|| roman_number(word).filter(|_| word.len() > 1 || after_a_name()))
}

pub(crate) fn number_spellings(number: u32) -> Vec<String> {
    let mut spellings = vec![number.to_string()];
    spellings.extend(DIGIT_ENDINGS.map(|ending| format!("{number}{ending}")));
    if (1..=MAX_ROMAN).contains(&number) {
        spellings.push(roman(number));
    }
    spellings.extend(numbers().words.get(&number).into_iter().flatten().cloned());
    spellings
}

pub(crate) fn numbers_in_digits(key: &str) -> Option<String> {
    let words = key.split(' ').collect::<Vec<_>>();
    let mut any = false;
    let written = (0..words.len())
        .map(|at| match number_at(&words, at) {
            Some(number) => {
                any = true;
                number.to_string()
            }
            None => words[at].to_string(),
        })
        .collect::<Vec<_>>();
    any.then(|| written.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_the_same_in_words_digits_and_roman_numerals_but_a_lettered_street_is_not() {
        for (key, digits) in [
            ("via venti settembre", "via 20 settembre"),
            ("via xx settembre", "via 20 settembre"),
            ("fourth avenue", "4 avenue"),
            ("4th avenue", "4 avenue"),
            ("trzeciego maja", "3 maja"),
            ("corso umberto i", "corso umberto 1"),
            ("jana pawla ii", "jana pawla 2"),
        ] {
            assert_eq!(numbers_in_digits(key).as_deref(), Some(digits), "{key}");
        }
        for key in [
            "avenue i",
            "street v",
            "ramon i cajal",
            "calle 7a",
            "via mille",
        ] {
            assert_eq!(numbers_in_digits(key), None, "{key}");
        }
        assert_eq!(roman(39), "xxxix");
        assert_eq!(roman_number("iix"), None);
    }
}
