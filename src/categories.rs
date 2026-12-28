use std::{collections::HashSet, sync::OnceLock};

use fst::{Automaton, IntoStreamer, Map, Streamer};

use crate::util::{fold::search_key, unpacked};

#[cfg(test)]
mod compile;

struct Table {
    categories: Vec<&'static str>,
    languages: Vec<&'static str>,
    words: Map<&'static [u8]>,
    rows: &'static [u8],
    lists: &'static [u8],
    titles: Map<&'static [u8]>,
    texts: &'static str,
}

#[derive(Clone, Copy)]
enum Meaning {
    Strong,
    Named,
    NameWord,
    Languages,
}

pub fn load() {
    table();
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let packed = include_bytes!("../catalog/categories.table.zst");
        let bytes = unpacked(packed).expect("catalog/categories.table.zst is one sized zstd frame");
        read(Vec::leak(bytes)).expect("catalog/categories.table.zst is a category table")
    })
}

fn read(mut bytes: &'static [u8]) -> Option<Table> {
    let mut section = || {
        let (length, rest) = bytes.split_first_chunk()?;
        let length = usize::try_from(u64::from_le_bytes(*length)).ok()?;
        let (section, rest) = rest.split_at_checked(length)?;
        bytes = rest;
        Some(section)
    };
    let text = |section| std::str::from_utf8(section).ok();
    Some(Table {
        categories: text(section()?)?.lines().collect(),
        languages: text(section()?)?.lines().collect(),
        words: Map::new(section()?).ok()?,
        rows: section()?,
        lists: section()?,
        titles: Map::new(section()?).ok()?,
        texts: text(section()?)?,
    })
}

impl Table {
    fn list(&self, word: &str, meaning: Meaning) -> impl Iterator<Item = usize> {
        let row = self.words.get(word);
        row.into_iter()
            .flat_map(move |row| self.list_of_row(row, meaning))
    }

    fn list_of_row(&self, row: u64, meaning: Meaning) -> impl Iterator<Item = usize> {
        let at = row as usize + 4 * meaning as usize;
        let (at, _) = self.rows[at..].split_first_chunk().expect("a whole row");
        let mut ids = self.lists[2 * u32::from_le_bytes(*at) as usize..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&id| usize::from(u16::from_le_bytes(id)));
        let length = ids.next().unwrap_or(0);
        ids.take(length)
    }

    fn kinds(&self, word: &str, meaning: Meaning) -> Vec<&'static str> {
        self.list(word, meaning)
            .map(|kind| self.categories[kind])
            .collect()
    }
}

fn title_key(category: &str, language: &str) -> String {
    format!("{category}\0{language}")
}

pub fn said_in(query: &str, languages: &[&str]) -> bool {
    let Some(key) = search_key(query) else {
        return false;
    };
    let table = table();
    table.list(&key, Meaning::Languages).any(|spoken| {
        languages.iter().any(|language| {
            language
                .split(['-', '_', '@'])
                .next()
                .is_some_and(|base| base.eq_ignore_ascii_case(table.languages[spoken]))
        })
    })
}

pub fn title(category: &str, language: &str) -> Option<&'static str> {
    let table = table();
    let at = |language| table.titles.get(title_key(category, language));
    let at = at(language).or_else(|| at(language.split('-').next()?))?;
    table.texts[at as usize..].lines().next()
}

pub fn presets_for_word(word: &str) -> Vec<&'static str> {
    let table = table();
    let Some(key) = search_key(word) else {
        return Vec::new();
    };
    let strong = table.kinds(&key, Meaning::Strong);
    if !strong.is_empty() {
        return strong;
    }
    table.kinds(&key, Meaning::NameWord)
}

pub fn of_query(query: &str) -> Option<Vec<&'static str>> {
    let found = table().kinds(&search_key(query)?, Meaning::Strong);
    (!found.is_empty()).then_some(found)
}

