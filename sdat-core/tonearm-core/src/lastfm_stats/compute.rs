//! Pure computations over parsed Last.fm data.

use std::collections::BTreeMap;

use super::fetch::{Chart, ChartEntry, Key, Scrobble};
use super::period::local_hour;
use super::{Decade, FingerprintKind, FingerprintMetric, FriendStats, GenreSeries, Range};

pub const MAX_HOUR_PAGES: u32 = 10;

/// Which recent-track pages to read for the clock: all of them, or 10 spread evenly. `true` when sampled.
pub fn clock_pages(total_pages: u32) -> (Vec<u32>, bool) {
    if total_pages <= MAX_HOUR_PAGES {
        return ((1..=total_pages).collect(), false);
    }
    ((0..MAX_HOUR_PAGES).map(|i| 1 + i * (total_pages - 1) / (MAX_HOUR_PAGES - 1)).collect(), true)
}

/// Scrobbles in each of `bars`, counted from the scrobbles themselves.
pub fn bar_counts(bars: &[Range], scrobbles: &[Scrobble]) -> Vec<u32> {
    bars.iter().map(|b| scrobbles.iter().filter(|s| s.at.is_some_and(|t| b.from <= t && t < b.to)).count() as u32).collect()
}

/// Scrobbles per local hour. A sample is scaled up to `total` so the values stay scrobble counts.
pub fn hours(scrobbles: &[Scrobble], utc_offset_secs: i32, total: u32) -> Vec<u32> {
    let mut hours = vec![0u32; 24];
    let times: Vec<i64> = scrobbles.iter().filter_map(|s| s.at).collect();
    for &t in &times {
        hours[local_hour(t, utc_offset_secs)] += 1;
    }
    if !times.is_empty() && (times.len() as u32) < total {
        let scale = f64::from(total) / times.len() as f64;
        for h in &mut hours {
            *h = (f64::from(*h) * scale).round() as u32;
        }
    }
    hours
}

/// Mean length of a play, from `(plays, seconds)` of the tracks Last.fm knows the length of.
pub fn mean_duration(tracks: &[(u32, u32)]) -> Option<f64> {
    let known = tracks.iter().filter(|&&(_, secs)| secs > 0);
    let plays: f64 = known.clone().map(|&(p, _)| f64::from(p)).sum();
    (plays > 0.0).then(|| known.map(|&(p, secs)| f64::from(p) * f64::from(secs)).sum::<f64>() / plays)
}

pub fn listening_secs(scrobbles: u32, mean_duration: Option<f64>) -> u64 {
    mean_duration.map_or(0, |m| (f64::from(scrobbles) * m).round() as u64)
}

/// Last.fm tags that say when or how, not what: years, decades and `seen live`.
fn is_genre(tag: &str) -> bool {
    let digits = tag.trim_end_matches('s').trim_end_matches('\'');
    let all_digits = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    tag != "seen live" && !(all_digits && matches!(digits.len(), 2 | 4))
}

/// One point of the genre chart: each top artist's plays and their Last.fm tags, most used first.
pub type GenrePoint = Vec<(u32, Vec<String>)>;

/// Each artist's three biggest genres weigh by its plays; the shares are of all weight in a point. The five genres
/// with the most weight in the last point come first.
pub fn genres(points: &[GenrePoint]) -> Vec<GenreSeries> {
    let weights: Vec<BTreeMap<String, f64>> = points
        .iter()
        .map(|artists| {
            let mut w = BTreeMap::new();
            for (plays, tags) in artists {
                for tag in tags.iter().map(|t| t.to_lowercase()).filter(|t| is_genre(t)).take(3) {
                    *w.entry(tag).or_insert(0.0) += f64::from(*plays);
                }
            }
            w
        })
        .collect();
    let Some(last) = weights.last() else { return vec![] };
    let mut top: Vec<(&String, f64)> = last.iter().map(|(t, w)| (t, *w)).collect();
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    top.iter()
        .take(5)
        .map(|(name, _)| GenreSeries {
            name: (*name).clone(),
            shares: weights
                .iter()
                .map(|w| {
                    let sum: f64 = w.values().sum();
                    if sum > 0.0 { (w.get(*name).copied().unwrap_or(0.0) / sum) as f32 } else { 0.0 }
                })
                .collect(),
        })
        .collect()
}

/// For artists absent from a capped history chart: their all-time plays and the chart from the period's start to now.
#[derive(Debug, Clone, Copy)]
pub struct CappedCheck<'a> {
    pub all_time: &'a BTreeMap<Key, u32>,
    pub since: &'a Chart,
}

/// The candidates the user never played before the period. `history` is everything before it. When `history` is
/// capped, an absent entry is new unless `capped` shows plays before the period; without `capped` it counts as new.
pub fn new_entries<'a>(candidates: &'a [ChartEntry], history: &Chart, capped: Option<CappedCheck<'_>>) -> Vec<&'a ChartEntry> {
    let before = history.plays();
    let since = capped.map_or_default(|c| c.since.plays());
    candidates
        .iter()
        .filter(|c| {
            let k = c.key();
            if before.contains_key(&k) {
                return false;
            }
            if !history.is_capped() {
                return true;
            }
            // A capped `since` chart can leave the artist out, so its plays in the period are the floor; plays after the
            // period that the chart cut off can still hide a discovery.
            let since = since.get(&k).copied().unwrap_or(0).max(c.plays);
            capped.and_then(|c| c.all_time.get(&k)).is_none_or(|&all| all <= since)
        })
        .collect()
}

