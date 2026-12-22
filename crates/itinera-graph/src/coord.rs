use serde::{Deserialize, Serialize};

pub const EARTH_RADIUS_M: f64 = 6_371_000.0;

/// WGS84 coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Coord {
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegmentPoint {
    pub coord: Coord,
    pub fraction: f64,
}

impl Coord {
    #[must_use]
    pub fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }

    /// Haversine distance in meters.
    #[must_use]
    pub fn distance_to(self, other: Self) -> f64 {
        let d_lat = (other.lat - self.lat).to_radians();
        let d_lon = (other.lon - self.lon).to_radians();
        let lat1 = self.lat.to_radians();
        let lat2 = other.lat.to_radians();

        let a = (d_lat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (d_lon / 2.0).sin().powi(2);
        let c = 2.0 * a.sqrt().asin();
        EARTH_RADIUS_M * c
    }

    /// Bearing from self to other in degrees [0, 360).
    #[must_use]
    pub fn bearing_to(self, other: Self) -> f64 {
        let lat1 = self.lat.to_radians();
        let lat2 = other.lat.to_radians();
        let d_lon = (other.lon - self.lon).to_radians();

        let y = d_lon.sin() * lat2.cos();
        let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * d_lon.cos();
        let bearing = y.atan2(x).to_degrees();
        (bearing + 360.0) % 360.0
    }

    #[must_use]
    pub fn closest_on_segment(self, start: Self, end: Self) -> SegmentPoint {
        // longitude degrees shrink towards the poles
        let longitude_scale = self.lat.to_radians().cos();
        let offset_from_start = |coord: Self| {
            let east = (coord.lon - start.lon) * longitude_scale;
            let north = coord.lat - start.lat;
            (east, north)
        };
        let (end_east, end_north) = offset_from_start(end);
        let length_squared = end_east * end_east + end_north * end_north;
        if length_squared == 0.0 {
            return SegmentPoint {
                coord: start,
                fraction: 0.0,
            };
        }
        let (east, north) = offset_from_start(self);
        let fraction = ((east * end_east + north * end_north) / length_squared).clamp(0.0, 1.0);
        SegmentPoint {
            coord: Self::new(
                start.lat + fraction * (end.lat - start.lat),
                start.lon + fraction * (end.lon - start.lon),
            ),
            fraction,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_between_identical_points_is_zero() {
        let origin = Coord::new(0.0, 0.0);
        assert_eq!(origin.distance_to(origin), 0.0);
    }

    #[test]
    fn distance_of_one_degree_of_latitude_at_the_equator() {
        let distance = Coord::new(0.0, 0.0).distance_to(Coord::new(1.0, 0.0));
        assert!((distance - 111_195.0).abs() < 100.0);
    }

    #[test]
    fn the_closest_point_on_a_segment_is_square_to_it() {
        let (start, end) = (Coord::new(0.0, 0.0), Coord::new(0.0, 1.0));

        for lat in [0.0, 1.0] {
            let closest = Coord::new(lat, 0.5).closest_on_segment(start, end);
            assert_eq!(closest.coord, Coord::new(0.0, 0.5));
            assert_eq!(closest.fraction, 0.5);
        }
    }

    #[test]
    fn the_closest_point_past_the_end_of_a_segment_is_its_end() {
        let (start, end) = (Coord::new(48.0, 2.0), Coord::new(48.0, 2.01));

        assert_eq!(
            Coord::new(48.001, 2.0)
                .closest_on_segment(start, end)
                .fraction,
            0.0
        );
        assert_eq!(
            Coord::new(48.001, 2.02)
                .closest_on_segment(start, end)
                .fraction,
            1.0
        );
        assert_eq!(end.closest_on_segment(start, end).fraction, 1.0);
    }

    #[test]
    fn the_closest_point_on_a_diagonal_segment_is_closest_in_metres_at_high_latitude() {
        let (start, end) = (Coord::new(60.0, 10.0), Coord::new(60.01, 10.02));
        let point = Coord::new(60.01, 10.0);

        let closest = point.closest_on_segment(start, end);

        for step in 0..=1000 {
            let fraction = f64::from(step) / 1000.0;
            let other = Coord::new(60.0 + 0.01 * fraction, 10.0 + 0.02 * fraction);
            assert!(point.distance_to(closest.coord) <= point.distance_to(other) + 0.001);
        }
    }
}
