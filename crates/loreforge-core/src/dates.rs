//! Reading dates the way Calibre does, shared by the book formats that store them as text,
//! file names and downloaded metadata.

use std::sync::LazyLock;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use regex::Regex;

/// A date with the month written out: "August 1, 1978", "1 Aug. 1978", "May 1987" or "May".
static WRITTEN_DATE: LazyLock<Regex> = LazyLock::new(|| {
    // A literal pattern known to compile; `LazyLock` builds it once on first use.
    Regex::new(r"(?i)^(?:(\d{1,2})\s+)?([a-z]+)\.?(?:\s+(?:(\d{1,2}),?\s+)?(\d{4}))?$")
        .expect("valid regular expression")
});

/// Parse a date such as `1965`, `1965-08`, `1965-08-02`, `1965-08-02T10:00:00` or a full
/// timestamp with an offset.
///
/// A value without an offset is taken in `naive_zone`. As in Calibre, a missing day becomes the
/// 15th and a missing month the current month (`today`'s).
#[must_use]
pub fn parse_date(text: &str, naive_zone: &TimeZone, today: Date) -> Option<Timestamp> {
    let text = text.trim();
    if let Ok(timestamp) = text.parse::<Timestamp>() {
        return Some(timestamp);
    }
    if let Ok(datetime) = text.parse::<DateTime>() {
        return in_zone(datetime, naive_zone);
    }
    let mut parts = text.split('-');
    let year: i16 = parts.next()?.parse().ok()?;
    let month: i8 = match parts.next() {
        Some(month) => month.parse().ok()?,
        None => today.month(),
    };
    if parts.next().is_some() {
        return None;
    }
    in_zone(
        Date::new(year, month, 15)
            .ok()?
            .to_datetime(jiff::civil::Time::midnight()),
        naive_zone,
    )
}

/// Parse a date as [`parse_date`] does, or else one with an English month name: "August 1,
/// 1978", "1 Aug. 1978", "May 1987", "May" (a missing day is the 15th and a missing year this
/// year, as in Calibre).
///
/// # Arguments
///
/// * `text` - The date.
/// * `naive_zone` - The zone of a date without an offset.
/// * `today` - The current date, whose month and year stand in for missing ones.
///
/// # Returns
///
/// The moment, or `None` if `text` is not a date in one of these forms.
///
/// # Examples
///
/// ```
/// use jiff::civil::date;
/// use jiff::tz::TimeZone;
/// use loreforge_core::dates::parse_written_date;
///
/// let today = date(2026, 12, 18);
/// let parsed = parse_written_date("May 1987", &TimeZone::UTC, today).map(|time| time.to_string());
/// assert_eq!(parsed.as_deref(), Some("1987-05-15T00:00:00Z"));
/// ```
#[must_use]
pub fn parse_written_date(text: &str, naive_zone: &TimeZone, today: Date) -> Option<Timestamp> {
    if let Some(parsed) = parse_date(text, naive_zone, today) {
        return Some(parsed);
    }
    let caps = WRITTEN_DATE.captures(text.trim())?;
    let month = month_number(&caps[2])?;
    let day = caps.get(1).or_else(|| caps.get(3)).map(|day| day.as_str());
    let year = caps
        .get(4)
        .map_or_else(|| today.year().to_string(), |year| year.as_str().to_owned());
    match day {
        Some(day) => parse_date(&format!("{year}-{month:02}-{day:0>2}"), naive_zone, today),
        None => parse_date(&format!("{year}-{month:02}"), naive_zone, today),
    }
}

