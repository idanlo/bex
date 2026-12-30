//! The pinned folders: those that are pinned in File Explorer, then Bex's own, then the bookmarks of Clover.
//!
//! What the other two keep is only read. Unpinning one of theirs hides it in Bex and leaves it where it is, and moving one
//! gives Bex an order of its own ([`with_new`]).

use std::collections::{HashMap, HashSet};

use bex_core::Location;
use bex_platform::{OutsidePin, OutsideRecents, PinGroup, PinSource, PinsVersion};
use bex_settings::Place;
use bex_workbench::{
    AppSettings, Dialog, DialogAnswer, OpenIn, SettingRow, SettingsSection, Workbench,
    register_diagnostics, register_pinned_places, register_settings_rows, settings_rows_changed,
    show_dialog,
};
use gpui::{App, Entity, SharedString, Window};

use crate::{icons::IconHandle, shared::Shared};

/// A folder that is pinned.
#[derive(Clone)]
pub(crate) struct Pinned {
    /// Its name, or its whole path when another one before it has the same name. For automation ids.
    pub id: SharedString,
    pub location: Location,
    pub name: SharedString,
    /// The folder it is in, for Home.
    pub inside: SharedString,
    pub icon: IconHandle,
    pub icon_large: IconHandle,
    /// Who keeps it, if that isn't Bex.
    pub source: Option<PinSource>,
    /// The bookmark folder it is in.
    pub group: Option<PinGroup>,
    /// It is gone, or did not answer the last time.
    pub unavailable: bool,
    /// The list it stands in while nobody has moved anything.
    pub part: Option<PinSource>,
    /// It has a row of its own right in the section, and can be moved among those.
    pub movable: bool,
}

/// With more bookmarks than this outside of all bookmark folders, they get a closed row of their own. Otherwise This PC and
/// its network drives would only show after scrolling.
const MOST_LOOSE: usize = 10;

/// Finds out which pins have a row of their own.
pub(crate) fn find_movable(pins: &mut [Pinned]) {
    let is_loose = |pin: &Pinned| pin.source == Some(PinSource::Clover) && pin.group.is_none();
    let has_loose_row = pins.iter().filter(|pin| is_loose(pin)).count() > MOST_LOOSE;
    for pin in pins {
        pin.movable = pin.group.is_none() && !(has_loose_row && is_loose(pin));
    }
}

/// How many folders that are not pinned any more keep their place in the order.
const MOST_GONE: usize = 100;

/// The person's order, with the rows it doesn't know yet. `rows` are in the order without the person's, each with the list it
/// stands in there.
///
/// A new row goes right behind the one that is before it in its own list, wherever that is now, and to the end if it is the
/// first there. What is known stays as it is, also what isn't in `rows`.
pub(crate) fn with_new(
    order: &[Location],
    rows: &[(Location, Option<PinSource>)],
) -> Vec<Location> {
    let mut order: Vec<(String, Location)> = keyed(order);
    let rows: Vec<(String, &Location, Option<PinSource>)> = rows
        .iter()
        .map(|(location, part)| (location.folder_key(), location, *part))
        .collect();
    for (index, (key, location, part)) in rows.iter().enumerate() {
        if order.iter().any(|(known, _)| known == key) {
            continue;
        }
        let before = rows[..index].iter().rfind(|(_, _, of)| of == part);
        let before = before.and_then(|(before, ..)| order.iter().position(|(at, _)| at == before));
        let last = || {
            order
                .iter()
                .rposition(|(at, _)| rows.iter().any(|(key, ..)| key == at))
        };
        let at = before.or_else(last).map_or(0, |at| at + 1);
        order.insert(at, (key.clone(), (*location).clone()));
    }
    order.into_iter().map(|(_, location)| location).collect()
}

