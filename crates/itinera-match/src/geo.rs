use itinera_graph::{Coord, EARTH_RADIUS_M};

pub const METERS_PER_DEGREE: f64 = EARTH_RADIUS_M * std::f64::consts::PI / 180.0;

pub fn lon_lat_coord(point: [f64; 2]) -> Coord {
    Coord::new(point[1], point[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lon_lat_coord_swaps_the_axes() {
        assert_eq!(lon_lat_coord([7.41, 43.72]), Coord::new(43.72, 7.41));
    }
}
