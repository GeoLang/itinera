use std::collections::BTreeMap;
use std::sync::OnceLock;

use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{AABB, RTree};
use serde::{Deserialize, Serialize};

use crate::turn::RestrictionType;
use crate::{
    BoundingBox, Coord, DirectedWay, EARTH_RADIUS_M, Edge, EdgePosition, Node, NodeId, RoadPoint,
    SavedFile, SavedFileError, SegmentPoint, SpeedProfile, TravelMode, TurnRestriction,
};

type IndexedPoint = GeomWithData<[f64; 3], u32>;
type IndexedEdge = GeomWithData<Rectangle<[f64; 3]>, u32>;

struct ClosestOnEdge {
    edge_index: usize,
    distance_m: f64,
    segment: usize,
    point: SegmentPoint,
}

pub struct OpenRoad {
    pub edge_index: usize,
    pub other_direction: Option<usize>,
}

const GRAPH_FILE: SavedFile = SavedFile {
    magic: "itinera-graph-v7",
    rebuild_command: "itinera import",
};

fn empty_network() -> String {
    "the loaded road network is empty".to_string()
}

fn on_unit_sphere(coord: Coord) -> [f64; 3] {
    let (lat, lon) = (coord.lat.to_radians(), coord.lon.to_radians());
    [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()]
}

/// Compressed Sparse Row (CSR) graph for fast adjacency traversal.
///
/// Edges are stored sorted by source node. `offsets[i]` gives the starting index
/// in the `edges` array for node `i`. Node `i`'s outgoing edges are
/// `edges[offsets[i]..offsets[i+1]]`.
///
/// Also maintains a reverse CSR for efficient incoming-edge traversal
/// (used by bidirectional CH queries).
#[derive(Debug, Serialize, Deserialize)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// CSR offset array: `offsets[i]` is the start index of node i's outgoing edges.
    /// Length = nodes.len() + 1.
    pub offsets: Vec<u32>,
    /// Reverse edge indices (sorted by target node).
    pub rev_edge_indices: Vec<u32>,
    /// Reverse CSR offset array: `rev_offsets[i]` is the start index of node i's
    /// incoming edges in `rev_edge_indices`. Length = nodes.len() + 1.
    pub rev_offsets: Vec<u32>,
    pub restrictions: BTreeMap<NodeId, Vec<TurnRestriction>>,
    pub declared_bounds: Option<BoundingBox>,
    /// Spatial index for `nearest_node`. Built once; skipped in serde.
    #[serde(skip)]
    rtree: OnceLock<RTree<IndexedPoint>>,
    #[serde(skip)]
    edge_rtree: OnceLock<RTree<IndexedEdge>>,
    #[serde(skip)]
    node_coverage: OnceLock<Option<BoundingBox>>,
}

impl Clone for Graph {
    fn clone(&self) -> Self {
        Self {
            nodes: self.nodes.clone(),
            edges: self.edges.clone(),
            offsets: self.offsets.clone(),
            rev_edge_indices: self.rev_edge_indices.clone(),
            rev_offsets: self.rev_offsets.clone(),
            restrictions: self.restrictions.clone(),
            declared_bounds: self.declared_bounds,
            rtree: OnceLock::new(),
            edge_rtree: OnceLock::new(),
            node_coverage: OnceLock::new(),
        }
    }
}

impl Graph {
    /// Build a graph from a set of nodes and edges.
    /// Edges must be provided with correct from/to NodeIds.
    #[must_use]
    pub fn build(mut nodes: Vec<Node>, mut edges: Vec<Edge>) -> Self {
        let n = nodes.len();
        // Sort nodes by id
        nodes.sort_by_key(|node| node.id);

        // Sort edges by source node
        edges.sort_by_key(|e| e.from);

        // Build CSR offsets
        let mut offsets = vec![0u32; n + 1];
        for edge in &edges {
            let src = edge.from.0 as usize;
            if src < n {
                offsets[src + 1] += 1;
            }
        }
        // Prefix sum
        for i in 1..=n {
            offsets[i] += offsets[i - 1];
        }

        // Build reverse CSR
        let mut rev_offsets = vec![0u32; n + 1];
        for edge in &edges {
            let tgt = edge.to.0 as usize;
            if tgt < n {
                rev_offsets[tgt + 1] += 1;
            }
        }
        for i in 1..=n {
            rev_offsets[i] += rev_offsets[i - 1];
        }

        // Build reverse edge index array (indices into `edges` sorted by target)
        let mut rev_edge_indices = vec![0u32; edges.len()];
        let mut rev_pos = rev_offsets.clone();
        for (idx, edge) in edges.iter().enumerate() {
            let tgt = edge.to.0 as usize;
            if tgt < n {
                let pos = rev_pos[tgt] as usize;
                rev_edge_indices[pos] = idx as u32;
                rev_pos[tgt] += 1;
            }
        }

        let graph = Self {
            nodes,
            edges,
            offsets,
            rev_edge_indices,
            rev_offsets,
            restrictions: BTreeMap::new(),
            declared_bounds: None,
            rtree: OnceLock::new(),
            edge_rtree: OnceLock::new(),
            node_coverage: OnceLock::new(),
        };
        let _ = graph.spatial_index();
        let _ = graph.coverage();
        graph
    }

