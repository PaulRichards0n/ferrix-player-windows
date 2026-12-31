//! Platform-independent core: models, parsers, guide index and persistence.
//!
//! Everything in this module is plain Rust (no Win32), so it is unit tested on
//! the host just like the Android app's pure-JVM classes.

pub mod epg;
pub mod json;
pub mod local;
pub mod logo;
pub mod m3u;
pub mod search;
pub mod store;
pub mod xmltv;
pub mod xtream;

use std::time::{SystemTime, UNIX_EPOCH};

pub use epg::Epg;
pub use json::Json;
pub use store::Store;

/// One playlist source (imported M3U file or Xtream Codes account).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub host: String,
    pub username: String,
    pub password: String,
}

impl Source {
    pub const KIND_M3U: &'static str = "m3u";
    pub const KIND_XTREAM: &'static str = "xtream";

    pub fn is_xtream(&self) -> bool {
        self.kind == Self::KIND_XTREAM
    }
}

/// One playable live channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub tvg_id: String,
    pub name: String,
    pub logo: String,
    pub group: String,
    pub url: String,
    pub number: i64,
}

impl Channel {
    pub fn display_group(&self) -> &str {
        if self.group.is_empty() {
            "Ungrouped"
        } else {
            &self.group
        }
    }
}

/// One XMLTV programme entry. Times are epoch milliseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Programme {
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub start: i64,
    pub stop: i64,
}

impl Programme {
    pub fn covers(&self, millis: i64) -> bool {
        millis >= self.start && millis < self.stop
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year as i64 - 1 } else { year as i64 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Convert a civil UTC time plus a timezone offset (minutes) to epoch millis.
pub fn civil_to_epoch_ms(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    offset_minutes: i64,
) -> i64 {
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour as i64 * 3_600 + minute as i64 * 60 + second as i64;
    (seconds - offset_minutes * 60) * 1_000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_math() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_to_epoch_ms(1970, 1, 1, 0, 0, 0, 0), 0);
        assert_eq!(civil_to_epoch_ms(2024, 1, 1, 0, 0, 0, 0), 1_704_067_200_000);
        assert_eq!(
            civil_to_epoch_ms(2024, 1, 1, 1, 0, 0, 60),
            1_704_067_200_000
        );
    }
}
