//! What the right end of the status bar says about where the current tab is: "71.4 GB free of 476 GB", which opens
//! Storage, or the server of an S3 location.

use std::{rc::Rc, sync::Arc};

use bex_core::{Location, path::LocalPath};
use bex_platform::{Format, VolumeInfo, VolumeProbe};
use bex_ui::{ActiveTheme as _, ControlExt as _, FocusExt as _, Label, metrics};
use bex_workbench::{
    OpenIn, StatusItem, StatusSide, TabEvent, Workbench, WorkbenchEvent, register_status_item,
};
use futures::channel::oneshot;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Task, WeakEntity, Window, div,
};

use crate::services::Services;

pub fn init(services: &Services, cx: &mut App) {
    let volumes = VolumeProbe::new(services.platform.places.clone());
    let format = services.platform.format.clone();
    let create = move |workbench: &Entity<Workbench>, window: &mut Window, cx: &mut App| {
        let (volumes, format) = (volumes.clone(), format.clone());
        cx.new(|cx| Place::new(workbench, volumes, format, window, cx))
            .into()
    };
    register_status_item(
        StatusItem {
            side: StatusSide::Right,
            order: 100,
            create: Rc::new(create),
        },
        cx,
    );
}

struct Place {
    workbench: WeakEntity<Workbench>,
    volumes: VolumeProbe,
    format: Arc<dyn Format>,
    shown: Shown,
    /// Dropping it forgets the answer.
    asking: Option<Task<()>>,
    focus: FocusHandle,
}

#[derive(Clone, PartialEq)]
enum Shown {
    Nothing,
    /// A drive or a share, and how much is free there as soon as it has answered.
    Drive(LocalPath, Option<SharedString>),
    Server(SharedString),
}

impl Place {
    fn new(
        workbench: &Entity<Workbench>,
        volumes: VolumeProbe,
        format: Arc<dyn Format>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(workbench, |this, _, event, cx| {
            if let WorkbenchEvent::ActiveTabChanged
            | WorkbenchEvent::ActiveTabUpdated(TabEvent::Location) = event
            {
                this.look(cx);
            }
        })
        .detach();
        // Something else can have filled the disk meanwhile.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.look(cx);
            }
        })
        .detach();
        Self {
            workbench: workbench.downgrade(),
            volumes,
            format,
            shown: Shown::Nothing,
            asking: None,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    /// Finds out where the current tab is, and asks its drive.
    fn look(&mut self, cx: &mut Context<Self>) {
        let place = self.workbench.upgrade().and_then(|workbench| {
            let tab = workbench.read(cx).active_tab()?;
            // The Storage tab says it in its headline.
            let is_storage = tab.kind(cx) == bex_storage_ui::KIND;
            tab.location(cx).filter(|_| !is_storage)
        });
        self.asking = None;
        let shown = match place {
            Some(Location::Local(path)) if !path.is_server() => self.ask(path.root(), cx),
            Some(at @ Location::S3 { .. }) => {
                let connection = bex_s3_ui::places(cx).read(cx).connection_of(&at);
                let server = connection.and_then(|connection| connection.endpoint);
                server.map_or(Shown::Nothing, |server| Shown::Server(server.into()))
            }
            _ => Shown::Nothing,
        };
        self.show(shown, cx);
    }

    fn ask(&mut self, root: LocalPath, cx: &mut Context<Self>) -> Shown {
        let (sender, answer) = oneshot::channel();
        self.volumes.ask(&root, move |info| {
            // The tab can be somewhere else by now.
            sender.send(info).ok();
        });
        // What was known about the same drive stays until there is something new.
        let known = match &self.shown {
            Shown::Drive(before, text) if *before == root => text.clone(),
            _ => None,
        };
        self.asking = Some(cx.spawn({
            let root = root.clone();
            async move |this, cx| {
                let Ok(info) = answer.await else { return };
                this.update(cx, |this, cx| {
                    // A share that is gone has no room any more either.
                    let text = info.ok().and_then(|info| free(&info, &*this.format));
                    this.show(Shown::Drive(root, text), cx);
                })
                .ok();
            }
        }));
        Shown::Drive(root, known)
    }

    fn show(&mut self, shown: Shown, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            cx.notify();
        }
    }
}

/// "71.4 GB free of 476 GB". Nothing for a drive without a disk in it.
fn free(info: &VolumeInfo, format: &dyn Format) -> Option<SharedString> {
    (info.total > 0).then(|| {
        let (free, total) = (format.size(info.free), format.size(info.total));
        format!("{free} free of {total}").into()
    })
}

impl Render for Place {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        match &self.shown {
            Shown::Drive(root, Some(text)) => {
                let place = Location::Local(root.clone());
                div()
                    .control("status.space", Role::Button, text.clone())
                    .track_focus(&self.focus)
                    .flex()
                    .items_center()
                    .h_full()
                    .px(metrics::SPACE_XS)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .hover(|style| style.bg(colors.subtle_fill_color_secondary))
                    .active(|style| style.bg(colors.subtle_fill_color_tertiary))
                    .focus_ring(&theme)
                    .child(Label::new(text.clone()))
                    .on_click(move |_, window, cx| {
                        bex_storage_ui::show(place.clone(), OpenIn::NewTab, window, cx);
                    })
                    .into_any_element()
            }
            Shown::Server(server) => div()
                .control("status.server", Role::Label, server.clone())
                .child(Label::new(server.clone()))
                .into_any_element(),
            Shown::Drive(_, None) | Shown::Nothing => div().into_any_element(),
        }
    }
}