    /// Number of nodes.
    #[must_use]
    pub fn num_nodes(&self) -> usize {
        self.nodes.len()
    }

    /// Number of edges.
    #[must_use]
    pub fn num_edges(&self) -> usize {
        self.edges.len()
    }

    /// Get outgoing edges for a node.
    #[must_use]
    pub fn outgoing_edges(&self, node: NodeId) -> &[Edge] {
        let idx = node.0 as usize;
        if idx >= self.nodes.len() {
            return &[];
        }
        let start = self.offsets[idx] as usize;
        let end = self.offsets[idx + 1] as usize;
        &self.edges[start..end]
    }

    /// Get incoming edges for a node (via reverse CSR).
    pub fn incoming_edges(&self, node: NodeId) -> Vec<&Edge> {
        let idx = node.0 as usize;
        if idx >= self.nodes.len() {
            return Vec::new();
        }
        let start = self.rev_offsets[idx] as usize;
        let end = self.rev_offsets[idx + 1] as usize;
        self.rev_edge_indices[start..end]
            .iter()
            .map(|&ei| &self.edges[ei as usize])
            .collect()
    }

    /// Get the coordinate of a node.
    #[must_use]
    pub fn node_coord(&self, node: NodeId) -> Option<Coord> {
        let idx = node.0 as usize;
        self.nodes.get(idx).map(|n| n.coord)
    }

    /// Find nearest node to a coordinate using R-tree spatial index.
    #[must_use]
    pub fn nearest_node(&self, coord: Coord) -> Option<NodeId> {
        self.spatial_index()
            .nearest_neighbor(on_unit_sphere(coord))
            .map(|p| NodeId(p.data))
    }

    #[must_use]
    pub fn coverage(&self) -> Option<BoundingBox> {
        if self.declared_bounds.is_some() {
            return self.declared_bounds;
        }
        *self.node_coverage.get_or_init(|| {
            let extent = BoundingBox::enclosing(self.nodes.iter().map(|n| n.coord))?;
            // a point within one edge of the outermost node can still sit on a road of this network
            let longest_edge_m = self
                .edges
                .iter()
                .map(|e| e.distance_m)
                .fold(0.0_f64, f64::max);
            Some(extent.grown_by(longest_edge_m))
        })
    }

    pub fn snap_within_coverage(
        &self,
        label: &str,
        coord: Coord,
        profile: &SpeedProfile,
    ) -> Result<RoadPoint, String> {
        self.snap_to_edges(label, coord, profile, |_| true)
    }

    pub fn snap_to_edges(
        &self,
        label: &str,
        coord: Coord,
        profile: &SpeedProfile,
        is_wanted: impl Fn(usize) -> bool,
    ) -> Result<RoadPoint, String> {
        let coverage = self.coverage().ok_or_else(empty_network)?;
        if !coverage.contains(coord) {
            return Err(format!(
                "{label} {:.3}, {:.3} is outside the loaded road network (lon {:.2} to {:.2}, lat {:.2} to {:.2})",
                coord.lat,
                coord.lon,
                coverage.min_lon,
                coverage.max_lon,
                coverage.min_lat,
                coverage.max_lat
            ));
        }
        let closest = self
            .closest_open_edge(coord, profile, is_wanted)
            .ok_or_else(|| {
                format!(
                    "the loaded road network has no road open to the {:?} profile",
                    profile.mode
                )
            })?;
        Ok(self.road_point(&closest, profile))
    }

    #[must_use]
    pub fn road_point_coord(&self, point: &RoadPoint) -> Coord {
        match point {
            RoadPoint::Junction(node) => self.nodes[node.0 as usize].coord,
            RoadPoint::AlongRoad { coord, .. } => *coord,
        }
    }

    fn is_open_to(&self, edge: &Edge, profile: &SpeedProfile) -> bool {
        self.edge_weight(edge, profile) < f64::INFINITY
    }

    #[must_use]
    pub fn edge_line(&self, edge: &Edge) -> Vec<Coord> {
        let end_coord = |node: NodeId| self.nodes[node.0 as usize].coord;
        [
            &[end_coord(edge.from)],
            edge.geometry.as_slice(),
            &[end_coord(edge.to)],
        ]
        .concat()
    }

