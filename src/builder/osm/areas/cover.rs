use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Mutex,
};

use rayon::prelude::*;
use serde::Serialize;
use serde_json::Value;

use crate::{
    builder::{
        osm::containment::{self, BoxOverlap},
        places::overture::{cutline_polygons, encode_cutline, intersects},
        progress::Progress,
    },
    error::{Error, IoPathExt, Result},
    memory::Budget,
    pinned,
    search::structured::cell_box,
};

use super::{
    Bounds, Pin,
    block::{AtomBlock, CoordinateUse},
    fetch,
    frame::{self, FRAME_COLUMNS, FRAME_ROWS},
    locations,
};

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct Held {
    pub points: BTreeSet<String>,
    pub overlaps: BTreeSet<String>,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Cover {
    pub asset: String,
    pub outlines_sha256: String,
    pub regions: BTreeMap<String, Held>,
    pub subdivisions: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default)]
struct Counts {
    overlapping: BTreeSet<(usize, String)>,
    points: BTreeMap<String, Vec<[f64; 2]>>,
    subdivisions: BTreeMap<String, BTreeSet<String>>,
}

impl Counts {
    fn merge(&mut self, other: Self) {
        self.overlapping.extend(other.overlapping);
        for (code, points) in other.points {
            self.points.entry(code).or_default().extend(points);
        }
        for (country, codes) in other.subdivisions {
            self.subdivisions.entry(country).or_default().extend(codes);
        }
    }
}

struct Outline {
    region: usize,
    bounds: [f64; 4],
    shape: Vec<u8>,
}

fn outlines(path: &Path) -> Result<(String, Vec<String>, Vec<Outline>)> {
    let bytes = std::fs::read(path).at("failed to read", path)?;
    let invalid = || {
        Error::BadInput(format!(
            "{} must be the catalog's outline snapshot, a regions object of GeoJSON polygons by region id",
            path.display()
        ))
    };
    let json: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let regions = json
        .get("regions")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    let mut ids = Vec::with_capacity(regions.len());
    let mut shapes = Vec::new();
    for (id, geometry) in regions {
        for polygon in cutline_polygons(geometry).ok_or_else(invalid)? {
            let (bounds, shape) = encode_cutline(polygon).ok_or_else(invalid)?;
            shapes.push(Outline {
                region: ids.len(),
                bounds,
                shape,
            });
        }
        ids.push(id.clone());
    }
    Ok((pinned::sha256_hex(&bytes), ids, shapes))
}

fn frame_bounds([row, column]: [u32; 2]) -> [f64; 4] {
    (row * FRAME_ROWS..(row + 1) * FRAME_ROWS)
        .flat_map(|row| {
            [column * FRAME_COLUMNS, (column + 1) * FRAME_COLUMNS - 1]
                .map(|column| Bounds::cell((row << 16) | column))
        })
        .reduce(Bounds::union)
        .expect("a frame has cells")
        .array()
}

fn relation(outlines: &[&Outline], bounds: [f64; 4]) -> BoxOverlap {
    let mut best = BoxOverlap::Outside;
    for outline in outlines {
        match containment::box_overlap(&outline.shape, bounds) {
            BoxOverlap::Inside => return BoxOverlap::Inside,
            BoxOverlap::Partly => best = BoxOverlap::Partly,
            BoxOverlap::Outside => {}
        }
    }
    best
}

fn block_counts(
    rows: &[super::super::boundary::BoundaryCandidate],
    frames: &[frame::Frame<'_>],
    outlines: &[Outline],
    regions: usize,
) -> Result<Counts> {
    let mut counts = Counts::default();
    let codes = rows
        .iter()
        .map(|row| {
            row.iso_codes()
                .map(str::to_ascii_uppercase)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    for (code, point) in rows.iter().filter_map(|row| row.own_iso_point()) {
        counts
            .points
            .entry(code.to_ascii_uppercase())
            .or_default()
            .push(point);
    }
    for code in codes.iter().flatten() {
        if let Some((country, _)) = code.split_once('-') {
            counts
                .subdivisions
                .entry(country.to_owned())
                .or_default()
                .insert(code.clone());
        }
    }
    for frame in frames {
        let geometry = AtomBlock::decode_geometry(
            &frame::decode_frame(frame.bytes, frame.decoded)?,
            vec![(); rows.len()],
            CoordinateUse::Crossing,
        )?;
        let bounds = frame_bounds(frame.key);
        let mut near = vec![Vec::new(); regions];
        for outline in outlines
            .iter()
            .filter(|outline| intersects(&outline.bounds, &bounds))
        {
            near[outline.region].push(outline);
        }
        let framed = near
            .iter()
            .enumerate()
            .filter(|(_, outlines)| !outlines.is_empty())
            .map(|(region, outlines)| (region, outlines, relation(outlines, bounds)))
            .filter(|(_, _, overlap)| *overlap != BoxOverlap::Outside)
            .collect::<Vec<_>>();
        for ([first, last], areas) in geometry.cell_areas() {
            let mut held = BTreeSet::new();
            for area in areas {
                held.extend(codes[area as usize].iter().map(String::as_str));
            }
            if held.is_empty() {
                continue;
            }
            for &(region, outlines, overlap) in &framed {
                let touched = overlap == BoxOverlap::Inside
                    || (first..=last).any(|key| {
                        relation(outlines, cell_box(key).map(locations::degrees))
                            != BoxOverlap::Outside
                    });
                if touched {
                    counts
                        .overlapping
                        .extend(held.iter().map(|&code| (region, code.to_owned())));
                }
            }
        }
    }
    Ok(counts)
}

pub(super) fn cover(
    cache: &Path,
    pin: &Pin,
    outlines_path: &Path,
    progress: &Progress,
) -> Result<Cover> {
    let (outlines_sha256, ids, outlines) = outlines(outlines_path)?;
    let (blocks, _) = fetch(cache, pin, progress, |_| true)?;
    let budget = Budget::unlimited();
    let total = Mutex::new(Counts::default());
    blocks.par_iter().try_for_each(|block| -> Result<()> {
        progress.check()?;
        let (_working, bytes) = block.read_admitted(cache, &budget, true)?;
        let (rows, frames) = frame::open(&bytes, block.decoded_bytes)?;
        let counts = block_counts(&rows, &frames, &outlines, ids.len())?;
        total
            .lock()
            .map_err(|_| Error::Decode("cover lock poisoned"))?
            .merge(counts);
        Ok(())
    })?;
    let total = total
        .into_inner()
        .map_err(|_| Error::Decode("cover lock poisoned"))?;
    let mut held = vec![Held::default(); ids.len()];
    for (region, code) in total.overlapping {
        held[region].overlaps.insert(code);
    }
    for (code, points) in &total.points {
        for outline in &outlines {
            if points.iter().any(|&[lon, lat]| {
                intersects(&outline.bounds, &[lon, lat, lon, lat])
                    && containment::covers(&outline.shape, lon, lat)
            }) {
                held[outline.region].points.insert(code.clone());
            }
        }
    }
    Ok(Cover {
        asset: pin.release.clone(),
        outlines_sha256,
        regions: ids.into_iter().zip(held).collect(),
        subdivisions: total.subdivisions,
    })
}
