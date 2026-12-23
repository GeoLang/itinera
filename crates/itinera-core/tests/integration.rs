//! Integration tests for the Itinera routing engine.

use itinera_core::{
    ContractionHierarchy, DEFAULT_CONCAVITY, Route, StepManeuver, astar, dijkstra, isochrone,
    route_from_edges,
};
use itinera_graph::{
    Coord, DrivingConditions, Edge, Graph, Node, NodeId, RoadPoint, SpeedProfile, TravelModes,
    TurnRestriction,
};
use itinera_osm::OsmImporter;

/// Build a grid graph for testing:
///
/// ```text
/// 0 --- 1 --- 2
/// |     |     |
/// 3 --- 4 --- 5
/// |     |     |
/// 6 --- 7 --- 8
/// ```
///
/// All edges are bidirectional, 1000m apart.
fn grid_3x3() -> Graph {
    let mut nodes = Vec::new();
    for row in 0..3u32 {
        for col in 0..3u32 {
            let id = row * 3 + col;
            nodes.push(Node {
                id: NodeId(id),
                coord: Coord::new(48.0 + row as f64 * 0.01, 2.0 + col as f64 * 0.01),
                osm_id: id as i64 + 100,
            });
        }
    }

    let mut edges = Vec::new();
    let mut way_id = 1i64;

    let add_bidi = |edges: &mut Vec<Edge>, from: u32, to: u32, way_id: &mut i64| {
        edges.push(Edge {
            from: NodeId(from),
            to: NodeId(to),
            distance_m: 1000.0,
            duration_s: 60.0,
            way_id: *way_id,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: false,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        });
        edges.push(Edge {
            from: NodeId(to),
            to: NodeId(from),
            distance_m: 1000.0,
            duration_s: 60.0,
            way_id: *way_id,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: false,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        });
        *way_id += 1;
    };

    // Horizontal edges
    for row in 0..3u32 {
        for col in 0..2u32 {
            let from = row * 3 + col;
            let to = from + 1;
            add_bidi(&mut edges, from, to, &mut way_id);
        }
    }
    // Vertical edges
    for row in 0..2u32 {
        for col in 0..3u32 {
            let from = row * 3 + col;
            let to = from + 3;
            add_bidi(&mut edges, from, to, &mut way_id);
        }
    }

    Graph::build(nodes, edges)
}

/// Build a linear chain: 0 -> 1 -> 2 -> 3 -> 4
fn linear_5() -> Graph {
    let nodes: Vec<Node> = (0..5)
        .map(|i| Node {
            id: NodeId(i),
            coord: Coord::new(48.0 + i as f64 * 0.01, 2.0),
            osm_id: i as i64,
        })
        .collect();

    let edges: Vec<Edge> = (0..4)
        .map(|i| Edge {
            from: NodeId(i),
            to: NodeId(i + 1),
            distance_m: 500.0,
            duration_s: 30.0,
            way_id: i as i64 + 1,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: Some(format!("Road {}", i + 1)),
            geometry: Vec::new(),
        })
        .collect();

    Graph::build(nodes, edges)
}

#[test]
fn test_dijkstra_grid_shortest_path() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    let route = dijkstra(&g, NodeId(0), NodeId(8), &profile).unwrap();
    // Manhattan distance: 4 hops minimum
    assert_eq!(route.node_ids.len(), 5);
    assert_eq!(*route.node_ids.first().unwrap(), 0);
    assert_eq!(*route.node_ids.last().unwrap(), 8);
}

#[test]
fn test_astar_grid_shortest_path() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    let route = astar(&g, NodeId(0), NodeId(8), &profile).unwrap();
    assert_eq!(route.node_ids.len(), 5);
    assert_eq!(*route.node_ids.first().unwrap(), 0);
    assert_eq!(*route.node_ids.last().unwrap(), 8);
}

#[test]
fn test_dijkstra_and_astar_agree() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();

    let d_route = dijkstra(&g, NodeId(0), NodeId(8), &profile).unwrap();
    let a_route = astar(&g, NodeId(0), NodeId(8), &profile).unwrap();

    assert!((d_route.duration_s - a_route.duration_s).abs() < 0.01);
    assert!((d_route.distance_m - a_route.distance_m).abs() < 0.01);
}

#[test]
fn test_ch_gives_same_cost_as_dijkstra() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();

    let ch = ContractionHierarchy::build(&g, &profile);
    let d_route = dijkstra(&g, NodeId(0), NodeId(8), &profile).unwrap();
    let ch_route = ch.query(NodeId(0), NodeId(8)).unwrap();

    assert!((d_route.duration_s - ch_route.duration_s).abs() < 0.1);
}

#[test]
fn test_isochrone_reachability() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    // 1000m at 50 km/h = 72s per edge. Budget of 150s should reach 2-hop neighbors.
    let result = isochrone(&g, NodeId(4), 150.0, &profile, DEFAULT_CONCAVITY);

    assert!(result.nodes.len() >= 5);
    assert!(result.boundary.len() >= 3);
}