    fn closest_on_edge(&self, edge_index: usize, coord: Coord) -> ClosestOnEdge {
        self.edge_line(&self.edges[edge_index])
            .windows(2)
            .enumerate()
            .map(|(segment, ends)| {
                let point = coord.closest_on_segment(ends[0], ends[1]);
                ClosestOnEdge {
                    edge_index,
                    distance_m: coord.distance_to(point.coord),
                    segment,
                    point,
                }
            })
            .min_by(|left, right| left.distance_m.total_cmp(&right.distance_m))
            .expect("a line has two ends")
    }

    #[must_use]
    pub fn road_points_within(
        &self,
        coord: Coord,
        radius_m: f64,
        profile: &SpeedProfile,
    ) -> Vec<(RoadPoint, f64)> {
        let mut found: Vec<(RoadPoint, f64)> = Vec::new();
        for indexed in self
            .edge_index()
            .locate_within_distance(on_unit_sphere(coord), (radius_m / EARTH_RADIUS_M).powi(2))
        {
            let edge_index = indexed.data as usize;
            if !self.is_open_to(&self.edges[edge_index], profile) {
                continue;
            }
            let closest = self.closest_on_edge(edge_index, coord);
            if closest.distance_m > radius_m {
                continue;
            }
            let point = self.road_point(&closest, profile);
            let is_known = found.iter().any(|(known, _)| match (known, &point) {
                (RoadPoint::Junction(known), RoadPoint::Junction(node)) => known == node,
                (RoadPoint::AlongRoad { positions, .. }, RoadPoint::AlongRoad { .. }) => positions
                    .iter()
                    .any(|position| position.edge_index == edge_index),
                _ => false,
            });
            if !is_known {
                found.push((point, closest.distance_m));
            }
        }
        found.sort_by(|(_, left), (_, right)| left.total_cmp(right));
        found
    }

    fn closest_open_edge(
        &self,
        coord: Coord,
        profile: &SpeedProfile,
        is_wanted: impl Fn(usize) -> bool,
    ) -> Option<ClosestOnEdge> {
        let mut closest: Option<ClosestOnEdge> = None;
        for (indexed, squared_distance_to_box) in self
            .edge_index()
            .nearest_neighbor_iter_with_distance_2(on_unit_sphere(coord))
        {
            let distance_to_box_m = squared_distance_to_box.sqrt() * EARTH_RADIUS_M;
            if closest
                .as_ref()
                .is_some_and(|closest| closest.distance_m <= distance_to_box_m)
            {
                break;
            }
            let edge_index = indexed.data as usize;
            let edge = &self.edges[edge_index];
            if !is_wanted(edge_index) || !self.is_open_to(edge, profile) {
                continue;
            }
            let candidate = self.closest_on_edge(edge_index, coord);
            if closest
                .as_ref()
                .is_none_or(|closest| candidate.distance_m < closest.distance_m)
            {
                closest = Some(candidate);
            }
        }
        closest
    }

    fn other_direction(&self, edge_index: usize) -> Option<usize> {
        let edge = &self.edges[edge_index];
        let first_leaving = self.offsets[edge.to.0 as usize] as usize;
        self.outgoing_edges(edge.to)
            .iter()
            .zip(first_leaving..)
            .find(|&(other, other_index)| {
                other_index != edge_index
                    && other.to == edge.from
                    && other.way_id == edge.way_id
                    && other.geometry.iter().eq(edge.geometry.iter().rev())
            })
            .map(|(_, other_index)| other_index)
    }

    #[must_use]
    pub fn open_roads(&self, profile: &SpeedProfile) -> Vec<OpenRoad> {
        (0..self.edges.len())
            .filter(|&edge_index| self.is_open_to(&self.edges[edge_index], profile))
            .filter_map(|edge_index| {
                let other_direction = self
                    .other_direction(edge_index)
                    .filter(|&other| self.is_open_to(&self.edges[other], profile));
                let is_listed_by_the_other =
                    other_direction.is_some_and(|other| other < edge_index);
                (!is_listed_by_the_other).then_some(OpenRoad {
                    edge_index,
                    other_direction,
                })
            })
            .collect()
    }

