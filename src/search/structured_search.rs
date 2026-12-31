use super::*;

pub(super) struct StructuredSearch<'a> {
    pub(super) documents: documents::Documents<'a>,
    pub(super) judging: judging::Judging<'a>,
}

impl StructuredSearch<'_> {
    pub(super) fn structured_stage(
        &self,
        cx: &StructuredContext<'_, '_>,
        pool: &mut Pool,
        waiting: &mut Vec<(usize, TextSearchHit)>,
    ) -> Result<bool> {
        let Some(structured) = cx.structured else {
            return Ok(false);
        };
        #[cfg(test)]
        LAST_STRUCTURED.with(|last| last.set(false));
        let mut placed_outside = PlacedOutside::default();
        let mut first = None;
        for (index, reading) in cx.readings.iter().enumerate().filter(|(index, reading)| {
            *index >= cx.from
                && !reading.plan.subject.is_empty()
                && reading.plan.house_number.is_some()
        }) {
            let top = *first.get_or_insert(index) == index;
            let plan = &reading.plan;
            let stated = &cx.stated[index];
            let mut ties = Vec::new();
            let ranking = plan_ranking(
                plan,
                cx.search.query_words,
                cx.search.focus,
                stated.postcode.clone(),
            );
            let found =
                self.structured_reading(structured, cx.search, plan, stated, &ranking, &mut ties)?;
            let judge = |hits| {
                self.judging.judged(
                    plan,
                    Attempt::Scoped,
                    &ranking,
                    stated,
                    hits,
                    cx.request,
                    usize::MAX,
                )
            };
            let Judged {
                hits,
                outside,
                settling,
                ..
            } = judge(found)?;
            let settling = settling
                .into_iter()
                .filter(|&at| !placed_outside.by_earlier(&hits[at], index, cx.stated))
                .collect::<Vec<_>>();
            for hit in outside {
                placed_outside.note(&hit, index);
                pool.push(index, hit, Pooled::Outside);
            }
            let mut settled = settling
                .iter()
                .map(|&at| hits[at].clone())
                .collect::<Vec<_>>();
            one_per_item(self.documents.pack, &mut settled, usize::MAX)?;
            if let ([_], Some(&at), true) = (settled.as_slice(), settling.first(), top) {
                let hit = hits.into_iter().nth(at).expect("a settling spot");
                let tied = ties
                    .into_iter()
                    .filter(|(best, _)| *best == hit.record_id)
                    .map(|(_, tie)| tie)
                    .collect::<Vec<_>>();
                pool.push_answer(index, hit, plan);
                if !tied.is_empty() {
                    for other in judge(tied)?.hits {
                        pool.push_answer(index, other, plan);
                    }
                }
                #[cfg(test)]
                LAST_STRUCTURED.with(|last| last.set(true));
                return Ok(true);
            }
            for hit in hits {
                if hit.placement == Placement::Silent {
                    waiting.push((index, hit));
                    continue;
                }
                pool.push_answer(index, hit, plan);
            }
            if pool.found_inside(cx.readings, index + 1) {
                break;
            }
        }
        Ok(false)
    }

    fn structured_reading(
        &self,
        structured: &StructuredIndex,
        search: &Search<'_>,
        plan: &QueryPlan,
        stated: &StatedPlaces,
        ranking: &Ranking,
        ties: &mut Vec<(RowIndex, TextSearchHit)>,
    ) -> Result<Vec<TextSearchHit>> {
        let countries = Self::structured_countries(stated, &search.filters);
        let mut places = gazetteer_places(structured, stated, &countries);
        if places.is_empty() && plan.context.iter().all(ContextPart::is_postcode) {
            let postal = stated
                .postcode
                .forms
                .iter()
                .flat_map(|form| structured.places(form, &countries))
                .collect::<Vec<_>>();
            if !postal.is_empty() {
                places.push(postal);
            }
        }
        if places.is_empty() {
            return Ok(Vec::new());
        }
        let mut street_countries = places
            .iter()
            .flatten()
            .map(|place| place.country.as_str())
            .collect::<Vec<_>>();
        street_countries.sort_unstable();
        street_countries.dedup();
        let lists_of = |street: String| structured.street_lists(&street, &street_countries);
        let lists = self
            .query_street_keys(plan)
            .into_iter()
            .flat_map(lists_of)
            .collect::<Vec<_>>();
        let mut supported = Vec::new();
        for list in &lists {
            self.list_support(structured, list, &places, &mut supported);
        }
        if supported.is_empty() {
            for list in self
                .street_matches(structured, plan, &places, &countries)
                .into_iter()
                .flat_map(lists_of)
            {
                if !lists.contains(&list) {
                    self.list_support(structured, &list, &places, &mut supported);
                }
            }
        }
        if supported.is_empty() {
            return Ok(Vec::new());
        }
        supported.sort_unstable_by(|left: &(DocId, usize), right| {
            left.0.cmp(&right.0).then(right.1.cmp(&left.1))
        });
        supported.dedup_by_key(|(doc, _)| *doc);
        let searcher = self.documents.queries.reader.searcher();
        let base_plan = plan.with_base_house_number();
        let postcode = &stated.postcode;
        let rank = |ranked: &QueryPlan| {
            plan_ranking(ranked, search.query_words, search.focus, postcode.clone())
        };
        let descriptors = self
            .judging
            .descriptors(plan.subject.iter().map(|word| word.text.as_str()));
        let filters = &search.filters;
        let keep = |filters: &Filters<'_>, hit: &TextSearchHit| -> Result<bool> {
            crate::stop::check()?;
            Ok(filters.admit(hit) && !self.judging.street_contradicts(&descriptors, hit))
        };
        let candidates = self.number_forms(&searcher, &supported, plan, base_plan.as_ref())?;
        if candidates.is_empty() {
            let most = supported
                .iter()
                .map(|(_, support)| *support)
                .max()
                .expect("supported documents");
            let street_ranking = rank(&QueryPlan {
                house_number: None,
                ..plan.clone()
            });
            let best = supported
                .iter()
                .filter(|(_, support)| *support == most)
                .map(|&(doc, support)| (doc, support, FORM_STREET, false))
                .collect::<Vec<_>>();
            let best_docs = best.iter().map(|(doc, ..)| *doc).collect::<Vec<_>>();
            let spots = self.spots(best, postcode)?;
            let mut found = Vec::new();
            for spot in &spots {
                if let Some(hit) = self.structured_side(plan, ranking, &spot.docs)?
                    && keep(filters, &hit)?
                    && hit.record.point.is_some()
                {
                    found.push(hit);
                }
            }
            if !found.is_empty() {
                return Ok(unique_hits(found));
            }
            if !self.documents.pack.tiger_ranges.is_empty() && plan.unit.is_none() {
                let street_filters = Filters {
                    layer: filters
                        .named_layer()
                        .filter(|layer| *layer != Layer::Interpolation.as_str()),
                    ..*filters
                };
                let mut estimates = Vec::new();
                for spot in &spots {
                    if let Some(street) =
                        self.street_answer(&searcher, spot, &street_ranking, &mut |hit| {
                            keep(&street_filters, hit)
                        })?
                        && let Some(hit) = self
                            .documents
                            .estimator()
                            .tiger_estimate(&street, ranking)?
                        && keep(filters, &hit)?
                    {
                        estimates.push(hit);
                    }
                }
                if estimates.len() == 1 && estimates[0].record.point.is_some() {
                    return Ok(estimates);
                }
            }
            if let Some(hit) = self.structured_neighbour(plan, ranking, &best_docs)?
                && keep(filters, &hit)?
                && hit.record.point.is_some()
            {
                return Ok(vec![hit]);
            }
            let mut pieces = Vec::new();
            for spot in spots {
                if let Some(street) =
                    self.street_answer(&searcher, &spot, &street_ranking, &mut |hit| {
                        keep(filters, hit)
                    })?
                {
                    pieces.push((street, spot.points));
                }
            }
            return Ok(if most >= places.len() {
                unique_hits(Self::join_road_pieces(pieces))
            } else {
                Vec::new()
            });
        }
        let numbered_hit =
            |doc, form, agreement, ranking: &Ranking| -> Result<Option<TextSearchHit>> {
                let mut key = RankKey::text(0.0);
                key.stated = form >= FORM_RANGE_START;
                key.postcode_agreement = agreement;
                let window = self.documents.rank_window(&searcher, ranking);
                let Some(address) = self.documents.doc_address(doc) else {
                    return Ok(None);
                };
                Ok(window
                    .rank_documents(vec![(key, address)], 1, &mut |hit| keep(filters, hit))?
                    .into_iter()
                    .next())
            };
        if let [(doc, _, FORM_EXACT, false)] = candidates.as_slice()
            && postcode.forms.is_empty()
        {
            if self.documents.doc_point(*doc).is_none() {
                return Ok(Vec::new());
            }
            return Ok(numbered_hit(*doc, FORM_EXACT, 0, ranking)?
                .filter(|hit| hit.record.point.is_some())
                .into_iter()
                .collect());
        }
        let base_ranking = base_plan.as_ref().map(rank);
        let mut found = Vec::new();
        for spot in self.spots(candidates, postcode)? {
            let (_, form, _, agreement) = spot.head.order;
            let ranking = if spot.head.base {
                base_ranking
                    .as_ref()
                    .expect("a base ranking for a base number")
            } else {
                ranking
            };
            let doc = self.best_tied_document(&searcher, plan, ranking, &spot.tied)?;
            let ranked = |doc| numbered_hit(doc, form, agreement, ranking);
            let Some(hit) = ranked(doc)? else { continue };
            for tied in spot.tied.into_iter().filter(|&tied| tied != doc) {
                if let Some(other) = ranked(tied)?
                    && other.record_id != hit.record_id
                {
                    ties.push((hit.record_id, other));
                }
            }
            if hit.record.point.is_some() {
                found.push(hit);
            }
        }
        Ok(unique_hits(found))
    }

    fn spots(
        &self,
        candidates: Vec<(DocId, usize, u8, bool)>,
        postcode: &QueryPostcode,
    ) -> Result<Vec<Spot>> {
        let documents = candidates.len();
        let mut keyed = Vec::with_capacity(documents);
        for (doc, support, form, base) in candidates {
            let Some((columns, local)) = self.documents.doc_columns(doc) else {
                continue;
            };
            let Some([lon, lat]) = self.documents.doc_point(doc) else {
                continue;
            };
            let layer = if form == FORM_STREET {
                let Some(layer) = self.documents.doc_layer(doc) else {
                    continue;
                };
                Some(layer)
            } else {
                None
            };
            let agreement = if postcode.forms.is_empty() {
                0
            } else {
                columns.postcode_agreement(local, postcode, documents, || None)?
            };
            let street = layer == Some(structured::LAYER_STREET);
            keyed.push(Keyed {
                order: (support, form, street, agreement),
                doc,
                base,
                address: layer == Some(structured::LAYER_ADDRESS),
                point: [dequantize(lon), dequantize(lat)],
            });
        }
        keyed.sort_by(|left, right| right.order.cmp(&left.order).then(left.doc.cmp(&right.doc)));
        let mut spots = Vec::<Spot>::new();
        for item in keyed {
            let room = spots.len() < STRUCTURED_SPOTS;
            let near = spots.iter_mut().find(|spot| {
                haversine_m(
                    spot.head.point[0],
                    spot.head.point[1],
                    item.point[0],
                    item.point[1],
                ) <= SPOT_M
            });
            match near {
                Some(spot) => {
                    if spot.docs.len() < NEIGHBOUR_DOCUMENTS {
                        spot.docs.push(item.doc);
                    }
                    if item.order == spot.head.order
                        && item.base == spot.head.base
                        && spot.tied.len() < NEIGHBOUR_DOCUMENTS
                    {
                        spot.tied.push(item.doc);
                    }
                    if item.address && spot.points.len() < SPOT_POINTS {
                        spot.points.push(item.point);
                    }
                }
                None if room => spots.push(Spot {
                    docs: vec![item.doc],
                    tied: vec![item.doc],
                    points: if item.address {
                        vec![item.point]
                    } else {
                        Vec::new()
                    },
                    head: item,
                }),
                None => {}
            }
        }
        Ok(spots)
    }

    fn street_answer(
        &self,
        searcher: &Searcher,
        spot: &Spot,
        ranking: &Ranking,
        keep: &mut impl FnMut(&TextSearchHit) -> Result<bool>,
    ) -> Result<Option<TextSearchHit>> {
        let Some(address) = self.documents.doc_address(spot.head.doc) else {
            return Ok(None);
        };
        let mut key = RankKey::text(0.0);
        key.postcode_agreement = spot.head.order.3;
        let Some(mut hit) = self
            .documents
            .rank_window(searcher, ranking)
            .rank_documents(vec![(key, address)], 1, keep)?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        if hit.record.layer != Layer::Street.as_str() {
            return Ok(None);
        }
        let record = &mut hit.record;
        let point =
            densest(&spot.points).or_else(|| record.point.map(|point| [point.lon, point.lat]));
        let Some(point) = point else {
            return Ok(None);
        };
        street_at(record, point);
        Ok(Some(hit))
    }

    fn join_road_pieces(pieces: Vec<(TextSearchHit, Vec<[f64; 2]>)>) -> Vec<TextSearchHit> {
        let (mut hits, named): (Vec<_>, Vec<_>) = pieces
            .into_iter()
            .map(|(hit, mut points)| {
                if points.is_empty() {
                    let point = hit.record.point.expect("a street answer has a point");
                    points.push([point.lon, point.lat]);
                }
                let name = road::RoadName::of(&hit.record.name);
                (Some(hit), (name, points))
            })
            .unzip();
        let groups = road::road_groups(&named);
        let mut joined = Vec::with_capacity(groups.len());
        for group in groups {
            let Some(mut hit) = hits[group[0]].take() else {
                continue;
            };
            if group.len() > 1 {
                let points = group
                    .iter()
                    .flat_map(|&at| named[at].1.iter().copied())
                    .collect::<Vec<_>>();
                if let Some([lon, lat]) = road::road_middle(&points) {
                    hit.record.point = Some(Point {
                        lon,
                        lat,
                        precision: PointPrecision::Estimated,
                    });
                }
            }
            joined.push(hit);
        }
        joined
    }

    fn structured_side(
        &self,
        plan: &QueryPlan,
        ranking: &Ranking,
        docs: &[DocId],
    ) -> Result<Option<TextSearchHit>> {
        let number = plan.house_number.as_ref().expect("a numbered reading").base;
        let (lower, higher) =
            self.structured_neighbours(plan, ranking, docs, number, NEIGHBOUR_DOCUMENTS)?;
        let side = |neighbour: &Neighbour| neighbour.number % 2 == number % 2;
        let lower = lower.into_iter().filter(side).collect::<Vec<_>>();
        let higher = higher
            .into_iter()
            .filter(|neighbour| side(neighbour) && neighbour.number > number)
            .collect::<Vec<_>>();
        let mut hit =
            self.documents
                .estimator()
                .place_between(number, &lower, &higher, ROAD_SETBACK_M)?;
        if let Some(hit) = &mut hit {
            hit.record.layer = Layer::Interpolation.as_str().to_string();
        }
        Ok(hit)
    }

    fn street_matches(
        &self,
        structured: &StructuredIndex,
        plan: &QueryPlan,
        places: &[Vec<Place>],
        countries: &[String],
    ) -> Vec<String> {
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        struct StreetMatch {
            letters: std::cmp::Reverse<usize>,
            bytes: usize,
            name: String,
        }
        let words = plan.subject_texts();
        let Some(key) = street_keys_of_context(self.documents.queries.tagger, &words)
            .into_iter()
            .next()
        else {
            return Vec::new();
        };
        let query = key.split_whitespace().collect::<Vec<_>>();
        let dictionaries = self.documents.queries.tagger.dictionaries();
        let describes = |word: &str| dictionaries.describes_street(word);
        let Some(first) = query.iter().position(|word| !describes(word)) else {
            return Vec::new();
        };
        let words = query[first..]
            .iter()
            .copied()
            .filter(|word| !describes(word))
            .collect::<Vec<_>>();
        let initial = first_chars(words[0]);
        let required = if words[1..]
            .iter()
            .map(|word| word.chars().count())
            .sum::<usize>()
            < 4
        {
            Some(initial)
        } else {
            words
                .iter()
                .copied()
                .find(|word| {
                    word.chars().count() >= 4 || word.bytes().any(|byte| byte.is_ascii_digit())
                })
                .map(first_chars)
        };
        let mut per_word = Vec::new();
        let mut oversized = false;
        for places in places {
            let cells = if places.iter().all(|place| !place.capped()) {
                if places
                    .iter()
                    .any(|place| structured.has_at_least_cells(place, MATCH_CELLS + 1))
                {
                    oversized = true;
                    continue;
                }
                let mut cells = places
                    .iter()
                    .flat_map(|place| structured.place_ring(place))
                    .collect::<Vec<_>>();
                cells.sort_unstable();
                cells.dedup();
                if cells.len() > MATCH_CELLS {
                    oversized = true;
                    continue;
                }
                Some(cells)
            } else {
                places
                    .iter()
                    .map(|place| structured::box_cells(place.extent, MATCH_CELLS))
                    .collect::<Option<Vec<_>>>()
                    .map(|cells| cells.concat())
            };
            if let Some(cells) = cells.filter(|cells| !cells.is_empty()) {
                per_word.push(cells);
            }
        }
        let mut cells = Vec::new();
        if !oversized {
            cells = if per_word.len() == 1 {
                per_word.pop().unwrap_or_default()
            } else {
                per_word.concat()
            };
            cells.sort_unstable();
            cells.dedup();
        }
        if oversized || cells.len() > MATCH_CELLS {
            cells = per_word
                .into_iter()
                .min_by_key(Vec::len)
                .filter(|cells| cells.len() <= MATCH_CELLS)
                .unwrap_or_default();
        }
        if cells.is_empty() {
            return Vec::new();
        }
        let place_words = context_words(plan);
        structured
            .matching_streets(&cells, countries, |name| {
                let starts = |prefix: &str| {
                    prefix.chars().next().is_none_or(|letter| {
                        name.starts_with(letter)
                            || name
                                .match_indices(letter)
                                .any(|(at, _)| name[..at].ends_with(char::is_whitespace))
                    })
                };
                let named = starts(initial);
                if !named
                    && !required.map_or_else(
                        || name.contains(char::is_whitespace),
                        |next| next != initial && starts(next),
                    )
                {
                    return None;
                }
                let letters = street_words_match(&words, name).or_else(|| {
                    if named {
                        street_named_in(&query, first, name, describes, &place_words)
                    } else {
                        None
                    }
                })?;
                Some(StreetMatch {
                    letters: std::cmp::Reverse(letters),
                    bytes: name.len(),
                    name: name.to_owned(),
                })
            })
            .into_iter()
            .take(MATCHED_STREETS)
            .map(|street| street.name)
            .collect()
    }

    fn number_forms(
        &self,
        searcher: &Searcher,
        supported: &[(DocId, usize)],
        plan: &QueryPlan,
        base_plan: Option<&QueryPlan>,
    ) -> Result<Vec<(DocId, usize, u8, bool)>> {
        let number = plan.house_number.as_ref().expect("a numbered reading");
        let unit = plan.unit.as_deref();
        let mut forms = HashMap::<DocId, (u8, bool)>::new();
        for (doc, stated) in self
            .documents
            .numbered_docs(searcher, supported, number, unit)?
        {
            let form = if stated { FORM_EXACT } else { FORM_RANGE };
            forms.insert(doc, (form, false));
        }
        if let Some(base_plan) = base_plan {
            let base = base_plan.house_number.as_ref().expect("a base number");
            for (doc, stated) in self
                .documents
                .numbered_docs(searcher, supported, base, unit)?
            {
                let form = if stated { FORM_RANGE_START } else { FORM_RANGE };
                let held = forms.entry(doc).or_insert((form, true));
                if held.0 < form {
                    *held = (form, true);
                }
            }
        }
        let mut forms = forms
            .into_iter()
            .map(|(doc, (form, base))| {
                let at = supported
                    .binary_search_by_key(&doc, |(held, _)| *held)
                    .expect("numbered documents came from supported streets");
                (doc, supported[at].1, form, base)
            })
            .collect::<Vec<_>>();
        if let Some(most) = forms.iter().map(|(_, support, ..)| *support).max() {
            forms.retain(|(_, support, ..)| *support == most);
        }
        Ok(forms)
    }

    fn query_street_keys(&self, plan: &QueryPlan) -> Vec<String> {
        let words = plan.subject_texts();
        let mut keys = street_keys_of_context(self.documents.queries.tagger, &words);
        if plan.subject.iter().any(|word| word.corrected.is_some()) {
            let corrected = plan
                .subject
                .iter()
                .map(|word| word.corrected.clone().unwrap_or_else(|| word.text.clone()))
                .collect::<Vec<_>>();
            for key in street_keys_of_context(self.documents.queries.tagger, &corrected) {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    fn list_support(
        &self,
        structured: &StructuredIndex,
        list: &structured::StreetList,
        places: &[Vec<Place>],
        supported: &mut Vec<(DocId, usize)>,
    ) {
        let here = places
            .iter()
            .map(|places| {
                places
                    .iter()
                    .filter(|place| place.country == list.country)
                    .collect::<Vec<_>>()
            })
            .filter(|places| !places.is_empty())
            .collect::<Vec<_>>();
        if here.is_empty() {
            return;
        }
        let mut ranges = Vec::<(usize, usize)>::new();
        let uncapped = here
            .iter()
            .filter(|places| places.iter().all(|place| !place.capped()))
            .flatten()
            .copied();
        let mut range = structured::cell_ranges(list.len(), |at| {
            structured
                .list_cell(list, at)
                .unwrap_or_else(|| self.documents.doc_cell(structured.list_doc(list, at)))
        });
        if uncapped
            .clone()
            .any(|place| structured.has_at_least_cells(place, list.len()))
        {
            ranges.push((0, list.len()));
        } else if uncapped.clone().next().is_none() {
            let extent = |places: &Vec<&Place>| {
                places
                    .iter()
                    .flat_map(|place| structured::box_rows(place.extent))
                    .map(|(row, west, east)| range((row << 16) | west, (row << 16) | east))
                    .collect::<Vec<_>>()
            };
            let smallest = here
                .iter()
                .map(extent)
                .min_by_key(|ranges| ranges.iter().map(|(from, to)| to - from).sum::<usize>());
            if let Some(smallest) = smallest
                && smallest.iter().map(|(from, to)| to - from).sum::<usize>() <= EXTENT_READ
            {
                ranges = smallest;
            }
        } else {
            let mut cells = uncapped
                .flat_map(|place| structured.place_ring(place))
                .collect::<Vec<_>>();
            cells.sort_unstable();
            cells.dedup();
            if cells.len() >= list.len() {
                ranges.push((0, list.len()));
            } else {
                for run in cells.chunk_by(|left, right| left.checked_add(1) == Some(*right)) {
                    ranges.push(range(run[0], run[run.len() - 1]));
                }
            }
        }
        ranges.retain(|(from, to)| from < to);
        ranges.sort_unstable();
        let mut merged = Vec::<(usize, usize)>::with_capacity(ranges.len());
        for (from, to) in ranges {
            match merged.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => merged.push((from, to)),
            }
        }
        let by_cell = here.iter().flatten().all(|place| !place.capped());
        let mut last = None;
        for (from, to) in merged {
            for at in from..to {
                let doc = std::cell::LazyCell::new(|| structured.list_doc(list, at));
                let (cell, [lon, lat]) = match structured.list_cell(list, at) {
                    Some(cell) if by_cell && cell != structured::cell(0, 0) => (cell, [0, 0]),
                    _ => {
                        let Some([lon, lat]) = self.documents.doc_point(*doc) else {
                            continue;
                        };
                        (structured::cell(lon, lat), [lon, lat])
                    }
                };
                let support = if let Some((previous, support)) = last
                    && previous == cell
                {
                    support
                } else {
                    let support = here
                        .iter()
                        .filter(|places| {
                            places
                                .iter()
                                .any(|place| structured.place_holds(place, cell, lon, lat))
                        })
                        .count();
                    if by_cell {
                        last = Some((cell, support));
                    }
                    support
                };
                if support > 0 {
                    supported.push((*doc, support));
                }
            }
        }
    }

    fn structured_countries(stated: &StatedPlaces, filters: &Filters<'_>) -> Vec<String> {
        if filters.countries.is_empty() {
            stated
                .countries
                .iter()
                .map(|country| country.as_str().to_string())
                .collect()
        } else {
            filters
                .countries
                .iter()
                .map(|country| country.trim().to_ascii_uppercase())
                .collect()
        }
    }

    fn structured_neighbour(
        &self,
        plan: &QueryPlan,
        ranking: &Ranking,
        docs: &[DocId],
    ) -> Result<Option<TextSearchHit>> {
        let Some(number) = plan.house_number.as_ref().map(|number| number.base) else {
            return Ok(None);
        };
        let (lower, higher) =
            self.structured_neighbours(plan, ranking, docs, number, STRUCTURED_CANDIDATES)?;
        self.documents
            .estimator()
            .place_between(number, &lower, &higher, ROAD_SETBACK_M)
    }

    fn structured_neighbours(
        &self,
        plan: &QueryPlan,
        ranking: &Ranking,
        docs: &[DocId],
        number: u32,
        take: usize,
    ) -> Result<(Vec<Neighbour>, Vec<Neighbour>)> {
        let searcher = self.documents.queries.reader.searcher();
        let docs = docs
            .iter()
            .filter(|&&doc| {
                matches!(
                    self.documents.doc_layer(doc),
                    Some(structured::LAYER_ADDRESS | structured::LAYER_POI)
                )
            })
            .filter_map(|&doc| self.documents.doc_address(doc))
            .take(take)
            .collect::<Vec<_>>();
        let (mut lower, mut higher) =
            self.documents
                .estimator()
                .neighbours_of(&searcher, docs, ranking, number, |_| true)?;
        held_to_places(plan, &mut lower, &mut higher);
        Ok((lower, higher))
    }

    fn best_tied_document(
        &self,
        searcher: &Searcher,
        plan: &QueryPlan,
        ranking: &Ranking,
        tied: &[DocId],
    ) -> Result<DocId> {
        let first = tied[0];
        if tied.len() < 2 {
            return Ok(first);
        }
        let records = self.documents.pack.records();
        let mut best = ((0, false), first);
        for &doc in tied {
            let Some(address) = self.documents.doc_address(doc) else {
                continue;
            };
            let (record_id, count) = document_records(self.documents.columns, searcher, address)?;
            let mut unit = false;
            if ranking.unit.is_some() {
                for (record, _, _) in self
                    .documents
                    .rank_window(searcher, ranking)
                    .hit_records(record_id, count)?
                {
                    let record = self.documents.pack.record_summary(record)?;
                    if unit_match(&record, ranking) == Some(PartMatch::Matched) {
                        unit = true;
                        break;
                    }
                }
            }
            let street = match records.record(record_id)? {
                Record::Address(record) => record.address.street.or(record.address.place),
                Record::Poi(PoiRecord {
                    address: Some(address),
                    ..
                }) => address.street.or(address.place),
                Record::Street(record) => Some(record.name),
                _ => None,
            };
            let mut words = HashSet::new();
            for word in street
                .as_deref()
                .and_then(search_key)
                .iter()
                .flat_map(|key| key.split_whitespace())
            {
                words.extend(lattice::forms_both_ways(word));
                words.insert(word.to_string());
            }
            let held = plan
                .subject
                .iter()
                .filter(|word| {
                    words.contains(&word.text)
                        || lattice::other_forms(&word.text)
                            .iter()
                            .any(|form| words.contains(form))
                })
                .count();
            if (held, unit) > best.0 {
                best = ((held, unit), doc);
            }
        }
        Ok(best.1)
    }
}

fn gazetteer_places(
    structured: &StructuredIndex,
    stated: &StatedPlaces,
    countries: &[String],
) -> Vec<Vec<Place>> {
    [&stated.town, &stated.detail, &stated.region]
        .into_iter()
        .flatten()
        .map(|level| {
            level
                .names
                .iter()
                .flat_map(|name| {
                    let places = structured.places(&name.join(" "), countries);
                    let digits = name
                        .iter()
                        .any(|word| word.chars().any(|character| character.is_ascii_digit()));
                    if places.is_empty() && digits && name.len() > 1 {
                        structured.places(&name.concat(), countries)
                    } else {
                        places
                    }
                })
                .collect::<Vec<_>>()
        })
        .filter(|places| !places.is_empty())
        .collect()
}

fn unique_hits(mut found: Vec<TextSearchHit>) -> Vec<TextSearchHit> {
    let mut seen = HashSet::new();
    found.retain(|hit| seen.insert(hit.record_id));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::test_corpus::*;

    #[test]
    fn numbered_spots_use_only_index_columns_before_ranking() {
        let searcher = TextSearcher::open(&*STRUCTURED).expect("searcher");
        let search = searcher.structured_search();
        let end = search.documents.segments.last().expect("segment").2;
        let candidates = (0..end)
            .map(|doc| {
                (
                    doc,
                    1,
                    if doc % 2 == 0 { FORM_EXACT } else { FORM_RANGE },
                    false,
                )
            })
            .collect();
        let before = crate::pack::record_store::reads();
        let spots = search
            .spots(candidates, &QueryPostcode::default())
            .expect("spots");
        assert!(!spots.is_empty());
        assert_eq!(crate::pack::record_store::reads(), before);
    }

    #[test]
    fn a_structured_record_keeps_its_best_supported_spot() {
        let searcher = TextSearcher::open(&*STRUCTURED).expect("searcher");
        let search = searcher.structured_search();
        let end = search.documents.segments.last().expect("segment").2;
        let candidates = (0..end)
            .rev()
            .map(|doc| {
                let support = 1 + doc as usize % 2;
                let form = if doc % 3 == 0 { FORM_EXACT } else { FORM_RANGE };
                (doc, support, form, false)
            })
            .collect::<Vec<_>>();
        let spots = search
            .spots(candidates, &QueryPostcode::default())
            .expect("spots");
        assert!(spots.len() > 1);
        assert!(
            spots
                .windows(2)
                .all(|pair| pair[0].head.order >= pair[1].head.order)
        );
        let hit = |id, label: &str| {
            TextSearchHit::of_record(
                id,
                Summary {
                    label: label.to_owned(),
                    ..street_summary()
                },
            )
        };
        let found = unique_hits(vec![hit(3, "first"), hit(2, "second"), hit(3, "later")]);
        assert_eq!(
            found
                .iter()
                .map(|hit| hit.record.label.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    #[test]
    fn every_postcode_of_a_street_counts_for_an_address_without_its_own() {
        let dir = corpus("street-postcodes", |writer| {
            let mut held = address_record("osm:node:1", "5", "Quarry Lane", Some("Kelso"), None);
            held.street_postcodes = vec!["20001".to_string(), "20002".to_string()];
            write_located(writer, held, [-79.0, 43.0], None);
            let unknown = address_record("osm:node:2", "5", "Quarry Lane", Some("Kelso"), None);
            write_located(writer, unknown, [-79.1, 43.0], None);
        });
        let searcher = TextSearcher::open(&dir).expect("searcher");
        let search = searcher.structured_search();
        let end = search.documents.segments.last().expect("segment").2;
        for postcode in ["20001", "20002"] {
            let candidates = (0..end).map(|doc| (doc, 1, FORM_EXACT, false)).collect();
            let spots = search
                .spots(candidates, &QueryPostcode::of(&[postcode.to_string()]))
                .expect("spots");
            let (columns, doc) = search
                .documents
                .doc_columns(spots[0].head.doc)
                .expect("a document");
            let record_id = columns.rows.record_id(doc);
            let record = searcher.pack.record_summary(record_id).expect("summary");
            assert_eq!(record.id, "osm:node:1", "{postcode}");
        }
    }

    #[test]
    fn a_postcode_alone_can_locate_a_numbered_street_in_the_structured_index() {
        let dir = corpus("postal-street", |writer| {
            for (n, code, lon) in [
                (101, "41001", -81.),
                (102, "41002", -80.),
                (103, "41003", -79.),
            ] {
                writer
                    .add(&postcode_record(code, None, [lon, 40.]), None)
                    .expect("postcode");
                for (offset, road) in [(0, "Birch Lane"), (10, "Cedar Road")] {
                    let id = format!("osm:node:{}", n + offset);
                    write_located(
                        writer,
                        address_record(&id, "17", road, None, Some(code)),
                        [lon, 40.],
                        None,
                    );
                }
            }
        });
        let s = TextSearcher::open(&dir).expect("open");
        for (n, code) in [(101, "41001"), (102, "41002"), (103, "41003")] {
            for (offset, road) in [(0, "Birch Lane"), (10, "Cedar Road")] {
                let q = format!("17 {road} {code}");
                let id = format!("osm:node:{}", n + offset);
                assert_eq!(structured_answer(&s, &q), (vec![id.clone()], true), "{q}");
                for limit in [1, 5, 10] {
                    assert_eq!(top_ids_limited(&s, &q, limit)[0], id, "{q}");
                }
            }
        }
    }

    #[test]
    fn the_structured_stage_answers_as_the_text_search_does() {
        let structured = TextSearcher::open(&*STRUCTURED).expect("searcher");
        assert!(
            structured.structured.is_some(),
            "the Pack holds its structured index"
        );
        let plain = TextSearcher::open(&*STRUCTURED)
            .expect("searcher")
            .without_structured();
        for query in [
            "10 Queen Street Toronto",
            "10 Queen St, Ottawa",
            "10 Queen Street Toronto M5H 2N2",
            "7 Hauptstr Berlin",
        ] {
            assert_eq!(
                structured_answer(&structured, query),
                (top_ids_limited(&plain, query, 1), true),
                "{query}"
            );
        }
        for query in ["12 Queen Street", "10 Quen Street Toronto"] {
            assert_eq!(
                structured_answer(&structured, query),
                (top_ids_limited(&plain, query, 1), false),
                "{query}"
            );
        }
        let query = "64 Hauptstraße Potsdam";
        assert_eq!(
            top_ids_limited(&structured, query, 1),
            top_ids_limited(&plain, query, 1)
        );
        let query = "10 Queen Street Toronto K1P 5G4";
        let found = top_ids_limited(&structured, query, 1);
        assert_eq!(found, top_ids_limited(&plain, query, 1));
    }

    #[test]
    fn a_written_unit_breaks_a_structured_tie_between_address_documents() {
        let searcher = TextSearcher::open(&*STRUCTURED).expect("searcher");
        for (unit, record) in [(1, "osm:node:401"), (2, "osm:node:403")] {
            assert_eq!(
                structured_answer(&searcher, &format!("22 Cedar Square #{unit}, Vancouver")),
                (vec![record.to_owned()], true),
            );
        }
    }

    #[test]
    fn a_tiger_range_answers_when_search_is_scoped_to_interpolations() {
        let searcher = TextSearcher::open(&*NUMBERS).expect("searcher");
        let hits = searcher
            .search(&TextSearchOptions {
                layer: Some(Layer::Interpolation.as_str().to_string()),
                ..TextSearchOptions::new("50 Queen Street West, Fairview", 1)
            })
            .expect("search");
        assert_eq!(hit_ids(&hits), ["derived:tiger:820:L:50"]);
    }

    #[test]
    fn a_compound_signed_unit_selects_the_entire_unit_in_both_search_paths() {
        let searcher = TextSearcher::open(&*STRUCTURED).expect("searcher");
        assert_eq!(
            structured_answer(&searcher, "22 Cedar Square #2-7, Vancouver"),
            (vec!["osm:node:404".to_string()], true),
        );
        assert_eq!(
            geocode(&searcher, "22 Cedar Square #2-7", Some("Vancouver"), None).as_deref(),
            Some("osm:node:404"),
        );
    }

    #[test]
    fn a_stated_postcode_outweighs_a_town_the_answer_is_not_in() {
        let structured = TextSearcher::open(&*STRUCTURED).expect("searcher");
        let plain = TextSearcher::open(&*STRUCTURED)
            .expect("searcher")
            .without_structured();
        let hits = structured
            .search(&TextSearchOptions::new(
                "10 James Street Burlington L8P 4R5",
                5,
            ))
            .expect("search");
        let first = hits.first().expect("an answer");
        assert_eq!(
            (
                first.record.id.as_str(),
                first.fallback,
                first.matched.locality
            ),
            ("osm:node:301", false, Some(PartMatch::Unmatched))
        );
        let query = "10 James Street Burlington";
        let (found, answered) = structured_answer(&structured, query);
        assert!(!answered);
        assert_eq!(found, top_ids_limited(&plain, query, 1));
    }
}