#[test]
fn test_isochrone_zero_budget() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    let result = isochrone(&g, NodeId(0), 0.0, &profile, DEFAULT_CONCAVITY);
    assert_eq!(result.nodes.len(), 1);
    assert_eq!(result.nodes[0].0, NodeId(0));
}

#[test]
fn test_linear_route_steps() {
    let g = linear_5();
    let profile = SpeedProfile::car();
    let route = dijkstra(&g, NodeId(0), NodeId(4), &profile).unwrap();

    assert_eq!(route.node_ids, vec![0, 1, 2, 3, 4]);
    assert_eq!(route.steps.len(), 5);
    assert_eq!(route.distance_m, 2000.0);
}

fn edges_along<'graph>(graph: &'graph Graph, path: &[u32]) -> Vec<&'graph Edge> {
    path.windows(2)
        .map(|hop| {
            graph
                .outgoing_edges(NodeId(hop[0]))
                .iter()
                .find(|edge| edge.to == NodeId(hop[1]))
                .unwrap()
        })
        .collect()
}

#[test]
fn test_route_keeps_the_last_turn_and_appends_a_zero_length_arrive_step() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    let route = route_from_edges(
        &g,
        &NodeId(0).into(),
        &NodeId(4).into(),
        &edges_along(&g, &[0, 1, 4]),
        &profile,
        120.0,
    );

    assert_eq!(route.steps.len(), 3);
    assert!(matches!(route.steps[0].maneuver, StepManeuver::Depart));
    assert!(matches!(route.steps[1].maneuver, StepManeuver::TurnLeft));
    assert_eq!(route.steps[1].distance_m, 1000.0);
    assert!(matches!(route.steps[2].maneuver, StepManeuver::Arrive));
    assert_eq!(route.steps[2].distance_m, 0.0);
    assert_eq!(route.steps[2].duration_s, 0.0);
    assert_eq!(route.distance_m, 2000.0);
}

#[test]
fn test_one_edge_route_departs_then_arrives_on_the_same_road() {
    let g = linear_5();
    let profile = SpeedProfile::car();
    let route = route_from_edges(
        &g,
        &NodeId(0).into(),
        &NodeId(1).into(),
        &edges_along(&g, &[0, 1]),
        &profile,
        30.0,
    );

    assert_eq!(route.steps.len(), 2);
    assert!(matches!(route.steps[0].maneuver, StepManeuver::Depart));
    assert!(matches!(route.steps[1].maneuver, StepManeuver::Arrive));
    assert_eq!(route.steps[1].name.as_deref(), Some("Road 1"));
}

#[test]
fn test_same_node_route_has_no_steps() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    let route = route_from_edges(&g, &NodeId(4).into(), &NodeId(4).into(), &[], &profile, 0.0);

    assert!(route.steps.is_empty());
}

#[test]
fn test_graph_serialization_roundtrip() {
    let g = grid_3x3();
    let bytes = g.to_bytes();
    let g2 = Graph::from_bytes(&bytes).unwrap();

    assert_eq!(g2.num_nodes(), g.num_nodes());
    assert_eq!(g2.num_edges(), g.num_edges());

    for i in 0..g.num_nodes() {
        let node = NodeId(i as u32);
        assert_eq!(g.outgoing_edges(node).len(), g2.outgoing_edges(node).len());
    }
}

#[test]
fn test_ch_serialization_roundtrip() {
    let g = linear_5();
    let profile = SpeedProfile::car();
    let ch = ContractionHierarchy::build(&g, &profile);

    let bytes = ch.to_bytes();
    let ch2 = ContractionHierarchy::from_bytes(&bytes).unwrap();

    let r1 = ch.query(NodeId(0), NodeId(4));
    let r2 = ch2.query(NodeId(0), NodeId(4));

    assert_eq!(r1.is_some(), r2.is_some());
    if let (Some(r1), Some(r2)) = (r1, r2) {
        assert!((r1.duration_s - r2.duration_s).abs() < 0.01);
    }
}

#[test]
fn a_graph_file_is_not_read_as_a_contraction_hierarchy() {
    let graph_bytes = linear_5().to_bytes();

    let error = ContractionHierarchy::from_bytes(&graph_bytes).unwrap_err();

    assert!(error.to_string().contains("itinera preprocess"), "{error}");
}

#[test]
fn version_3_and_4_files_are_refused_with_the_rebuild_command() {
    for version in [3, 4] {
        let graph_error =
            Graph::from_bytes(format!("itinera-graph-v{version}").as_bytes()).unwrap_err();
        let hierarchy_error =
            ContractionHierarchy::from_bytes(format!("itinera-ch-v{version}").as_bytes())
                .unwrap_err();

        assert!(
            graph_error.to_string().contains("itinera import"),
            "{graph_error}"
        );
        assert!(
            hierarchy_error.to_string().contains("itinera preprocess"),
            "{hierarchy_error}"
        );
    }
}

