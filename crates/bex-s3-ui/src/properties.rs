//! What S3 knows about one object or folder.

use bex_core::{Location, entry::Entry, job::Cancel};
use bex_platform::Format;
use bex_s3::{Action, Details, Restore, Totals};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, FocusExt as _, Label, TooltipExt as _,
    TooltipPlacement, TypeExt as _, metrics,
};
use bex_workbench::{Dialog, show_dialog};
use futures::{StreamExt as _, channel::mpsc::unbounded};
use gpui::{
    App, AppContext as _, Context, Div, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    certificate::{self, Kept},
    change,
    state::{on_thread, places},
    trouble,
};

const WIDTH: Pixels = px(440.);
const LABEL_WIDTH: Pixels = px(112.);
/// More than these are for tools that are made for it.
const MOST_METADATA: usize = 8;

/// Opens the properties of an object, a folder or a bucket.
pub fn show(location: &Location, window: &mut Window, cx: &mut App) {
    let title = location
        .file_name()
        .map_or_else(|| location.title(), |name| name.display().into_owned());
    let view = cx.new(|cx| Properties::new(location.clone(), cx));
    let mut dialog = Dialog::new("s3properties", title, "Close").without_cancel();
    if is_folder(location) {
        // Not on "Forget", which comes before it.
        dialog = dialog.start_on(&view.read(cx).count_button);
    }
    let dialog = dialog.content(view);
    show_dialog(dialog, window, cx);
}

