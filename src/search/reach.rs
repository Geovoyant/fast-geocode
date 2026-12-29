use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

use crate::{error::Result, record::Layer, util::geo::haversine_m};

use crate::{
    country::CountryCode,
    pack::{Reader, RowIndex},
    parse::lattice,
    text_index::FAMED_LAYERS,
};

use super::{
    BIAS_BANDS, TextAutocompleteOptions, TextSearchHit, TextSearcher, autocomplete_number,
    autocomplete_query_tokens, names_of, rank_window::band, search_key, search_words,
    words_start_as,
};

pub(super) const REACH_BANDS_M: [f64; 7] = [
    50_000.0,
    100_000.0,
    200_000.0,
    500_000.0,
    1_000_000.0,
    2_000_000.0,
    5_000_000.0,
];

const REACH_IMPORTANCE: [u8; 7] = [81, 91, 101, 115, 125, 135, 148];

const HOME_DEPTH: usize = 3;

const LOCAL_BANDS: usize = 3;

pub(crate) const FAME_GROUP: u8 = 30;

const OTHER_NAME_WIDTH: usize = 5;

pub(super) const TYPO_WIDTH: usize = 6;

const PART_TYPED_WORLDWIDE: u8 = 158;

const WEAK_ROW: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    Out,
    Reach,
    Home,
    Here,
}

pub(super) fn reach_band(importance: u8) -> usize {
    REACH_IMPORTANCE
        .iter()
        .position(|top| importance <= *top)
        .unwrap_or(REACH_BANDS_M.len())
}

fn is_branch_category(category: &str) -> bool {
    category.starts_with("shop:") && category != "shop:mall"
        || [
            "amenity:cafe",
            "amenity:fast_food",
            "amenity:restaurant",
            "amenity:bar",
            "amenity:pub",
            "amenity:bank",
            "amenity:fuel",
            "amenity:pharmacy",
        ]
        .contains(&category)
}

pub(super) fn is_famed(layer: &str) -> bool {
    is_place(layer) || layer == Layer::Poi.as_str()
}

const NAMED_AFTER_M: f64 = 5_000.0;

pub(super) fn is_place(layer: &str) -> bool {
    FAMED_LAYERS.iter().any(|place| place.as_str() == layer)
}

pub(crate) fn ranks(options: &TextAutocompleteOptions) -> bool {
    let tokens = search_key(options.query.trim())
        .map(|key| autocomplete_query_tokens(&key))
        .unwrap_or_default();
    !tokens.is_empty()
        && autocomplete_number(&tokens).is_none()
        && options.layer.as_deref().is_none_or(is_place)
}

struct Ranked {
    hit: TextSearchHit,
    begins: bool,
    other_only: bool,
    tier: Tier,
    fame: Option<u8>,
    whole: bool,
    own_whole: bool,
    weak: Option<Tier>,
    depth: usize,
    strong: bool,
    local: bool,
    yields: bool,
}

