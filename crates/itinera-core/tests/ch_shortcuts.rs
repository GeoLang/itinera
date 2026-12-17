//! Contraction hierarchy queries on graphs whose contraction adds shortcuts.
//!
//! A grid of identical streets gives every turn an equal-cost detour, so contraction adds no
//! shortcut and a query never has to traverse one. These grids vary class and length so it does.

use itinera_core::{ContractionHierarchy, Route, dijkstra};
use itinera_graph::turn::RestrictionType;
use itinera_graph::{
    Coord, DirectedWay, Edge, Graph, Node, NodeId, SpeedProfile, TravelMode, TravelModes,
    TurnRestriction,
};

const CELL_DEGREES: f64 = 0.001;
const ARTERIAL_EVERY: u32 = 4;
const PRIMARY_CLASS: u8 = 3;
const TERTIARY_CLASS: u8 = 5;

/// Deterministic length factor in 0.75 to 1.25, standing in for streets of unequal length.
fn length_factor(from: u32, to: u32) -> f64 {
    let mixed = ((u64::from(from) << 32) | u64::from(to)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    0.75 + f64::from((mixed >> 40) as u32) / f64::from(u32::MAX >> 8) * 0.5
}

/// Square grid of two-way streets, one way id per line of the grid.
fn varied_grid(side: u32) -> Graph {
    let mut nodes = Vec::with_capacity((side * side) as usize);
    for row in 0..side {
        for col in 0..side {
            let id = row * side + col;
            nodes.push(Node {
                id: NodeId(id),
                coord: Coord::new(f64::from(row) * CELL_DEGREES, f64::from(col) * CELL_DEGREES),
                osm_id: i64::from(id) + 1,
            });
        }
    }

    let mut edges = Vec::new();
    for row in 0..side {
        for col in 0..side {
            let id = row * side + col;
            for (neighbour_row, neighbour_col) in [(row + 1, col), (row, col + 1)] {
                if neighbour_row >= side || neighbour_col >= side {
                    continue;
                }
                let neighbour = neighbour_row * side + neighbour_col;
                let horizontal = neighbour_row == row;
                let line = if horizontal { row } else { col };
                let distance_m = nodes[id as usize]
                    .coord
                    .distance_to(nodes[neighbour as usize].coord)
                    * length_factor(id, neighbour);
                let road_class = if line.is_multiple_of(ARTERIAL_EVERY) {
                    PRIMARY_CLASS
                } else {
                    TERTIARY_CLASS
                };
                let way_id = i64::from(if horizontal { line } else { side + line }) + 1;
                for (from, to) in [(id, neighbour), (neighbour, id)] {
                    edges.push(Edge {
                        from: NodeId(from),
                        to: NodeId(to),
                        distance_m,
                        duration_s: 0.0,
                        way_id,
                        road_class,
                        oneway: false,
                        runs_against_way: from > to,
                        open_to: TravelModes::ALL,
                        name: None,
                        geometry: Vec::new(),
                    });
                }
            }
        }
    }

    Graph::build(nodes, edges)
}

fn shortcut_count(graph: &Graph, hierarchy: &ContractionHierarchy) -> usize {
    hierarchy.graph.num_edges() - graph.num_edges()
}

/// Walk the unpacked path over the original graph, so a path that skips the nodes inside a
/// shortcut fails here even when the reported cost is right.
fn walked_cost(graph: &Graph, node_ids: &[u32], profile: &SpeedProfile) -> f64 {
    let mut total = 0.0;
    for hop in node_ids.windows(2) {
        let cheapest = graph
            .outgoing_edges(NodeId(hop[0]))
            .iter()
            .filter(|edge| edge.to == NodeId(hop[1]))
            .map(|edge| graph.edge_weight(edge, profile))
            .fold(f64::INFINITY, f64::min);
        assert!(
            cheapest.is_finite(),
            "path hop {:?} -> {:?} is not an edge of the graph",
            hop[0],
            hop[1]
        );
        total += cheapest;
    }
    total
}

fn assert_matches_dijkstra(graph: &Graph, hierarchy: &ContractionHierarchy, from: u32, to: u32) {
    let profile = SpeedProfile::car();
    let expected = dijkstra(graph, NodeId(from), NodeId(to), &profile)
        .unwrap_or_else(|error| panic!("dijkstra {from} -> {to}: {error}"));
    let route = hierarchy
        .query(NodeId(from), NodeId(to))
        .unwrap_or_else(|| panic!("ch query {from} -> {to} found no path"));
    let cost = route.duration_s;

    assert!(
        (cost - expected.duration_s).abs() < 1e-6,
        "ch cost {cost} but dijkstra {} for {from} -> {to}",
        expected.duration_s
    );
    assert_eq!(*route.node_ids.first().unwrap(), from);
    assert_eq!(*route.node_ids.last().unwrap(), to);
    let walked = walked_cost(graph, &route.node_ids, &profile);
    assert!(
        (walked - cost).abs() < 1e-6,
        "unpacked path costs {walked} but the query reported {cost} for {from} -> {to}"
    );
}

#[test]
fn ch_query_matches_dijkstra_on_small_shortcut_graph() {
    let graph = varied_grid(4);
    let hierarchy = ContractionHierarchy::build(&graph, &SpeedProfile::car());
    assert!(shortcut_count(&graph, &hierarchy) > 0);
    assert_matches_dijkstra(&graph, &hierarchy, 0, 15);
}

#[test]
fn ch_query_matches_dijkstra_for_every_pair() {
    let side = 6;
    let graph = varied_grid(side);
    let hierarchy = ContractionHierarchy::build(&graph, &SpeedProfile::car());
    assert!(shortcut_count(&graph, &hierarchy) > 0);

    let node_count = side * side;
    for from in 0..node_count {
        for to in 0..node_count {
            if from != to {
                assert_matches_dijkstra(&graph, &hierarchy, from, to);
            }
        }
    }
}

#[test]
fn ch_query_matches_dijkstra_on_a_larger_shortcut_graph() {
    let side = 12;
    let graph = varied_grid(side);
    let hierarchy = ContractionHierarchy::build(&graph, &SpeedProfile::car());
    assert!(shortcut_count(&graph, &hierarchy) > 0);

    let node_count = side * side;
    for step in 0..node_count {
        let from = (step * 37) % node_count;
        let to = (step * 101 + 13) % node_count;
        if from != to {
            assert_matches_dijkstra(&graph, &hierarchy, from, to);
        }
    }
}

#[test]
fn ch_query_matches_dijkstra_under_the_pedestrian_profile() {
    let graph = varied_grid(6);
    let profile = SpeedProfile::pedestrian();
    let hierarchy = ContractionHierarchy::build(&graph, &profile);
    assert!(shortcut_count(&graph, &hierarchy) > 0);

    let expected = dijkstra(&graph, NodeId(0), NodeId(35), &profile).unwrap();
    let route = hierarchy.query(NodeId(0), NodeId(35)).unwrap();
    assert!((route.duration_s - expected.duration_s).abs() < 1e-6);
    assert!((walked_cost(&graph, &route.node_ids, &profile) - route.duration_s).abs() < 1e-6);
}

#[test]
fn a_ch_route_over_shortcuts_is_drawn_through_the_bends_of_the_roads_under_them() {
    let side = 6;
    let mut graph = varied_grid(side);
    for edge in &mut graph.edges {
        // one bend per edge, at a latitude no other edge uses
        let bend = f64::from(edge.from.0) + f64::from(edge.to.0) / 100.0;
        edge.geometry = vec![Coord::new(bend, 0.0)];
    }
    let profile = SpeedProfile::car();
    let hierarchy = ContractionHierarchy::build(&graph, &profile);
    assert!(shortcut_count(&graph, &hierarchy) > 0);

    for from in 0..side * side {
        for to in 0..side * side {
            let route = hierarchy.query(NodeId(from), NodeId(to)).unwrap();

            let mut expected = vec![graph.nodes[from as usize].coord];
            for hop in route.node_ids.windows(2) {
                let bend = f64::from(hop[0]) + f64::from(hop[1]) / 100.0;
                expected.push(Coord::new(bend, 0.0));
                expected.push(graph.nodes[hop[1] as usize].coord);
            }
            assert_eq!(route.geometry, expected, "{from} -> {to}");
        }
    }
}

fn node(id: u32) -> Node {
    Node {
        id: NodeId(id),
        coord: Coord::new(0.0, f64::from(id) * CELL_DEGREES),
        osm_id: i64::from(id) + 1,
    }
}

fn edge(from: u32, to: u32, way_id: i64, distance_m: f64) -> Edge {
    Edge {
        from: NodeId(from),
        to: NodeId(to),
        distance_m,
        duration_s: 0.0,
        way_id,
        road_class: TERTIARY_CLASS,
        oneway: true,
        runs_against_way: false,
        open_to: TravelModes::ALL,
        name: Some(way_id.to_string()),
        geometry: Vec::new(),
    }
}

#[test]
fn a_ch_route_takes_the_direct_road_when_the_turn_onto_the_faster_shortcut_is_banned() {
    const DIRECT_WAY: i64 = 20;
    const DETOUR_WAY: i64 = 21;
    let mut graph = Graph::build(
        (0..9).map(node).collect(),
        vec![
            edge(1, 2, DIRECT_WAY, 5000.0),
            edge(1, 0, DETOUR_WAY, 1000.0),
            edge(0, 2, 22, 1000.0),
            // side streets make contraction take node 0 first, so 1, 0, 2 becomes a shortcut
            edge(3, 1, 1, 1000.0),
            edge(4, 1, 2, 1000.0),
            edge(5, 1, 3, 1000.0),
            edge(2, 6, 4, 1000.0),
            edge(2, 7, 5, 1000.0),
            edge(2, 8, 6, 1000.0),
        ],
    );
    graph.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 1,
        to_way: DETOUR_WAY,
        restriction_type: RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });
    let profile = SpeedProfile::car();
    let hierarchy = ContractionHierarchy::build(&graph, &profile);
    assert_eq!(hierarchy.node_levels[0], 0);

    let banned = hierarchy.query(NodeId(3), NodeId(6)).unwrap();
    assert_eq!(banned.node_ids, vec![3, 1, 2, 6]);
    assert_eq!(banned.distance_m, 7000.0);

    let allowed = hierarchy.query(NodeId(4), NodeId(6)).unwrap();
    assert_eq!(allowed.node_ids, vec![4, 1, 0, 2, 6]);
    assert_eq!(allowed.distance_m, 4000.0);
}

