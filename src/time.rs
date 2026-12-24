//! A day, a moment and an appointment, each in the form that the server uses.

use std::fmt;
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::Error;

const MICROS: i64 = 1_000_000;
const DAY: i64 = 86_400;

/// A day in the calendar, from the year 1 to 9999.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// Makes a date. It fails for a day that is not in the calendar.
    pub fn new(year: u16, month: u8, day: u8) -> Result<Self, Error> {
        let is_valid = (1..=9999).contains(&year) && (1..=days_in(year, month)).contains(&day);
        if is_valid { Ok(Date { year, month, day }) } else { Err(Error::refuse(WRONG_DATE)) }
    }

    /// The year, from 1 to 9999.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month, from 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, starting with 1.
    pub fn day(self) -> u8 {
        self.day
    }

    /// The days since 1970-01-01, with the usual method of a year that starts in March.
    fn days(self) -> i64 {
        let (month, day) = (i64::from(self.month), i64::from(self.day));
        let year = i64::from(self.year) - i64::from(month <= 2);
        let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + of_year
            - 719_468
    }

    /// Returns nothing outside the years 1 to 9999.
    fn from_days(days: i64) -> Option<Self> {
        let days = days + 719_468;
        let era = days.div_euclid(146_097);
        let of_era = days.rem_euclid(146_097);
        let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year + year / 4 - year / 100);
        let month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        let year = year + era * 400 + i64::from(month <= 2);
        Date::new(year.try_into().ok()?, month.try_into().ok()?, day.try_into().ok()?).ok()
    }
}

const WRONG_DATE: &str = "a date has the form 2026-01-31";
const WRONG_TIME: &str =
    "a time has the form 2026-01-31T09:00:00Z, with at most 6 digits after the seconds";

fn days_in(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

impl FromStr for Date {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        read_date(text).ok_or_else(|| Error::refuse(WRONG_DATE))
    }
}

fn read_date(text: &str) -> Option<Date> {
    let mut parts = text.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (month, day) = (digits(month, 2)?, digits(day, 2)?);
    Date::new(digits(year, 4)?.try_into().ok()?, month.try_into().ok()?, day.try_into().ok()?).ok()
}

/// Reads exactly this many digits.
fn digits(text: &str, count: usize) -> Option<i64> {
    let is_number = text.len() == count && text.bytes().all(|c| c.is_ascii_digit());
    if is_number { text.parse().ok() } else { None }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Hides the value, as each type with data does.
impl fmt::Debug for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Date")
    }
}

/// A moment, exact to the microsecond, from the year 1 to 9999. The text is in UTC.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    micros: i64,
}

impl Timestamp {
    /// Makes a moment from the microseconds since 1970-01-01T00:00:00Z.
    pub fn from_unix_micros(micros: i64) -> Result<Self, Error> {
        match Date::from_days(micros.div_euclid(DAY * MICROS)) {
            Some(_) => Ok(Timestamp { micros }),
            None => Err(Error::refuse("the year of a time must be from 1 to 9999")),
        }
    }

    /// The microseconds since 1970-01-01T00:00:00Z.
    pub fn unix_micros(self) -> i64 {
        self.micros
    }

    /// The present moment.
    pub fn now() -> Result<Self, Error> {
        SystemTime::now().try_into()
    }
}

/// Removes the part below a microsecond, because the server does not keep it.
impl TryFrom<SystemTime> for Timestamp {
    type Error = Error;

    fn try_from(time: SystemTime) -> Result<Self, Error> {
        let micros = match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_micros()).ok(),
            Err(before) => {
                let before = before.duration();
                let is_exact = before.subsec_nanos() % 1000 == 0;
                i64::try_from(before.as_micros()).ok().map(|micros| -micros - i64::from(!is_exact))
            }
        };
        micros
            .ok_or_else(|| Error::refuse("the year of a time must be from 1 to 9999"))
            .and_then(Self::from_unix_micros)
    }
}

impl TryFrom<Timestamp> for SystemTime {
    type Error = Error;

    fn try_from(time: Timestamp) -> Result<Self, Error> {
        let distance = Duration::from_micros(time.micros.unsigned_abs());
        let found = if time.micros < 0 {
            UNIX_EPOCH.checked_sub(distance)
        } else {
            UNIX_EPOCH.checked_add(distance)
        };
        found.ok_or_else(|| Error::refuse("the clock of this system does not have this time"))
    }
}

impl FromStr for Timestamp {
    type Err = Error;

    /// Reads the form of RFC 3339, with `Z` or an offset such as `+02:00`.
    fn from_str(text: &str) -> Result<Self, Error> {
        read_timestamp(text).ok_or_else(|| Error::refuse(WRONG_TIME))
    }
}

