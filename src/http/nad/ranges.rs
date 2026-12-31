use super::{
    street::{DIRS, ORD, TYPES, street_key, tag},
    *,
};
const START: usize = 16 + 65537 * 4;
#[derive(Debug)]
pub(super) struct Streets {
    data: Mmap,
    end: usize,
    tiles: Vec<Tile>,
}
struct Anchor<'a> {
    n: u32,
    xy: [f64; 2],
    tile: &'a Tile,
    area: u32,
    kind: u16,
}
impl Streets {
    pub(super) fn open(pack: &Reader) -> Result<Option<Self>> {
        let path = pack.path().with_extension("streets.idx");
        let f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io_path("failed to open street anchors", path, e)),
        };
        // SAFETY: The immutable street file must stay unchanged while the server maps it.
        let data = unsafe { Mmap::map(&f) }.at("failed to map street anchors", &path)?;
        let parse = || {
            if !data.starts_with(b"USSTv001") {
                return None;
            }
            let count = word(&data, 8)?;
            let end = START.checked_add(count.checked_mul(16)?)?;
            if end.checked_add(word(&data, 12)?)? != data.len()
                || word(&data, 16)? != 0
                || word(&data, START - 4)? != count
            {
                return None;
            }
            Some((end, Compact::tiles(data.get(end..)?)?))
        };
        let (end, tiles) = parse().ok_or_else(|| {
            Error::Inconsistent(format!("invalid street index {}", path.display()))
        })?;
        Ok(Some(Self { data, end, tiles }))
    }
    fn anchors(&self, key: u32) -> Option<&[[u8; 16]]> {
        let offset = 16 + 4 * (key >> 16) as usize;
        let a = word(&self.data, offset)?;
        let b = word(&self.data, offset + 4)?;
        let bucket = self
            .data
            .get(START..self.end)?
            .as_chunks::<16>()
            .0
            .get(a..b)?;
        let suffix = |r: &[u8; 16]| u16::from_le_bytes([r[0], r[1]]);
        let start = bucket.partition_point(|r| suffix(r) < key as u16);
        let end = bucket.partition_point(|r| suffix(r) <= key as u16);
        bucket.get(start..end)
    }
    fn candidate(
        &self,
        key: u32,
        kind: u16,
        n: u32,
        zip: u16,
        city: u16,
    ) -> Option<(Anchor<'_>, [f64; 2], bool)> {
        let rows = self.anchors(key)?;
        let mut best = None;
        let mut score = u32::MAX;
        let mut ambiguous = false;
        let decode = |r: &[u8; 16]| {
            let u = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
            let tile = self.tiles.get(u(14) as usize)?;
            let hn = word(r, 6)? as u32;
            let xy = [
                f64::from(tile.x + i32::from(u(10))) / 1e5,
                f64::from(tile.y + i32::from(u(12))) / 1e5,
            ];
            if xy[0].abs() > 180. || xy[1] > 90. {
                return None;
            }
            Some(Anchor {
                n: hn & 1_048_575,
                xy,
                tile,
                kind: (hn >> 20) as u16,
                area: word(r, 2)? as u32,
            })
        };
        for row in rows {
            let a = decode(row)?;
            let postal = zip != 0 && (a.area >> 16) as u16 == zip;
            let local = city != 0 && a.area as u16 == city;
            if !postal && !local {
                continue;
            }
            let delta = n.abs_diff(a.n);
            let dir = kind % 16;
            let other = a.kind % 16;
            if dir != 0 && other != 0 && dir != other {
                continue;
            }
            let different_type = kind / 16 != a.kind / 16;
            if different_type && kind >= 16 && a.kind >= 16 && (!postal || delta > 60) {
                continue;
            }
            let cost = delta.min(5000)
                + if postal {
                    0
                } else if a.area >> 16 == 0 {
                    15
                } else {
                    90
                }
                + if dir == other { 0 } else { 50 }
                + if different_type { 65 } else { 0 };
            if cost < score {
                score = cost;
                best = Some(a);
                ambiguous = false;
            } else if cost == score
                && let Some(ref b) = best
                && apart(a.xy, b.xy) > 0.01
            {
                ambiguous = true;
            }
        }
        let a = best?;
        if ambiguous {
            return None;
        }
        let mut end = None;
        for r in rows {
            let b = decode(r)?;
            if b.area != a.area
                || b.kind != a.kind
                || b.tile.dataset != a.tile.dataset
                || b.n == a.n
            {
                continue;
            }
            if (b.n < n && a.n < n) || (b.n > n && a.n > n) {
                continue;
            }
            if end
                .as_ref()
                .is_none_or(|e: &Anchor<'_>| e.n.abs_diff(n) > b.n.abs_diff(n))
            {
                end = Some(b);
            }
        }
        if let Some(b) = end
            && apart(a.xy, b.xy) < 0.025
            && a.n.abs_diff(b.n) <= 2000
        {
            let f = (f64::from(n) - f64::from(a.n)) / (f64::from(b.n) - f64::from(a.n));
            let xy = std::array::from_fn(|i| a.xy[i] + f * (b.xy[i] - a.xy[i]));
            return Some((a, xy, true));
        }
        let xy = a.xy;
        (n.abs_diff(a.n) <= 200).then_some((a, xy, false))
    }
}
fn apart(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}
fn variants(base: &str, kind: u16) -> Option<Vec<String>> {
    let dir = DIRS.get((kind % 16) as usize)?;
    let ty = TYPES.get((kind / 16) as usize)?;
    let mut names = vec![base.to_string()];
    let digits = base.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let number = digits
        .parse::<usize>()
        .ok()
        .or_else(|| ORD.iter().position(|&s| s == base));
    if let Some(n) = number {
        names.push(n.to_string());
        if let Some(s) = ORD.get(n) {
            names.push((*s).into());
        }
        let suffix = match (n % 100, n % 10) {
            (11..=13, _) => "TH",
            (_, 1) => "ST",
            (_, 2) => "ND",
            (_, 3) => "RD",
            _ => "TH",
        };
        names.push(format!("{n}{suffix}"));
    }
    let mut forms = Vec::new();
    for name in names {
        for t in [
            *ty,
            match *ty {
                "AVE" => "AV",
                "PLZ" => "PLAZA",
                "WAY" => "WY",
                s => s,
            },
        ] {
            for form in [[*dir, &name, t], [&name, t, *dir]] {
                let v = form
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !forms.contains(&v) {
                    forms.push(v);
                }
            }
        }
    }
    Some(forms)
}
impl Index {
    pub(in crate::http) fn refine(
        &self,
        options: &TextSearchOptions,
        results: &mut ForwardCollection,
    ) {
        if let Some(mut hit) = self.recover(options, results) {
            results.features.insert(0, hit.features.remove(0));
            results.features.truncate(options.limit);
            results
                .geocoding
                .attribution
                .extend(hit.geocoding.attribution);
        }
    }
    fn recover(
        &self,
        options: &TextSearchOptions,
        results: &ForwardCollection,
    ) -> Option<ForwardCollection> {
        let address = Self::eligible(options)?;
        let n = address.number.parse::<u32>().ok()?;
        if n == 0 || n > 999_999 || address.zip.is_empty() {
            return None;
        }
        let line = address.line_key();
        let (_, name) = line.split_once(' ')?;
        if let Some(h) = results.features.first() {
            let p = &h.properties;
            let a = &p.common.address;
            if !p.fallback && a.housenumber.is_some() {
                let matched = a.street.as_deref().is_some_and(|st| {
                    st.to_ascii_uppercase()
                        .split([' ', '.'])
                        .filter(|w| !w.is_empty())
                        .map(short)
                        .eq(name.split_whitespace())
                });
                if matched
                    && a.housenumber.as_deref() == Some(address.number)
                    && a.postcode.as_deref().is_none_or(|zip| zip == address.zip)
                {
                    return None;
                }
            }
        }
        let recovered = self.recover_street(&address, n, name, options);
        if recovered
            .as_ref()
            .is_some_and(|v| !v.features[0].properties.fallback)
        {
            return recovered;
        }
        let candidate = self
            .adjacent(&address, name, n)
            .or_else(|| self.3.tiger(options))
            .or(recovered)?;
        if let Some(first) = results.features.first()
            && !first.properties.fallback
            && first.properties.common.address.housenumber.is_some()
            && apart(
                first.geometry.coordinates,
                candidate.features.first()?.geometry.coordinates,
            ) < 0.006
        {
            return None;
        }
        Some(candidate)
    }

