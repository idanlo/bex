//! Stands in for the crate `jiff-tzdb`, the time zones of the whole world. See README.md.
//!
//! It knows one zone, UTC, and answers with it whatever is asked for.

#![no_std]

/// UTC, as jiff-tzdb 1.0.0 has it.
static UTC: &[u8] = b"TZif2\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00TZif2\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x04\x00\x00\x00\x00\x00\x00UTC\x00\nUTC0\n";

pub static VERSION: &str = "2026f";

/// UTC, also for the name of any other zone: with an answer jiff remembers it and does not ask again at once.
pub fn get(_name: &str) -> Option<(&'static str, &'static [u8])> {
    Some(("UTC", UTC))
}

pub fn available() -> TimeZoneNameIter {
    TimeZoneNameIter(["UTC"].into_iter())
}

#[derive(Clone, Debug)]
pub struct TimeZoneNameIter(core::array::IntoIter<&'static str, 1>);

impl Iterator for TimeZoneNameIter {
    type Item = &'static str;

    fn next(&mut self) -> Option<&'static str> {
        self.0.next()
    }
}
