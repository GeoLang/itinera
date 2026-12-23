use jiff::civil::Date;
use thiserror::Error;

use crate::timetable::LeftOutForWheelchair;

#[derive(Debug, Error)]
pub enum FeedError {
    #[error("{feed}: cannot be opened, {source}")]
    Open {
        feed: String,
        source: std::io::Error,
    },

    #[error("{feed}: {file} cannot be read from the zip, {source}")]
    Zip {
        feed: String,
        file: String,
        source: zip::result::ZipError,
    },

    #[error("{feed}: {file} is missing")]
    MissingFile { feed: String, file: String },

    #[error("{feed}: {file} has no {column} column")]
    MissingColumn {
        feed: String,
        file: &'static str,
        column: &'static str,
    },

    #[error("{feed}: {file}, {source}")]
    Csv {
        feed: String,
        file: &'static str,
        source: csv::Error,
    },

    #[error("{feed}: {file} line {line}, {problem}")]
    Row {
        feed: String,
        file: &'static str,
        line: u64,
        problem: String,
    },

    #[error("{feed}: trip {trip_id}, {problem}")]
    Trip {
        feed: String,
        trip_id: String,
        problem: String,
    },

    #[error("{feed}: shape {shape_id}, {problem}")]
    Shape {
        feed: String,
        shape_id: String,
        problem: String,
    },

    #[error("{feed} is in the {time_zone} time zone and {first_feed} in {first_time_zone}")]
    SecondTimeZone {
        feed: String,
        time_zone: String,
        first_feed: String,
        first_time_zone: String,
    },

    #[error("{feed}: no stop is inside the loaded road network")]
    OutsideRoadNetwork { feed: String },
}

#[derive(Debug, Error)]
pub enum TransitError {
    #[error("{0}")]
    OutsideRoadNetwork(String),

    #[error("max_walk_s must be at most {limit}, got {requested}")]
    WalkTooLong { requested: u32, limit: u32 },

    #[error("window_minutes must be from 1 to {limit}, got {requested}")]
    WindowOutOfRange { requested: u32, limit: u32 },

    #[error("max_seconds must be from 1 to {limit}, got {requested}")]
    IsochroneTimeOutOfRange { requested: u32, limit: u32 },

    #[error("no service on {date}, the loaded feeds cover {first_date} to {last_date}")]
    OutsideServiceDates {
        date: Date,
        first_date: Date,
        last_date: Date,
    },

    #[error("no trip found in the 24 hours after the departure")]
    NoJourney,

    #[error(
        "no trip leaves in the {minutes} minutes after the departure, or a later one arrives as early"
    )]
    NoJourneyInWindow { minutes: u32 },

    #[error("no trip found in the 24 hours before the arrival")]
    NoJourneyBeforeArrival,

    #[error("for a wheelchair, {reason}. These are left out: {left_out}")]
    NoWheelchairJourney {
        reason: Box<TransitError>,
        left_out: LeftOutForWheelchair,
    },
}
