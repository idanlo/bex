//! One item in a listing and its parts.

use std::{
    fmt,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bitflags::bitflags;

use crate::name::Name;

/// One item in a folder, as a [`Backend`](crate::backend::Backend) reports it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Entry {
    /// The name inside its folder.
    pub name: Name,
    /// File, folder and so on. A link to a folder is a folder with [`Attrs::LINK`].
    pub kind: Kind,
    /// Size of the content in bytes. 0 for folders: their size is unknown until somebody counts it.
    pub size: u64,
    /// Bytes it takes up on the disk: less than `size` when compressed, sparse or only in the cloud, more because
    /// disks give out whole clusters. `None` where the listing doesn't say.
    ///
    /// What storage analysis adds up. Hard links share their bytes and each of them says the full number, so count
    /// every [`id`](Self::id) once. The directory model doesn't keep it.
    pub allocated: Option<u64>,
    /// When the content last changed.
    pub modified: Time,
    /// When the item was created here.
    pub created: Time,
    /// Attributes and what kind of link it is.
    pub attrs: Attrs,
    /// Identity that survives a rename, where the file system has one and the listing gives it.
    pub id: Option<FileId>,
    /// What only some places know. `None` when there is nothing to say, which costs no allocation.
    pub extra: Option<Arc<Extra>>,
}

/// Facts about an item that disks don't have. Fill in what you know: `Extra { version, ..Default::default() }`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extra {
    /// Names exactly this content, such as an object's ETag. Opaque: compare it, don't take it apart. Give it to
    /// [`Backend::open_version`](crate::backend::Backend::open_version) to read more of the same content later.
    pub version: Option<Box<str>>,
    /// The storage class as S3 spells it: `STANDARD`, `GLACIER`. For the "Storage class" column.
    ///
    /// A class that has to be restored before it can be read also sets [`Attrs::OFFLINE`] and [`Attrs::DEHYDRATED`],
    /// so nothing tries to preview it.
    pub storage_class: Option<Arc<str>>,
}

impl Entry {
    /// An entry with a name and a kind, and nothing else known.
    pub fn new(name: impl Into<Name>, kind: Kind) -> Self {
        Self {
            name: name.into(),
            kind,
            ..Self::default()
        }
    }

    /// A file of a certain size.
    pub fn file(name: impl Into<Name>, size: u64) -> Self {
        Self {
            size,
            ..Self::new(name, Kind::File)
        }
    }

    /// A folder.
    pub fn folder(name: impl Into<Name>) -> Self {
        Self::new(name, Kind::Folder)
    }
}

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Kind {
    /// Content that can be read.
    #[default]
    File,
    /// Contains other items, or leads to something that does.
    Folder,
    /// A drive, in a list of drives.
    Drive,
    /// A share, in the list a server gives.
    Share,
    /// An S3 bucket, in a list of buckets.
    Bucket,
}

impl Kind {
    /// Whether opening it shows a list of items. True for everything but files.
    pub fn is_container(self) -> bool {
        self != Kind::File
    }
}

