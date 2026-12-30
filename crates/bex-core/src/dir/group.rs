//! Rows under headers, with the groups of File Explorer (ux-spec.md, section 10).

use std::{ops::Range, sync::Arc};

use crate::entry::{Time, civil_from_days};

/// What the rows are put together by, and which group comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Grouping {
    /// What an item's group depends on.
    pub by: GroupBy,
    /// The last group first: Today above Yesterday, or Z above A.
    pub descending: bool,
}

/// What an item's group depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupBy {
    /// What the name starts with: a digit, a letter of one of three parts of the alphabet, or something else.
    Name,
    /// Date modified, seen from the day that the [`Days`] were made on.
    Modified(Days),
    /// The text in the Type column.
    Type,
    /// The size, in seven steps. Folders have none, also when somebody has counted theirs.
    Size,
}

/// The rows under one header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// The header's text. No other group of the same snapshot has it.
    pub name: Arc<str>,
    /// Never empty: a group without items is not there.
    pub rows: Range<usize>,
}

/// A day of the calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date {
    /// With all its digits.
    pub year: i32,
    /// From 1.
    pub month: u32,
    /// From 1.
    pub day: u32,
}

impl Date {
    /// Days since 1970-01-01: [`civil_from_days`] the other way round.
    fn number(self) -> i64 {
        let from_march = (i64::from(self.month) + 9) % 12;
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let leap_days = year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
        let in_year = (from_march * 153 + 2) / 5 + i64::from(self.day) - 1;
        year * 365 + leap_days + in_year - 719_468
    }

    fn from_number(number: i64) -> Self {
        let (year, month, day) = civil_from_days(number);
        Self {
            year: year as i32,
            month,
            day,
        }
    }

    fn plus(self, days: i64) -> Self {
        Self::from_number(self.number() + days)
    }

    /// The first day of the month that is so many months later.
    fn month_plus(self, months: i32) -> Self {
        let month = self.year * 12 + self.month as i32 - 1 + months;
        Self {
            year: month.div_euclid(12),
            month: month.rem_euclid(12) as u32 + 1,
            day: 1,
        }
    }

    /// 0 for Monday.
    fn weekday(self) -> i64 {
        (self.number() + 3).rem_euclid(7)
    }
}

/// When yesterday, last week and the others begin, seen from one day. Two of the same day are equal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Days([Time; 13]);

/// What lies before the first border of [`Days`], between the first two, and so on.
const DATES: [&str; 14] = [
    "A long time ago",
    "Earlier this year",
    "Last month",
    "Earlier this month",
    "Last week",
    "Earlier this week",
    "Yesterday",
    "Today",
    "Tomorrow",
    "Later this week",
    "Next week",
    "Later this month",
    "Later this year",
    "Sometime in the future",
];

/// Where today begins in [`Days`].
const TODAY: usize = 6;

impl Days {
    /// `first_weekday` is the day that weeks begin with where the person is, 0 for Monday. `midnight` tells when a day
    /// begins there.
    pub fn new(today: Date, first_weekday: u32, midnight: impl Fn(Date) -> Time) -> Self {
        let week = today.plus(-(today.weekday() - i64::from(first_weekday)).rem_euclid(7));
        let year = |year| Date {
            year,
            month: 1,
            day: 1,
        };
        let mut starts = [
            year(today.year),
            today.month_plus(-1),
            today.month_plus(0),
            week.plus(-7),
            week,
            today.plus(-1),
            today,
            today.plus(1),
            today.plus(2),
            week.plus(7),
            week.plus(14),
            today.month_plus(1),
            year(today.year + 1),
        ]
        .map(midnight);
        // What is nearer to today wins: on a Wednesday the 2nd, Monday is earlier this week and not last month.
        for at in (0..TODAY).rev() {
            starts[at] = starts[at].min(starts[at + 1]);
        }
        for at in TODAY + 1..starts.len() {
            starts[at] = starts[at].max(starts[at - 1]);
        }
        Self(starts)
    }