    fn road_point(&self, closest: &ClosestOnEdge, profile: &SpeedProfile) -> RoadPoint {
        let edge = &self.edges[closest.edge_index];
        let bends_before = closest.segment;
        let SegmentPoint { coord, fraction } = closest.point;
        if bends_before == 0 && fraction == 0.0 {
            return RoadPoint::Junction(edge.from);
        }
        if bends_before == edge.geometry.len() && fraction == 1.0 {
            return RoadPoint::Junction(edge.to);
        }

        let line = self.edge_line(edge);
        let length_m = |line: &[Coord]| -> f64 {
            line.windows(2)
                .map(|ends| ends[0].distance_to(ends[1]))
                .sum()
        };
        let (line_before, line_after) = line.split_at(bends_before + 1);
        let before_m = length_m(line_before) + line_before[bends_before].distance_to(coord);
        let after_m = coord.distance_to(line_after[0]) + length_m(line_after);
        let edge_fraction = before_m / (before_m + after_m);

        let other_direction = self
            .other_direction(closest.edge_index)
            .map(|other_index| (other_index, &self.edges[other_index]))
            .filter(|(_, other)| self.is_open_to(other, profile));

        let mut positions = vec![EdgePosition {
            edge_index: closest.edge_index,
            edge: edge.clone(),
            bends_before,
            fraction: edge_fraction,
        }];
        positions.extend(other_direction.map(|(edge_index, other)| EdgePosition {
            edge_index,
            edge: other.clone(),
            bends_before: edge.geometry.len() - bends_before,
            fraction: 1.0 - edge_fraction,
        }));
        RoadPoint::AlongRoad { coord, positions }
    }

    fn edge_index(&self) -> &RTree<IndexedEdge> {
        self.edge_rtree.get_or_init(|| {
            RTree::bulk_load(
                self.edges
                    .iter()
                    .zip(0..)
                    .map(|(edge, edge_index)| {
                        let line: Vec<[f64; 3]> = self
                            .edge_line(edge)
                            .into_iter()
                            .map(on_unit_sphere)
                            .collect();
                        let bounds = Rectangle::from_aabb(AABB::from_points(&line));
                        GeomWithData::new(bounds, edge_index)
                    })
                    .collect(),
            )
        })
    }

    fn spatial_index(&self) -> &RTree<IndexedPoint> {
        self.rtree.get_or_init(|| {
            RTree::bulk_load(
                self.nodes
                    .iter()
                    .map(|n| GeomWithData::new(on_unit_sphere(n.coord), n.id.0))
                    .collect(),
            )
        })
    }

    pub fn add_restriction(&mut self, restriction: TurnRestriction) {
        self.restrictions
            .entry(restriction.via_node)
            .or_default()
            .push(restriction);
    }

    #[must_use]
    pub fn way_if_turns_are_restricted(&self, node: NodeId, way: DirectedWay) -> DirectedWay {
        // searches visit a node once for each way they keep, so most nodes keep none
        if self.restrictions.contains_key(&node) {
            way
        } else {
            DirectedWay::NONE
        }
    }

    /// Whether `mode` may not turn from `from` onto `to` at `via`.
    ///
    /// `Only` restrictions ban every turn from their `from_way` except the named one.
    #[must_use]
    pub fn turn_is_banned(
        &self,
        via: NodeId,
        from: DirectedWay,
        to: DirectedWay,
        mode: TravelMode,
    ) -> bool {
        if from == DirectedWay::NONE || to == DirectedWay::NONE {
            return false;
        }
        let Some(restrictions) = self.restrictions.get(&via) else {
            return false;
        };

        let mut has_only = false;
        let mut only_allows = false;
        for restriction in restrictions {
            if !restriction.applies_after(from, mode) {
                continue;
            }
            let names_turn = restriction.names_turn(from, to);
            match restriction.restriction_type {
                RestrictionType::No if names_turn => return true,
                RestrictionType::No => {}
                RestrictionType::Only => {
                    has_only = true;
                    only_allows |= names_turn;
                }
            }
        }
        has_only && !only_allows
    }

    /// Calculate edge weight (travel time in seconds) given a speed profile.
    #[must_use]
    pub fn edge_weight(&self, edge: &Edge, profile: &SpeedProfile) -> f64 {
        if profile.speed_on(edge) <= 0.0 || !edge.open_to.contains(profile.mode) {
            return f64::INFINITY;
        }
        profile.seconds_along(edge)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        GRAPH_FILE.encode(self)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, SavedFileError> {
        GRAPH_FILE.decode(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DrivingConditions, TravelModes};

    fn sample_graph() -> Graph {
        let nodes = vec![
            Node {
                id: NodeId(0),
                coord: Coord::new(48.8566, 2.3522), // Paris
                osm_id: 1,
            },
            Node {
                id: NodeId(1),
                coord: Coord::new(48.8606, 2.3376), // Louvre
                osm_id: 2,
            },
            Node {
                id: NodeId(2),
                coord: Coord::new(48.8738, 2.2950), // Arc de Triomphe
                osm_id: 3,
            },
        ];

        let edges = vec![
            Edge {
                from: NodeId(0),
                to: NodeId(1),
                distance_m: 1200.0,
                duration_s: 72.0,
                way_id: 100,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Rue de Rivoli".to_string()),
                geometry: Vec::new(),
            },
            Edge {
                from: NodeId(1),
                to: NodeId(2),
                distance_m: 3500.0,
                duration_s: 210.0,
                way_id: 101,
                road_class: 3,
                driving_conditions: DrivingConditions::default(),
                oneway: false,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: Some("Avenue des Champs-Élysées".to_string()),
                geometry: Vec::new(),
            },
            Edge {
                from: NodeId(0),
                to: NodeId(2),
                distance_m: 5000.0,
                duration_s: 300.0,
                way_id: 102,
                road_class: 4,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: Vec::new(),
            },
        ];

        Graph::build(nodes, edges)
    }

    #[test]
    fn test_graph_structure() {
        let g = sample_graph();
        assert_eq!(g.num_nodes(), 3);
        assert_eq!(g.num_edges(), 3);
    }

    #[test]
    fn test_outgoing_edges() {
        let g = sample_graph();
        let edges = g.outgoing_edges(NodeId(0));
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].to, NodeId(1));
        assert_eq!(edges[1].to, NodeId(2));
    }

