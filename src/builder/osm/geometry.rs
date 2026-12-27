use geo::{Area, BoundingRect, Centroid, LineString, Point, Polygon, Rect};
use geojson::{Bbox, Geometry, GeometryValue};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NonPointGeometry {
    pub geometry: Geometry,
    pub representative_point: [f64; 2],
}

pub(crate) fn centroid(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    if points.is_empty() {
        return None;
    }

    let point = closed_way_polygon(points)
        .and_then(|polygon| polygon.centroid())
        .or_else(|| line_string(points)?.centroid())
        .map_or_else(|| average_point(points), |point| (point.y(), point.x()));
    Some(point)
}

pub(crate) fn line_string_geometry(points: &[(f64, f64)]) -> Option<NonPointGeometry> {
    let line_string = line_string(points)?;
    let mut geometry = Geometry::new(GeometryValue::from(&line_string));
    geometry.bbox = line_string.bounding_rect().map(bbox_from_rect);
    Some(NonPointGeometry {
        geometry,
        representative_point: line_string.centroid().map(position_from_point)?,
    })
}

fn average_point(points: &[(f64, f64)]) -> (f64, f64) {
    let count = points.len() as f64;
    let lat = points.iter().map(|(lat, _)| lat).sum::<f64>() / count;
    let lon = points.iter().map(|(_, lon)| lon).sum::<f64>() / count;
    (lat, lon)
}

fn line_string(points: &[(f64, f64)]) -> Option<LineString<f64>> {
    if points.len() < 2 {
        return None;
    }
    Some(LineString::from(
        points
            .iter()
            .map(|(lat, lon)| (*lon, *lat))
            .collect::<Vec<_>>(),
    ))
}

pub(crate) fn closed_way_polygon(points: &[(f64, f64)]) -> Option<Polygon<f64>> {
    if points.len() < 4 || points.first() != points.last() {
        return None;
    }

    let polygon = Polygon::new(line_string(points)?, vec![]);
    if polygon.unsigned_area() <= f64::EPSILON {
        return None;
    }
    Some(polygon)
}

fn bbox_from_rect(rect: Rect<f64>) -> Bbox {
    vec![rect.min().x, rect.min().y, rect.max().x, rect.max().y]
}

fn position_from_point(point: Point<f64>) -> [f64; 2] {
    [point.x(), point.y()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_line_string_geometry_with_bbox_and_representative_point() {
        let points = [(43.64, -79.41), (43.66, -79.36)];

        let built = line_string_geometry(&points).expect("line geometry");

        assert_eq!(
            built.geometry.bbox,
            Some(vec![-79.41, 43.64, -79.36, 43.66])
        );
        assert!((built.representative_point[0] - -79.385).abs() < 0.000001);
        assert!((built.representative_point[1] - 43.65).abs() < 0.000001);
        match built.geometry.value {
            GeometryValue::LineString { coordinates } => {
                assert_eq!(coordinates.len(), 2);
                assert_eq!(coordinates[0].as_slice(), &[-79.41, 43.64]);
            }
            other => panic!("expected LineString, got {}", other.type_name()),
        }
    }

    #[test]
    fn a_closed_way_is_placed_at_the_centre_of_its_polygon() {
        let points = [(0.0, 0.0), (0.0, 3.0), (3.0, 0.0), (0.0, 0.0)];

        let (lat, lon) = centroid(&points).expect("centroid");

        assert!((lat - 1.0).abs() < 0.000001);
        assert!((lon - 1.0).abs() < 0.000001);
    }

    #[test]
    fn rejects_open_or_degenerate_polygons() {
        assert!(closed_way_polygon(&[(0.0, 0.0), (0.0, 2.0), (2.0, 2.0)]).is_none());
        assert!(closed_way_polygon(&[(0.0, 0.0), (1.0, 1.0), (2.0, 2.0), (0.0, 0.0)]).is_none());
    }
}