/// The order after `moved` were put before a row, or behind the last one. `shown` are the rows from the top down.
pub(crate) fn with_moved(
    order: &[Location],
    shown: &[Location],
    moved: &[Location],
    before: Option<&Location>,
) -> Vec<Location> {
    let (mut order, shown, moved) = (keyed(order), keyed(shown), keyed(moved));
    let has = |list: &[(String, Location)], key: &str| list.iter().any(|(of, _)| of == key);
    // It can be one of those that move. Then it is the next that stays.
    let before = before.map(Location::folder_key).and_then(|before| {
        let from = shown.iter().position(|(key, _)| *key == before)?;
        let mut rest = shown[from..].iter().map(|(key, _)| key);
        rest.find(|key| !has(&moved, key))
    });
    order.retain(|(key, _)| !has(&moved, key));
    let at = match before {
        Some(before) => order.iter().position(|(key, _)| *key == *before),
        None => (order.iter().rposition(|(key, _)| has(&shown, key))).map(|last| last + 1),
    };
    let at = at.unwrap_or(order.len());
    let is_shown: Vec<String> = shown
        .iter()
        .chain(&moved)
        .map(|(key, _)| key.clone())
        .collect();
    order.splice(at..at, moved);
    let gone = |key: &String| !is_shown.contains(key);
    let mut too_many = order.iter().filter(|(key, _)| gone(key)).count();
    too_many = too_many.saturating_sub(MOST_GONE);
    order.retain(|(key, _)| {
        let goes = too_many > 0 && gone(key);
        too_many -= usize::from(goes);
        !goes
    });
    order.into_iter().map(|(_, location)| location).collect()
}

/// Each folder once, with its key.
fn keyed(list: &[Location]) -> Vec<(String, Location)> {
    let mut seen = HashSet::new();
    let list = list.iter().map(|at| (at.folder_key(), at.clone()));
    list.filter(|(key, _)| seen.insert(key.clone())).collect()
}

/// The words for where a pin comes from.
pub(crate) fn source_text(source: PinSource) -> &'static str {
    match source {
        PinSource::Explorer => "Pinned in File Explorer",
        PinSource::Clover => "Bookmarked in Clover",
    }
}

/// What another program keeps, as far as it is known.
pub(crate) struct Outside {
    pub of: PinSource,
    /// The person has that program.
    pub is_there: bool,
    pub pins: Vec<OutsidePin>,
    pub recents: OutsideRecents,
    pub version: Option<PinsVersion>,
    /// It is being asked.
    pub asking: bool,
    /// Why it couldn't be read the last time. Said once in the log and not with every look.
    pub trouble: Option<String>,
    /// What the last answer said about itself, or where that program was looked for. Empty until there was an answer.
    pub note: String,
}

impl Outside {
    pub fn new(of: PinSource) -> Self {
        Self {
            of,
            is_there: false,
            pins: Vec::new(),
            recents: OutsideRecents::default(),
            version: None,
            asking: false,
            trouble: None,
            note: String::new(),
        }
    }

    /// For "Copy diagnostic info": how many there are and why there may be fewer than somebody expects, or in another order. No
    /// names and no folders.
    fn about(&self, left_out: &[(PinSource, Had)]) -> String {
        let why = match &self.trouble {
            Some(trouble) => format!("can't be read, {trouble}"),
            None if self.note.is_empty() => "not looked at".to_owned(),
            None => self.note.clone(),
        };
        let mut text = format!("Pins of {:?}: {}", self.of, self.pins.len());
        for (had, words) in [
            (Had::ByBex, "also Bex's own"),
            (Had::By(PinSource::Explorer), "earlier in Explorer's list"),
            (Had::By(PinSource::Clover), "earlier in Clover's list"),
            (Had::Hidden, "hidden"),
            (Had::NoFolder, "no folders"),
        ] {
            let count = left_out
                .iter()
                .filter(|out| **out == (self.of, had))
                .count();
            if count > 0 {
                text += &format!(", {count} {words}");
            }
        }
        format!("{text}, {why}\n")
    }

    fn has(&self, location: &Location) -> bool {
        let folder = location.local();
        folder.is_some_and(|folder| self.pins.iter().any(|pin| pin.folder.is_same(folder)))
    }
}

/// Who else keeps a folder.
pub(crate) fn kept_by(location: &Location, outside: &[Outside]) -> Option<PinSource> {
    let keeper = outside.iter().find(|outside| outside.has(location));
    keeper.map(|outside| outside.of)
}

/// A line of the one list, before it has an icon.
#[derive(Debug, PartialEq)]
pub(crate) struct Line {
    pub location: Location,
    pub name: Option<String>,
    pub source: Option<PinSource>,
    pub group: Option<PinGroup>,
    /// The program in whose list it stands, also when it is Bex's own.
    pub part: Option<PinSource>,
}

