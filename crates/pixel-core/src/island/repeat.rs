//! Repeating events of a calendar (`RRULE` of RFC 5545), counted in days since 1970.

use super::widgets::{civil_from_days, days_from_civil, days_in_month};

/// Years without a single date after which a rule is given up (29 February has 8).
const EMPTY_YEARS: i64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Every {
    Day,
    Week,
    Month,
    Year,
}

/// A rule that can be followed. What it does not understand is not guessed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    every: Every,
    interval: i64,
    pub count: Option<u32>,
    /// As written: a date, or a date and a time that may be UTC.
    pub until: Option<String>,
    /// Weekday (Monday is 0) and which one of the month: 0 all, -1 the last.
    days: Vec<(i64, i64)>,
    month_days: Vec<i64>,
    months: Vec<u32>,
    positions: Vec<i64>,
    week_start: i64,
}

fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

fn weekday_of(name: &str) -> Option<i64> {
    ["MO", "TU", "WE", "TH", "FR", "SA", "SU"]
        .iter()
        .position(|day| day.eq_ignore_ascii_case(name))
        .map(|index| index as i64)
}

fn list<T>(value: &str, item: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    value.split(',').map(|part| item(part.trim())).collect()
}

impl Rule {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let mut every = None;
        let mut rule = Self {
            every: Every::Day,
            interval: 1,
            count: None,
            until: None,
            days: Vec::new(),
            month_days: Vec::new(),
            months: Vec::new(),
            positions: Vec::new(),
            week_start: 0,
        };
        let not_zero = |part: &str| part.parse::<i64>().ok().filter(|number| *number != 0);
        for part in text.split(';').filter(|part| !part.trim().is_empty()) {
            let (name, value) = part.trim().split_once('=')?;
            match name.to_ascii_uppercase().as_str() {
                "FREQ" => {
                    every = Some(match value.to_ascii_uppercase().as_str() {
                        "DAILY" => Every::Day,
                        "WEEKLY" => Every::Week,
                        "MONTHLY" => Every::Month,
                        "YEARLY" => Every::Year,
                        _ => return None,
                    });
                }
                "INTERVAL" => {
                    rule.interval = value.parse().ok().filter(|n| (1..=1_000).contains(n))?;
                }
                "COUNT" => rule.count = Some(value.parse().ok()?),
                "UNTIL" => rule.until = Some(value.to_owned()),
                "BYDAY" => {
                    rule.days = list(value, |part| {
                        let split = part.len().checked_sub(2)?;
                        let (which, name) = (part.get(..split)?, part.get(split..)?);
                        let which = if which.is_empty() {
                            0
                        } else {
                            not_zero(which)?
                        };
                        Some((weekday_of(name)?, which))
                    })?;
                }
                "BYMONTHDAY" => rule.month_days = list(value, not_zero)?,
                "BYMONTH" => {
                    rule.months = list(value, |part| {
                        part.parse().ok().filter(|month| (1..=12).contains(month))
                    })?;
                }
                "BYSETPOS" => rule.positions = list(value, not_zero)?,
                "WKST" => rule.week_start = weekday_of(value)?,
                _ => return None,
            }
        }
        rule.every = every?;
        let ordinals = rule.days.iter().any(|(_, which)| *which != 0);
        let followed = match rule.every {
            Every::Day | Every::Week => !ordinals && rule.positions.is_empty(),
            Every::Month => true,
            // «The 20th Monday of the year» is not worked out.
            Every::Year => !rule.months.is_empty() || rule.days.is_empty(),
        };
        followed.then_some(rule)
    }

    /// Calls `visit` with the days of the rule in order, the first one included, until
    /// it returns `false` or there are no more. Those before `from` may be skipped.
    pub fn for_each_day(&self, first: i64, from: i64, mut visit: impl FnMut(i64) -> bool) {
        let mut left = self.count.unwrap_or(u32::MAX);
        let mut give = |day: i64| {
            if left == 0 {
                return false;
            }
            left -= 1;
            visit(day)
        };
        if !give(first) {
            return;
        }
        // Without a count nothing has to be counted from the beginning.
        let start = if self.count.is_none() {
            let longest = match self.every {
                Every::Day => 1,
                Every::Week => 7,
                Every::Month => 31,
                Every::Year => 366,
            };
            ((from - first) / (longest * self.interval) - 1).max(0)
        } else {
            0
        };
        let mut last_found = first.max(self.period(first, start).0);
        for step in start.. {
            let (from, days) = self.period(first, step);
            for day in days.into_iter().filter(|day| *day > first) {
                last_found = day;
                if !give(day) {
                    return;
                }
            }
            if from - last_found > EMPTY_YEARS * 366 {
                return;
            }
        }
    }

    /// First day of the period number `step`, and the days of the rule in it.
    fn period(&self, first: i64, step: i64) -> (i64, Vec<i64>) {
        let (year, month, month_day) = civil_from_days(first);
        let jump = step * self.interval;
        match self.every {
            Every::Day => {
                let day = first + jump;
                (day, self.passing(vec![day]))
            }
            Every::Week => {
                let week = first - (weekday(first) - self.week_start).rem_euclid(7) + jump * 7;
                let mut days: Vec<_> = if self.days.is_empty() {
                    vec![week + (weekday(first) - self.week_start).rem_euclid(7)]
                } else {
                    self.days
                        .iter()
                        .map(|(day, _)| week + (day - self.week_start).rem_euclid(7))
                        .collect()
                };
                days.sort_unstable();
                days.dedup();
                (week, self.passing(days))
            }
            Every::Month => {
                let index = year * 12 + i64::from(month) - 1 + jump;
                let (year, month) = (index.div_euclid(12), index.rem_euclid(12) as u32 + 1);
                let from = days_from_civil(year, month, 1).unwrap_or(i64::MAX / 2);
                if !self.months.is_empty() && !self.months.contains(&month) {
                    return (from, Vec::new());
                }
                (from, self.positioned(self.month(year, month, month_day)))
            }
            Every::Year => {
                let year = year + jump;
                let from = days_from_civil(year, 1, 1).unwrap_or(i64::MAX / 2);
                let mut months = self.months.clone();
                if months.is_empty() {
                    months.push(month);
                }
                months.sort_unstable();
                let days = months
                    .into_iter()
                    .flat_map(|month| self.month(year, month, month_day))
                    .collect();
                (from, self.positioned(days))
            }
        }
    }

    /// The days that the other parts of a daily or weekly rule let through.
    fn passing(&self, mut days: Vec<i64>) -> Vec<i64> {
        days.retain(|&day| {
            let (year, month, month_day) = civil_from_days(day);
            let length = i64::from(days_in_month(year, month));
            (self.months.is_empty() || self.months.contains(&month))
                && (self.days.is_empty() || self.days.iter().any(|(d, _)| *d == weekday(day)))
                && (self.month_days.is_empty()
                    || self
                        .month_days
                        .iter()
                        .any(|d| from_end(*d, length) == i64::from(month_day)))
        });
        days
    }

    /// The days of the rule in a month, in order.
    fn month(&self, year: i64, month: u32, start_day: u32) -> Vec<i64> {
        let Some(from) = days_from_civil(year, month, 1) else {
            return Vec::new();
        };
        let length = i64::from(days_in_month(year, month));
        let named = |number: i64| {
            let day = weekday(from + number - 1);
            self.days.iter().any(|&(wanted, which)| {
                wanted == day
                    && match which {
                        0 => true,
                        1.. => (number - 1) / 7 + 1 == which,
                        _ => (length - number) / 7 + 1 == -which,
                    }
            })
        };
        let numbered = |number: i64| {
            self.month_days
                .iter()
                .any(|d| from_end(*d, length) == number)
        };
        (1..=length)
            .filter(
                |&number| match (self.days.is_empty(), self.month_days.is_empty()) {
                    (true, true) => number == i64::from(start_day),
                    (false, true) => named(number),
                    (true, false) => numbered(number),
                    (false, false) => named(number) && numbered(number),
                },
            )
            .map(|number| from + number - 1)
            .collect()
    }

    /// Only the ones `BYSETPOS` asks for, if it does.
    fn positioned(&self, days: Vec<i64>) -> Vec<i64> {
        if self.positions.is_empty() {
            return days;
        }
        let length = days.len() as i64;
        (1..=length)
            .filter(|at| self.positions.iter().any(|p| from_end(*p, length) == *at))
            .map(|at| days[at as usize - 1])
            .collect()
    }
}

