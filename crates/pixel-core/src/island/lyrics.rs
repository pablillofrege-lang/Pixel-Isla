//! Synchronized LRC lyrics parser and LRCLIB query builder.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LyricLine {
    pub at_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LyricsTrack {
    pub synced: Vec<LyricLine>,
    pub plain: Vec<String>,
}

impl LyricsTrack {
    #[must_use]
    pub fn parse_lrc(raw: &str) -> Self {
        let mut synced = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut rest = trimmed;
            let mut timestamps = Vec::new();
            while let Some(after_open) = rest.strip_prefix('[') {
                let Some(close) = after_open.find(']') else {
                    break;
                };
                let tag = &after_open[..close];
                if let Some(ms) = parse_timestamp(tag) {
                    timestamps.push(ms);
                    rest = &after_open[close + 1..];
                } else {
                    break;
                }
            }
            let text = rest.trim();
            if !timestamps.is_empty() {
                for at_ms in timestamps {
                    synced.push(LyricLine {
                        at_ms,
                        text: text.to_owned(),
                    });
                }
            }
        }
        synced.sort_by_key(|line| line.at_ms);
        Self {
            synced,
            plain: Vec::new(),
        }
    }

    #[must_use]
    pub fn from_plain(raw: &str) -> Self {
        let plain = raw
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        Self {
            synced: Vec::new(),
            plain,
        }
    }

    /// Returns the active lyric line at `position_ms`, if any non-empty line is active.
    #[must_use]
    pub fn line_at(&self, position_ms: u64) -> Option<&str> {
        if self.synced.is_empty() {
            return None;
        }
        let idx = self
            .synced
            .partition_point(|line| line.at_ms <= position_ms);
        if idx == 0 {
            return None;
        }
        let text = self.synced[idx - 1].text.trim();
        (!text.is_empty()).then_some(text)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.synced.is_empty() && self.plain.is_empty()
    }
}

fn parse_timestamp(tag: &str) -> Option<u64> {
    let (min_str, sec_part) = tag.split_once(':')?;
    let minutes: u64 = min_str.trim().parse().ok()?;
    let (sec_str, frac_str) = match sec_part.split_once('.') {
        Some((s, f)) => (s, f),
        None => (sec_part, "0"),
    };
    let seconds: u64 = sec_str.trim().parse().ok()?;
    let frac_digits: String = frac_str
        .chars()
        .take(3)
        .filter(char::is_ascii_digit)
        .collect();
    let millis = match frac_digits.len() {
        0 => 0,
        1 => frac_digits.parse::<u64>().ok()? * 100,
        2 => frac_digits.parse::<u64>().ok()? * 10,
        _ => frac_digits.parse::<u64>().ok()?,
    };
    Some(minutes * 60_000 + seconds * 1_000 + millis)
}

/// Builds the LRCLIB API URL for a track (no network performed here).
#[must_use]
pub fn lrclib_url(title: &str, artist: &str, duration_secs: Option<u64>) -> String {
    let mut url = format!(
        "https://lrclib.net/api/get?track_name={}&artist_name={}",
        percent_encode(title.trim()),
        percent_encode(artist.trim()),
    );
    if let Some(secs) = duration_secs.filter(|&s| s > 0) {
        url.push_str(&format!("&duration={secs}"));
    }
    url
}

fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else if byte == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_timestamps_and_finds_current_line() {
        let lrc = "\
[ar:Nadia Corral]
[00:12.50]La lluvia de marzo no para
[00:18.00][00:25.250]Quiet steps on Tuesday night
[00:22.00]
";
        let track = LyricsTrack::parse_lrc(lrc);
        assert_eq!(track.synced.len(), 4);
        assert_eq!(track.line_at(10_000), None);
        assert_eq!(track.line_at(12_500), Some("La lluvia de marzo no para"));
        assert_eq!(track.line_at(19_000), Some("Quiet steps on Tuesday night"));
        assert_eq!(track.line_at(23_000), None);
        assert_eq!(track.line_at(26_000), Some("Quiet steps on Tuesday night"));
    }

    #[test]
    fn builds_encoded_lrclib_query_url() {
        let url = lrclib_url("Lluvia de marzo", "Nadia Corral", Some(240));
        assert_eq!(
            url,
            "https://lrclib.net/api/get?track_name=Lluvia%20de%20marzo&artist_name=Nadia%20Corral&duration=240"
        );
    }
}
