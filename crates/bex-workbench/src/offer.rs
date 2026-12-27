//! The card at the first start, which offers to open Bex with Win+E (ux-spec.md, section 18). The same card says that a new
//! version is ready ([`Case::Update`]), which has nothing to do with Win+E and asks nothing of Windows.
//!
//! What it shows is found out while Bex starts, on the thread that reads the settings: [`look`], and once more
//! [`look_again`] when the start may have changed who has the key. The main thread only ever gets the answer.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use bex_core::error::{Error, ErrorKind, Result};
use bex_platform::win_e::{self, Dead, ExePlace, Opens, Switch};
use bex_settings::{Settings, State, WinEOffer};
use bex_ui::{
    ActiveTheme as _, BODY_STRONG, Button, ControlExt as _, Fonts, LIST, Theme, TooltipExt as _,
    TooltipPlacement, TypeExt as _, label_text_width, metrics,
    motion::{self, Entrance},
    wrapped_lines,
};
use gpui::{
    App, BoxShadow, Context, Div, EventEmitter, FocusHandle, Global, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    AppSettings, AppState, LaunchRequest, OverlayStack, SavedFiles, Workbench,
    actions::Dismiss,
    context, keymap, session,
    win_e::{Answer, change, explain},
};

/// The command of Alt+E.
pub(crate) const COMMAND: &str = "offer.wine.on";
const NAME: &str = "Open Bex with Win+E";
/// Also among the closed sections of `state.json`, see [`mark_in`].
const CLOSED: &str = "offer.wine";
/// In the same list, with the path of the `bex.exe` that can't be started: "Not now" to [`Case::Dead`]. Only the last one is
/// kept, and a dead key that names another one is said again.
const CLOSED_DEAD: &str = "offer.wine.dead=";
/// The same from a place where this Bex could not help. In a good one it can, and says so.
const CLOSED_DEAD_HERE: &str = "offer.wine.dead-here=";

/// The buttons look as if they were off only when Windows takes longer than this. A change takes a frame or two, and grey
/// for so short is a flicker.
const SLOW: Duration = Duration::from_millis(100);

// Numbers of design-language.md section 7, "Card at the first start".

const PADDING: (Pixels, Pixels) = (metrics::SPACE_L, metrics::SPACE_M);
/// Narrower than this, the buttons go below the text.
const NARROW: Pixels = px(760.);
const TEXT_WIDTH: Pixels = px(640.);
const TEXT_GAP: Pixels = px(2.);
const KEY_SIZE: Pixels = px(28.);
const KEY_PADDING: Pixels = px(7.);
/// A path in the second text is shortened when that would need more lines than these.
const LINES: usize = 3;

/// What a start of Bex found out about the offer.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    /// Neither shown nor remembered, for tests: `no-offer`.
    Off,
    /// There is none.
    Nothing,
    /// Another copy of Bex has the key, and it may be gone. [`look_again`] after [`Switch::follow_move`].
    Later,
    /// The card says this.
    Card(Case),
}

/// What the card is about when it comes.
#[derive(Clone, Debug, PartialEq)]
pub enum Case {
    /// The key is the program's that it names, and this Bex could have it.
    Key(Opens),
    /// The key is another Bex's, which can't be started. So Win+E is dead, and that is said also to somebody who has
    /// answered before.
    Dead {
        exe: PathBuf,
        why: Dead,
        /// Where this `bex.exe` is. Only in a good place it offers to open instead.
        place: ExePlace,
    },
    /// This `bex.exe` is somewhere from where it can't always be started.
    Place(ExePlace),
    /// This version is in the place of `bex.exe` and runs after a restart.
    Update(String),
}

impl Case {
    pub(crate) fn is_update(&self) -> bool {
        matches!(self, Self::Update(_))
    }
}

/// Finds out whether the card is to be shown at this start. For the thread that reads the settings: it blocks for
/// microseconds, touches no file and asks no server.
pub fn look(files: &SavedFiles, launch: &LaunchRequest) -> Offer {
    find(files, launch, false, None)
}

/// The same once more, after a `bex.exe` that was moved has got its key back. Only after [`Offer::Later`], or when the Bex
/// that has the key can't be started ([`win_e::Followed::Dead`]).
pub fn look_again(files: &SavedFiles, launch: &LaunchRequest, dead: Option<Dead>) -> Offer {
    find(files, launch, true, dead)
}

fn find(files: &SavedFiles, launch: &LaunchRequest, settled: bool, dead: Option<Dead>) -> Offer {
    let state = files.state();
    let start = Start {
        mark: mark_in(&files.settings(), &state),
        has_places: !launch.open.is_empty(),
        // Always false today: nothing in Bex notes a crash yet.
        crashed: state.running,
        settled,
        dead,
    };
    let was_told = |exe: &Path, place: &ExePlace| was_told_dead(&state, exe, place);
    let found = decide(
        start,
        was_told,
        win_e::opens,
        win_e::keys_are_off,
        win_e::place,
    );
    match found {
        Decision::Offer(offer) => offer,
        Decision::Answered => {
            files.remember_offer(WinEOffer::Answered);
            Offer::Nothing
        }
    }
}

/// What is known without asking Windows.
#[derive(Clone, Copy)]
struct Start {
    mark: WinEOffer,
    /// Somebody wants a certain place, and not to be asked something.
    has_places: bool,
    crashed: bool,
    /// A Bex that was moved has its key back.
    settled: bool,
    /// The Bex that has the key can't be started.
    dead: Option<Dead>,
}

#[derive(Debug, PartialEq)]
enum Decision {
    Offer(Offer),
    /// Win+E opens this Bex, so there is nothing left to ask.
    Answered,
}

fn decide(
    start: Start,
    // That the key is dead was said once, and the answer was "Not now".
    was_told: impl FnOnce(&Path, &ExePlace) -> bool,
    opens: impl FnOnce() -> Result<Opens>,
    keys_are_off: impl FnOnce() -> bool,
    place: impl FnOnce() -> Result<ExePlace>,
) -> Decision {
    let nothing = Decision::Offer(Offer::Nothing);
    if start.mark == WinEOffer::Answered && start.dead.is_none() {
        return nothing;
    }
    let opens = match opens() {
        Ok(Opens::ThisBex) => return Decision::Answered,
        Ok(opens) => opens,
        Err(error) => {
            log::warn!("Win+E: {error}");
            return nothing;
        }
    };
    if start.has_places || start.crashed || keys_are_off() {
        return nothing;
    }
    if matches!(opens, Opens::OtherBex(_)) && !start.settled {
        return Decision::Offer(Offer::Later);
    }
    let place = match place() {
        Ok(place) => place,
        Err(error) => {
            log::warn!("where bex.exe is: {error}");
            return nothing;
        }
    };
    let case = match (start.dead, opens) {
        // Before the answer and the place: nothing else says why Win+E does nothing.
        (Some(why), Opens::OtherBex(exe)) if !was_told(&exe, &place) => {
            Some(Case::Dead { exe, why, place })
        }
        (_, opens) => question(start.mark, place, opens),
    };
    Decision::Offer(case.map_or(Offer::Nothing, Offer::Card))
}