#[test]
fn test_nearest_node() {
    let g = grid_3x3();
    let nearest = g.nearest_node(Coord::new(48.0101, 2.0099)).unwrap();
    assert_eq!(nearest, NodeId(4));
}

#[test]
fn test_incoming_edges() {
    let g = grid_3x3();
    let incoming = g.incoming_edges(NodeId(4));
    assert_eq!(incoming.len(), 4);
}

#[test]
fn test_profiles_different_costs() {
    let g = grid_3x3();
    let car = SpeedProfile::car();
    let ped = SpeedProfile::pedestrian();

    let car_route = dijkstra(&g, NodeId(0), NodeId(8), &car).unwrap();
    let ped_route = dijkstra(&g, NodeId(0), NodeId(8), &ped).unwrap();

    assert!((car_route.distance_m - ped_route.distance_m).abs() < 0.01);
    assert!(ped_route.duration_s > car_route.duration_s);
}

#[test]
fn test_bicycle_avoids_motorway() {
    let nodes = vec![
        Node {
            id: NodeId(0),
            coord: Coord::new(0.0, 0.0),
            osm_id: 1,
        },
        Node {
            id: NodeId(1),
            coord: Coord::new(0.0, 1.0),
            osm_id: 2,
        },
        Node {
            id: NodeId(2),
            coord: Coord::new(1.0, 0.5),
            osm_id: 3,
        },
    ];
    let edges = vec![
        Edge {
            from: NodeId(0),
            to: NodeId(1),
            distance_m: 1000.0,
            duration_s: 30.0,
            way_id: 1,
            road_class: 1,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
        Edge {
            from: NodeId(0),
            to: NodeId(2),
            distance_m: 1200.0,
            duration_s: 60.0,
            way_id: 2,
            road_class: 7,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
        Edge {
            from: NodeId(2),
            to: NodeId(1),
            distance_m: 1200.0,
            duration_s: 60.0,
            way_id: 3,
            road_class: 7,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
    ];
    let g = Graph::build(nodes, edges);
    let bike = SpeedProfile::bicycle();

    let route = dijkstra(&g, NodeId(0), NodeId(1), &bike).unwrap();
    assert_eq!(route.node_ids, vec![0, 2, 1]);
}

#[test]
fn test_no_route_disconnected() {
    let nodes = vec![
        Node {
            id: NodeId(0),
            coord: Coord::new(0.0, 0.0),
            osm_id: 1,
        },
        Node {
            id: NodeId(1),
            coord: Coord::new(1.0, 1.0),
            osm_id: 2,
        },
    ];
    let g = Graph::build(nodes, Vec::new());
    let profile = SpeedProfile::car();

    assert!(dijkstra(&g, NodeId(0), NodeId(1), &profile).is_err());
}

#[test]
fn test_bearing_north() {
    let a = Coord::new(48.0, 2.0);
    let b = Coord::new(49.0, 2.0);
    let bearing = a.bearing_to(b);
    assert!(
        !(1.0..=359.0).contains(&bearing),
        "Expected ~0°, got {bearing}"
    );
}

#[test]
fn test_bearing_east() {
    let a = Coord::new(48.0, 2.0);
    let b = Coord::new(48.0, 3.0);
    let bearing = a.bearing_to(b);
    assert!((bearing - 90.0).abs() < 5.0, "Expected ~90°, got {bearing}");
}

#[test]
fn test_haversine_known_distance() {
    let paris = Coord::new(48.8566, 2.3522);
    let london = Coord::new(51.5074, -0.1278);
    let dist = paris.distance_to(london);
    assert!(dist > 330_000.0 && dist < 360_000.0, "Got {dist}m");
}

#[test]
fn test_speed_profile_from_name() {
    assert!(SpeedProfile::from_name("car").is_some());
    assert!(SpeedProfile::from_name("bike").is_some());
    assert!(SpeedProfile::from_name("foot").is_some());
    assert!(SpeedProfile::from_name("truck").is_some());
    assert!(SpeedProfile::from_name("helicopter").is_none());
}

fn banned_left_junction() -> Graph {
    let nodes = vec![
        Node {
            id: NodeId(0),
            coord: Coord::new(0.0, 0.0),
            osm_id: 1,
        },
        Node {
            id: NodeId(1),
            coord: Coord::new(0.0, 1.0),
            osm_id: 2,
        },
        Node {
            id: NodeId(2),
            coord: Coord::new(0.0, 2.0),
            osm_id: 3,
        },
        Node {
            id: NodeId(3),
            coord: Coord::new(1.0, 1.0),
            osm_id: 4,
        },
    ];
    let edges = vec![
        Edge {
            from: NodeId(0),
            to: NodeId(1),
            distance_m: 100.0,
            duration_s: 10.0,
            way_id: 1,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
        Edge {
            from: NodeId(1),
            to: NodeId(2),
            distance_m: 100.0,
            duration_s: 10.0,
            way_id: 2,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
        Edge {
            from: NodeId(0),
            to: NodeId(3),
            distance_m: 800.0,
            duration_s: 80.0,
            way_id: 3,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
        Edge {
            from: NodeId(3),
            to: NodeId(2),
            distance_m: 800.0,
            duration_s: 80.0,
            way_id: 4,
            road_class: 5,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        },
    ];
    let mut g = Graph::build(nodes, edges);
    g.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 1,
        to_way: 2,
        restriction_type: itinera_graph::turn::RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });
    g
}

#[test]
fn test_dijkstra_and_astar_avoid_banned_left_turn() {
    let g = banned_left_junction();
    let profile = SpeedProfile::car();

    let d_route = dijkstra(&g, NodeId(0), NodeId(2), &profile).unwrap();
    let a_route = astar(&g, NodeId(0), NodeId(2), &profile).unwrap();

    assert_eq!(d_route.node_ids, vec![0, 3, 2]);
    assert_eq!(a_route.node_ids, vec![0, 3, 2]);
    assert!(!d_route.node_ids.windows(2).any(|hop| hop == [1, 2]));
    assert!(!a_route.node_ids.windows(2).any(|hop| hop == [1, 2]));
}

#[test]
fn an_isochrone_reaches_a_street_behind_a_banned_turn_only_by_the_way_around() {
    let graph = banned_left_junction();
    let profile = SpeedProfile::car();
    let around = dijkstra(&graph, NodeId(0), NodeId(2), &profile).unwrap();
    let within = |max_seconds: f64| {
        isochrone(&graph, NodeId(0), max_seconds, &profile, DEFAULT_CONCAVITY).nodes
    };
    let reached = |nodes: &[(NodeId, f64)]| -> Vec<u32> { nodes.iter().map(|n| n.0.0).collect() };

    assert_eq!(reached(&within(around.duration_s - 1.0)), [0, 1, 3]);
    let all = within(around.duration_s);
    assert_eq!(reached(&all), [0, 1, 3, 2]);
    assert_eq!(all[3].1, around.duration_s);
}

#[test]
fn test_ch_route_uses_edge_lengths() {
    let g = linear_5();
    let profile = SpeedProfile::car();
    let ch = ContractionHierarchy::build(&g, &profile);
    let route = ch.query(NodeId(0), NodeId(4)).unwrap();

    assert!((route.distance_m - 2000.0).abs() < 1e-6);
    assert_eq!(route.steps.len(), 5);
}

#[test]
fn test_ch_same_node_query() {
    let g = grid_3x3();
    let profile = SpeedProfile::car();
    let ch = ContractionHierarchy::build(&g, &profile);
    let route = ch.query(NodeId(4), NodeId(4)).unwrap();
    assert_eq!(route.duration_s, 0.0);
    assert_eq!(route.node_ids, vec![4]);
}

#[test]
fn test_edge_weight_zero_speed() {
    let g = grid_3x3();
    let mut profile = SpeedProfile::car();
    profile.speeds_kmh[5] = 0.0;

    let edge = &g.outgoing_edges(NodeId(0))[0];
    let weight = g.edge_weight(edge, &profile);
    assert_eq!(weight, f64::INFINITY);
}

fn route_with_each_algorithm(
    graph: &Graph,
    from: impl Into<RoadPoint>,
    to: impl Into<RoadPoint>,
) -> [Route; 3] {
    let (from, to) = (from.into(), to.into());
    let profile = SpeedProfile::car();
    let hierarchy = ContractionHierarchy::build(graph, &profile);
    [
        dijkstra(graph, from.clone(), to.clone(), &profile).unwrap(),
        astar(graph, from.clone(), to.clone(), &profile).unwrap(),
        hierarchy.query(from, to).unwrap(),
    ]
}

fn imported(xml: &str) -> Graph {
    let mut importer = OsmImporter::new();
    importer.parse_xml(xml.as_bytes()).unwrap();
    importer.build_graph().unwrap().0
}

const BENT_ROADS: &str = r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="47.99" lon="2.01"/>
  <node id="3" lat="48.00" lon="2.01"/>
  <node id="4" lat="48.00" lon="2.02"/>
  <node id="5" lat="48.01" lon="2.02"/>
  <node id="6" lat="48.00" lon="2.03"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <tag k="highway" v="tertiary"/>
  </way>
  <way id="101">
    <nd ref="3"/>
    <nd ref="4"/>
    <tag k="highway" v="tertiary"/>
  </way>
  <way id="102">
    <nd ref="4"/>
    <nd ref="5"/>
    <nd ref="6"/>
    <tag k="highway" v="tertiary"/>
  </way>
</osm>"#;

#[test]
fn a_route_follows_the_bends_of_a_two_way_road_in_both_directions() {
    let graph = imported(BENT_ROADS);
    let eastward = vec![
        Coord::new(48.00, 2.00),
        Coord::new(47.99, 2.01),
        Coord::new(48.00, 2.01),
        Coord::new(48.00, 2.02),
        Coord::new(48.01, 2.02),
        Coord::new(48.00, 2.03),
    ];
    let westward: Vec<Coord> = eastward.iter().rev().copied().collect();

    for expected in [eastward, westward] {
        let from = graph.nearest_node(expected[0]).unwrap();
        let to = graph.nearest_node(expected[5]).unwrap();
        for route in route_with_each_algorithm(&graph, from, to) {
            assert_eq!(route.geometry, expected);

            let drawn_length: f64 = route
                .geometry
                .windows(2)
                .map(|pair| pair[0].distance_to(pair[1]))
                .sum();
            assert!((drawn_length - route.distance_m).abs() < 1e-6);

            // node to node every junction is straight on, the bends make each a right angle
            let maneuvers: Vec<String> = route
                .steps
                .iter()
                .map(|step| format!("{:?}", step.maneuver))
                .collect();
            assert_eq!(maneuvers, ["Depart", "TurnRight", "TurnLeft", "Arrive"]);
        }
    }
}

fn parallel_roads() -> Graph {
    let node = |id: u32, lon: f64| Node {
        id: NodeId(id),
        coord: Coord::new(48.0, lon),
        osm_id: i64::from(id) + 1,
    };
    let edge = |from: u32, to: u32, way_id: i64, road_class: u8, bend: Coord, name: &str| Edge {
        from: NodeId(from),
        to: NodeId(to),
        distance_m: 1000.0 + way_id as f64,
        duration_s: 0.0,
        way_id,
        road_class,
        driving_conditions: DrivingConditions::default(),
        oneway: true,
        runs_against_way: false,
        open_to: TravelModes::ALL,
        name: Some(name.to_string()),
        geometry: vec![bend],
    };
    Graph::build(
        vec![node(0, 2.00), node(1, 2.01), node(2, 2.02)],
        vec![
            edge(0, 1, 1, 7, Coord::new(48.001, 2.005), "Village Street"),
            edge(0, 1, 2, 3, Coord::new(47.999, 2.005), "Bypass"),
            edge(1, 2, 3, 5, Coord::new(48.001, 2.015), "Main Road"),
        ],
    )
}

fn assert_first_road(graph: &Graph, name: &str, distance_m: f64, bend: Coord) {
    for route in route_with_each_algorithm(graph, NodeId(0), NodeId(2)) {
        assert_eq!(route.steps[0].name.as_deref(), Some(name));
        assert_eq!(route.steps[0].distance_m, distance_m);
        assert_eq!(route.geometry[1], bend);
        assert_eq!(route.distance_m, distance_m + 1003.0);
        let step_seconds: f64 = route.steps.iter().map(|step| step.duration_s).sum();
        assert!((step_seconds - route.duration_s).abs() < 1e-6);
    }
}

#[test]
fn a_route_over_the_faster_of_two_parallel_roads_describes_that_road() {
    let graph = parallel_roads();

    assert_first_road(&graph, "Bypass", 1002.0, Coord::new(47.999, 2.005));
}

#[test]
fn a_turn_ban_after_the_faster_parallel_road_moves_the_whole_route_to_the_slower_one() {
    let mut graph = parallel_roads();
    graph.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 2,
        to_way: 3,
        restriction_type: itinera_graph::turn::RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });

    assert_first_road(&graph, "Village Street", 1001.0, Coord::new(48.001, 2.005));
}

#[test]
fn a_car_route_goes_around_a_private_road() {
    let graph = imported(
        r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.00" lon="2.01"/>
  <node id="3" lat="48.01" lon="2.005"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <tag k="highway" v="service"/>
    <tag k="access" v="private"/>
  </way>
  <way id="101">
    <nd ref="1"/>
    <nd ref="3"/>
    <nd ref="2"/>
    <tag k="highway" v="service"/>
  </way>
</osm>"#,
    );
    let [west, east, north] =
        [(48.00, 2.00), (48.00, 2.01), (48.01, 2.005)].map(|(lat, lon)| Coord::new(lat, lon));
    let from = graph.nearest_node(west).unwrap();
    let to = graph.nearest_node(east).unwrap();

    for route in route_with_each_algorithm(&graph, from, to) {
        assert_eq!(route.geometry, vec![west, north, east]);
    }
}

#[test]
fn walkers_go_both_ways_along_a_one_way_street_and_cars_do_not() {
    let graph = imported(
        r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.00" lon="2.01"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <tag k="highway" v="residential"/>
    <tag k="oneway" v="yes"/>
  </way>
</osm>"#,
    );
    let start = graph.nearest_node(Coord::new(48.00, 2.00)).unwrap();
    let end = graph.nearest_node(Coord::new(48.00, 2.01)).unwrap();

    for (profile, returns) in [
        (SpeedProfile::car(), false),
        (SpeedProfile::bicycle(), false),
        (SpeedProfile::pedestrian(), true),
    ] {
        let hierarchy = ContractionHierarchy::build(&graph, &profile);
        assert!(dijkstra(&graph, start, end, &profile).is_ok());
        assert!(hierarchy.query(start, end).is_some());
        assert_eq!(dijkstra(&graph, end, start, &profile).is_ok(), returns);
        assert_eq!(hierarchy.query(end, start).is_some(), returns);
    }
}

#[test]
fn a_footway_between_two_roads_is_a_short_cut_for_walkers_only() {
    // 100 m of footway between two roads that meet 1,000 m to the west
    let graph = imported(
        r#"<osm version="0.6">
  <node id="1" lat="0.0000" lon="0.000"/>
  <node id="2" lat="0.0000" lon="0.009"/>
  <node id="3" lat="0.0009" lon="0.009"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <tag k="highway" v="residential"/>
  </way>
  <way id="101">
    <nd ref="1"/>
    <nd ref="3"/>
    <tag k="highway" v="residential"/>
  </way>
  <way id="102">
    <nd ref="2"/>
    <nd ref="3"/>
    <tag k="highway" v="footway"/>
  </way>
</osm>"#,
    );
    let (from, to) = (snapped(&graph, 0.0, 0.009), snapped(&graph, 0.0009, 0.009));
    let metres = |profile: &SpeedProfile| {
        astar(&graph, from.clone(), to.clone(), profile)
            .unwrap()
            .distance_m
    };

    assert!((metres(&SpeedProfile::pedestrian()) - 100.0).abs() < 1.0);
    for profile in [SpeedProfile::car(), SpeedProfile::bicycle()] {
        assert!((metres(&profile) - 2_000.0).abs() < 20.0);
    }
}

#[test]
fn a_route_drives_straight_on_past_a_no_u_turn_along_the_same_way() {
    let graph = imported(
        r#"<osm version="0.6">
  <node id="1" lat="48.00" lon="2.00"/>
  <node id="2" lat="48.00" lon="2.01"/>
  <node id="3" lat="48.00" lon="2.02"/>
  <node id="4" lat="48.01" lon="2.01"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <tag k="highway" v="primary"/>
  </way>
  <way id="101">
    <nd ref="2"/>
    <nd ref="4"/>
    <tag k="highway" v="primary"/>
  </way>
  <relation id="1000">
    <member type="way" ref="100" role="from"/>
    <member type="node" ref="2" role="via"/>
    <member type="way" ref="100" role="to"/>
    <tag k="type" v="restriction"/>
    <tag k="restriction" v="no_u_turn"/>
  </relation>
</osm>"#,
    );
    let road = [2.00, 2.01, 2.02].map(|lon| Coord::new(48.00, lon));
    let from = graph.nearest_node(road[0]).unwrap();
    let to = graph.nearest_node(road[2]).unwrap();

    for route in route_with_each_algorithm(&graph, from, to) {
        assert_eq!(route.geometry, road);
    }
}

#[test]
fn a_hierarchy_matches_only_the_graph_it_was_built_from() {
    let graph = grid_3x3();
    let hierarchy = ContractionHierarchy::build(&graph, &SpeedProfile::car());
    let hierarchy = ContractionHierarchy::from_bytes(&hierarchy.to_bytes()).unwrap();
    assert!(hierarchy.was_built_from(&graph));

    let mut other_length = graph.clone();
    other_length.edges[0].distance_m += 1.0;
    assert!(!hierarchy.was_built_from(&other_length));

    let mut other_turns = graph.clone();
    other_turns.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 1,
        to_way: 2,
        restriction_type: itinera_graph::turn::RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });
    assert!(!hierarchy.was_built_from(&other_turns));

    assert!(!hierarchy.was_built_from(&linear_5()));
}

