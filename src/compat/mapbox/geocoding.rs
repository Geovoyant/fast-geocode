use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, atomic::AtomicBool},
};

use axum::{
    Json,
    body::Bytes,
    extract::{Query, State, rejection::BytesRejection, rejection::QueryRejection},
};
use futures_util::FutureExt;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tokio::task;

use super::{
    Api, Context, Coordinates, Found, Geometry, LayerFields, Params, Translated, Types,
    address_line, admitted, attribution, error, not_found,
};
use crate::{
    api::{
        Accuracy, Common, ContextArea, ForwardCollection, Languages, PartMatch, QueryMatch,
        ReverseCollection,
    },
    batch::map_in_order,
    compat::{Args, decode_id, encode_area_id, encode_id, native::Caller},
    http::server::{self, AppState},
    http::{batch as og_batch, problem::Problem},
    iso,
    stop::CancelOnDrop,
};

const BATCH_RETRY_AFTER_SECONDS: u32 = 1;

const DEFAULT_LIMIT: usize = 5;

fn typed(params: &Params) -> Result<bool, crate::compat::VendorError> {
    match params.get("autocomplete") {
        None => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("true") => Ok(true),
        Some(value) if value.eq_ignore_ascii_case("false") => Ok(false),
        Some(value) => Err(Api::Geocoding.invalid(format!(
            "autocomplete must be true or false, not \"{value}\""
        ))),
    }
}