bitflags! {
    /// Attributes of an item.
    ///
    /// The lower bits are Windows' `FILE_ATTRIBUTE_*` values, unchanged, so nothing is lost on the way through Bex:
    /// see [`from_windows`](Self::from_windows) and [`windows_bits`](Self::windows_bits). The named bits above them
    /// are Bex's own and say what a reparse point is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
    pub struct Attrs: u32 {
        /// Can't be changed. Means nothing for folders.
        const READ_ONLY = 0x1;
        /// Left out unless the person wants to see hidden items.
        const HIDDEN = 0x2;
        /// Together with `HIDDEN`: a protected file of Windows itself, with its own setting.
        const SYSTEM = 0x4;
        /// A folder, or a link to one.
        const DIRECTORY = 0x10;
        /// Changed since the last backup. Nearly every file has it.
        const ARCHIVE = 0x20;
        /// A temporary file.
        const TEMPORARY = 0x100;
        /// Takes less room than its size says, because runs of zeros are not stored.
        const SPARSE = 0x200;
        /// Has reparse data: a link, a junction, a cloud file, an app alias or something a driver handles.
        const REPARSE_POINT = 0x400;
        /// Compressed by NTFS.
        const COMPRESSED = 0x800;
        /// The content is somewhere else, for example on tape.
        const OFFLINE = 0x1000;
        /// Windows Search skips it.
        const NOT_INDEXED = 0x2000;
        /// Encrypted by NTFS.
        const ENCRYPTED = 0x4000;
        /// Even opening it fetches it from the cloud.
        const RECALL_ON_OPEN = 0x4_0000;
        /// "Always keep on this device".
        const PINNED = 0x8_0000;
        /// "Free up space" was chosen for it.
        const UNPINNED = 0x10_0000;
        /// Reading it fetches it from the cloud.
        const RECALL_ON_DATA_ACCESS = 0x40_0000;

        /// A symbolic link, to a file or a folder.
        const LINK = 0x0100_0000;
        /// A junction, or a volume mounted in a folder. Following it can lead in circles.
        const JUNCTION = 0x0200_0000;
        /// **The content is not on this disk.** Reading a single byte downloads the file, which costs the person time,
        /// room and maybe money. Never read it for a preview, a thumbnail, a hash or a search. Copying it or opening
        /// it is what the person asked for, and fine.
        const DEHYDRATED = 0x0400_0000;
        /// Managed by OneDrive or another cloud provider, downloaded or not.
        const CLOUD = 0x0800_0000;
        /// An app execution alias, such as `python.exe` from the Store. It has no content that can be read.
        const APP_ALIAS = 0x1000_0000;

        // Other bits Windows may set are carried along.
        const _ = !0;
    }
}

const REPARSE_SYMLINK: u32 = 0xA000_000C;
const REPARSE_MOUNT_POINT: u32 = 0xA000_0003;
const REPARSE_APP_EXEC_LINK: u32 = 0x8000_001B;
/// `IO_REPARSE_TAG_CLOUD`. The third digit from the right counts 0 to F.
const REPARSE_CLOUD: u32 = 0x9000_001A;

/// Bits that Windows has never used and that hold what Bex worked out itself.
const OWN_BITS: u32 = 0x1F00_0000;

impl Attrs {
    /// Attributes from a Windows listing. `tag` is the reparse tag, 0 if the item is not a reparse point.
    ///
    /// The listing already says which items are links and which are only in the cloud, so nothing has to be opened.
    pub fn from_windows(attributes: u32, tag: u32) -> Self {
        let mut attrs = Self::from_bits_retain(attributes & !OWN_BITS);
        if attrs.contains(Self::REPARSE_POINT) {
            attrs |= match tag {
                REPARSE_SYMLINK => Self::LINK,
                REPARSE_MOUNT_POINT => Self::JUNCTION,
                REPARSE_APP_EXEC_LINK => Self::APP_ALIAS,
                tag if tag & 0xFFFF_0FFF == REPARSE_CLOUD => Self::CLOUD,
                _ => Self::empty(),
            };
        }
        if attrs.intersects(Self::RECALL_ON_DATA_ACCESS | Self::RECALL_ON_OPEN | Self::OFFLINE) {
            attrs |= Self::DEHYDRATED;
        }
        attrs
    }

    /// The `FILE_ATTRIBUTE_*` bits, as they came from Windows.
    pub fn windows_bits(self) -> u32 {
        self.bits() & !OWN_BITS
    }

    /// Whether a walk through folders must stop here instead of going in: links and junctions can lead in circles.
    pub fn is_link(self) -> bool {
        self.intersects(Self::LINK | Self::JUNCTION)
    }

    /// Whether the content is somewhere else, so that reading it downloads it. See [`Attrs::DEHYDRATED`].
    pub fn is_dehydrated(self) -> bool {
        self.contains(Self::DEHYDRATED)
    }

    /// Whether previews, thumbnails, hashes and searches may read the content: it is here, and there is some. The
    /// question to ask before reading anything the person didn't open.
    pub fn can_read_unasked(self) -> bool {
        !self.intersects(Self::DEHYDRATED | Self::APP_ALIAS)
    }
}

