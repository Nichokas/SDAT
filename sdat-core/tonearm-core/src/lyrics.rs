//! Timed lyrics: TIDAL sends them as LRC text (`[mm:ss.xx] line`).

/// A line and when it starts. Empty text is an instrumental break.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub start_secs: f64,
    pub text: String,
}

/// The timed lines of `lrc` in playing order. Lines without a time, such as `[ar:Name]`, are left out.
pub fn parse_lrc(lrc: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim();
        let mut starts = Vec::new();
        // A repeated line carries every time it is sung: `[00:10.00][01:10.00] line`.
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some(start) = timestamp(tag) else { break };
            starts.push(start);
            rest = after.trim_start();
        }
        lines.extend(starts.into_iter().map(|start_secs| Line { start_secs, text: rest.to_owned() }));
    }
    lines.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    lines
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
            parse_lrc("[00:01.50] First\n\n[00:04.00]\r\n[01:02.250]Last"),
            [line(1.5, "First"), line(4.0, ""), line(62.25, "Last")]
        );
    }

    #[test]
    fn repeated_lines_are_sorted_into_place() {
        assert_eq!(
            parse_lrc("[00:10.00][00:30.00] Chorus\n[00:20.00] Verse"),
            [line(10.0, "Chorus"), line(20.0, "Verse"), line(30.0, "Chorus")]
        );
    }

    #[test]
    fn untimed_lines_are_left_out() {
        assert_eq!(parse_lrc("[ar:Someone]\nno time\n[00:75.00] bad\n[00:02.00] [whispered] ok"), [line(2.0, "[whispered] ok")]);
    }
}
