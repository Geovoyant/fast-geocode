use crate::{
    error::{Error, IoPathExt, Result},
    pack::Reader,
    record::Layer,
    response::{
        Accuracy, Address, Attribution, Common, FeatureCollectionType, FeatureType,
        ForwardCollection, ForwardFeature, ForwardGeocoding, ForwardProperties, Point, PointType,
        Source, Version,
    },
    search::TextSearchOptions,
};
use memmap2::Mmap;
use std::{fs::File, io::ErrorKind, sync::Arc};
use xxhash_rust::xxh3::xxh3_128;

mod ranges;
mod street;
mod supplement;
use ranges::Streets;
use supplement::Supplement;

const WIDTH: usize = 18;
const COUNT: usize = 84_496_613;
const US_GEOGRAPHY: u64 = 0x6bd6_59c4_0cc0_ed5f;
const US_CELL_GEOGRAPHY: u64 = 0x9f63_0389_1f98_265e;
const ZIP_CONFIDENCE: f32 = 0.759_763;

#[derive(Debug)]
pub(super) struct Index(Mmap, Option<Compact>, Option<Streets>, Supplement);

#[derive(Debug)]
struct Compact {
    start: usize,
    tiles: Vec<Tile>,
}

#[derive(Debug)]
struct Tile {
    x: i32,
    y: i32,
    dataset: String,
    credit: Attribution,
}

const BUCKETS: usize = 1 << 22;
const DIRECTORY: usize = (BUCKETS + 1) * 4;

fn word(data: &[u8], pos: usize) -> Option<usize> {
    Some(u32::from_le_bytes(data.get(pos..pos + 4)?.try_into().ok()?) as usize)
}

impl Compact {
    fn parse(data: &[u8]) -> Option<Self> {
        let start = 16usize.checked_add(word(data, 8)?)?;
        let count = word(data, 12)?;
        if (count < COUNT && !data.starts_with(b"USCTv001"))
            || count == 0
            || start > 16 << 20
            || start
                .checked_add(DIRECTORY)?
                .checked_add(count.checked_mul(10)?)?
                != data.len()
            || word(data, start)? != 0
            || word(data, start + DIRECTORY - 4)? != count
        {
            return None;
        }
        Some(Self {
            start,
            tiles: Self::tiles(data.get(16..start)?)?,
        })
    }
    fn tiles(bytes: &[u8]) -> Option<Vec<Tile>> {
        let mut tiles = Vec::new();
        for line in std::str::from_utf8(bytes).ok()?.lines() {
            let mut fields = line.split('\t');
            let x = fields.next()?.parse::<u16>().ok()?;
            let y = fields.next()?.parse::<u16>().ok()?;
            let dataset = fields.next()?;
            if dataset != "usdot:nad:r24" && !dataset.starts_with("openaddresses:us/") {
                return None;
            }
            let licence = fields.next()?.trim();
            let url = fields.next()?.trim();
            let text = fields.next()?.trim();
            if fields.next().is_some() || tiles.len() >= 65536 {
                return None;
            }
            tiles.push(Tile {
                x: i32::from(x) * 65536 - 18_000_000,
                y: i32::from(y) * 65536,
                dataset: dataset.into(),
                credit: Attribution {
                    text: if text.is_empty() { dataset } else { text }.into(),
                    licence: (!licence.is_empty()).then(|| licence.into()),
                    url: (!url.is_empty()).then(|| url.into()),
                },
            });
        }
        (!tiles.is_empty()).then_some(tiles)
    }

