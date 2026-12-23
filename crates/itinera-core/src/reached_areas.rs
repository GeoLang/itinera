use std::collections::{BTreeMap, HashMap};

use geo::concave_hull::ConcaveHullOptions;
use geo::orient::Direction;
use geo::{Buffer, ConcaveHull, MapCoords, MultiPolygon, Orient, Polygon, unary_union};
use itinera_graph::{Coord, EARTH_RADIUS_M, Graph, NodeId, RoadPoint, SpeedProfile};

use crate::isochrone::{DEFAULT_CONCAVITY, nodes_within};
use crate::search_end::search_starts;

const AREA_MARGIN_M: f64 = 50.0;

pub struct TimedStart {
    pub road_point: RoadPoint,
    pub seconds_left: f64,
}

pub type Ring = Vec<Coord>;

pub struct ReachedAreas {
    pub node_count: usize,
    pub polygons: Vec<Vec<Ring>>,
}

#[must_use]
pub fn reached_areas(graph: &Graph, starts: &[TimedStart], profile: &SpeedProfile) -> ReachedAreas {
    let starts: Vec<&TimedStart> = starts
        .iter()
        .filter(|start| start.seconds_left >= 0.0)
        .collect();
    let longest_s = starts
        .iter()
        .map(|start| start.seconds_left)
        .fold(0.0, f64::max);
    // a start with less time left begins the search later, so that all of it ends at one limit
    let first_junctions: Vec<(usize, NodeId, f64)> = starts
        .iter()
        .enumerate()
        .flat_map(|(start_index, start)| {
            search_starts(graph, &start.road_point, profile)
                .into_iter()
                .map(move |end| {
                    let reached_s = longest_s - start.seconds_left + end.cost;
                    (start_index, end.node, reached_s)
                })
        })
        .filter(|&(_, _, reached_s)| reached_s <= longest_s)
        .collect();
    let nodes = nodes_within(
        graph,
        first_junctions
            .iter()
            .map(|&(_, node, reached_s)| (node, reached_s)),
        longest_s,
        profile,
    );

    let index_of_node: HashMap<NodeId, usize> = nodes
        .iter()
        .enumerate()
        .map(|(index, &(node, _))| (node, index))
        .collect();
    let mut parts = Parts::separate(nodes.len() + starts.len());
    for (index, &(node, reached_s)) in nodes.iter().enumerate() {
        for edge in graph.outgoing_edges(node) {
            if reached_s + graph.edge_weight(edge, profile) <= longest_s {
                parts.join(index, index_of_node[&edge.to]);
            }
        }
    }
    for (start_index, node, _) in first_junctions {
        parts.join(nodes.len() + start_index, index_of_node[&node]);
    }

    let mut points_in_part: BTreeMap<usize, Vec<Coord>> = BTreeMap::new();
    let node_coords = nodes
        .iter()
        .map(|&(node, _)| graph.nodes[node.0 as usize].coord);
    let start_coords = starts
        .iter()
        .map(|start| graph.road_point_coord(&start.road_point));
    for (index, coord) in node_coords.chain(start_coords).enumerate() {
        points_in_part
            .entry(parts.part_of(index))
            .or_default()
            .push(coord);
    }
    let around_parts: Vec<MultiPolygon> = points_in_part
        .into_values()
        .map(|points| area_around(&points))
        .collect();
    ReachedAreas {
        node_count: nodes.len(),
        polygons: unary_union(&around_parts)
            .into_iter()
            .map(|polygon| polygon_rings(&polygon))
            .collect(),
    }
}

struct Parts {
    joined_to: Vec<usize>,
}

impl Parts {
    fn separate(count: usize) -> Self {
        Self {
            joined_to: (0..count).collect(),
        }
    }

    fn part_of(&mut self, mut index: usize) -> usize {
        while self.joined_to[index] != index {
            self.joined_to[index] = self.joined_to[self.joined_to[index]];
            index = self.joined_to[index];
        }
        index
    }

    fn join(&mut self, first: usize, second: usize) {
        let (first, second) = (self.part_of(first), self.part_of(second));
        self.joined_to[first.max(second)] = first.min(second);
    }
}

fn area_around(points: &[Coord]) -> MultiPolygon {
    let centre = points[0];
    let metres_per_degree = EARTH_RADIUS_M.to_radians();
    let metres_per_degree_east = metres_per_degree * centre.lat.to_radians().cos();
    // geo gives no area around two points a nanometre apart, which a stop snapped to a junction makes
    let to_centimetre = |metres: f64| (metres * 100.0).round() / 100.0;
    let mut in_metres: Vec<geo::Coord> = points
        .iter()
        .map(|point| geo::Coord {
            x: to_centimetre((point.lon - centre.lon) * metres_per_degree_east),
            y: to_centimetre((point.lat - centre.lat) * metres_per_degree),
        })
        .collect();
    in_metres.sort_by(|left, right| left.x.total_cmp(&right.x).then(left.y.total_cmp(&right.y)));
    in_metres.dedup();

    let hull = in_metres
        .concave_hull_with_options(ConcaveHullOptions {
            concavity: DEFAULT_CONCAVITY,
            length_threshold: 0.0,
        })
        .orient(Direction::Default);
    // geo has no area to widen in the hull of points on one straight road, its ring is a line
    let margin = hull.exterior().buffer(AREA_MARGIN_M);
    unary_union(margin.iter().chain([&hull])).map_coords(|point| geo::Coord {
        x: centre.lon + point.x / metres_per_degree_east,
        y: centre.lat + point.y / metres_per_degree,
    })
}

fn polygon_rings(polygon: &Polygon) -> Vec<Ring> {
    std::iter::once(polygon.exterior())
        .chain(polygon.interiors())
        .map(|ring| {
            ring.coords()
                .map(|point| Coord::new(point.y, point.x))
                .collect()
        })
        .collect()
}
