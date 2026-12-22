//! GitHub activity for the bar: the public contributions page of a user (no
//! account, no token), fetched by a short-lived `curl.exe` and summarized into
//! the last twelve weeks, today's count and the current streak.
//!
//! Network use is strictly opt-in: nothing here runs unless the widget is on and
//! a user name is known, and a fetch is one request every 30 minutes (5 after a
//! failure).

use std::{
    collections::HashMap,
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

use chrono::NaiveDate;

/// Weeks drawn in the widget (12 columns of 7 days).
pub const WEEKS: usize = 12;
/// Days kept in a summary: the whole grid.
pub const GRID_DAYS: usize = WEEKS * 7;

/// A day of the public contributions calendar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Day {
    /// `YYYY-MM-DD`.
    pub date: String,
    /// GitHub's own 0..=4 intensity.
    pub level: u8,
    pub count: u32,
}

/// What the widget draws.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub today: u32,
    /// Days in a row with contributions, ending today or yesterday.
    pub streak: u32,
    /// Intensity (0..=4) of the last [`GRID_DAYS`] days, oldest first.
    pub levels: Vec<u8>,
}

/// The value of `name="..."` inside one tag.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = tag.find(&key)? + key.len();
    let len = tag[start..].find('"')?;
    Some(&tag[start..start + len])
}

/// Counts from the `<tool-tip for="id">N contributions on ...</tool-tip>` notes.
fn tooltip_counts(html: &str) -> HashMap<&str, u32> {
    let mut counts = HashMap::new();
    let mut rest = html;
    while let Some(at) = rest.find("<tool-tip") {
        rest = &rest[at + 9..];
        let Some(open_end) = rest.find('>') else {
            break;
        };
        let Some(id) = attribute(&rest[..open_end], "for") else {
            continue;
        };
        let text = rest[open_end + 1..].split('<').next().unwrap_or("").trim();
        let count = if text.starts_with("No ") {
            0
        } else {
            text.split(' ')
                .next()
                .and_then(|n| n.replace(',', "").parse().ok())
                .unwrap_or(0)
        };
        counts.insert(id, count);
    }
    counts
}

/// Days of the calendar, oldest first. Anything that does not look like GitHub's
/// calendar gives an empty list.
#[must_use]
pub fn parse_contributions(html: &str) -> Vec<Day> {
    let counts = tooltip_counts(html);
    let mut days = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find("<td") {
        rest = &rest[at + 3..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        let (Some(date), Some(level)) = (attribute(tag, "data-date"), attribute(tag, "data-level"))
        else {
            continue;
        };
        if NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
            continue;
        }
        let level: u8 = level.parse().unwrap_or(0).min(4);
        let count = attribute(tag, "id")
            .and_then(|id| counts.get(id).copied())
            .unwrap_or_else(|| u32::from(level > 0));
        days.push(Day {
            date: date.to_owned(),
            level,
            count,
        });
    }
    days.sort_by(|a, b| a.date.cmp(&b.date));
    days
}

/// Today's count, the streak and the last twelve weeks as of `today` (`YYYY-MM-DD`).
#[must_use]
pub fn summarize(days: &[Day], today: &str) -> Summary {
    let Ok(today_date) = NaiveDate::parse_from_str(today, "%Y-%m-%d") else {
        return Summary::default();
    };
    let by_date: HashMap<&str, &Day> = days.iter().map(|d| (d.date.as_str(), d)).collect();
    let day_at = |back: u64| -> Option<&Day> {
        let date = today_date.checked_sub_days(chrono::Days::new(back))?;
        by_date.get(date.to_string().as_str()).copied()
    };
    let count_at = |back: u64| day_at(back).map_or(0, |d| d.count);
    let mut streak = 0;
    let mut back = u64::from(count_at(0) == 0);
    while count_at(back) > 0 {
        streak += 1;
        back += 1;
    }
    let levels = (0..GRID_DAYS as u64)
        .rev()
        .map(|back| day_at(back).map_or(0, |d| d.level))
        .collect();
    Summary {
        today: count_at(0),
        streak,
        levels,
    }
}

/// GitHub's own rules for a user name, so nothing else is ever put in a URL.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 39
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The signed-in user of the GitHub CLI (`gh`), read from its `hosts.yml`.
#[must_use]
pub fn user_from_gh_hosts(hosts: &str) -> Option<String> {
    let mut in_github = false;
    for line in hosts.lines() {
        if !line.starts_with([' ', '\t']) {
            in_github = line.trim_end() == "github.com:";
        } else if in_github && let Some(user) = line.trim().strip_prefix("user:") {
            let user = user.trim().trim_matches(['"', '\'']);
            return valid_name(user).then(|| user.to_owned());
        }
    }
    None
}