fn snapped(graph: &Graph, lat: f64, lon: f64) -> RoadPoint {
    graph
        .snap_within_coverage("point", Coord::new(lat, lon), &SpeedProfile::car())
        .unwrap()
}

fn assert_coords_match(actual: &[Coord], expected: &[Coord]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (actual, expected) in actual.iter().zip(expected) {
        assert!(
            actual.distance_to(*expected) < 0.5,
            "{actual:?} {expected:?}"
        );
    }
}

fn maneuvers(route: &Route) -> Vec<String> {
    route
        .steps
        .iter()
        .map(|step| format!("{:?}", step.maneuver))
        .collect()
}

#[test]
fn a_route_starts_and_ends_part_way_along_its_first_and_last_roads() {
    let graph = imported(BENT_ROADS);
    let along_the_road = [
        Coord::new(47.995, 2.005),
        Coord::new(47.99, 2.01),
        Coord::new(48.00, 2.01),
        Coord::new(48.00, 2.02),
        Coord::new(48.01, 2.02),
        Coord::new(48.005, 2.025),
    ];
    let source = snapped(&graph, 47.995, 2.005);
    let target = snapped(&graph, 48.005, 2.025);

    for route in route_with_each_algorithm(&graph, source, target) {
        assert_coords_match(&route.geometry, &along_the_road);
        assert_eq!(route.node_ids.len(), 2);
        let drawn_length: f64 = route
            .geometry
            .windows(2)
            .map(|ends| ends[0].distance_to(ends[1]))
            .sum();
        assert!((drawn_length - route.distance_m).abs() < 0.01);
        assert_eq!(
            maneuvers(&route),
            ["Depart", "TurnRight", "TurnLeft", "Arrive"]
        );
        let step_lengths: f64 = route.steps.iter().map(|step| step.distance_m).sum();
        assert!((step_lengths - route.distance_m).abs() < 1e-6);
    }
}