    #[test]
    fn test_nearest_node() {
        let g = sample_graph();
        // Closest to Paris center
        let nearest = g.nearest_node(Coord::new(48.857, 2.352)).unwrap();
        assert_eq!(nearest, NodeId(0));
    }

    #[test]
    fn test_nearest_node_builds_rtree_once() {
        let g = sample_graph();
        assert!(g.rtree.get().is_some());
        let first = g.nearest_node(Coord::new(48.857, 2.352)).unwrap();
        let second = g.nearest_node(Coord::new(48.861, 2.338)).unwrap();
        assert_eq!(first, NodeId(0));
        assert_eq!(second, NodeId(1));
        assert!(g.rtree.get().is_some());

        let restored = Graph::from_bytes(&g.to_bytes()).unwrap();
        assert!(restored.rtree.get().is_none());
        assert_eq!(
            restored.nearest_node(Coord::new(48.857, 2.352)).unwrap(),
            NodeId(0)
        );
        assert!(restored.rtree.get().is_some());

        let cloned = g.clone();
        assert!(cloned.rtree.get().is_none());
        assert_eq!(
            cloned.nearest_node(Coord::new(48.857, 2.352)).unwrap(),
            NodeId(0)
        );
        assert!(cloned.rtree.get().is_some());
    }

    #[test]
    fn test_turn_is_banned_no_and_only() {
        let mut g = sample_graph();
        g.add_restriction(crate::TurnRestriction {
            via_node: NodeId(1),
            from_way: 100,
            to_way: 101,
            restriction_type: RestrictionType::No,
            is_straight_on: false,
            applies_to: TravelModes::ALL,
        });
        g.add_restriction(crate::TurnRestriction {
            via_node: NodeId(0),
            from_way: 200,
            to_way: 201,
            restriction_type: RestrictionType::Only,
            is_straight_on: false,
            applies_to: TravelModes::ALL,
        });

        let along = |way_id: i64| DirectedWay::new(way_id, false);
        let is_banned = |via: u32, from: DirectedWay, to: DirectedWay| {
            g.turn_is_banned(NodeId(via), from, to, TravelMode::Car)
        };
        assert!(is_banned(1, along(100), along(101)));
        assert!(!is_banned(1, along(100), along(102)));
        assert!(!is_banned(1, DirectedWay::NONE, along(101)));
        assert!(!is_banned(1, along(100), DirectedWay::NONE));

        assert!(!is_banned(0, along(200), along(201)));
        assert!(is_banned(0, along(200), along(202)));
        assert!(!is_banned(0, DirectedWay::NONE, along(202)));
    }

    fn one_restriction(
        from_way: i64,
        to_way: i64,
        restriction_type: RestrictionType,
        is_straight_on: bool,
        applies_to: TravelModes,
    ) -> Graph {
        let mut graph = sample_graph();
        graph.add_restriction(TurnRestriction {
            via_node: NodeId(1),
            from_way,
            to_way,
            restriction_type,
            is_straight_on,
            applies_to,
        });
        graph
    }

    #[test]
    fn a_restriction_from_a_way_onto_itself_covers_one_of_turning_back_and_straight_on() {
        for way_id in [100, -100] {
            let along = DirectedWay::new(way_id, false);
            let against = DirectedWay::new(way_id, true);
            for (restriction_type, is_straight_on, turning_back_is_banned) in [
                (RestrictionType::No, false, true),
                (RestrictionType::No, true, false),
                (RestrictionType::Only, true, true),
                (RestrictionType::Only, false, false),
            ] {
                let graph = one_restriction(
                    way_id,
                    way_id,
                    restriction_type,
                    is_straight_on,
                    TravelModes::ALL,
                );
                let is_banned =
                    |from, to| graph.turn_is_banned(NodeId(1), from, to, TravelMode::Car);

                assert_eq!(is_banned(along, against), turning_back_is_banned);
                assert_eq!(is_banned(against, along), turning_back_is_banned);
                assert_eq!(is_banned(along, along), !turning_back_is_banned);
                assert_eq!(is_banned(against, against), !turning_back_is_banned);
            }
        }
    }