pub fn named_by(query: &str) -> Vec<&'static str> {
    search_key(query).map_or_else(Vec::new, |key| table().kinds(&key, Meaning::Named))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub categories: Vec<&'static str>,
    pub place: Option<String>,
    pub whole: bool,
}

pub fn of_request(query: &str) -> Option<Request> {
    of_request_with(query, of_query)
}

pub fn of_request_with(
    query: &str,
    kind: impl Fn(&str) -> Option<Vec<&'static str>>,
) -> Option<Request> {
    let key = search_key(query)?;
    if let Some(categories) = kind(&key) {
        return Some(Request {
            categories,
            place: None,
            whole: true,
        });
    }
    let tokens = key.split_whitespace().collect::<Vec<_>>();
    for size in (1..tokens.len()).rev() {
        let splits = [
            (&tokens[..size], &tokens[size..]),
            (
                &tokens[tokens.len() - size..],
                &tokens[..tokens.len() - size],
            ),
        ];
        for (words, rest) in splits {
            let words = words.join(" ");
            if words.chars().count() < crate::util::text::MIN_TYPO_CHARS {
                continue;
            }
            let Some(categories) = kind(&words) else {
                continue;
            };
            let place = without_connectors(rest);
            return Some(Request {
                categories,
                place: (!place.is_empty()).then(|| place.join(" ")),
                whole: false,
            });
        }
    }
    None
}

fn without_connectors<'a>(mut words: &'a [&'a str]) -> &'a [&'a str] {
    let connectors = connectors();
    let longest = connectors
        .iter()
        .map(|connector| connector.split(' ').count())
        .max();
    let longest = longest.unwrap_or(0);
    let mut cut = true;
    while cut {
        cut = false;
        for size in (1..=longest.min(words.len())).rev() {
            if connectors.contains(&words[..size].join(" ")) {
                words = &words[size..];
                cut = true;
                break;
            }
            if connectors.contains(&words[words.len() - size..].join(" ")) {
                words = &words[..words.len() - size];
                cut = true;
                break;
            }
        }
    }
    words
}

fn connectors() -> &'static HashSet<String> {
    static CONNECTORS: OnceLock<HashSet<String>> = OnceLock::new();
    CONNECTORS.get_or_init(|| {
        include_str!("parse/lattice/data/near.txt")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(|line| line.split('|'))
            .filter_map(search_key)
            .collect()
    })
}

pub fn strong_words_matching(prefix: &str, automaton: impl Automaton) -> Vec<String> {
    let table = table();
    let mut words = table.words.search(automaton).ge(prefix);
    if let Some((last, rest)) = prefix.as_bytes().split_last() {
        words = words.lt([rest, &[last + 1]].concat());
    }
    let mut words = words.into_stream();
    let mut found = Vec::new();
    while let Some((word, row)) = words.next() {
        if table.list_of_row(row, Meaning::Strong).next().is_some() {
            found.push(String::from_utf8_lossy(word).into_owned());
        }
    }
    found
}

pub fn keys() -> Vec<&'static str> {
    let mut keys = table()
        .categories
        .iter()
        .map(|category| category.split_once(' ').map_or(*category, |(key, _)| key))
        .collect::<Vec<_>>();
    keys.dedup();
    keys
}

pub fn is_known(category: &str) -> bool {
    let table = table();
    table
        .categories
        .binary_search_by(|known| (*known).cmp(category))
        .is_ok()
        || table.categories.iter().any(|known| {
            known
                .split_once(' ')
                .is_some_and(|(key, _)| key == category)
        })
}

const ACCESS_POINTS: [&str; 9] = [
    "amenity:bicycle_parking",
    "amenity:parking",
    "amenity:parking_entrance",
    "amenity:taxi",
    "highway:bus_stop",
    "public_transport:platform",
    "public_transport:stop_position",
    "railway:platform",
    "railway:tram_stop",
];

pub fn is_access_point(category: &str) -> bool {
    ACCESS_POINTS.contains(&category)
}