    fn find(&self, data: &[u8], hash: u64, oa: bool) -> Option<([f64; 2], &Tile)> {
        let offset = self.start + 4 * ((hash >> 42) as usize);
        let a = word(data, offset)?;
        let b = word(data, offset + 4)?;
        let rows = data
            .get(self.start + DIRECTORY..)?
            .as_chunks::<10>()
            .0
            .get(a..b)?;
        let tag = (hash >> 10) as u32;
        let suffix = |r: &[u8; 10]| u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
        let i = rows.partition_point(|r| suffix(r) < tag);
        let row = rows.get(i)?;
        if suffix(row) != tag || rows.get(i + 1).is_some_and(|r| suffix(r) == tag) {
            return None;
        }
        let tile = self
            .tiles
            .get(u16::from_le_bytes([row[8], row[9]]) as usize)?;
        if oa != tile.dataset.starts_with("openaddresses:") {
            return None;
        }
        let x = f64::from(tile.x + i32::from(u16::from_le_bytes([row[4], row[5]]))) / 1e5;
        let y = f64::from(tile.y + i32::from(u16::from_le_bytes([row[6], row[7]]))) / 1e5;
        (x.abs() <= 180. && y <= 90. && (x != 0. || y != 0.)).then_some(([x, y], tile))
    }
}

impl Index {
    pub(super) fn open(pack: &Reader) -> Result<Option<Arc<Self>>> {
        let path = pack.path().with_extension("nad.idx");
        let file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io_path("failed to open NAD index", path, e)),
        };
        let geography = pack
            .container()
            .fingerprint_of(|name| !matches!(name, "parse/typed_queries" | "parse/weights"));
        if !matches!(geography, US_GEOGRAPHY | US_CELL_GEOGRAPHY) {
            return Err(Error::Inconsistent(format!(
                "{} requires the matching US pack and full NAD r24 index",
                path.display()
            )));
        }
        // SAFETY: Like the Pack, this immutable sidecar must stay unmodified while mapped.
        let data = unsafe { Mmap::map(&file) }.at("failed to map NAD index", &path)?;
        #[cfg(target_os = "linux")]
        data.advise(memmap2::Advice::Random)
            .at("failed to configure NAD index reads", &path)?;
        let compact = if data.starts_with(b"USOAv001") {
            Some(Compact::parse(&data).ok_or_else(|| {
                Error::Inconsistent(format!("invalid US address index {}", path.display()))
            })?)
        } else if data.len() == COUNT * WIDTH {
            None
        } else {
            return Err(Error::Inconsistent(format!(
                "invalid NAD index {}",
                path.display()
            )));
        };
        let streets = if compact.is_some() {
            Streets::open(pack)?
        } else {
            None
        };
        Ok(Some(Arc::new(Self(
            data,
            compact,
            streets,
            Supplement::open(pack)?,
        ))))
    }

    fn eligible(options: &TextSearchOptions) -> Option<Parts<'_>> {
        if options.focus.is_some()
            || options.bbox.is_some()
            || options.layer.is_some()
            || options.limit > 10
            || !(options.countries.is_empty() || options.countries == ["US"])
        {
            return None;
        }
        Parts::parse(&options.query)
    }

    pub(super) fn lookup(&self, options: &TextSearchOptions) -> Option<ForwardCollection> {
        let address = Self::eligible(options)?;
        let key = address.key();
        if let Some(index) = &self.1 {
            if let Some((xy, _)) = index.find(&self.0, key.0, false) {
                return Some(address.answer(&options.query, key, xy));
            }
            let city = address.city.to_ascii_uppercase().replace('-', " ");
            let text = address.line_key();
            for area in [address.zip, city.as_str()] {
                if area.is_empty() {
                    continue;
                }
                let hash =
                    xxh3_128(format!("OA|{text}|{}|{area}", address.state).as_bytes()) as u64;
                if let Some((xy, tile)) = index
                    .find(&self.0, hash, true)
                    .or_else(|| self.3.county(hash))
                {
                    let mut hit = address.answer(&options.query, key, xy);
                    let props = &mut hit.features[0].properties;
                    props.common.id = format!("{}:{hash:016x}", tile.dataset);
                    props.common.source.dataset.clone_from(&tile.dataset);
                    props.confidence = None;
                    hit.geocoding.attribution = vec![tile.credit.clone()];
                    return Some(hit);
                }
            }
            return self.3.poi(&address, &options.query, &text);
        }
        let xy = point(&self.0, key)?;
        Some(address.answer(&options.query, key, xy))
    }
}

