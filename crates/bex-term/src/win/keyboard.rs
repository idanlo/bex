//! Where characters are on the person's keyboard.

use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW, VkKeyScanW};

/// Windows' number for the key that types a character, its scan code, and whether that takes Shift. For the keyboard
/// layout of the calling thread, which for the window's is the person's. `None` if it isn't there, or needs AltGr.
pub fn place_of(char: u8) -> Option<(u8, u8, bool)> {
    // SAFETY: takes and returns numbers.
    let [code, held] = unsafe { VkKeyScanW(u16::from(char)) }.to_le_bytes();
    if held > 1 {
        return None;
    }
    // SAFETY: as above.
    let scan = unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_VSC) };
    Some((code, scan as u8, held == 1))
}
