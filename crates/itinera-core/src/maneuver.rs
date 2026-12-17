use itinera_graph::{Edge, Graph, NodeId};

use crate::route::StepManeuver;

pub fn detect_maneuver(graph: &Graph, incoming: &Edge, outgoing: &Edge) -> StepManeuver {
    let coord_of = |node: NodeId| graph.nodes[node.0 as usize].coord;
    let junction = coord_of(outgoing.from);
    let point_before = incoming
        .geometry
        .last()
        .copied()
        .unwrap_or_else(|| coord_of(incoming.from));
    let point_after = outgoing
        .geometry
        .first()
        .copied()
        .unwrap_or_else(|| coord_of(outgoing.to));

    let bearing_in = point_before.bearing_to(junction);
    let bearing_out = junction.bearing_to(point_after);

    angle_to_maneuver(normalize_angle(bearing_out - bearing_in))
}

/// Normalize an angle to [-180, 180).
fn normalize_angle(angle: f64) -> f64 {
    let mut a = angle % 360.0;
    if a > 180.0 {
        a -= 360.0;
    }
    if a <= -180.0 {
        a += 360.0;
    }
    a
}

/// Convert a turn angle to a maneuver type.
/// Positive = right turn, negative = left turn.
fn angle_to_maneuver(angle: f64) -> StepManeuver {
    let abs_angle = angle.abs();

    if abs_angle < 10.0 {
        StepManeuver::Continue
    } else if abs_angle > 170.0 {
        StepManeuver::UTurn
    } else if angle > 0.0 {
        // Right turn
        if abs_angle < 45.0 {
            StepManeuver::TurnSlightRight
        } else if abs_angle < 135.0 {
            StepManeuver::TurnRight
        } else {
            StepManeuver::TurnSharpRight
        }
    } else {
        // Left turn
        if abs_angle < 45.0 {
            StepManeuver::TurnSlightLeft
        } else if abs_angle < 135.0 {
            StepManeuver::TurnLeft
        } else {
            StepManeuver::TurnSharpLeft
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_angle() {
        assert!((normalize_angle(0.0)).abs() < f64::EPSILON);
        assert!((normalize_angle(360.0)).abs() < f64::EPSILON);
        assert!((normalize_angle(-180.0) - 180.0).abs() < f64::EPSILON);
        assert!((normalize_angle(270.0) - (-90.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn test_angle_to_maneuver() {
        assert!(matches!(angle_to_maneuver(0.0), StepManeuver::Continue));
        assert!(matches!(angle_to_maneuver(5.0), StepManeuver::Continue));
        assert!(matches!(
            angle_to_maneuver(30.0),
            StepManeuver::TurnSlightRight
        ));
        assert!(matches!(angle_to_maneuver(90.0), StepManeuver::TurnRight));
        assert!(matches!(
            angle_to_maneuver(150.0),
            StepManeuver::TurnSharpRight
        ));
        assert!(matches!(angle_to_maneuver(175.0), StepManeuver::UTurn));
        assert!(matches!(
            angle_to_maneuver(-30.0),
            StepManeuver::TurnSlightLeft
        ));
        assert!(matches!(angle_to_maneuver(-90.0), StepManeuver::TurnLeft));
        assert!(matches!(
            angle_to_maneuver(-150.0),
            StepManeuver::TurnSharpLeft
        ));
    }
}
