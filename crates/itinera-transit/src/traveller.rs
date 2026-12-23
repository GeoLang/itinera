use itinera_graph::SpeedProfile;

use crate::timetable::WheelchairAccess;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Traveller {
    OnFoot,
    InWheelchair,
}

impl Traveller {
    pub(crate) fn walking_profile(self) -> SpeedProfile {
        match self {
            Self::OnFoot => SpeedProfile::pedestrian(),
            Self::InWheelchair => SpeedProfile::pedestrian_without_steps(),
        }
    }

    pub(crate) fn can_use(self, access: WheelchairAccess) -> bool {
        self == Self::OnFoot || access == WheelchairAccess::Possible
    }
}
