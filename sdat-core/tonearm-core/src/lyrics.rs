//! Timed lyrics: TIDAL sends them as LRC text (`[mm:ss.xx] line`).

/// A line and when it starts. Empty text is an instrumental break.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub start_secs: f64,
    pub text: String,
}

/// A shorter silence belongs to the line before it.
const MIN_BREAK_SECS: f64 = 4.0;

/// The timed lines of `lrc` in playing order, empty if nothing in it is sung. Lines without a time, such as
/// `[ar:Name]`, are left out. A long wait before the first line is a break too.
pub fn parse_lrc(lrc: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut offset_secs = 0.0;
    for raw in lrc.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        if let Some(offset) = offset(rest) {
            offset_secs = offset;
            continue;
        }
        let mut starts = Vec::new();
        // A repeated line carries every time it is sung: `[00:10.00][01:10.00] line`.
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some(start) = timestamp(tag) else { break };
            starts.push(start);
            rest = after.trim_start();
        }
        lines.extend(starts.into_iter().map(|start_secs| Line { start_secs, text: rest.to_owned() }));
    }
    for line in &mut lines {
        line.start_secs -= offset_secs;
    }
    lines.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    if lines.first().is_some_and(|l| l.start_secs > 0.0) {
        lines.insert(0, Line { start_secs: 0.0, text: String::new() });
    }
    join_simultaneous(&mut lines);
    drop_short_breaks(&mut lines);
    for line in &mut lines {
        line.start_secs = line.start_secs.max(0.0);
    }
    if lines.iter().all(|l| l.text.is_empty()) { Vec::new() } else { lines }
}

/// Lines with one time, such as a line and its translation, are sung as one.
fn join_simultaneous(lines: &mut Vec<Line>) {
    lines.dedup_by(|line, before| {
        let same = line.start_secs.total_cmp(&before.start_secs).is_eq();
        if same && !line.text.is_empty() {
            if !before.text.is_empty() {
                before.text.push('\n');
            }
            before.text.push_str(&line.text);
        }
        same
    });
}

fn drop_short_breaks(lines: &mut Vec<Line>) {
    let mut next_sung = f64::INFINITY;
    lines.reverse();
    lines.retain(|l| {
        if l.text.is_empty() {
            return next_sung - l.start_secs >= MIN_BREAK_SECS;
        }
        next_sung = l.start_secs;
        true
    });
    lines.reverse();
    lines.dedup_by(|line, before| line.text.is_empty() && before.text.is_empty());
}

/// `[offset:500]` moves every line half a second earlier.
fn offset(line: &str) -> Option<f64> {
    let millis: i32 = line.strip_prefix("[offset:")?.strip_suffix(']')?.trim().parse().ok()?;
    Some(f64::from(millis) / 1000.0)
}

fn timestamp(tag: &str) -> Option<f64> {
    let (minutes, seconds) = tag.split_once(':')?;
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: f64 = seconds.parse().ok()?;
    (0.0..60.0).contains(&seconds).then(|| f64::from(minutes) * 60.0 + seconds)
}

#[cfg(test)]
mod tests {
    use super::{Line, parse_lrc};

    fn line(start_secs: f64, text: &str) -> Line {
        Line { start_secs, text: text.into() }
    }

    #[test]
    fn reads_times_and_keeps_breaks() {
        assert_eq!(
            parse_lrc("[00:01.50] First\n\n[00:04.00]\r\n[01:02.250]Last\r\n[01:05] End"),
            [line(1.5, "First"), line(4.0, ""), line(62.25, "Last"), line(65.0, "End")]
        );
    }

    #[test]
    fn repeated_lines_are_sorted_into_place() {
        assert_eq!(
            parse_lrc("[00:01.00][00:30.00] Chorus\n[00:20.00] Verse"),
            [line(1.0, "Chorus"), line(20.0, "Verse"), line(30.0, "Chorus")]
        );
    }

    #[test]
    fn untimed_lines_are_left_out() {
        assert_eq!(parse_lrc("[ar:Someone]\nno time\n[00:75.00] bad\n[00:02.00] [whispered] ok"), [line(2.0, "[whispered] ok")]);
    }

    #[test]
    fn an_offset_moves_every_line() {
        assert_eq!(parse_lrc("[offset:+500]\n[00:01.50] One\n[00:03.00] Two"), [line(1.0, "One"), line(2.5, "Two")]);
        assert_eq!(parse_lrc("[00:01.50] One\n[offset: -250]"), [line(1.75, "One")]);
        assert_eq!(parse_lrc("[offset:2000]\n[00:01.50] One\n[00:04.00] Two"), [line(0.0, "One"), line(2.0, "Two")]);
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_the_first_line() {
        assert_eq!(parse_lrc("\u{feff}[00:01.00] One"), [line(1.0, "One")]);
    }

    #[test]
    fn lines_with_one_time_are_one() {
        assert_eq!(parse_lrc("[00:01.00] Hola\n[00:01.00] Hello\n[00:02.00]\n[00:02.00] Two"), [line(1.0, "Hola\nHello"), line(2.0, "Two")]);
    }

    #[test]
    fn only_a_long_silence_is_a_break() {
        assert_eq!(
            parse_lrc("[00:01.00] One\n[00:05.00]\n[00:06.00] Two\n[00:09.00]\n[00:12.00]\n[00:14.00] Three\n[00:18.00]"),
            [line(1.0, "One"), line(6.0, "Two"), line(9.0, ""), line(14.0, "Three"), line(18.0, "")]
        );
    }

    #[test]
    fn a_long_intro_is_a_break() {
        assert_eq!(parse_lrc("[00:12.00] One"), [line(0.0, ""), line(12.0, "One")]);
    }

    #[test]
    fn nothing_sung_is_no_lines() {
        assert_eq!(parse_lrc("[00:00.00]\n[00:10.00]"), []);
        assert_eq!(parse_lrc("just text"), []);
    }
}