pub(crate) fn rank(
    searcher: &TextSearcher,
    options: &TextAutocompleteOptions,
    hits: Vec<TextSearchHit>,
    famous: Vec<TextSearchHit>,
    caller: &super::Caller,
    limit: usize,
) -> Result<Vec<TextSearchHit>> {
    let pack = &searcher.pack;
    let records = pack.records();
    let key = search_key(options.query.trim()).unwrap_or_default();
    let tokens = autocomplete_query_tokens(&key);
    let typed = tokens.join(" ");
    let width = super::typed_width(&typed);
    let folded = Folded::default();
    let mut around = Vec::new();
    let mut home_names = Vec::new();
    for &id in &caller.areas {
        let summary = pack.record_summary(id)?;
        let names = std::iter::once(summary.name.as_str())
            .chain(pack.language_names(id))
            .collect::<Vec<_>>();
        home_names.extend(names.iter().filter_map(|name| folded.of(name).words));
        let own = names
            .iter()
            .any(|name| folded.starts_as(name, &tokens, false));
        if own {
            let hit = TextSearchHit::of_record(id, summary);
            if searcher.in_scope(options, &hit)? {
                around.push(hit);
            }
        }
    }
    let mut seen = HashSet::new();
    let hits = hits
        .into_iter()
        .chain(around)
        .chain(famous)
        .filter(|hit| seen.insert(hit.record_id))
        .collect::<Vec<_>>();
    let distance_of = |hit: &TextSearchHit| {
        options
            .focus
            .zip(hit.record.point)
            .map(|([lon, lat], point)| haversine_m(lon, lat, point.lon, point.lat))
    };
    let near = hits
        .iter()
        .filter(|hit| {
            hit.record.layer == Layer::Poi.as_str()
                && distance_of(hit).is_some_and(|distance| distance <= REACH_BANDS_M[0])
        })
        .filter_map(|hit| folded.of(&hit.record.name).key)
        .collect::<HashSet<_>>();
    let mut ranked = Vec::with_capacity(hits.len());
    for hit in hits {
        let distance = distance_of(&hit);
        let is_poi = hit.record.layer == Layer::Poi.as_str();
        let alt_names = if is_poi || is_place(&hit.record.layer) {
            alt_names(pack, hit.record_id)?
        } else {
            Vec::new()
        };
        let own_names = std::iter::once(hit.record.name.as_str())
            .chain(pack.language_names(hit.record_id))
            .collect::<Vec<_>>();
        let local_names = own_names
            .iter()
            .filter_map(|name| folded.of(name).words)
            .filter_map(|name| {
                home_names.iter().find_map(|home| {
                    name.strip_prefix(&**home)
                        .and_then(|rest| rest.strip_prefix(' '))
                        .map(str::to_string)
                })
            })
            .collect::<Vec<_>>();
        let names = own_names
            .iter()
            .copied()
            .chain(local_names.iter().map(String::as_str))
            .chain(alt_names.iter().map(String::as_str))
            .collect::<Vec<_>>();
        let mut areas = Vec::new();
        let first_named = || {
            names.iter().any(|name| {
                folded.of(name).key.is_some_and(|name| {
                    name.split_whitespace()
                        .any(|word| super::types_word(&tokens[0], word, false))
                })
            })
        };
        if tokens.len() > 1
            && is_famed(&hit.record.layer)
            && first_named()
            && !named_then_placed(&folded, &names, &hit.record.label, &[], &tokens)
            && let Some(context) = pack.boundary_context(hit.record_id)?
        {
            for entry in context.admin_context.entries() {
                areas.extend(pack.language_names(entry.record_id).map(str::to_string));
            }
        }
        let chain = is_poi
            && (is_branch(&hit)
                || distance.is_some_and(|distance| distance > REACH_BANDS_M[0])
                    && names
                        .iter()
                        .filter_map(|name| folded.of(name).key)
                        .any(|name| {
                            near.iter().any(|near| {
                                name == *near
                                    || name
                                        .strip_prefix(&**near)
                                        .is_some_and(|rest| rest.starts_with(' '))
                            })
                        }));
        let importance = if is_famed(&hit.record.layer) && !chain {
            records
                .prominence(hit.record_id)?
                .map_or(0, |prominence| prominence.importance)
        } else {
            0
        };
        let rest = super::without_words_of_kind(&tokens, &hit);
        let is_typed = |name: &str| name == typed || rest.as_deref() == Some(name);
        let own_whole = folded
            .of(&hit.record.name)
            .words
            .is_some_and(|name| is_typed(&name));
        let mut weak = None;
        let mut strong = false;
        let mut yields = false;
        let (begins, other_only, whole, own_whole, tier, fame) = match importance {
            0 => (
                true,
                false,
                own_whole,
                own_whole,
                legacy_tier(&hit, distance, own_whole),
                None,
            ),
            known => {
                let starts = |at: usize, name: &str| {
                    (at == 0 || width >= OTHER_NAME_WIDTH) && folded.starts_as(name, &tokens, false)
                        || width >= TYPO_WIDTH && folded.starts_as(name, &tokens, true)
                };
                let whole_at = names
                    .iter()
                    .position(|name| folded.of(name).words.is_some_and(|name| is_typed(&name)));
                let whole = whole_at.is_some();
                let translated = names.len() - alt_names.len();
                let own_whole = whole_at.is_some_and(|at| at < translated);
                let covered = names
                    .iter()
                    .enumerate()
                    .filter(|(at, name)| starts(*at, name))
                    .filter_map(|(_, name)| folded.of(name).key)
                    .any(|name| 2 * width >= super::typed_width(&name));
                let ends = width >= OTHER_NAME_WIDTH
                    && names[..translated].iter().any(|name| {
                        folded.of(name).key.is_some_and(|name| {
                            name.strip_suffix(typed.as_str())
                                .is_some_and(|head| head.ends_with(' '))
                        })
                    });
                let begins = whole
                    || ends
                    || names[..translated]
                        .iter()
                        .any(|name| folded.in_order(name, &tokens))
                    || names.iter().enumerate().any(|(at, name)| starts(at, name))
                    || named_then_placed(&folded, &names, &hit.record.label, &areas, &tokens);
                let begins_own = own_whole
                    || names[..translated]
                        .iter()
                        .enumerate()
                        .any(|(at, name)| starts(at, name))
                    || named_then_placed(
                        &folded,
                        &names[..translated],
                        &hit.record.label,
                        &areas,
                        &tokens,
                    );
                let home =
                    caller.country.is_some() && country_of(pack, hit.record_id)? == caller.country;
                let known_for = if whole || known > PART_TYPED_WORLDWIDE {
                    known
                } else {
                    known.min(REACH_IMPORTANCE[REACH_IMPORTANCE.len() - 1])
                };
                let reach = reach_tier(known_for, distance, home);
                let tier = match (distance, reach) {
                    _ if begins_own && caller.areas.contains(&hit.record_id) => Tier::Here,
                    (Some(distance), _) if own_whole && distance <= REACH_BANDS_M[0] => {
                        yields = reach != Tier::Home;
                        Tier::Here
                    }
                    (Some(distance), Tier::Reach | Tier::Home)
                        if !(whole || covered || begins_own && known > PART_TYPED_WORLDWIDE) =>
                    {
                        if distance <= REACH_BANDS_M[0] {
                            Tier::Reach
                        } else {
                            Tier::Out
                        }
                    }
                    (_, tier) => tier,
                };
                weak = (begins && tier == Tier::Out && reach == Tier::Home).then_some(reach);
                strong = reach == Tier::Home;
                (
                    begins,
                    begins && !begins_own,
                    whole,
                    own_whole,
                    tier,
                    Some(known),
                )
            }
        };
        let depth = if caller.areas.contains(&hit.record_id) {
            usize::MAX - 1 - fineness(&hit.record.layer)
        } else {
            usize::MAX
        };
        let local =
            distance.is_some_and(|distance| usize::from(super::focus_band(distance)) < LOCAL_BANDS);
        let strong = strong || local;
        ranked.push(Ranked {
            hit,
            begins,
            other_only,
            tier,
            fame,
            whole,
            own_whole,
            weak,
            depth,
            strong,
            local,
            yields,
        });
    }

    let mut ranked = merge_items(pack, ranked)?;
    let band_of = |entry: &Ranked| distance_of(&entry.hit).map(super::focus_band);
    let nearest_famed = ranked
        .iter()
        .filter(|entry| entry.fame.is_some() && entry.begins && entry.tier > Tier::Out)
        .filter_map(band_of)
        .min();
    for entry in &mut ranked {
        if entry.fame.is_none()
            && entry.tier == Tier::Here
            && band_of(entry)
                .zip(nearest_famed)
                .is_some_and(|(own, famed)| own > famed)
        {
            entry.tier = Tier::Reach;
        }
    }
    let best = ranked
        .iter()
        .filter(|entry| entry.begins && entry.tier > Tier::Out)
        .filter_map(|entry| entry.fame)
        .max()
        .unwrap_or_default();
    for entry in &mut ranked {
        if entry.yields && entry.fame.is_some_and(|fame| best - fame >= FAME_GROUP) {
            entry.tier = Tier::Reach;
        }
    }
    let promoted = |entry: &Ranked| {
        entry.tier > Tier::Out
            && entry.whole
            && entry.fame.is_some_and(|fame| best - fame < FAME_GROUP)
    };
    let own_promoted = ranked
        .iter()
        .any(|entry| promoted(entry) && entry.own_whole);
    let mut buckets: BTreeMap<(bool, bool, bool, Tier), Vec<Ranked>> = BTreeMap::new();
    for entry in ranked {
        buckets
            .entry((
                entry.begins && !(own_promoted && entry.other_only),
                entry.tier > Tier::Out,
                entry.tier == Tier::Here || promoted(&entry) && (entry.own_whole || !own_promoted),
                entry.tier,
            ))
            .or_default()
            .push(entry);
    }

    let mut out = Vec::new();
    for entries in buckets.into_values().rev() {
        let (famed, legacy): (Vec<_>, Vec<_>) =
            entries.into_iter().partition(|entry| entry.fame.is_some());
        let (strong, weak): (Vec<_>, Vec<_>) = famed.into_iter().partition(|entry| entry.strong);
        let (weak_local, weak): (Vec<_>, Vec<_>) = weak.into_iter().partition(|entry| entry.local);
        let (local, legacy): (Vec<_>, Vec<_>) = legacy.into_iter().partition(|entry| entry.local);
        out.extend(fame_ordered(strong));
        out.extend(fame_ordered(weak_local));
        out.extend(local);
        out.extend(fame_ordered(weak));
        out.extend(legacy);
    }
    if let Some(at) = out
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.weak.is_some())
        .max_by_key(|(at, entry)| (entry.weak, entry.fame, std::cmp::Reverse(*at)))
        .map(|(at, _)| at)
        && at > WEAK_ROW
    {
        let entry = out.remove(at);
        out.insert(WEAK_ROW, entry);
    }
    super::rank_window::nearer_first(
        &mut out,
        options.focus,
        |entry| &entry.hit,
        |entry| (entry.begins, entry.other_only, entry.whole, entry.own_whole),
    );
    lead_with_towns(searcher, &mut out)?;
    let mut out = out.into_iter().map(|entry| entry.hit).collect::<Vec<_>>();
    out.truncate(limit);
    Ok(out)
}