// every junction from 2 to 6 bends the road by 11 degrees, except the right turn at 4
const NAMED_THEN_UNNAMED_ROADS: &str = r#"<osm version="0.6">
  <node id="1" lat="0.000" lon="0.000"/>
  <node id="2" lat="0.000" lon="0.010"/>
  <node id="3" lat="0.002" lon="0.020"/>
  <node id="4" lat="0.002" lon="0.030"/>
  <node id="5" lat="-0.010" lon="0.030"/>
  <node id="6" lat="-0.020" lon="0.032"/>
  <node id="7" lat="-0.030" lon="0.032"/>
  <node id="8" lat="-0.010" lon="0.010"/>
  <node id="9" lat="-0.010" lon="0.040"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <nd ref="3"/>
    <tag k="highway" v="tertiary"/>
    <tag k="name" v="Main Street"/>
  </way>
  <way id="101">
    <nd ref="3"/>
    <nd ref="4"/>
    <tag k="highway" v="tertiary"/>
    <tag k="name" v="Main Street"/>
  </way>
  <way id="102">
    <nd ref="4"/>
    <nd ref="5"/>
    <nd ref="6"/>
    <tag k="highway" v="tertiary"/>
  </way>
  <way id="103">
    <nd ref="6"/>
    <nd ref="7"/>
    <tag k="highway" v="tertiary"/>
  </way>
  <way id="104">
    <nd ref="2"/>
    <nd ref="8"/>
    <tag k="highway" v="tertiary"/>
  </way>
  <way id="105">
    <nd ref="5"/>
    <nd ref="9"/>
    <tag k="highway" v="tertiary"/>
  </way>
