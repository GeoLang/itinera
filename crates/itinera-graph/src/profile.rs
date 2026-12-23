use serde::{Deserialize, Serialize};

use crate::Edge;

/// Travel mode for routing profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TravelMode {
    Car,
    Bicycle,
    Pedestrian,
    Truck,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TravelModes(u8);

impl TravelModes {
    pub const ALL: Self = Self(0b1111);

    #[must_use]
    pub fn matching(is_included: impl Fn(TravelMode) -> bool) -> Self {
        let every_mode = [
            TravelMode::Car,
            TravelMode::Bicycle,
            TravelMode::Pedestrian,
            TravelMode::Truck,
        ];
        Self(
            every_mode
                .into_iter()
                .filter(|&mode| is_included(mode))
                .fold(0, |bits, mode| bits | Self::bit(mode)),
        )
    }

    #[must_use]
    pub fn contains(self, mode: TravelMode) -> bool {
        self.0 & Self::bit(mode) != 0
    }

    fn bit(mode: TravelMode) -> u8 {
        1 << mode as u8
    }
}

/// Speed profile mapping road classes to speeds (km/h).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpeedProfile {
    pub mode: TravelMode,
    /// Speeds indexed by road_class (1-based, index 0 unused).
    pub speeds_kmh: [f64; 12],
    pub motor: Option<MotorTiming>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MotorTiming {
    pub share_of_speed_limit: f64,
    pub top_speed_kmh: f64,
    pub ramp_share_of_class_speed: f64,
    pub signal_s: f64,
    pub intersection_s: f64,
}

const STEPS_CLASS: usize = 11;

impl SpeedProfile {
    /// Default car speed profile.
    #[must_use]
    pub fn car() -> Self {
        Self {
            mode: TravelMode::Car,
            // for roads without a speed limit in osm
            speeds_kmh: [
                0.0,   // unused index 0
                110.0, // motorway
                85.0,  // trunk
                75.0,  // primary
                60.0,  // secondary
                50.0,  // tertiary
                30.0,  // unclassified
                25.0,  // residential
                15.0,  // service
                0.0,   // cycleway (not allowed)
                0.0,   // footway (not allowed)
                0.0,   // steps (not allowed)
            ],
            motor: Some(MotorTiming {
                share_of_speed_limit: 0.85,
                top_speed_kmh: 120.0,
                ramp_share_of_class_speed: 0.5,
                signal_s: 3.0,
                intersection_s: 3.5,
            }),
        }
    }

    /// Default bicycle speed profile.
    #[must_use]
    pub fn bicycle() -> Self {
        Self {
            mode: TravelMode::Bicycle,
            speeds_kmh: [
                0.0,  // unused
                0.0,  // motorway (not allowed)
                25.0, // trunk (with bike lane)
                22.0, // primary
                20.0, // secondary
                18.0, // tertiary
                16.0, // unclassified
                15.0, // residential
                15.0, // service
                15.0, // cycleway
                12.0, // footway (with a bicycle tag)
                0.0,  // steps (not allowed)
            ],
            motor: None,
        }
    }

    /// Default pedestrian speed profile.
    #[must_use]
    pub fn pedestrian() -> Self {
        Self {
            mode: TravelMode::Pedestrian,
            speeds_kmh: [
                0.0, // unused
                0.0, // motorway (not allowed)
                5.0, // trunk
                5.0, // primary
                5.0, // secondary
                5.0, // tertiary
                5.0, // unclassified
                5.0, // residential
                5.0, // service
                5.0, // cycleway
                5.0, // footway
                5.0, // steps
            ],
            motor: None,
        }
    }

    #[must_use]
    pub fn pedestrian_without_steps() -> Self {
        let mut pedestrian = Self::pedestrian();
        pedestrian.speeds_kmh[STEPS_CLASS] = 0.0;
        pedestrian
    }

    /// Default truck speed profile.
    #[must_use]
    pub fn truck() -> Self {
        let car = Self::car();
        Self {
            mode: TravelMode::Truck,
            motor: car.motor.map(|motor| MotorTiming {
                top_speed_kmh: 90.0,
                ..motor
            }),
            ..car
        }
    }

    #[must_use]
    pub fn seconds_along(&self, edge: &Edge) -> f64 {
        // distance_m / (speed_kmh * 1000 / 3600) = distance_m * 3.6 / speed_kmh
        edge.distance_m * 3.6 / self.speed_on(edge) + self.seconds_lost_at_junctions(edge)
    }

    #[must_use]
    pub fn speed_on(&self, edge: &Edge) -> f64 {
        let class_speed = self.speed_for_class(edge.road_class);
        let Some(motor) = &self.motor else {
            return class_speed;
        };
        let conditions = &edge.driving_conditions;
        let speed = match conditions.speed_limit_kmh {
            _ if class_speed <= 0.0 => 0.0,
            Some(limit) => limit * motor.share_of_speed_limit,
            None if conditions.is_ramp => class_speed * motor.ramp_share_of_class_speed,
            None => class_speed,
        };
        speed.min(motor.top_speed_kmh)
    }

    fn seconds_lost_at_junctions(&self, edge: &Edge) -> f64 {
        let Some(motor) = &self.motor else {
            return 0.0;
        };
        let conditions = &edge.driving_conditions;
        let intersection_s = if conditions.ends_at_intersection {
            motor.intersection_s
        } else {
            0.0
        };
        f64::from(conditions.signals_and_stop_signs) * motor.signal_s + intersection_s
    }

    /// Get speed for a given road class. Returns 0 if road is not accessible.
    #[must_use]
    pub fn speed_for_class(&self, road_class: u8) -> f64 {
        self.speeds_kmh
            .get(road_class as usize)
            .copied()
            .unwrap_or(0.0)
    }

    /// Create a profile from a string identifier.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "car" => Some(Self::car()),
            "bicycle" | "bike" => Some(Self::bicycle()),
            "pedestrian" | "foot" | "walk" => Some(Self::pedestrian()),
            "truck" | "hgv" => Some(Self::truck()),
            _ => None,
        }
    }
}
