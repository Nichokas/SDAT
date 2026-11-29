//! The Stats page's words and numbers, in plain English like the mobile apps' `StatsFmt`: the Tonearm catalogs the
//! rest of the desktop app translates from have none of these strings.

use chrono::{DateTime, Datelike, FixedOffset, Months, NaiveDate};
use tonearm_core::lastfm_stats::{FingerprintKind, FriendStats, PeriodKind, Range};

const DAY: i64 = 86_400;

pub fn count(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Percent change from `previous`, or `None` when there is nothing to compare with.
pub fn change(value: u32, previous: u32) -> Option<i32> {
    (previous != 0).then(|| ((f64::from(value) - f64::from(previous)) / f64::from(previous) * 100.0).round() as i32)
}

pub fn signed(percent: i32) -> String {
    match percent {
        p if p > 0 => format!("+{p}%"),
        p if p < 0 => format!("−{}%", -p),
        _ => "0%".into(),
    }
}

pub fn unit(kind: PeriodKind) -> &'static str {
    match kind {
        PeriodKind::Week => "week",
        PeriodKind::Month => "month",
        PeriodKind::Year => "year",
    }
}

/// The period the page compares with: "Last week" from this week, else "Previous week", since the core compares
/// each period with the one before it.
pub fn previous(kind: PeriodKind, offset: u32) -> String {
    format!("{} {}", if offset == 0 { "Last" } else { "Previous" }, unit(kind))
}

/// The header's title: "This week", "Last month", "3 weeks ago", "September", "2024".
pub fn title(kind: PeriodKind, offset: u32, today: NaiveDate) -> String {
    match (offset, kind) {
        (0, _) => format!("This {}", unit(kind)),
        (1, _) => format!("Last {}", unit(kind)),
        (n, PeriodKind::Week) => format!("{n} weeks ago"),
        (n, PeriodKind::Month) => today
            .with_day(1)
            .and_then(|d| d.checked_sub_months(Months::new(n)))
            .map_or_else(String::new, |d| d.format("%B").to_string()),
        (n, PeriodKind::Year) => (today.year() - n as i32).to_string(),
    }
}

/// The days of `range`, last day included: "23 – 29 Nov 2026", "30 Nov – 6 Dec 2026", "29 Dec 2025 – 4 Jan 2026".
pub fn range(range: Range, zone: FixedOffset) -> String {
    let first = date(range.from, zone);
    let last = date(range.to - DAY, zone);
    if first.year() != last.year() {
        format!("{} – {}", first.format("%-d %b %Y"), last.format("%-d %b %Y"))
    } else if first.month() != last.month() {
        format!("{} – {}", first.format("%-d %b"), last.format("%-d %b %Y"))
    } else {
        format!("{} – {}", first.day(), last.format("%-d %b %Y"))
    }
}

pub fn duration(secs: u64) -> String {
    let mins = secs / 60;
    let (days, hours) = (mins / (24 * 60), mins / 60 % 24);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {} min", mins % 60)
    } else {
        format!("{mins} min")
    }
}

/// "7 PM", or "19:00" on a 24-hour clock.
pub fn hour(h: usize, is24: bool) -> String {
    if is24 { format!("{h:02}:00") } else { format!("{} {}", twelve(h), meridiem(h)) }
}

/// The hour from `h` to the next: "7–8 PM", "11 AM–12 PM", or "19–20".
pub fn hour_span(h: usize, is24: bool) -> String {
    let next = (h + 1) % 24;
    if is24 {
        format!("{h:02}–{next:02}")
    } else if meridiem(h) == meridiem(next) {
        format!("{}–{} {}", twelve(h), twelve(next), meridiem(h))
    } else {
        format!("{} {}–{} {}", twelve(h), meridiem(h), twelve(next), meridiem(next))
    }
}

fn twelve(h: usize) -> usize {
    if h.is_multiple_of(12) { 12 } else { h % 12 }
}

fn meridiem(h: usize) -> &'static str {
    if h < 12 { "AM" } else { "PM" }
}

