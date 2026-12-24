//! When to look at a clipboard that another program has changed.
//!
//! Windows tells everybody of a change while the program that made it may still be inside its call: it has put an object
//! there, and opens the clipboard a second time to leave plain data in its place. Whoever reads in between keeps the
//! clipboard open and waits for an answer that this program can't give before the clipboard is closed. Its copy then
//! fails. So nobody looks before the clipboard has been left alone for a moment, and a look that can't be answered at
//! once is put off.

use std::time::Duration;

/// How long nothing may have changed before the first look.
pub(crate) const SETTLED: Duration = Duration::from_millis(300);
/// How long until the next look when one could not be answered.
pub(crate) const AGAIN: Duration = Duration::from_millis(500);
/// How often to look at the same content.
pub(crate) const LOOKS: u32 = 10;

/// What a look found.
pub(crate) enum Look<T> {
    Found(T),
    /// Another program is using the clipboard, or doesn't answer.
    Busy,
}

/// The clipboard and a clock.
pub(crate) trait World<T> {
    /// Another number whenever the content is another.
    fn number(&mut self) -> u32;
    /// Never waits for the program that owns the content.
    fn look(&mut self) -> Look<T>;
    fn sleep(&mut self, time: Duration);
}

/// Waits until the clipboard is left alone, and looks at it. Gives the number of what it has seen, and `None` if that
/// could not be read.
pub(crate) fn look<T>(world: &mut impl World<T>) -> (u32, Option<T>) {
    let mut number = world.number();
    let (mut looks, mut wait) = (0, SETTLED);
    loop {
        world.sleep(wait);
        let mut now = world.number();
        if now == number {
            let found = world.look();
            now = world.number();
            if now == number {
                looks += 1;
                match found {
                    Look::Found(found) => return (number, Some(found)),
                    Look::Busy if looks == LOOKS => return (number, None),
                    Look::Busy => wait = AGAIN,
                }
                continue;
            }
        }
        // Something else by now, so all of it again.
        (number, looks, wait) = (now, 0, SETTLED);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Time only passes in `sleep`.
    #[derive(Default)]
    struct Script {
        now: u64,
        /// When the content changes.
        changes: Vec<u64>,
        /// Until when the owner is inside its own call.
        busy_until: u64,
        /// How long a look takes.
        takes: u64,
        looked: Vec<u64>,
    }

    impl World<u32> for Script {
        fn number(&mut self) -> u32 {
            self.changes.iter().filter(|at| **at <= self.now).count() as u32
        }

        fn look(&mut self) -> Look<u32> {
            self.looked.push(self.now);
            let found = self.number();
            self.now += self.takes;
            if self.now < self.busy_until {
                return Look::Busy;
            }
            Look::Found(found)
        }

        fn sleep(&mut self, time: Duration) {
            self.now += time.as_millis() as u64;
        }
    }

    #[test]
    fn looks_once_at_what_stands_still() {
        let mut world = Script::default();
        assert_eq!(look(&mut world), (0, Some(0)));
        assert_eq!(world.looked, [300]);
    }

    #[test]
    fn a_change_starts_the_wait_again() {
        let mut world = Script {
            changes: vec![100, 450, 700],
            ..Script::default()
        };
        assert_eq!(look(&mut world), (3, Some(3)));
        assert_eq!(world.looked, [1200]);
    }

    #[test]
    fn a_busy_owner_is_asked_again_later() {
        let mut world = Script {
            busy_until: 1000,
            ..Script::default()
        };
        assert_eq!(look(&mut world), (0, Some(0)));
        assert_eq!(world.looked, [300, 800, 1300]);
    }

    #[test]
    fn gives_up_on_an_owner_that_never_answers() {
        let mut world = Script {
            busy_until: u64::MAX,
            ..Script::default()
        };
        assert_eq!(look(&mut world), (0, None));
        assert_eq!(world.looked.len(), LOOKS as usize);
    }

    #[test]
    fn new_content_gets_all_its_looks() {
        let mut world = Script {
            changes: vec![4000],
            busy_until: 8000,
            ..Script::default()
        };
        assert_eq!(look(&mut world), (1, Some(1)));
    }

    #[test]
    fn what_changed_during_the_look_does_not_count() {
        let mut world = Script {
            changes: vec![310],
            takes: 20,
            ..Script::default()
        };
        assert_eq!(look(&mut world), (1, Some(1)));
        assert_eq!(world.looked, [300, 620]);
    }
}
