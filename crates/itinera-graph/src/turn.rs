use serde::{Deserialize, Serialize};

use crate::{NodeId, TravelMode, TravelModes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DirectedWay(i64);

impl DirectedWay {
    pub const NONE: Self = Self(0);

    #[must_use]
    pub fn new(way_id: i64, runs_against_way: bool) -> Self {
        Self(way_id * 2 + i64::from(runs_against_way))
    }

    fn way_id(self) -> i64 {
        self.0 >> 1
    }

    fn turns_back_onto(self, next: Self) -> bool {
        self != next && self.way_id() == next.way_id()
    }
}

/// Turn restriction (e.g., no left turn).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnRestriction {
    /// The "via" node where the restriction applies.
    pub via_node: NodeId,
    /// OSM way ID of the "from" way.
    pub from_way: i64,
    /// OSM way ID of the "to" way.
    pub to_way: i64,
    /// Type of restriction.
    pub restriction_type: RestrictionType,
    pub is_straight_on: bool,
    pub applies_to: TravelModes,
}

impl TurnRestriction {
    pub(crate) fn names_turn(&self, from: DirectedWay, to: DirectedWay) -> bool {
        self.to_way == to.way_id()
            && (self.from_way != self.to_way || self.is_straight_on != from.turns_back_onto(to))
    }

    pub(crate) fn applies_after(&self, from: DirectedWay, mode: TravelMode) -> bool {
        self.from_way == from.way_id() && self.applies_to.contains(mode)
    }
}

/// Type of turn restriction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RestrictionType {
    /// Prohibits this turn.
    No,
    /// Only this turn is allowed from the via node.
    Only,
}

/// Turn cost at a node (seconds penalty).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnCost {
    pub via_node: NodeId,
    pub from_edge_idx: u32,
    pub to_edge_idx: u32,
    pub cost_s: f64,
}