fn lead_with_towns(searcher: &TextSearcher, ranked: &mut Vec<Ranked>) -> Result<()> {
    let names = ranked
        .iter()
        .map(|entry| search_key(&entry.hit.record.name).unwrap_or_default())
        .collect::<Vec<_>>();
    let mut order = (0..ranked.len()).collect::<Vec<_>>();
    for town in 1..ranked.len() {
        let entry = &ranked[town];
        let layer = &entry.hit.record.layer;
        if names[town].is_empty()
            || ![Layer::Locality, Layer::Neighbourhood]
                .iter()
                .any(|settled| settled.as_str() == layer)
        {
            continue;
        }
        let at = order
            .iter()
            .position(|&at| at == town)
            .expect("every answer has a place");
        for seat in 0..at {
            let named = order[seat];
            if ranked[named].begins <= entry.begins
                && is_named_after(
                    searcher,
                    (&ranked[named].hit, &names[named]),
                    (&entry.hit, &names[town]),
                )?
            {
                order[seat..=at].rotate_right(1);
                break;
            }
        }
    }
    let mut taken = ranked.drain(..).map(Some).collect::<Vec<_>>();
    ranked.extend(order.into_iter().filter_map(|at| taken[at].take()));
    Ok(())
}

fn is_named_after(
    searcher: &TextSearcher,
    (hit, name): (&TextSearchHit, &str),
    (town, town_name): (&TextSearchHit, &str),
) -> Result<bool> {
    if is_place(&hit.record.layer) {
        return Ok(name != town_name
            && lattice::dictionary::admin_aliases(name)
                .iter()
                .any(|bare| bare == town_name)
            && searcher
                .areas_holding(town.record_id)?
                .contains(&hit.record_id));
    }
    Ok(name
        .strip_prefix(town_name)
        .is_some_and(|rest| rest.starts_with(' '))
        && hit
            .record
            .point
            .zip(town.record.point)
            .is_some_and(|(at, town)| {
                haversine_m(at.lon, at.lat, town.lon, town.lat) <= NAMED_AFTER_M
            }))
}