/// Why something that another program keeps isn't listed as its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Had {
    ByBex,
    Hidden,
    /// It comes earlier in the list of this program.
    By(PinSource),
    /// It turned out to be a file.
    NoFolder,
}

/// Puts the lists behind one another: Explorer's first, so that they stand as they do there, then Bex's own, then the others.
/// The same folder is only in it once, and what is `hidden` only if it is Bex's own. One that Bex and Explorer both have is
/// Bex's, at Explorer's place. What isn't listed as the other program's comes second.
pub(crate) fn one_list<'a>(
    own: Vec<Location>,
    outside: impl IntoIterator<Item = &'a Outside>,
    hidden: &[Place],
) -> (Vec<Line>, Vec<(PinSource, Had)>) {
    let hidden = hidden.iter().map(|place| place.0.folder_key());
    let mut seen: HashMap<String, Had> = hidden.map(|key| (key, Had::Hidden)).collect();
    // As Bex writes them. What is left when Explorer's are through comes after them.
    let mut own: Vec<(String, Location)> = own
        .into_iter()
        .map(|location| (location.folder_key(), location))
        .filter(|(key, _)| seen.insert(key.clone(), Had::ByBex) != Some(Had::ByBex))
        .collect();
    let own_line = |(_, location), part| Line {
        location,
        name: None,
        source: None,
        group: None,
        part,
    };
    let (mut lines, mut left_out) = (Vec::new(), Vec::new());
    let (explorer, others): (Vec<_>, Vec<_>) = outside
        .into_iter()
        .partition(|program| program.of == PinSource::Explorer);
    let programs = explorer.into_iter().map(Some).chain([None]);
    for program in programs.chain(others.into_iter().map(Some)) {
        let Some(program) = program else {
            lines.extend(own.drain(..).map(|own| own_line(own, None)));
            continue;
        };
        for pin in &program.pins {
            let location = Location::Local(pin.folder.clone());
            let key = location.folder_key();
            if let Some(had) = seen.get(&key) {
                left_out.push((program.of, *had));
                if let Some(at) = own.iter().position(|(of, _)| *of == key) {
                    lines.push(own_line(own.remove(at), Some(program.of)));
                }
                continue;
            }
            seen.insert(key, Had::By(program.of));
            lines.push(Line {
                location,
                name: pin.name.clone(),
                source: Some(program.of),
                group: pin.group.clone(),
                part: Some(program.of),
            });
        }
    }
    (lines, left_out)
}

/// Pins a folder, or takes it away, and says so when that is not all there is to it.
pub(crate) fn set_pinned(location: &Location, pinned: bool, cx: &mut App) {
    let shared = Shared::of(cx);
    let (places, work) = (shared.places.clone(), shared.work.clone());
    let (name, kept_by) = places.update(cx, |places, cx| {
        let pin = places
            .pinned()
            .iter()
            .find(|pin| pin.location.is_same(location));
        let name = pin.map_or_else(|| places.title(location), |pin| pin.name.clone());
        (name, places.set_pinned(location, pinned, cx))
    });
    settings_rows_changed(cx);
    if let Some(program) = kept_by {
        let stays = match program {
            PinSource::Explorer => "It stays pinned in File Explorer.",
            PinSource::Clover => "It stays in Clover's bookmarks.",
        };
        let text = format!("“{name}” is hidden in Bex only. {stays}");
        work.update(cx, |work, cx| work.tell(text.into(), cx));
    }
}

/// Puts folders before one of the rows, or behind the last one, and pins those that aren't yet.
pub(crate) fn place(folders: &[Location], before: Option<&Location>, cx: &mut App) {
    let places = Shared::of(cx).places.clone();
    places.update(cx, |places, cx| places.place_pins(folders, before, cx));
    settings_rows_changed(cx);
}

