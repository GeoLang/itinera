use std::process::{Command, Output};

use itinera_graph::{Coord, DrivingConditions, Edge, Graph, Node, NodeId, TravelModes};

fn isochrone(graph_file: &[u8]) -> Output {
    let directory = tempfile::tempdir().unwrap();
    let graph_path = directory.path().join("graph.bin");
    std::fs::write(&graph_path, graph_file).unwrap();
    Command::new(env!("CARGO_BIN_EXE_itinera"))
        .args(["isochrone", "--center", "0,0", "--max-seconds", "600"])
        .arg("--graph")
        .arg(&graph_path)
        .output()
        .unwrap()
}

fn one_road() -> Graph {
    let nodes = [0.0, 0.01]
        .into_iter()
        .zip(0..)
        .map(|(lon, id)| Node {
            id: NodeId(id),
            coord: Coord::new(0.0, lon),
            osm_id: i64::from(id),
        })
        .collect();
    let edges = [(0, 1), (1, 0)]
        .map(|(from, to)| Edge {
            from: NodeId(from),
            to: NodeId(to),
            distance_m: 1_112.0,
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
        .to_vec();
    Graph::build(nodes, edges)
}

#[test]
fn isochrone_prints_only_geojson_to_stdout() {
    let output = isochrone(&one_road().to_bytes());

    assert!(output.status.success());
    let feature: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(feature["type"], "Feature");
    assert_eq!(feature["properties"]["reachable_nodes"], 2);
    let summary = String::from_utf8(output.stderr).unwrap();
    assert!(summary.contains("Reachable nodes: 2"), "{summary}");
}

#[test]
fn an_import_without_roads_fails_and_writes_no_graph() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("empty.osm");
    let graph_path = directory.path().join("graph.bin");
    std::fs::write(&input, "<osm version='0.6'></osm>").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_itinera"))
        .arg("import")
        .arg("--input")
        .arg(&input)
        .arg("--output")
        .arg(&graph_path)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("no roads"), "{error}");
    assert!(!graph_path.exists());
}

#[test]
fn a_graph_in_an_old_format_is_refused_with_the_rebuild_command() {
    let output = isochrone(b"a graph from before the current format");

    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("rebuild it with `itinera import`"),
        "{error}"
    );
}
