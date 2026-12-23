use std::error::Error;
use std::fmt;
use std::io::Read;
use std::str::FromStr;
use std::sync::RwLock;
use std::time::{Duration, SystemTime};

use itinera_transit::LiveMessage;
use itinera_transit::gtfs_realtime::FeedMessage;
use reqwest::Url;
use reqwest::blocking::{Client, Response};

use crate::state::TransitFeeds;

const LONGEST_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const CHECK_FOR_TIMETABLE_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
pub struct LiveFeed {
    zip: Option<String>,
    url: Url,
}

impl FromStr for LiveFeed {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let is_url = |text: &str| text.starts_with("https://") || text.starts_with("http://");
        let (zip, url) = match text.split_once('=') {
            Some((zip, url)) if !is_url(text) => (Some(zip.to_string()), url),
            _ => (None, text),
        };
        if !is_url(url) {
            return Err("expected an http or https URL, or <zip>=<URL>".to_string());
        }
        let url = url.parse().map_err(|error| format!("{error}"))?;
        Ok(Self { zip, url })
    }
}

impl fmt::Display for LiveFeed {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        // agencies put api keys in the query, and this text is logged
        let host = self.url.host_str().unwrap_or_default();
        write!(formatter, "{host}{}", self.url.path())
    }
}

impl LiveFeed {
    fn read(&self, client: &Client) -> Result<FeedMessage, String> {
        let response = client
            .get(self.url.clone())
            .send()
            .and_then(Response::error_for_status)
            .map_err(|error| with_causes(&error.without_url()))?;
        let mut body = Vec::new();
        response
            .take(LONGEST_RESPONSE_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|error| with_causes(&error))?;
        if body.len() as u64 > LONGEST_RESPONSE_BYTES {
            return Err(format!(
                "the response is longer than {LONGEST_RESPONSE_BYTES} bytes"
            ));
        }
        FeedMessage::read(&body)
    }
}

fn with_causes(error: &dyn Error) -> String {
    let causes = std::iter::successors(Some(error), |&error| error.source());
    let texts: Vec<String> = causes.map(ToString::to_string).collect();
    texts.join(": ")
}

pub(crate) fn keep_live_times_new(
    transit: &RwLock<TransitFeeds>,
    live_feeds: &[LiveFeed],
    read_every: Duration,
) {
    let client = Client::builder()
        .user_agent("itinera")
        .timeout(REQUEST_TIMEOUT)
        .build()
        .expect("the client has no setting that can fail");
    let mut last_messages: Vec<Option<LiveMessage>> = live_feeds.iter().map(|_| None).collect();
    let mut logged_problems = Vec::new();
    loop {
        let timetable = transit
            .read()
            .expect("no code panics with this lock")
            .network
            .clone();
        let Some(network) = timetable else {
            std::thread::sleep(CHECK_FOR_TIMETABLE_EVERY);
            continue;
        };

        let mut problems = Vec::new();
        for (feed, last_message) in live_feeds.iter().zip(&mut last_messages) {
            match feed.read(&client) {
                Ok(message) => {
                    *last_message = Some(LiveMessage {
                        source: feed.to_string(),
                        zip: feed.zip.clone(),
                        message,
                        read_at: SystemTime::now(),
                    });
                }
                Err(problem) => problems.push(format!("{feed}: {problem}")),
            }
        }
        let messages: Vec<&LiveMessage> = last_messages.iter().flatten().collect();
        problems.extend(network.apply_live(&messages, SystemTime::now()));
        for problem in &problems {
            if !logged_problems.contains(problem) {
                tracing::error!("live transit times not updated: {problem}");
            }
        }
        if problems.is_empty() && !logged_problems.is_empty() {
            tracing::info!("live transit times are updated again");
        }
        logged_problems = problems;
        std::thread::sleep(read_every);
    }
}
