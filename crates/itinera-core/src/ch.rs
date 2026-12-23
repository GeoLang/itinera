use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

use itinera_graph::{
    DirectedWay, DrivingConditions, Edge, Graph, NodeId, RoadPoint, SavedFile, SavedFileError,
    SpeedProfile, TravelMode, TravelModes,
};

use crate::route::{Route, route_from_edges};
use crate::search_end::{SearchEnd, cheapest_partial_edge, search_goals, search_starts};

const CH_FILE: SavedFile = SavedFile {
    magic: "itinera-ch-v7",
    rebuild_command: "itinera preprocess",
};

#[derive(Clone)]
struct Neighbour {
    node: NodeId,
    weight: f64,
    first_way: DirectedWay,
    last_way: DirectedWay,
}

struct TurnBans<'graph> {
    graph: &'graph Graph,
    mode: TravelMode,
    has_ban: Vec<bool>,
}

impl<'graph> TurnBans<'graph> {
    fn new(graph: &'graph Graph, mode: TravelMode) -> Self {
        let mut has_ban = vec![false; graph.num_nodes()];
        for restriction in graph.restrictions.values().flatten() {
            if restriction.applies_to.contains(mode) {
                has_ban[restriction.via_node.0 as usize] = true;
            }
        }
        Self {
            graph,
            mode,
            has_ban,
        }
    }

    fn has_ban_at(&self, node: NodeId) -> bool {
        self.has_ban[node.0 as usize]
    }

    fn is_banned(&self, via: NodeId, from: DirectedWay, to: DirectedWay) -> bool {
        self.has_ban_at(via) && self.graph.turn_is_banned(via, from, to, self.mode)
    }
}

/// Contraction Hierarchies for fast shortest-path queries.
///
/// Preprocessing contracts nodes in order of "importance", adding shortcut edges.
/// Queries then run a bidirectional Dijkstra on the augmented graph, only relaxing
/// edges going "upward" in the hierarchy.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ContractionHierarchy {
    /// The augmented graph with shortcut edges.
    pub graph: Graph,
    pub profile: SpeedProfile,
    pub node_levels: Vec<usize>,
    /// For each edge in the augmented graph, the middle node if it's a shortcut.
    pub shortcut_middle: Vec<Option<NodeId>>,
    /// First original way on this edge (or shortcut unpacking).
    shortcut_first_way: Vec<DirectedWay>,
    /// Last original way on this edge (or shortcut unpacking).
    shortcut_last_way: Vec<DirectedWay>,
}

#[derive(Debug, Clone)]
struct CHState {
    cost: f64,
    node: NodeId,
    way: DirectedWay,
}

impl PartialEq for CHState {
    fn eq(&self, other: &Self) -> bool {
        self.cost == other.cost
    }
}

impl Eq for CHState {}

impl PartialOrd for CHState {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CHState {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .partial_cmp(&self.cost)
            .unwrap_or(Ordering::Equal)
    }
}

fn node_levels(node_count: usize, contraction_order: &[usize]) -> Vec<usize> {
    let mut levels = vec![contraction_order.len(); node_count];
    for (level, &node_idx) in contraction_order.iter().enumerate() {
        levels[node_idx] = level;
    }
    levels
}

fn heap_from(ends: &[SearchEnd], dist: &mut [HashMap<DirectedWay, f64>]) -> BinaryHeap<CHState> {
    for end in ends {
        let cost = dist[end.node.0 as usize]
            .entry(end.way)
            .or_insert(f64::INFINITY);
        *cost = cost.min(end.cost);
    }
    ends.iter()
        .map(|end| CHState {
            cost: end.cost,
            node: end.node,
            way: end.way,
        })
        .collect()
}

