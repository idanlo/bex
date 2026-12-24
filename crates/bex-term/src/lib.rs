//! Terminal sessions: a shell in a pseudoconsole, the emulator that reads what it writes, and copies of the screen that
//! are cheap to keep up to date. No GPUI: the Terminal tab draws what this publishes.
//!
//! ```no_run
//! use std::sync::mpsc;
//! use bex_term::{Launch, Options, Screen, Session, Size, shells};
//!
//! let shells = shells::installed(); // blocks: on a worker thread, once
//! let shell = shells::choose(&shells, None).unwrap().clone();
//! let (wake, woken) = mpsc::channel(); // in the UI: something that runs `on_wake` on the main thread
//! let session = Session::start(
//!     Launch::new(shell, None),
//!     Size::new(120, 30),
//!     Options::default(),
//!     move || drop(wake.send(())),
//! );
//! let mut screen = Screen::new();
//!
//! while woken.recv().is_ok() {
//!     let news = session.take_news(); // title, folder, bell, …
//!     if news.screen {
//!         // In the UI this is `cx.notify()`, and the update comes with the frame.
//!         session.update(&mut screen);
//!         for row in screen.rows() { /* draw it, unless row.stamp() is one you have drawn here */ }
//!     }
//! }
//! ```
//!
//! # The rules
//!
//! - [`Session`]'s methods return at once and may be called on the main thread, except the two that say they block.
//! - `wake` comes from other threads, and once: the next one follows only after [`Session::take_news`] or
//!   [`Session::update`]. Call [`Session::update`] only when a frame is drawn, so that a program that prints a lot costs
//!   one wake per frame. A tab that isn't in view doesn't call it, and is woken only for news.
//! - After your own calls that change the screen, such as [`Session::scroll`], ask for a frame yourself.
//! - Keys go through [`keys::action`], which knows who gets which key (ux-spec.md, section 16). The mouse goes through
//!   [`mouse::encode`] while the program wants it and Shift isn't held.

#![warn(missing_docs)]

mod emulator;
mod find;
pub mod keys;
mod limits;
mod links;
pub mod mouse;
mod osc;
mod palette;
mod pty;
mod screen;
mod session;
mod share;
pub mod shells;
mod text;
#[cfg(windows)]
mod win;

pub use emulator::{At, Scroll, Select, Size};
pub use find::{Direction, Found};
pub use links::{Link, LinkTarget, PathGuess};
pub use palette::{Palette, Rgb};
pub use screen::{Cell, Cursor, CursorShape, Extra, Modes, Row, Screen, ScrollPosition, Style};
pub use session::{Activity, News, Options, Session, Status};
pub use shells::{Launch, Shell, ShellKind};