#[test]
fn a_ch_route_takes_the_longer_road_when_the_turn_onto_the_shorter_one_is_banned() {
    const SHORTER_WAY: i64 = 4;
    let mut graph = Graph::build(
        (0..4).map(node).collect(),
        vec![
            edge(3, 1, 1, 1000.0),
            edge(1, 0, 2, 1000.0),
            edge(0, 2, 3, 1000.0),
            edge(1, 2, SHORTER_WAY, 500.0),
        ],
    );
    graph.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 1,
        to_way: SHORTER_WAY,
        restriction_type: RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });
    let profile = SpeedProfile::car();
    let hierarchy = ContractionHierarchy::build(&graph, &profile);

    let route = hierarchy.query(NodeId(3), NodeId(2)).unwrap();

    assert_eq!(route.node_ids, vec![3, 1, 0, 2]);
    assert_eq!(route.distance_m, 3000.0);
}

#[test]
fn a_ch_route_turns_around_at_the_next_junction_to_get_past_a_banned_turn() {
    let mut graph = Graph::build(
        (0..4).map(node).collect(),
        vec![
            edge(1, 2, 1, 1000.0),
            edge(2, 3, 2, 1000.0),
            edge(2, 0, 3, 500.0),
            edge(0, 2, 3, 500.0),
        ],
    );
    graph.add_restriction(TurnRestriction {
        via_node: NodeId(2),
        from_way: 1,
        to_way: 2,
        restriction_type: RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });
    let profile = SpeedProfile::car();
    let hierarchy = ContractionHierarchy::build(&graph, &profile);

    let route = hierarchy.query(NodeId(1), NodeId(3)).unwrap();

    assert_eq!(route.node_ids, vec![1, 2, 0, 2, 3]);
    assert_eq!(route.distance_m, 3000.0);
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn below(&mut self, limit: u32) -> u32 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed ^ (mixed >> 31)) % u64::from(limit)) as u32
    }
}

