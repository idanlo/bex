//! One Bex per person: a second start gives what it was asked for to the Bex that runs already, and ends.
//!
//! The first one listens at a named pipe. Its name contains the session, whether Bex runs as administrator, and a key,
//! because those must not answer for each other: two people at one computer, an elevated Bex, tests with a data folder of
//! their own.
//!
//! What arrives was sent by a program of the same person, which can be any program. Treat it as text that somebody
//! typed.

use std::time::Duration;

/// How long a second start waits for the first Bex to say that it has opened a window. After that it opens its own.
pub(crate) const PATIENCE: Duration = Duration::from_secs(3);

/// What this process is.
pub enum Instance {
    /// Nobody else runs. Give it something to do with [`Listener::serve`], and keep it as long as Bex runs.
    First(Listener),
    /// Another Bex has taken the message and shows a window. End now.
    Forwarded,
    /// Another Bex runs, but it doesn't answer, or nobody can tell. Start as usual, without listening.
    Alone,
}

/// Where other starts of Bex arrive.
pub struct Listener(#[cfg(windows)] crate::win::instance::Pipe);

/// Tells the other process that its message was dealt with. When it is dropped without that, the other one opens a window
/// itself.
pub struct Done(std::sync::mpsc::SyncSender<()>);

impl Done {
    /// The window is there.
    pub fn done(self) {
        self.0.try_send(()).ok();
    }
}

impl Instance {
    /// Finds out. Quick when nobody else runs; otherwise it waits up to three seconds. Call it early in `main`, before
    /// anything is set up. `key` keeps apart what should not be one Bex: use the path of the data folder.
    pub fn claim(key: &str, message: &[u8]) -> Self {
        #[cfg(windows)]
        return crate::win::instance::claim(key, message, PATIENCE);
        #[cfg(not(windows))]
        {
            let _ = (key, message, PATIENCE);
            Self::First(Listener())
        }
    }
}

impl Listener {
    /// Starts a thread, `bex-instance`, that waits for other starts and uses no processor time meanwhile. `on_message` is
    /// called on it: send the message on to the main thread, and call [`Done::done`] when the window is there.
    pub fn serve(self, on_message: impl FnMut(Vec<u8>, Done) + Send + 'static) {
        #[cfg(windows)]
        self.0.serve(on_message);
        #[cfg(not(windows))]
        drop(on_message);
    }
}

#[cfg(windows)]
pub(crate) fn listener(pipe: crate::win::instance::Pipe) -> Listener {
    Listener(pipe)
}

#[cfg(windows)]
pub(crate) fn done() -> (Done, std::sync::mpsc::Receiver<()>) {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    (Done(sender), receiver)
}