impl ContractionHierarchy {
    pub fn to_bytes(&self) -> Vec<u8> {
        CH_FILE.encode(self)
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, SavedFileError> {
        CH_FILE.decode(data)
    }

    /// Build contraction hierarchy from a graph.
    ///
    /// Uses a simple node ordering based on edge-difference heuristic:
    /// priority = shortcuts_needed - edges_removed.
    pub fn build(graph: &Graph, profile: &SpeedProfile) -> Self {
        let n = graph.num_nodes();
        let mut nodes = graph.nodes.clone();
        let mut edges = graph.edges.clone();
        let mut contracted = vec![false; n];
        let mut contraction_order = Vec::with_capacity(n);
        let mut shortcut_middle: Vec<Option<NodeId>> = vec![None; edges.len()];
        let mut first_ways: Vec<DirectedWay> = edges.iter().map(Edge::directed_way).collect();
        let mut last_ways = first_ways.clone();

        let mut out_adj: Vec<Vec<Neighbour>> = vec![Vec::new(); n];
        let mut in_adj: Vec<Vec<Neighbour>> = vec![Vec::new(); n];

        for edge in edges.iter() {
            let weight = graph.edge_weight(edge, profile);
            if weight < f64::INFINITY {
                let way = edge.directed_way();
                out_adj[edge.from.0 as usize].push(Neighbour {
                    node: edge.to,
                    weight,
                    first_way: way,
                    last_way: way,
                });
                in_adj[edge.to.0 as usize].push(Neighbour {
                    node: edge.from,
                    weight,
                    first_way: way,
                    last_way: way,
                });
            }
        }

        // routes can loop back to a junction to get around a turn ban, contracting it drops the loop
        let turn_bans = TurnBans::new(graph, profile.mode);

        // Contract nodes in order of priority
        loop {
            let mut best_node = None;
            let mut best_priority = i64::MAX;

            for node_idx in 0..n {
                if contracted[node_idx] || turn_bans.has_ban_at(NodeId(node_idx as u32)) {
                    continue;
                }
                let shortcuts =
                    count_shortcuts_needed(node_idx, &out_adj, &in_adj, &contracted, &turn_bans);
                let in_degree = in_adj[node_idx]
                    .iter()
                    .filter(|nb| !contracted[nb.node.0 as usize])
                    .count() as i64;
                let out_degree = out_adj[node_idx]
                    .iter()
                    .filter(|nb| !contracted[nb.node.0 as usize])
                    .count() as i64;
                let priority = shortcuts - (in_degree + out_degree);

                if priority < best_priority {
                    best_priority = priority;
                    best_node = Some(node_idx);
                }
            }

            let Some(v) = best_node else { break };

            contracted[v] = true;
            contraction_order.push(v);

            let incoming: Vec<_> = in_adj[v]
                .iter()
                .filter(|nb| !contracted[nb.node.0 as usize])
                .cloned()
                .collect();
            let outgoing: Vec<_> = out_adj[v]
                .iter()
                .filter(|nb| !contracted[nb.node.0 as usize])
                .cloned()
                .collect();

            for uv in &incoming {
                for vw in &outgoing {
                    let shortcut_cost = uv.weight + vw.weight;

                    if needs_shortcut(uv, vw, v, &out_adj, &contracted, &turn_bans) {
                        let sc_distance = shortcut_cost * 50.0 / 3.6;
                        edges.push(Edge {
                            from: uv.node,
                            to: vw.node,
                            distance_m: sc_distance,
                            duration_s: shortcut_cost,
                            way_id: -1,
                            road_class: 0,
                            driving_conditions: DrivingConditions::default(),
                            oneway: true,
                            runs_against_way: false,
                            open_to: TravelModes::ALL,
                            name: None,
                            geometry: Vec::new(),
                        });
                        shortcut_middle.push(Some(NodeId(v as u32)));
                        first_ways.push(uv.first_way);
                        last_ways.push(vw.last_way);
                        out_adj[uv.node.0 as usize].push(Neighbour {
                            node: vw.node,
                            weight: shortcut_cost,
                            first_way: uv.first_way,
                            last_way: vw.last_way,
                        });
                        in_adj[vw.node.0 as usize].push(Neighbour {
                            node: uv.node,
                            weight: shortcut_cost,
                            first_way: uv.first_way,
                            last_way: vw.last_way,
                        });
                    }
                }
            }
        }

        // Keep shortcut metadata aligned after Graph::build sorts edges.
        let mut packed: Vec<(Edge, Option<NodeId>, DirectedWay, DirectedWay)> = edges
            .into_iter()
            .zip(shortcut_middle)
            .zip(first_ways)
            .zip(last_ways)
            .map(|(((e, m), f), l)| (e, m, f, l))
            .collect();
        packed.sort_by_key(|(e, _, _, _)| e.from);

        let mut sorted_edges = Vec::with_capacity(packed.len());
        let mut sorted_middle = Vec::with_capacity(packed.len());
        let mut sorted_first = Vec::with_capacity(packed.len());
        let mut sorted_last = Vec::with_capacity(packed.len());
        for (e, m, f, l) in packed {
            sorted_edges.push(e);
            sorted_middle.push(m);
            sorted_first.push(f);
            sorted_last.push(l);
        }

        nodes.sort_by_key(|node| node.id);
        let mut augmented = Graph::build(nodes, sorted_edges);
        augmented.restrictions = graph.restrictions.clone();

        Self {
            graph: augmented,
            profile: profile.clone(),
            node_levels: node_levels(n, &contraction_order),
            shortcut_middle: sorted_middle,
            shortcut_first_way: sorted_first,
            shortcut_last_way: sorted_last,
        }
    }

    #[must_use]
    pub fn was_built_from(&self, graph: &Graph) -> bool {
        let original_edges = self
            .graph
            .edges
            .iter()
            .zip(&self.shortcut_middle)
            .filter(|(_, middle)| middle.is_none())
            .map(|(edge, _)| edge);
        self.graph.nodes == graph.nodes
            && self.graph.restrictions == graph.restrictions
            && original_edges.eq(&graph.edges)
    }

    fn first_way(&self, edge_idx: usize) -> DirectedWay {
        self.shortcut_first_way[edge_idx]
    }

    fn last_way(&self, edge_idx: usize) -> DirectedWay {
        self.shortcut_last_way[edge_idx]
    }

    /// Travel time along an edge of the augmented graph.
    ///
    /// A shortcut has no road class to look a speed up from, so it carries the summed cost of
    /// the two edges it replaces.
    fn edge_weight(&self, edge_idx: usize) -> f64 {
        let edge = &self.graph.edges[edge_idx];
        if self.shortcut_middle[edge_idx].is_some() {
            edge.duration_s
        } else {
            self.graph.edge_weight(edge, &self.profile)
        }
    }

    /// Query shortest path using bidirectional CH search.
    pub fn query(
        &self,
        source: impl Into<RoadPoint>,
        target: impl Into<RoadPoint>,
    ) -> Option<Route> {
        let (source, target) = (source.into(), target.into());
        let n = self.graph.num_nodes();
        let mode = self.profile.mode;
        let starts = search_starts(&self.graph, &source, &self.profile);
        let goals = search_goals(&self.graph, &target, &self.profile);

        let mut fwd_dist: Vec<HashMap<DirectedWay, f64>> = vec![HashMap::new(); n];
        let mut fwd_prev: Vec<HashMap<DirectedWay, (usize, DirectedWay)>> = vec![HashMap::new(); n];
        let mut fwd_settled: Vec<HashSet<DirectedWay>> = vec![HashSet::new(); n];
        let mut fwd_heap = heap_from(&starts, &mut fwd_dist);

        let mut bwd_dist: Vec<HashMap<DirectedWay, f64>> = vec![HashMap::new(); n];
        let mut bwd_prev: Vec<HashMap<DirectedWay, (usize, DirectedWay)>> = vec![HashMap::new(); n];
        let mut bwd_settled: Vec<HashSet<DirectedWay>> = vec![HashSet::new(); n];
        let mut bwd_heap = heap_from(&goals, &mut bwd_dist);

        let direct_edge = source.direct_edge_to(&target);
        let mut best_cost = direct_edge.as_ref().map_or(f64::INFINITY, |edge| {
            self.graph.edge_weight(edge, &self.profile)
        });
        let mut meeting: Option<(NodeId, DirectedWay, DirectedWay)> = None;

        loop {
            let fwd_done = fwd_heap.is_empty();
            let bwd_done = bwd_heap.is_empty();

            if fwd_done && bwd_done {
                break;
            }

            if let Some(CHState { cost, node, way }) = fwd_heap.pop() {
                let node_idx = node.0 as usize;

                if cost > best_cost {
                    // prune
                } else if fwd_settled[node_idx].insert(way) {
                    let bwd_arrivals: Vec<(DirectedWay, f64)> =
                        bwd_dist[node_idx].iter().map(|(&w, &c)| (w, c)).collect();
                    for (bwd_way, bwd_cost) in bwd_arrivals {
                        if self.graph.turn_is_banned(node, way, bwd_way, mode) {
                            continue;
                        }
                        let total = cost + bwd_cost;
                        if total < best_cost {
                            best_cost = total;
                            meeting = Some((node, way, bwd_way));
                        }
                    }

                    let node_level = self.node_levels[node_idx];
                    let start = self.graph.offsets[node_idx] as usize;
                    let end = self.graph.offsets[node_idx + 1] as usize;
                    for edge_idx in start..end {
                        let edge = &self.graph.edges[edge_idx];
                        let to_idx = edge.to.0 as usize;
                        if to_idx < n && self.node_levels[to_idx] >= node_level {
                            if self
                                .graph
                                .turn_is_banned(node, way, self.first_way(edge_idx), mode)
                            {
                                continue;
                            }
                            let weight = self.edge_weight(edge_idx);
                            if weight < f64::INFINITY {
                                let new_cost = cost + weight;
                                let next_way = self
                                    .graph
                                    .way_if_turns_are_restricted(edge.to, self.last_way(edge_idx));
                                let better = fwd_dist[to_idx]
                                    .get(&next_way)
                                    .copied()
                                    .unwrap_or(f64::INFINITY);
                                if new_cost < better {
                                    fwd_dist[to_idx].insert(next_way, new_cost);
                                    fwd_prev[to_idx].insert(next_way, (edge_idx, way));
                                    fwd_heap.push(CHState {
                                        cost: new_cost,
                                        node: edge.to,
                                        way: next_way,
                                    });
                                }
                            }
                        }
                    }
                }
            }

            if let Some(CHState { cost, node, way }) = bwd_heap.pop() {
                let node_idx = node.0 as usize;

                if cost > best_cost {
                    // prune
                } else if bwd_settled[node_idx].insert(way) {
                    let fwd_arrivals: Vec<(DirectedWay, f64)> =
                        fwd_dist[node_idx].iter().map(|(&w, &c)| (w, c)).collect();
                    for (fwd_way, fwd_cost) in fwd_arrivals {
                        if self.graph.turn_is_banned(node, fwd_way, way, mode) {
                            continue;
                        }
                        let total = fwd_cost + cost;
                        if total < best_cost {
                            best_cost = total;
                            meeting = Some((node, fwd_way, way));
                        }
                    }

                    let node_level = self.node_levels[node_idx];
                    let rev_start = self.graph.rev_offsets[node_idx] as usize;
                    let rev_end = self.graph.rev_offsets[node_idx + 1] as usize;
                    for &ei in &self.graph.rev_edge_indices[rev_start..rev_end] {
                        let edge = &self.graph.edges[ei as usize];
                        let from_idx = edge.from.0 as usize;
                        if from_idx < n && self.node_levels[from_idx] >= node_level {
                            if self.graph.turn_is_banned(
                                node,
                                self.last_way(ei as usize),
                                way,
                                mode,
                            ) {
                                continue;
                            }
                            let weight = self.edge_weight(ei as usize);
                            if weight < f64::INFINITY {
                                let new_cost = cost + weight;
                                let next_way = self.graph.way_if_turns_are_restricted(
                                    edge.from,
                                    self.first_way(ei as usize),
                                );
                                let better = bwd_dist[from_idx]
                                    .get(&next_way)
                                    .copied()
                                    .unwrap_or(f64::INFINITY);
                                if new_cost < better {
                                    bwd_dist[from_idx].insert(next_way, new_cost);
                                    bwd_prev[from_idx].insert(next_way, (ei as usize, way));
                                    bwd_heap.push(CHState {
                                        cost: new_cost,
                                        node: edge.from,
                                        way: next_way,
                                    });
                                }
                            }
                        }
                    }
                }
            }

            let fwd_min = fwd_heap.peek().map_or(f64::INFINITY, |s| s.cost);
            let bwd_min = bwd_heap.peek().map_or(f64::INFINITY, |s| s.cost);
            if fwd_min >= best_cost && bwd_min >= best_cost {
                break;
            }
        }

        let mut edges = Vec::new();
        if let Some((meet, meet_fwd_way, meet_bwd_way)) = meeting {
            let mut packed_edges = Vec::new();

            let (mut current, mut way) = (meet, meet_fwd_way);
            while let Some(&(edge_idx, previous_way)) = fwd_prev[current.0 as usize].get(&way) {
                packed_edges.push(edge_idx);
                current = self.graph.edges[edge_idx].from;
                way = previous_way;
            }
            packed_edges.reverse();
            edges.extend(cheapest_partial_edge(&starts, current, way));

            let (mut current, mut way) = (meet, meet_bwd_way);
            while let Some(&(edge_idx, next_way)) = bwd_prev[current.0 as usize].get(&way) {
                packed_edges.push(edge_idx);
                current = self.graph.edges[edge_idx].to;
                way = next_way;
            }
            for edge_idx in packed_edges {
                self.unpack_edge(edge_idx, &mut edges);
            }
            edges.extend(cheapest_partial_edge(&goals, current, way));
        } else {
            edges.push(direct_edge.as_ref()?);
        }

        Some(route_from_edges(
            &self.graph,
            &source,
            &target,
            &edges,
            &self.profile,
            best_cost,
        ))
    }

    fn edges_between(&self, from: NodeId, to: NodeId) -> impl Iterator<Item = usize> {
        let start = self.graph.offsets[from.0 as usize] as usize;
        let end = self.graph.offsets[from.0 as usize + 1] as usize;
        (start..end).filter(move |&edge_idx| self.graph.edges[edge_idx].to == to)
    }

    fn unpack_edge<'hierarchy>(
        &'hierarchy self,
        edge_idx: usize,
        unpacked: &mut Vec<&'hierarchy Edge>,
    ) {
        let edge = &self.graph.edges[edge_idx];
        let Some(middle) = self.shortcut_middle[edge_idx] else {
            unpacked.push(edge);
            return;
        };

        let halves_weight = |&(first_half, second_half): &(usize, usize)| {
            self.edge_weight(first_half) + self.edge_weight(second_half)
        };
        let (first_half, second_half) = self
            .edges_between(edge.from, middle)
            .filter(|&first_half| self.first_way(first_half) == self.first_way(edge_idx))
            .flat_map(|first_half| {
                self.edges_between(middle, edge.to)
                    .map(move |second_half| (first_half, second_half))
            })
            .filter(|&(first_half, second_half)| {
                self.last_way(second_half) == self.last_way(edge_idx)
                    && !self.graph.turn_is_banned(
                        middle,
                        self.last_way(first_half),
                        self.first_way(second_half),
                        self.profile.mode,
                    )
            })
            .min_by(|left, right| halves_weight(left).total_cmp(&halves_weight(right)))
            .expect("both halves of a shortcut are edges of the hierarchy");

        self.unpack_edge(first_half, unpacked);
        self.unpack_edge(second_half, unpacked);
    }
}