pub fn ordinal(n: u32) -> String {
    let suffix = match (n % 100, n % 10) {
        (11..=13, _) => "th",
        (_, 1) => "st",
        (_, 2) => "nd",
        (_, 3) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Under a bar of the period chart: the weekday, every seventh day of a month, or a month's initial.
pub fn bucket_label(kind: PeriodKind, from: i64, zone: FixedOffset) -> String {
    let day = date(from, zone);
    match kind {
        PeriodKind::Week => day.format("%a").to_string(),
        PeriodKind::Month if day.day() % 7 == 1 => day.day().to_string(),
        PeriodKind::Month => String::new(),
        PeriodKind::Year => day.format("%B").to_string().chars().take(1).collect(),
    }
}

/// The busiest bar: "Mon 24 Nov", or "March" for a year.
pub fn bucket_name(kind: PeriodKind, from: i64, zone: FixedOffset) -> String {
    let day = date(from, zone);
    day.format(if kind == PeriodKind::Year { "%B" } else { "%a %-d %b" }).to_string()
}

/// Scrobbles per day over the part of `range` that has passed by `now`, in Unix seconds.
pub fn daily_average(scrobbles: u32, range: Range, now: i64) -> u32 {
    let days = ((now.min(range.to) - range.from + DAY - 1) / DAY).max(1);
    (f64::from(scrobbles) / days as f64).round() as u32
}

/// "Last 8 weeks": the span of the genre chart.
pub fn genre_span(kind: PeriodKind, points: usize) -> String {
    format!("Last {points} {}s", unit(kind))
}

pub fn fingerprint_label(kind: FingerprintKind) -> &'static str {
    match kind {
        FingerprintKind::Consistency => "Consistency",
        FingerprintKind::DiscoveryRate => "Discovery rate",
        FingerprintKind::Variance => "Variance",
        FingerprintKind::Concentration => "Concentration",
        FingerprintKind::ReplayRate => "Replay rate",
    }
}

pub fn fingerprint_note(kind: FingerprintKind, period: PeriodKind) -> String {
    match kind {
        FingerprintKind::Consistency => format!("How evenly you listen across the {}", unit(period)),
        FingerprintKind::DiscoveryRate => "Share of scrobbles from artists new to you".into(),
        FingerprintKind::Variance => format!("How much your {} differ from each other", if period == PeriodKind::Year { "months" } else { "days" }),
        FingerprintKind::Concentration => "How much your top artists dominate".into(),
        FingerprintKind::ReplayRate => "How often you play the same track again".into(),
    }
}

/// "Same as last week", "Up 5 from last week"; `None` with nothing to compare with.
pub fn score_change(score: f32, previous: Option<f32>, kind: PeriodKind, offset: u32) -> Option<String> {
    let delta = score.round() as i32 - previous?.round() as i32;
    let last = self::previous(kind, offset).to_lowercase();
    Some(match delta {
        d if d > 0 => format!("Up {d} from {last}"),
        d if d < 0 => format!("Down {} from {last}", -d),
        _ => format!("Same as {last}"),
    })
}

pub fn plural(n: u32, one: &str) -> String {
    format!("{} {one}{}", count(n), if n == 1 { "" } else { "s" })
}

pub fn percent(share: f32) -> String {
    format!("{}%", (share * 100.0).round() as i32)
}

/// "just now", "5 min ago", "3 h ago", "2 d ago"; both in Unix seconds.
pub fn ago(then: i64, now: i64) -> String {
    match (now - then) / 60 {
        m if m < 1 => "just now".into(),
        m if m < 60 => format!("{m} min ago"),
        m if m < 24 * 60 => format!("{} h ago", m / 60),
        m => format!("{} d ago", m / (24 * 60)),
    }
}

fn date(secs: i64, zone: FixedOffset) -> NaiveDate {
    DateTime::from_timestamp(secs, 0).unwrap_or_default().with_timezone(&zone).date_naive()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RankBy {
    Scrobbles,
    Artists,
}

impl RankBy {
    pub const ALL: [Self; 2] = [Self::Scrobbles, Self::Artists];

    pub fn label(self) -> &'static str {
        match self {
            Self::Scrobbles => "Scrobbles",
            Self::Artists => "Artists",
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::Scrobbles => "scrobble",
            Self::Artists => "artist",
        }
    }
}

/// A leaderboard row. `moved` is the places gained since the previous period; Last.fm has previous ranks by
/// scrobbles only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RankedFriend<'a> {
    pub friend: &'a FriendStats,
    pub rank: u32,
    pub value: u32,
    pub moved: Option<i64>,
}

pub fn ranking(entries: &[FriendStats], by: RankBy) -> Vec<RankedFriend<'_>> {
    let mut rows: Vec<&FriendStats> = entries.iter().collect();
    match by {
        RankBy::Scrobbles => {
            rows.sort_by_key(|f| f.rank);
            rows.into_iter()
                .map(|f| RankedFriend { friend: f, rank: f.rank, value: f.scrobbles, moved: Some(i64::from(f.previous_rank) - i64::from(f.rank)) })
                .collect()
        }
        RankBy::Artists => {
            // Ties in the core's order, so every client shows the same places.
            rows.sort_by(|a, b| b.artists.cmp(&a.artists).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            rows.into_iter()
                .zip(1..)
                .map(|(f, rank)| RankedFriend { friend: f, rank, value: f.artists, moved: None })
                .collect()
        }
    }
}