fn read_timestamp(text: &str) -> Option<Timestamp> {
    let (date, rest) = text.split_once('T')?;
    let (clock, offset) = match rest.strip_suffix('Z') {
        Some(clock) => (clock, 0),
        None => {
            let (clock, offset) = rest.split_at_checked(rest.len().checked_sub(6)?)?;
            let sign = if offset.starts_with('+') { 1 } else { -1 };
            let (hours, minutes) = offset.strip_prefix(['+', '-'])?.split_once(':')?;
            let (hours, minutes) = (digits(hours, 2)?, digits(minutes, 2)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            (clock, sign * (hours * 3600 + minutes * 60))
        }
    };
    let (clock, fraction) = match clock.split_once('.') {
        Some((clock, fraction)) => (clock, read_fraction(fraction)?),
        None => (clock, 0),
    };
    let seconds = read_date(date)?.days() * DAY + read_clock(clock)? - offset;
    Timestamp::from_unix_micros(seconds * MICROS + fraction).ok()
}

/// Reads the digits after the seconds. A digit that the client would lose is an error.
fn read_fraction(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let kept = text.trim_end_matches('0');
    if kept.len() > 6 { None } else { digits(&format!("{kept:0<6}"), 6) }
}

/// Returns the seconds of a day for a text such as `09:30:00`.
fn read_clock(text: &str) -> Option<i64> {
    let mut parts = text.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    let (hours, minutes, seconds) = (digits(hours, 2)?, digits(minutes, 2)?, digits(seconds, 2)?);
    let is_valid = parts.next().is_none() && hours < 24 && minutes < 60 && seconds < 60;
    is_valid.then_some(hours * 3600 + minutes * 60 + seconds)
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.micros.div_euclid(MICROS);
        let fraction = self.micros.rem_euclid(MICROS);
        let of_day = seconds.rem_euclid(DAY);
        // The constructor checked the year.
        let date = Date::from_days(seconds.div_euclid(DAY)).ok_or(fmt::Error)?;
        write!(f, "{date}T{:02}:{:02}:{:02}", of_day / 3600, of_day / 60 % 60, of_day % 60)?;
        if fraction > 0 {
            write!(f, ".{}", format!("{fraction:06}").trim_end_matches('0'))?;
        }
        f.write_str("Z")
    }
}

/// Hides the value.
impl fmt::Debug for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Timestamp")
    }
}

/// A local time with its own time zone.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Appointment {
    /// What a clock on the wall shows, such as `2027-05-03T09:00`.
    pub local: String,
    /// A name such as `Europe/Paris`.
    pub zone: String,
}

impl Appointment {
    /// Makes an appointment. The server checks the two texts.
    pub fn new(local: impl Into<String>, zone: impl Into<String>) -> Self {
        Appointment { local: local.into(), zone: zone.into() }
    }
}

impl FromStr for Appointment {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        text.strip_suffix(']')
            .and_then(|text| text.split_once('['))
            .filter(|(local, zone)| !local.is_empty() && !zone.is_empty())
            .map(|(local, zone)| Appointment::new(local, zone))
            .ok_or_else(|| {
                Error::refuse("an appointment has the form 2027-05-03T09:00:00[Europe/Paris]")
            })
    }
}

/// Writes `2027-05-03T09:00:00[Europe/Paris]`. `local` can be without the seconds.
impl fmt::Display for Appointment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has_no_seconds = self.local.split_once('T').is_some_and(|(date, clock)| {
            read_date(date).is_some()
                && clock.len() == 5
                && read_clock(&format!("{clock}:00")).is_some()
        });
        let seconds = if has_no_seconds { ":00" } else { "" };
        write!(f, "{}{seconds}[{}]", self.local, self.zone)
    }
}

/// Hides the value.
impl fmt::Debug for Appointment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Appointment")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_day_has_one_number() {
        let (first, last) = (Date::new(1, 1, 1).unwrap(), Date::new(9999, 12, 31).unwrap());
        assert_eq!((first.days(), last.days()), (-719_162, 2_932_896));
        assert_eq!(Date::new(1970, 1, 1).unwrap().days(), 0);
        let mut previous = None;
        for days in first.days()..=last.days() {
            let date = Date::from_days(days).unwrap();
            assert_eq!(date.days(), days);
            assert!(previous < Some(date));
            previous = Some(date);
        }
        assert!(Date::from_days(first.days() - 1).is_none());
        assert!(Date::from_days(last.days() + 1).is_none());
        assert!(Timestamp::from_unix_micros(i64::MIN).is_err());
        assert!(Timestamp::from_unix_micros(i64::MAX).is_err());
    }
}
