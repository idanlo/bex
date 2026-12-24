//! Keys and clicks as the keyboard and the mouse send them.

use std::{thread, time::Duration};

use windows::Win32::{
    Foundation::POINT,
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN,
            MOUSEEVENTF_LEFTUP, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VK_DOWN,
            VK_HOME, VK_LEFT, VK_RIGHT, VK_UP,
        },
        WindowsAndMessaging::{GetCursorPos, SetCursorPos},
    },
};

use super::desktop::Window;
use crate::Fail;

/// Presses keys in order and lets go of them in the opposite order. Only if this window has the keyboard: a reminder or
/// a call that came to the front must not get them.
pub fn press(window: Window, keys: &[VIRTUAL_KEY]) -> Result<(), Fail> {
    if !window.is_front() {
        return Err(Fail::new(
            "another window came to the front, so no key was sent",
        ));
    }
    let down = keys.iter().map(|key| self::key(*key, false));
    let up = keys.iter().rev().map(|key| self::key(*key, true));
    send(&down.chain(up).collect::<Vec<_>>())
}

/// Moves the pointer without clicking.
pub fn point_at(x: i32, y: i32) -> Result<(), Fail> {
    // SAFETY: only numbers.
    unsafe { SetCursorPos(x, y) }.map_err(|e| Fail::new(format!("the pointer can't be moved: {e}")))
}

/// Clicks where the pointer is, if that is in this window and the window is in front.
pub fn click(window: Window) -> Result<(), Fail> {
    let mut at = POINT::default();
    // SAFETY: writes into `at`.
    let known = unsafe { GetCursorPos(&mut at) }.is_ok();
    if !known || !window.is_front() || Window::at(at.x, at.y) != Some(window) {
        return Err(Fail::new(
            "another window came to the front or under the pointer, so no click was sent",
        ));
    }
    send(&[
        mouse(MOUSEINPUT {
            dwFlags: MOUSEEVENTF_LEFTDOWN,
            ..Default::default()
        }),
        mouse(MOUSEINPUT {
            dwFlags: MOUSEEVENTF_LEFTUP,
            ..Default::default()
        }),
    ])
}

/// Events that do nothing. After one Windows lets this program choose the window in front. The second one is a key that
/// no keyboard has and no program knows (0xE8, "unassigned").
pub fn nothing(with_a_key: bool) {
    let none = VIRTUAL_KEY(0xe8);
    let _ = if with_a_key {
        send(&[key(none, false), key(none, true)])
    } else {
        send(&[mouse(MOUSEINPUT::default())])
    };
}

pub fn pause(milliseconds: u64) {
    thread::sleep(Duration::from_millis(milliseconds));
}

fn mouse(input: MOUSEINPUT) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: input },
    }
}

fn key(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if [VK_HOME, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT].contains(&key) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    // SAFETY: only numbers.
    let scan = unsafe { MapVirtualKeyW(u32::from(key.0), MAPVK_VK_TO_VSC) } as u16;
    let input = KEYBDINPUT {
        wVk: key,
        wScan: scan,
        dwFlags: flags,
        ..Default::default()
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: input },
    }
}

fn send(inputs: &[INPUT]) -> Result<(), Fail> {
    // SAFETY: a list of inputs, and the size of one.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        return Ok(());
    }
    Err(Fail::new(
        "Windows did not take the key or click. A window with administrator rights may be in front",
    ))
}
