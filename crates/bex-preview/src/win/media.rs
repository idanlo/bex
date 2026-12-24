//! What Windows knows about videos and music: the properties Explorer shows in its columns.

use std::path::Path;

use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Storage::EnhancedStorage::*,
        System::Com::{
            CoTaskMemFree,
            StructuredStorage::{PROPVARIANT, PropVariantToStringAlloc, PropVariantToUInt64},
        },
        UI::Shell::{
            IShellItem2,
            PropertiesSystem::{GPS_BESTEFFORT, GPS_DEFAULT, IPropertyStore},
            SHCreateItemFromParsingName,
        },
    },
    core::HSTRING,
};

use crate::api::Fail;

/// Values of a file, as far as there are any. Nothing here is formatted.
#[derive(Clone, Debug, Default, PartialEq)]
#[allow(missing_docs)]
pub struct Properties {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// In steps of 100 ns.
    pub duration: Option<u64>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    /// Frames in 1000 seconds.
    pub frame_rate: Option<u64>,
    /// Four letters: `H264`.
    pub codec: Option<String>,
    /// Bits per second.
    pub bit_rate: Option<u64>,
    /// Samples per second.
    pub sample_rate: Option<u64>,
    pub channels: Option<u64>,
}

/// The path as the shell takes it, which is without `\\?\`.
fn for_shell(path: &Path) -> HSTRING {
    use std::os::windows::ffi::OsStrExt;
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let starts = |prefix: &str| {
        let prefix: Vec<u16> = prefix.encode_utf16().collect();
        units.starts_with(&prefix)
    };
    if starts(r"\\?\UNC\") {
        HSTRING::from_wide(&[&[92, 92], &units[8..]].concat())
    } else if starts(r"\\?\") {
        HSTRING::from_wide(&units[4..])
    } else {
        HSTRING::from_wide(&units)
    }
}

/// Asks the property handler that Windows has for the file. Opens it, and can take a while.
pub fn properties(path: &Path) -> Result<Properties, Fail> {
    super::com();
    let path = for_shell(path);
    // SAFETY: the path outlives the call, and the interface is one that shell items have.
    let store: IPropertyStore = unsafe {
        SHCreateItemFromParsingName::<_, _, IShellItem2>(&path, None).and_then(|item| {
            item.GetPropertyStore(GPS_DEFAULT)
                .or_else(|_| item.GetPropertyStore(GPS_BESTEFFORT))
        })
    }
    .map_err(|e| {
        log::debug!("no properties for {path}: {e}");
        Fail::Unsupported
    })?;
    // SAFETY: a constant key.
    let value = |key: &PROPERTYKEY| unsafe { store.GetValue(key) }.ok();
    let number = |key| value(key).and_then(|v| number(&v));
    let text = |key| value(key).and_then(|v| text(&v));
    Ok(Properties {
        title: text(&PKEY_Title),
        artist: text(&PKEY_Music_Artist),
        album: text(&PKEY_Music_AlbumTitle),
        duration: number(&PKEY_Media_Duration),
        width: number(&PKEY_Video_FrameWidth),
        height: number(&PKEY_Video_FrameHeight),
        frame_rate: number(&PKEY_Video_FrameRate),
        codec: number(&PKEY_Video_FourCC).and_then(|code| {
            let letters = (code as u32).to_le_bytes();
            let plain = letters.iter().all(|b| b.is_ascii_graphic() || *b == b' ');
            plain.then(|| String::from_utf8_lossy(&letters).trim().to_uppercase())
        }),
        bit_rate: number(&PKEY_Video_TotalBitrate).or_else(|| number(&PKEY_Audio_EncodingBitrate)),
        sample_rate: number(&PKEY_Audio_SampleRate),
        channels: number(&PKEY_Audio_ChannelCount),
    })
}

/// `None` for zero too: no video is 0 pixels wide, and some handlers say so of what they don't know.
fn number(value: &PROPVARIANT) -> Option<u64> {
    if value.is_empty() {
        return None; // it would convert to zero
    }
    // SAFETY: a valid value, which is only read.
    let number = unsafe { PropVariantToUInt64(value) }.ok();
    number.filter(|n| *n > 0)
}

fn text(value: &PROPVARIANT) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    // SAFETY: a valid value, which is only read. The text we get is ours to free, after copying it.
    let text = unsafe {
        let raw = PropVariantToStringAlloc(value).ok()?;
        let text = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        text
    };
    (!text.is_empty()).then_some(text)
}
