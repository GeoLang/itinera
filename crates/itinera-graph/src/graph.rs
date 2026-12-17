use std::collections::BTreeMap;
use std::sync::OnceLock;

use rstar::{RTree, primitives::GeomWithData};
use serde::{Deserialize, Serialize};

use crate::turn::RestrictionType;
use crate::{
    BoundingBox, Coord, DirectedWay, Edge, Node, NodeId, SavedFile, SavedFileError, SpeedProfile,
    TravelMode, TurnRestriction,
};

type IndexedPoint = GeomWithData<[f64; 3], u32>;

const GRAPH_FILE: SavedFile = SavedFile {
    magic: "itinera-graph-v5",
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
            .nearest_neighbor(&on_unit_sphere(coord))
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
    ) -> Result<NodeId, String> {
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
        self.spatial_index()
            .nearest_neighbor_iter(&on_unit_sphere(coord))
            .map(|point| NodeId(point.data))
            .find(|&node| self.has_road_open_to(node, profile))
            .ok_or_else(|| {
                format!(
                    "the loaded road network has no road open to the {:?} profile",
                    profile.mode
                )
            })
    }

    fn has_road_open_to(&self, node: NodeId, profile: &SpeedProfile) -> bool {
        let is_open = |edge: &Edge| self.edge_weight(edge, profile) < f64::INFINITY;
        self.outgoing_edges(node).iter().any(is_open)
            || self.incoming_edges(node).into_iter().any(is_open)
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
        let speed = profile.speed_for_class(edge.road_class);
        if speed <= 0.0 || !edge.open_to.contains(profile.mode) {
            return f64::INFINITY;
        }
        // distance_m / (speed_kmh * 1000 / 3600) = distance_m * 3.6 / speed_kmh
        edge.distance_m * 3.6 / speed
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
    use crate::TravelModes;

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
    fn snapping_inside_the_coverage_returns_the_nearest_node() {
        let graph = sample_graph();

        let node = graph
            .snap_within_coverage("origin", Coord::new(48.8567, 2.3523), &SpeedProfile::car())
            .unwrap();

        assert_eq!(node, NodeId(0));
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
            Ok(NodeId(2))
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

        assert_eq!(snap(SpeedProfile::car()), Ok(NodeId(0)));
        assert_eq!(snap(SpeedProfile::pedestrian()), Ok(NodeId(2)));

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