pub fn share(part: usize, whole: usize) -> f32 {
    if whole == 0 { 0.0 } else { part as f32 / whole as f32 }
}

/// What the fingerprint of one period is computed from.
#[derive(Debug, Clone, Default)]
pub struct Habits {
    /// Scrobbles of each bar of the period chart that has started.
    pub buckets: Vec<u32>,
    pub scrobbles: u32,
    pub new_artist_plays: u32,
    pub top5_artist_plays: u32,
    pub unique_tracks: u32,
}

fn ratio(part: u32, whole: u32) -> f64 {
    if whole == 0 { 0.0 } else { (f64::from(part) / f64::from(whole)).clamp(0.0, 1.0) }
}

fn coefficient_of_variation(values: &[u32]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let n = values.len() as f64;
    let mean = values.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    if mean == 0.0 {
        return 0.0;
    }
    let var = values.iter().map(|&v| (f64::from(v) - mean).powi(2)).sum::<f64>() / n;
    (var.sqrt() / mean).min(1.0)
}

fn metrics(h: &Habits) -> [(FingerprintKind, f64); 5] {
    let active = h.buckets.iter().filter(|&&b| b > 0).count();
    [
        (FingerprintKind::Consistency, if h.buckets.is_empty() { 0.0 } else { active as f64 / h.buckets.len() as f64 }),
        (FingerprintKind::DiscoveryRate, ratio(h.new_artist_plays, h.scrobbles)),
        (FingerprintKind::Variance, coefficient_of_variation(&h.buckets)),
        (FingerprintKind::Concentration, ratio(h.top5_artist_plays, h.scrobbles)),
        (FingerprintKind::ReplayRate, if h.scrobbles == 0 { 0.0 } else { 1.0 - ratio(h.unique_tracks, h.scrobbles) }),
    ]
}

pub fn fingerprint(this: &Habits, previous: &Habits) -> Vec<FingerprintMetric> {
    metrics(this)
        .into_iter()
        .zip(metrics(previous))
        .map(|((kind, value), (_, prev))| FingerprintMetric { kind, value: (value * 100.0) as f32, previous: (prev * 100.0) as f32 })
        .collect()
}

/// Plays-weighted mean of `log10(listeners)`, mapped so 1k listeners is 0 and 5M is 100. `None` without plays.
pub fn mainstream_score(artists: &[(u32, u64)]) -> Option<f32> {
    let plays: f64 = artists.iter().map(|&(p, _)| f64::from(p)).sum();
    if plays == 0.0 {
        return None;
    }
    let mean = artists.iter().map(|&(p, l)| f64::from(p) * (l.max(1) as f64).log10()).sum::<f64>() / plays;
    Some(((mean - 3.0) / (6.7 - 3.0) * 100.0).clamp(0.0, 100.0) as f32)
}

/// The decade a Last.fm tag such as `90s`, `1990s` or `80's` names. Two digits mean this century when that decade
/// has begun.
pub fn decade_of_tag(tag: &str, this_year: i32) -> Option<i32> {
    let digits = tag.strip_suffix('s')?.trim_end_matches('\'');
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i32 = digits.parse().ok()?;
    let year = match digits.len() {
        4 => n,
        2 if 2000 + n <= this_year => 2000 + n,
        2 => 1900 + n,
        _ => return None,
    };
    (year % 10 == 0).then_some(year)
}

/// `albums`: each album and the first year of its decade, most played first.
pub fn decades(albums: &[(&ChartEntry, Option<i32>)]) -> Vec<Decade> {
    let mut by_decade: BTreeMap<i32, (u32, &ChartEntry)> = BTreeMap::new();
    for &(album, decade) in albums {
        let Some(decade) = decade else { continue };
        let slot = by_decade.entry(decade - decade.rem_euclid(10)).or_insert((0, album));
        slot.0 += album.plays;
        if album.plays > slot.1.plays {
            slot.1 = album;
        }
    }
    by_decade
        .into_iter()
        .filter(|(_, (plays, _))| *plays > 0)
        .map(|(start, (scrobbles, top))| Decade { start_year: start as u16, scrobbles, top_album: top.name.clone() })
        .collect()
}

/// Sets each entry's rank and previous rank (by scrobbles, ties by name) and orders by rank.
pub fn ranked(mut people: Vec<(FriendStats, u32)>) -> Vec<FriendStats> {
    let order = |people: &mut Vec<(FriendStats, u32)>, scrobbles: fn(&(FriendStats, u32)) -> u32| {
        people.sort_by(|a, b| scrobbles(b).cmp(&scrobbles(a)).then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase())));
    };
    order(&mut people, |p| p.1);
    for (i, p) in people.iter_mut().enumerate() {
        p.0.previous_rank = i as u32 + 1;
    }
    order(&mut people, |p| p.0.scrobbles);
    people
        .into_iter()
        .enumerate()
        .map(|(i, (mut f, _))| {
            f.rank = i as u32 + 1;
            f
        })
        .collect()
}
