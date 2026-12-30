use super::*;

pub(super) struct Documents<'a> {
    pub(super) queries: queries::Queries<'a>,
    pub(super) pack: &'a Arc<pack::Reader>,
    pub(super) columns: &'a HashMap<SegmentId, SegmentColumns>,
    pub(super) spatial: &'a spatial_index::Reader,
    pub(super) segments: &'a [(SegmentId, DocId, DocId)],
}

impl<'a> Documents<'a> {
    pub(super) fn doc_address(&self, doc: DocId) -> Option<DocAddress> {
        let ord = self.segments.iter().position(|(_, _, end)| doc < *end)?;
        Some(DocAddress::new(ord as u32, doc - self.segments[ord].1))
    }

    pub(super) fn numbered_docs(
        &self,
        searcher: &Searcher,
        supported: &[(DocId, usize)],
        number: &HouseNumber,
        unit: Option<&str>,
    ) -> Result<Vec<(DocId, bool)>> {
        let flat = unit.map(|unit| number.flat_text(unit));
        let plain = number.plain().map(u64::from);
        let mut numbered = Vec::new();
        for (ord, &(_, base, end)) in self.segments.iter().enumerate() {
            let from = supported.partition_point(|(doc, _)| *doc < base);
            let to = supported.partition_point(|(doc, _)| *doc < end);
            let local = &supported[from..to];
            if local.is_empty() {
                continue;
            }
            let ord = ord as u32;
            let segment = searcher.segment_reader(ord);
            let columns = segment_columns(self.columns, segment)?;
            let index = segment.inverted_index(self.queries.fields.address_number)?;
            let mut postings = Vec::new();
            for text in number.forms.terms().chain(flat.as_ref()) {
                let term = Term::from_field_text(self.queries.fields.address_number, text);
                if let Some(found) = index.read_postings(&term, IndexRecordOption::Basic)? {
                    postings.push(found);
                }
            }
            for &(global, _) in local {
                let doc = global - base;
                let mut stated = false;
                for found in &mut postings {
                    if found.doc() < doc {
                        found.seek(doc);
                    }
                    stated |= found.doc() == doc;
                }
                let ranged = plain.is_some_and(|number| {
                    columns
                        .interpolation_start
                        .first(doc)
                        .is_some_and(|start| start <= number)
                        && columns
                            .interpolation_end
                            .first(doc)
                            .is_some_and(|end| number <= end)
                });
                if stated || ranged {
                    numbered.push((global, stated));
                }
            }
        }
        Ok(numbered)
    }

    pub(super) fn doc_columns(&self, doc: DocId) -> Option<(&'a SegmentColumns, DocId)> {
        let &(segment, base, _) = self.segments.iter().find(|(_, _, end)| doc < *end)?;
        Some((self.columns.get(&segment)?, doc - base))
    }

    pub(super) fn doc_layer(&self, doc: DocId) -> Option<u8> {
        let (columns, doc) = self.doc_columns(doc)?;
        let layer = self
            .pack
            .records()
            .header(columns.rows.record_id(doc))
            .ok()?
            .layer;
        Some(structured_layer(layer))
    }

    pub(super) fn doc_point(&self, doc: DocId) -> Option<[i32; 2]> {
        let (columns, doc) = self.doc_columns(doc)?;
        Some(extent_middle(columns.rows.extent(doc)?)).filter(|point| *point != [0, 0])
    }

    #[inline]
    pub(super) fn doc_cell(&self, doc: DocId) -> u32 {
        let [lon, lat] = self.doc_point(doc).unwrap_or([0, 0]);
        structured::cell(lon, lat)
    }

    pub(super) fn structured_segments(&self) -> Vec<(String, u32)> {
        self.segments
            .iter()
            .map(|(segment, base, end)| (segment.uuid_string(), end - base))
            .collect()
    }
}