    fn adjacent(&self, address: &Parts<'_>, name: &str, n: u32) -> Option<ForwardCollection> {
        let index = self.1.as_ref()?;
        let mut found = None;
        for delta in [-2, 2, -1, 1] {
            let Some(other) = n.checked_add_signed(delta).filter(|&v| v != 0) else {
                continue;
            };
            let hash =
                xxh3_128(format!("OA|{other} {name}|{}|{}", address.state, address.zip).as_bytes())
                    as u64;
            let Some((xy, tile)) = index
                .find(&self.0, hash, true)
                .or_else(|| self.3.county(hash))
            else {
                continue;
            };
            if let Some((prev, _)) = found {
                if apart(prev, xy) > 0.003 {
                    return None;
                }
            } else {
                found = Some((xy, tile));
            }
        }
        let (xy, tile) = found?;
        Self::street_estimate(address, name.to_owned(), tile, xy, false)
    }

    fn recover_street(
        &self,
        address: &Parts<'_>,
        n: u32,
        name: &str,
        options: &TextSearchOptions,
    ) -> Option<ForwardCollection> {
        let streets = self.2.as_ref()?;
        let (key, kind, base) = street_key(name, &address.state)?;
        let city = address.city.to_ascii_uppercase().replace('-', " ");
        let (anchor, xy, interpolated) =
            streets.candidate(key, kind, n, tag(address.zip), tag(&city))?;
        let resolved = variants(&base, anchor.kind)?;
        let street = resolved.first()?.clone();
        for alias in resolved {
            if alias == name {
                continue;
            }
            let query = format!(
                "{} {}, {}, {} {}",
                address.number, alias, address.city, address.state, address.zip
            );
            let req = TextSearchOptions::new(query, 1);
            if let Some(mut hit) = self.lookup(&req)
                && apart(hit.features[0].geometry.coordinates, xy) < 0.015
            {
                hit.geocoding.query.clone_from(&options.query);
                hit.features[0].properties.confidence = None;
                return Some(hit);
            }
        }
        Self::street_estimate(address, street, anchor.tile, xy, interpolated)
    }

