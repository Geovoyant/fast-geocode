use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Write},
    path::Path,
    sync::Arc,
};

use rayon::prelude::*;
use serde::Deserialize;

use super::{matches_address, quantize};
use crate::{
    Error, Result,
    confidence::{Example, Model},
    pack,
    search::{TextSearchOptions, TextSearcher, confidence_eligible},
    text_index::street_search_text,
    util::fold::search_key,
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Split {
    Fit,
    Scale,
    Test,
}

#[derive(Debug, Deserialize)]
struct Row {
    id: String,
    state: String,
    split: Split,
    query: String,
    number: String,
    street: String,
    lon: f64,
    lat: f64,
}

fn validate(rows: &[Row]) -> Result<()> {
    let mut regions = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut points = BTreeSet::new();
    let mut queries = BTreeSet::new();
    for row in rows {
        if row.id.trim().is_empty()
            || row.state.len() != 2
            || !row.state.bytes().all(|b| b.is_ascii_uppercase())
            || !(-180.0..=180.0).contains(&row.lon)
            || !(-90.0..=90.0).contains(&row.lat)
            || search_key(&row.number).is_none()
            || street_search_text(&row.street).is_none()
            || row.query.trim().is_empty()
        {
            return Err(Error::BadOptions(
                format!("invalid address reference {}", row.id).into(),
            ));
        }
        if regions
            .insert(&row.state, row.split)
            .is_some_and(|previous| previous != row.split)
            || !ids.insert(&row.id)
            || !points.insert([quantize(row.lon)?, quantize(row.lat)?])
            || !queries.insert(row.query.trim().to_lowercase())
        {
            return Err(Error::BadOptions(
                format!("overlapping state or duplicate reference {}", row.id).into(),
            ));
        }
    }
    for split in [Split::Fit, Split::Scale, Split::Test] {
        if !rows.iter().any(|r| r.split == split) {
            return Err(Error::BadOptions(
                "provide separate fit, scale and test states".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Debug)]
struct Answer {
    fallback: bool,
    first: Option<bool>,
    examples: Vec<Example>,
}

fn observe(searcher: &TextSearcher, row: &Row) -> Result<Answer> {
    let hits = searcher.search(&TextSearchOptions::new(&row.query, 5))?;
    let correct = |hit: &crate::search::TextSearchHit| {
        matches_address(
            hit,
            [row.lon, row.lat],
            &row.number,
            Some(&row.street),
            50.0,
        )
    };
    Ok(Answer {
        fallback: hits.first().is_some_and(|h| h.fallback),
        first: hits.first().map(correct),
        examples: hits
            .into_iter()
            .filter(confidence_eligible)
            .map(|hit| Example {
                correct: correct(&hit),
                features: hit.features,
            })
            .collect(),
    })
}

pub fn run(path: &Path, input: impl BufRead, mut output: impl Write) -> Result<()> {
    let rows = input
        .lines()
        .map(|line| Ok(serde_json::from_str::<Row>(&line?)?))
        .collect::<Result<Vec<_>>>()?;
    validate(&rows)?;
    let pack = Arc::new(pack::Reader::open(path)?);
    if Model::path(pack.path()).try_exists()? {
        return Err(Error::BadOptions(
            "use a separate pack path without an existing confidence model".into(),
        ));
    }
    let searcher = TextSearcher::from_pack(Arc::clone(&pack))?;
    let answers = rows
        .par_iter()
        .map(|row| observe(&searcher, row))
        .collect::<Result<Vec<_>>>()?;
    let sample = |split| -> Result<Vec<Example>> {
        let examples = rows
            .iter()
            .zip(&answers)
            .filter(|(row, _)| row.split == split)
            .flat_map(|(_, a)| a.examples.iter().cloned())
            .collect::<Vec<_>>();
        if !examples.iter().any(|e| e.correct) || !examples.iter().any(|e| !e.correct) {
            return Err(Error::BadOptions(
                format!("{split:?} needs correct and incorrect scored answers").into(),
            ));
        }
        Ok(examples)
    };
    let raw = Model::fit(&sample(Split::Fit)?);
    let scaled = raw.rescale(&sample(Split::Scale)?)?;
    for (row, answer) in rows.iter().zip(&answers) {
        let top = answer.examples.first().filter(|e| !e.features.lower_rank);
        let score = |model: &Model| {
            if answer.fallback {
                Some(0.0)
            } else {
                top.map(|e| model.rate(&e.features))
            }
        };
        let result = serde_json::json!({
            "id":row.id,"correct":answer.first,"fallback":answer.fallback,
            "raw":score(&raw),"scaled":score(&scaled),"eligible":answer.examples.len()
        });
        writeln!(output, "{result}")?;
    }
    output.flush()?;
    scaled.save(&pack)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, state: &str, lon: f64, split: Split) -> Row {
        Row {
            id: id.into(),
            state: state.into(),
            split,
            query: format!("{id} Main St, {state}"),
            number: id.into(),
            street: "Main Street".into(),
            lon,
            lat: 42.0,
        }
    }

    #[test]
    fn evaluation_cannot_reuse_an_address_or_a_fitting_region() {
        let fit = row("1", "MA", -71.0, Split::Fit);
        let scale = row("2", "NY", -73.0, Split::Scale);
        let mut rows = [fit, scale, row("3", "CT", -72.0, Split::Test)];
        validate(&rows).expect("disjoint");
        rows[2] = row("3", "NY", -72.0, Split::Test);
        assert!(validate(&rows).is_err());
        rows[2] = row("1", "CT", -72.0, Split::Test);
        assert!(validate(&rows).is_err());
        rows[2] = row("3", "CT", -71.0, Split::Test);
        assert!(validate(&rows).is_err());
        rows[2] = row("3", "CT", -72.0, Split::Test);
        rows[2].query = " 1 MAIN ST, MA ".into();
        assert!(validate(&rows).is_err());
    }
}