fn point(data: &[u8], key: (u64, u16)) -> Option<[f64; 2]> {
    let rows = data.as_chunks::<WIDTH>().0;
    let idx = rows
        .binary_search_by_key(&key, |r| {
            let [a, b, c, d, e, f, g, h, i, j, ..] = *r;
            (
                u64::from_le_bytes([a, b, c, d, e, f, g, h]),
                u16::from_le_bytes([i, j]),
            )
        })
        .ok()?;
    let [_, _, _, _, _, _, _, _, _, _, a, b, c, d, e, f, g, h] = rows[idx];
    let x = f64::from(i32::from_le_bytes([a, b, c, d])) / 1e7;
    let y = f64::from(i32::from_le_bytes([e, f, g, h])) / 1e7;
    (x.abs() <= 180. && y.abs() <= 90. && (x != 0. || y != 0.)).then_some([x, y])
}

#[derive(Debug)]
struct Parts<'a> {
    line: &'a str,
    number: &'a str,
    street: &'a str,
    city: &'a str,
    state: String,
    zip: &'a str,
}

impl<'a> Parts<'a> {
    fn parse(q: &'a str) -> Option<Self> {
        if q.len() > 360 || q.contains(['|', '\0', '\r', '\n', '\t']) {
            return None;
        }
        let mut parts = q.split(',').map(str::trim);
        let line = parts.next()?;
        let city = parts.next()?;
        let mut region = parts.next()?.split_whitespace();
        if city.is_empty()
            || parts.next().is_some_and(|s| {
                !matches!(
                    s.to_ascii_uppercase().as_str(),
                    "US" | "USA" | "UNITED STATES" | "UNITED STATES OF AMERICA"
                )
            })
            || parts.next().is_some()
        {
            return None;
        }
        let state = region.next()?.to_ascii_uppercase();
        if state.len() != 2 || !state.bytes().all(|b| b.is_ascii_uppercase()) {
            return None;
        }
        let digits = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        let zip = match region.next() {
            None => "",
            Some(z) => {
                let (base, extra) = z.split_once('-').map_or((z, None), |(a, b)| (a, Some(b)));
                if !digits(base, 5)
                    || extra.is_some_and(|e| !digits(e, 4))
                    || region.next().is_some()
                {
                    return None;
                }
                base
            }
        };
        let (number, street) = line.split_once(' ')?;
        let street = street.trim();
        if street.is_empty()
            || !number.bytes().any(|b| b.is_ascii_digit())
            || number.split('-').count() > 2
            || !number
                .split('-')
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return None;
        }
        Some(Self {
            line,
            number,
            street,
            city,
            state,
            zip,
        })
    }

    fn line_key(&self) -> String {
        let mut text = String::new();
        for word in self
            .line
            .to_ascii_uppercase()
            .split([' ', '.'])
            .filter(|t| !t.is_empty())
        {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(short(word));
        }
        text
    }

    fn key(&self) -> (u64, u16) {
        let text = self.line_key();
        let hash = xxh3_128(
            format!(
                "{text}|{}|{}|{}",
                self.city.to_ascii_uppercase(),
                self.state,
                self.zip
            )
            .as_bytes(),
        );
        (hash as u64, (hash >> 64) as u16)
    }

    fn answer(&self, q: &str, key: (u64, u16), coordinates: [f64; 2]) -> ForwardCollection {
        let common = Common {
            id: format!("usdot:nad:r24:{:016x}{:04x}", key.0, key.1),
            layer: Layer::Address,
            accuracy: Accuracy::Approximate,
            name: self.line.into(),
            label: q.into(),
            address: Address {
                housenumber: Some(self.number.into()),
                street: Some(self.street.into()),
                locality: Some(self.city.into()),
                region: Some(self.state.clone()),
                postcode: (!self.zip.is_empty()).then(|| self.zip.into()),
                country: Some("US".into()),
                ..Address::default()
            },
            source: Source {
                dataset: "usdot:nad:r24".into(),
            },
            context: Default::default(),
            tiger_range: None,
            tiger_block: None,
            tiger_block_2010: None,
            tiger_block_left: None,
            tiger_block_right: None,
            code: None,
            category: None,
            road_class: None,
            brand: None,
            contact: None,
            opening_hours: None,
            bbox: None,
            timezone: None,
            cuisine: vec![],
            building: None,
            street_postcode: None,
            zcta_postcode: None,
            access: vec![],
            address_lines: vec![],
            translations: None,
            record_id: None,
            local_name: None,
        };
        let credit = Attribution {
            text: "US Department of Transportation, National Address Database release 24".into(),
            url: Some(
                "https://data.transportation.gov/download/fc2s-wawr/application/x-zip-compressed"
                    .into(),
            ),
            licence: None,
        };
        let feature = ForwardFeature {
            kind: FeatureType::Feature,
            geometry: Point {
                kind: PointType::Point,
                coordinates,
            },
            properties: ForwardProperties {
                common,
                confidence: (!self.zip.is_empty()).then_some(ZIP_CONFIDENCE),
                fallback: false,
                distance_m: None,
                matched: None,
                highlights: vec![],
            },
        };
        ForwardCollection {
            kind: FeatureCollectionType::FeatureCollection,
            geocoding: ForwardGeocoding {
                version: Version::V1,
                query: q.into(),
                attribution: vec![credit],
            },
            features: vec![feature],
        }
    }
}