/// What there is to ask somebody who has given this answer, while Win+E works and opens something else.
fn question(mark: WinEOffer, place: ExePlace, opens: Opens) -> Option<Case> {
    match (mark, place) {
        (WinEOffer::Answered, _) => None,
        (_, ExePlace::Good) => Some(Case::Key(opens)),
        // It was told so, and nothing has changed.
        (WinEOffer::BadPlace, _) => None,
        (WinEOffer::NotYet, place) => Some(Case::Place(place)),
    }
}

fn was_told_dead(state: &State, exe: &Path, place: &ExePlace) -> bool {
    let exe = exe.display();
    is_closed(state, &format!("{CLOSED_DEAD}{exe}"))
        || *place != ExePlace::Good && is_closed(state, &format!("{CLOSED_DEAD_HERE}{exe}"))
}

fn close_dead(state: &mut State, exe: &Path, place: &ExePlace) {
    state
        .closed_sections
        .retain(|id| !id.starts_with(CLOSED_DEAD) && !id.starts_with(CLOSED_DEAD_HERE));
    let name = match place {
        ExePlace::Good => CLOSED_DEAD,
        _ => CLOSED_DEAD_HERE,
    };
    close(state, &format!("{name}{}", exe.display()));
}

/// The mark. A Bex from before the card leaves out what it doesn't know when it writes `settings.json`, so "never again"
/// is in `state.json` too, in a list of names that every Bex keeps as it is.
fn mark_in(settings: &Settings, state: &State) -> WinEOffer {
    if is_closed(state, CLOSED) {
        return WinEOffer::Answered;
    }
    settings.win_e_offer
}

fn is_closed(state: &State, name: &str) -> bool {
    state.closed_sections.iter().any(|id| id == name)
}

fn close(state: &mut State, name: &str) {
    if !is_closed(state, name) {
        state.closed_sections.push(name.into());
    }
}

/// Writes the mark down. It takes [`set_mark_in_state`] too.
pub(crate) fn set_mark(mark: WinEOffer, settings: &mut Settings) {
    settings.win_e_offer = mark;
}

/// The other half of [`set_mark`].
pub(crate) fn set_mark_in_state(mark: WinEOffer, state: &mut State) {
    if mark == WinEOffer::Answered {
        close(state, CLOSED);
    }
}

/// The offer of this run.
struct Offers {
    /// For the first window, which takes it.
    first: Option<Case>,
    /// The first window.
    window: Option<WeakEntity<Workbench>>,
    off: bool,
    /// Nothing comes after what [`offer_late`] has got.
    over: bool,
}

impl Global for Offers {}

/// Gives the first window the card. Call it before that window is opened.
pub fn init_offer(offer: Offer, cx: &mut App) {
    cx.set_global(Offers {
        off: offer == Offer::Off,
        first: match offer {
            Offer::Card(case) => Some(case),
            _ => None,
        },
        window: None,
        over: false,
    });
}

/// The start is over, and [`offer_late`] won't be called any more.
pub fn no_more_offers(cx: &mut App) {
    if cx.has_global::<Offers>() {
        cx.global_mut::<Offers>().over = true;
    }
}

/// Whether a card can still come into this window.
pub(crate) fn can_come(window: &WeakEntity<Workbench>, cx: &App) -> bool {
    cx.try_global::<Offers>()
        .is_some_and(|offers| !offers.over && offers.window.as_ref() == Some(window))
}

/// Something to offer that wasn't known at [`init_offer`]. The card comes into the first window, also when that is still
/// being opened.
pub fn offer_late(offer: Offer, cx: &mut App) {
    let Offer::Card(case) = offer else { return };
    if !cx.has_global::<Offers>() {
        return;
    }
    let offers = cx.global_mut::<Offers>();
    match offers.window.clone() {
        Some(window) => {
            window
                .update(cx, |workbench, cx| workbench.offer_late(case, cx))
                .ok();
        }
        None => offers.first = Some(case),
    }
}

/// Says in the window that was used last that this version is ready.
pub fn offer_update(version: String, cx: &mut App) {
    if let Some(workbench) = session::last_workbench(cx) {
        workbench.update(cx, |workbench, cx| {
            workbench.offer_late(Case::Update(version), cx);
        });
    }
}

/// What the first window has to show. A window that is made later gets nothing.
pub(crate) fn claim(window: WeakEntity<Workbench>, cx: &mut App) -> Option<Case> {
    if !cx.has_global::<Offers>() {
        return None;
    }
    let offers = cx.global_mut::<Offers>();
    if offers.window.is_none() {
        offers.window = Some(window);
    }
    offers.first.take()
}

fn is_off(cx: &App) -> bool {
    cx.try_global::<Offers>().is_some_and(|offers| offers.off)
}

/// Remembers the answer.
fn remember(mark: WinEOffer, cx: &mut App) {
    if is_off(cx) {
        return;
    }
    AppSettings::update(cx, |settings| set_mark(mark, settings));
    AppState::update(cx, |state| set_mark_in_state(mark, state));
}

/// The switch in Settings was used. That is an answer too, and the card would now say something that is not so.
pub(crate) fn answered_in_settings(cx: &mut App) {
    remember(WinEOffer::Answered, cx);
    for workbench in Workbench::all(cx) {
        workbench.update(cx, |workbench, cx| workbench.drop_win_e_offer(cx));
    }
}

/// Windows has looked for the copy of Bex that has the key.
pub(crate) fn found(exe: &Path, dead: Option<Dead>, cx: &mut App) {
    for workbench in Workbench::all(cx) {
        workbench.update(cx, |workbench, cx| {
            workbench.found_for_offer(exe, dead, cx);
        });
    }
}

/// What the card says now.
#[derive(Clone, Debug, PartialEq)]
enum Now {
    Asks(Case),
    Done {
        before: Opens,
        in_downloads: bool,
    },
    Failed {
        /// "Undo" did, not the yes.
        undo: bool,
        holder: Opens,
        error: Error,
    },
}

/// The button before "Not now".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Main {
    On,
    Undo,
    Retry,
    Show,
    Restart,
}

impl Main {
    fn id_and_text(self) -> (&'static str, &'static str) {
        match self {
            Self::On => (COMMAND, NAME),
            Self::Undo => ("offer.wine.undo", "Undo"),
            Self::Retry => ("offer.wine.retry", "Try again"),
            Self::Show => ("offer.wine.show", "Show bex.exe"),
            Self::Restart => ("offer.update.restart", "Restart"),
        }
    }
}

impl Now {
    fn main(&self) -> Option<Main> {
        match self {
            Self::Asks(
                Case::Key(_)
                | Case::Dead {
                    place: ExePlace::Good,
                    ..
                },
            ) => Some(Main::On),
            Self::Asks(Case::Place(_) | Case::Dead { .. }) => Some(Main::Show),
            Self::Asks(Case::Update(_)) => Some(Main::Restart),
            Self::Done { .. } => Some(Main::Undo),
            // What a company has locked stays locked.
            Self::Failed {
                undo: false, error, ..
            } if error.kind() == ErrorKind::AccessDenied => None,
            Self::Failed { .. } => Some(Main::Retry),
        }
    }

