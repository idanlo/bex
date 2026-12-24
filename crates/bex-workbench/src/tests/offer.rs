//! The card of the first start in the window.

use std::time::Duration;

use bex_platform::win_e::{ExePlace, Opens};
use bex_settings::{Settings, State, WinEOffer};

use super::*;
use crate::offer::Case;

/// There is no registry on a Mac, and what stands in for it is one for all tests.
#[cfg(not(windows))]
pub(super) fn only_one_has_the_key() -> std::sync::MutexGuard<'static, ()> {
    static KEY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let only_one = KEY.lock().unwrap_or_else(|broken| broken.into_inner());
    bex_platform::win_e::turn_off().expect("a registry in memory");
    only_one
}

fn start(offer: Offer, tabs: &[&str], cx: &mut TestAppContext) -> Fixture {
    Fixture::with(tabs, cx, |cx| {
        let files = SavedFiles::in_memory(Settings::default(), State::default());
        init_saved(files, cx);
        init_offer(offer, cx);
    })
}

fn asks() -> Offer {
    Offer::Card(Case::Key(Opens::FileExplorer))
}

impl Fixture {
    fn mark(&mut self) -> WinEOffer {
        self.settings().win_e_offer
    }

    fn name_of(&mut self, id: &str) -> String {
        let nodes = self.accessibility().into_iter();
        let mut found = nodes.filter(|(other, ..)| other == id);
        found.next().map(|(.., name)| name).unwrap_or_default()
    }
}

#[gpui::test]
fn the_card_leaves_the_keyboard_in_the_list(cx: &mut TestAppContext) {
    let mut fixture = start(asks(), &["a"], cx);
    assert!(fixture.shown("offer"));
    assert_eq!(fixture.pane(), Some(Pane::Content));
    fixture.keys("f2 delete");
    assert_eq!(fixture.current(|tab| tab.renamed), 1);
    // The card is above the status bar, beside the navigation pane, and 79 high.
    let mut bounds = |id: &'static str| fixture.cx.debug_bounds(id).expect(id);
    let (card, status) = (bounds("offer"), bounds("status"));
    assert_eq!(card.bottom(), status.top());
    assert_eq!(card.right(), px(1440.));
    assert_eq!(card.left(), bounds("nav.home").left().max(px(248.)));
    assert_eq!(fixture.mark(), WinEOffer::NotYet);
}

#[gpui::test]
fn the_keyboard_goes_there_and_back(cx: &mut TestAppContext) {
    let mut fixture = start(asks(), &["a"], cx);
    fixture.go_to(Pane::Offer);
    fixture.keys("escape");
    assert_eq!(fixture.pane(), Some(Pane::Content));
    assert!(fixture.shown("offer"), "Esc answers nothing");
    fixture.go_to(Pane::Offer);
    fixture.keys("tab enter");
    assert!(!fixture.shown("offer"));
    assert_eq!(fixture.mark(), WinEOffer::Answered);
    assert_eq!(fixture.pane(), Some(Pane::Content));
    assert_eq!(
        fixture.name_of("status.offer"),
        "You can turn this on in Settings, Startup."
    );
    fixture.wait(Duration::from_secs(9));
    assert!(!fixture.shown("status.offer"));
}

#[gpui::test]
fn only_the_first_window_has_it_and_only_where_there_is_room(cx: &mut TestAppContext) {
    let mut fixture = start(asks(), &["a", "terminal"], cx);
    fixture.keys("ctrl-2");
    assert!(!fixture.shown("offer"), "no place for a preview pane");
    fixture.keys("ctrl-1");
    assert!(fixture.shown("offer"));
    for (width, height, shown) in [(640., 400., false), (640., 560., true), (1180., 760., true)] {
        fixture.cx.simulate_resize(size(px(width), px(height)));
        fixture.settle();
        assert_eq!(fixture.shown("offer"), shown, "{width} x {height}");
    }
    assert_eq!(fixture.mark(), WinEOffer::NotYet);
    let opening = fixture
        .cx
        .update(|_, cx| open_window(WindowRequest::default(), cx));
    opening.detach();
    fixture.cx.run_until_parked();
    let heights = fixture.cx.update(|_, cx| {
        let windows = Workbench::all(cx).into_iter();
        windows
            .map(|window| window.read(cx).offer_height() > px(0.))
            .collect::<Vec<_>>()
    });
    assert_eq!(heights, [true, false]);
}

#[gpui::test]
fn a_bad_place_is_remembered_as_one(cx: &mut TestAppContext) {
    let place = ExePlace::Network(r"\\files01\tools".into());
    let mut fixture = start(Offer::Card(Case::Place(place)), &["a"], cx);
    assert!(fixture.shown("offer.wine.show") && !fixture.shown("offer.wine.on"));
    fixture.keys("alt-e");
    assert!(fixture.shown("offer"), "it offers no switch");
    fixture.click("offer.close");
    assert_eq!(fixture.mark(), WinEOffer::BadPlace);
    assert_eq!(
        fixture.name_of("status.offer"),
        "Bex asks again when bex.exe is in a better place."
    );
}