pub fn holds(categories: &[&str], category: &str) -> bool {
    let (key, value) = category.split_once(':').unwrap_or((category, ""));
    categories.iter().any(|named| match named.split_once(' ') {
        Some((named_key, named_value)) => named_key == key && named_value == value,
        None => *named == key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_name_names_no_more_kinds_than_the_group_word_it_also_is() {
        for word in ["supermarkt", "ziekenhuis", "hospital", "coffee"] {
            let narrow = named_by(word);
            let wide = of_query(word).unwrap_or_default();
            assert!(narrow.iter().all(|kind| wide.contains(kind)), "{word}");
        }
        assert!(named_by("hospital").contains(&"amenity hospital"));
    }

    #[test]
    fn a_stop_or_a_car_park_is_an_access_point_and_a_station_is_not() {
        assert!(is_access_point("highway:bus_stop"));
        assert!(is_access_point("amenity:parking"));
        assert!(!is_access_point("public_transport:station"));
        assert!(!is_access_point("shop:mall"));
    }

    #[test]
    fn pharmacy_words_name_pharmacies_in_each_language() {
        for word in ["pharmacy", "apotheek", "Apotheke"] {
            assert!(
                presets_for_word(word).contains(&"amenity pharmacy"),
                "{word}: {:?}",
                presets_for_word(word)
            );
        }
    }

    #[test]
    fn group_word_names_every_member() {
        let food = presets_for_word("food");
        assert!(food.contains(&"amenity restaurant"), "{food:?}");
        assert!(food.contains(&"amenity fast_food"), "{food:?}");
    }

    #[test]
    fn name_words_outrank_wider_terms() {
        let coffee = presets_for_word("coffee");
        assert!(coffee.contains(&"amenity cafe"), "{coffee:?}");
        assert!(!coffee.contains(&"amenity restaurant"), "{coffee:?}");
        let park = presets_for_word("park");
        assert!(park.contains(&"leisure park"), "{park:?}");
        assert!(!park.contains(&"amenity parking"), "{park:?}");
        let pharmacy = presets_for_word("pharmacy");
        assert!(pharmacy.contains(&"amenity pharmacy"), "{pharmacy:?}");
        assert!(!pharmacy.contains(&"shop chemist"), "{pharmacy:?}");
    }

    #[test]
    fn search_terms_name_nothing() {
        assert_eq!(presets_for_word("drugstore"), vec!["shop chemist"]);
        assert_eq!(presets_for_word("chemist"), vec!["shop chemist"]);
        assert!(presets_for_word("apothecary").is_empty());
        assert!(presets_for_word("phar").is_empty());
    }

    #[test]
    fn query_takes_whole_names_and_group_words_only() {
        assert_eq!(of_query("Pharmacy"), Some(vec!["amenity pharmacy"]));
        assert_eq!(of_query("parking"), Some(vec!["amenity parking"]));
        assert_eq!(of_query("phar"), None);
        assert_eq!(of_query("for"), None);
        assert_eq!(
            of_query("gas station"),
            Some(presets_for_word("gas station"))
        );
        assert_eq!(of_query(""), None);
        assert_eq!(of_query("zzzqqq"), None);
    }

    #[test]
    fn holds_matches_value_or_any_value_of_a_bare_key() {
        assert!(holds(&["amenity pharmacy"], "amenity:pharmacy"));
        assert!(!holds(&["amenity pharmacy"], "shop:chemist"));
        assert!(!holds(&["amenity pharmacy"], "amenity:pharmacy_counter"));
        assert!(holds(&["shop"], "shop:chemist"));
        assert!(!holds(&["shop"], "amenity:shop"));
        assert!(!holds(&[], "shop:chemist"));
    }

    #[test]
    fn a_request_splits_the_kind_from_the_place() {
        let request = |query: &str| of_request(query).map(|request| request.place);
        assert_eq!(request("pharmacy"), Some(None));
        assert_eq!(
            request("pharmacy amsterdam"),
            Some(Some("amsterdam".to_string()))
        );
        assert_eq!(
            request("amsterdam pharmacy"),
            Some(Some("amsterdam".to_string()))
        );
        assert_eq!(
            request("hotel near pike place"),
            Some(Some("pike place".to_string()))
        );
        assert_eq!(
            request("apotheek in de buurt van dam"),
            Some(Some("dam".to_string()))
        );
        assert_eq!(request("pharmacy near me"), Some(None));
        assert_eq!(request("starbucks seattle"), None);
    }

    #[test]
    fn a_category_is_titled_in_the_language_asked() {
        assert_eq!(title("amenity cafe", "de"), Some("Café"));
        assert_eq!(title("shop bakery", "fr"), Some("Boulangerie"));
        assert_eq!(title("shop bakery", "fr-CA"), Some("Boulangerie"));
        assert_eq!(title("shop bakery", "xx"), None);
        assert_eq!(title("no such", "en"), None);
    }

    #[test]
    fn a_kind_word_is_said_in_the_languages_that_name_the_kind_with_it() {
        assert!(said_in("tori", &["fi"]));
        assert!(!said_in("tori", &["it", "en"]));
        assert!(said_in("mont", &["fr"]));
        assert!(!said_in("mont", &["en"]));
        assert!(said_in("Bar", &["en"]));
        assert!(said_in("pharmacie", &["fr-CA"]));
        assert!(said_in("tori", &["FI"]));
        assert!(said_in("pharmacie", &["FR-CA"]));
        assert!(!said_in("no such word", &["en"]));
    }

    #[test]
    fn the_compressed_catalogs_are_current() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog");
        let read = |file: &str| std::fs::read(root.join(file)).expect("catalog");
        let catalog: compile::Catalog =
            serde_json::from_slice(&read("categories.json")).expect("a category catalog");
        for (contents, compressed) in [
            (
                compile::table(&compile::words(&catalog)),
                "categories.table.zst",
            ),
            (read("licences.json"), "licences.json.zst"),
            (
                read("upstream/geofabrik-outlines.json"),
                "outlines.json.zst",
            ),
        ] {
            let path = root.join(compressed);
            if std::env::var_os("OG_UPDATE_CONTRACT").is_some() {
                let compressed = zstd::bulk::compress(&contents, 19).expect("compress");
                std::fs::write(&path, &compressed).expect("write");
            }
            let current = std::fs::read(&path).unwrap_or_default();
            assert!(
                unpacked(&current).is_some_and(|current| current == contents),
                "{} is stale; run OG_UPDATE_CONTRACT=1 cargo test the_compressed_catalogs_are_current",
                path.display()
            );
        }
    }

    #[test]
    fn the_table_answers_as_its_catalog() {
        let catalog = include_bytes!("../catalog/categories.json");
        let catalog: compile::Catalog = serde_json::from_slice(catalog).expect("a catalog");
        let words = compile::words(&catalog);
        let table = table();
        assert_eq!(table.categories, words.categories);
        let mut keys = words.name_words.keys().collect::<Vec<_>>();
        keys.extend(words.strong.keys().chain(words.languages.keys()));
        for word in keys {
            for (meaning, held) in [
                (Meaning::Strong, &words.strong),
                (Meaning::Named, &words.named),
                (Meaning::NameWord, &words.name_words),
            ] {
                let held = held.get(word).into_iter().flatten().copied();
                assert!(table.list(word, meaning).eq(held), "{word}");
            }
            let spoken = table.list(word, Meaning::Languages);
            let held = words.languages.get(word).into_iter().flatten();
            assert!(spoken.map(|code| table.languages[code]).eq(held), "{word}");
        }
        assert!(
            strong_words_matching("", fst::automaton::AlwaysMatch)
                .iter()
                .eq(words.strong.keys())
        );
        for (category, titles) in &words.titles {
            for (language, held) in titles {
                assert_eq!(title(category, language), Some(held.as_str()));
            }
        }
    }
}
