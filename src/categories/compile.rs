use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, de::IgnoredAny};

use crate::util::fold::search_key;

#[derive(Deserialize)]
pub(super) struct Catalog {
    presets: Vec<(String, String, Vec<usize>)>,
    groups: Vec<(IgnoredAny, Vec<GroupWord>)>,
    names: BTreeMap<String, Vec<usize>>,
    regional: BTreeMap<String, Vec<usize>>,
    languages: BTreeMap<String, Vec<String>>,
    titles: Vec<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GroupWord {
    Whole(String),
    Prefix((String, IgnoredAny)),
}

pub(super) struct Words {
    pub(super) categories: Vec<String>,
    pub(super) strong: BTreeMap<String, BTreeSet<usize>>,
    pub(super) named: BTreeMap<String, BTreeSet<usize>>,
    pub(super) name_words: BTreeMap<String, BTreeSet<usize>>,
    pub(super) languages: BTreeMap<String, BTreeSet<String>>,
    pub(super) titles: BTreeMap<String, BTreeMap<String, String>>,
}

pub(super) fn words(catalog: &Catalog) -> Words {
    let categories: Vec<String> = catalog
        .presets
        .iter()
        .map(|(_, category, _)| category.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let position = |category: &str| {
        categories
            .binary_search_by(|known| known.as_str().cmp(category))
            .expect("every preset category is in the list")
    };
    let of_preset: Vec<usize> = catalog
        .presets
        .iter()
        .map(|(_, category, _)| position(category))
        .collect();
    let mut members = vec![BTreeSet::new(); catalog.groups.len()];
    for (preset, (_, _, groups)) in catalog.presets.iter().enumerate() {
        for &group in groups {
            members[group].insert(of_preset[preset]);
        }
    }

    let mut strong = BTreeMap::<String, BTreeSet<usize>>::new();
    let mut named = BTreeMap::<String, BTreeSet<usize>>::new();
    let mut name_words = BTreeMap::<String, BTreeSet<usize>>::new();
    let add = |table: &mut BTreeMap<String, BTreeSet<usize>>, key: &str, presets: &[usize]| {
        table
            .entry(key.to_string())
            .or_default()
            .extend(presets.iter().map(|&preset| of_preset[preset]));
    };
    for (names, regional) in [(&catalog.names, false), (&catalog.regional, true)] {
        for (name, presets) in names {
            let Some(key) = search_key(name) else {
                continue;
            };
            let whole = if regional {
                &mut name_words
            } else {
                &mut strong
            };
            add(whole, &key, presets);
            if !regional {
                add(&mut named, &key, presets);
            }
            for word in key.split(' ') {
                add(&mut name_words, word, presets);
            }
        }
    }
    for ((_, words), members) in catalog.groups.iter().zip(&members) {
        for GroupWord::Whole(word) | GroupWord::Prefix((word, _)) in words {
            if let Some(key) = search_key(word) {
                strong.entry(key).or_default().extend(members);
            }
        }
    }
    let mut titles = BTreeMap::<String, BTreeMap<String, String>>::new();
    for ((id, category, _), named) in catalog.presets.iter().zip(&catalog.titles) {
        let own = id.replace('/', " ") == *category;
        if own || !titles.contains_key(category) {
            titles.insert(category.clone(), named.clone());
        }
    }
    let mut languages = BTreeMap::<String, BTreeSet<String>>::new();
    for (word, spoken) in &catalog.languages {
        if let Some(key) = search_key(word) {
            languages
                .entry(key)
                .or_default()
                .extend(spoken.iter().cloned());
        }
    }
    Words {
        categories,
        strong,
        named,
        name_words,
        languages,
        titles,
    }
}

#[derive(Default)]
struct Lists {
    ids: Vec<u8>,
    at: HashMap<Vec<u16>, u32>,
}

impl Lists {
    fn add(&mut self, list: Vec<u16>) -> u32 {
        *self.at.entry(list).or_insert_with_key(|list| {
            let at = u32::try_from(self.ids.len() / 2).expect("a small table");
            for id in std::iter::once(&narrow(list.len())).chain(list) {
                self.ids.extend(id.to_le_bytes());
            }
            at
        })
    }
}

fn narrow(id: usize) -> u16 {
    u16::try_from(id).expect("fewer than 65,536 of each")
}

pub(super) fn table(words: &Words) -> Vec<u8> {
    let spoken: BTreeSet<&String> = words.languages.values().flatten().collect();
    let language = |code: &String| {
        narrow(
            spoken
                .iter()
                .position(|known| *known == code)
                .expect("known"),
        )
    };
    let mut lists = Lists::default();
    let mut rows = Vec::<u8>::new();
    let mut row_at = HashMap::<[u32; 4], u64>::new();
    let mut by_word = fst::MapBuilder::memory();
    let keys: BTreeSet<&String> = [&words.strong, &words.named, &words.name_words]
        .into_iter()
        .flat_map(BTreeMap::keys)
        .chain(words.languages.keys())
        .collect();
    for key in keys {
        let kinds = |table: &BTreeMap<String, BTreeSet<usize>>| {
            let set = table.get(key).into_iter().flatten();
            set.map(|&kind| narrow(kind)).collect::<Vec<_>>()
        };
        let languages = words.languages.get(key).into_iter().flatten();
        let row = [
            kinds(&words.strong),
            kinds(&words.named),
            kinds(&words.name_words),
            languages.map(language).collect(),
        ]
        .map(|list| lists.add(list));
        let at = *row_at.entry(row).or_insert_with(|| {
            let at = rows.len() as u64;
            rows.extend(row.iter().flat_map(|list| list.to_le_bytes()));
            at
        });
        by_word.insert(key, at).expect("sorted words");
    }
    let mut texts = String::new();
    let mut text_at = HashMap::<&str, u64>::new();
    let mut by_title = fst::MapBuilder::memory();
    for (category, titles) in &words.titles {
        for (language, title) in titles {
            let at = *text_at.entry(title).or_insert_with(|| {
                let at = texts.len() as u64;
                texts.push_str(title);
                texts.push('\n');
                at
            });
            by_title
                .insert(super::title_key(category, language), at)
                .expect("sorted titles");
        }
    }
    let lines = |texts: Vec<&str>| texts.join("\n").into_bytes();
    let sections = [
        lines(words.categories.iter().map(String::as_str).collect()),
        lines(spoken.into_iter().map(String::as_str).collect()),
        by_word.into_inner().expect("words"),
        rows,
        lists.ids,
        by_title.into_inner().expect("titles"),
        texts.into_bytes(),
    ];
    let mut table = Vec::new();
    for section in &sections {
        table.extend((section.len() as u64).to_le_bytes());
        table.extend(section);
    }
    table
}