</osm>"#;

#[test]
fn a_step_covers_one_road_until_a_real_turn_and_has_its_start() {
    let graph = imported(NAMED_THEN_UNNAMED_ROADS);
    let start = Coord::new(0.0, 0.005);
    let source = snapped(&graph, start.lat, start.lon);
    let target = graph.nearest_node(Coord::new(-0.03, 0.032)).unwrap();

    for route in route_with_each_algorithm(&graph, source, target) {
        assert_eq!(
            maneuvers(&route),
            ["Depart", "TurnRight", "TurnSlightRight", "Arrive"]
        );
        let names: Vec<Option<&str>> = route
            .steps
            .iter()
            .map(|step| step.name.as_deref())
            .collect();
        assert_eq!(names, [Some("Main Street"), None, None, None]);
        let locations: Vec<Coord> = route.steps.iter().map(|step| step.location).collect();
        assert_coords_match(
            &locations,
            &[
                start,
                Coord::new(0.002, 0.03),
                Coord::new(-0.02, 0.032),
                Coord::new(-0.03, 0.032),
            ],
        );
        let main_street_m = start.distance_to(Coord::new(0.0, 0.01))
            + Coord::new(0.0, 0.01).distance_to(Coord::new(0.002, 0.02))
            + Coord::new(0.002, 0.02).distance_to(Coord::new(0.002, 0.03));
        assert!((route.steps[0].distance_m - main_street_m).abs() < 0.01);
        let step_seconds: f64 = route.steps.iter().map(|step| step.duration_s).sum();
        assert!((step_seconds - route.duration_s).abs() < 1e-6);
    }
}