fn random_graph_with_turn_bans(random: &mut SplitMix64) -> Graph {
    let node_count = 4 + random.below(6);
    let mut edges = Vec::new();
    for _ in 0..2 * node_count {
        let from = random.below(node_count);
        let to = random.below(node_count);
        let way_id = i64::from(1 + random.below(node_count));
        let distance_m = f64::from(100 + random.below(900));
        edges.push(edge(from, to, way_id, distance_m));
        let is_one_way = random.below(3) == 0;
        if !is_one_way {
            edges.push(Edge {
                runs_against_way: true,
                name: Some((-way_id).to_string()),
                ..edge(to, from, way_id, distance_m)
            });
        }
    }
    let mut graph = Graph::build((0..node_count).map(node).collect(), edges);

    for _ in 0..node_count {
        let arriving = &graph.edges[random.below(graph.num_edges() as u32) as usize];
        let leaving = graph.outgoing_edges(arriving.to);
        if leaving.is_empty() {
            continue;
        }
        let restriction = TurnRestriction {
            via_node: arriving.to,
            from_way: arriving.way_id,
            to_way: leaving[random.below(leaving.len() as u32) as usize].way_id,
            restriction_type: if random.below(4) == 0 {
                RestrictionType::Only
            } else {
                RestrictionType::No
            },
            is_straight_on: random.below(2) == 0,
            applies_to: TravelModes::ALL,
        };
        graph.add_restriction(restriction);
    }
    graph
}

