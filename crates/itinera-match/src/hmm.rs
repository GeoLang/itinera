use std::collections::HashMap;

use itinera_graph::{Coord, Edge, Graph, RoadPoint, SpeedProfile, road_class_name};

use crate::road_paths::RoadPaths;

const SEARCH_RADIUS_M: f64 = 50.0;
const MAX_CANDIDATES: usize = 10;
const GPS_NOISE_SIGMA_M: f64 = 4.07;
const TRANSITION_BETA: f64 = 2.0;

// 10 m of noise a second moves closer points back and forth, and added up to half of the length
const CLOSEST_USED_POINTS_M: f64 = 50.0;

const LONGEST_JUMP_M: f64 = 5000.0;
const LONGEST_JUMP_WITHOUT_ROADS_M: f64 = 200.0;

#[derive(Debug, Clone, PartialEq)]
pub struct DrivenRoad {
    pub name: Option<String>,
    pub road_class: &'static str,
    pub distance_m: f64,
    pub lines: Vec<Vec<Coord>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchedTrace {
    pub distance_m: f64,
    pub roads: Vec<DrivenRoad>,
    pub mean_distance_from_road_m: f64,
    pub points_without_road: usize,
    pub gap_count: usize,
}

struct Candidate {
    point: RoadPoint,
    distance_m: f64,
}

struct UsedPoint {
    coord: Coord,
    candidates: Vec<Candidate>,
    follows_points_without_road: bool,
}

#[must_use]
pub fn match_trace(graph: &Graph, profile: &SpeedProfile, trace: &[Coord]) -> Option<MatchedTrace> {
    let (points, points_without_road) = points_to_use(graph, profile, trace);
    if points.is_empty() {
        return None;
    }

    let mut roads = DrivenRoads::default();
    let mut distance_from_road_m = 0.0;
    let mut run_count = 0;
    let mut start = 0;
    while start < points.len() {
        let run = most_likely_candidates(graph, profile, &points[start..]);
        for (point, &chosen) in points[start..].iter().zip(&run) {
            distance_from_road_m += point.candidates[chosen].distance_m;
        }
        for step in 1..run.len() {
            let (previous, next) = (&points[start + step - 1], &points[start + step]);
            let source = &previous.candidates[run[step - 1]].point;
            let target = &next.candidates[run[step]].point;
            let paths = RoadPaths::fastest_within(
                graph,
                profile,
                source,
                &[target],
                longest_path_m(previous.coord.distance_to(next.coord)),
            );
            roads.add(graph, source, target, &paths.edges_to(0));
        }
        roads.end_line();
        start += run.len();
        run_count += 1;
    }

    let mut roads = roads.roads;
    roads.sort_by(|left, right| right.distance_m.total_cmp(&left.distance_m));
    Some(MatchedTrace {
        distance_m: roads.iter().map(|road| road.distance_m).sum(),
        roads,
        mean_distance_from_road_m: distance_from_road_m / points.len() as f64,
        points_without_road,
        gap_count: run_count - 1,
    })
}

fn points_to_use(
    graph: &Graph,
    profile: &SpeedProfile,
    trace: &[Coord],
) -> (Vec<UsedPoint>, usize) {
    let mut used: Vec<UsedPoint> = Vec::new();
    let mut points_without_road = 0;
    let mut follows_points_without_road = false;
    for &coord in trace {
        let is_close = used
            .last()
            .is_some_and(|last| last.coord.distance_to(coord) < CLOSEST_USED_POINTS_M);
        if is_close {
            continue;
        }
        let candidates: Vec<Candidate> = graph
            .road_points_within(coord, SEARCH_RADIUS_M, profile)
            .into_iter()
            .take(MAX_CANDIDATES)
            .map(|(point, distance_m)| Candidate { point, distance_m })
            .collect();
        if candidates.is_empty() {
            points_without_road += 1;
            follows_points_without_road = true;
            continue;
        }
        used.push(UsedPoint {
            coord,
            candidates,
            follows_points_without_road,
        });
        follows_points_without_road = false;
    }
    (used, points_without_road)
}

fn longest_path_m(jump_m: f64) -> f64 {
    2.0 * jump_m + 500.0
}

fn most_likely_candidates(
    graph: &Graph,
    profile: &SpeedProfile,
    points: &[UsedPoint],
) -> Vec<usize> {
    let mut log_probs: Vec<f64> = points[0]
        .candidates
        .iter()
        .map(|candidate| emission_log_prob(candidate.distance_m))
        .collect();
    let mut previous_candidates: Vec<Vec<usize>> = Vec::new();

    for pair in points.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        let jump_m = previous.coord.distance_to(next.coord);
        let longest_jump_m = if next.follows_points_without_road {
            LONGEST_JUMP_WITHOUT_ROADS_M
        } else {
            LONGEST_JUMP_M
        };
        if jump_m > longest_jump_m {
            break;
        }

        let targets: Vec<&RoadPoint> = next.candidates.iter().map(|next| &next.point).collect();
        let mut best = vec![(f64::NEG_INFINITY, 0); targets.len()];
        for (source_index, source) in previous.candidates.iter().enumerate() {
            if log_probs[source_index] == f64::NEG_INFINITY {
                continue;
            }
            let paths = RoadPaths::fastest_within(
                graph,
                profile,
                &source.point,
                &targets,
                longest_path_m(jump_m),
            );
            for (target_index, best) in best.iter_mut().enumerate() {
                let Some(path_m) = paths.distance_m(target_index) else {
                    continue;
                };
                let log_prob = log_probs[source_index] + transition_log_prob(path_m, jump_m);
                if log_prob > best.0 {
                    *best = (log_prob, source_index);
                }
            }
        }
        if best
            .iter()
            .all(|(log_prob, _)| *log_prob == f64::NEG_INFINITY)
        {
            break;
        }
        log_probs = best
            .iter()
            .zip(&next.candidates)
            .map(|((log_prob, _), candidate)| log_prob + emission_log_prob(candidate.distance_m))
            .collect();
        previous_candidates.push(
            best.into_iter()
                .map(|(_, source_index)| source_index)
                .collect(),
        );
    }