// a square block, 0 and 1 joined by a one-way road on its south side
const ONE_WAY_BLOCK: &str = r#"<osm version="0.6">
  <node id="1" lat="0.00" lon="0.00"/>
  <node id="2" lat="0.00" lon="0.01"/>
  <node id="3" lat="0.01" lon="0.01"/>
  <node id="4" lat="0.01" lon="0.00"/>
  <way id="100">
    <nd ref="1"/>
    <nd ref="2"/>
    <tag k="highway" v="tertiary"/>
    <tag k="oneway" v="yes"/>
  </way>
  <way id="101">
    <nd ref="2"/>
    <nd ref="3"/>
    <nd ref="4"/>
    <nd ref="1"/>
    <tag k="highway" v="tertiary"/>
  </way>
</osm>"#;

#[test]
fn a_target_behind_the_start_on_a_one_way_road_is_reached_around_the_block() {
    let graph = imported(ONE_WAY_BLOCK);
    let west = snapped(&graph, -0.001, 0.003);
    let east = snapped(&graph, -0.001, 0.007);

    for route in route_with_each_algorithm(&graph, west.clone(), east.clone()) {
        assert_coords_match(
            &route.geometry,
            &[Coord::new(0.0, 0.003), Coord::new(0.0, 0.007)],
        );
        assert_eq!(maneuvers(&route), ["Depart", "Arrive"]);
    }
    for route in route_with_each_algorithm(&graph, east, west) {
        assert_coords_match(
            &route.geometry,
            &[
                Coord::new(0.0, 0.007),
                Coord::new(0.0, 0.01),
                Coord::new(0.01, 0.01),
                Coord::new(0.01, 0.0),
                Coord::new(0.0, 0.0),
                Coord::new(0.0, 0.003),
            ],
        );
    }
}

