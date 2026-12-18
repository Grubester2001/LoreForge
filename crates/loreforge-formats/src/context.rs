//! How dates without a time zone, month or day are read.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// The time zone and date that dates without a time zone or a day are read with.
#[derive(Debug, Clone)]
pub struct ReadContext {
    /// The zone of local times written without an offset.
    pub(crate) time_zone: TimeZone,
    /// Today's date in that zone, for dates written without a month.
    pub(crate) today: Date,
}

impl ReadContext {
    /// The system time zone and today's date.
    #[must_use]
    pub fn now() -> Self {
        Self::at(Timestamp::now(), TimeZone::system())
    }

    /// A fixed moment and time zone, for reproducible results.
    ///
    /// # Arguments
    ///
    /// * `now` - The moment that gives "today".
    /// * `time_zone` - The zone of dates written without one (in EPUB 2 files).
    #[must_use]
    pub fn at(now: Timestamp, time_zone: TimeZone) -> Self {
        let today = time_zone.to_datetime(now).date();
        Self { time_zone, today }
    }
}
