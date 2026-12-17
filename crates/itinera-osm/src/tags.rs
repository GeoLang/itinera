use itinera_graph::{TravelMode, TravelModes};

/// Map OSM highway tag to road class (1-7).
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
        "residential" | "living_street" | "service" => 7,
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
pub fn modes_allowed_on_way(tags: &[(String, String)]) -> TravelModes {
    TravelModes::matching(|mode| {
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

/// Extract max speed from OSM tags (km/h). Returns None if not specified.
#[must_use]
pub fn max_speed_from_tags(tags: &[(String, String)]) -> Option<f64> {
    for (k, v) in tags {
        if k == "maxspeed" {
            // Handle "50", "50 km/h", "30 mph"
            let v = v.trim();
            if let Some(mph_str) = v.strip_suffix("mph") {
                if let Ok(mph) = mph_str.trim().parse::<f64>() {
                    return Some(mph * 1.60934);
                }
            } else if let Some(kmh_str) = v.strip_suffix("km/h") {
                if let Ok(kmh) = kmh_str.trim().parse::<f64>() {
                    return Some(kmh);
                }
            } else if let Ok(kmh) = v.parse::<f64>() {
                return Some(kmh);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_highway_classes() {
        assert_eq!(highway_to_road_class("motorway"), 1);
        assert_eq!(highway_to_road_class("primary"), 3);
        assert_eq!(highway_to_road_class("residential"), 7);
        assert_eq!(highway_to_road_class("footway"), 0);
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

    fn allowed_modes(tags: &[(&str, &str)]) -> Vec<TravelMode> {
        let tags: Vec<(String, String)> = tags
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        modes_in(modes_allowed_on_way(&tags))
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
    fn test_maxspeed() {
        let tags = vec![("maxspeed".to_string(), "50".to_string())];
        assert_eq!(max_speed_from_tags(&tags), Some(50.0));

        let tags_mph = vec![("maxspeed".to_string(), "30 mph".to_string())];
        let speed = max_speed_from_tags(&tags_mph).unwrap();
        assert!((speed - 48.28).abs() < 0.1);

        let tags_none: Vec<(String, String)> = vec![];
        assert_eq!(max_speed_from_tags(&tags_none), None);
    }
}