/// A point in time with exactly the precision of a Windows `FILETIME`: 100 nanoseconds, counted from 1601 in UTC.
///
/// Copying a time from one file to another through this type changes nothing. 0 means "not known", as it does in
/// Windows, and is [`Time::UNKNOWN`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Time(u64);

/// 100 ns steps between 1601 and 1970.
const UNIX_EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;

impl Time {
    /// No time is known. Sorts before every real time.
    pub const UNKNOWN: Time = Time(0);

    /// From a `FILETIME`, or the `LARGE_INTEGER` of a listing. Negative values become [`Time::UNKNOWN`].
    pub fn from_filetime(ticks: i64) -> Self {
        Self(ticks.max(0) as u64)
    }

    /// The `FILETIME` value.
    pub fn filetime(self) -> i64 {
        self.0 as i64
    }

    /// Whether there is a time.
    pub fn is_known(self) -> bool {
        self != Self::UNKNOWN
    }

    /// From seconds and nanoseconds since 1970, as S3, zip and tar give them. Times before 1601 become unknown.
    pub fn from_unix(seconds: i64, nanos: u32) -> Self {
        let ticks = seconds
            .checked_mul(10_000_000)
            .and_then(|t| t.checked_add(UNIX_EPOCH_AS_FILETIME as i64))
            .and_then(|t| t.checked_add((nanos / 100) as i64));
        ticks.map_or(Self::UNKNOWN, Self::from_filetime)
    }

    /// Whole seconds since 1970, rounded down. `None` if unknown.
    pub fn unix_seconds(self) -> Option<i64> {
        self.is_known()
            .then(|| (self.0 as i64 - UNIX_EPOCH_AS_FILETIME as i64).div_euclid(10_000_000))
    }

    /// The current time.
    pub fn now() -> Self {
        SystemTime::now().into()
    }

    /// How long after `earlier` this is, or zero.
    pub fn since(self, earlier: Time) -> Duration {
        let ticks = self.0.saturating_sub(earlier.0);
        Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100)
    }

    /// For the standard library. `None` if unknown. Exact on Windows.
    pub fn to_system_time(self) -> Option<SystemTime> {
        if !self.is_known() {
            return None;
        }
        let epoch = Time(UNIX_EPOCH_AS_FILETIME);
        if self >= epoch {
            UNIX_EPOCH.checked_add(self.since(epoch))
        } else {
            UNIX_EPOCH.checked_sub(epoch.since(self))
        }
    }
}

impl From<SystemTime> for Time {
    /// Rounds down to 100 ns. Times before 1601 become unknown.
    fn from(time: SystemTime) -> Self {
        let ticks = |d: Duration| d.as_nanos() / 100;
        let ticks = match time.duration_since(UNIX_EPOCH) {
            Ok(after) => (UNIX_EPOCH_AS_FILETIME as u128).checked_add(ticks(after)),
            Err(before) => (UNIX_EPOCH_AS_FILETIME as u128)
                .checked_sub(before.duration().as_nanos().div_ceil(100)),
        };
        ticks
            .and_then(|t| i64::try_from(t).ok())
            .map_or(Self::UNKNOWN, Self::from_filetime)
    }
}

impl fmt::Debug for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(seconds) = self.unix_seconds() else {
            return f.write_str("unknown");
        };
        let (days, second) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
        let (year, month, day) = civil_from_days(days);
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            second / 3600,
            second / 60 % 60,
            second % 60
        )
    }
}

/// Year, month and day for a number of days since 1970-01-01, in the Gregorian calendar.
///
/// For logs and tests. What people see goes through the platform's `Format`, which knows their region.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Counts in 400-year cycles that start on 1 March, so the leap day is the last day of a year.
    let days = days + 719_468;
    let (cycle, day) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day_of_year = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month + 2) / 5 + 1) as u32;
    let month = if month < 10 { month + 3 } else { month - 9 } as u32;
    (year + cycle * 400 + (month <= 2) as i64, month, day)
}

/// The identity of a file on its volume. Renaming and moving within the volume keep it, and hard links share it.
///
/// Only comparable between items with the same [`VolumeKey`](crate::backend::VolumeKey). It can be used again after
/// the file is deleted.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId([u8; 16]); // bytes, not `u128`: that would align every `Entry` to 16

