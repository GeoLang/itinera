use itinera_graph::Coord;

use crate::timetable::{PatternStop, Shape, StopPattern, Timetable};

// whole numbers are shape points, the fraction is the part of the way to the next one
type PositionOnShape = f64;

pub(crate) fn ride_line(
    timetable: &Timetable,
    pattern: &StopPattern,
    board: usize,
    alight: usize,
) -> Vec<Coord> {
    let pattern_stops = &pattern.stops;
    let coord = |pattern_stop: &PatternStop| timetable.stops[pattern_stop.stop as usize].coord;
    let shape = pattern
        .shape
        .map(|shape| &timetable.shapes[shape as usize])
        .filter(|shape| shape.points.len() > 1);
    let Some(shape) = shape else {
        return pattern_stops[board..=alight].iter().map(coord).collect();
    };
    let positions = positions_by_distance(pattern_stops, shape).unwrap_or_else(|| {
        let coords: Vec<Coord> = pattern_stops.iter().map(coord).collect();
        closest_positions_in_order(&coords, &shape.points)
    });
    line_between(&shape.points, positions[board], positions[alight])
}

fn positions_by_distance(
    pattern_stops: &[PatternStop],
    shape: &Shape,
) -> Option<Vec<PositionOnShape>> {
    let distances = shape.distances.as_ref()?;
    pattern_stops
        .iter()
        .map(|pattern_stop| {
            let distance = pattern_stop.shape_distance?;
            let next = distances
                .partition_point(|&point_distance| point_distance <= distance)
                .clamp(1, distances.len() - 1);
            let (before, after) = (distances[next - 1], distances[next]);
            let fraction = if after > before {
                f64::from((distance - before) / (after - before)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            Some((next - 1) as f64 + fraction)
        })
        .collect()
}

fn closest_positions_in_order(stops: &[Coord], points: &[Coord]) -> Vec<PositionOnShape> {
    #[derive(Clone, Copy)]
    struct Choice {
        total_m: f64,
        fraction: f64,
        previous_segment: usize,
    }
    let mut choices: Vec<Vec<Choice>> = Vec::with_capacity(stops.len());
    for stop in stops {
        let mut cheapest_before = (0.0, 0);
        let mut row = Vec::with_capacity(points.len() - 1);
        for (segment, ends) in points.windows(2).enumerate() {
            if let Some(previous) = choices.last() {
                let total_m = previous[segment].total_m;
                if segment == 0 || total_m < cheapest_before.0 {
                    cheapest_before = (total_m, segment);
                }
            }
            let closest = stop.closest_on_segment(ends[0], ends[1]);
            row.push(Choice {
                total_m: cheapest_before.0 + stop.distance_to(closest.coord),
                fraction: closest.fraction,
                previous_segment: cheapest_before.1,
            });
        }
        choices.push(row);
    }

    let mut segment = choices.last().map_or(0, |last| {
        (0..last.len())
            .min_by(|&left, &right| last[left].total_m.total_cmp(&last[right].total_m))
            .expect("a shape with two points has a segment")
    });
    let mut positions: Vec<PositionOnShape> = Vec::with_capacity(stops.len());
    for row in choices.iter().rev() {
        let position = segment as f64 + row[segment].fraction;
        let next = positions.last().copied().unwrap_or(f64::INFINITY);
        positions.push(position.min(next));
        segment = row[segment].previous_segment;
    }
    positions.reverse();
    positions
}

fn line_between(points: &[Coord], start: PositionOnShape, end: PositionOnShape) -> Vec<Coord> {
    let coord_at = |position: PositionOnShape| {
        let before = points[position.floor() as usize];
        let after = points[position.ceil() as usize];
        let fraction = position.fract();
        Coord::new(
            before.lat + fraction * (after.lat - before.lat),
            before.lon + fraction * (after.lon - before.lon),
        )
    };
    let first_between = start.floor() as usize + 1;
    let after_between = (end.ceil() as usize).max(first_between);
    let mut line = vec![coord_at(start)];
    line.extend_from_slice(&points[first_between..after_between]);
    line.push(coord_at(end));
    line
}
