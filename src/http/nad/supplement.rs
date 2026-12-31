use super::*;
use xxhash_rust::xxh3::xxh3_64;
const START: usize = 8 + 65537 * 4;
#[derive(Debug, Default)]
pub(super) struct Supplement {
    counties: Option<(Mmap, Compact)>,
    poi: Option<Mmap>,
    tiger: Option<Mmap>,
}
fn mapped(pack: &Reader, ext: &str, magic: [u8; 8], width: usize) -> Result<Option<Mmap>> {
    let path = pack.path().with_extension(ext);
    let f = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io_path("failed to open US supplement", path, e)),
    };
    // SAFETY: The index stays immutable for the lifetime of the pack.
    let data = unsafe { Mmap::map(&f) }.at("failed to map US supplement", &path)?;
    if !data.starts_with(&magic)
        || (width != 0
            && (word(&data, 8) != Some(0)
                || word(&data, START - 4)
                    .and_then(|n| n.checked_mul(width))
                    .and_then(|n| n.checked_add(START))
                    != Some(data.len())))
    {
        return Err(Error::Inconsistent(format!(
            "invalid US supplement {}",
            path.display()
        )));
    }
    Ok(Some(data))
}
fn matches<const N: usize>(data: &[u8], hash: u64) -> Option<&[[u8; N]]> {
    let pos = 8 + ((hash >> 48) as usize) * 4;
    let rows = data
        .get(START..)?
        .as_chunks::<N>()
        .0
        .get(word(data, pos)?..word(data, pos + 4)?)?;
    let tag = (hash >> 16) as u32;
    let key = |r: &[u8; N]| u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
    rows.get(rows.partition_point(|r| key(r) < tag)..rows.partition_point(|r| key(r) <= tag))
}
fn point(row: &[u8; 19], n: u32) -> Option<[f64; 2]> {
    let triple = |i: usize| u32::from_le_bytes([row[i], row[i + 1], row[i + 2], 0]);
    let flags = triple(4);
    let offset = n.checked_sub(flags & 0xfffff)?;
    let span = u32::from(u16::from_le_bytes([row[7], row[8]]));
    if offset > span || (flags & 0x0010_0000 != 0 && offset % 2 != 0) {
        return None;
    }
    let f = if span == 0 {
        0.5
    } else {
        f64::from(offset) / f64::from(span)
    };
    let delta = |i: usize| f64::from(i16::from_le_bytes([row[i], row[i + 1]]));
    let x = (f64::from(triple(9)) + f * delta(15)) / 1e5 - 180.;
    let y = (f64::from(triple(12)) + f * delta(17)) / 1e5;
    (x.abs() <= 180. && y <= 90.).then_some([x, y])
}
impl Supplement {
    pub(super) fn open(pack: &Reader) -> Result<Self> {
        let counties = if let Some(data) = mapped(pack, "counties.idx", *b"USCTv001", 0)? {
            let index = Compact::parse(&data)
                .ok_or_else(|| Error::Inconsistent("invalid county index".into()))?;
            Some((data, index))
        } else {
            None
        };
        Ok(Self {
            counties,
            poi: mapped(pack, "poi.idx", *b"USPOIv01", 12)?,
            tiger: mapped(pack, "tiger.idx", *b"USTIGv01", 19)?,
        })
    }
    pub(super) fn county(&self, key: u64) -> Option<([f64; 2], &Tile)> {
        let (data, index) = self.counties.as_ref()?;
        index.find(data, key, true)
    }
    pub(super) fn poi(
        &self,
        address: &Parts<'_>,
        query: &str,
        text: &str,
    ) -> Option<ForwardCollection> {
        let data = self.poi.as_ref()?;
        let hash = xxh3_64(format!("{}|{text}", address.zip).as_bytes());
        let [row] = matches::<12>(data, hash)? else {
            return None;
        };
        let xy = [
            f64::from(word(row, 4)? as i32) / 1e5,
            f64::from(word(row, 8)? as i32) / 1e5,
        ];
        if xy[0].abs() > 180. || xy[1].abs() > 90. {
            return None;
        }
        let key = address.key();
        let mut hit = address.answer(query, key, xy);
        let p = &mut hit.features[0].properties;
        p.confidence = None;
        p.common.source.dataset = "osm".into();
        p.common.id = format!("derived:osm:poi:{hash:016x}");
        hit.geocoding.attribution = vec![Attribution {
            text: "© OpenStreetMap contributors".into(),
            licence: Some("ODbL 1.0".into()),
            url: Some("https://www.openstreetmap.org/copyright".into()),
        }];
        Some(hit)
    }
    pub(super) fn tiger(&self, options: &TextSearchOptions) -> Option<ForwardCollection> {
        let data = self.tiger.as_ref()?;
        let address = Index::eligible(options)?;
        let n = address.number.parse::<u32>().ok()?;
        if address.zip.is_empty() || n == 0 {
            return None;
        }
        let line = address.line_key();
        let name = line.split_once(' ')?.1;
        let hash = xxh3_64(format!("{}|{name}", address.zip).as_bytes());
        let mut points = matches::<19>(data, hash)?
            .iter()
            .filter_map(|r| point(r, n));
        let xy = points.next()?;
        if points.any(|v| (xy[0] - v[0]).abs().max((xy[1] - v[1]).abs()) > 0.001) {
            return None;
        }
        let key = address.key();
        let mut hit = address.answer(&options.query, key, xy);
        let p = &mut hit.features[0].properties;
        p.confidence = None;
        p.fallback = true;
        p.common.layer = Layer::Interpolation;
        p.common.accuracy = Accuracy::Interpolated;
        p.common.id = format!("derived:tiger:zip:{hash:016x}:{n}");
        p.common.source.dataset = "tiger:2026:addrfeat".into();
        hit.geocoding.attribution=vec![Attribution{text:"U.S. Census Bureau, TIGER/Line 2026 address ranges, interpolated by FastGeocode".into(),licence:None,url:Some("https://www.census.gov/geographies/mapping-files/time-series/geo/tiger-line-file.html".into())}];
        Some(hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn odd_side_and_reverse_geometry() {
        let mut row = [0; 19];
        row[4..7].copy_from_slice(&(101u32 | (1 << 20)).to_le_bytes()[..3]);
        row[7..9].copy_from_slice(&8u16.to_le_bytes());
        row[9..12].copy_from_slice(&6_000_000u32.to_le_bytes()[..3]);
        row[12..15].copy_from_slice(&3_500_000u32.to_le_bytes()[..3]);
        row[15..17].copy_from_slice(&(-200i16).to_le_bytes());
        assert_eq!(point(&row, 100), None);
        assert_eq!(point(&row, 101), Some([-120., 35.]));
        assert_eq!(point(&row, 102), None);
        assert_eq!(
            point(&row, 105).map(|xy| (xy[0] * 1e5).round() as i32),
            Some(-12_000_100)
        );
        assert_eq!(point(&row, 111), None);
        row[7] = 0;
        assert_eq!(
            point(&row, 101).map(|xy| (xy[0] * 1e5).round() as i32),
            Some(-12_000_100)
        );
    }
    #[test]
    fn zip_and_street_tag_must_match() {
        let mut data = vec![0; START + 12];
        data[12..START]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|r| r.copy_from_slice(&1u32.to_le_bytes()));
        data[START] = 42;
        assert_eq!(
            matches::<12>(&data, 42 << 16).map(<[[u8; 12]]>::len),
            Some(1)
        );
        assert_eq!(
            matches::<12>(&data, 43 << 16).map(<[[u8; 12]]>::len),
            Some(0)
        );
        assert_eq!(
            matches::<12>(&data, 1 << 48).map(<[[u8; 12]]>::len),
            Some(0)
        );
        data[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(matches::<12>(&data, 42 << 16), None);
    }
}