fn fame_ordered(mut famed: Vec<Ranked>) -> impl Iterator<Item = Ranked> {
    famed.sort_by_key(|entry| std::cmp::Reverse(entry.fame));
    let mut grouped = Vec::with_capacity(famed.len());
    let mut leader = None;
    let mut group = 0usize;
    for entry in famed {
        let fame = entry.fame.unwrap_or_default();
        match leader {
            Some(top) if top - fame < FAME_GROUP => {}
            _ => {
                leader = Some(fame);
                group += 1;
            }
        }
        grouped.push((group, entry));
    }
    grouped.sort_by_key(|(group, entry)| {
        (
            *group,
            !entry.whole,
            entry.other_only,
            entry.depth,
            !entry.local,
            std::cmp::Reverse(entry.fame),
        )
    });
    grouped.into_iter().map(|(_, entry)| entry)
}

#[derive(Default)]
struct Folded(RefCell<HashMap<String, Fold>>);

#[derive(Clone)]
struct Fold {
    key: Option<Rc<str>>,
    words: Option<Rc<str>>,
}

impl Folded {
    fn of(&self, name: &str) -> Fold {
        if let Some(fold) = self.0.borrow().get(name) {
            return fold.clone();
        }
        let key = search_key(name);
        let words = key
            .as_deref()
            .map(|key| autocomplete_query_tokens(key).join(" "));
        let fold = Fold {
            key: key.map(Rc::from),
            words: words.map(Rc::from),
        };
        self.0.borrow_mut().insert(name.to_string(), fold.clone());
        fold
    }

