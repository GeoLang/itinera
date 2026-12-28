use itinera_graph::{Graph, NodeId, SpeedProfile};

const NOT_VISITED: u32 = u32::MAX;

#[must_use]
pub fn edges_of_the_largest_two_way_network(graph: &Graph, profile: &SpeedProfile) -> Vec<bool> {
    // Kosaraju: the last junction finished going forwards starts the first group going backwards
    let is_open: Vec<bool> = graph
        .edges
        .iter()
        .map(|edge| graph.edge_weight(edge, profile).is_finite())
        .collect();
    let junction_count = graph.num_nodes();
    let mut finished = Vec::with_capacity(junction_count);
    let mut is_visited = vec![false; junction_count];
    for start in 0..junction_count {
        if is_visited[start] {
            continue;
        }
        is_visited[start] = true;
        let mut path = vec![(start, graph.offsets[start] as usize)];
        while let Some((node, next_edge)) = path.last_mut() {
            if *next_edge == graph.offsets[*node + 1] as usize {
                finished.push(*node);
                path.pop();
                continue;
            }
            let edge = *next_edge;
            *next_edge += 1;
            let NodeId(to) = graph.edges[edge].to;
            if is_open[edge] && !is_visited[to as usize] {
                is_visited[to as usize] = true;
                path.push((to as usize, graph.offsets[to as usize] as usize));
            }
        }
    }

    let mut group_of = vec![NOT_VISITED; junction_count];
    let mut group_sizes: Vec<usize> = Vec::new();
    for &start in finished.iter().rev() {
        if group_of[start] != NOT_VISITED {
            continue;
        }
        let group = group_sizes.len() as u32;
        group_of[start] = group;
        let mut size = 0;
        let mut waiting = vec![start];
        while let Some(node) = waiting.pop() {
            size += 1;
            let entering = graph.rev_offsets[node] as usize..graph.rev_offsets[node + 1] as usize;
            for &edge in &graph.rev_edge_indices[entering] {
                let NodeId(from) = graph.edges[edge as usize].from;
                if is_open[edge as usize] && group_of[from as usize] == NOT_VISITED {
                    group_of[from as usize] = group;
                    waiting.push(from as usize);
                }
            }
        }
        group_sizes.push(size);
    }

    let largest = (0..group_sizes.len()).max_by_key(|&group| group_sizes[group]);
    graph
        .edges
        .iter()
        .zip(is_open)
        .map(|(edge, is_open)| {
            let group_at = |NodeId(node): NodeId| Some(group_of[node as usize] as usize);
            is_open && group_at(edge.from) == largest && group_at(edge.to) == largest
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_roads::{TestRoad, graph_of};

    #[test]
    fn roads_without_a_way_back_are_left_out() {
        let graph = graph_of(&[
            TestRoad::one_way(0, 1, 100.0),
            TestRoad::one_way(1, 2, 100.0),
            TestRoad::one_way(2, 0, 100.0),
            TestRoad::new(2, 3, 100.0),
            TestRoad::one_way(3, 4, 100.0),
            TestRoad::new(4, 5, 100.0),
            TestRoad::one_way(6, 0, 100.0),
        ]);

        let is_included = edges_of_the_largest_two_way_network(&graph, &SpeedProfile::car());

        let mut included: Vec<(u32, u32)> = graph
            .edges
            .iter()
            .zip(is_included)
            .filter(|(_, is_included)| *is_included)
            .map(|(edge, _)| (edge.from.0, edge.to.0))
            .collect();
        included.sort_unstable();
        // 4 and 5 can be entered and not left, 6 can be left and not entered
        assert_eq!(included, [(0, 1), (1, 2), (2, 0), (2, 3), (3, 2)]);
    }
}
