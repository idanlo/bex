//! `term keys`: what a program gets of the keys that are pressed. It runs in the terminal that is tested.

use crate::Failure;

/// Reads until a `Q`. Each line has a number, so that a test knows which key it belongs to.
#[cfg(windows)]
pub fn run(raw: bool) -> Result<(), Failure> {
    use std::io::{Read, Write};

    use bex_core::error::Error;
    use windows::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
        ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, INPUT_RECORD, KEY_EVENT,
        LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED, RIGHT_ALT_PRESSED, RIGHT_CTRL_PRESSED,
        ReadConsoleInputW, SHIFT_PRESSED, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
    };

    let failed = |e: windows::core::Error| Error::other(e.message());
    let mut before = CONSOLE_MODE::default();
    // Without any mode the keys come as they are, Ctrl+C too.
    let wanted = match raw {
        true => ENABLE_VIRTUAL_TERMINAL_INPUT,
        false => CONSOLE_MODE(0),
    };
    // SAFETY: the handles of this process stay open, and the place for the answer is ours.
    let input = unsafe {
        let output = GetStdHandle(STD_OUTPUT_HANDLE).map_err(failed)?;
        let modes = ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
        SetConsoleMode(output, modes).map_err(failed)?;
        let input = GetStdHandle(STD_INPUT_HANDLE).map_err(failed)?;
        GetConsoleMode(input, &mut before).map_err(failed)?;
        SetConsoleMode(input, wanted).map_err(failed)?;
        input
    };
    let say = |text: String| {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{text}").and_then(|()| out.flush());
    };
    let mut number = 0;
    if raw {
        say("\x1b[?2004hready".into());
        let (mut all, mut buffer) = (Vec::new(), vec![0; 64 << 10]);
        loop {
            let length = std::io::stdin().lock().read(&mut buffer)?;
            all.extend_from_slice(&buffer[..length]);
            if length == 0 || all == b"Q" {
                break;
            }
            if all.ends_with(b"Q") {
                number += 1;
                let (first, last) = match all.len() {
                    ..40 => (all.as_slice(), &[][..]),
                    length => (&all[..12], &all[length - 12..]),
                };
                let (first, last) = (first.escape_ascii(), last.escape_ascii());
                say(format!("{number}: {} {first}..{last}", all.len()));
                all.clear();
            }
        }
        say("\x1b[?2004l".into());
    } else {
        say("ready".into());
        'reading: loop {
            let (mut records, mut count) = ([INPUT_RECORD::default(); 16], 0);
            // SAFETY: the array is as long as it says.
            unsafe { ReadConsoleInputW(input, &mut records, &mut count) }.map_err(failed)?;
            for record in &records[..count as usize] {
                if u32::from(record.EventType) != KEY_EVENT {
                    continue;
                }
                // SAFETY: it is a key, as was just checked, and any number is a character.
                let (key, char) = unsafe {
                    let key = record.Event.KeyEvent;
                    (key, key.uChar.UnicodeChar)
                };
                let only_held = (16..=18).contains(&key.wVirtualKeyCode);
                if !key.bKeyDown.as_bool() || only_held {
                    continue;
                }
                let held = |any: u32, name| match key.dwControlKeyState & any {
                    0 => "",
                    _ => name,
                };
                number += 1;
                say(format!(
                    "{number}: {} {char:x}{}{}{}",
                    key.wVirtualKeyCode,
                    held(SHIFT_PRESSED, " shift"),
                    held(LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED, " ctrl"),
                    held(LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED, " alt"),
                ));
                if char == u16::from(b'Q') {
                    break 'reading;
                }
            }
        }
    }
    // SAFETY: as above.
    unsafe { SetConsoleMode(input, before) }.map_err(failed)?;
    Ok(())
}

#[cfg(not(windows))]
pub fn run(_: bool) -> Result<(), Failure> {
    Err(bex_core::error::Error::new(bex_core::error::ErrorKind::Unsupported).into())
}