/// A place counted from 1, or from the end when it is negative.
fn from_end(place: i64, length: i64) -> i64 {
    if place < 0 { length + 1 + place } else { place }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dates(rule: &str, first: (i64, u32, u32), limit: usize) -> Vec<(i64, u32, u32)> {
        let first = days_from_civil(first.0, first.1, first.2).unwrap_or_default();
        let mut found = Vec::new();
        if let Some(rule) = Rule::parse(rule) {
            rule.for_each_day(first, first, |day| {
                found.push(civil_from_days(day));
                found.len() < limit
            });
        }
        found
    }

    #[test]
    fn old_rules_jump_to_the_days_asked_for() {
        let first = days_from_civil(1950, 1, 31).unwrap_or_default();
        let from = days_from_civil(2026, 12, 22).unwrap_or_default();
        for rule in [
            "FREQ=DAILY",
            "FREQ=DAILY;INTERVAL=7;BYMONTH=2",
            "FREQ=WEEKLY;INTERVAL=3;BYDAY=MO,SU",
            "FREQ=MONTHLY",
            "FREQ=MONTHLY;INTERVAL=5;BYDAY=-1FR",
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29",
            "FREQ=YEARLY;INTERVAL=3",
        ] {
            let days = |rule: &str| {
                let (mut found, mut visits) = (Vec::new(), 0);
                if let Some(rule) = Rule::parse(rule) {
                    rule.for_each_day(first, from, |day| {
                        visits += 1;
                        if day >= from {
                            found.push(day);
                        }
                        found.len() < 5
                    });
                }
                (found, visits)
            };
            // With a count it goes through all of them.
            let (all, _) = days(&format!("{rule};COUNT=1000000"));
            let (jumped, visits) = days(rule);
            assert_eq!(jumped, all, "{rule}");
            assert_eq!(jumped.len(), 5, "{rule}");
            assert!(visits < 1_000, "{rule}: {visits}");
        }
    }

    #[test]
    fn days_and_weeks() {
        assert_eq!(
            dates("FREQ=DAILY;INTERVAL=2;COUNT=3", (2026, 12, 30), 9),
            [(2026, 12, 30), (2027, 1, 1), (2027, 1, 3)]
        );
        // Mondays and Wednesdays, starting on a Wednesday.
        assert_eq!(
            dates("FREQ=WEEKLY;BYDAY=MO,WE", (2026, 12, 23), 4),
            [(2026, 12, 23), (2026, 12, 28), (2026, 12, 30), (2027, 1, 4)]
        );
        // The example of the RFC: the start of the week changes the result.
        assert_eq!(
            dates(
                "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
                (1997, 8, 5),
                9
            ),
            [(1997, 8, 5), (1997, 8, 17), (1997, 8, 19), (1997, 8, 31)]
        );
        assert_eq!(
            dates(
                "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO",
                (1997, 8, 5),
                9
            ),
            [(1997, 8, 5), (1997, 8, 10), (1997, 8, 19), (1997, 8, 24)]
        );
    }

    #[test]
    fn months_and_years() {
        assert_eq!(
            dates("FREQ=MONTHLY", (2027, 1, 31), 3),
            [(2027, 1, 31), (2027, 3, 31), (2027, 5, 31)]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=-1FR", (2026, 12, 25), 3),
            [(2026, 12, 25), (2027, 1, 29), (2027, 2, 26)]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYDAY=2TU", (2026, 12, 8), 3),
            [(2026, 12, 8), (2027, 1, 12), (2027, 2, 9)]
        );
        // Last working day of each month.
        assert_eq!(
            dates(
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                (2026, 12, 31),
                3
            ),
            [(2026, 12, 31), (2027, 1, 29), (2027, 2, 26)]
        );
        assert_eq!(
            dates("FREQ=MONTHLY;BYMONTHDAY=-1", (2026, 12, 31), 3),
            [(2026, 12, 31), (2027, 1, 31), (2027, 2, 28)]
        );
        assert_eq!(
            dates("FREQ=YEARLY", (2024, 2, 29), 2),
            [(2024, 2, 29), (2028, 2, 29)]
        );
        assert_eq!(
            dates("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH", (2026, 11, 26), 2),
            [(2026, 11, 26), (2027, 11, 25)]
        );
    }

    #[test]
    fn what_is_not_understood_is_not_followed_and_empty_rules_end() {
        for rule in [
            "",
            "FREQ=HOURLY",
            "INTERVAL=2",
            "FREQ=DAILY;BYHOUR=9",
            "FREQ=YEARLY;BYDAY=20MO",
            "FREQ=WEEKLY;BYDAY=XX",
            "FREQ=DAILY;INTERVAL=0",
        ] {
            assert!(Rule::parse(rule).is_none(), "{rule}");
        }
        assert_eq!(
            dates("FREQ=MONTHLY;BYMONTH=2;BYMONTHDAY=30", (2026, 1, 30), 9),
            [(2026, 1, 30)]
        );
        assert!(dates("FREQ=DAILY;COUNT=0", (2026, 1, 1), 9).is_empty());
    }
}