    fn street_estimate(
        address: &Parts<'_>,
        street: String,
        tile: &Tile,
        xy: [f64; 2],
        interpolated: bool,
    ) -> Option<ForwardCollection> {
        let id = address.key();
        let mut hit = address.answer(address.line, id, xy);
        let p = &mut hit.features[0].properties;
        p.confidence = None;
        p.fallback = true;
        let c = &mut p.common;
        c.layer = if interpolated {
            Layer::Interpolation
        } else {
            Layer::Street
        };
        c.accuracy = if interpolated {
            Accuracy::Interpolated
        } else {
            Accuracy::Street
        };
        c.address.housenumber = None;
        c.address.street = Some(street.clone());
        c.address.postcode = None;

        c.label = format!(
            "{street}, {}, {}",
            c.address.locality.as_deref()?,
            c.address.region.as_deref()?
        );
        c.name = street;
        c.id = format!("{}:estimate:{:016x}", tile.dataset, id.0);
        c.source.dataset.clone_from(&tile.dataset);
        hit.geocoding.attribution = vec![tile.credit.clone()];
        Some(hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Index {
        let (key, kind, _) = street_key("N SAMPLE ST", "NY").unwrap();
        let mut data = memmap2::MmapMut::map_anon(START + 32).unwrap();
        let bucket = (key >> 16) as usize;
        let past = 16 + 4 * (bucket + 1);
        data[past..past + 4].copy_from_slice(&2u32.to_le_bytes());
        for (i, n) in [100u32, 200].into_iter().enumerate() {
            let start = START + i * 16;
            let row = &mut data[start..start + 16];
            row[..2].copy_from_slice(&(key as u16).to_le_bytes());
            row[2..4].copy_from_slice(&tag("ALBANY").to_le_bytes());
            row[4..6].copy_from_slice(&tag("12207").to_le_bytes());
            row[6..10].copy_from_slice(&(n | (u32::from(kind) << 20)).to_le_bytes());
            row[10..12].copy_from_slice(&(n as u16).to_le_bytes());
        }
        let tiles = vec![Tile {
            x: -7_300_000,
            y: 4_200_000,
            dataset: "openaddresses:us/ny/example".into(),
            credit: Attribution {
                text: "Example County".into(),
                url: None,
                licence: None,
            },
        }];
        let streets = Streets {
            data: data.make_read_only().unwrap(),
            end: START + 32,
            tiles,
        };
        let empty = memmap2::MmapMut::map_anon(18)
            .unwrap()
            .make_read_only()
            .unwrap();
        Index(empty, None, Some(streets), Supplement::default())
    }

    #[test]
    fn weak_match_gets_an_estimate_and_keeps_the_original_candidate() {
        let index = sample();
        let q = "150 N Sample St, Albany, NY 12207";
        let options = TextSearchOptions::new(q, 5);
        let mut hits = Parts::parse(q).unwrap().answer(q, (0, 0), [-74., 42.]);
        let original = hits.clone();
        index.refine(&options, &mut hits);
        assert_eq!(hits, original);
        hits.features[0].properties.fallback = true;
        index.refine(&options, &mut hits);
        assert_eq!(hits.features.len(), 2);
        let first = &hits.features[0];
        assert_eq!(first.properties.common.accuracy, Accuracy::Interpolated);
        assert!(first.properties.fallback);
        assert_eq!(first.properties.confidence, None);
        assert_eq!(first.properties.common.address.housenumber, None);
        assert!((first.geometry.coordinates[0] + 72.9985).abs() < 1e-8);
        assert_eq!(hits.features[1].geometry.coordinates, [-74., 42.]);
        assert_eq!(
            hits.geocoding.attribution.last().unwrap().text,
            "Example County"
        );
    }

    #[test]
    fn zip_alone_cannot_protect_an_opposite_direction_match() {
        let index = sample();
        let query = "150 N Sample St, Albany, NY 12207";
        let other = "150 S Sample St, Albany, NY 12207";
        let mut hits = Parts::parse(other)
            .unwrap()
            .answer(other, (0, 0), [-74., 42.]);
        index.refine(&TextSearchOptions::new(query, 2), &mut hits);
        assert_eq!(hits.features.len(), 2);
        assert_eq!(
            hits.features[0].properties.common.accuracy,
            Accuracy::Interpolated
        );
        assert_eq!(
            hits.features[1].properties.common.address.street.as_deref(),
            Some("S Sample St")
        );
        let mut nearby = Parts::parse(other)
            .unwrap()
            .answer(other, (0, 0), [-72.9985, 42.]);
        let y = hits.features[0].geometry.coordinates[1];
        nearby.features[0].geometry.coordinates[1] = y;
        let original = nearby.clone();
        index.refine(&TextSearchOptions::new(query, 2), &mut nearby);
        assert_eq!(nearby, original);
    }

    #[test]
    fn refuses_wrong_direction_wrong_area_and_distant_house_numbers() {
        let index = sample();
        for q in [
            "150 S Sample St, Albany, NY 12207",
            "150 N Sample St, Buffalo, NY 14210",
            "9876 N Sample St, Albany, NY 12207",
        ] {
            let mut hits = Parts::parse(q).unwrap().answer(q, (0, 0), [-74., 42.]);
            hits.features[0].properties.fallback = true;
            let before = hits.clone();
            index.refine(&TextSearchOptions::new(q, 5), &mut hits);
            assert_eq!(hits, before);
        }
    }
}