#[gpui::test]
fn a_late_card_waits_for_the_person(cx: &mut TestAppContext) {
    let mut fixture = start(Offer::Later, &["a"], cx);
    let late = |fixture: &mut Fixture| {
        fixture.cx.update(|_, cx| offer_late(asks(), cx));
        fixture.settle();
    };
    fixture.keys("ctrl-l");
    late(&mut fixture);
    assert!(!fixture.shown("offer"), "the address is edited");
    fixture.keys("escape");
    assert_eq!(fixture.pane(), Some(Pane::Content));
    assert!(fixture.shown("offer"));
    fixture.click("offer.close");
    assert!(!fixture.shown("offer"));

    let middle = point(px(600.), px(300.));
    let none = Modifiers::none();
    fixture
        .cx
        .simulate_mouse_down(middle, MouseButton::Left, none);
    late(&mut fixture);
    assert!(!fixture.shown("offer"), "a button is down");
    fixture
        .cx
        .simulate_mouse_up(middle, MouseButton::Left, none);
    fixture.settle();
    assert!(fixture.shown("offer"));
}

#[gpui::test]
fn without_an_offer_nothing_is_remembered(cx: &mut TestAppContext) {
    let mut fixture = start(Offer::Off, &["a"], cx);
    assert!(!fixture.shown("offer"));
    fixture
        .cx
        .update(|_, cx| crate::offer::answered_in_settings(cx));
    assert_eq!(fixture.mark(), WinEOffer::NotYet);
}

#[cfg(not(windows))]
#[gpui::test]
fn yes_and_undo(cx: &mut TestAppContext) {
    use bex_platform::win_e::opens;
    let _key = only_one_has_the_key();
    let mut fixture = start(asks(), &["a"], cx);
    fixture.click("offer.wine.on");
    assert_eq!(opens().unwrap(), Opens::ThisBex);
    assert_eq!(fixture.name_of("offer"), "Win+E opens Bex now.");
    assert_eq!(fixture.mark(), WinEOffer::Answered);
    assert_eq!(
        fixture.pane(),
        Some(Pane::Content),
        "a click takes no focus"
    );

    fixture.click("offer.wine.undo");
    assert_eq!(opens().unwrap(), Opens::FileExplorer);
    assert!(fixture.shown("offer.wine.on"), "it asks as before");
    assert_eq!(fixture.mark(), WinEOffer::Answered);

    // With the keyboard in the card, the next Enter does no harm.
    fixture.go_to(Pane::Offer);
    fixture.keys("enter");
    assert_eq!(opens().unwrap(), Opens::ThisBex);
    assert!(fixture.shown("offer"));
    fixture.keys("enter");
    assert!(!fixture.shown("offer"));
    assert_eq!(opens().unwrap(), Opens::ThisBex);
    assert!(!fixture.shown("status.offer"), "there is nothing to add");
    bex_platform::win_e::turn_off().unwrap();
}

#[cfg(not(windows))]
#[gpui::test]
fn after_a_yes_it_goes_when_the_person_goes_on(cx: &mut TestAppContext) {
    let _key = only_one_has_the_key();
    let mut fixture = start(asks(), &["a", "b"], cx);
    fixture.keys("ctrl-2 ctrl-1");
    assert!(fixture.shown("offer"), "a question stays");
    fixture.keys("alt-e");
    assert_eq!(fixture.name_of("offer"), "Win+E opens Bex now.");
    assert_eq!(fixture.pane(), Some(Pane::Content));
    let tab = fixture.tab(0);
    tab.update(&mut fixture.cx, |_, cx| cx.emit(TabEvent::Location));
    fixture.settle();
    assert!(fixture.shown("offer"), "it is the same place");
    tab.update(&mut fixture.cx, |tab, cx| tab.go("a/b", cx));
    fixture.settle();
    assert!(!fixture.shown("offer"));
    bex_platform::win_e::turn_off().unwrap();
}

#[cfg(not(windows))]
#[gpui::test]
fn the_card_and_the_switch_in_settings_agree(cx: &mut TestAppContext) {
    use bex_platform::win_e::opens;
    let _key = only_one_has_the_key();
    let mut fixture = start(asks(), &["a"], cx);
    fixture.run("settings.open");
    assert!(!fixture.shown("offer"));
    fixture.keys("ctrl-1");
    assert!(fixture.shown("offer"));
    fixture.keys("ctrl-2");
    fixture.click("settings.wine");
    assert_eq!(opens().unwrap(), Opens::ThisBex);
    assert_eq!(fixture.mark(), WinEOffer::Answered);
    fixture.keys("ctrl-1");
    assert!(!fixture.shown("offer"), "the switch was an answer");
    bex_platform::win_e::turn_off().unwrap();
}
