//! Calendar periods in the device's local time, as Unix-second ranges.

use chrono::{Datelike, Days, Months, NaiveDate};

use super::{Period, PeriodKind, Range};

const DAY: i64 = 86_400;

fn local_date(ts: i64, utc_offset_secs: i32) -> Option<NaiveDate> {
    chrono::DateTime::from_timestamp(ts + i64::from(utc_offset_secs), 0).map(|d| d.date_naive())
}

fn unix(date: NaiveDate, utc_offset_secs: i32) -> i64 {
    date.and_time(chrono::NaiveTime::MIN).and_utc().timestamp() - i64::from(utc_offset_secs)
}

/// The first day of `period` and of the one after it, local time.
fn bounds(period: Period, now: i64) -> Option<(NaiveDate, NaiveDate)> {
    let today = local_date(now, period.utc_offset_secs)?;
    match period.kind {
        PeriodKind::Week => {
            let monday = today.checked_sub_days(Days::new(u64::from(today.weekday().num_days_from_monday())))?;
            let start = monday.checked_sub_days(Days::new(7 * u64::from(period.offset)))?;
            Some((start, start.checked_add_days(Days::new(7))?))
        }
        PeriodKind::Month => {
            let start = today.with_day(1)?.checked_sub_months(Months::new(period.offset))?;
            Some((start, start.checked_add_months(Months::new(1))?))
        }
        PeriodKind::Year => {
            let year = today.year().checked_sub(i32::try_from(period.offset).ok()?)?;
            Some((NaiveDate::from_ymd_opt(year, 1, 1)?, NaiveDate::from_ymd_opt(year + 1, 1, 1)?))
        }
    }
}

/// `None` when the offset reaches past what a calendar can hold.
pub fn range(period: Period, now: i64) -> Option<Range> {
    let (start, end) = bounds(period, now)?;
    Some(Range { from: unix(start, period.utc_offset_secs), to: unix(end, period.utc_offset_secs) })
}

/// The bars of the period chart: days for a week or month, months for a year.
pub fn buckets(period: Period, now: i64) -> Option<Vec<Range>> {
    let (start, end) = bounds(period, now)?;
    let off = period.utc_offset_secs;
    if period.kind == PeriodKind::Year {
        return (0..12)
            .map(|m| {
                let from = start.checked_add_months(Months::new(m))?;
                Some(Range { from: unix(from, off), to: unix(from.checked_add_months(Months::new(1))?, off) })
            })
            .collect();
    }
    let from = unix(start, off);
    let days = (end - start).num_days();
    Some((0..days).map(|d| Range { from: from + d * DAY, to: from + (d + 1) * DAY }).collect())
}

/// The points of the genre chart, oldest first: 8 weeks, 6 months or 5 years ending with `period`.
pub fn genre_periods(period: Period) -> Vec<Period> {
    let points = match period.kind {
        PeriodKind::Week => 8,
        PeriodKind::Month => 6,
        PeriodKind::Year => 5,
    };
    (0..points).rev().map(|back| Period { offset: period.offset.saturating_add(back), ..period }).collect()
}