#[test]
fn turn_bans_apply_between_a_partial_road_and_the_next_road() {
    // a ladder: 0-1-2 along the bottom, 3-4-5 along the top, rungs 0-3, 1-4 and 2-5
    let node = |id: u32, lat: f64, lon: f64| Node {
        id: NodeId(id),
        coord: Coord::new(lat, lon),
        osm_id: i64::from(id) + 1,
    };
    let nodes = vec![
        node(0, 0.00, 0.00),
        node(1, 0.00, 0.01),
        node(2, 0.00, 0.02),
        node(3, 0.01, 0.00),
        node(4, 0.01, 0.01),
        node(5, 0.01, 0.02),
    ];
    let edges = [
        (0, 1, 1),
        (1, 2, 2),
        (3, 4, 3),
        (4, 5, 4),
        (0, 3, 5),
        (1, 4, 6),
        (2, 5, 7),
    ]
    .into_iter()
    .flat_map(|(from, to, way_id)| [(from, to, way_id, false), (to, from, way_id, true)])
    .map(|(from, to, way_id, runs_against_way)| Edge {
        from: NodeId(from),
        to: NodeId(to),
        distance_m: nodes[from as usize]
            .coord
            .distance_to(nodes[to as usize].coord),
        duration_s: 0.0,
        way_id,
        road_class: 5,
        driving_conditions: DrivingConditions::default(),
        oneway: false,
        runs_against_way,
        open_to: TravelModes::ALL,
        name: None,
        geometry: Vec::new(),
    })
    .collect();
    let mut graph = Graph::build(nodes, edges);
    let source = snapped(&graph, -0.001, 0.008);
    let target = snapped(&graph, -0.001, 0.012);
    for route in route_with_each_algorithm(&graph, source.clone(), target.clone()) {
        assert_eq!(route.node_ids, [1]);
    }

    graph.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 1,
        to_way: 2,
        restriction_type: itinera_graph::turn::RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });

    // way 6 to way 2 is still allowed, so the route turns around at node 4
    for route in route_with_each_algorithm(&graph, source.clone(), target.clone()) {
        assert_eq!(route.node_ids, [1, 4, 1]);
    }

    graph.add_restriction(TurnRestriction {
        via_node: NodeId(1),
        from_way: 6,
        to_way: 2,
        restriction_type: itinera_graph::turn::RestrictionType::No,
        is_straight_on: false,
        applies_to: TravelModes::ALL,
    });

    for route in route_with_each_algorithm(&graph, source, target) {
        assert_eq!(route.node_ids, [1, 4, 5, 2]);
    }
}

#[test]
fn an_isochrone_from_the_middle_of_a_road_has_partial_travel_times_and_covers_its_start() {
    let graph = imported(ONE_WAY_BLOCK);
    let profile = SpeedProfile::car();
    let source = snapped(&graph, -0.001, 0.007);
    let start = graph.road_point_coord(&source);
    let corner = graph.nearest_node(Coord::new(0.0, 0.01)).unwrap();
    // tertiary roads are 50 km/h
    let seconds_to_corner = start.distance_to(Coord::new(0.0, 0.01)) * 3.6 / 50.0;

    let reached = isochrone(
        &graph,
        source.clone(),
        seconds_to_corner + 1.0,
        &profile,
        2.0,
    );
    assert_eq!(reached.nodes.len(), 1);
    assert_eq!(reached.nodes[0].0, corner);
    assert!((reached.nodes[0].1 - seconds_to_corner).abs() < 1e-6);
    assert!(reached.boundary.contains(&start));

    let too_short = isochrone(&graph, source, seconds_to_corner - 1.0, &profile, 2.0);
    assert!(too_short.nodes.is_empty());
    assert_eq!(too_short.boundary, [start]);
}
