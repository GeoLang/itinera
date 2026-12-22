use crate::{Coord, DrivingConditions, Edge, NodeId};

#[derive(Debug, Clone, PartialEq)]
pub enum RoadPoint {
    Junction(NodeId),
    AlongRoad {
        coord: Coord,
        positions: Vec<EdgePosition>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct EdgePosition {
    pub(crate) edge_index: usize,
    pub(crate) edge: Edge,
    pub(crate) bends_before: usize,
    pub(crate) fraction: f64,
}

impl EdgePosition {
    fn part(
        &self,
        fraction: f64,
        geometry: Vec<Coord>,
        driving_conditions: DrivingConditions,
    ) -> Edge {
        Edge {
            distance_m: self.edge.distance_m * fraction,
            duration_s: self.edge.duration_s * fraction,
            geometry,
            driving_conditions,
            ..self.edge.clone()
        }
    }

    fn is_at_or_before(&self, other: &Self) -> bool {
        self.edge_index == other.edge_index
            && self.bends_before <= other.bends_before
            && self.fraction <= other.fraction
    }
}

impl From<NodeId> for RoadPoint {
    fn from(node: NodeId) -> Self {
        Self::Junction(node)
    }
}

impl RoadPoint {
    #[must_use]
    pub fn departing_edges(&self) -> Vec<Edge> {
        let Self::AlongRoad { coord, positions } = self else {
            return Vec::new();
        };
        positions
            .iter()
            .map(|position| {
                let bends_after = &position.edge.geometry[position.bends_before..];
                position.part(
                    1.0 - position.fraction,
                    [&[*coord], bends_after].concat(),
                    position.edge.driving_conditions,
                )
            })
            .collect()
    }

    #[must_use]
    pub fn arriving_edges(&self) -> Vec<Edge> {
        let Self::AlongRoad { coord, positions } = self else {
            return Vec::new();
        };
        positions
            .iter()
            .map(|position| {
                let bends_before = &position.edge.geometry[..position.bends_before];
                position.part(
                    position.fraction,
                    [bends_before, &[*coord]].concat(),
                    position.edge.driving_conditions.before_reaching_the_end(),
                )
            })
            .collect()
    }

    #[must_use]
    pub fn direct_edge_to(&self, target: &Self) -> Option<Edge> {
        let (
            Self::AlongRoad { coord, positions },
            Self::AlongRoad {
                coord: target_coord,
                positions: target_positions,
            },
        ) = (self, target)
        else {
            return None;
        };
        positions.iter().find_map(|start| {
            let end = target_positions
                .iter()
                .find(|end| start.is_at_or_before(end))?;
            let bends_between = &start.edge.geometry[start.bends_before..end.bends_before];
            Some(start.part(
                end.fraction - start.fraction,
                [&[*coord], bends_between, &[*target_coord]].concat(),
                start.edge.driving_conditions.before_reaching_the_end(),
            ))
        })
    }
}