    #[test]
    fn a_restriction_bans_only_the_modes_it_applies_to() {
        let graph = one_restriction(
            100,
            101,
            RestrictionType::No,
            false,
            TravelModes::matching(|mode| mode == TravelMode::Truck),
        );
        let (from, to) = (DirectedWay::new(100, false), DirectedWay::new(101, false));

        assert!(graph.turn_is_banned(NodeId(1), from, to, TravelMode::Truck));
        assert!(!graph.turn_is_banned(NodeId(1), from, to, TravelMode::Car));
    }

    #[test]
    fn test_haversine() {
        let paris = Coord::new(48.8566, 2.3522);
        let louvre = Coord::new(48.8606, 2.3376);
        let dist = paris.distance_to(louvre);
        // Approximately 1.1 km
        assert!(dist > 1000.0 && dist < 1200.0);
    }

    #[test]
    fn test_edge_weight() {
        let g = sample_graph();
        let profile = SpeedProfile::car();
        let edge = &g.outgoing_edges(NodeId(0))[0];
        let weight = g.edge_weight(edge, &profile);
        // 1200m at 50 km/h = 1200 * 3.6 / 50 = 86.4 seconds
        assert!((weight - 86.4).abs() < 0.1);
    }

    #[test]
    fn a_speed_limit_sets_the_speed_of_cars_and_trucks_only() {
        let kilometre_s = |road_class, driving_conditions, profile: SpeedProfile| {
            let graph = sample_graph();
            let edge = Edge {
                distance_m: 1000.0,
                road_class,
                driving_conditions,
                ..graph.edges[0].clone()
            };
            graph.edge_weight(&edge, &profile).round()
        };
        let limit = |speed_limit_kmh| DrivingConditions {
            speed_limit_kmh: Some(speed_limit_kmh),
            ..DrivingConditions::default()
        };
        let ramp = DrivingConditions {
            is_ramp: true,
            ..DrivingConditions::default()
        };

        // 34, 85 and 55 km/h
        assert_eq!(kilometre_s(5, limit(40.0), SpeedProfile::car()), 106.0);
        assert_eq!(kilometre_s(1, limit(100.0), SpeedProfile::car()), 42.0);
        assert_eq!(kilometre_s(1, ramp, SpeedProfile::car()), 65.0);
        // trucks stay at 90 km/h
        assert_eq!(kilometre_s(1, limit(130.0), SpeedProfile::truck()), 40.0);
        assert_eq!(kilometre_s(5, limit(10.0), SpeedProfile::bicycle()), 200.0);
    }

    #[test]
    fn signals_and_intersections_delay_only_vehicles_that_reach_them() {
        let mut graph = bent_road(&[false]);
        graph.edges[0].driving_conditions = DrivingConditions {
            signals_and_stop_signs: 2,
            ends_at_intersection: true,
            ..DrivingConditions::default()
        };
        let car = SpeedProfile::car();
        let weight = |edge: &Edge, profile: &SpeedProfile| graph.edge_weight(edge, profile);
        let start = snapped(&graph, 48.001, 2.02);
        let end = snapped(&graph, 48.001, 2.03);

        // 1000 m at 50 km/h is 72 s, two signals are 6 s and the intersection 3.5 s
        assert!((weight(&graph.edges[0], &car) - (4.0 * 72.0 + 9.5)).abs() < 0.01);
        assert!((weight(&start.departing_edges()[0], &car) - (2.0 * 72.0 + 9.5)).abs() < 0.01);
        assert!((weight(&start.arriving_edges()[0], &car) - 2.0 * 72.0).abs() < 0.01);
        assert!((weight(&start.direct_edge_to(&end).unwrap(), &car) - 72.0).abs() < 0.01);
        // 4000 m at 5 km/h
        assert!((weight(&graph.edges[0], &SpeedProfile::pedestrian()) - 2880.0).abs() < 0.01);
    }

    #[test]
    fn a_graph_bin_from_before_speed_limits_is_refused_with_the_rebuild_command() {
        let mut bytes = sample_graph().to_bytes();
        bytes[.."itinera-graph-v5".len()].copy_from_slice(b"itinera-graph-v5");

        let error = Graph::from_bytes(&bytes).unwrap_err();

        assert!(matches!(error, SavedFileError::UnknownFormat { .. }));
        assert!(error.to_string().contains("itinera import"), "{error}");
    }

