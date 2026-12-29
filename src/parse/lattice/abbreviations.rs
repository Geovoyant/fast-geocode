use std::{collections::BTreeSet, sync::OnceLock};

use rustc_hash::{FxHashMap, FxHashSet};

use super::dictionary::{LIBPOSTAL_DIRECTIONALS, LIBPOSTAL_STREET_TYPES};
use crate::util::fold::search_key;

const CONCATENATED_SUFFIXES: &str = include_str!("data/concatenated_suffixes.txt");
const STREET_NAME_TYPES: &str = include_str!("data/street_name_types.txt");
const STREET_NAME_WORDS: &str = include_str!("data/street_name_words.txt");

const MAX_SPELLINGS: usize = 8;
const MIN_GLUED_STEM_CHARS: usize = 3;
const MIN_NAME_STEM_CHARS: usize = 2;

#[derive(Debug, Default)]
pub(super) struct Abbreviations {
    full: FxHashMap<String, Vec<String>>,
    short: FxHashMap<String, Vec<String>>,
    glued: FxHashMap<String, Vec<String>>,
    phrases: FxHashMap<String, Vec<(&'static str, String)>>,
    street_types: FxHashSet<String>,
    name_endings: FxHashSet<String>,
}

pub(super) fn abbreviations() -> &'static Abbreviations {
    static TABLE: OnceLock<Abbreviations> = OnceLock::new();
    TABLE.get_or_init(|| {
        let gluing = languages(CONCATENATED_SUFFIXES);
        let mut table = Abbreviations::default();
        let mut glued = FxHashMap::<String, BTreeSet<String>>::default();
        for (list, glues) in [
            (LIBPOSTAL_STREET_TYPES, true),
            (LIBPOSTAL_DIRECTIONALS, false),
        ] {
            table.compare(list, glues.then_some(&gluing));
            for (language, forms) in phrases(list) {
                let forms = forms
                    .into_iter()
                    .filter(|form| !form.contains(' '))
                    .collect::<Vec<_>>();
                let [full, variants @ ..] = &forms[..] else {
                    continue;
                };
                for variant in variants.iter().filter(|variant| *variant != full) {
                    push(&mut table.full, variant, full);
                    push(&mut table.short, full, variant);
                }
                if glues && gluing.contains(language) {
                    for form in &forms {
                        glued
                            .entry(form.clone())
                            .or_default()
                            .extend(forms.iter().filter(|other| *other != form).cloned());
                    }
                }
            }
        }
        table.compare(STREET_NAME_TYPES, Some(&gluing));
        table.compare(STREET_NAME_WORDS, None);
        table.glued = glued
            .into_iter()
            .map(|(form, others)| (form, others.into_iter().collect()))
            .collect();
        table
    })
}

impl Abbreviations {
    fn compare(&mut self, list: &'static str, gluing: Option<&BTreeSet<&str>>) {
        for (language, forms) in phrases(list) {
            let [full, variants @ ..] = &forms[..] else {
                continue;
            };
            if let Some(gluing) = gluing {
                self.street_types.insert(full.clone());
                if gluing.contains(language) {
                    self.name_endings
                        .extend(forms.iter().filter(|form| !form.contains(' ')).cloned());
                }
            }
            for variant in variants.iter().filter(|variant| *variant != full) {
                let fulls = self.phrases.entry(variant.clone()).or_default();
                if !fulls.contains(&(language, full.clone())) {
                    fulls.push((language, full.clone()));
                }
            }
        }
    }

    pub(super) fn spellings(&self, key: &str) -> Vec<String> {
        let words = key.split(' ').collect::<Vec<_>>();
        let mut spellings = vec![String::new()];
        for (index, word) in words.iter().enumerate() {
            let mut forms = vec![(*word).to_string()];
            forms.extend(self.full.get(*word).into_iter().flatten().cloned());
            forms.extend(self.unglued(word));
            let mut next = Vec::new();
            for spelling in &spellings {
                for form in &forms {
                    if next.len() > MAX_SPELLINGS {
                        break;
                    }
                    let mut spelling = spelling.clone();
                    if index > 0 {
                        spelling.push(' ');
                    }
                    spelling.push_str(form);
                    next.push(spelling);
                }
            }
            spellings = next;
        }
        if let [head @ .., stem, form] = &words[..]
            && self.glued.contains_key(*form)
        {
            for other in
                std::iter::once(*form).chain(self.glued_forms(form).iter().map(String::as_str))
            {
                let mut glued = head.join(" ");
                if !glued.is_empty() {
                    glued.push(' ');
                }
                glued.push_str(stem);
                glued.push_str(other);
                spellings.push(glued);
            }
        }
        spellings.retain(|spelling| spelling != key);
        spellings.dedup();
        spellings.truncate(MAX_SPELLINGS);
        spellings
    }