    fn starts_as(&self, name: &str, tokens: &[String], typos: bool) -> bool {
        self.of(name)
            .words
            .is_some_and(|name| words_start_as(&name, tokens, typos))
    }

    fn in_order(&self, name: &str, tokens: &[String]) -> bool {
        tokens.len() >= 2
            && self
                .of(name)
                .words
                .is_some_and(|name| words_in_order(&name, tokens))
    }
}

pub(super) fn names_in_order(name: &str, tokens: &[String]) -> bool {
    tokens.len() >= 2 && super::name_words(name).is_some_and(|name| words_in_order(&name, tokens))
}

fn words_in_order(name: &str, tokens: &[String]) -> bool {
    let mut words = name.split_whitespace();
    let last = tokens.len() - 1;
    tokens
        .iter()
        .enumerate()
        .all(|(at, typed)| words.any(|word| super::types_word(typed, word, at == last)))
}

fn named_then_placed(
    folded: &Folded,
    names: &[&str],
    label: &str,
    areas: &[String],
    tokens: &[String],
) -> bool {
    if tokens.len() < 2 {
        return false;
    }
    let named = names
        .iter()
        .filter_map(|name| folded.of(name).key)
        .collect::<Vec<_>>();
    let named = named
        .iter()
        .flat_map(|key| key.split_whitespace())
        .collect::<Vec<_>>();
    let mut placed = search_words(label);
    placed.extend(areas.iter().flat_map(|area| search_words(area)));
    let last = tokens.len() - 1;
    named
        .iter()
        .any(|word| super::types_word(&tokens[0], word, false))
        && tokens.iter().enumerate().all(|(at, typed)| {
            named
                .iter()
                .copied()
                .chain(placed.iter().map(String::as_str))
                .any(|word| super::types_word(typed, word, at == last))
        })
}

fn merge_items(pack: &Reader, ranked: Vec<Ranked>) -> Result<Vec<Ranked>> {
    let mut kept: Vec<(Ranked, Twin)> = Vec::with_capacity(ranked.len());
    'entries: for mut entry in ranked {
        let mut entry_item = item(pack, &entry.hit)?;
        for (held, held_item) in &mut kept {
            let Some(swap) = twin(pack, (&held.hit, *held_item), (&entry.hit, entry_item))? else {
                continue;
            };
            if swap {
                std::mem::swap(&mut held.hit, &mut entry.hit);
                std::mem::swap(held_item, &mut entry_item);
            }
            let own = held.begins && !held.other_only || entry.begins && !entry.other_only;
            held.begins |= entry.begins;
            held.other_only = held.begins && !own;
            held.whole |= entry.whole;
            held.own_whole |= entry.own_whole;
            held.tier = held.tier.max(entry.tier);
            held.fame = held.fame.max(entry.fame);
            held.depth = held.depth.min(entry.depth);
            held.weak = held.weak.filter(|_| held.tier == Tier::Out);
            continue 'entries;
        }
        kept.push((entry, entry_item));
    }
    Ok(kept.into_iter().map(|(entry, _)| entry).collect())
}

