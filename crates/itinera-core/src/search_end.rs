use itinera_graph::{DirectedWay, Edge, Graph, NodeId, RoadPoint, SpeedProfile};

pub(crate) struct SearchEnd {
    pub node: NodeId,
    pub way: DirectedWay,
    pub cost: f64,
    pub partial_edge: Option<Edge>,
}

impl SearchEnd {
    fn at_junction(node: NodeId) -> Self {
        Self {
            node,
            way: DirectedWay::NONE,
            cost: 0.0,
            partial_edge: None,
        }
    }

    fn over_partial_edge(graph: &Graph, node: NodeId, edge: Edge, profile: &SpeedProfile) -> Self {
        Self {
            node,
            way: graph.way_if_turns_are_restricted(node, edge.directed_way()),
            cost: graph.edge_weight(&edge, profile),
            partial_edge: Some(edge),
        }
    }
}

pub(crate) fn search_starts(
    graph: &Graph,
    source: &RoadPoint,
    profile: &SpeedProfile,
) -> Vec<SearchEnd> {
    if let RoadPoint::Junction(node) = source {
        return vec![SearchEnd::at_junction(*node)];
    }
    source
        .departing_edges()
        .into_iter()
        .map(|edge| SearchEnd::over_partial_edge(graph, edge.to, edge, profile))
        .collect()
}

pub(crate) fn search_goals(
    graph: &Graph,
    target: &RoadPoint,
    profile: &SpeedProfile,
) -> Vec<SearchEnd> {
    if let RoadPoint::Junction(node) = target {
        return vec![SearchEnd::at_junction(*node)];
    }
    target
        .arriving_edges()
        .into_iter()
        .map(|edge| SearchEnd::over_partial_edge(graph, edge.from, edge, profile))
        .collect()
}

pub(crate) fn cheapest_partial_edge(
    ends: &[SearchEnd],
    node: NodeId,
    way: DirectedWay,
) -> Option<&Edge> {
    ends.iter()
        .filter(|end| end.node == node && end.way == way)
        .min_by(|left, right| left.cost.total_cmp(&right.cost))?
        .partial_edge
        .as_ref()
}