fn assert_makes_no_banned_turn(graph: &Graph, route: &Route, context: &str) {
    let driven_ways: Vec<DirectedWay> = route
        .steps
        .iter()
        .map(|step| {
            let signed_way_id: i64 = step.name.as_deref().unwrap().parse().unwrap();
            DirectedWay::new(signed_way_id.abs(), signed_way_id < 0)
        })
        .collect();
    let [_, junctions @ .., _] = route.node_ids.as_slice() else {
        return;
    };
    for (ways, &junction) in driven_ways.windows(2).zip(junctions) {
        assert!(
            !graph.turn_is_banned(NodeId(junction), ways[0], ways[1], TravelMode::Car),
            "{context}: banned turn from way {:?} to way {:?} at {junction}",
            ways[0],
            ways[1]
        );
    }
}

#[test]
fn ch_query_matches_dijkstra_on_random_graphs_with_turn_bans_and_one_way_roads() {
    let profile = SpeedProfile::car();
    let mut random = SplitMix64 { state: 1 };
    for graph_number in 0..300 {
        let graph = random_graph_with_turn_bans(&mut random);
        let hierarchy = ContractionHierarchy::build(&graph, &profile);

        let node_count = graph.num_nodes() as u32;
        for from in 0..node_count {
            for to in 0..node_count {
                let context = format!("graph {graph_number}, {from} -> {to}");
                let expected = dijkstra(&graph, NodeId(from), NodeId(to), &profile).ok();
                let found = hierarchy.query(NodeId(from), NodeId(to));
                assert_eq!(found.is_some(), expected.is_some(), "{context}");
                let (Some(route), Some(expected)) = (found, expected) else {
                    continue;
                };

                assert!(
                    (route.duration_s - expected.duration_s).abs() < 1e-6,
                    "{context}: ch {} but dijkstra {}",
                    route.duration_s,
                    expected.duration_s
                );
                let driven_s: f64 = route.steps.iter().map(|step| step.duration_s).sum();
                assert!((driven_s - route.duration_s).abs() < 1e-6, "{context}");
                assert_eq!(*route.node_ids.last().unwrap(), to, "{context}");
                assert_makes_no_banned_turn(&graph, &route, &context);
            }
        }
    }
}
