use std::{borrow::Cow, sync::OnceLock};

use icu_properties::{CodePointMapData, props::GeneralCategory};
use regex_automata::{
    Anchored, Input, MatchKind, PatternSet,
    dfa::{Automaton, StartKind, dense, sparse},
    util::syntax,
};

use super::CountryCode;

const POSTCODES: &str = include_str!("data/postcodes.tsv");
pub const MAX_TOKENS: usize = 3;

#[derive(Debug)]
pub struct Table {
    countries: Vec<CountryCode>,
    patterns: sparse::DFA<Vec<u8>>,
}

impl Table {
    pub fn global() -> &'static Self {
        static TABLE: OnceLock<Table> = OnceLock::new();
        TABLE.get_or_init(|| Self::parse(POSTCODES))
    }

    fn parse(rows: &str) -> Self {
        let (countries, patterns): (Vec<_>, Vec<_>) = rows
            .lines()
            .filter_map(|line| {
                let (code, pattern) = line.split_once('\t')?;
                Some((
                    CountryCode::parse(code)?,
                    format!("(?i:{})$", pattern.trim()),
                ))
            })
            .unzip();
        let patterns = dense::Builder::new()
            .configure(
                dense::Config::new()
                    .match_kind(MatchKind::All)
                    .start_kind(StartKind::Anchored),
            )
            .syntax(syntax::Config::new().unicode(false).utf8(false))
            .build_many(&patterns)
            .expect("vendored postcode patterns compile")
            .to_sparse()
            .expect("vendored postcode patterns fit a sparse automaton");
        Self {
            countries,
            patterns,
        }
    }

    pub fn matches(&self, text: &str) -> Vec<CountryCode> {
        let text = ascii_digits(text);
        let mut matched = PatternSet::new(self.countries.len());
        self.patterns
            .try_which_overlapping_matches(
                &Input::new(&*text).anchored(Anchored::Yes),
                &mut matched,
            )
            .expect("the patterns quit on no byte and start anchored");
        let mut countries = matched
            .iter()
            .map(|pattern| self.countries[pattern])
            .collect::<Vec<_>>();
        countries.sort_unstable();
        countries
    }
}

fn ascii_digits(text: &str) -> Cow<'_, str> {
    if text.is_ascii() {
        return Cow::Borrowed(text);
    }
    let categories = CodePointMapData::<GeneralCategory>::new();
    let is_digit = |code: &u32| categories.get32(*code) == GeneralCategory::DecimalNumber;
    text.chars()
        .map(|character| {
            let code = u32::from(character);
            if character.is_ascii() || !is_digit(&code) {
                return character;
            }
            let below = (0..code).rev().take_while(is_digit).count();
            char::from_digit((below % 10) as u32, 10).unwrap_or(character)
        })
        .collect::<String>()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(table: &Table, text: &str) -> Vec<String> {
        table
            .matches(text)
            .iter()
            .map(|code| code.as_str().to_string())
            .collect()
    }

    fn matches_country(table: &Table, country: &str, text: &str) -> bool {
        table
            .matches(text)
            .contains(&CountryCode::parse(country).unwrap())
    }

    #[test]
    fn patterns_match_whole_postcodes_in_any_case() {
        let table = Table::global();
        assert!(matches_country(table, "CA", "m5v 1m9"));
        assert!(matches_country(table, "CA", "M5V1M9"));
        assert!(!matches_country(table, "CA", "m5v"));
        assert!(!matches_country(table, "CA", "670"));
        assert!(matches_country(table, "GB", "sw1a 1aa"));
        assert!(matches_country(table, "NL", "1234 ab"));
        let five = codes(table, "72100");
        for code in ["DE", "FR", "US", "IT", "ES"] {
            assert!(five.contains(&code.to_string()), "{five:?}");
        }
        assert!(!five.contains(&"CA".to_string()));
        assert!(table.matches("toronto").is_empty());
        assert!(matches_country(table, "EG", "١٢٣٤٥"));
        assert!(matches_country(table, "ES", "２８０１３"));
        assert!(matches_country(table, "CY", "१२३४"));
        assert!(!matches_country(table, "BL", "١٢٣٤٥"));
        assert!(matches_country(table, "BL", "٩٧٠٠١"));
    }

    #[test]
    fn rows_from_the_start_middle_and_end_of_the_vendored_table_load() {
        let table = Table::global();
        for (country, postcode) in [
            ("AC", "ASCN 1ZZ"),
            ("AD", "AD500"),
            ("AF", "1001"),
            ("KR", "110-110"),
            ("KY", "KY1-1100"),
            ("KZ", "050000"),
            ("XK", "10000"),
            ("ZA", "2001"),
            ("ZM", "10101"),
        ] {
            assert!(
                matches_country(table, country, postcode),
                "{country} {postcode}"
            );
        }
    }

    #[test]
    fn rows_without_a_pattern_or_code_are_skipped() {
        let table = Table::parse("CA\t\\d{3}\nbad row\nXYZ\t\\d\n");
        assert_eq!(table.countries.len(), 1);
        assert_eq!(codes(&table, "123"), vec!["CA"]);
    }
}