    let mut sequence = vec![index_of_first_maximum(&log_probs)];
    for previous in previous_candidates.iter().rev() {
        sequence.push(previous[sequence[sequence.len() - 1]]);
    }
    sequence.reverse();
    sequence
}

fn index_of_first_maximum(values: &[f64]) -> usize {
    (1..values.len()).fold(0, |best, index| {
        if values[index] > values[best] {
            index
        } else {
            best
        }
    })
}

fn emission_log_prob(distance_m: f64) -> f64 {
    -0.5 * (distance_m / GPS_NOISE_SIGMA_M).powi(2)
}

fn transition_log_prob(path_m: f64, jump_m: f64) -> f64 {
    -(path_m - jump_m).abs() / TRANSITION_BETA
}

type RoadKey = (Option<String>, u8);

#[derive(Default)]
struct DrivenRoads {
    roads: Vec<DrivenRoad>,
    index_of: HashMap<RoadKey, usize>,
    open_line: Option<usize>,
}

impl DrivenRoads {
    fn add(&mut self, graph: &Graph, source: &RoadPoint, target: &RoadPoint, edges: &[Edge]) {
        let mut from = graph.road_point_coord(source);
        for (index, edge) in edges.iter().enumerate() {
            let road_index = self.road_of(edge);
            let road = &mut self.roads[road_index];
            road.distance_m += edge.distance_m;
            if self.open_line != Some(road_index) {
                road.lines.push(vec![from]);
                self.open_line = Some(road_index);
            }
            let line = road.lines.last_mut().expect("a line was just opened");
            let ends_at_a_junction =
                index + 1 < edges.len() || matches!(target, RoadPoint::Junction(_));
            line.extend(edge.geometry.iter().copied());
            if ends_at_a_junction {
                line.extend(graph.node_coord(edge.to));
            }
            line.dedup();
            from = line[line.len() - 1];
        }
    }

    fn end_line(&mut self) {
        self.open_line = None;
    }