pub(crate) fn merge_twins(pack: &Reader, hits: Vec<TextSearchHit>) -> Result<Vec<TextSearchHit>> {
    let mut kept: Vec<(TextSearchHit, Twin)> = Vec::with_capacity(hits.len());
    'hits: for hit in hits {
        let hit_item = item(pack, &hit)?;
        for (held, held_item) in &mut kept {
            if let Some(swap) = twin(pack, (held, *held_item), (&hit, hit_item))? {
                if swap {
                    *held = hit;
                    *held_item = hit_item;
                }
                continue 'hits;
            }
        }
        kept.push((hit, hit_item));
    }
    Ok(kept.into_iter().map(|(hit, _)| hit).collect())
}

type Twin = Option<Option<u32>>;

fn item(pack: &Reader, hit: &TextSearchHit) -> Result<Twin> {
    let poi = hit.record.layer == Layer::Poi.as_str();
    if !(is_place(&hit.record.layer) || poi) || is_branch(hit) {
        return Ok(None);
    }
    Ok(Some(pack.records().wikidata(hit.record_id)?))
}

fn twin(
    pack: &Reader,
    (held, held_item): (&TextSearchHit, Twin),
    (entry, entry_item): (&TextSearchHit, Twin),
) -> Result<Option<bool>> {
    let (held_place, entry_place) = (is_place(&held.record.layer), is_place(&entry.record.layer));
    let (Some(held_item), Some(entry_item)) = (held_item, entry_item) else {
        return Ok(None);
    };
    if let (Some(left), Some(right)) = (held_item, entry_item)
        && left == right
    {
        return Ok(Some(if held_place && entry_place {
            fineness(&entry.record.layer) > fineness(&held.record.layer)
        } else {
            names_count(pack, entry)? > names_count(pack, held)?
        }));
    }
    let outer = |hit: &TextSearchHit| hit.record.layer == Layer::District.as_str();
    let town = |hit: &TextSearchHit| hit.record.layer == Layer::Locality.as_str();
    let (district, locality, swap) = match (outer(held), town(held), outer(entry), town(entry)) {
        (true, _, _, true) => (held, entry, true),
        (_, true, true, _) => (entry, held, false),
        _ => return Ok(None),
    };
    let near = district
        .record
        .point
        .zip(locality.record.point)
        .is_some_and(|(a, b)| haversine_m(a.lon, a.lat, b.lon, b.lat) <= REACH_BANDS_M[0]);
    if !near {
        return Ok(None);
    }
    let names = |hit: &TextSearchHit| -> Result<HashSet<String>> {
        Ok(HashSet::from_iter(names_of(
            pack,
            hit.record_id,
            &hit.record.name,
        )?))
    };
    if names(district)?.is_disjoint(&names(locality)?) {
        return Ok(None);
    }
    let inside = pack
        .boundary_context(locality.record_id)?
        .is_some_and(|context| {
            context
                .admin_context
                .entries()
                .iter()
                .any(|area| area.record_id == district.record_id)
        });
    Ok(inside.then_some(swap))
}

fn names_count(pack: &Reader, hit: &TextSearchHit) -> Result<usize> {
    let alt_names = alt_names(pack, hit.record_id)?.len();
    Ok(pack.language_names(hit.record_id).count() + alt_names)
}

pub(super) fn alt_names(pack: &Reader, record_id: RowIndex) -> Result<Vec<String>> {
    Ok(match pack.records().record(record_id)? {
        crate::record::Record::Poi(record) => record.alt_names,
        crate::record::Record::Place(_, record) => record.alt_names,
        _ => Vec::new(),
    })
}

