use itinera_graph::{TravelMode, TravelModes};

/// Map OSM highway tag to road class (1-11).
/// Returns 0 for non-routable highways.
#[must_use]
pub fn highway_to_road_class(highway: &str) -> u8 {
    match highway {
        "motorway" | "motorway_link" => 1,
        "trunk" | "trunk_link" => 2,
        "primary" | "primary_link" => 3,
        "secondary" | "secondary_link" => 4,
        "tertiary" | "tertiary_link" => 5,
        "unclassified" | "road" => 6,
        "residential" => 7,
        "living_street" | "service" => 8,
        "cycleway" => 9,
        "footway" | "path" | "pedestrian" | "corridor" => 10,
        "steps" => 11,
        _ => 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WayDirection {
    Both,
    Forward,
    Backward,
}

fn tag_value<'tags>(tags: &'tags [(String, String)], key: &str) -> Option<&'tags str> {
    tags.iter()
        .find(|(tag_key, _)| tag_key == key)
        .map(|(_, value)| value.as_str())
}

#[must_use]
pub fn way_direction(tags: &[(String, String)], highway: &str) -> WayDirection {
    match tag_value(tags, "oneway") {
        Some("yes" | "1" | "true") => return WayDirection::Forward,
        Some("-1" | "reverse") => return WayDirection::Backward,
        Some("no" | "0" | "false") => return WayDirection::Both,
        _ => {}
    }

    let implies_oneway = matches!(highway, "motorway" | "motorway_link")
        || tag_value(tags, "junction") == Some("roundabout");
    if implies_oneway {
        WayDirection::Forward
    } else {
        WayDirection::Both
    }
}

#[must_use]
pub fn is_street(highway: &str) -> bool {
    const LAST_STREET_CLASS: u8 = 8;
    (1..=LAST_STREET_CLASS).contains(&highway_to_road_class(highway))
}

#[must_use]
pub fn modes_allowed_on_way(tags: &[(String, String)], highway: &str) -> TravelModes {
    TravelModes::matching(|mode| {
        let is_open_without_a_tag = match mode {
            TravelMode::Pedestrian => true,
            TravelMode::Bicycle => is_street(highway) || highway == "cycleway",
            TravelMode::Car | TravelMode::Truck => is_street(highway),
        };
        if !is_open_without_a_tag {
            return mode == TravelMode::Bicycle
                && matches!(
                    tag_value(tags, "bicycle"),
                    Some("yes" | "designated" | "permissive")
                );
        }
        // osm lets the tag of one vehicle override the tag of the wider class it is in
        let keys: &[&str] = match mode {
            TravelMode::Car => &["motorcar", "motor_vehicle", "vehicle", "access"],
            TravelMode::Truck => &["hgv", "motor_vehicle", "vehicle", "access"],
            TravelMode::Bicycle => &["bicycle", "vehicle", "access"],
            TravelMode::Pedestrian => &["foot", "access"],
        };
        let access = keys.iter().find_map(|key| tag_value(tags, key));
        !matches!(
            access,
            Some(
                "no" | "private"
                    | "agricultural"
                    | "forestry"
                    | "military"
                    | "emergency"
                    | "psv"
                    | "bus"
            )
        )
    })
}

