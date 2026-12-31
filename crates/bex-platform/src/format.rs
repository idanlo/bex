//! Numbers, sizes and dates as text.

use bex_core::{dir::Days, entry::Time};

/// Writes values the way Windows does for the person's region and settings.
///
/// All methods are quick, some microseconds each, so they are fine for the rows on screen. Keep the text of a row in
/// `bex_core::dir::RowCache` rather than formatting on every frame. The region can change while Bex runs: throw cached
/// text away when the window gets `WM_SETTINGCHANGE`.
pub trait Format: Send + Sync {
    /// A size in kilobytes, rounded up, for a column where sizes are compared: `1,234 KB`.
    fn size_in_kb(&self, bytes: u64) -> String;

    /// A size in the unit that suits it, with three digits: `512 bytes`, `1.17 MB`.
    fn size(&self, bytes: u64) -> String;

    /// A count with separators: `100,000`.
    fn number(&self, number: u64) -> String;

    /// Short date and time in the local time zone: `10/1/2026 3:04 PM`. Empty for an unknown time.
    fn date_time(&self, time: Time) -> String;

    /// Short date: `10/1/2026`. Empty for an unknown time.
    fn date(&self, time: Time) -> String;

    /// Short time of day: `3:04 PM`. Empty for an unknown time.
    fn time(&self, time: Time) -> String;

    /// When today, last week and the others begin, in the local time zone and with weeks as the person has them. For
    /// rows that are grouped by date. Asks for the time: not per row.
    fn days(&self) -> Days;
}
