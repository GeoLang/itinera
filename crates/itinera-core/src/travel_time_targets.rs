use std::collections::BTreeMap;

use itinera_graph::{DirectedWay, Graph, NodeId, RoadPoint, SpeedProfile};
use rustc_hash::FxHashMap;

use crate::astar::search;
use crate::search_end::{search_goals, search_starts};

struct Goal {
    target_index: usize,
    way: DirectedWay,
    seconds_from_junction: f64,
}

pub struct TravelTimeTargets {
    points: Vec<RoadPoint>,
    profile: SpeedProfile,
    goals_at: FxHashMap<NodeId, Vec<Goal>>,
}

impl TravelTimeTargets {
    #[must_use]
    pub fn new(graph: &Graph, points: Vec<RoadPoint>, profile: &SpeedProfile) -> Self {
        let mut goals_at: FxHashMap<NodeId, Vec<Goal>> = FxHashMap::default();
        for (target_index, point) in points.iter().enumerate() {
            for end in search_goals(graph, point, profile) {
                goals_at.entry(end.node).or_default().push(Goal {
                    target_index,
                    way: end.way,
                    seconds_from_junction: end.cost,
                });
            }
        }
        Self {
            points,
            profile: profile.clone(),
            goals_at,
        }
    }

    #[must_use]
    pub fn seconds_within(
        &self,
        graph: &Graph,
        source: &RoadPoint,
        limit_s: f64,
    ) -> BTreeMap<usize, f64> {
        let mut seconds_to = self.seconds_along_source_road(graph, source);
        seconds_to.retain(|_, seconds| *seconds <= limit_s);

        let mut search_limit_s = self.search_limit_s(&seconds_to, limit_s);
        search(
            graph,
            &search_starts(graph, source, &self.profile),
            &self.profile,
            |_| 0.0,
            |node, incoming_way, node_s| {
                let mut any_improved = false;
                for goal in self.goals_at.get(&node).into_iter().flatten() {
                    let arrival_s = node_s + goal.seconds_from_junction;
                    let is_faster = seconds_to
                        .get(&goal.target_index)
                        .is_none_or(|&seconds| arrival_s < seconds);
                    if arrival_s <= limit_s
                        && is_faster
                        && !graph.turn_is_banned(node, incoming_way, goal.way, self.profile.mode)
                    {
                        seconds_to.insert(goal.target_index, arrival_s);
                        any_improved = true;
                    }
                }
                if any_improved {
                    search_limit_s = self.search_limit_s(&seconds_to, limit_s);
                }
                search_limit_s
            },
        );
        seconds_to
    }

    fn seconds_along_source_road(&self, graph: &Graph, source: &RoadPoint) -> BTreeMap<usize, f64> {
        search_goals(graph, source, &self.profile)
            .iter()
            .filter_map(|end| self.goals_at.get(&end.node))
            .flatten()
            .filter_map(|goal| {
                let edge = source.direct_edge_to(&self.points[goal.target_index])?;
                Some((goal.target_index, graph.edge_weight(&edge, &self.profile)))
            })
            .collect()
    }

    fn search_limit_s(&self, seconds_to: &BTreeMap<usize, f64>, limit_s: f64) -> f64 {
        if seconds_to.len() == self.points.len() {
            seconds_to.values().copied().fold(0.0, f64::max)
        } else {
            limit_s.next_up()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{Coord, DrivingConditions, Edge, Node, TravelModes};

    #[test]
    fn targets_past_the_limit_are_left_out() {
        let metres_per_degree = 111_194.926_644_558_74;
        let at = |metres: f64| Coord::new(0.0, metres / metres_per_degree);
        let nodes = (0..5)
            .map(|id| Node {
                id: NodeId(id),
                coord: at(f64::from(id) * 500.0),
                osm_id: i64::from(id),
            })
            .collect();
        let edges = (0..4)
            .flat_map(|id| [(id, id + 1), (id + 1, id)])
            .map(|(from, to)| Edge {
                from: NodeId(from),
                to: NodeId(to),
                distance_m: 500.0,
                duration_s: 0.0,
                way_id: 1,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: from > to,
                open_to: TravelModes::ALL,
                name: None,
                geometry: Vec::new(),
            })
            .collect();
        let graph = Graph::build(nodes, edges);
        let profile = SpeedProfile::pedestrian();
        let point_at = |metres: f64| {
            graph
                .snap_within_coverage("point", at(metres), &profile)
                .unwrap()
        };
        let targets = TravelTimeTargets::new(
            &graph,
            vec![
                point_at(0.0),
                point_at(750.0),
                point_at(1000.0),
                point_at(300.0),
            ],
            &profile,
        );

        let reached: Vec<(usize, i64)> = targets
            .seconds_within(&graph, &point_at(250.0), 400.0)
            .into_iter()
            .map(|(target_index, seconds)| (target_index, (seconds * 1000.0).round() as i64))
            .collect();

        // walking 1 m takes 0.72 s
        assert_eq!(reached, [(0, 180_000), (1, 360_000), (3, 36_000)]);
    }
}