    #[test]
    fn coverage_grows_the_node_extent_by_the_longest_edge() {
        let graph = sample_graph();
        let extent = BoundingBox::enclosing(graph.nodes.iter().map(|n| n.coord)).unwrap();

        let coverage = graph.coverage().unwrap();

        // 5000.0 is the longest edge in sample_graph
        assert_eq!(coverage, extent.grown_by(5000.0));
        assert!(!extent.contains(Coord::new(48.8900, 2.3000)));
        assert!(coverage.contains(Coord::new(48.8900, 2.3000)));
    }

    #[test]
    fn a_declared_bounds_is_the_coverage_as_it_stands() {
        let mut graph = sample_graph();
        let declared = BoundingBox::from_corners(48.85, 2.29, 48.88, 2.36);
        graph.declared_bounds = Some(declared);

        assert_eq!(graph.coverage().unwrap(), declared);
    }

    #[test]
    fn snapping_outside_the_coverage_names_the_point_and_the_bounds() {
        let graph = sample_graph();

        let error = graph
            .snap_within_coverage("origin", Coord::new(43.647, -79.41), &SpeedProfile::car())
            .unwrap_err();

        assert_eq!(
            error,
            "origin 43.647, -79.410 is outside the loaded road network \
             (lon 2.23 to 2.42, lat 48.81 to 48.92)"
        );
    }

    #[test]
    fn snapping_past_the_end_of_every_road_returns_the_junction() {
        let graph = sample_graph();

        let point = graph
            .snap_within_coverage("origin", Coord::new(48.8560, 2.3530), &SpeedProfile::car())
            .unwrap();

        assert_eq!(point, RoadPoint::Junction(NodeId(0)));
    }

    // 0 to 1 along the parallel at 48 with one bend a quarter of the way
    fn bent_road(directions: &[bool]) -> Graph {
        let nodes = [(0, 2.00), (1, 2.04)]
            .map(|(id, lon)| Node {
                id: NodeId(id),
                coord: Coord::new(48.0, lon),
                osm_id: i64::from(id),
            })
            .to_vec();
        let edges = directions
            .iter()
            .map(|&runs_against_way| Edge {
                from: NodeId(u32::from(runs_against_way)),
                to: NodeId(u32::from(!runs_against_way)),
                distance_m: 4000.0,
                duration_s: 0.0,
                way_id: 1,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: directions.len() == 1,
                runs_against_way,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![Coord::new(48.0, 2.01)],
            })
            .collect();
        Graph::build(nodes, edges)
    }

    fn snapped(graph: &Graph, lat: f64, lon: f64) -> RoadPoint {
        graph
            .snap_within_coverage("origin", Coord::new(lat, lon), &SpeedProfile::car())
            .unwrap()
    }

    #[test]
    fn a_point_beside_a_long_road_snaps_to_the_road_and_splits_both_directions() {
        let graph = bent_road(&[false, true]);
        let bend = Coord::new(48.0, 2.01);

        let point = snapped(&graph, 48.001, 2.02);

        let coord = graph.road_point_coord(&point);
        assert!(coord.distance_to(Coord::new(48.0, 2.02)) < 1e-6);
        let mut departing = point.departing_edges();
        departing.sort_by_key(|edge| edge.to);
        let [back, ahead] = departing.as_slice() else {
            panic!("{departing:?}");
        };
        assert_eq!((back.to, ahead.to), (NodeId(0), NodeId(1)));
        assert!((back.distance_m - 2000.0).abs() < 0.01);
        assert!((ahead.distance_m - 2000.0).abs() < 0.01);
        assert_eq!(back.geometry, [coord, bend]);
        assert_eq!(ahead.geometry, [coord]);

        let mut arriving = point.arriving_edges();
        arriving.sort_by_key(|edge| edge.from);
        assert_eq!(arriving[0].geometry, [bend, coord]);
        assert_eq!(arriving[1].geometry, [coord]);
    }

    #[test]
    fn a_point_on_a_one_way_road_leaves_only_towards_its_end() {
        let graph = bent_road(&[false]);

        let point = snapped(&graph, 48.001, 2.02);

        let ends: Vec<NodeId> = point.departing_edges().iter().map(|edge| edge.to).collect();
        let starts: Vec<NodeId> = point
            .arriving_edges()
            .iter()
            .map(|edge| edge.from)
            .collect();
        assert_eq!(ends, [NodeId(1)]);
        assert_eq!(starts, [NodeId(0)]);
    }

    #[test]
    fn two_points_on_one_road_are_joined_directly_only_in_a_direction_it_allows() {
        let two_way = bent_road(&[false, true]);
        let one_way = bent_road(&[false]);
        let bend = Coord::new(48.0, 2.01);
        let joined = |graph: &Graph, from: f64, to: f64| {
            snapped(graph, 48.001, from).direct_edge_to(&snapped(graph, 48.001, to))
        };

        for (from, to) in [(2.005, 2.03), (2.03, 2.005)] {
            let edge = joined(&two_way, from, to).unwrap();
            assert!((edge.distance_m - 2500.0).abs() < 0.01);
            assert_eq!(edge.geometry.len(), 3);
            assert_eq!(edge.geometry[1], bend);
        }
        assert!(joined(&one_way, 2.005, 2.03).is_some());
        assert_eq!(joined(&one_way, 2.03, 2.005), None);
        assert_eq!(joined(&one_way, 2.02, 2.02).unwrap().distance_m, 0.0);
    }