    pub(super) fn full_forms(&self, word: &str) -> &[String] {
        self.full.get(word).map_or(&[], Vec::as_slice)
    }

    pub(super) fn full_phrases(&self, phrase: &str) -> &[(&'static str, String)] {
        self.phrases.get(phrase).map_or(&[], Vec::as_slice)
    }

    pub(super) fn short_forms(&self, word: &str) -> &[String] {
        self.short.get(word).map_or(&[], Vec::as_slice)
    }

    pub(super) fn unglued(&self, word: &str) -> Vec<String> {
        let Some((stem, form)) = self.split_glued(word) else {
            return Vec::new();
        };
        self.glued_forms(form)
            .iter()
            .map(|other| format!("{stem}{other}"))
            .collect()
    }

    pub(super) fn split_glued<'w>(&self, word: &'w str) -> Option<(&'w str, &'w str)> {
        cuts(word, MIN_GLUED_STEM_CHARS).find(|(_, form)| self.glued.contains_key(*form))
    }

    pub(super) fn name_cuts<'w>(&self, word: &'w str) -> impl Iterator<Item = (&'w str, &'w str)> {
        cuts(word, MIN_NAME_STEM_CHARS).filter(|(_, form)| self.is_name_ending(form))
    }

    pub(super) fn is_street_type(&self, word: &str) -> bool {
        self.street_types.contains(word)
    }

    pub(super) fn is_name_ending(&self, word: &str) -> bool {
        self.name_endings.contains(word)
    }

    fn glued_forms(&self, form: &str) -> &[String] {
        self.glued.get(form).map_or(&[], Vec::as_slice)
    }
}

fn cuts(word: &str, least_stem_chars: usize) -> impl Iterator<Item = (&str, &str)> {
    word.char_indices()
        .skip(least_stem_chars)
        .map(|(at, _)| word.split_at(at))
}

fn push(map: &mut FxHashMap<String, Vec<String>>, key: &str, value: &str) {
    let values = map.entry(key.to_string()).or_default();
    if !values.iter().any(|existing| existing == value) {
        values.push(value.to_string());
    }
}

fn languages(list: &str) -> BTreeSet<&str> {
    list.lines()
        .filter_map(|line| line.strip_prefix("# "))
        .filter(|language| !language.contains(' '))
        .collect()
}

fn phrases(list: &'static str) -> Vec<(&'static str, Vec<String>)> {
    let mut language = "";
    let mut out = Vec::new();
    for line in list.lines() {
        if let Some(name) = line.strip_prefix("# ") {
            language = name;
            continue;
        }
        let forms = line.split('|').filter_map(search_key).collect::<Vec<_>>();
        if !forms.is_empty() {
            out.push((language, forms));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviations_are_read_in_full_in_every_language() {
        let table = abbreviations();
        assert!(
            table
                .spellings("hermann vom endt str")
                .contains(&"hermann vom endt strasse".to_string())
        );
        assert!(
            table
                .spellings("king st")
                .contains(&"king street".to_string())
        );
        assert!(table.spellings("toronto").is_empty());
        assert!(table.spellings("a b c d e f st str").len() <= MAX_SPELLINGS);
    }

    #[test]
    fn a_glued_street_type_is_read_in_its_other_forms() {
        let table = abbreviations();
        let unglued = table.unglued("hauptstr");
        assert!(unglued.contains(&"hauptstrasse".to_string()), "{unglued:?}");
        assert!(table.unglued("str").is_empty());
    }

    #[test]
    fn a_street_type_written_apart_is_also_read_glued() {
        let table = abbreviations();
        let spellings = table.spellings("lechwehr strasse");
        assert!(
            spellings.contains(&"lechwehrstrasse".to_string()),
            "{spellings:?}"
        );
        assert_eq!(
            table.split_glued("hauptstrasse"),
            Some(("haupt", "strasse"))
        );
    }
}