/// A name and a value. The name is also the end of the value's automation id.
type Line = (&'static str, SharedString);

struct Properties {
    location: Location,
    lines: Vec<Line>,
    problem: Option<SharedString>,
    /// What a folder holds, as far as it was counted.
    counted: Option<Totals>,
    counting: Option<Task<()>>,
    /// Ends what is going on when the dialog closes.
    cancel: Cancel,
    count_button: FocusHandle,
    /// One for each certificate that is kept.
    forget_buttons: Vec<FocusHandle>,
    _asking: Task<()>,
}

impl Drop for Properties {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Properties {
    fn new(location: Location, cx: &mut Context<Self>) -> Self {
        let cancel = Cancel::new();
        let mut asking = Task::ready(());
        if !is_folder(&location) {
            let places = places(cx).read(cx);
            let (s3, format) = (places.s3.clone(), places.format.clone());
            let (at, stop) = (location.clone(), cancel.clone());
            let details = on_thread(move || s3.place(&at)?.details(&at, &stop));
            let at = location.clone();
            asking = cx.spawn(async move |view, cx| {
                let details = details.await;
                view.update(cx, |view, cx| {
                    match details {
                        Ok(details) => view.lines = lines(&details, &*format),
                        Err(error) => {
                            let trouble = trouble(&error, &at, Action::Read, cx);
                            view.problem =
                                Some(trouble.map_or_else(
                                    || error.to_string().into(),
                                    |trouble| trouble.text,
                                ));
                        }
                    }
                    cx.notify();
                })
                .ok();
            });
        }
        // Forgetting a certificate changes the list that is on the screen.
        cx.observe(&places(cx), |_, _, cx| cx.notify()).detach();
        Self {
            location,
            lines: Vec::new(),
            problem: None,
            counted: None,
            counting: None,
            cancel,
            count_button: cx.focus_handle().tab_index(0).tab_stop(true),
            forget_buttons: Vec::new(),
            _asking: asking,
        }
    }

    /// The certificates that are trusted or were fetched for the saved location, at its start and at the top of a bucket. Further down
    /// they would only be in the way.
    fn kept(&self, cx: &App) -> Vec<(usize, Kept)> {
        let Some(connection) = places(cx).read(cx).connection_of(&self.location) else {
            return Vec::new();
        };
        let at_top = matches!(&self.location, Location::S3 { key, .. } if key.is_empty());
        if at_top || self.location.is_same(&connection.location()) {
            certificate::kept(&connection.accepted, &connection.fetched)
        } else {
            Vec::new()
        }
    }

    fn forget(&mut self, certificate: Kept, window: &mut Window, cx: &mut App) {
        let Some(connection) = places(cx).read(cx).connection_of(&self.location) else {
            return;
        };
        let conn = connection.conn_id();
        change(
            move |s3| match &certificate {
                Kept::Accepted(accepted) => s3.forget_accepted(&conn, accepted),
                Kept::Fetched(fetched) => s3.forget_fetched(&conn, fetched),
            },
            window,
            cx,
        );
    }

    fn render_kept(&mut self, cx: &mut Context<Self>) -> Vec<Div> {
        let kept = self.kept(cx);
        while self.forget_buttons.len() < kept.len() {
            let button = cx.focus_handle().tab_index(0).tab_stop(true);
            self.forget_buttons.push(button);
        }
        let format = places(cx).read(cx).format.clone();
        let secondary = cx.theme().colors.text_fill_color_secondary;
        let rows = kept.into_iter().zip(&self.forget_buttons);
        rows.map(|((index, kept), stop)| {
            let text = SharedString::from(kept.in_short(&*format));
            let why = kept.why(&*format);
            let said = match &why {
                Some(why) => SharedString::from(format!("{text}. {why}")),
                None => text.clone(),
            };
            let (id, full) = (kept.id(index), kept.in_full(&*format));
            div()
                .flex()
                .items_center()
                .gap(metrics::SPACE_M)
                .child(
                    div()
                        .flex_none()
                        .w(LABEL_WIDTH)
                        .text_color(secondary)
                        .child(kept.label()),
                )
                .child(
                    div()
                        .control(id.clone(), Role::Label, said)
                        .aria_description(full.clone())
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(text))
                        .children(why.map(|why| div().text_color(secondary).child(why)))
                        .tooltip_text(id.clone(), full, TooltipPlacement::Below),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id}.forget.place")))
                        .flex_none()
                        .child(
                            Button::new(format!("{id}.forget"), "Forget")
                                .track_focus(stop)
                                .on_press(cx.listener(move |view, _, window, cx| {
                                    view.forget(kept.clone(), window, cx);
                                })),
                        )
                        .tooltip_text(
                            format!("{id}.forget.tip"),
                            certificate::FORGET,
                            TooltipPlacement::Below,
                        ),
                )
        })
        .collect()
    }

    /// One request for each 1,000 objects, so only when somebody asks.
    fn count(&mut self, cx: &mut Context<Self>) {
        let s3 = places(cx).read(cx).s3.clone();
        let (at, stop) = (self.location.clone(), self.cancel.clone());
        let (progress, mut counted) = unbounded();
        let counting = on_thread(move || {
            s3.place(&at)?.totals(&at, &stop, &mut |totals| {
                // Nobody listens any more when the dialog is closed.
                _ = progress.unbounded_send(totals);
            })
        });
        self.counted = Some(Totals::default());
        let at = self.location.clone();
        self.counting = Some(cx.spawn(async move |view, cx| {
            while let Some(totals) = counted.next().await {
                let shown = view.update(cx, |view, cx| {
                    view.counted = Some(totals);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            let result = counting.await;
            view.update(cx, |view, cx| {
                view.counting = None;
                match result {
                    Ok(totals) => view.counted = Some(totals),
                    Err(error) => {
                        let trouble = trouble(&error, &at, Action::List, cx);
                        view.problem = trouble.map(|trouble| trouble.text);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

fn is_folder(location: &Location) -> bool {
    match location {
        Location::S3 { key, .. } => key.is_empty() || key.ends_with('/'),
        _ => false,
    }
}

fn size(entry: &Entry, format: &dyn Format) -> String {
    let short = format.size(entry.size);
    let exact = format.number(entry.size);
    if entry.size < 1024 {
        short
    } else {
        format!("{short} ({exact} bytes)")
    }
}

fn lines(details: &Details, format: &dyn Format) -> Vec<Line> {
    let mut lines: Vec<Line> = vec![
        ("Size", size(&details.entry, format).into()),
        (
            "Last modified",
            format.date_time(details.entry.modified).into(),
        ),
        ("Storage class", details.storage_class.label().into()),
    ];
    match details.restore {
        Restore::None if details.storage_class.is_archived() => {
            lines.push(("Restored", "No. It can't be opened before that.".into()));
        }
        Restore::None => {}
        Restore::Running => {
            lines.push(("Restored", "It is being restored. That takes hours.".into()))
        }
        Restore::Until(end) => {
            lines.push((
                "Restored",
                format!("Until {}", format.date_time(end)).into(),
            ));
        }
    }
    if !details.content_type.is_empty() {
        lines.push(("Content type", details.content_type.clone().into()));
    }
    if !details.etag.is_empty() {
        lines.push(("ETag", details.etag.clone().into()));
    }
    if details.tags > 0 {
        lines.push(("Tags", details.tags.to_string().into()));
    }
    for (name, value) in details.metadata.iter().take(MOST_METADATA) {
        lines.push(("Metadata", format!("{name}: {value}").into()));
    }
    lines
}

impl Render for Properties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let kept = self.render_kept(cx);
        let theme = cx.theme();
        let colors = theme.colors;
        let line = |index: usize, name: &'static str, value: SharedString, stop| -> Div {
            div()
                .flex()
                .gap(metrics::SPACE_M)
                .child(
                    div()
                        .flex_none()
                        .w(LABEL_WIDTH)
                        .text_color(colors.text_fill_color_secondary)
                        .child(name),
                )
                .child(
                    div()
                        .control(format!("s3.property:{index}"), Role::Label, value.clone())
                        .aria_description(name)
                        .when_some(stop, |value, stop: &FocusHandle| {
                            value
                                .track_focus(stop)
                                .rounded(metrics::CONTROL_CORNER_RADIUS)
                                .focus_ring(&theme)
                        })
                        .flex_1()
                        .min_w_0()
                        .child(bex_ui::Sentence::new(value)),
                )
        };
        let folder = is_folder(&self.location);
        let mut rows = vec![line(0, "Address", self.location.to_string().into(), None)];
        rows.extend(
            self.lines
                .iter()
                .enumerate()
                .map(|(index, (name, value))| line(index + 1, name, value.clone(), None)),
        );
        if !folder && self.lines.is_empty() && self.problem.is_none() {
            rows.push(line(1, "Size", "\u{2026}".into(), None));
        }
        if let Some(totals) = self.counted {
            let format = places(cx).read(cx).format.clone();
            let objects = match totals.objects {
                1 => "1 object".into(),
                count => format!("{} objects", format.number(count)),
            };
            let more = if self.counting.is_some() {
                ", counting\u{2026}"
            } else {
                ""
            };
            let text = format!("{objects}, {}{more}", format.size(totals.bytes));
            // The button is gone, and the keyboard that was on it must stay in the dialog: Esc and Tab wouldn't reach it.
            let stop = Some(&self.count_button);
            rows.push(line(1, "Contains", text.into(), stop));
        }
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .w(WIDTH)
            .type_body(&theme.fonts)
            .children(rows)
            .children(kept)
            .when(folder && self.counted.is_none(), |view| {
                view.child(
                    div().flex().pl(LABEL_WIDTH + metrics::SPACE_M).child(
                        Button::new("s3.count", "Calculate size")
                            .track_focus(&self.count_button)
                            .on_press(cx.listener(|view, _, _, cx| view.count(cx))),
                    ),
                )
            })
            .when_some(self.problem.clone(), |view, problem| {
                view.child(
                    div()
                        .control("s3.problem", Role::Alert, problem.clone())
                        .text_color(colors.system_fill_color_critical)
                        .child(problem),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use bex_core::backend::Backends;
    use bex_platform::Services;
    use bex_settings::{Connections, DataFolder};
    use gpui::{Entity, TestAppContext};

    use super::*;

    /// Stands for the dialog, which hears Esc only from what is in it.
    struct Around(Entity<Properties>, Rc<Cell<usize>>);

    impl Render for Around {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let heard = self.1.clone();
            div()
                .on_key_down(move |_, _, _| heard.set(heard.get() + 1))
                .child(self.0.clone())
        }
    }

    /// The button goes when the count starts. The keyboard stays in the dialog, on what was counted.
    #[gpui::test]
    fn the_keyboard_stays_when_the_button_goes(cx: &mut TestAppContext) {
        let files = tempfile::tempdir().expect("a folder");
        let store = DataFolder::at(files.path()).store::<Connections>();
        let services = Services::fallback();
        let setup = crate::Setup {
            s3: bex_s3::S3::new(store.clone(), services.secrets.clone()),
            store,
            format: services.format,
            backends: Backends::new(),
        };
        cx.update(|cx| {
            bex_ui::Theme::init(bex_ui::ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            crate::init(setup, cx);
        });
        let heard = Rc::<Cell<usize>>::default();
        let hears = heard.clone();
        let (around, mut cx) = cx.add_window_view(|_, cx| {
            let at = Location::S3 {
                conn: bex_core::ConnId::unresolved(),
                bucket: "reports".into(),
                key: "2026/".into(),
            };
            Around(cx.new(|cx| Properties::new(at, cx)), hears)
        });
        let view = around.read_with(&cx, |around, _| around.0.clone());
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&view.read(cx).count_button.clone(), cx);
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(heard.get(), 1, "from the button");
        view.update(&mut cx, |view, cx| {
            view.counted = Some(Totals::default());
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        assert_eq!(heard.get(), 2, "from what was counted");
    }
}
