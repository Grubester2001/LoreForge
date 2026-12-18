//! Reading dates the way Calibre does, shared by the formats that store them as text.

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;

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