/// Local hour of day, 0 to 23.
pub fn local_hour(ts: i64, utc_offset_secs: i32) -> usize {
    ((ts + i64::from(utc_offset_secs)).rem_euclid(DAY) / 3600) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, off: i32) -> i64 {
        NaiveDate::from_ymd_opt(y, m, d).and_then(|d| d.and_hms_opt(h, 0, 0)).map_or(0, |t| t.and_utc().timestamp()) - i64::from(off)
    }

    fn p(kind: PeriodKind, offset: u32, utc_offset_secs: i32) -> Period {
        Period { kind, offset, utc_offset_secs }
    }

    const CET: i32 = 3600;
    const NYC: i32 = -5 * 3600;

    #[test]
    fn week_starts_on_local_monday() {
        // Saturday 28 Nov 2026, 10:00 in Madrid.
        let now = at(2026, 11, 28, 10, CET);
        assert_eq!(range(p(PeriodKind::Week, 0, CET), now), Some(Range { from: at(2026, 11, 23, 0, CET), to: at(2026, 11, 30, 0, CET) }));
        assert_eq!(range(p(PeriodKind::Week, 2, CET), now), Some(Range { from: at(2026, 11, 9, 0, CET), to: at(2026, 11, 16, 0, CET) }));
        // Monday 00:30 local is already the new week, Sunday 23:30 is not.
        let monday = at(2026, 11, 30, 0, CET) + 1800;
        assert_eq!(range(p(PeriodKind::Week, 0, CET), monday).map(|r| r.from), Some(at(2026, 11, 30, 0, CET)));
        assert_eq!(range(p(PeriodKind::Week, 0, CET), monday - 3600).map(|r| r.from), Some(at(2026, 11, 23, 0, CET)));
    }

    #[test]
    fn negative_utc_offset_uses_the_local_day() {
        // Monday 30 Nov 03:00 UTC is still Sunday evening in New York.
        let now = at(2026, 11, 30, 3, 0);
        let week = range(p(PeriodKind::Week, 0, NYC), now);
        assert_eq!(week, Some(Range { from: at(2026, 11, 23, 0, NYC), to: at(2026, 11, 30, 0, NYC) }));
        assert_eq!(week.map(|r| r.from), Some(at(2026, 11, 23, 5, 0)));
        // 1 Dec 02:00 UTC is still November there.
        let month = range(p(PeriodKind::Month, 0, NYC), at(2026, 12, 1, 2, 0));
        assert_eq!(month, Some(Range { from: at(2026, 11, 1, 0, NYC), to: at(2026, 12, 1, 0, NYC) }));
    }

    #[test]
    fn months_and_years_cross_their_boundaries() {
        let now = at(2026, 1, 15, 12, CET);
        assert_eq!(range(p(PeriodKind::Month, 0, CET), now), Some(Range { from: at(2026, 1, 1, 0, CET), to: at(2026, 2, 1, 0, CET) }));
        assert_eq!(range(p(PeriodKind::Month, 1, CET), now), Some(Range { from: at(2025, 12, 1, 0, CET), to: at(2026, 1, 1, 0, CET) }));
        assert_eq!(range(p(PeriodKind::Month, 13, CET), now), Some(Range { from: at(2024, 12, 1, 0, CET), to: at(2025, 1, 1, 0, CET) }));
        assert_eq!(range(p(PeriodKind::Year, 1, CET), now), Some(Range { from: at(2025, 1, 1, 0, CET), to: at(2026, 1, 1, 0, CET) }));
        // A week can straddle two years.
        assert_eq!(range(p(PeriodKind::Week, 2, CET), now), Some(Range { from: at(2025, 12, 29, 0, CET), to: at(2026, 1, 5, 0, CET) }));
        assert_eq!(range(p(PeriodKind::Year, u32::MAX, CET), now), None);
    }

    #[test]
    fn buckets_are_days_or_months() {
        let now = at(2026, 2, 10, 12, CET);
        let feb = buckets(p(PeriodKind::Month, 0, CET), now).unwrap_or_default();
        assert_eq!(feb.len(), 28);
        assert_eq!(feb.first().map(|b| b.from), Some(at(2026, 2, 1, 0, CET)));
        assert_eq!(feb.last().map(|b| b.to), Some(at(2026, 3, 1, 0, CET)));
        assert_eq!(buckets(p(PeriodKind::Week, 0, CET), now).map(|b| b.len()), Some(7));
        let year = buckets(p(PeriodKind::Year, 0, CET), now).unwrap_or_default();
        assert_eq!(year.len(), 12);
        assert_eq!(year[1], Range { from: at(2026, 2, 1, 0, CET), to: at(2026, 3, 1, 0, CET) });
    }

    #[test]
    fn genre_points_end_with_the_period() {
        let offsets = |kind| genre_periods(p(kind, 1, 0)).iter().map(|g| g.offset).collect::<Vec<_>>();
        assert_eq!(offsets(PeriodKind::Week), [8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(offsets(PeriodKind::Month), [6, 5, 4, 3, 2, 1]);
        assert_eq!(offsets(PeriodKind::Year), [5, 4, 3, 2, 1]);
    }

    #[test]
    fn hours_follow_local_time() {
        assert_eq!(local_hour(at(2026, 11, 28, 23, 0), CET), 0);
        assert_eq!(local_hour(at(2026, 11, 28, 2, 0), NYC), 21);
    }
}