    fn close(&self) -> &'static str {
        match self {
            Self::Asks(_) => "Not now",
            _ => "Close",
        }
    }

    fn first_line(&self) -> String {
        match self {
            Self::Asks(Case::Place(place)) => match place {
                ExePlace::Temporary => "Win+E can open Bex once bex.exe has a place to stay.",
                ExePlace::TooLong => "Win+E can open Bex once bex.exe has a shorter path.",
                _ => "Win+E can open Bex once bex.exe is on this PC.",
            }
            .into(),
            Self::Asks(Case::Key(holder)) => match holder {
                Opens::Other(_) => {
                    format!("Win+E opens {} now. It can open Bex instead.", name(holder))
                }
                Opens::OtherBex(_) => {
                    "Win+E opens another copy of Bex now. It can open this one instead.".into()
                }
                _ => "Win+E can open Bex instead of File Explorer.".into(),
            },
            Self::Asks(Case::Dead { why, .. }) => match why {
                Dead::Gone => "Win+E doesn't work now: the copy of Bex that it opens is gone.",
                Dead::Away => {
                    "Win+E doesn't work now: it opens a copy of Bex that can't be reached."
                }
            }
            .into(),
            Self::Asks(Case::Update(version)) => {
                format!("Bex {version} is ready. Restart to update.")
            }
            Self::Done { .. } => "Win+E opens Bex now.".into(),
            Self::Failed { undo: true, .. } => "Win+E still opens Bex.".into(),
            Self::Failed { holder, .. } => format!("Win+E still opens {}.", name(holder)),
        }
    }

    /// The place in the second text, which can be long.
    fn path(&self) -> Option<String> {
        match self {
            Self::Asks(Case::Place(ExePlace::Network(place) | ExePlace::Removable(place))) => {
                Some(place.clone())
            }
            Self::Asks(Case::Key(Opens::OtherBex(exe)) | Case::Dead { exe, .. }) => {
                Some(exe.display().to_string())
            }
            _ => None,
        }
    }

    fn second_text(&self, path: &str) -> String {
        const COPY: &str =
            "Copy bex.exe to a folder on this PC and start it there: Bex then asks again.";
        match self {
            Self::Asks(Case::Place(place)) => match place {
                ExePlace::Temporary => format!(
                    "It runs from a temporary folder now, as it does when it is started inside a zip, and Windows may \
                     empty that. {COPY}"
                ),
                ExePlace::Network(_) => format!(
                    "It runs from {path} now. From there Win+E would be slow, and do nothing while the network is away. \
                     {COPY}"
                ),
                ExePlace::Removable(_) => format!(
                    "It runs from {path} now. Win+E would do nothing while that drive is away. {COPY}"
                ),
                ExePlace::TooLong | ExePlace::Good => {
                    "Windows can't start it with Win+E from a path this long. Move bex.exe to a folder with a shorter \
                     one and start it there: Bex then asks again."
                        .into()
                }
            },
            Self::Asks(Case::Key(Opens::OtherBex(_))) => {
                format!("The other one is {path}. This changes Windows for you only.")
            }
            Self::Asks(Case::Dead { why, place, .. }) => {
                let is = match why {
                    Dead::Gone => "was",
                    Dead::Away => "is",
                };
                let here = match place {
                    ExePlace::Good => {
                        return format!(
                            "That copy {is} {path}. Win+E can open this one instead. This changes Windows for you only."
                        );
                    }
                    ExePlace::Temporary => "runs from a temporary folder",
                    ExePlace::Network(_) => "runs from the network",
                    ExePlace::Removable(_) => "runs from a removable drive",
                    ExePlace::TooLong => "has a path that is too long for Win+E",
                };
                // At its start in a good place, Bex takes the key from a copy that is gone, and asks about any other.
                let then = match why {
                    Dead::Gone => "Win+E then opens that one",
                    Dead::Away => "Bex then asks again",
                };
                format!(
                    "That copy {is} {path}. This one {here}. Copy bex.exe to a folder on this PC and start it there: \
                     {then}."
                )
            }
            Self::Asks(Case::Update(_)) => String::new(),
            Self::Asks(Case::Key(_)) => {
                "It changes Windows for you only. The taskbar's File Explorer button opens Bex too, the one in Start \
                 doesn't. On a company PC, ask IT first: security software may report it."
                    .into()
            }
            Self::Done {
                before,
                in_downloads,
            } => {
                let undo = match before {
                    Opens::Other(program) if program.is_empty() => {
                        "Undo puts the other program back, here or later in Settings, Startup.".into()
                    }
                    Opens::Other(program) => {
                        format!("Undo puts {program} back, here or later in Settings, Startup.")
                    }
                    // Settings can't know which copy that was.
                    Opens::OtherBex(_) => {
                        "Undo gives Win+E back to the other copy of Bex. Settings, Startup, can give it back to File \
                         Explorer."
                            .into()
                    }
                    _ => "Undo this here, or later in Settings, Startup.".to_owned(),
                };
                let place = if *in_downloads {
                    ", which is in Downloads now"
                } else {
                    ""
                };
                format!(
                    "So does the File Explorer button on the taskbar. {undo} Turn it off there before you delete \
                     bex.exe{place}, or Win+E stops working."
                )
            }
            Self::Failed { error, .. } => explain(Switch::WinE, error).into(),
        }
    }

    /// What is left of this when Windows says that Win+E opens something else than before.
    fn after(&self, opens: &Opens) -> After {
        let is_on = *opens == Opens::ThisBex;
        let holds = match self {
            Self::Asks(Case::Key(holder))
            | Self::Failed {
                undo: false,
                holder,
                ..
            } => holder == opens,
            Self::Asks(Case::Dead { exe, .. }) => {
                if !is_on && !matches!(opens, Opens::OtherBex(other) if other == exe) {
                    return After::Works(opens.clone());
                }
                !is_on
            }
            // Who has the key is nothing to that card, as long as it isn't this Bex.
            Self::Asks(Case::Place(_)) => !is_on,
            Self::Asks(Case::Update(_)) => true,
            Self::Done { .. } | Self::Failed { undo: true, .. } => is_on,
        };
        match (holds, is_on) {
            (true, _) => After::Same,
            (false, true) => After::NothingToAsk,
            (false, false) => After::Asks(Case::Key(opens.clone())),
        }
    }
}

/// See [`Now::after`].
#[derive(Debug, PartialEq)]
enum After {
    Same,
    Asks(Case),
    /// It was dead, and opens this now.
    Works(Opens),
    NothingToAsk,
}

/// The program that has the key, in the middle of a sentence.
fn name(holder: &Opens) -> &str {
    match holder {
        Opens::FileExplorer => "File Explorer",
        Opens::ThisBex => "Bex",
        Opens::OtherBex(_) => "another copy of Bex",
        Opens::Other(program) if program.is_empty() => "another program",
        Opens::Other(program) => program,
    }
}