fn short(word: &str) -> &str {
    match word {
        "WEST" => "W",
        "EAST" => "E",
        "NORTH" => "N",
        "SOUTH" => "S",
        "NORTHEAST" => "NE",
        "NORTHWEST" => "NW",
        "SOUTHEAST" => "SE",
        "SOUTHWEST" => "SW",
        "STREET" => "ST",
        "ROAD" => "RD",
        "AVENUE" => "AVE",
        "LANE" => "LN",
        "BOULEVARD" => "BLVD",
        "CIRCLE" => "CIR",
        "DRIVE" => "DR",
        "COURT" => "CT",
        "PLACE" => "PL",
        "HIGHWAY" => "HWY",
        "TERRACE" => "TER",
        "PARKWAY" => "PKWY",
        "TRAIL" => "TRL",
        "SQUARE" => "SQ",
        "EXPRESSWAY" => "EXPY",
        "PIKE" => "PKE",
        "TURNPIKE" => "TPKE",
        "POINT" => "PT",
        "MOUNTAIN" => "MTN",
        "CREEK" => "CRK",
        "HEIGHTS" => "HTS",
        "CENTER" => "CTR",
        "RIDGE" => "RDG",
        "GARDENS" => "GDNS",
        "BRIDGE" => "BRG",
        "CROSSING" => "XING",
        "EXTENSION" => "EXT",
        "HOLLOW" => "HOLW",
        "VALLEY" => "VLY",
        "VILLAGE" => "VLG",
        "DRIVES" => "DRS",
        "SPRINGS" => "SPGS",
        "COVE" => "CV",
        "PASSAGE" => "PSGE",
        _ => word,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_packed_key_and_signed_coordinates() {
        let row = [
            203, 66, 148, 192, 119, 75, 119, 141, 75, 220, 64, 211, 109, 212, 192, 119, 54, 25,
        ];
        let q = "123 West Test Street, Albany, ny 12207-0001, USA";
        let parts = Parts::parse(q).unwrap();
        let key = parts.key();
        assert_eq!(
            key,
            Parts::parse("123 W. Test St, ALBANY, NY 12207")
                .unwrap()
                .key()
        );
        let xy = point(&row, key).unwrap();
        assert_eq!(xy, [-73.1, 42.3]);
        assert!(point(&row, (key.0, key.1 + 1)).is_none());
        let hit = parts.answer(q, key, xy);
        assert_eq!(hit.features[0].properties.confidence, Some(ZIP_CONFIDENCE));
        assert_eq!(
            hit.features[0]
                .properties
                .common
                .address
                .postcode
                .as_deref(),
            Some("12207")
        );
    }

    #[test]
    fn unscored_without_a_zip_and_no_match_for_bad_inputs() {
        let q = "12-23 Main St, Queens, NY";
        let parts = Parts::parse(q).unwrap();
        let key = parts.key();
        assert!(
            parts.answer(q, key, [-73.8, 40.7]).features[0]
                .properties
                .confidence
                .is_none()
        );
        for bad in [
            "Main St, Albany, NY 12207",
            "1 Main, , NY 12207",
            "2 Main, City, NY 12345-",
            "2 Main, City, NY 12345, CA",
            "2 Main|St, City, NY",
            "2 Main, City, NY 12345 extra",
            "1--2 Main, City, NY",
        ] {
            assert!(Parts::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn compact_address_reports_its_source_and_respects_filters() {
        let query = "123 West Test Street, Albany, NY 12207";
        let hash = xxh3_128(b"OA|123 W TEST ST|NY|12207") as u64;
        let x = 10_690_000u32;
        let y = 4_230_000u32;
        let bucket = (hash >> 42) as usize;
        let mut data = memmap2::MmapMut::map_anon(DIRECTORY + 10).unwrap();
        data[(bucket + 1) * 4..][..4].copy_from_slice(&1u32.to_le_bytes());
        let row = &mut data[DIRECTORY..];
        row[..4].copy_from_slice(&((hash >> 10) as u32).to_le_bytes());
        row[4..6].copy_from_slice(&(x as u16).to_le_bytes());
        row[6..8].copy_from_slice(&(y as u16).to_le_bytes());
        let compact = Compact {
            start: 0,
            tiles: vec![Tile {
                x: (x & !65535) as i32 - 18_000_000,
                y: (y & !65535) as i32,
                dataset: "openaddresses:us/ny/example".into(),
                credit: Attribution {
                    text: "County".into(),
                    licence: None,
                    url: None,
                },
            }],
        };
        let index = Index(
            data.make_read_only().unwrap(),
            Some(compact),
            None,
            Supplement::default(),
        );
        let neighbor = "125 West Test Street, Albany, NY 12207";
        let mut weak = Parts::parse(neighbor)
            .unwrap()
            .answer(neighbor, (0, 0), [-74., 42.]);
        weak.features[0].properties.fallback = true;
        index.refine(&TextSearchOptions::new(neighbor, 1), &mut weak);
        assert_eq!(weak.features.len(), 1);
        let first = &weak.features[0];
        assert_eq!(first.geometry.coordinates, [-73.1, 42.3]);
        assert_eq!(first.properties.common.accuracy, Accuracy::Street);
        assert_eq!(first.properties.common.address.housenumber, None);
        assert!(first.properties.fallback);
        assert_eq!(weak.geocoding.attribution.last().unwrap().text, "County");
        let mut options = TextSearchOptions::new(query, 5);
        let result = index.lookup(&options).unwrap();
        let hit = &result.features[0];
        assert_eq!(hit.geometry.coordinates, [-73.1, 42.3]);
        assert_eq!(
            hit.properties.common.source.dataset,
            "openaddresses:us/ny/example"
        );
        assert_eq!(result.geocoding.attribution[0].text, "County");
        assert_eq!(hit.properties.confidence, None);
        options.focus = Some([-73., 42.]);
        assert!(index.lookup(&options).is_none());
        options.focus = None;
        options.query = query.replace("12207", "12208");
        assert!(index.lookup(&options).is_none());
    }
}