/// Opens a pinned folder. One that is known to be gone is asked about first.
pub(crate) fn open(
    location: Location,
    open_in: OpenIn,
    workbench: &Entity<Workbench>,
    window: &mut Window,
    cx: &mut App,
) {
    let places = Shared::of(cx).places.read(cx);
    let gone = places
        .pinned()
        .iter()
        .find(|pin| pin.unavailable && pin.location.is_same(&location));
    let Some(name) = gone.map(|pin| pin.name.clone()) else {
        return workbench.update(cx, |workbench, cx| {
            workbench.open_location(location, None, open_in, window, cx);
        });
    };
    let workbench = workbench.downgrade();
    let title = format!("“{name}” isn't available.");
    let dialog = Dialog::new("pin_gone", title, "Try again")
        .message(location.to_string())
        .secondary("Unpin")
        .on_answer(move |answer, window, cx| match answer {
            DialogAnswer::Primary => {
                workbench
                    .update(cx, |workbench, cx| {
                        workbench.open_location(location, None, open_in, window, cx);
                    })
                    .ok();
            }
            DialogAnswer::Secondary => set_pinned(&location, false, cx),
            DialogAnswer::Cancel => {}
        });
    show_dialog(dialog, window, cx);
}

/// Adds the lines in Settings, tells the palette, and looks for changes when a window comes to the front.
pub(crate) fn register(cx: &mut App) {
    register_settings_rows(SettingsSection::Files, settings_rows, cx);
    register_pinned_places(
        |cx| {
            let places = Shared::of(cx).places.read(cx);
            let pinned = places.pinned().iter();
            pinned
                .map(|pin| (pin.name.clone(), pin.location.clone()))
                .collect()
        },
        cx,
    );
    register_diagnostics(|cx| Shared::of(cx).places.read(cx).diagnostics(), cx);
    cx.observe_new::<Workbench>(|_, window, cx| {
        let Some(window) = window else { return };
        window.on_next_frame(|_, cx| {
            let places = Shared::of(cx).places.clone();
            places.update(cx, |places, cx| places.first_frame(cx));
        });
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                let places = Shared::of(cx).places.clone();
                places.update(cx, |places, cx| places.look_outside(cx));
            }
        })
        .detach();
    })
    .detach();
}

/// What [`register_diagnostics`] adds about pins.
pub(crate) fn diagnostics(
    own: usize,
    outside: &[Outside],
    left_out: &[(PinSource, Had)],
    hidden: usize,
) -> String {
    let mut text = format!("Pins of Bex: {own}, and {hidden} hidden\n");
    text.extend(outside.iter().map(|outside| outside.about(left_out)));
    text
}

fn settings_rows(cx: &App) -> Vec<SettingRow> {
    let settings = AppSettings::get(cx);
    let mut rows = vec![
        SettingRow::new("explorerpins", "Show folders pinned in File Explorer")
            .explanation("With the files and folders used there last. Bex only reads them. Unpinning one in Bex leaves it in File Explorer.")
            .switch(settings.explorer_pins, |on, _, cx| {
                AppSettings::update(cx, |settings| settings.explorer_pins = on);
            }),
    ];
    if Shared::of(cx).places.read(cx).has_clover() {
        rows.push(
            SettingRow::new("cloverbookmarks", "Show Clover bookmarks")
                .explanation("The bookmarks that are folders. Bex never changes them.")
                .switch(settings.clover_bookmarks, |on, _, cx| {
                    AppSettings::update(cx, |settings| settings.clover_bookmarks = on);
                }),
        );
    }
    if Shared::of(cx).places.read(cx).is_rearranged() {
        rows.push(
            SettingRow::new("pinorder", "Order of pinned folders")
                .explanation("You changed the order in Bex. File Explorer keeps its own.")
                .button("pinorder.reset", "Use File Explorer's order", |_, cx| {
                    let places = Shared::of(cx).places.clone();
                    places.update(cx, |places, cx| places.forget_order(cx));
                    settings_rows_changed(cx);
                }),
        );
    }
    let hidden = Shared::of(cx).places.read(cx).hidden();
    if hidden > 0 {
        let text = match hidden {
            1 => "1 folder that you unpinned in Bex is still kept by File Explorer or Clover."
                .to_owned(),
            _ => format!(
                "{hidden} folders that you unpinned in Bex are still kept by File Explorer or Clover."
            ),
        };
        rows.push(
            SettingRow::new("hiddenpins", "Hidden pinned folders")
                .explanation(text)
                .button("hiddenpins.show", "Show again", |_, cx| {
                    let places = Shared::of(cx).places.clone();
                    places.update(cx, |places, cx| places.show_hidden(cx));
                    settings_rows_changed(cx);
                }),
        );
    }
    rows
}