/// What the window has to do for the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OfferEvent {
    /// Its words changed, and with them perhaps its height.
    Changed,
    /// "Show bex.exe".
    ShowExe,
    /// "Restart".
    Restart,
    /// It was answered or closed. The status bar says the rest.
    Closed(Option<&'static str>),
}

/// The card.
pub(crate) struct OfferCard {
    now: Now,
    /// Windows is being asked. For a frame or two.
    working: bool,
    /// It takes longer than [`SLOW`].
    is_slow: bool,
    /// How often the words changed. An answer from before the last change is old.
    said: usize,
    /// Until then a key may be the second press of the one that changed the words.
    unread_until: Option<Instant>,
    /// The window was behind another one, and there anything can have happened.
    was_behind: bool,
    focus: FocusHandle,
    main: FocusHandle,
    close: FocusHandle,
    /// Of a card that came after the first frame.
    entrance: Option<Entrance>,
    laid_out: Option<(Pixels, f32, Laid)>,
    _activation: Subscription,
}

/// How the card fills its place.
#[derive(Clone)]
struct Laid {
    narrow: bool,
    text_width: Pixels,
    height: Pixels,
    second: SharedString,
    /// All of the second text, when it had to be shortened.
    whole: Option<SharedString>,
    main_width: Pixels,
    close_width: Pixels,
}

impl EventEmitter<OfferEvent> for OfferCard {}