const MAX_LANGUAGES: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct Collection {
    #[serde(rename = "type")]
    kind: &'static str,
    features: Vec<Feature>,
    attribution: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Feature {
    #[serde(rename = "type")]
    kind: &'static str,
    id: String,
    geometry: Geometry,
    properties: Properties,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Properties {
    mapbox_id: String,
    feature_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_address: Option<String>,
    name: String,
    coordinates: Coordinates,
    #[serde(skip_serializing_if = "Option::is_none")]
    place_formatted: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    match_code: Option<MatchCode>,
    context: Context<Layer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bbox: Option<[f64; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct MatchCode {
    address_number: &'static str,
    street: &'static str,
    postcode: &'static str,
    place: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    locality: Option<&'static str>,
    region: &'static str,
    country: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    secondary_address: Option<&'static str>,
    confidence: &'static str,
}

impl MatchCode {
    fn of(found: QueryMatch, common: &Common, asked_locality: Option<&str>) -> Self {
        let stated = |part: Option<PartMatch>| match part {
            Some(PartMatch::Matched) => "matched",
            Some(PartMatch::Partial | PartMatch::Unmatched) | None => "unmatched",
        };
        let address_number = match found.housenumber {
            Some(PartMatch::Partial) if common.accuracy == Accuracy::Interpolated => "plausible",
            part => stated(part),
        };
        let country = match found.country {
            None if common.context.country.is_some() => "inferred",
            part => stated(part),
        };
        let locality = asked_locality.map(|asked| {
            let normalize = crate::util::text::normalize_for_compare;
            if common.context.sublocality.as_ref().is_some_and(|area| {
                let asked = normalize(asked);
                normalize(&area.name) == asked
                    || area
                        .local_name
                        .as_deref()
                        .is_some_and(|name| normalize(name) == asked)
            }) {
                PartMatch::Matched
            } else {
                PartMatch::Unmatched
            }
        });
        Self {
            address_number,
            street: stated(found.street),
            postcode: stated(found.postcode),
            place: stated(found.locality),
            locality: locality.map(|part| stated(Some(part))),
            region: stated(found.region),
            country,
            secondary_address: found.unit.map(|part| stated(Some(part))),
            confidence: confidence(found, address_number, locality),
        }
    }
}

fn confidence(
    found: QueryMatch,
    address_number: &str,
    locality: Option<PartMatch>,
) -> &'static str {
    let changed = |part: Option<PartMatch>| part.is_some_and(|part| part != PartMatch::Matched);
    let number_changed = changed(found.housenumber) && address_number != "plausible";
    if number_changed || changed(found.region) {
        return "low";
    }
    let others = [
        found.street,
        found.unit,
        found.locality,
        found.postcode,
        found.country,
        locality,
    ]
    .into_iter()
    .filter(|part| changed(*part))
    .count();
    match others {
        0 => "exact",
        1 => "high",
        2 => "medium",
        _ => "low",
    }
}

const BOXED: [&str; 7] = [
    "country",
    "region",
    "postcode",
    "district",
    "place",
    "locality",
    "neighborhood",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Layer {
    #[serde(skip_serializing_if = "Option::is_none")]
    mapbox_id: Option<String>,
    #[serde(flatten)]
    fields: LayerFields,
    #[serde(skip_serializing_if = "Option::is_none")]
    wikidata_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    translations: Option<BTreeMap<String, Translation>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Translation {
    language: String,
    name: String,
}

#[derive(Clone, Copy)]
struct Naming<'a> {
    codes: &'a [String],
    locality: Option<&'a str>,
    searcher: &'a crate::search::TextSearcher,
}

impl Naming<'_> {
    fn postcode(&self, context: &mut super::Context<super::Area>) -> crate::Result<()> {
        let country = context
            .country
            .as_ref()
            .and_then(|country| country.country_code.clone());
        let Some(postcode) = context.postcode.as_mut().filter(|area| area.id.is_none()) else {
            return Ok(());
        };
        let found = self
            .searcher
            .postcode_record_id(&postcode.name, country.as_deref())?;
        postcode.id = found.map(|id| {
            crate::compat::encode_parts(&id, Some(crate::record::Layer::Postcode), &postcode.name)
        });
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct Names<'a> {
    local_name: Option<&'a str>,
    translations: Option<&'a BTreeMap<String, String>>,
}

impl<'a> Names<'a> {
    fn of_area(area: &'a ContextArea) -> Self {
        Self {
            local_name: area.local_name.as_deref(),
            translations: area.translations.as_ref(),
        }
    }

    fn of_result(common: &'a Common) -> Self {
        Self {
            local_name: common.local_name.as_deref(),
            translations: common.translations.as_ref(),
        }
    }
}

impl Naming<'_> {
    fn translations(self, name: &str, names: Names) -> Option<BTreeMap<String, Translation>> {
        let (first, others) = self.codes.split_first().filter(|_| self.codes.len() > 1)?;
        let local = names.local_name.unwrap_or(name);
        let named_in = |code: &String| {
            names
                .translations
                .and_then(|found| found.get(code))
                .map_or(local, String::as_str)
        };
        let entry = |code: &String, name: &str| {
            (
                code.clone(),
                Translation {
                    language: code.clone(),
                    name: name.to_string(),
                },
            )
        };
        Some(
            std::iter::once(entry(first, name))
                .chain(others.iter().map(|code| entry(code, named_in(code))))
                .collect(),
        )
    }
}

const TRANSLATED_LAYERS: [&str; 5] = ["neighborhood", "place", "district", "region", "country"];

impl Feature {
    fn of(found: Found, naming: Naming) -> crate::Result<Self> {
        let common = found.common;
        let context = &common.context;
        let mut areas = [
            &context.neighbourhood,
            &context.locality,
            &context.district,
            &context.region,
            &context.country,
        ]
        .into_iter()
        .flatten()
        .map(|area| (encode_area_id(area), Names::of_area(area)))
        .collect::<HashMap<_, _>>();
        areas.insert(encode_id(common), Names::of_result(common));
        let translated = Translated::of(Api::Geocoding, found);
        let layer = |key: &str, area: super::Area| {
            let wikidata_id = area.wikidata_id.clone();
            let (mapbox_id, fields) = area.split();
            let translations = TRANSLATED_LAYERS
                .contains(&key)
                .then(|| {
                    let names = mapbox_id
                        .as_ref()
                        .and_then(|id| areas.get(id).copied())
                        .unwrap_or_default();
                    naming.translations(&fields.name, names)
                })
                .flatten();
            Layer {
                mapbox_id,
                fields,
                wikidata_id,
                translations,
            }
        };
        let mut context = translated.context;
        naming.postcode(&mut context)?;
        let match_code = found
            .matched
            .filter(|_| translated.feature_type == "address")
            .map(|matched| MatchCode::of(*matched, common, naming.locality));
        Ok(Self {
            kind: "Feature",
            id: translated.mapbox_id.clone(),
            geometry: Geometry::point(found.coordinates),
            properties: Properties {
                mapbox_id: translated.mapbox_id,
                feature_type: translated.feature_type,
                full_address: translated.full_address,
                name: translated.name,
                coordinates: translated.coordinates,
                place_formatted: translated.place_formatted,
                match_code,
                context: context.recorded().map_named(layer),
                bbox: translated
                    .bbox
                    .filter(|_| BOXED.contains(&translated.feature_type)),
            },
        })
    }
}

impl Collection {
    fn of<'a>(
        found: impl Iterator<Item = Found<'a>>,
        credits: &[crate::api::Attribution],
        naming: Naming,
    ) -> crate::Result<Self> {
        Ok(Self {
            kind: "FeatureCollection",
            features: found
                .map(|found| Feature::of(found, naming))
                .collect::<crate::Result<_>>()?,
            attribution: attribution(credits),
        })
    }

    fn forward(collection: &ForwardCollection, naming: Naming) -> crate::Result<Self> {
        let found = collection.features.iter().map(Found::forward);
        Self::of(found, &collection.geocoding.attribution, naming)
    }

    fn reverse(
        collection: &ReverseCollection,
        types: Option<&Types>,
        naming: Naming,
    ) -> crate::Result<Self> {
        let found = collection
            .features
            .iter()
            .map(Found::reverse)
            .filter(|found| admitted(types, found.common));
        Self::of(found, &collection.geocoding.attribution, naming)
    }
}

#[derive(Debug)]
enum Lookup {
    Geocode {
        args: Args,
        limit: usize,
    },
    Typed {
        geocode: Args,
        complete: Args,
        limit: usize,
    },
    Id {
        named: crate::compat::OgRef,
        lang: Option<String>,
        text: Args,
        limit: usize,
    },
    Reverse {
        args: Args,
        countries: Vec<String>,
    },
}

#[derive(Debug)]
struct Plan {
    lookup: Lookup,
    types: Option<Types>,
    languages: Vec<String>,
    locality: Option<String>,
}

fn languages(params: &Params) -> Result<Vec<String>, crate::compat::VendorError> {
    let Some(value) = params.get("language") else {
        return Ok(Vec::new());
    };
    let mut codes = Vec::<String>::new();
    for code in value.split(',').map(str::trim) {
        if Languages::parse(code).map_or(true, |parsed| parsed.is_empty()) {
            return Err(Api::Geocoding.invalid(format!("\"{code}\" is not a valid language code")));
        }
        if codes.iter().any(|known| known.eq_ignore_ascii_case(code)) {
            return Err(Api::Geocoding
                .invalid("options.language should be a list of unique language codes"));
        }
        codes.push(code.to_string());
    }
    if codes.len() > MAX_LANGUAGES {
        return Err(Api::Geocoding.invalid(format!(
            "options.language should be a list of no more than {MAX_LANGUAGES} languages"
        )));
    }
    Ok(codes)
}

pub(super) async fn forward(
    State(state): State<AppState>,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Result<Json<Collection>, crate::compat::VendorError> {
    let params = Params::from_query(Api::Geocoding, query)?;
    let plan = forward_plan(&params)?;
    answer(Caller::Request(&state), &plan)
        .await
        .map(Json)
        .map_err(|problem| Api::Geocoding.failed(problem))
}

pub(super) async fn reverse(
    State(state): State<AppState>,
    query: Result<Query<Vec<(String, String)>>, QueryRejection>,
) -> Result<Json<Collection>, crate::compat::VendorError> {
    let params = Params::from_query(Api::Geocoding, query)?;
    let plan = reverse_plan(&params)?;
    answer(Caller::Request(&state), &plan)
        .await
        .map(Json)
        .map_err(|problem| Api::Geocoding.failed(problem))
}

async fn answer(caller: Caller<'_>, plan: &Plan) -> Result<Collection, Problem> {
    let types = plan.types.as_ref();
    let naming = Naming {
        codes: &plan.languages,
        locality: plan.locality.as_deref(),
        searcher: caller.state().searcher(),
    };
    let (mut found, limit) = match &plan.lookup {
        Lookup::Geocode { args, limit } => (
            super::geocode_with_interpolation(caller, args.clone(), types).await?,
            *limit,
        ),
        Lookup::Id {
            named,
            lang,
            text,
            limit,
        } => {
            let held = caller.lookup(named, lang.as_deref()).await?;
            let found = if let Some(held) = held {
                held
            } else {
                super::geocode_with_interpolation(caller, text.clone(), types).await?
            };
            (found, *limit)
        }
        Lookup::Typed {
            geocode,
            complete,
            limit,
        } => {
            let mut found =
                super::geocode_with_interpolation(caller, geocode.clone(), types).await?;
            if !numbered_with_context(geocode) && !keeps_forward(&found) {
                found =
                    super::autocomplete_with_interpolation(caller, complete.clone(), types).await?;
                found
                    .features
                    .retain(|feature| feature.properties.common.layer != crate::record::Layer::Poi);
            }
            (found, *limit)
        }
        Lookup::Reverse { args, countries } => {
            let mut found = caller.reverse(args.clone()).await?;
            super::keep_countries(&mut found, countries);
            return Collection::reverse(&found, types, naming).map_err(Problem::from);
        }
    };
    found
        .features
        .retain(|feature| admitted(types, &feature.properties.common));
    found.features.truncate(limit);
    Collection::forward(&found, naming).map_err(Problem::from)
}

fn numbered_with_context(args: &Args) -> bool {
    args.get("q").is_some_and(|query| {
        query.split_once(',').is_some_and(|(address, context)| {
            !context.trim().is_empty()
                && address
                    .split_whitespace()
                    .any(crate::util::street_words::is_numeric_token)
        })
    })
}

fn keeps_forward(found: &ForwardCollection) -> bool {
    reads_whole(found)
        || found.features.first().is_some_and(|feature| {
            feature.properties.matched.as_ref().is_some_and(|parts| {
                (parts.housenumber.is_some() && parts.street == Some(PartMatch::Matched))
                    || (parts.housenumber == Some(PartMatch::Matched)
                        && parts.street == Some(PartMatch::Partial)
                        && [parts.locality, parts.region].contains(&Some(PartMatch::Matched)))
            })
        })
}

fn reads_whole(found: &ForwardCollection) -> bool {
    found.features.first().is_some_and(|best| {
        answers_whole(best.properties.fallback, best.properties.matched.as_ref())
    })
}

fn answers_whole(fallback: bool, matched: Option<&QueryMatch>) -> bool {
    !fallback
        && matched.is_some_and(|parts| {
            if let Some(number) = parts.housenumber {
                return number != PartMatch::Unmatched && parts.street == Some(PartMatch::Matched);
            }
            [
                parts.street,
                parts.unit,
                parts.locality,
                parts.region,
                parts.postcode,
                parts.country,
            ]
            .into_iter()
            .flatten()
            .all(|part| part == PartMatch::Matched)
        })
}

#[cfg(test)]
mod whole_tests {
    use super::*;

    #[test]
    fn only_an_answer_judged_on_what_the_query_states_reads_it_whole() {
        let parts = |street, locality| QueryMatch {
            street,
            locality,
            ..QueryMatch::default()
        };
        let town = parts(None, Some(PartMatch::Matched));
        assert!(answers_whole(false, Some(&town)));
        assert!(!answers_whole(false, None));
        assert!(!answers_whole(
            false,
            Some(&parts(Some(PartMatch::Partial), None))
        ));
        assert!(!answers_whole(true, Some(&town)));
        let numbered = QueryMatch {
            housenumber: Some(PartMatch::Matched),
            ..town
        };
        assert!(!answers_whole(false, Some(&numbered)));
        let interpolated = QueryMatch {
            housenumber: Some(PartMatch::Partial),
            street: Some(PartMatch::Matched),
            locality: Some(PartMatch::Partial),
            ..QueryMatch::default()
        };
        assert!(answers_whole(false, Some(&interpolated)));
    }
}

const MAX_FORWARD_LIMIT: usize = 10;
const MAX_REVERSE_LIMIT: usize = 5;

const STRUCTURED: [&str; 9] = [
    "address_line1",
    "address_number",
    "street",
    "block",
    "place",
    "region",
    "postcode",
    "locality",
    "neighborhood",
];

fn forward_plan(params: &Params) -> Result<Plan, crate::compat::VendorError> {
    let types = params.types(Api::Geocoding)?;
    let languages = languages(params)?;
    let lang = (!languages.is_empty()).then(|| languages.join(","));
    let limit = params
        .limit(Api::Geocoding, MAX_FORWARD_LIMIT)?
        .unwrap_or(DEFAULT_LIMIT);
    let fetched = if types.as_ref().is_some_and(Types::filters_answers) {
        MAX_FORWARD_LIMIT
    } else {
        limit
    };
    let (focus, bbox) = (params.focus(Api::Geocoding)?, params.bbox(Api::Geocoding)?);
    let limited = |q: &str, limit: usize| {
        Args::new()
            .set("q", q)
            .set("limit", limit.to_string())
            .maybe("country", params.get("country"))
            .maybe("focus", focus.clone())
            .maybe("bbox", bbox.clone())
            .maybe("lang", lang.clone())
    };
    if let Some(q) = params.get("q") {
        let lookup = match decode_id(q) {
            Some(named) => Lookup::Id {
                named,
                lang: lang.clone(),
                text: limited(q, fetched),
                limit,
            },
            None if typed(params)? => Lookup::Typed {
                geocode: limited(q, fetched),
                complete: limited(q, MAX_FORWARD_LIMIT),
                limit,
            },
            None => Lookup::Geocode {
                args: limited(q, fetched),
                limit,
            },
        };
        return Ok(Plan {
            lookup,
            types,
            languages,
            locality: None,
        });
    }
    if !STRUCTURED.iter().any(|name| params.get(name).is_some()) {
        return Err(not_found());
    }
    let country = params.get("country");
    let code = country.and_then(country_code);
    let country_name = country.filter(|_| code.is_none());
    let line = params
        .get("address_line1")
        .map(str::to_string)
        .or_else(|| address_line(params.get("address_number"), params.get("street")));
    let asked = match line {
        Some(line) if country_name.is_none() => Args::new()
            .set("address", line)
            .maybe("locality", params.get("place"))
            .maybe("region", params.get("region"))
            .maybe("postcode", params.get("postcode")),
        line => {
            let areas = [
                "block",
                "neighborhood",
                "locality",
                "place",
                "region",
                "postcode",
            ];
            let named = line
                .as_deref()
                .into_iter()
                .chain(areas.into_iter().filter_map(|name| params.get(name)))
                .chain(country_name)
                .collect::<Vec<_>>()
                .join(", ");
            Args::new().set("q", named)
        }
    };
    let args = asked
        .set("limit", fetched.to_string())
        .maybe("country", code)
        .maybe("focus", focus)
        .maybe("bbox", bbox)
        .maybe("lang", lang);
    Ok(Plan {
        lookup: Lookup::Geocode { args, limit },
        types,
        languages,
        locality: params
            .get("locality")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
    })
}

fn country_code(value: &str) -> Option<String> {
    let letters = value.bytes().all(|byte| byte.is_ascii_alphabetic());
    match value.len() {
        2 if letters => Some(value.to_ascii_uppercase()),
        3 if letters => iso::alpha2_of(value).map(str::to_string),
        _ => None,
    }
}

fn reverse_plan(params: &Params) -> Result<Plan, crate::compat::VendorError> {
    let types = params.types(Api::Geocoding)?;
    let limit = params.limit(Api::Geocoding, MAX_REVERSE_LIMIT)?;
    let single = types.as_ref().is_some_and(|types| types.0.len() == 1);
    if limit.is_some_and(|limit| limit > 1) && !single {
        return Err(Api::Geocoding.invalid(
            "limit must be combined with a single type parameter when reverse geocoding",
        ));
    }
    let languages = languages(params)?;
    let layer = types.as_ref().and_then(Types::reverse_layer);
    let (lon, lat) = params.point(Api::Geocoding)?;
    let args = super::reverse_args(lon, lat, layer, limit)
        .maybe("lang", (!languages.is_empty()).then(|| languages.join(",")));
    Ok(Plan {
        lookup: Lookup::Reverse {
            args,
            countries: super::countries(Api::Geocoding, params)?,
        },
        types,
        languages,
        locality: None,
    })
}

#[derive(Debug, Serialize)]
pub(super) struct Batch {
    batch: Vec<Collection>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Places(String),
    Geocode([String; 3]),
    Reverse(u64),
}

pub(super) async fn batch(
    State(state): State<AppState>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Batch>, crate::compat::VendorError> {
    let body = body.map_err(|rejection| error(rejection.status(), rejection.body_text()))?;
    let queries: Vec<Value> = serde_json::from_slice(&body)
        .map_err(|_| Api::Geocoding.invalid("Batch body must be a JSON array of query objects"))?;
    let max = state.limits().max_batch_items();
    if queries.len() > max {
        return Err(
            Api::Geocoding.invalid(format!("Batch queries must include {max} queries or less"))
        );
    }
    let failed = |problem| Api::Geocoding.failed(problem);
    let mut placed = Vec::with_capacity(queries.len());
    for query in &queries {
        let params = batch_params(query)?;
        let plan = if params.get("longitude").is_some() || params.get("latitude").is_some() {
            reverse_plan(&params)?
        } else {
            forward_plan(&params)?
        };
        placed.push((place(&state, &plan.lookup).map_err(failed)?, plan));
    }

    let Ok(permit) = Arc::clone(state.batch_slots()).try_acquire_owned() else {
        return Err(failed(Problem::busy(BATCH_RETRY_AFTER_SECONDS)));
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let _cancel = CancelOnDrop(Arc::clone(&cancel));
    let batch = task::spawn_blocking(move || {
        let _permit = permit;
        state.batch_pool().install(|| {
            map_in_order(
                &placed,
                |(place, _)| place.clone(),
                &cancel,
                |_, (_, plan)| {
                    Ok(answer(Caller::Batch(&state, &cancel), plan)
                        .now_or_never()
                        .unwrap_or_else(|| {
                            Err(Problem::internal(anyhow::anyhow!("a batch lookup waited")))
                        }))
                },
            )
        })
    })
    .await
    .map_err(|join| failed(Problem::from(join)))?
    .map_err(|error| failed(Problem::from(error)))?
    .into_iter()
    .collect::<Result<_, _>>()
    .map_err(failed)?;
    Ok(Json(Batch { batch }))
}

fn place(state: &AppState, lookup: &Lookup) -> Result<Place, Problem> {
    fn placed<P, Q, A, K>(
        state: &AppState,
        lookup: og_batch::Lookup<P, Q, A, K>,
        args: &Args,
    ) -> Result<K, Problem>
    where
        P: DeserializeOwned,
    {
        let Query(params) = args.query()?;
        (lookup.prepare)(state, params).map(|query| (lookup.place)(&query))
    }
    match lookup {
        Lookup::Id { named, .. } => Ok(Place::Places(named.id().to_string())),
        Lookup::Geocode { args, .. } | Lookup::Typed { geocode: args, .. } => {
            placed(state, server::GEOCODE, args).map(Place::Geocode)
        }
        Lookup::Reverse { args, .. } => placed(state, server::REVERSE, args).map(Place::Reverse),
    }
}

fn batch_params(query: &Value) -> Result<Params, crate::compat::VendorError> {
    let invalid = || Api::Geocoding.invalid("Each batch query must be a JSON object of parameters");
    let object = query.as_object().ok_or_else(invalid)?;
    let text = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    };
    let mut pairs = Vec::with_capacity(object.len());
    for (name, value) in object {
        let value = match value {
            Value::Null => continue,
            Value::Array(items) => items
                .iter()
                .map(|item| text(item).ok_or_else(invalid))
                .collect::<Result<Vec<_>, _>>()?
                .join(","),
            other => text(other).ok_or_else(invalid)?,
        };
        pairs.push((name.clone(), value));
    }
    Ok(Params(pairs))
}
