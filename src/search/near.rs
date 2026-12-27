use std::{collections::HashMap, sync::Arc};

use tantivy::{DocId, index::SegmentId};

use crate::pack::candidates::BLOCK_DOCS;

#[derive(Debug, Default)]
pub(super) struct Blocks {
    extents: HashMap<SegmentId, Vec<[i32; 4]>>,
}

impl Blocks {
    pub(super) fn add(&mut self, segment: SegmentId, extents: Vec<[i32; 4]>) {
        self.extents.insert(segment, extents);
    }

    pub(super) fn overlapping(&self, bounds: [i64; 4]) -> Ranges {
        self.overlapping_any(&[bounds])
    }

    pub(super) fn overlapping_any(&self, boxes: &[[i64; 4]]) -> Ranges {
        let ranges = self
            .extents
            .iter()
            .map(|(segment, extents)| {
                let mut runs: Vec<(DocId, DocId)> = Vec::new();
                for (block, extent) in extents.iter().enumerate() {
                    let [min_lon, min_lat, max_lon, max_lat] = extent.map(i64::from);
                    if !boxes.iter().any(|&[low_lon, low_lat, high_lon, high_lat]| {
                        min_lon <= high_lon
                            && max_lon >= low_lon
                            && min_lat <= high_lat
                            && max_lat >= low_lat
                    }) {
                        continue;
                    }
                    let start = block as DocId * BLOCK_DOCS;
                    let end = start + BLOCK_DOCS;
                    match runs.last_mut() {
                        Some((_, held)) if *held == start => *held = end,
                        _ => runs.push((start, end)),
                    }
                }
                (*segment, runs)
            })
            .collect();
        Ranges(Arc::new(ranges))
    }
}

#[derive(Clone, Debug)]
pub(super) struct Ranges(Arc<HashMap<SegmentId, Vec<(DocId, DocId)>>>);

impl Ranges {
    pub(super) fn runs(&self, segment: &SegmentId) -> &[(DocId, DocId)] {
        self.0.get(segment).map_or(&[], Vec::as_slice)
    }
}