/// The name to show: the one chosen in settings, else the `gh` CLI's user.
#[must_use]
pub fn resolve_name(configured: &str) -> Option<String> {
    let configured = configured.trim();
    if !configured.is_empty() {
        return valid_name(configured).then(|| configured.to_owned());
    }
    let appdata = std::env::var_os("APPDATA")?;
    let hosts = PathBuf::from(appdata).join("GitHub CLI").join("hosts.yml");
    user_from_gh_hosts(&std::fs::read_to_string(hosts).ok()?)
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_PAGE_BYTES: usize = 2_000_000;

/// One request to GitHub's public calendar, done by Windows' own `curl.exe` in a
/// child process that is gone as soon as it answers.
#[must_use]
pub fn fetch(name: &str) -> Option<Summary> {
    if !valid_name(name) {
        return None;
    }
    let system_root = std::env::var_os("SystemRoot")?;
    let curl = PathBuf::from(system_root).join("System32").join("curl.exe");
    let output = Command::new(curl)
        .args([
            "-sSL",
            "--max-time",
            "15",
            "--max-filesize",
            "2000000",
            "-A",
            "PixelIsla",
            &format!("https://github.com/users/{name}/contributions"),
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.len() > MAX_PAGE_BYTES {
        return None;
    }
    let days = parse_contributions(&String::from_utf8_lossy(&output.stdout));
    if days.is_empty() {
        return None;
    }
    Some(summarize(
        &days,
        &chrono::Local::now().format("%Y-%m-%d").to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like GitHub's contributions page: one `<td>` per day with its date
    /// and level, and one `<tool-tip>` per day with the count in words.
    fn page(days: &[(&str, u8, u32)]) -> String {
        let mut html = String::from("<table><tbody><tr>");
        for (i, (date, level, _)) in days.iter().enumerate() {
            html.push_str(&format!(
                "<td tabindex=\"-1\" data-ix=\"{i}\" aria-selected=\"false\" style=\"width: 10px\" \
                 data-date=\"{date}\" id=\"contribution-day-component-0-{i}\" \
                 data-level=\"{level}\" role=\"gridcell\" class=\"ContributionCalendar-day\"></td>"
            ));
        }
        html.push_str("</tr></tbody></table>");
        for (i, (_, _, count)) in days.iter().enumerate() {
            let text = match count {
                0 => "No contributions on June 1st.".to_owned(),
                1 => "1 contribution on June 1st.".to_owned(),
                n => format!("{n} contributions on June 1st."),
            };
            html.push_str(&format!(
                "<tool-tip id=\"tt-{i}\" for=\"contribution-day-component-0-{i}\" \
                 popover=\"manual\" data-direction=\"n\">{text}</tool-tip>"
            ));
        }
        html
    }

    #[test]
    fn days_come_back_sorted_with_level_and_count() {
        let html = page(&[
            ("2026-06-03", 2, 7),
            ("2026-06-01", 0, 0),
            ("2026-06-02", 1, 1),
        ]);
        let days = parse_contributions(&html);
        let got: Vec<(&str, u8, u32)> = days
            .iter()
            .map(|d| (d.date.as_str(), d.level, d.count))
            .collect();
        assert_eq!(
            got,
            vec![
                ("2026-06-01", 0, 0),
                ("2026-06-02", 1, 1),
                ("2026-06-03", 2, 7)
            ]
        );
    }

    #[test]
    fn a_page_without_days_or_with_broken_dates_gives_nothing() {
        assert!(parse_contributions("").is_empty());
        assert!(parse_contributions("<html>Not found</html>").is_empty());
        let html = page(&[("ayer", 1, 3), ("2026-13-45", 1, 3)]);
        assert!(parse_contributions(&html).is_empty());
    }

    #[test]
    fn the_summary_counts_today_the_streak_and_the_last_twelve_weeks() {
        let mut days = Vec::new();
        for n in 0..100u32 {
            let Some(last) = chrono::NaiveDate::from_ymd_opt(2026, 6, 30) else {
                panic!("a valid date")
            };
            let date = last - chrono::Days::new(u64::from(99 - n));
            // Active only in the last 3 days (today included), plus one older day.
            let count = if n >= 97 || n == 50 { 2 } else { 0 };
            days.push(Day {
                date: date.to_string(),
                level: u8::from(count > 0),
                count,
            });
        }
        let summary = summarize(&days, "2026-06-30");
        assert_eq!(summary.today, 2);
        assert_eq!(summary.streak, 3);
        assert_eq!(summary.levels.len(), 84);
        assert_eq!(summary.levels.last().copied(), Some(1));
    }

    #[test]
    fn a_quiet_today_does_not_break_a_streak_that_ran_until_yesterday() {
        let days = vec![
            Day {
                date: "2026-06-28".into(),
                level: 1,
                count: 4,
            },
            Day {
                date: "2026-06-29".into(),
                level: 1,
                count: 1,
            },
            Day {
                date: "2026-06-30".into(),
                level: 0,
                count: 0,
            },
        ];
        let summary = summarize(&days, "2026-06-30");
        assert_eq!((summary.today, summary.streak), (0, 2));
        let broken = summarize(&days[..1], "2026-06-30");
        assert_eq!(broken.streak, 0, "two quiet days in a row end the streak");
    }

    #[test]
    fn only_real_github_names_are_ever_put_in_a_url() {
        for ok in ["octocat", "a", "A1-b2", &"x".repeat(39)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "a--b",
            "a b",
            "a/b",
            "a?x=1",
            "ñu",
            &"x".repeat(40),
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_name_is_read_from_the_gh_cli_hosts_file_when_settings_has_none() {
        let hosts =
            "github.com:\n    oauth_token: secreto\n    user: octocat\n    git_protocol: https\n";
        assert_eq!(user_from_gh_hosts(hosts).as_deref(), Some("octocat"));
        assert_eq!(
            user_from_gh_hosts("github.com:\n    git_protocol: https\n"),
            None
        );
        assert_eq!(user_from_gh_hosts("otro.com:\n    user: alguien\n"), None);
    }
}
