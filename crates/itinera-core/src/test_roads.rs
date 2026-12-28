use itinera_graph::{Coord, DrivingConditions, Edge, Graph, Node, NodeId, TravelModes};

#[derive(Clone, Copy)]
pub struct TestRoad {
    pub from: u32,
    pub to: u32,
    pub distance_m: f64,
    pub is_one_way: bool,
    pub road_class: u8,
}

impl TestRoad {
    const TERTIARY: u8 = 5;
    pub const FOOTWAY: u8 = 10;

    pub fn new(from: u32, to: u32, distance_m: f64) -> Self {
        Self {
            from,
            to,
            distance_m,
            is_one_way: false,
            road_class: Self::TERTIARY,
        }
    }

    pub fn one_way(from: u32, to: u32, distance_m: f64) -> Self {
        Self {
            is_one_way: true,
            ..Self::new(from, to, distance_m)
        }
    }
}

pub fn graph_of(roads: &[TestRoad]) -> Graph {
    let node_count = roads
        .iter()
        .map(|road| road.from.max(road.to) + 1)
        .max()
        .unwrap_or(0);
    let nodes = (0..node_count)
        .map(|id| Node {
            id: NodeId(id),
            coord: Coord::new(0.0, f64::from(id) * 0.01),
            osm_id: i64::from(id),
        })
        .collect();
    let edges = roads
        .iter()
        .zip(1..)
        .flat_map(|(road, way_id)| {
            let edge = |from: u32, to: u32, runs_against_way: bool| Edge {
                from: NodeId(from),
                to: NodeId(to),
                distance_m: road.distance_m,
                duration_s: 0.0,
                way_id,
                road_class: road.road_class,
                driving_conditions: DrivingConditions::default(),
                oneway: road.is_one_way,
                runs_against_way,
                open_to: TravelModes::ALL,
                name: None,
                geometry: Vec::new(),
            };
            let back = (!road.is_one_way).then(|| edge(road.to, road.from, true));
            std::iter::once(edge(road.from, road.to, false)).chain(back)
        })
        .collect();
    Graph::build(nodes, edges)
}