    /// The day of `now` in Greenwich, with weeks that begin on Sunday.
    pub fn in_utc(now: Time) -> Self {
        const DAY: i64 = 86_400;
        let today = now.unix_seconds().unwrap_or(0).div_euclid(DAY);
        Self::new(Date::from_number(today), 6, |date| {
            Time::from_unix(date.number() * DAY, 0)
        })
    }

    fn group(&self, time: Time) -> usize {
        if time.is_known() {
            self.0.partition_point(|&start| start <= time)
        } else {
            DATES.len()
        }
    }
}

const NAMES: [&str; 5] = [
    "0 \u{2013} 9",
    "A \u{2013} H",
    "I \u{2013} P",
    "Q \u{2013} Z",
    "Other",
];

const SIZES: [&str; 7] = [
    "Empty (0 KB)",
    "Tiny (0 - 16 KB)",
    "Small (16 KB - 1 MB)",
    "Medium (1 - 128 MB)",
    "Large (128 MB - 1 GB)",
    "Huge (1 - 4 GB)",
    "Gigantic (>4 GB)",
];

/// For items without a date or a size.
const UNSPECIFIED: &str = "Unspecified";

/// Where the groups of names begin, as sort keys, so that a group holds what lies together in the list as well.
pub(super) struct Letters([Vec<u8>; 5]);

impl Letters {
    pub fn new(key: impl Fn(&str) -> Vec<u8>) -> Self {
        // Greek follows the Latin letters.
        Self(["0", "a", "i", "q", "\u{3b1}"].map(key))
    }

    pub fn group(&self, key: &[u8]) -> usize {
        // What comes before the digits is with what comes after the letters.
        let after = self.0.partition_point(|start| start.as_slice() <= key);
        after.checked_sub(1).unwrap_or(NAMES.len() - 1)
    }
}

/// The number of an item's group, from the smallest up.
pub(super) fn of_size(size: Option<u64>) -> usize {
    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    // As File Explorer has it: 16 KB is small already, and 1 MB is still small.
    const LARGEST: [u64; 6] = [0, 16 * KB - 1, MB, 128 * MB, GB, 4 * GB];
    size.map_or(SIZES.len(), |size| {
        LARGEST.partition_point(|&largest| largest < size)
    })
}

impl GroupBy {
    /// The number of the group of a date. Only for [`GroupBy::Modified`].
    pub(super) fn of_time(&self, time: Time) -> usize {
        match self {
            Self::Modified(days) => days.group(time),
            _ => 0,
        }
    }

    /// The name of a group. `None` for types, which have their own.
    pub(super) fn name(&self, group: usize) -> Option<&'static str> {
        let names: &[&str] = match self {
            Self::Name => &NAMES,
            Self::Modified(_) => &DATES,
            Self::Size => &SIZES,
            Self::Type => return None,
        };
        Some(names.get(group).copied().unwrap_or(UNSPECIFIED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u32, day: u32) -> Date {
        Date { year, month, day }
    }

    /// When a day begins in Greenwich.
    fn midnight(date: Date) -> Time {
        Time::from_unix(date.number() * 86_400, 0)
    }

    fn name(days: &Days, time: Time) -> &'static str {
        let by = GroupBy::Modified(*days);
        by.name(by.of_time(time)).unwrap()
    }

    #[test]
    fn the_calendar() {
        for (days, text) in [
            (0, date(1970, 1, 1)),
            (59, date(1970, 3, 1)),
            (11_016, date(2000, 2, 29)),
            (20_818, date(2026, 12, 31)),
        ] {
            assert_eq!(date(1970, 1, 1).plus(days), text);
        }
        let mut day = date(1899, 12, 31);
        for _ in 0..200 * 366 {
            let next = day.plus(1);
            assert_eq!(next.number(), day.number() + 1);
            let follows = (next.year, next.month, next.day) == (day.year, day.month, day.day + 1)
                || next.day == 1 && next == day.month_plus(1);
            assert!(follows, "{next:?} after {day:?}");
            assert_eq!(next.weekday(), (day.weekday() + 1) % 7);
            day = next;
        }
        assert_eq!(date(2026, 12, 31).weekday(), 3, "a Thursday");
        assert_eq!(date(2026, 1, 5).month_plus(-1), date(2025, 12, 1));
    }

