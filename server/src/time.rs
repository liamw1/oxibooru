use crate::unit;
use diesel::deserialize::{FromSql, FromSqlRow};
use diesel::expression::AsExpression;
use diesel::pg::{Pg, PgValue};
use diesel::serialize::{Output, ToSql};
use diesel::sql_types::Timestamptz;
use diesel::{deserialize, serialize};
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::fmt::{Display, Formatter};
use std::ops::{Add, Deref, DerefMut, Sub};
use time::error::ComponentRange;
use time::format_description::well_known::Rfc3339;
use time::serde::rfc3339;
use time::{Date, Duration, Month, OffsetDateTime, PrimitiveDateTime};
use tracing::info;
use utoipa::ToSchema;

pub const BUILD_DATE: DateTime = build_date();

/// Used for timing things. Prints how long the object lived when dropped.
pub struct Timer<'a> {
    name: &'a str,
    start: std::time::Instant,
}

impl<'a> Timer<'a> {
    #[must_use]
    pub fn new(name: &'a str) -> Self {
        Self {
            name,
            start: std::time::Instant::now(),
        }
    }
}

impl Drop for Timer<'_> {
    fn drop(&mut self) {
        let elasped_time = unit::format_duration(self.start.elapsed());
        info!("{} took {elasped_time}", self.name);
    }
}

/// A wrapper for [`OffsetDateTime`] that serializes/deserializes according to RFC 3339.
#[allow(clippy::unsafe_derive_deserialize)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, AsExpression, FromSqlRow, ToSchema,
)]
#[diesel(sql_type = Timestamptz)]
#[schema(description = "A RFC 3339 formatted datetime string")]
pub struct DateTime(#[serde(with = "rfc3339")] OffsetDateTime);

impl DateTime {
    pub fn now() -> Self {
        OffsetDateTime::now_utc().into()
    }

    pub fn today_utc() -> Self {
        Self::now().date().midnight().assume_utc().into()
    }

    pub fn yesterday_utc() -> Self {
        Self::now()
            .date()
            .previous_day()
            .unwrap_or(Date::MIN)
            .midnight()
            .assume_utc()
            .into()
    }

    pub fn tomorrow_utc() -> Self {
        Self::now()
            .date()
            .next_day()
            .unwrap_or(Date::MAX)
            .midnight()
            .assume_utc()
            .into()
    }

    pub fn from_date(year: i32, month: Month, day: u8) -> Result<Self, ComponentRange> {
        let date = Date::from_calendar_date(year, month, day)?;
        let date_time = Date::midnight(date);
        let utc_time = PrimitiveDateTime::assume_utc(date_time);
        Ok(Self(utc_time))
    }

    pub fn current_date() -> Date {
        DateTime::now().date()
    }

    #[cfg(test)]
    pub const fn test_date() -> Self {
        Self(time::macros::datetime!(2008-09-15 0:00 UTC))
    }
}

impl Deref for DateTime {
    type Target = OffsetDateTime;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for DateTime {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Add<Duration> for DateTime {
    type Output = DateTime;
    fn add(self, rhs: Duration) -> Self::Output {
        DateTime(self.0 + rhs)
    }
}

impl Sub for DateTime {
    type Output = Duration;
    fn sub(self, rhs: Self) -> Self::Output {
        self.0 - rhs.0
    }
}

impl Sub<Duration> for DateTime {
    type Output = DateTime;
    fn sub(self, rhs: Duration) -> Self::Output {
        DateTime(self.0 - rhs)
    }
}

impl Display for DateTime {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let formatted_datetime = self.0.format(&Rfc3339).ok().ok_or(std::fmt::Error)?;
        f.write_str(&formatted_datetime)
    }
}

impl From<OffsetDateTime> for DateTime {
    fn from(value: OffsetDateTime) -> Self {
        Self(value)
    }
}

impl ToSql<Timestamptz, Pg> for DateTime {
    fn to_sql<'a>(&'a self, out: &mut Output<'a, '_, Pg>) -> serialize::Result {
        <OffsetDateTime as ToSql<Timestamptz, Pg>>::to_sql(self, out)
    }
}

impl FromSql<Timestamptz, Pg> for DateTime {
    fn from_sql(value: PgValue<'_>) -> deserialize::Result<Self> {
        OffsetDateTime::from_sql(value).map(DateTime)
    }
}

pub fn since(time: impl Borrow<DateTime>) -> String {
    describe_age(DateTime::now() - *time.borrow())
}

/// Rounds `age` to the nearest whole unit, moving up a unit when rounding reaches the next one.
fn describe_age(age: Duration) -> String {
    const SECOND: f64 = 1.0;
    const MINUTE: f64 = 60.0;
    const HOUR: f64 = 60.0 * MINUTE;
    const DAY: f64 = 24.0 * HOUR;
    const YEAR: f64 = 365.25 * DAY;
    const MONTH: f64 = YEAR / 12.0;
    const UNITS: [(f64, f64, &str, &str); 6] = [
        (SECOND, MINUTE, "just now", "seconds"),
        (MINUTE, HOUR, "a minute ago", "minutes"),
        (HOUR, DAY, "an hour ago", "hours"),
        (DAY, MONTH, "yesterday", "days"),
        (MONTH, YEAR, "a month ago", "months"),
        (YEAR, f64::INFINITY, "a year ago", "years"),
    ];

    let seconds = age.as_seconds_f64().max(0.0);
    for (unit, next_unit, singular, plural) in UNITS {
        let count = (seconds / unit).round();
        if count < next_unit / unit {
            return if count <= 1.0 {
                String::from(singular)
            } else {
                format!("{count} {plural} ago")
            };
        }
    }
    String::from("from time immemorial")
}

// Import stash build timestamp
include!(concat!(env!("OUT_DIR"), "/build_timestamp.rs"));

const fn build_date() -> DateTime {
    let Ok(time) = OffsetDateTime::from_unix_timestamp(BUILD_TIMESTAMP) else {
        panic!("Invalid build timestamp")
    };
    DateTime(time)
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn age_description() {
        let cases = [
            (Duration::seconds(-5), "just now"),
            (Duration::seconds(0), "just now"),
            (Duration::seconds(1), "just now"),
            (Duration::seconds(2), "2 seconds ago"),
            (Duration::seconds(59), "59 seconds ago"),
            (Duration::seconds(60), "a minute ago"),
            (Duration::seconds(90), "2 minutes ago"),
            (Duration::seconds(59 * 60 + 40), "an hour ago"),
            (Duration::minutes(150), "3 hours ago"),
            (Duration::minutes(23 * 60 + 36), "yesterday"),
            (Duration::hours(47), "2 days ago"),
            (Duration::days(30), "30 days ago"),
            (Duration::days(31), "a month ago"),
            (Duration::days(81), "3 months ago"),
            (Duration::days(345), "11 months ago"),
            (Duration::days(360), "a year ago"),
            (Duration::days(365 + 330), "2 years ago"),
            (Duration::days(365 * 10), "10 years ago"),
        ];
        for (age, expected) in cases {
            assert_eq!(describe_age(age), expected, "{age}");
        }
    }
}