    fn road_of(&mut self, edge: &Edge) -> usize {
        // an unnamed road is known by its class only
        let class = if edge.name.is_some() {
            0
        } else {
            edge.road_class
        };
        *self
            .index_of
            .entry((edge.name.clone(), class))
            .or_insert_with(|| {
                self.roads.push(DrivenRoad {
                    name: edge.name.clone(),
                    road_class: road_class_name(edge.road_class),
                    distance_m: 0.0,
                    lines: Vec::new(),
                });
                self.roads.len() - 1
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{DrivingConditions, Node, NodeId, TravelModes};

    // 0.001 degrees at the equator
    const CELL_M: f64 = 111.194_926_644_558_74;

    struct Street {
        name: &'static str,
        from: u32,
        to: u32,
        is_one_way: bool,
    }

    fn street(name: &'static str, from: u32, to: u32) -> Street {
        Street {
            name,
            from,
            to,
            is_one_way: false,
        }
    }

    fn town(places: &[(f64, f64)], streets: &[Street]) -> Graph {
        let nodes: Vec<Node> = places
            .iter()
            .zip(0..)
            .map(|(&(north, east), id)| Node {
                id: NodeId(id),
                coord: cell(north, east),
                osm_id: i64::from(id),
            })
            .collect();
        let edges = streets
            .iter()
            .zip(1..)
            .flat_map(|(street, way_id)| {
                let ends = [street.from, street.to].map(|id| nodes[id as usize].coord);
                let edge = |from: u32, to: u32, runs_against_way: bool| Edge {
                    from: NodeId(from),
                    to: NodeId(to),
                    distance_m: ends[0].distance_to(ends[1]),
                    duration_s: 0.0,
                    way_id,
                    road_class: 7,
                    driving_conditions: DrivingConditions::default(),
                    oneway: street.is_one_way,
                    runs_against_way,
                    open_to: TravelModes::ALL,
                    name: Some(street.name.to_string()),
                    geometry: Vec::new(),
                };
                let back = (!street.is_one_way).then(|| edge(street.to, street.from, true));
                std::iter::once(edge(street.from, street.to, false)).chain(back)
            })
            .collect();
        Graph::build(nodes, edges)
    }

    fn cell(north: f64, east: f64) -> Coord {
        Coord::new(north * 0.001, east * 0.001)
    }

    fn matched(graph: &Graph, trace: &[Coord]) -> MatchedTrace {
        match_trace(graph, &SpeedProfile::car(), trace).unwrap()
    }

    fn cells_on(result: &MatchedTrace) -> Vec<(&str, f64)> {
        result
            .roads
            .iter()
            .map(|road| {
                let cells = road.distance_m / CELL_M;
                (
                    road.name.as_deref().unwrap(),
                    (cells * 1000.0).round() / 1000.0,
                )
            })
            .collect()
    }

    #[test]
    fn a_trace_past_a_side_street_stays_on_its_road() {
        let graph = town(
            &[(0.0, 0.0), (0.0, 5.0), (0.0, 10.0), (3.0, 5.0)],
            &[
                street("Main", 0, 1),
                street("Main", 1, 2),
                street("Side", 1, 3),
            ],
        );
        // the second point is on Side, 9 m from Main
        let result = matched(&graph, &[cell(0.0, 3.0), cell(0.08, 5.0), cell(0.0, 8.0)]);

        assert_eq!(cells_on(&result), [("Main", 5.0)]);
    }

    #[test]
    fn a_trace_from_one_junction_to_another_follows_the_roads_between_them() {
        let graph = town(
            &[(0.0, 0.0), (0.0, 2.0), (2.0, 2.0)],
            &[street("Main", 0, 1), street("Side", 1, 2)],
        );

        let result = matched(&graph, &[cell(0.0, 0.0), cell(2.0, 2.0)]);

        assert_eq!(cells_on(&result), [("Main", 2.0), ("Side", 2.0)]);
        assert_eq!(result.gap_count, 0);
    }

    #[test]
    fn a_one_way_street_is_not_driven_against_its_direction() {
        let graph = town(
            &[(0.0, 0.0), (0.0, 4.0), (0.3, 0.0), (0.3, 4.0)],
            &[
                Street {
                    is_one_way: true,
                    ..street("Eastbound", 0, 1)
                },
                Street {
                    is_one_way: true,
                    ..street("Westbound", 3, 2)
                },
            ],
        );
        // 11 m from Eastbound and 22 m from Westbound
        let west = [cell(0.1, 3.0), cell(0.1, 2.0), cell(0.1, 1.0)];
        assert_eq!(cells_on(&matched(&graph, &west)), [("Westbound", 2.0)]);
        let east = [west[2], west[1], west[0]];
        assert_eq!(cells_on(&matched(&graph, &east)), [("Eastbound", 2.0)]);
    }

    #[test]
    fn points_away_from_roads_leave_a_gap() {
        let graph = town(&[(0.0, 0.0), (0.0, 10.0)], &[street("Main", 0, 1)]);
        let trace = [
            cell(0.0, 1.0),
            cell(0.0, 2.0),
            cell(2.0, 4.0),
            cell(0.0, 6.0),
            cell(0.0, 7.0),
        ];

        let result = matched(&graph, &trace);

        assert_eq!(cells_on(&result), [("Main", 2.0)]);
        assert_eq!((result.gap_count, result.points_without_road), (1, 1));
        assert_eq!(result.roads[0].lines.len(), 2);
    }

    #[test]
    fn one_point_far_off_leaves_no_gap() {
        let graph = town(&[(0.0, 0.0), (0.0, 10.0)], &[street("Main", 0, 1)]);
        let trace = [
            cell(0.0, 1.0),
            cell(0.0, 2.0),
            cell(1.0, 2.5),
            cell(0.0, 3.0),
        ];

        let result = matched(&graph, &trace);

        assert_eq!(cells_on(&result), [("Main", 2.0)]);
        assert_eq!((result.gap_count, result.points_without_road), (0, 1));
    }

    #[test]
    fn a_car_that_waits_adds_no_distance() {
        let graph = town(
            &[(0.0, 0.0), (0.0, 10.0)],
            &[Street {
                is_one_way: true,
                ..street("Main", 0, 1)
            }],
        );
        let mut trace = vec![cell(0.0, 1.0)];
        trace.extend([3.0, 3.1, 3.02, 3.12, 2.98, 3.05].map(|east| cell(0.0, east)));
        trace.push(cell(0.0, 6.0));

        assert_eq!(cells_on(&matched(&graph, &trace)), [("Main", 5.0)]);
    }

    #[test]
    fn a_road_driven_twice_counts_twice() {
        let graph = town(&[(0.0, 0.0), (0.0, 10.0)], &[street("Main", 0, 1)]);
        let trace = [cell(0.0, 1.0), cell(0.0, 4.0), cell(0.0, 1.0)];

        assert_eq!(cells_on(&matched(&graph, &trace)), [("Main", 6.0)]);
    }
}
