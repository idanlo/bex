//! What files made by other programs need to know about this computer, and small steps with files that the standard
//! library has no safe call for. Plain functions, because there is nothing to choose or to replace in a test.
//!
//! Zip archives store local times without a zone and old ones store names in the code page of the DOS box they were
//! made in, so reading them right needs the answers of the computer they were most likely made on: this one.

use bex_core::{
    entry::{Time, civil_from_days},
    error::Result,
    path::LocalPath,
};

/// A time on the clock on the wall, without a zone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(missing_docs)] // they are what they are called
pub struct LocalTime {
    pub year: u16,
    /// From 1.
    pub month: u8,
    /// From 1.
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTime {
    /// The point in time when the clocks here showed this. Uses the daylight saving time that was in force on that
    /// day, as Explorer does when it shows the time. [`Time::UNKNOWN`] for a date that doesn't exist. Quick.
    pub fn to_time(self) -> Time {
        #[cfg(windows)]
        {
            crate::win::legacy::local_to_utc(self).unwrap_or_else(|| self.as_utc())
        }
        #[cfg(not(windows))]
        {
            self.as_utc()
        }
    }

    /// What the clocks here showed at that time. `None` if it is unknown or before the year 1601. Quick.
    pub fn from_time(time: Time) -> Option<Self> {
        #[cfg(windows)]
        {
            crate::win::legacy::utc_to_local(time)
        }
        #[cfg(not(windows))]
        {
            Self::from_utc(time)
        }
    }

    /// Reads it as if this were Greenwich in winter. That is also what tests on other systems get.
    fn as_utc(self) -> Time {
        if !(1..=12).contains(&self.month) || !(1..=31).contains(&self.day) || self.hour > 23 {
            return Time::UNKNOWN;
        }
        // Days since 1970, counting years from 1 March: the inverse of `civil_from_days`.
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let month = (i64::from(self.month) + 9) % 12;
        let day = (153 * month + 2) / 5 + i64::from(self.day) - 1;
        let days =
            365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + day
                - 719_468;
        let seconds = i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second.min(59));
        Time::from_unix(days * 86_400 + seconds, 0)
    }

    #[cfg_attr(windows, allow(dead_code))] // on Windows only the tests need it
    fn from_utc(time: Time) -> Option<Self> {
        let seconds = time.unix_seconds()?;
        let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
        let second = seconds.rem_euclid(86_400);
        Some(Self {
            year: u16::try_from(year).ok()?,
            month: month as u8,
            day: day as u8,
            hour: (second / 3600) as u8,
            minute: (second / 60 % 60) as u8,
            second: (second % 60) as u8,
        })
    }
}

/// The code page of console programs here: 437 in the United States, 862 in Israel, 932 in Japan. Quick.
pub fn oem_code_page() -> u16 {
    #[cfg(windows)]
    {
        crate::win::legacy::oem_code_page()
    }
    #[cfg(not(windows))]
    {
        437
    }
}

/// Hides a file or folder, or shows it again. Blocks.
///
/// Elsewhere than on Windows it does nothing: there the name decides.
pub fn set_hidden(path: &LocalPath, hidden: bool) -> Result<()> {
    #[cfg(windows)]
    {
        crate::win::legacy::set_hidden(path, hidden)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, hidden);
        Ok(())
    }
}

/// Renames or moves a file or folder within its volume. Blocks.
///
/// Never replaces anything: `AlreadyExists` if the target is there. `Unsupported` if it is on another volume.
pub fn move_new(from: &LocalPath, to: &LocalPath) -> Result<()> {
    #[cfg(windows)]
    {
        crate::win::legacy::move_new(from, to)
    }
    #[cfg(not(windows))]
    {
        // Good enough for tests: somebody could create the target between the two calls.
        if std::fs::symlink_metadata(to.to_path_buf()).is_ok() {
            return Err(bex_core::ErrorKind::AlreadyExists.into());
        }
        Ok(std::fs::rename(from.to_path_buf(), to.to_path_buf())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bex_core::ErrorKind;

    #[test]
    fn times_there_and_back() {
        for (year, month, day) in [
            (1980, 1, 1),
            (2000, 2, 29),
            (2024, 12, 31),
            (2026, 7, 1),
            (2107, 12, 31),
        ] {
            let local = LocalTime {
                year,
                month,
                day,
                hour: 13,
                minute: 59,
                second: 58,
            };
            assert_eq!(LocalTime::from_time(local.to_time()), Some(local));
            assert_eq!(LocalTime::from_utc(local.as_utc()), Some(local));
        }
        assert_eq!(LocalTime::default().to_time(), Time::UNKNOWN);
        assert_eq!(LocalTime::from_time(Time::UNKNOWN), None);
        let leap = LocalTime {
            year: 2000,
            month: 3,
            day: 1,
            ..Default::default()
        };
        assert_eq!(leap.as_utc().unix_seconds(), Some(951_868_800));
    }

    #[test]
    fn moving_never_replaces() {
        let temp = tempfile::tempdir().unwrap();
        let folder = LocalPath::from_path(temp.path()).unwrap();
        let at = |name: &str| folder.join(name).unwrap();
        std::fs::create_dir(at("a").to_path_buf()).unwrap();
        std::fs::write(at("a").to_path_buf().join("inside"), "1").unwrap();
        std::fs::create_dir(at("empty").to_path_buf()).unwrap();
        std::fs::write(at("file").to_path_buf(), "2").unwrap();

        for taken in ["empty", "file"] {
            let error = move_new(&at("a"), &at(taken)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        }
        set_hidden(&at("a"), true).unwrap();
        set_hidden(&at("a"), false).unwrap();
        move_new(&at("a"), &at("b")).unwrap();
        assert!(at("b").to_path_buf().join("inside").exists());
        assert!(!at("a").to_path_buf().exists());
        let gone = move_new(&at("a"), &at("c")).unwrap_err();
        assert_eq!(gone.kind(), ErrorKind::NotFound);
        assert_ne!(oem_code_page(), 0);
    }
}