    /// What File Explorer showed on Thursday, 31 December 2026, with weeks that begin on Sunday.
    #[test]
    fn dates_as_file_explorer_has_them() {
        let days = Days::new(date(2026, 12, 31), 6, midnight);
        let noon = Time::from_unix(20_818 * 86_400 + 43_200, 0);
        assert_eq!(days, Days::in_utc(noon));
        for (day, group) in [
            (date(2025, 12, 26), "A long time ago"),
            (date(2026, 1, 1), "Earlier this year"),
            (date(2026, 10, 31), "Earlier this year"),
            (date(2026, 11, 1), "Last month"),
            (date(2026, 12, 1), "Earlier this month"),
            (date(2026, 12, 19), "Earlier this month"),
            (date(2026, 12, 20), "Last week"),
            (date(2026, 12, 26), "Last week"),
            (date(2026, 12, 27), "Earlier this week"),
            (date(2026, 12, 30), "Yesterday"),
            (date(2026, 12, 31), "Today"),
            (date(2027, 1, 1), "Tomorrow"),
            (date(2027, 1, 2), "Later this week"),
            (date(2027, 1, 3), "Next week"),
            (date(2027, 1, 20), "Sometime in the future"),
        ] {
            assert_eq!(name(&days, midnight(day)), group, "{day:?}");
        }
        let last_moment = Time::from_filetime(midnight(date(2026, 12, 31)).filetime() - 1);
        assert_eq!(name(&days, last_moment), "Yesterday");
        assert_eq!(name(&days, Time::UNKNOWN), "Unspecified");
    }

    #[test]
    fn the_nearer_group_wins() {
        // Wednesday, 2 September 2026, with weeks from Monday.
        let days = Days::new(date(2026, 9, 2), 0, midnight);
        assert_eq!(
            name(&days, midnight(date(2026, 8, 31))),
            "Earlier this week"
        );
        assert_eq!(name(&days, midnight(date(2026, 8, 30))), "Last week");
        assert_eq!(name(&days, midnight(date(2026, 8, 23))), "Last month");
        assert_eq!(name(&days, midnight(date(2026, 9, 20))), "Later this month");
        assert_eq!(name(&days, midnight(date(2026, 11, 1))), "Later this year");
        // In January, December is last month and not a long time ago.
        let days = Days::new(date(2027, 1, 20), 0, midnight);
        assert_eq!(name(&days, midnight(date(2026, 12, 1))), "Last month");
        assert_eq!(name(&days, midnight(date(2026, 11, 30))), "A long time ago");
        // Every day of some years has borders in order.
        for day in 0..1500 {
            for first in 0..7 {
                let days = Days::new(date(2023, 6, 1).plus(day), first, midnight);
                assert!(days.0.is_sorted());
                let today = midnight(date(2023, 6, 1).plus(day));
                assert_eq!(name(&days, today), "Today");
            }
        }
    }

    #[test]
    fn sizes_as_file_explorer_has_them() {
        let name = |size| GroupBy::Size.name(of_size(size)).unwrap();
        for (size, group) in [
            (0, "Empty (0 KB)"),
            (1, "Tiny (0 - 16 KB)"),
            (16_383, "Tiny (0 - 16 KB)"),
            (16_384, "Small (16 KB - 1 MB)"),
            (1 << 20, "Small (16 KB - 1 MB)"),
            ((1 << 20) + 1, "Medium (1 - 128 MB)"),
            (128 << 20, "Medium (1 - 128 MB)"),
            ((128 << 20) + 1, "Large (128 MB - 1 GB)"),
            (1 << 30, "Large (128 MB - 1 GB)"),
            ((1 << 30) + 1, "Huge (1 - 4 GB)"),
            (4 << 30, "Huge (1 - 4 GB)"),
            ((4 << 30) + 1, "Gigantic (>4 GB)"),
        ] {
            assert_eq!(name(Some(size)), group, "{size}");
        }
        assert_eq!(name(None), "Unspecified");
    }
}