/// The user's place among `rows`: "3rd", "You’re 3rd of 8", "Up 2 places since last week · 149 scrobbles behind Maya".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub place: String,
    pub headline: String,
    pub detail: String,
}

pub fn standing(rows: &[RankedFriend<'_>], by: RankBy, kind: PeriodKind, offset: u32) -> Option<Standing> {
    let i = rows.iter().position(|r| r.friend.is_you)?;
    let you = &rows[i];
    let place = ordinal(you.rank);
    let since = previous(kind, offset).to_lowercase();
    let movement = you.moved.map(|m| match m {
        m if m > 0 => format!("Up {} since {since}", places(m)),
        m if m < 0 => format!("Down {} since {since}", places(-m)),
        _ => format!("Same place as {since}"),
    });
    let gap = rows.get(if i > 0 { i - 1 } else { 1 }).map(|next| {
        if next.value == you.value {
            format!("Tied with {}", next.friend.name)
        } else if i > 0 {
            format!("{} behind {}", plural(next.value - you.value, by.unit()), next.friend.name)
        } else {
            format!("Ahead of {} by {}", next.friend.name, plural(you.value - next.value, by.unit()))
        }
    });
    let detail = movement.into_iter().chain(gap).collect::<Vec<_>>().join(" · ");
    Some(Standing { headline: format!("You’re {place} of {}", rows.len()), place, detail })
}

fn places(n: i64) -> String {
    if n == 1 { "1 place".into() } else { format!("{n} places") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn day(y: i32, m: u32, d: u32) -> i64 {
        NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp()
    }

    fn friend(name: &str, is_you: bool, scrobbles: u32, artists: u32, rank: u32, previous_rank: u32) -> FriendStats {
        FriendStats {
            name: name.into(),
            image_url: None,
            is_you,
            scrobbles,
            artists,
            rank,
            previous_rank,
            top_artist: None,
            now_playing: None,
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1284), "1,284");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(change(1284, 937), Some(37));
        assert_eq!(change(5, 0), None);
        assert_eq!(signed(12), "+12%");
        assert_eq!(signed(-4), "−4%");
        assert_eq!(signed(0), "0%");
        assert_eq!(plural(1, "scrobble"), "1 scrobble");
        assert_eq!(plural(1200, "play"), "1,200 plays");
        assert_eq!(percent(0.183), "18%");
        assert_eq!(ordinal(1), "1st");
        assert_eq!(ordinal(3), "3rd");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(22), "22nd");
        assert_eq!(ordinal(111), "111th");
    }

    #[test]
    fn titles() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        assert_eq!(title(PeriodKind::Week, 0, today), "This week");
        assert_eq!(title(PeriodKind::Month, 1, today), "Last month");
        assert_eq!(title(PeriodKind::Week, 3, today), "3 weeks ago");
        assert_eq!(title(PeriodKind::Month, 2, today), "September");
        assert_eq!(title(PeriodKind::Month, 11, today), "December");
        assert_eq!(title(PeriodKind::Year, 2, today), "2024");
    }

    #[test]
    fn ranges() {
        assert_eq!(range(Range { from: day(2026, 11, 23), to: day(2026, 11, 30) }, utc()), "23 – 29 Nov 2026");
        assert_eq!(range(Range { from: day(2026, 11, 30), to: day(2026, 12, 7) }, utc()), "30 Nov – 6 Dec 2026");
        assert_eq!(range(Range { from: day(2025, 12, 29), to: day(2026, 1, 5) }, utc()), "29 Dec 2025 – 4 Jan 2026");
        // Midnight in UTC+1 is 23:00 the day before in UTC.
        let cet = FixedOffset::east_opt(3600).unwrap();
        assert_eq!(range(Range { from: day(2026, 11, 23) - 3600, to: day(2026, 11, 30) - 3600 }, cet), "23 – 29 Nov 2026");
    }

    #[test]
    fn durations_and_hours() {
        assert_eq!(duration(3 * DAY as u64 + 3 * 3600 + 59), "3 d 3 h");
        assert_eq!(duration(2 * 3600 + 5 * 60), "2 h 5 min");
        assert_eq!(duration(300), "5 min");
        assert_eq!(hour(19, false), "7 PM");
        assert_eq!(hour(0, false), "12 AM");
        assert_eq!(hour(7, true), "07:00");
        assert_eq!(hour_span(19, false), "7–8 PM");
        assert_eq!(hour_span(11, false), "11 AM–12 PM");
        assert_eq!(hour_span(23, false), "11 PM–12 AM");
        assert_eq!(hour_span(19, true), "19–20");
    }

    #[test]
    fn buckets() {
        let monday = day(2026, 11, 23);
        assert_eq!(bucket_label(PeriodKind::Week, monday, utc()), "Mon");
        assert_eq!(bucket_label(PeriodKind::Month, day(2026, 11, 8), utc()), "8");
        assert_eq!(bucket_label(PeriodKind::Month, day(2026, 11, 9), utc()), "");
        assert_eq!(bucket_label(PeriodKind::Year, day(2026, 3, 1), utc()), "M");
        assert_eq!(bucket_name(PeriodKind::Week, monday, utc()), "Mon 23 Nov");
        assert_eq!(bucket_name(PeriodKind::Year, day(2026, 3, 1), utc()), "March");
    }

    #[test]
    fn averages_count_only_days_passed() {
        let week = Range { from: day(2026, 11, 23), to: day(2026, 11, 30) };
        assert_eq!(daily_average(700, week, week.to + DAY), 100);
        // Six days and an hour in: seven days begun.
        assert_eq!(daily_average(700, week, week.from + 6 * DAY + 3600), 100);
        assert_eq!(daily_average(600, week, week.from + 6 * DAY), 100);
        assert_eq!(daily_average(50, week, week.from), 50);
    }

    #[test]
    fn notes() {
        assert_eq!(genre_span(PeriodKind::Week, 8), "Last 8 weeks");
        assert_eq!(fingerprint_note(FingerprintKind::Consistency, PeriodKind::Month), "How evenly you listen across the month");
        assert_eq!(fingerprint_note(FingerprintKind::Variance, PeriodKind::Week), "How much your days differ from each other");
        assert_eq!(fingerprint_note(FingerprintKind::Variance, PeriodKind::Year), "How much your months differ from each other");
        assert_eq!(score_change(47.4, Some(46.6), PeriodKind::Week, 0), Some("Same as last week".into()));
        assert_eq!(score_change(50.0, Some(45.0), PeriodKind::Year, 0), Some("Up 5 from last year".into()));
        assert_eq!(score_change(40.0, Some(45.0), PeriodKind::Week, 2), Some("Down 5 from previous week".into()));
        assert_eq!(score_change(40.0, None, PeriodKind::Week, 0), None);
        assert_eq!(ago(1000, 1030), "just now");
        assert_eq!(ago(0, 5 * 60), "5 min ago");
        assert_eq!(ago(0, 23 * 3600 + 59 * 60), "23 h ago");
        assert_eq!(ago(0, 3 * DAY), "3 d ago");
    }

    #[test]
    fn standing_by_scrobbles() {
        let entries = [
            friend("Maya", false, 1433, 200, 2, 1),
            friend("Sam", false, 1612, 150, 1, 2),
            friend("rj", true, 1284, 312, 3, 5),
            friend("Leo", false, 978, 90, 4, 3),
        ];
        let rows = ranking(&entries, RankBy::Scrobbles);
        assert_eq!(rows.iter().map(|r| r.friend.name.as_str()).collect::<Vec<_>>(), ["Sam", "Maya", "rj", "Leo"]);
        let s = standing(&rows, RankBy::Scrobbles, PeriodKind::Week, 0).unwrap();
        assert_eq!(s.place, "3rd");
        assert_eq!(s.headline, "You’re 3rd of 4");
        assert_eq!(s.detail, "Up 2 places since last week · 149 scrobbles behind Maya");
    }

    #[test]
    fn standing_by_artists_has_no_movement() {
        let entries = [friend("Maya", false, 1433, 200, 2, 1), friend("rj", true, 1284, 312, 3, 5), friend("bea", false, 5, 200, 5, 5), friend("Ana", false, 10, 200, 4, 4)];
        let rows = ranking(&entries, RankBy::Artists);
        assert_eq!(rows.iter().map(|r| (r.friend.name.as_str(), r.rank)).collect::<Vec<_>>(), [("rj", 1), ("Ana", 2), ("bea", 3), ("Maya", 4)]);
        let s = standing(&rows, RankBy::Artists, PeriodKind::Week, 0).unwrap();
        assert_eq!(s.detail, "Ahead of Ana by 112 artists");
    }

    #[test]
    fn standing_alone_or_tied() {
        let alone = [friend("rj", true, 10, 1, 1, 1)];
        let rows = ranking(&alone, RankBy::Scrobbles);
        assert_eq!(standing(&rows, RankBy::Scrobbles, PeriodKind::Month, 0).unwrap().detail, "Same place as last month");
        let tied = [friend("Sam", false, 10, 1, 1, 1), friend("rj", true, 10, 1, 2, 2)];
        let rows = ranking(&tied, RankBy::Scrobbles);
        assert_eq!(standing(&rows, RankBy::Scrobbles, PeriodKind::Week, 0).unwrap().detail, "Same place as last week · Tied with Sam");
        assert_eq!(standing(&ranking(&[], RankBy::Scrobbles), RankBy::Scrobbles, PeriodKind::Week, 0), None);
    }
}