fn is_branch(hit: &TextSearchHit) -> bool {
    hit.record.brand.is_some()
        || hit
            .record
            .category
            .as_deref()
            .is_some_and(is_branch_category)
}

fn fineness(layer: &str) -> usize {
    [
        Layer::Country,
        Layer::Region,
        Layer::District,
        Layer::Neighbourhood,
        Layer::Locality,
    ]
    .iter()
    .position(|place| place.as_str() == layer)
    .unwrap_or(0)
}

pub(crate) fn country_of(pack: &Reader, record_id: RowIndex) -> Result<Option<CountryCode>> {
    if let Some(code) = pack.country_code(record_id) {
        return Ok(Some(code));
    }
    Ok(pack.boundary_context(record_id)?.and_then(|context| {
        context
            .admin_context
            .entries()
            .iter()
            .find_map(|entry| pack.country_code(entry.record_id))
    }))
}

pub(super) fn reaches(importance: u8, distance_m: f64) -> bool {
    reach_tier(importance, Some(distance_m), true) > Tier::Out
}

fn reach_tier(importance: u8, distance: Option<f64>, same_country: bool) -> Tier {
    let reach = reach_band(importance);
    let at = match distance {
        Some(distance) => band(&REACH_BANDS_M, distance) + usize::from(!same_country),
        None => REACH_BANDS_M.len(),
    }
    .min(REACH_BANDS_M.len());
    if at + HOME_DEPTH - 1 <= reach {
        Tier::Home
    } else if at <= reach {
        Tier::Reach
    } else {
        Tier::Out
    }
}