#[must_use]
pub fn modes_bound_by_turn_restriction(except: Option<&str>) -> TravelModes {
    let is_excepted =
        |vehicle: &str| except.is_some_and(|list| list.split(';').any(|v| v.trim() == vehicle));
    TravelModes::matching(|mode| match mode {
        TravelMode::Car => !is_excepted("motorcar") && !is_excepted("motor_vehicle"),
        TravelMode::Truck => !is_excepted("hgv") && !is_excepted("motor_vehicle"),
        TravelMode::Bicycle => !is_excepted("bicycle"),
        TravelMode::Pedestrian => false,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FacingTraffic {
    Along(WayDirection),
    Unknown,
}

#[must_use]
pub fn signal_or_stop_sign(node_tags: &[(String, String)]) -> Option<FacingTraffic> {
    let direction_key = match tag_value(node_tags, "highway")? {
        "traffic_signals" => "traffic_signals:direction",
        "stop" => "direction",
        _ => return None,
    };
    let direction = tag_value(node_tags, direction_key).or(tag_value(node_tags, "direction"));
    Some(match direction {
        Some("forward") => FacingTraffic::Along(WayDirection::Forward),
        Some("backward") => FacingTraffic::Along(WayDirection::Backward),
        _ => FacingTraffic::Unknown,
    })
}

const KMH_PER_MPH: f64 = 1.609_344;
const WALKING_PACE_KMH: f64 = 7.0;
const GERMAN_ADVISORY_LIMIT_KMH: f64 = 130.0;

#[must_use]
pub fn speed_limit_kmh(tags: &[(String, String)], travelled: WayDirection) -> Option<f64> {
    let key_for_direction = match travelled {
        WayDirection::Forward => "maxspeed:forward",
        WayDirection::Backward => "maxspeed:backward",
        WayDirection::Both => "maxspeed",
    };
    [key_for_direction, "maxspeed"]
        .into_iter()
        .find_map(|key| parse_speed_limit_kmh(tag_value(tags, key)?))
}

fn parse_speed_limit_kmh(value: &str) -> Option<f64> {
    // osm writes limits set by the kind of area as "FR:urban", "CA-ON:rural" or "FR:zone30"
    let limit = value.rsplit(':').next()?.trim();
    let numeric_limit = if let Some(mph) = limit.strip_suffix("mph") {
        mph.trim().parse::<f64>().ok()? * KMH_PER_MPH
    } else {
        match limit {
            "urban" => 50.0,
            "rural" => 80.0,
            "motorway" => 120.0,
            "none" => GERMAN_ADVISORY_LIMIT_KMH,
            "walk" | "living_street" => WALKING_PACE_KMH,
            _ => limit
                .trim_start_matches("zone")
                .trim_end_matches("km/h")
                .trim()
                .parse()
                .ok()?,
        }
    };
    (numeric_limit.is_finite() && numeric_limit > 0.0).then_some(numeric_limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_highway_classes() {
        assert_eq!(highway_to_road_class("motorway"), 1);
        assert_eq!(highway_to_road_class("primary"), 3);
        assert_eq!(highway_to_road_class("residential"), 7);
        assert_eq!(highway_to_road_class("track"), 0);
    }

    #[test]
    fn every_road_class_name_imports_back_to_its_own_class() {
        for name in itinera_graph::ROAD_CLASS_NAMES {
            assert_eq!(
                itinera_graph::road_class_name(highway_to_road_class(name)),
                name
            );
        }
    }

    fn direction_of(tags: &[(&str, &str)], highway: &str) -> WayDirection {
        let tags: Vec<(String, String)> = tags
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        way_direction(&tags, highway)
    }

    #[test]
    fn test_oneway() {
        assert_eq!(
            direction_of(&[("oneway", "yes")], "primary"),
            WayDirection::Forward
        );
        assert_eq!(direction_of(&[], "primary"), WayDirection::Both);
        assert_eq!(direction_of(&[], "motorway"), WayDirection::Forward);
        assert_eq!(
            direction_of(&[("oneway", "no")], "motorway"),
            WayDirection::Both
        );
    }

    #[test]
    fn a_roundabout_is_one_way_unless_tagged_otherwise() {
        assert_eq!(
            direction_of(&[("junction", "roundabout")], "primary"),
            WayDirection::Forward
        );
        assert_eq!(
            direction_of(&[("junction", "roundabout"), ("oneway", "no")], "primary"),
            WayDirection::Both
        );
    }

    #[test]
    fn oneway_minus_one_runs_against_the_drawn_direction() {
        for value in ["-1", "reverse"] {
            assert_eq!(
                direction_of(&[("oneway", value)], "residential"),
                WayDirection::Backward
            );
            assert_eq!(
                direction_of(&[("oneway", value)], "motorway"),
                WayDirection::Backward
            );
        }
    }

    fn allowed_modes_on(highway: &str, tags: &[(&str, &str)]) -> Vec<TravelMode> {
        let tags: Vec<(String, String)> = tags
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        modes_in(modes_allowed_on_way(&tags, highway))
    }

    fn allowed_modes(tags: &[(&str, &str)]) -> Vec<TravelMode> {
        allowed_modes_on("residential", tags)
    }

    fn modes_in(modes: TravelModes) -> Vec<TravelMode> {
        [
            TravelMode::Car,
            TravelMode::Bicycle,
            TravelMode::Pedestrian,
            TravelMode::Truck,
        ]
        .into_iter()
        .filter(|&mode| modes.contains(mode))
        .collect()
    }

    #[test]
    fn access_tags_close_a_way_to_the_modes_they_name() {
        use TravelMode::{Bicycle, Car, Pedestrian, Truck};

        assert_eq!(allowed_modes(&[]), [Car, Bicycle, Pedestrian, Truck]);
        assert!(allowed_modes(&[("access", "private")]).is_empty());
        assert_eq!(
            allowed_modes(&[("motor_vehicle", "no")]),
            [Bicycle, Pedestrian]
        );
        assert!(allowed_modes(&[("access", "no"), ("bus", "yes")]).is_empty());
        assert_eq!(
            allowed_modes(&[("access", "no"), ("foot", "yes"), ("bicycle", "yes")]),
            [Bicycle, Pedestrian]
        );
        assert_eq!(
            allowed_modes(&[("motor_vehicle", "private"), ("hgv", "yes")]),
            [Bicycle, Pedestrian, Truck]
        );
        assert_eq!(
            allowed_modes(&[("access", "destination")]),
            [Car, Bicycle, Pedestrian, Truck]
        );
    }

    #[test]
    fn footways_are_for_walking_and_for_bicycles_where_a_tag_allows_them() {
        use TravelMode::{Bicycle, Pedestrian};

        for highway in ["footway", "path", "pedestrian", "corridor", "steps"] {
            assert_eq!(allowed_modes_on(highway, &[]), [Pedestrian], "{highway}");
        }
        assert_eq!(
            allowed_modes_on("path", &[("bicycle", "designated")]),
            [Bicycle, Pedestrian]
        );
        assert_eq!(
            allowed_modes_on("footway", &[("access", "yes"), ("bicycle", "dismount")]),
            [Pedestrian]
        );
        assert!(allowed_modes_on("footway", &[("access", "private")]).is_empty());
        assert_eq!(allowed_modes_on("cycleway", &[]), [Bicycle, Pedestrian]);
        assert_eq!(allowed_modes_on("cycleway", &[("foot", "no")]), [Bicycle]);
    }

    #[test]
    fn turn_restrictions_bind_vehicles_that_are_not_excepted() {
        use TravelMode::{Bicycle, Car, Truck};

        for (except, expected) in [
            (None, vec![Car, Bicycle, Truck]),
            (Some("bicycle"), vec![Car, Truck]),
            (Some("psv; hgv;bicycle"), vec![Car]),
        ] {
            assert_eq!(modes_in(modes_bound_by_turn_restriction(except)), expected);
        }
    }

    #[test]
    fn speed_limits_are_read_in_km_per_hour_for_the_direction_travelled() {
        let limit = |tags: &[(&str, &str)], travelled: WayDirection| {
            let tags: Vec<(String, String)> = tags
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            speed_limit_kmh(&tags, travelled)
        };
        for (value, expected) in [
            ("50", Some(50.0)),
            ("50 km/h", Some(50.0)),
            ("30 mph", Some(48.280_32)),
            ("CA:urban", Some(50.0)),
            ("FR:zone30", Some(30.0)),
            ("FR:30", Some(30.0)),
            ("DE:motorway", Some(120.0)),
            ("none", Some(130.0)),
            ("signals", None),
            ("0", None),
            ("NaN", None),
        ] {
            assert_eq!(
                limit(&[("maxspeed", value)], WayDirection::Forward),
                expected,
                "{value}"
            );
        }

        let uphill_is_slower = [("maxspeed", "80"), ("maxspeed:backward", "50")];
        assert_eq!(limit(&uphill_is_slower, WayDirection::Forward), Some(80.0));
        assert_eq!(limit(&uphill_is_slower, WayDirection::Backward), Some(50.0));
        assert_eq!(limit(&[], WayDirection::Forward), None);
    }
}
