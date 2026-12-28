use std::collections::HashMap;

use itinera_graph::{Graph, NodeId, SpeedProfile};

#[derive(Debug, Clone, PartialEq)]
pub struct SeparatePart {
    pub junctions: usize,
    pub length_m: f64,
    pub edge_indices: Vec<usize>,
}

#[must_use]
pub fn separate_parts(graph: &Graph, profile: &SpeedProfile) -> Vec<SeparatePart> {
    let roads = graph.open_roads(profile);
    let mut parent: Vec<u32> = (0..graph.num_nodes() as u32).collect();
    for road in &roads {
        let edge = &graph.edges[road.edge_index];
        let (from, to) = (
            root_of(&mut parent, edge.from),
            root_of(&mut parent, edge.to),
        );
        parent[from as usize] = to;
    }

    let mut junctions_of: HashMap<u32, usize> = HashMap::new();
    for node in 0..graph.num_nodes() as u32 {
        *junctions_of
            .entry(root_of(&mut parent, NodeId(node)))
            .or_default() += 1;
    }
    let mut parts: HashMap<u32, SeparatePart> = HashMap::new();
    for road in roads {
        let edge = &graph.edges[road.edge_index];
        let root = root_of(&mut parent, edge.from);
        let part = parts.entry(root).or_insert_with(|| SeparatePart {
            junctions: junctions_of[&root],
            length_m: 0.0,
            edge_indices: Vec::new(),
        });
        part.length_m += edge.distance_m;
        part.edge_indices.push(road.edge_index);
    }

    let mut parts: Vec<SeparatePart> = parts.into_values().collect();
    parts.sort_by(|left, right| {
        right
            .length_m
            .total_cmp(&left.length_m)
            .then(left.edge_indices[0].cmp(&right.edge_indices[0]))
    });
    parts
}

fn root_of(parent: &mut [u32], NodeId(mut node): NodeId) -> u32 {
    while parent[node as usize] != node {
        parent[node as usize] = parent[parent[node as usize] as usize];
        node = parent[node as usize];
    }
    node
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_roads::{TestRoad, graph_of};

    #[test]
    fn a_part_joined_only_by_a_footway_is_cut_off_for_cars() {
        let footway = TestRoad {
            road_class: TestRoad::FOOTWAY,
            ..TestRoad::new(2, 3, 50.0)
        };
        let graph = graph_of(&[
            TestRoad::new(0, 1, 1000.0),
            TestRoad::one_way(1, 2, 500.0),
            footway,
            TestRoad::new(3, 4, 200.0),
        ]);

        let sizes = |profile: &SpeedProfile| -> Vec<(usize, f64, usize)> {
            separate_parts(&graph, profile)
                .iter()
                .map(|part| (part.junctions, part.length_m, part.edge_indices.len()))
                .collect()
        };

        assert_eq!(sizes(&SpeedProfile::car()), [(3, 1500.0, 2), (2, 200.0, 1)]);
        assert_eq!(sizes(&SpeedProfile::pedestrian()), [(5, 1750.0, 4)]);
    }
}