    #[test]
    fn a_restored_graph_snaps_to_the_same_point_on_a_road() {
        let graph = bent_road(&[false, true]);

        let restored = Graph::from_bytes(&graph.to_bytes()).unwrap();

        assert_eq!(
            snapped(&restored, 48.001, 2.02),
            snapped(&graph, 48.001, 2.02)
        );
    }

    fn two_node_road(id: u32, lat: f64, lon: f64, road_class: u8) -> (Vec<Node>, Edge) {
        let nodes = [(id, lon), (id + 1, lon + 0.0001)]
            .map(|(id, lon)| Node {
                id: NodeId(id),
                coord: Coord::new(lat, lon),
                osm_id: i64::from(id),
            })
            .to_vec();
        let edge = Edge {
            from: NodeId(id),
            to: NodeId(id + 1),
            distance_m: 10.0,
            duration_s: 0.0,
            way_id: i64::from(id) + 1,
            road_class,
            driving_conditions: DrivingConditions::default(),
            oneway: true,
            runs_against_way: false,
            open_to: TravelModes::ALL,
            name: None,
            geometry: Vec::new(),
        };
        (nodes, edge)
    }

    #[test]
    fn snapping_picks_the_nearest_node_in_metres_at_high_latitude() {
        // at 60 degrees north, 0.00108 degrees of longitude is 60 m and 0.0009 of latitude is 100 m
        let (mut nodes, north) = two_node_road(0, 60.0009, 10.0, 7);
        let (east_nodes, east) = two_node_road(2, 60.0, 10.00108, 7);
        nodes.extend(east_nodes);
        let graph = Graph::build(nodes, vec![north, east]);
        let point = Coord::new(60.0, 10.0);

        assert_eq!(graph.nearest_node(point), Some(NodeId(2)));
        assert_eq!(
            graph.snap_within_coverage("origin", point, &SpeedProfile::car()),
            Ok(RoadPoint::Junction(NodeId(2)))
        );
    }

    #[test]
    fn snapping_skips_nodes_with_no_road_the_profile_may_use() {
        let (mut nodes, motorway) = two_node_road(0, 48.0, 2.0, 1);
        let (street_nodes, street) = two_node_road(2, 48.001, 2.0, 7);
        nodes.extend(street_nodes);
        let graph = Graph::build(nodes, vec![motorway.clone(), street]);
        let point = Coord::new(48.0, 2.0);
        let snap = |profile: SpeedProfile| graph.snap_within_coverage("origin", point, &profile);

        assert_eq!(
            snap(SpeedProfile::car()),
            Ok(RoadPoint::Junction(NodeId(0)))
        );
        assert_eq!(
            snap(SpeedProfile::pedestrian()),
            Ok(RoadPoint::Junction(NodeId(2)))
        );

        let (motorway_nodes, _) = two_node_road(0, 48.0, 2.0, 1);
        let motorway_only = Graph::build(motorway_nodes, vec![motorway]);
        assert_eq!(
            motorway_only.snap_within_coverage("origin", point, &SpeedProfile::pedestrian()),
            Err("the loaded road network has no road open to the Pedestrian profile".to_string())
        );
    }

    #[test]
    fn a_graph_bin_written_with_bincode_is_rejected_with_the_rebuild_command() {
        // bincode 1 writes an empty graph as u64 lengths, one u32 per offset array, a None byte
        let empty = 0u64.to_le_bytes().to_vec();
        let one_offset = [1u64.to_le_bytes().as_slice(), &0u32.to_le_bytes()].concat();
        let bincode_graph = [
            empty.clone(),
            empty.clone(),
            one_offset.clone(),
            empty.clone(),
            one_offset,
            empty,
            vec![0],
        ]
        .concat();

        let error = Graph::from_bytes(&bincode_graph).unwrap_err();

        assert!(
            matches!(error, SavedFileError::UnknownFormat { .. }),
            "{error}"
        );
        assert!(error.to_string().contains("itinera import"), "{error}");
    }

    #[test]
    fn a_truncated_graph_bin_is_reported_corrupt() {
        let bytes = sample_graph().to_bytes();

        let error = Graph::from_bytes(&bytes[..bytes.len() / 2]).unwrap_err();

        assert!(matches!(error, SavedFileError::Corrupt { .. }), "{error}");
    }
}