impl OfferCard {
    pub(crate) fn new(
        case: Case,
        is_late: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            now: Now::Asks(case),
            working: false,
            is_slow: false,
            said: 0,
            unread_until: None,
            was_behind: is_late && !window.is_window_active(),
            focus: cx.focus_handle(),
            main: cx.focus_handle().tab_index(0).tab_stop(true),
            close: cx.focus_handle().tab_index(0).tab_stop(true),
            entrance: is_late.then(Entrance::new),
            laid_out: None,
            // Another copy of Bex may have taken Win+E meanwhile, or given it back.
            _activation: cx.observe_window_activation(window, |card, window, cx| {
                if !window.is_window_active() {
                    card.was_behind = true;
                } else if std::mem::take(&mut card.was_behind) {
                    card.look(cx);
                }
            }),
        }
    }

    /// Asks Windows whether what the card says still holds. Whether the other copy of Bex is still there comes later, in
    /// [`Self::found`].
    fn look(&mut self, cx: &mut Context<Self>) {
        if self.is_update() {
            return;
        }
        let said = self.said;
        let looking = change(Switch::WinE, || Ok(()), cx);
        cx.spawn(async move |card, cx| {
            let Some(opens) = looking.await.opens else {
                return;
            };
            card.update(cx, |card, cx| {
                if card.working || card.said != said {
                    return;
                }
                match card.now.after(&opens) {
                    After::Same => {}
                    After::Asks(case) => card.say(Now::Asks(case), cx),
                    After::Works(opens) => card.works_again(opens, cx),
                    After::NothingToAsk => {
                        remember(WinEOffer::Answered, cx);
                        cx.emit(OfferEvent::Closed(None));
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// The key is this copy's, and Windows has looked whether it can be started.
    pub(crate) fn found(&mut self, exe: &Path, dead: Option<Dead>, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let place = match &self.now {
            Now::Asks(Case::Dead {
                exe: other, why, ..
            }) if other == exe && dead == Some(*why) => return,
            Now::Asks(Case::Dead { place, .. }) => place.clone(),
            Now::Asks(Case::Place(place)) => {
                if dead.is_none() || was_told_dead(&AppState::get(cx), exe, place) {
                    return;
                }
                place.clone()
            }
            // The card would not be here if this bex.exe were in a bad place.
            Now::Asks(Case::Key(_)) | Now::Done { .. } if dead.is_some() => ExePlace::Good,
            _ => return,
        };
        let exe = exe.to_owned();
        match dead {
            Some(why) => self.say(Now::Asks(Case::Dead { exe, why, place }), cx),
            None => self.works_again(Opens::OtherBex(exe), cx),
        }
    }

    /// The key was dead and is not any more. Then the card has something to ask only if that was not answered before.
    fn works_again(&mut self, opens: Opens, cx: &mut Context<Self>) {
        let Now::Asks(Case::Dead { place, .. }) = &self.now else {
            return;
        };
        let mark = mark_in(&AppSettings::get(cx), &AppState::get(cx));
        match question(mark, place.clone(), opens) {
            Some(case) => self.say(Now::Asks(case), cx),
            None => cx.emit(OfferEvent::Closed(None)),
        }
    }

    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Where F6 leads.
    pub(crate) fn first_button(&self) -> &FocusHandle {
        match self.now.main() {
            Some(_) => &self.main,
            None => &self.close,
        }
    }

    /// Whether Alt+E means something.
    pub(crate) fn offers_switch(&self) -> bool {
        self.now.main() == Some(Main::On) && !self.working
    }

    pub(crate) fn is_update(&self) -> bool {
        matches!(&self.now, Now::Asks(case) if case.is_update())
    }

    /// The yes was heard, so the card has nothing more to ask.
    pub(crate) fn is_done(&self) -> bool {
        matches!(self.now, Now::Done { .. })
    }

    /// The window drew its first frame with the card in it, or something else came in between: it doesn't arrive again.
    pub(crate) fn has_arrived(&mut self) {
        self.entrance = None;
    }

    fn say(&mut self, now: Now, cx: &mut Context<Self>) {
        self.now = now;
        self.said += 1;
        self.laid_out = None;
        // The new text is the feedback, on the next frame.
        self.entrance = None;
        cx.emit(OfferEvent::Changed);
        cx.notify();
    }

    /// Alt+E.
    pub(crate) fn turn_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change(true, true, window, cx);
    }

    /// Who had the key before the yes. It gets it back.
    fn before(&self) -> Opens {
        match &self.now {
            Now::Asks(Case::Key(holder)) | Now::Failed { holder, .. } => holder.clone(),
            Now::Done { before, .. } => before.clone(),
            // A Bex that can't be started doesn't get it back: Win+E would be dead again.
            Now::Asks(Case::Place(_) | Case::Dead { .. } | Case::Update(_)) => Opens::FileExplorer,
        }
    }

    fn change(&mut self, on: bool, by_keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.working, true) {
            return;
        }
        cx.notify();
        let before = self.before();
        let said = self.said;
        let gives_back = !on && matches!(before, Opens::OtherBex(_));
        let changing = change(
            Switch::WinE,
            move || match before {
                _ if on => win_e::turn_on(),
                Opens::OtherBex(exe) => win_e::give_back(&exe),
                _ => win_e::turn_off(),
            },
            cx,
        );
        cx.spawn_in(window, async move |card, cx| {
            cx.background_executor().timer(SLOW).await;
            let is_working = |card: &Self| card.working && card.said == said;
            // Win+E is off already, and only the server of the other copy hasn't answered. That can take 20 seconds.
            if gives_back
                && card
                    .read_with(cx, |card, _| is_working(card))
                    .unwrap_or(false)
            {
                let Ok(looking) = cx.update(|_, cx| change(Switch::WinE, || Ok(()), cx)) else {
                    return;
                };
                let answer = looking.await;
                if matches!(&answer.opens, Some(opens) if *opens != Opens::ThisBex) {
                    card.update_in(cx, |card, window, cx| {
                        if is_working(card) {
                            card.changed(on, answer, false, cx);
                            card.after_keys(by_keyboard, window, cx);
                        }
                    })
                    .ok();
                    return;
                }
            }
            card.update(cx, |card, cx| {
                if is_working(card) {
                    card.is_slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        let in_downloads = cx
            .background_executor()
            .spawn(async move { on && win_e::is_in_downloads() });
        cx.spawn_in(window, async move |card, cx| {
            let (answer, in_downloads) = (changing.await, in_downloads.await);
            card.update_in(cx, |card, window, cx| {
                if card.said != said {
                    // It didn't wait. The other copy may have the key back now.
                    card.look(cx);
                    return;
                }
                card.changed(on, answer, in_downloads, cx);
                card.after_keys(by_keyboard, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Puts the keyboard on "Close" or "Not now", where a second Enter does no harm. After Alt+E in the list it stays there.
    fn after_keys(&self, by_keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if by_keyboard && self.focus.contains_focused(window, cx) {
            window.focus(&self.close, cx);
        }
    }

    fn changed(&mut self, on: bool, answer: Answer, in_downloads: bool, cx: &mut Context<Self>) {
        self.working = false;
        self.is_slow = false;
        self.unread_until = Some(OverlayStack::double_click_over(cx));
        let before = self.before();
        let is_on = answer.opens.as_ref() == Some(&Opens::ThisBex);
        let now = match answer.opens {
            Some(_) if on && is_on => {
                remember(WinEOffer::Answered, cx);
                Now::Done {
                    before,
                    in_downloads,
                }
            }
            Some(opens) if !on && !is_on => Now::Asks(Case::Key(opens)),
            opens => Now::Failed {
                undo: !on,
                holder: if on { opens.unwrap_or(before) } else { before },
                error: answer
                    .problem
                    .unwrap_or_else(|| Error::new(ErrorKind::Other)),
            },
        };
        self.say(now, cx);
    }

    /// Whether a press means what the button says. Not while Windows is being asked, and not when it comes so soon after
    /// new words that nobody has read them. With the mouse the [`OverlayStack`] sees to that.
    fn is_meant(&self, by_keyboard: bool, cx: &App) -> bool {
        let is_unread = self
            .unread_until
            .is_some_and(|until| cx.background_executor().now() < until);
        !self.working && !(by_keyboard && is_unread)
    }

    fn press_main(&mut self, by_keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_meant(by_keyboard, cx) {
            return;
        }
        match (self.now.main(), &self.now) {
            (Some(Main::On), _) => self.change(true, by_keyboard, window, cx),
            (Some(Main::Undo), _) => self.change(false, by_keyboard, window, cx),
            (Some(Main::Retry), Now::Failed { undo, .. }) => {
                self.change(!undo, by_keyboard, window, cx);
            }
            (Some(Main::Show), _) => cx.emit(OfferEvent::ShowExe),
            (Some(Main::Restart), _) => cx.emit(OfferEvent::Restart),
            _ => {}
        }
        if !by_keyboard {
            OverlayStack::of(window, cx).update(cx, |stack, cx| stack.was_answered(cx));
        }
    }

    fn press_close(&mut self, by_keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_meant(by_keyboard, cx) {
            return;
        }
        if let Now::Asks(Case::Dead { exe, place, .. }) = &self.now
            && !is_off(cx)
        {
            AppState::update(cx, |state| close_dead(state, exe, place));
        }
        let (mark, then) = match &self.now {
            // It runs from the next start on anyway, and Settings, About, says so until then.
            Now::Asks(Case::Update(_)) => (None, None),
            Now::Asks(Case::Dead { why, place, .. }) if *place != ExePlace::Good => (
                // An answer from before stays one.
                Some(match mark_in(&AppSettings::get(cx), &AppState::get(cx)) {
                    WinEOffer::NotYet => WinEOffer::BadPlace,
                    mark => mark,
                }),
                Some(match why {
                    Dead::Gone => "Win+E works again when bex.exe is in a better place.",
                    Dead::Away => "Bex asks again when bex.exe is in a better place.",
                }),
            ),
            Now::Asks(Case::Place(_)) => (
                Some(WinEOffer::BadPlace),
                Some("Bex asks again when bex.exe is in a better place."),
            ),
            Now::Asks(Case::Key(_) | Case::Dead { .. }) => (
                Some(WinEOffer::Answered),
                Some("You can open Bex with Win+E later: Settings, Startup."),
            ),
            Now::Done { .. } | Now::Failed { .. } => (Some(WinEOffer::Answered), None),
        };
        if let Some(mark) = mark {
            remember(mark, cx);
        }
        cx.emit(OfferEvent::Closed(then));
        if !by_keyboard {
            OverlayStack::of(window, cx).update(cx, |stack, cx| stack.was_answered(cx));
        }
    }

    /// Lays the card out for this width and says how high it is.
    pub(crate) fn fit(&mut self, width: Pixels, window: &Window, cx: &App) -> Pixels {
        let theme = cx.theme();
        let scale = theme.fonts.scale;
        if let Some((for_width, for_scale, laid)) = &self.laid_out
            && (*for_width, *for_scale) == (width, scale)
        {
            return laid.height;
        }
        let laid = lay_out(&self.now, width, &theme, window);
        let height = laid.height;
        self.laid_out = Some((width, scale, laid));
        height
    }

    fn button(&self, main: Main, laid: &Laid, cx: &mut Context<Self>) -> Div {
        let (id, text) = main.id_and_text();
        let second = laid.whole.as_ref().unwrap_or(&laid.second);
        let keys = keymap::shortcut(COMMAND, cx).filter(|_| main == Main::On);
        let description = match &keys {
            Some(keys) => format!("{second} {keys}").into(),
            None => second.clone(),
        };
        div().flex().w(laid.main_width).child(
            Button::new(id, text)
                .accent(matches!(main, Main::On | Main::Restart))
                .disabled(self.is_slow)
                .fill_width()
                .when(!second.is_empty(), |button| button.description(description))
                .shortcut(keys)
                .track_focus(&self.main)
                .keep_focus_on_click()
                .on_press(cx.listener(|card, press: &bex_ui::Press, window, cx| {
                    card.press_main(press.by_keyboard(), window, cx);
                })),
        )
    }

    fn close_button(&self, first: &str, laid: &Laid, cx: &mut Context<Self>) -> Div {
        let text = self.now.close();
        let button = Button::new("offer.close", text)
            .disabled(self.is_slow)
            .fill_width()
            .track_focus(&self.close)
            .keep_focus_on_click()
            .on_press(cx.listener(|card, press: &bex_ui::Press, window, cx| {
                card.press_close(press.by_keyboard(), window, cx);
            }));
        // The keyboard is here after a yes, and nothing else says how that ended.
        let button = match &self.now {
            Now::Asks(_) => button,
            _ => button.description(format!("{first} {}", laid.second)),
        };
        div().flex().w(laid.close_width).child(button)
    }
}

/// "Win" and "E", as wide as they are drawn.
fn keys(fonts: &Fonts, window: &Window) -> [(SharedString, Pixels); 2] {
    ["Win", "E"].map(|key| {
        let key = SharedString::from(key);
        let width = label_text_width(&key, fonts, window);
        let width = width + (KEY_PADDING + metrics::STROKE_WIDTH) * 2.;
        (key, width.max(KEY_SIZE))
    })
}

fn lay_out(now: &Now, width: Pixels, theme: &Theme, window: &Window) -> Laid {
    let fonts = &theme.fonts;
    let natural = |text: &str| Button::new("", text.to_owned()).natural_width(fonts, window);
    let main_width = (now.main()).map_or(px(0.), |main| natural(main.id_and_text().1));
    let close_width = natural(now.close());
    let narrow = width < NARROW;
    let mut room = width - PADDING.0 * 2.;
    let is_update = matches!(now, Now::Asks(Case::Update(_)));
    if !is_update {
        let keys = keys(fonts, window);
        room -= (keys.iter()).fold(metrics::SPACE_XS, |sum, (_, width)| sum + *width);
        room -= if narrow {
            metrics::SPACE_S
        } else {
            metrics::SPACE_L
        };
    }
    if !narrow {
        room -= metrics::SPACE_XL + close_width;
        if main_width > px(0.) {
            room -= main_width + metrics::SPACE_S;
        }
    }
    let text_width = room.clamp(px(1.), TEXT_WIDTH);

    let (strong, list) = (BODY_STRONG.scaled(fonts.scale), LIST.scaled(fonts.scale));
    let lines = |text: &str| {
        let text = SharedString::from(text.to_owned());
        wrapped_lines(&text, &fonts.small, list, text_width, window)
    };
    let path = now.path().unwrap_or_default();
    let whole = now.second_text(&path);
    let second = shorten(
        &path,
        |path| now.second_text(path),
        |text| lines(text) <= LINES,
    );
    let first = SharedString::from(now.first_line());
    let text_height = strong.line_height
        * wrapped_lines(&first, &fonts.text, strong, text_width, window) as f32
        + if second.is_empty() {
            px(0.)
        } else {
            TEXT_GAP + list.line_height * lines(&second) as f32
        };
    let button = theme.sizes.control_height;
    let inside = if narrow {
        text_height + metrics::SPACE_M + button
    } else {
        let keys = if is_update { px(0.) } else { KEY_SIZE };
        text_height.max(button).max(keys)
    };
    Laid {
        narrow,
        text_width,
        height: metrics::STROKE_WIDTH + PADDING.1 * 2. + inside,
        whole: (whole != second).then(|| whole.into()),
        second: second.into(),
        main_width,
        close_width,
    }
}

/// The text with as much of the path as fits. What is left out is in the middle: the disk and the end say most.
fn shorten(path: &str, text: impl Fn(&str) -> String, fits: impl Fn(&str) -> bool) -> String {
    let whole = text(path);
    if fits(&whole) {
        return whole;
    }
    let letters: Vec<char> = path.chars().collect();
    let mut keep = letters.len();
    loop {
        keep = keep * 9 / 10;
        let head = keep / 2;
        let tail = &letters[letters.len() - (keep - head)..];
        let short: String = letters[..head]
            .iter()
            .chain(['\u{2026}'].iter())
            .chain(tail)
            .collect();
        let text = text(&short);
        if keep == 0 || fits(&text) {
            return text;
        }
    }
}

impl Render for OfferCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let laid = match &self.laid_out {
            Some((.., laid)) => laid.clone(),
            None => lay_out(&self.now, window.viewport_size().width, &theme, window),
        };
        let first = SharedString::from(self.now.first_line());
        let whole = laid.whole.clone().unwrap_or_else(|| laid.second.clone());

        let is_update = self.is_update();
        let name = if is_update {
            "offer.update"
        } else {
            "offer.wine"
        };
        let keys = div().flex().flex_none().gap(metrics::SPACE_XS).children(
            keys(&theme.fonts, window).map(|(key, width)| {
                // The lower edge is the thickness of the key. A border has one colour, so that edge is painted inside it.
                let edge = BoxShadow::new(
                    px(0.),
                    -metrics::STROKE_WIDTH_THICK,
                    colors.control_strong_stroke_color_default,
                );
                div()
                    .w(width)
                    .h(KEY_SIZE)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .bg(colors.control_fill_color_default)
                    .border_1()
                    .border_color(colors.control_stroke_color_default)
                    .shadow(vec![edge.inset()])
                    .type_group_label(&theme.fonts)
                    .child(key)
            }),
        );
        let text = div()
            .relative()
            .flex_none()
            .w(laid.text_width)
            .flex()
            .flex_col()
            .gap(TEXT_GAP)
            .child(
                div()
                    .control(name, Role::Label, first.clone())
                    .type_body_strong(&theme.fonts)
                    .child(first.clone()),
            )
            .when(!is_update, |text| {
                text.child(
                    div()
                        .control("offer.wine.text", Role::Label, whole.clone())
                        .relative()
                        .text_color(colors.text_fill_color_secondary)
                        .child(laid.second.clone())
                        .when_some(laid.whole.clone(), |line, whole| {
                            line.tooltip_text("offer.wine.text", whole, TooltipPlacement::Above)
                        }),
                )
            });
        let main = self.now.main().map(|main| self.button(main, &laid, cx));
        let close = self.close_button(&first, &laid, cx);
        let buttons = div()
            .flex()
            .flex_none()
            .gap(metrics::SPACE_S)
            .children(main)
            .child(close);

        let card = div()
            .control("offer", Role::Region, first)
            .when(!is_update, |card| card.aria_description(whole))
            .key_context(context::OFFER)
            .track_focus(&self.focus)
            // Whatever is clicked here, the keyboard stays in the list.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_action(cx.listener(|_, _: &Dismiss, window, cx| {
                if let Some(workbench) = Workbench::of(window, cx) {
                    workbench.update(cx, |workbench, cx| {
                        workbench.focus_pane(crate::Pane::Content, window, cx);
                    });
                }
            }))
            .size_full()
            .px(PADDING.0)
            .py(PADDING.1)
            .border_t_1()
            .border_color(colors.divider_stroke_color_default)
            .type_list(&theme.fonts)
            .flex()
            .map(|card| {
                if is_update {
                    card.items_center()
                } else {
                    card.items_start().child(keys)
                }
            });
        let card = if laid.narrow {
            card.gap(metrics::SPACE_S).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_M)
                    .child(text)
                    .child(buttons),
            )
        } else {
            card.child(text.when(!is_update, |text| text.ml(metrics::SPACE_L)))
                .child(div().flex_1())
                .child(buttons)
        };
        match &self.entrance {
            Some(entrance) if entrance.progress() < 1. && !cx.reduce_motion() => entrance.fade_in(
                "offer.arrives",
                motion::DURATION_DIALOG_IN,
                None,
                Vec::new(),
                card,
            ),
            _ => card.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: Start = Start {
        mark: WinEOffer::NotYet,
        has_places: false,
        crashed: false,
        settled: false,
        dead: None,
    };

    fn found(start: Start, opens: Opens, place: ExePlace) -> Decision {
        decide(start, |_, _| false, || Ok(opens), || false, || Ok(place))
    }

    fn other_bex() -> Opens {
        Opens::OtherBex(r"D:\Tools\bex.exe".into())
    }

    fn card(case: Case) -> Decision {
        Decision::Offer(Offer::Card(case))
    }

    #[test]
    fn it_is_offered_until_there_is_an_answer() {
        let nothing = Decision::Offer(Offer::Nothing);
        for holder in [Opens::FileExplorer, Opens::Other("Files.exe".into())] {
            let ask = |start| found(start, holder.clone(), ExePlace::Good);
            assert_eq!(ask(FIRST), card(Case::Key(holder.clone())));
            for start in [
                Start {
                    mark: WinEOffer::Answered,
                    ..FIRST
                },
                Start {
                    has_places: true,
                    ..FIRST
                },
                Start {
                    crashed: true,
                    ..FIRST
                },
            ] {
                assert_eq!(ask(start), nothing);
            }
        }
        let off = decide(
            FIRST,
            |_, _| false,
            || Ok(Opens::FileExplorer),
            || true,
            || Ok(ExePlace::Good),
        );
        assert_eq!(off, nothing, "Win+E does nothing on that PC");
        let failed = || Err(Error::new(ErrorKind::AccessDenied));
        let unread = decide(FIRST, |_, _| false, failed, || false, || Ok(ExePlace::Good));
        assert_eq!(unread, nothing, "the next start asks again");
    }

    #[test]
    fn an_answer_costs_no_question_to_windows() {
        let start = Start {
            mark: WinEOffer::Answered,
            ..FIRST
        };
        decide(
            start,
            |_, _| unreachable!(),
            || unreachable!(),
            || unreachable!(),
            || unreachable!(),
        );
    }

    #[test]
    fn who_has_the_key_already_is_not_asked() {
        for has_places in [false, true] {
            for mark in [WinEOffer::NotYet, WinEOffer::BadPlace] {
                let start = Start {
                    has_places,
                    mark,
                    ..FIRST
                };
                let found = found(start, Opens::ThisBex, ExePlace::Temporary);
                assert_eq!(found, Decision::Answered);
            }
        }
    }

    #[test]
    fn a_bad_place_is_said_once_and_a_good_one_asks() {
        let stick = ExePlace::Removable("USB Drive (E:)".into());
        let told = Start {
            mark: WinEOffer::BadPlace,
            ..FIRST
        };
        for place in [stick, ExePlace::Temporary, ExePlace::TooLong] {
            let ask = |start| found(start, Opens::FileExplorer, place.clone());
            assert_eq!(ask(FIRST), card(Case::Place(place.clone())));
            assert_eq!(ask(told), Decision::Offer(Offer::Nothing));
        }
        let moved = found(told, Opens::FileExplorer, ExePlace::Good);
        assert_eq!(moved, card(Case::Key(Opens::FileExplorer)));
    }

    #[test]
    fn another_copy_is_looked_at_twice() {
        let ask = |start| found(start, other_bex(), ExePlace::Good);
        assert_eq!(ask(FIRST), Decision::Offer(Offer::Later));
        let settled = Start {
            settled: true,
            ..FIRST
        };
        assert_eq!(ask(settled), card(Case::Key(other_bex())));
    }

    fn is_dead(why: Dead, place: ExePlace) -> Case {
        Case::Dead {
            exe: r"D:\Tools\bex.exe".into(),
            why,
            place,
        }
    }

    /// Nothing else would ever say why Win+E is dead, wherever this Bex is started from.
    #[test]
    fn a_dead_key_is_said_after_an_answer_and_from_a_bad_place() {
        let nothing = Decision::Offer(Offer::Nothing);
        let places = [
            ExePlace::Good,
            ExePlace::Temporary,
            ExePlace::Network(r"\\files01\tools".into()),
            ExePlace::Removable("CD Drive (D:)".into()),
        ];
        for why in [Dead::Gone, Dead::Away] {
            for mark in [WinEOffer::NotYet, WinEOffer::BadPlace, WinEOffer::Answered] {
                let start = Start {
                    settled: true,
                    dead: Some(why),
                    mark,
                    ..FIRST
                };
                for place in places.clone() {
                    let said = card(is_dead(why, place.clone()));
                    assert_eq!(found(start, other_bex(), place.clone()), said);
                    let with_a_folder = Start {
                        has_places: true,
                        ..start
                    };
                    assert_eq!(found(with_a_folder, other_bex(), place), nothing);
                }
            }
            let answered = Start {
                settled: true,
                dead: Some(why),
                mark: WinEOffer::Answered,
                ..FIRST
            };
            let taken = found(answered, Opens::FileExplorer, ExePlace::Good);
            assert_eq!(taken, nothing);
        }
    }

    /// "Not now" is about one copy, and from a bad place only about that place.
    #[test]
    fn a_dead_key_is_said_once_for_each_copy() {
        let ask = |state: &State, exe: &str, place: ExePlace| {
            let start = Start {
                settled: true,
                dead: Some(Dead::Away),
                mark: WinEOffer::Answered,
                ..FIRST
            };
            let was_told = |exe: &Path, place: &ExePlace| was_told_dead(state, exe, place);
            let opens = || Ok(Opens::OtherBex(exe.into()));
            let found = decide(start, was_told, opens, || false, || Ok(place));
            found != Decision::Offer(Offer::Nothing)
        };
        let (t, u) = (r"T:\bex.exe", r"U:\other\bex.exe");
        let mut state = State::default();
        close_dead(&mut state, Path::new(t), &ExePlace::Temporary);
        assert!(!ask(&state, t, ExePlace::Temporary));
        assert!(ask(&state, t, ExePlace::Good), "here it can help");
        assert!(ask(&state, u, ExePlace::Temporary));
        close_dead(&mut state, Path::new(t), &ExePlace::Good);
        assert_eq!(state.closed_sections, [r"offer.wine.dead=T:\bex.exe"]);
        assert!(!ask(&state, t, ExePlace::Good));
        assert!(!ask(&state, t, ExePlace::Temporary));
        assert!(ask(&state, u, ExePlace::Good));
    }

    #[test]
    fn what_another_bex_does_changes_the_card() {
        let asks = |holder: Opens| Now::Asks(Case::Key(holder));
        let done = Now::Done {
            before: Opens::FileExplorer,
            in_downloads: false,
        };
        let failed = |undo| Now::Failed {
            undo,
            holder: Opens::FileExplorer,
            error: Error::new(ErrorKind::Other),
        };
        let to = |holder: Opens| After::Asks(Case::Key(holder));
        let (this, explorer) = (Opens::ThisBex, Opens::FileExplorer);
        assert_eq!(done.after(&this), After::Same);
        assert_eq!(done.after(&other_bex()), to(other_bex()));
        assert_eq!(done.after(&explorer), to(explorer.clone()));
        assert_eq!(asks(explorer.clone()).after(&explorer), After::Same);
        assert_eq!(asks(explorer.clone()).after(&this), After::NothingToAsk);
        assert_eq!(asks(other_bex()).after(&explorer), to(explorer.clone()));
        assert_eq!(failed(false).after(&explorer), After::Same);
        assert_eq!(failed(true).after(&this), After::Same);
        assert_eq!(failed(true).after(&explorer), to(explorer.clone()));
        let dead = Now::Asks(is_dead(Dead::Away, ExePlace::Good));
        assert_eq!(dead.after(&other_bex()), After::Same);
        assert_eq!(dead.after(&explorer), After::Works(explorer));
        assert_eq!(dead.after(&this), After::NothingToAsk);
        let place = Now::Asks(Case::Place(ExePlace::Temporary));
        assert_eq!(place.after(&other_bex()), After::Same);
        assert_eq!(place.after(&this), After::NothingToAsk);
    }

    #[test]
    fn what_it_says() {
        let words = |now: Now| {
            let path = now.path().unwrap_or_default();
            format!("{} | {}", now.first_line(), now.second_text(&path))
        };
        let asks = |holder| words(Now::Asks(Case::Key(holder)));
        assert!(asks(Opens::FileExplorer).starts_with(
            "Win+E can open Bex instead of File Explorer. | It changes Windows for you only. The taskbar's File \
             Explorer button opens Bex too, the one in Start doesn't. On a company PC, ask IT first"
        ));
        let files = Opens::Other("Files.App.Launcher.exe".into());
        assert!(asks(files.clone()).starts_with(
            "Win+E opens Files.App.Launcher.exe now. It can open Bex instead. | It changes Windows"
        ));
        assert!(asks(Opens::Other(String::new())).starts_with(
            "Win+E opens another program now. It can open Bex instead. | It changes Windows"
        ));
        assert_eq!(
            asks(other_bex()),
            r"Win+E opens another copy of Bex now. It can open this one instead. | The other one is D:\Tools\bex.exe. This changes Windows for you only."
        );
        let share = ExePlace::Network(r"\\files01\tools".into());
        assert_eq!(
            words(Now::Asks(Case::Place(share))),
            r"Win+E can open Bex once bex.exe is on this PC. | It runs from \\files01\tools now. From there Win+E would be slow, and do nothing while the network is away. Copy bex.exe to a folder on this PC and start it there: Bex then asks again."
        );
        let done = |before, in_downloads| {
            words(Now::Done {
                before,
                in_downloads,
            })
        };
        assert_eq!(
            done(Opens::FileExplorer, false),
            "Win+E opens Bex now. | So does the File Explorer button on the taskbar. Undo this here, or later in \
             Settings, Startup. Turn it off there before you delete bex.exe, or Win+E stops working."
        );
        assert_eq!(
            done(other_bex(), false),
            "Win+E opens Bex now. | So does the File Explorer button on the taskbar. Undo gives Win+E back to the \
             other copy of Bex. Settings, Startup, can give it back to File Explorer. Turn it off there before you \
             delete bex.exe, or Win+E stops working."
        );
        assert_eq!(
            words(Now::Asks(is_dead(Dead::Away, ExePlace::Good))),
            r"Win+E doesn't work now: it opens a copy of Bex that can't be reached. | That copy is D:\Tools\bex.exe. Win+E can open this one instead. This changes Windows for you only."
        );
        assert_eq!(
            words(Now::Asks(is_dead(Dead::Gone, ExePlace::Good))),
            r"Win+E doesn't work now: the copy of Bex that it opens is gone. | That copy was D:\Tools\bex.exe. Win+E can open this one instead. This changes Windows for you only."
        );
        assert_eq!(
            words(Now::Asks(is_dead(Dead::Gone, ExePlace::Temporary))),
            r"Win+E doesn't work now: the copy of Bex that it opens is gone. | That copy was D:\Tools\bex.exe. This one runs from a temporary folder. Copy bex.exe to a folder on this PC and start it there: Win+E then opens that one."
        );
        let share = ExePlace::Network(r"\\files01\tools".into());
        assert_eq!(
            words(Now::Asks(is_dead(Dead::Away, share))),
            r"Win+E doesn't work now: it opens a copy of Bex that can't be reached. | That copy is D:\Tools\bex.exe. This one runs from the network. Copy bex.exe to a folder on this PC and start it there: Bex then asks again."
        );
        let after = done(files.clone(), true);
        assert!(after.contains(
            "Undo puts Files.App.Launcher.exe back, here or later in Settings, Startup. Turn"
        ));
        assert!(after.ends_with(
            "before you delete bex.exe, which is in Downloads now, or Win+E stops working."
        ));
    }

    #[test]
    fn what_can_go_wrong() {
        let failed = |undo, holder: Opens, kind| Now::Failed {
            undo,
            holder,
            error: Error::new(kind),
        };
        let refused = failed(false, Opens::FileExplorer, ErrorKind::AccessDenied);
        assert_eq!(refused.first_line(), "Win+E still opens File Explorer.");
        assert_eq!(
            refused.second_text(""),
            "Windows doesn't let Bex change this. It may be locked by your company."
        );
        assert_eq!((refused.main(), refused.close()), (None, "Close"));
        let broken = failed(false, other_bex(), ErrorKind::Other);
        assert_eq!(
            broken.first_line(),
            "Win+E still opens another copy of Bex."
        );
        assert_eq!(broken.main(), Some(Main::Retry));
        let undo = failed(true, Opens::FileExplorer, ErrorKind::AccessDenied);
        assert_eq!(undo.first_line(), "Win+E still opens Bex.");
        assert_eq!(undo.main(), Some(Main::Retry));
    }

    #[test]
    fn a_long_path_gives_up_its_middle() {
        let path = format!(r"D:\{}\bex.exe", "folder".repeat(20));
        let short = shorten(&path, |path| format!("<{path}>"), |text| text.len() < 60);
        assert!(short.starts_with(r"<D:\folder"), "{short}");
        assert!(short.contains('\u{2026}') && short.ends_with(r"\bex.exe>"));
        assert_eq!(shorten("a", ToOwned::to_owned, |_| true), "a");
        assert_eq!(shorten("abc", ToOwned::to_owned, |_| false), "\u{2026}");
    }

    #[test]
    fn an_older_bex_does_not_lose_the_answer() {
        let (mut settings, mut state) = (Settings::default(), State::default());
        for mark in [WinEOffer::BadPlace, WinEOffer::Answered] {
            set_mark(mark, &mut settings);
            set_mark_in_state(mark, &mut state);
            assert_eq!(mark_in(&settings, &state), mark);
        }
        set_mark_in_state(WinEOffer::Answered, &mut state);
        assert_eq!(state.closed_sections, ["offer.wine"]);
        assert_eq!(mark_in(&Settings::default(), &state), WinEOffer::Answered);
    }
}