/// Parse a date that has no time of day, as Calibre's `parse_only_date` does for dates read from
/// file names: in UTC, by [`parse_written_date`], then moved off the first and last day of the
/// month (the 1st becomes the 2nd, the last day the day before) so that no time zone can shift
/// it into another month.
///
/// # Arguments
///
/// * `text` - The date.
/// * `today` - The current date, whose month and year stand in for missing ones.
///
/// # Returns
///
/// The moment (midnight UTC), or `None` if `text` is not a date.
///
/// # Examples
///
/// ```
/// use jiff::civil::date;
/// use loreforge_core::dates::parse_only_date;
///
/// let parsed = parse_only_date("1951-06-01", date(2026, 12, 18)).map(|time| time.to_string());
/// assert_eq!(parsed.as_deref(), Some("1951-06-02T00:00:00Z"));
/// ```
#[must_use]
pub fn parse_only_date(text: &str, today: Date) -> Option<Timestamp> {
    let parsed = parse_written_date(text, &TimeZone::UTC, today)?;
    let date = TimeZone::UTC.to_datetime(parsed).date();
    let mut day = date.day();
    // Calibre compares month numbers, so December 31st (followed by January) stays put.
    if date
        .tomorrow()
        .is_ok_and(|next| next.month() > date.month())
    {
        day -= 1;
    }
    if day == 1 {
        day = 2;
    }
    let fixed = date.with().day(day).build().ok()?;
    in_zone(
        fixed.to_datetime(jiff::civil::Time::midnight()),
        &TimeZone::UTC,
    )
}

/// The number of an English month name or its abbreviation (three letters or more).
fn month_number(name: &str) -> Option<u8> {
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let name = name.to_lowercase();
    if name.len() < 3 {
        return None;
    }
    let position = MONTHS.iter().position(|month| month.starts_with(&name))?;
    u8::try_from(position + 1).ok()
}

fn in_zone(datetime: DateTime, zone: &TimeZone) -> Option<Timestamp> {
    zone.to_ambiguous_zoned_datetime(datetime)
        .compatible()
        .ok()
        .map(|zoned| zoned.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn central() -> TimeZone {
        TimeZone::fixed(jiff::tz::offset(-5))
    }

    fn parsed(text: &str) -> Option<String> {
        parse_date(text, &central(), jiff::civil::date(2026, 12, 17)).map(|time| time.to_string())
    }

    #[test]
    fn dates_without_time_avoid_month_edges_like_calibre() {
        // Each expected value is what Calibre's `parse_only_date` gave (on 2026-12-18).
        let today = jiff::civil::date(2026, 12, 18);
        let parsed = |text| parse_only_date(text, today).map(|time| time.to_string());
        assert_eq!(
            parsed("1951-06-01").as_deref(),
            Some("1951-06-02T00:00:00Z")
        );
        assert_eq!(
            parsed("1951-06-30").as_deref(),
            Some("1951-06-29T00:00:00Z")
        );
        assert_eq!(
            parsed("1951-12-31").as_deref(),
            Some("1951-12-31T00:00:00Z")
        );
        assert_eq!(parsed("1969-10").as_deref(), Some("1969-10-15T00:00:00Z"));
        assert_eq!(parsed("May").as_deref(), Some("2026-05-15T00:00:00Z"));
        assert_eq!(parsed("nodate"), None);
    }

    #[test]
    fn dates_follow_calibre() {
        // Each expected value is what `ebook-meta --to-opf` gave for the same `dc:date` at the
        // same offset (UTC-5 in August; the year-only case borrows today's month).
        assert_eq!(
            parsed("2012-08-07").as_deref(),
            Some("2012-08-07T05:00:00Z")
        );
        assert_eq!(parsed("1965-08").as_deref(), Some("1965-08-15T05:00:00Z"));
        assert_eq!(parsed("1965").as_deref(), Some("1965-12-15T05:00:00Z"));
        assert_eq!(
            parsed("2012-08-07T23:30:00-05:00").as_deref(),
            Some("2012-08-08T04:30:00Z")
        );
        assert_eq!(
            parsed("2012-08-07T10:00:00").as_deref(),
            Some("2012-08-07T15:00:00Z")
        );
        assert_eq!(parsed("not a date"), None);
        assert_eq!(parsed("1965-13"), None);
    }
}