fn legacy_tier(hit: &TextSearchHit, distance: Option<f64>, whole: bool) -> Tier {
    let Some(distance) = distance else {
        return Tier::Out;
    };
    let near = usize::from(super::focus_band(distance)) < BIAS_BANDS;
    let own = hit.named_place && whole && hit.record.layer != Layer::Neighbourhood.as_str();
    match (near, own) {
        (true, true) => Tier::Here,
        (true, false) => Tier::Reach,
        _ => Tier::Out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_words_found_in_order_inside_a_name_begin_it() {
        let tokens = ["eaton".to_string(), "cen".to_string()];
        assert!(names_in_order("CF Toronto Eaton Centre", &tokens));
        assert!(!names_in_order("Centre Eaton", &tokens));
        assert!(!names_in_order("Eaton Centre", &tokens[..1]));
    }

    #[test]
    fn a_town_merged_with_its_district_keeps_its_place_whichever_came_first() {
        use crate::record::{
            ObjectType, PlaceLayer, PlaceRecord, Prominence, Record, SourceProvenance,
        };
        use crate::search::Caller;
        use crate::search::test_corpus::{chain, corpus, place_record};

        let mut areas = Vec::new();
        let dir = corpus("merged-town-depth", |writer| {
            let mut add = |layer, name, id, parents: &[(PlaceLayer, RowIndex)]| {
                let source = SourceProvenance::osm(ObjectType::Relation, id);
                let record = Record::Place(
                    layer,
                    PlaceRecord {
                        prominence: Prominence {
                            importance: 100,
                            linked: true,
                            languages: 10,
                        },
                        ..place_record(name, "boundary", [-79.4, 43.6], source)
                    },
                );
                let context = (!parents.is_empty()).then(|| chain(parents)).flatten();
                let row = writer.add(&record, context).expect("place");
                areas.push(row);
                row
            };
            let district = add(PlaceLayer::District, "Harrow", 1, &[]);
            let town = add(
                PlaceLayer::Locality,
                "Harrow",
                2,
                &[(PlaceLayer::District, district)],
            );
            add(
                PlaceLayer::Neighbourhood,
                "Harrowgate",
                3,
                &[
                    (PlaceLayer::District, district),
                    (PlaceLayer::Locality, town),
                ],
            );
        });
        let searcher = TextSearcher::open(&dir).expect("searcher");
        let caller = Caller {
            areas: areas.clone(),
            ..Caller::default()
        };
        let [district, town, neighbourhood] = areas[..] else {
            panic!("three places");
        };
        for order in [
            [district, town, neighbourhood],
            [town, district, neighbourhood],
        ] {
            let hits = order
                .iter()
                .map(|&id| {
                    TextSearchHit::of_record(id, searcher.pack.record_summary(id).expect("summary"))
                })
                .collect();
            let options = TextAutocompleteOptions::new("harr", 5);
            let found = rank(&searcher, &options, hits, Vec::new(), &caller, 5).expect("rank");
            let found = found.iter().map(|hit| hit.record_id).collect::<Vec<_>>();
            assert_eq!(found, [town, neighbourhood], "{order:?}");
        }
    }

    #[test]
    fn a_half_typed_town_comes_before_the_municipality_and_church_named_after_it() {
        use crate::record::{
            ObjectType, PlaceLayer, PlaceRecord, PoiRecord, Prominence, Record, SourceProvenance,
        };
        use crate::search::Caller;
        use crate::search::test_corpus::{chain, corpus, place_record};

        let mut rows = Vec::new();
        let dir = corpus("named-after-a-town", |writer| {
            let known = |importance| Prominence {
                importance,
                linked: true,
                languages: 10,
            };
            let town = |name, id, importance, point| PlaceRecord {
                prominence: known(importance),
                ..place_record(
                    name,
                    "place",
                    point,
                    SourceProvenance::osm(ObjectType::Relation, id),
                )
            };
            let locality = |place| Record::Place(PlaceLayer::Locality, place);
            let municipality = writer
                .add(
                    &locality(town("Esbjerg Kommune", 1, 120, [8.4, 55.5])),
                    None,
                )
                .expect("municipality");
            let held = chain(&[(PlaceLayer::Locality, municipality)]);
            let church = |id, point| PoiRecord {
                prominence: known(120),
                ..crate::search::test_corpus::poi(
                    id,
                    "Esbjerg Kirke",
                    "amenity:place_of_worship",
                    point,
                )
            };
            let near = writer
                .add(&church(3, [8.45, 55.47]).into(), None)
                .expect("church");
            let city = writer
                .add(&locality(town("Esbjerg", 2, 100, [8.45, 55.46])), held)
                .expect("city");
            rows.extend([municipality, near, city]);
        });
        let searcher = TextSearcher::open(&dir).expect("searcher");
        let hits = rows
            .iter()
            .map(|&id| {
                TextSearchHit::of_record(id, searcher.pack.record_summary(id).expect("summary"))
            })
            .collect();
        let options = TextAutocompleteOptions::new("esbj", 5);
        let found =
            rank(&searcher, &options, hits, Vec::new(), &Caller::default(), 5).expect("rank");
        assert_eq!(found[0].record_id, rows[2]);
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn a_shop_or_cafe_is_a_branch_and_a_monument_is_not() {
        assert!(is_branch_category("shop:supermarket"));
        assert!(is_branch_category("amenity:cafe"));
        assert!(!is_branch_category("historic:monument"));
        assert!(!is_branch_category("shop:mall"));
        assert!(!is_branch_category("aeroway:aerodrome"));
    }

    #[test]
    fn a_caller_deep_inside_a_places_reach_is_at_home() {
        assert_eq!(reach_tier(144, Some(168_000.0), false), Tier::Home);
        assert_eq!(reach_tier(144, Some(650_000.0), false), Tier::Reach);
        assert_eq!(reach_tier(143, Some(650_000.0), true), Tier::Home);
        assert_eq!(reach_tier(77, Some(40_000.0), true), Tier::Reach);
        assert_eq!(reach_tier(77, Some(60_000.0), true), Tier::Out);
        assert_eq!(reach_tier(114, Some(450_000.0), true), Tier::Reach);
        assert_eq!(reach_tier(114, Some(600_000.0), true), Tier::Out);
        assert_eq!(reach_tier(150, Some(17_000_000.0), false), Tier::Reach);
        assert_eq!(reach_tier(169, Some(5_570_000.0), false), Tier::Reach);
        assert_eq!(reach_tier(169, None, false), Tier::Reach);
        assert_eq!(reach_tier(144, None, false), Tier::Out);
    }
}