fn count_shortcuts_needed(
    v: usize,
    out_adj: &[Vec<Neighbour>],
    in_adj: &[Vec<Neighbour>],
    contracted: &[bool],
    turn_bans: &TurnBans,
) -> i64 {
    let incoming: Vec<_> = in_adj[v]
        .iter()
        .filter(|nb| !contracted[nb.node.0 as usize])
        .collect();
    let outgoing: Vec<_> = out_adj[v]
        .iter()
        .filter(|nb| !contracted[nb.node.0 as usize])
        .collect();

    let mut count = 0i64;
    for uv in &incoming {
        for vw in &outgoing {
            if needs_shortcut(uv, vw, v, out_adj, contracted, turn_bans) {
                count += 1;
            }
        }
    }
    count
}

fn needs_shortcut(
    uv: &Neighbour,
    vw: &Neighbour,
    v: usize,
    out_adj: &[Vec<Neighbour>],
    contracted: &[bool],
    turn_bans: &TurnBans,
) -> bool {
    let (u, w) = (uv.node, vw.node);
    let shortcut_cost = uv.weight + vw.weight;
    let n = out_adj.len();
    let mut dist: HashMap<(u32, DirectedWay), f64> = HashMap::new();
    let mut heap = BinaryHeap::new();

    dist.insert((u.0, DirectedWay::NONE), 0.0);
    heap.push(CHState {
        cost: 0.0,
        node: u,
        way: DirectedWay::NONE,
    });

    let max_settle = 5 * n.min(100);
    let mut settled = 0;

    while let Some(CHState { cost, node, way }) = heap.pop() {
        // turn bans apply to one arriving road, so a path ending on another road can be undrivable
        let next_turn_matches = !turn_bans.has_ban_at(w) || way == vw.last_way;
        if node == w && cost <= shortcut_cost && next_turn_matches {
            return false;
        }

        settled += 1;
        if settled > max_settle {
            break;
        }

        if cost > shortcut_cost {
            break;
        }

        let node_idx = node.0 as usize;
        if node_idx >= n {
            continue;
        }

        for nb in &out_adj[node_idx] {
            let next_idx = nb.node.0 as usize;
            if next_idx == v || contracted[next_idx] {
                continue;
            }
            if turn_bans.is_banned(node, way, nb.first_way) {
                continue;
            }
            let leaves_start = node == u && way == DirectedWay::NONE;
            if leaves_start && turn_bans.has_ban_at(u) && nb.first_way != uv.first_way {
                continue;
            }
            let new_cost = cost + nb.weight;
            let next_way = if turn_bans.has_ban_at(nb.node) {
                nb.last_way
            } else {
                DirectedWay::NONE
            };
            let next_key = (nb.node.0, next_way);
            if new_cost < dist.get(&next_key).copied().unwrap_or(f64::INFINITY)
                && new_cost <= shortcut_cost
            {
                dist.insert(next_key, new_cost);
                heap.push(CHState {
                    cost: new_cost,
                    node: nb.node,
                    way: next_way,
                });
            }
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use itinera_graph::{Coord, Node, TurnRestriction};

    fn test_graph() -> Graph {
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
                coord: Coord::new(0.0, 3.0),
                osm_id: 4,
            },
        ];

        let edges = vec![
            Edge {
                from: NodeId(0),
                to: NodeId(1),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 1,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(1),
                to: NodeId(2),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 2,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(2),
                to: NodeId(3),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 3,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(1),
                to: NodeId(0),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 1,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(2),
                to: NodeId(1),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 2,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
            Edge {
                from: NodeId(3),
                to: NodeId(2),
                distance_m: 500.0,
                duration_s: 10.0,
                way_id: 3,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            },
        ];

        Graph::build(nodes, edges)
    }

    #[test]
    fn test_ch_build() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let ch = ContractionHierarchy::build(&g, &profile);
        assert_eq!(ch.graph.num_nodes(), 4);
        assert!(ch.graph.num_edges() >= 6);
        let mut levels = ch.node_levels.clone();
        levels.sort_unstable();
        assert_eq!(levels, [0, 1, 2, 3]);
    }

    #[test]
    fn test_ch_query_finds_path() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let ch = ContractionHierarchy::build(&g, &profile);

        let result = ch.query(NodeId(0), NodeId(3));
        assert!(result.is_some());
        let route = result.unwrap();
        assert!(route.duration_s > 0.0);
        assert_eq!(*route.node_ids.first().unwrap(), 0);
        assert_eq!(*route.node_ids.last().unwrap(), 3);
    }

    #[test]
    fn test_ch_query_same_node() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let ch = ContractionHierarchy::build(&g, &profile);

        let route = ch.query(NodeId(1), NodeId(1)).unwrap();
        assert_eq!(route.duration_s, 0.0);
        assert_eq!(route.node_ids, vec![1]);
    }

    #[test]
    fn test_ch_query_distance_and_steps() {
        let g = test_graph();
        let profile = SpeedProfile::car();
        let ch = ContractionHierarchy::build(&g, &profile);
        let route = ch.query(NodeId(0), NodeId(3)).unwrap();

        assert!((route.distance_m - 1500.0).abs() < 1e-6);
        assert_eq!(route.steps.len(), 2);
        assert!((route.steps[0].distance_m - 1500.0).abs() < 1e-6);

        let ped = SpeedProfile::pedestrian();
        let ch_ped = ContractionHierarchy::build(&g, &ped);
        let ped_route = ch_ped.query(NodeId(0), NodeId(3)).unwrap();
        assert!((ped_route.distance_m - 1500.0).abs() < 1e-6);
        let fabricated = ped_route.duration_s * 50.0 / 3.6;
        assert!((fabricated - ped_route.distance_m).abs() > 100.0);
        assert!(!ped_route.steps.is_empty());
    }

    #[test]
    fn a_query_climbs_through_levels_past_65535() {
        const NODE_COUNT: u32 = 65_540;
        let nodes = (0..NODE_COUNT)
            .map(|id| Node {
                id: NodeId(id),
                coord: Coord::new(0.0, f64::from(id) * 0.001),
                osm_id: i64::from(id) + 1,
            })
            .collect();
        let edges = (1..NODE_COUNT)
            .map(|id| Edge {
                from: NodeId(id - 1),
                to: NodeId(id),
                distance_m: 100.0,
                duration_s: 0.0,
                way_id: 1,
                road_class: 5,
                driving_conditions: DrivingConditions::default(),
                oneway: true,
                runs_against_way: false,
                open_to: TravelModes::ALL,
                name: None,
                geometry: vec![],
            })
            .collect();
        let graph = Graph::build(nodes, edges);
        let edge_count = graph.num_edges();
        // contracting a one-way road from its start adds no shortcut
        let contraction_order: Vec<usize> = (0..graph.num_nodes()).collect();
        let hierarchy = ContractionHierarchy {
            node_levels: node_levels(graph.num_nodes(), &contraction_order),
            shortcut_middle: vec![None; edge_count],
            shortcut_first_way: vec![DirectedWay::new(1, false); edge_count],
            shortcut_last_way: vec![DirectedWay::new(1, false); edge_count],
            graph,
            profile: SpeedProfile::car(),
        };

        let route = hierarchy.query(NodeId(65_530), NodeId(65_539)).unwrap();

        assert_eq!(route.node_ids, (65_530..=65_539).collect::<Vec<u32>>());
        assert_eq!(route.distance_m, 900.0);
    }

    fn banned_left_graph() -> Graph {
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
                geometry: vec![],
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
                geometry: vec![],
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
                geometry: vec![],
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
                geometry: vec![],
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
    fn test_ch_copies_restrictions_and_avoids_banned_turn() {
        let g = banned_left_graph();
        let profile = SpeedProfile::car();
        let ch = ContractionHierarchy::build(&g, &profile);
        assert_eq!(ch.graph.restrictions.len(), 1);

        let route = ch.query(NodeId(0), NodeId(2)).unwrap();
        assert_eq!(route.node_ids, vec![0, 3, 2]);
        assert!(!route.node_ids.windows(2).any(|hop| hop == [1, 2]));
        assert!((route.distance_m - 1600.0).abs() < 1e-6);
        assert!(!route.steps.is_empty());
    }
}