impl FileId {
    /// From the 128-bit id of NTFS and ReFS, or a smaller one.
    pub fn new(id: u128) -> Self {
        Self(id.to_le_bytes())
    }

    /// The number.
    pub fn get(self) -> u128 {
        u128::from_le_bytes(self.0)
    }
}

impl fmt::Debug for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#x}", self.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn an_entry_is_compact() {
        assert!(size_of::<Entry>() <= 120, "{}", size_of::<Entry>());
    }

    #[test]
    fn links_and_cloud_files() {
        let of = Attrs::from_windows;
        assert!(of(0x410, REPARSE_SYMLINK).contains(Attrs::LINK | Attrs::DIRECTORY));
        assert!(of(0x410, REPARSE_MOUNT_POINT).contains(Attrs::JUNCTION));
        assert!(of(0x410, REPARSE_MOUNT_POINT).is_link());
        assert!(of(0x420, REPARSE_APP_EXEC_LINK).contains(Attrs::APP_ALIAS));
        assert!(!of(0x420, REPARSE_APP_EXEC_LINK).can_read_unasked());
        // A tag without the attribute is leftover data in the listing.
        assert!(!of(0x20, REPARSE_SYMLINK).is_link());

        // OneDrive: a placeholder, then the same file after it was opened.
        for tag in [0x9000_001A, 0x9000_301A, 0x9000_F01A] {
            let online = of(0x40_0420, tag);
            assert!(online.contains(Attrs::CLOUD) && online.is_dehydrated() && !online.is_link());
            assert!(!online.can_read_unasked());
            let local = of(0x420, tag);
            assert!(local.contains(Attrs::CLOUD) && !local.is_dehydrated());
            assert!(local.can_read_unasked());
        }
        assert!(of(0x1000, 0).is_dehydrated());
        assert!(of(0x4_0000, 0).is_dehydrated());
    }

    #[test]
    fn windows_bits_are_not_touched() {
        for bits in [0, 0x20, 0x2020, 0x40_1620, 0x2000_0020, 0x80] {
            assert_eq!(Attrs::from_windows(bits, 0).windows_bits(), bits);
        }
    }

    #[test]
    fn known_times() {
        // 2026-12-23T08:55:12.3456789Z
        let time = Time::from_unix(1_798_016_112, 345_678_900);
        assert_eq!(time.filetime(), 134_424_897_123_456_789);
        assert_eq!(format!("{time:?}"), "2026-12-23T08:55:12Z");
        assert_eq!(time.unix_seconds(), Some(1_798_016_112));
        assert_eq!(
            format!("{:?}", Time::from_unix(-11_644_473_599, 0)),
            "1601-01-01T00:00:01Z"
        );
        assert_eq!(
            format!("{:?}", Time::from_unix(951_782_400, 0)),
            "2000-02-29T00:00:00Z"
        );
        assert_eq!(Time::from_unix(i64::MAX, 0), Time::UNKNOWN);
        assert_eq!(Time::from_unix(i64::MIN, 0), Time::UNKNOWN);
        assert_eq!(Time::from_filetime(-1), Time::UNKNOWN);
        assert_eq!(Time::UNKNOWN.to_system_time(), None);
        assert_eq!(Time::UNKNOWN.unix_seconds(), None);
    }

    proptest! {
        #[test]
        fn times_are_exact(ticks in 1i64..400_000_000_000_000_000) {
            let time = Time::from_filetime(ticks);
            prop_assert_eq!(time.filetime(), ticks);
            prop_assert_eq!(Time::from(time.to_system_time().unwrap()), time);
        }

        #[test]
        fn calendar(days in -100_000i64..200_000) {
            let (y, m, d) = civil_from_days(days);
            let (y2, m2, d2) = civil_from_days(days + 1);
            prop_assert!((1..=12).contains(&m) && (1..=31).contains(&d));
            prop_assert!((y2, m2, d2) > (y, m, d));
            prop_assert!(d2 == d + 1 || d2 == 1);
        }
    }
}
