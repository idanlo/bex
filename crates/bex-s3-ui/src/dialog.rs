//! "Add S3 location", and the same dialog for editing one.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use bex_core::{job::Cancel, location::ConnId};
use bex_platform::Secret;
use bex_s3::{Evidence, Fetched, Offer, ServerCertificate, Tested, Verdict};
use bex_settings::{AcceptedCertificate, Connection, FetchedCertificate, Trust};
use bex_ui::{
    ActiveTheme as _, Button, Checkbox, ControlExt as _, Icon, IconButton, IconName, Label,
    ProgressBar, Scrollbar, TextField, TextFieldEvent, Theme, TooltipExt as _, TooltipPlacement,
    TypeExt as _, metrics,
};
use bex_workbench::{
    OverlayOptions,
    actions::{ConfirmDialog, Dismiss},
    context, show_overlay,
};
use gpui::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Div, Entity, EventEmitter,
    FocusHandle, Focusable, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Pixels, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    certificate::{self, Decision, Kept, Question},
    combo::{Chosen, ComboBox},
    details,
    explain::{self, Diagnosis, Remedy},
    form::{self, Field, Form, SignInKind},
    question,
    state::{PATIENCE, S3Places, on_thread, places},
};

/// The column with the names of the fields.
const LABEL_WIDTH: Pixels = px(128.);
/// Text that arrives in larger pieces than this was pasted, not typed.
const PASTED: usize = 3;
const TITLE_ADD: &str = "Add S3 location";
const TITLE_EDIT: &str = "Edit S3 location";

/// Called with the location that was saved, after the dialog is gone.
type OnSaved = Box<dyn FnOnce(Connection, &mut Window, &mut App)>;

/// Opens the dialog. `form` is what it starts with.
pub(crate) fn show(
    form: Form,
    on_saved: impl FnOnce(Connection, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| LocationDialog::new(form, Box::new(on_saved), window, cx));
    show_overlay(view, OverlayOptions::dialog(), window, cx);
}

/// What a test found, between the fields and the buttons.
#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    Works {
        text: SharedString,
        /// The certificate that Bex has remembered for that.
        remembered: Option<AcceptedCertificate>,
    },
    Fails {
        text: SharedString,
        /// The main one first, and three at most.
        remedies: Vec<Remedy>,
        /// For [`Remedy::ShowCertificate`] and [`Remedy::FetchCertificate`].
        certificate: Option<Arc<ServerCertificate>>,
        /// For [`Remedy::CopyDetails`].
        evidence: Option<Arc<Evidence>>,
    },
}

/// A test or a save that is under way. Dropping it stops the test.
struct Working {
    cancel: Cancel,
    /// Save when the test succeeds.
    then_save: bool,
    /// It has taken long enough to say so.
    shown: Option<SharedString>,
    /// Whose certificate may have to be fetched meanwhile, which takes longer. `None` while saving.
    checks: Option<ConnId>,
    _tasks: [Task<()>; 2],
}

impl Drop for Working {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Fields {
    name: Entity<TextField>,
    endpoint: Entity<TextField>,
    region: Entity<TextField>,
    bucket: Entity<TextField>,
    prefix: Entity<TextField>,
    key_id: Entity<TextField>,
    secret: Entity<TextField>,
}

struct Stops {
    reveal: FocusHandle,
    path_style: FocusHandle,
    forget_certificate: FocusHandle,
    remedies: [FocusHandle; 3],
    /// "Forget", one for each certificate that is kept.
    forget: Vec<FocusHandle>,
    primary: FocusHandle,
    test: FocusHandle,
    cancel: FocusHandle,
}

pub(crate) struct LocationDialog {
    places: Entity<S3Places>,
    /// What has no field of its own, and what the dialog was opened with. [`Self::form`] is what it is now.
    start: Form,
    fields: Fields,
    sign_in: Entity<ComboBox>,
    kind: SignInKind,
    profile: Entity<ComboBox>,
    path_style: bool,
    trust: Trust,
    accepted: Vec<AcceptedCertificate>,
    fetched: Vec<FetchedCertificate>,
    /// Where the person has taken trust back: [`Connection::ask_at`].
    ask_at: Vec<String>,
    /// What to say in front of the next test that goes well: that a certificate was fetched for it.
    completed: Option<String>,
    secret_shown: bool,
    /// The person gave it a name, which stays whatever the bucket is called.
    name_typed: bool,
    /// What was in Endpoint and Bucket before the last change, to tell what is pasted from what is typed.
    endpoint_before: SharedString,
    bucket_before: SharedString,
    outcome: Option<Outcome>,
    /// The settings that `outcome` is about.
    tried: Option<Form>,
    working: Option<Working>,
    stops: Stops,
    scroll: ScrollHandle,
    /// The row with the keyboard that was last scrolled to.
    focused_row: Option<usize>,
    on_saved: Option<OnSaved>,
    _profiles: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for LocationDialog {}

impl Focusable for LocationDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        // The name fills itself in. What Bex can't know is where the server is.
        let first = if self.start.endpoint.is_empty() {
            &self.fields.endpoint
        } else if self.start.id.is_empty() {
            &self.fields.bucket
        } else {
            &self.fields.name
        };
        first.read(cx).focus_handle(cx)
    }
}

impl LocationDialog {
    fn new(form: Form, on_saved: OnSaved, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |id: &str, name: &'static str, text: &str, hint: &'static str| {
            let (id, text) = (format!("s3.{id}"), text.to_owned());
            cx.new(|cx| {
                TextField::new(id, name, window, cx)
                    .with_text(text)
                    .placeholder(hint)
            })
        };
        let fields = Fields {
            name: field("name", "Name", &form.name, ""),
            endpoint: field(
                "endpoint",
                "Endpoint",
                &form.endpoint,
                "For example https://s3.company.local:9000",
            ),
            region: field("region", "Region", &form.region, form::REGION),
            bucket: field(
                "bucket",
                "Bucket",
                &form.bucket,
                "Leave empty to see all buckets",
            ),
            prefix: field(
                "prefix",
                "Prefix",
                &form.prefix,
                "Optional, for example releases/2026/",
            ),
            key_id: field("keyid", "Access key ID", &form.key_id, ""),
            secret: new_secret("", false, form.saved_key_id.is_some(), window, cx),
        };
        let kinds = SignInKind::ALL;
        let chosen = kinds.iter().position(|kind| *kind == form.sign_in);
        let names = kinds.iter().map(|kind| kind.name().into()).collect();
        let sign_in =
            cx.new(|cx| ComboBox::new("s3.signin", "Sign in with", names, chosen, window, cx));
        let profile = cx.new(|cx| {
            let (known, chosen) = match form.profile.as_str() {
                "" => (Vec::new(), None),
                name => (vec![name.to_owned().into()], Some(0)),
            };
            ComboBox::new("s3.profile", "Profile", known, chosen, window, cx)
        });

        let mut subscriptions = vec![
            cx.observe(&places(cx), |dialog, _, cx| {
                if dialog.working.is_some() {
                    cx.notify();
                }
            }),
            cx.subscribe(&sign_in, |dialog, _, chosen: &Chosen, cx| {
                dialog.kind = SignInKind::ALL[chosen.0];
                dialog.changed(cx);
            }),
            cx.subscribe(&profile, |dialog, combo, _: &Chosen, cx| {
                combo.update(cx, |combo, cx| combo.set_error(None, cx));
                dialog.changed(cx);
            }),
        ];
        for text in [
            &fields.name,
            &fields.endpoint,
            &fields.region,
            &fields.bucket,
            &fields.prefix,
            &fields.key_id,
        ] {
            subscriptions.push(cx.subscribe(text, Self::on_text));
            subscriptions.push(select_when_tabbed_to(text, window, cx));
        }
        subscriptions.push(cx.subscribe(&fields.secret, Self::on_text));

        let stop = |cx: &mut Context<Self>| cx.focus_handle().tab_index(0).tab_stop(true);
        let mut dialog = Self {
            places: places(cx),
            name_typed: !form.name.is_empty(),
            kind: form.sign_in,
            path_style: form.path_style,
            trust: form.trust.clone(),
            accepted: form.accepted.clone(),
            fetched: form.fetched.clone(),
            ask_at: form.ask_at.clone(),
            completed: None,
            endpoint_before: form.endpoint.clone().into(),
            bucket_before: form.bucket.clone().into(),
            start: form,
            fields,
            sign_in,
            profile,
            secret_shown: false,
            outcome: None,
            tried: None,
            working: None,
            stops: Stops {
                reveal: stop(cx),
                path_style: stop(cx),
                forget_certificate: stop(cx),
                remedies: [stop(cx), stop(cx), stop(cx)],
                forget: Vec::new(),
                primary: stop(cx),
                test: stop(cx),
                cancel: stop(cx),
            },
            scroll: ScrollHandle::new(),
            focused_row: None,
            on_saved: Some(on_saved),
            _profiles: Task::ready(()),
            _subscriptions: subscriptions,
        };
        dialog._profiles = dialog.read_profiles(cx);
        dialog.fill_name(cx);
        dialog
    }

    /// From the `.aws` files, each time: they are the person's, and Bex keeps no copy.
    fn read_profiles(&self, cx: &mut Context<Self>) -> Task<()> {
        let s3 = self.places.read(cx).s3.clone();
        let reading = on_thread(move || s3.profiles());
        let current = self.start.profile.clone();
        cx.spawn(async move |dialog, cx| {
            let (names, hint) = match reading.await {
                Ok(names) if names.is_empty() => (names, "No profiles in .aws\\credentials"),
                Ok(names) => (names, "Choose a profile"),
                Err(error) => {
                    log::warn!("can't read the AWS profiles: {error}");
                    (Vec::new(), "Can't read .aws\\credentials")
                }
            };
            let chosen = names
                .iter()
                .position(|name| *name == current)
                // With one profile there is nothing to choose.
                .or((names.len() == 1).then_some(0));
            let names = names.into_iter().map(SharedString::from).collect();
            dialog
                .update(cx, |dialog, cx| {
                    dialog.profile.update(cx, |combo, cx| {
                        combo.set_choices(names, chosen, hint, cx);
                    });
                })
                .ok();
        })
    }

    /// What is in the fields now.
    fn form(&self, cx: &App) -> Form {
        let text = |field: &Entity<TextField>| field.read(cx).text().to_string();
        let secret = text(&self.fields.secret);
        // With another sign-in, the one that is preselected in its hidden list was chosen by nobody.
        let profile = match self.kind {
            SignInKind::Profile => self.profile.read(cx).selected(),
            _ => None,
        };
        Form {
            name: text(&self.fields.name),
            endpoint: text(&self.fields.endpoint),
            region: text(&self.fields.region),
            bucket: text(&self.fields.bucket),
            prefix: text(&self.fields.prefix),
            sign_in: self.kind,
            profile: profile.map(|name| name.to_string()).unwrap_or_default(),
            key_id: text(&self.fields.key_id),
            secret: (!secret.is_empty() && self.kind == SignInKind::AccessKey)
                .then(|| Secret::new(secret)),
            path_style: self.path_style,
            trust: self.trust.clone(),
            accepted: self.accepted.clone(),
            fetched: self.fetched.clone(),
            ask_at: self.ask_at.clone(),
            ..self.start.clone()
        }
    }

    fn on_text(
        &mut self,
        field: Entity<TextField>,
        event: &TextFieldEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextFieldEvent::Changed => {
                field.update(cx, |field, cx| field.set_error(None, cx));
                let text = field.read(cx).text().clone();
                let was_pasted = |before: &mut SharedString| {
                    let before = std::mem::replace(before, text.clone());
                    form::inserted(&before, &text) > PASTED
                };
                if field == self.fields.name {
                    // An empty one stays empty while the keyboard is in it, or nobody could type another name.
                    self.name_typed = !text.is_empty();
                } else if field == self.fields.endpoint {
                    if was_pasted(&mut self.endpoint_before) {
                        self.take_endpoint_apart(cx);
                    }
                    self.fill_name(cx);
                } else if field == self.fields.bucket {
                    if was_pasted(&mut self.bucket_before) {
                        self.take_bucket_apart(cx);
                    }
                    self.fill_name(cx);
                }
                self.changed(cx);
            }
            TextFieldEvent::Blurred if field == self.fields.endpoint => self.complete_endpoint(cx),
            TextFieldEvent::Blurred if field == self.fields.bucket => self.take_bucket_apart(cx),
            TextFieldEvent::Blurred if field == self.fields.name => self.fill_name(cx),
            TextFieldEvent::Blurred => {}
        }
    }

    /// What leaving a field does to it, for Enter, which leaves none.
    fn complete(&mut self, cx: &mut Context<Self>) {
        self.take_bucket_apart(cx);
        self.complete_endpoint(cx);
        self.fill_name(cx);
    }

    /// Shown and not only assumed, because it decides whether anybody can listen in.
    fn complete_endpoint(&mut self, cx: &mut Context<Self>) {
        let text = self.fields.endpoint.read(cx).text().clone();
        let complete = form::complete_endpoint(&text);
        if complete != *text {
            self.endpoint_before = complete.clone().into();
            self.fields
                .endpoint
                .update(cx, |field, cx| field.set_text(complete, cx));
            cx.notify();
        }
    }

    /// An address in Bucket fills the fields it has something for.
    fn take_bucket_apart(&mut self, cx: &mut Context<Self>) {
        let mut form = self.form(cx);
        let typed = form.bucket.clone();
        if typed.contains("://") && form.paste_bucket(&typed) {
            self.take_from(form, cx);
        }
    }

    /// The same for one that was pasted into Endpoint.
    fn take_endpoint_apart(&mut self, cx: &mut Context<Self>) {
        let mut form = self.form(cx);
        if form.paste_endpoint() {
            self.take_from(form, cx);
        }
    }

    fn take_from(&mut self, form: Form, cx: &mut Context<Self>) {
        for (field, text) in [
            (&self.fields.endpoint, &form.endpoint),
            (&self.fields.region, &form.region),
            (&self.fields.bucket, &form.bucket),
            (&self.fields.prefix, &form.prefix),
        ] {
            field.update(cx, |field, cx| {
                if **field.text() != **text {
                    field.set_text(text.clone(), cx);
                    field.set_error(None, cx);
                }
            });
        }
        self.endpoint_before = form.endpoint.into();
        self.bucket_before = form.bucket.into();
        self.path_style = form.path_style;
        self.fill_name(cx);
        self.changed(cx);
    }

    /// Gives the location a name of its own while nobody has typed one.
    fn fill_name(&mut self, cx: &mut Context<Self>) {
        if !self.name_typed {
            let saved = self.places.read(cx).connections();
            let name = self.form(cx).suggested_name(&saved);
            self.fields.name.update(cx, |field, cx| {
                field.set_text(name, cx);
                field.set_error(None, cx);
            });
        }
    }

    /// Something is different, so what a test found doesn't count any more.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.working = None;
        self.outcome = None;
        self.tried = None;
        cx.notify();
    }

    /// Shows what is wrong beside the fields, puts the keyboard in the first of them, and says whether anything was.
    fn show_problems(&mut self, form: &Form, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let saved = self.places.read(cx).connections();
        let problems = form.problems(&saved);
        for (index, (field, text)) in problems.iter().enumerate() {
            let text = SharedString::from(text.clone());
            let edit = match field {
                Field::Name => &self.fields.name,
                Field::Endpoint => &self.fields.endpoint,
                Field::Bucket => &self.fields.bucket,
                Field::KeyId => &self.fields.key_id,
                Field::Secret => &self.fields.secret,
                Field::Profile => {
                    self.profile
                        .update(cx, |combo, cx| combo.set_error(Some(text), cx));
                    if index == 0 {
                        window.focus(&self.profile.read(cx).focus_handle(cx), cx);
                    }
                    continue;
                }
            };
            edit.update(cx, |field, cx| field.set_error(Some(text), cx));
            if index == 0 {
                window.focus(&edit.read(cx).focus_handle(cx), cx);
            }
        }
        // The keyboard may have been there already, and the field scrolled away.
        self.focused_row = None;
        cx.notify();
        !problems.is_empty()
    }

    /// The main button, and Enter: tests, and saves if that went well. What was tested already is saved at once, also
    /// what failed: then the button says "Add anyway".
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(working) = &mut self.working {
            working.then_save = true;
            return;
        }
        self.complete(cx);
        let form = self.form(cx);
        if self.show_problems(&form, window, cx) {
            return;
        }
        if self.tried.as_ref() == Some(&form) || self.has_only_forgotten(&form) {
            self.save(form, window, cx);
        } else {
            self.test(form, true, window, cx);
        }
    }

    /// Whether "Forget" is all that was done here. That is saved without a test, which could only fail.
    fn has_only_forgotten(&self, form: &Form) -> bool {
        let start = &self.start;
        let as_before = Form {
            accepted: start.accepted.clone(),
            fetched: start.fetched.clone(),
            ask_at: start.ask_at.clone(),
            ..form.clone()
        };
        let count = |form: &Form| form.accepted.len() + form.fetched.len();
        !start.id.is_empty()
            && as_before == *start
            && count(form) < count(start)
            && form.accepted.iter().all(|one| start.accepted.contains(one))
            && form.fetched.iter().all(|one| start.fetched.contains(one))
    }

    fn press_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        self.complete(cx);
        let form = self.form(cx);
        if !self.show_problems(&form, window, cx) {
            self.test(form, false, window, cx);
        }
    }

    fn test(&mut self, form: Form, then_save: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.outcome = None;
        self.tried = None;
        let (s3, format, saved) = {
            let places = self.places.read(cx);
            (
                places.s3.clone(),
                places.format.clone(),
                places.connections(),
            )
        };
        let cancel = Cancel::new();
        let connection = form.connection();
        let conn = connection.conn_id();
        let secret = form.secret.clone();
        let stop = cancel.clone();
        let host = form::host_and_port(&form.endpoint).unwrap_or_default();
        let testing = on_thread(move || {
            Ok(s3.test(&connection, secret, &stop).map_err(|refused| {
                log::info!("an S3 location failed its test: {}", refused.error);
                let mut found = explain::diagnose(&refused, &connection, &saved, &*format);
                if let Some(shown) = &refused.certificate {
                    // Bex may have tried by itself.
                    let failed = explain::offer(shown)
                        .and_then(|offer| Some((offer.host(), s3.unfetched(shown)?)));
                    (found.text, found.remedies) = explain::refused(
                        (found.text, found.remedies),
                        shown,
                        (&connection, &saved),
                        failed.as_ref().map(|(from, why)| (&**from, *why)),
                        s3.rules().unknown,
                    );
                }
                found
            }))
        });
        let task = cx.spawn_in(window, async move |dialog, cx| {
            let result = testing.await.unwrap_or_else(|error| {
                Err(Diagnosis {
                    text: error.to_string(),
                    remedies: Vec::new(),
                    certificate: None,
                    evidence: None,
                    decided: None,
                })
            });
            dialog
                .update_in(cx, |dialog, window, cx| {
                    dialog.tested(form, result, window, cx);
                })
                .ok();
        });
        self.work(
            cancel,
            then_save,
            format!("Connecting to {host}\u{2026}"),
            task,
            cx,
        );
        if let Some(working) = &mut self.working {
            working.checks = Some(conn);
        }
    }

    fn work(
        &mut self,
        cancel: Cancel,
        then_save: bool,
        says: impl Into<SharedString>,
        task: Task<()>,
        cx: &mut Context<Self>,
    ) {
        let says = says.into();
        let patience = cx.spawn(async move |dialog, cx| {
            cx.background_executor().timer(PATIENCE).await;
            dialog
                .update(cx, |dialog, cx| {
                    if let Some(working) = &mut dialog.working {
                        working.shown = Some(says);
                        cx.notify();
                    }
                })
                .ok();
        });
        self.working = Some(Working {
            cancel,
            then_save,
            shown: None,
            checks: None,
            _tasks: [task, patience],
        });
        cx.notify();
    }

    fn tested(
        &mut self,
        mut form: Form,
        result: Result<Tested, Diagnosis>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let then_save = self.working.take().is_some_and(|working| working.then_save);
        // The answer takes room from the fields, and must not cover the one with the keyboard.
        self.focused_row = None;
        let completed = self.completed.take();
        let after = |text: String| match completed {
            Some(completed) => format!("{completed} {text}").into(),
            None => text.into(),
        };
        let decided = match &result {
            Ok(found) => found.decided.clone(),
            Err(diagnosis) => diagnosis.decided.clone(),
        };
        let mut remembered = None;
        if let Some(decided) = decided {
            let is_new = |one: &&AcceptedCertificate| !self.accepted.contains(one);
            remembered = decided.accepted.iter().rfind(is_new).cloned();
            self.accepted = decided.accepted;
            self.fetched = decided.fetched;
            form.accepted = self.accepted.clone();
            form.fetched = self.fetched.clone();
        }
        let after = |text: String| match &remembered {
            Some(one) => after(format!("{text} {}", explain::remembered(one))),
            None => after(text),
        };
        match result {
            Ok(found) => {
                // Asking the server for it again at each start would be a detour.
                if !found.region.is_empty() && found.region != form.region {
                    form.region = found.region.clone();
                    self.fields.region.update(cx, |field, cx| {
                        field.set_text(found.region, cx);
                    });
                }
                self.outcome = Some(Outcome::Works {
                    text: after(found.text),
                    remembered,
                });
                self.tried = Some(form.clone());
                if then_save {
                    self.save(form, window, cx);
                }
            }
            Err(diagnosis) => {
                self.outcome = Some(Outcome::Fails {
                    text: after(diagnosis.text),
                    remedies: diagnosis.remedies,
                    certificate: diagnosis.certificate,
                    evidence: diagnosis.evidence,
                });
                self.tried = Some(form);
            }
        }
        cx.notify();
    }

    fn save(&mut self, mut form: Form, window: &mut Window, cx: &mut Context<Self>) {
        // A tab of this location may have met its server while the dialog was open. What Bex remembered there isn't in the
        // fields, and must not get lost: another certificate would be the first one then.
        let saved = self.places.read(cx).connections();
        let conn = form.connection().conn_id();
        // And trust that was taken back there meanwhile stays taken back, unless somebody has given it here.
        for address in saved.get(&conn).map_or(&[][..], |c| &c.ask_at) {
            let was_there = |one: &AcceptedCertificate| self.start.accepted.contains(one);
            let is_new = |one: &AcceptedCertificate| one.address == *address && !was_there(one);
            if !self.start.ask_at.contains(address) && !form.accepted.iter().any(is_new) {
                form.accepted.retain(|one| one.address != *address);
                if !form.ask_at.contains(address) {
                    form.ask_at.push(address.clone());
                }
            }
        }
        for one in saved.get(&conn).map_or(&[][..], |c| &c.accepted) {
            let is_new = one.by_itself.is_some() && !self.start.accepted.contains(one);
            let is_known = |other: &AcceptedCertificate| other.address == one.address;
            if is_new && !form.accepted.iter().any(is_known) && !form.ask_at.contains(&one.address)
            {
                form.accepted.push(one.clone());
            }
        }
        let saving = self.places.update(cx, |places, cx| {
            places.save(form.connection(), form.secret.clone(), cx)
        });
        let task = cx.spawn_in(window, async move |dialog, cx| {
            let result = saving.await;
            dialog
                .update_in(cx, |dialog, window, cx| {
                    dialog.working = None;
                    match result {
                        Ok(connection) => {
                            let on_saved = dialog.on_saved.take();
                            cx.emit(DismissEvent);
                            if let Some(on_saved) = on_saved {
                                window.defer(cx, move |window, cx| {
                                    on_saved(connection, window, cx);
                                });
                            }
                        }
                        Err(error) => {
                            log::error!("can't save an S3 location: {error}");
                            dialog.outcome = Some(Outcome::Fails {
                                text: format!("Windows didn't save this location: {error}").into(),
                                remedies: Vec::new(),
                                certificate: None,
                                evidence: None,
                            });
                        }
                    }
                    cx.notify();
                })
                .ok();
        });
        self.work(Cancel::new(), true, "Saving\u{2026}", task, cx);
    }

    fn apply(&mut self, remedy: Remedy, window: &mut Window, cx: &mut Context<Self>) {
        // The button may be gone soon, and the keyboard with it. What opens now gives it back to this one.
        window.focus(&self.stops.test, cx);
        match remedy {
            Remedy::FetchCertificate | Remedy::FetchAgain => {
                if let Some(offer) = self.offer() {
                    self.fetch(offer, window, cx);
                }
            }
            Remedy::ShowCertificate => self.show_certificate(window, cx),
            Remedy::UsePlainHttp => {
                let endpoint = self.fields.endpoint.read(cx).text().clone();
                if let Some((_, rest)) = endpoint.split_once("://") {
                    let endpoint = format!("http://{rest}");
                    self.fields
                        .endpoint
                        .update(cx, |field, cx| field.set_text(endpoint, cx));
                    self.changed(cx);
                    self.press_test(window, cx);
                }
            }
            Remedy::ChooseCertificate => self.choose_certificate(window, cx),
            Remedy::CopyDetails => {
                if let Some(Outcome::Fails { text, evidence, .. }) = &self.outcome {
                    let endpoint = self.fields.endpoint.read(cx).text().to_string();
                    let connection = self.form(cx).connection();
                    let decided = crate::decided(&self.places.read(cx).s3, &connection, None);
                    details::copy(evidence.clone(), endpoint, text.to_string(), decided, cx);
                }
            }
            Remedy::OpenTimeSettings => cx.open_url("ms-settings:dateandtime"),
            Remedy::TryAgain | Remedy::Stop | Remedy::EditLocation | Remedy::OpenTerminal => {}
        }
    }

    /// Whom the test that failed has led to: what the button says, and whom it asks.
    fn offer(&self) -> Option<Offer> {
        match &self.outcome {
            Some(Outcome::Fails {
                certificate: Some(shown),
                ..
            }) => explain::offer(shown),
            _ => None,
        }
    }

    /// Asks the server that `offer` names for the certificate that is missing. What comes counts from the next test on,
    /// which begins at once, and is saved with the location. Changing a field stops it, and so does closing the dialog.
    fn fetch(&mut self, offer: Offer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Outcome::Fails {
            certificate: Some(shown),
            ..
        }) = self.outcome.take()
        else {
            return;
        };
        self.tried = None;
        let form = self.form(cx);
        let (cancel, from) = (Cancel::new(), offer.host());
        let (s3, connection, stop) = (
            self.places.read(cx).s3.clone(),
            form.connection(),
            cancel.clone(),
        );
        let says = explain::fetching(&from);
        let asking = on_thread(move || Ok(s3.fetch(&connection, &offer, &stop)));
        let task = cx.spawn_in(window, async move |dialog, cx| {
            let result = asking.await;
            dialog
                .update_in(cx, |dialog, window, cx| match result {
                    Ok(fetched) => dialog.fetched(&from, shown, fetched, window, cx),
                    Err(error) => {
                        log::error!("can't fetch a certificate: {error}");
                        dialog.changed(cx);
                    }
                })
                .ok();
        });
        self.work(cancel, false, says, task, cx);
    }

    fn fetched(
        &mut self,
        from: &str,
        shown: Arc<ServerCertificate>,
        fetched: Fetched,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let then_save = self.working.take().is_some_and(|working| working.then_save);
        for one in fetched.certificates {
            // The one that was there says the same.
            self.fetched
                .retain(|old| old.certificate != one.certificate);
            self.fetched.push(one);
        }
        self.focused_row = None;
        let form = self.form(cx);
        if let Some(why) = fetched.failed {
            // The first of two may have come, and then it is about the second.
            let shown = match fetched.verdict {
                Some(Verdict::Refused(now)) => now,
                _ => shown,
            };
            let fetch = explain::offer(&shown).map(|_| Remedy::FetchCertificate);
            let others = [Remedy::ShowCertificate, Remedy::ChooseCertificate];
            let places = self.places.read(cx);
            let (connection, saved) = (form.connection(), places.connections());
            let known = certificate::known(&shown, &connection, &saved);
            let (text, remedies) = explain::refused(
                (
                    known.warning(shown.host()).unwrap_or_default(),
                    fetch.into_iter().chain(others).collect(),
                ),
                &shown,
                (&connection, &saved),
                Some((from, why)),
                places.s3.rules().unknown,
            );
            self.outcome = Some(Outcome::Fails {
                text: text.into(),
                remedies,
                certificate: Some(shown),
                evidence: None,
            });
            self.tried = Some(form);
            cx.notify();
            return;
        }
        let by_windows = form.trust == Trust::System;
        self.completed = (fetched.verdict == Some(Verdict::Trusted))
            .then(|| explain::completed(from, by_windows));
        self.test(form, then_save, window, cx);
    }

    /// What the test has just met. Trusting it counts from the next test on, and is saved with the location.
    fn show_certificate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Outcome::Fails {
            certificate: Some(shown),
            text,
            ..
        }) = &self.outcome
        else {
            return;
        };
        let (shown, said) = (shown.clone(), text.to_string());
        let format = self.places.read(cx).format.clone();
        let saved = self.places.read(cx).connections();
        let connection = self.form(cx).connection();
        let known = certificate::known(&shown, &connection, &saved);
        let s3 = &self.places.read(cx).s3;
        let said = (said, crate::decided(s3, &connection, Some(&shown)));
        let question = question(s3);
        let this = cx.weak_entity();
        let accepted = shown.clone();
        let decide = move |decision: Decision, window: &mut Window, cx: &mut App| {
            this.update(cx, |dialog, cx| match decision {
                Decision::Trust => {
                    dialog.ask_at.retain(|at| *at != accepted.address);
                    dialog.accepted.push(accepted.accept());
                    dialog.changed(cx);
                    dialog.press_test(window, cx);
                }
                Decision::ChooseFile => dialog.choose_certificate(window, cx),
                Decision::Fetch(offer) => dialog.fetch(offer, window, cx),
                Decision::Distrust => {}
            })
            .ok();
        };
        certificate::show(
            shown,
            (question, &known),
            said,
            &*format,
            decide,
            window,
            cx,
        );
    }

    /// The certificate that Bex has remembered for the test that went well.
    fn show_remembered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Outcome::Works {
            text,
            remembered: Some(one),
        }) = self.outcome.clone()
        else {
            return;
        };
        let connection = self.form(cx).connection();
        let places = self.places.read(cx);
        let Some(shown) = places.s3.remembered(&one) else {
            return;
        };
        let decided = crate::decided(&places.s3, &connection, Some(&shown));
        let format = places.format.clone();
        let this = cx.weak_entity();
        let decide = move |decision: Decision, window: &mut Window, cx: &mut App| {
            if decision == Decision::Distrust {
                let kept = Kept::Accepted(one);
                this.update(cx, |dialog, cx| dialog.forget(&kept, window, cx))
                    .ok();
            }
        };
        let question = (Question::Distrust, &certificate::Known::Nothing);
        let said = (text.to_string(), decided);
        certificate::show(shown, question, said, &*format, decide, window, cx);
    }

    fn forget(&mut self, kept: &Kept, window: &mut Window, cx: &mut Context<Self>) {
        let address = match kept {
            Kept::Accepted(one) => {
                self.accepted.retain(|old| old != one);
                one.address.clone()
            }
            Kept::Fetched(one) => {
                self.fetched.retain(|old| old != one);
                bex_s3::certificate_address(self.fields.endpoint.read(cx).text())
            }
        };
        // Bex must not do it again behind the person's back.
        if !address.is_empty() && !self.ask_at.contains(&address) {
            self.ask_at.push(address);
        }
        self.changed(cx);
        window.focus(&self.stops.test, cx);
    }

    fn choose_certificate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_certificate(cx);
        cx.spawn_in(window, async move |dialog, cx| {
            let Some(path) = picked.await else { return };
            dialog
                .update_in(cx, |dialog, window, cx| {
                    dialog.set_trust(Trust::File(path), cx);
                    dialog.press_test(window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn set_trust(&mut self, trust: Trust, cx: &mut Context<Self>) {
        self.trust = trust;
        self.changed(cx);
    }

    /// A field is hidden or not from the start, so another one takes its place.
    fn toggle_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.secret_shown = !self.secret_shown;
        let text = self.fields.secret.read(cx).text().clone();
        let saved = self.start.saved_key_id.is_some();
        let field = new_secret(&text, self.secret_shown, saved, window, cx);
        self._subscriptions.pop();
        self._subscriptions
            .push(cx.subscribe(&field, Self::on_text));
        self.fields.secret = field;
        cx.notify();
    }
}

/// Asks for a file with a certificate.
pub(crate) fn pick_certificate(cx: &mut App) -> Task<Option<PathBuf>> {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |_| match picked.await {
        Ok(Ok(Some(paths))) => paths.into_iter().next(),
        Ok(Err(error)) => {
            log::warn!("can't choose a file: {error:#}");
            None
        }
        _ => None,
    })
}

/// As in Windows' own dialogs: who comes with Tab writes over what is there, who clicks puts the caret somewhere in it.
fn select_when_tabbed_to(
    field: &Entity<TextField>,
    window: &mut Window,
    cx: &mut Context<LocationDialog>,
) -> Subscription {
    let handle = field.read(cx).focus_handle(cx);
    let field = field.downgrade();
    cx.on_focus(&handle, window, move |_, window, cx| {
        if window.last_input_was_keyboard() {
            field.update(cx, |field, cx| field.select_all(cx)).ok();
        }
    })
}

fn new_secret(
    text: &str,
    shown: bool,
    saved: bool,
    window: &mut Window,
    cx: &mut Context<LocationDialog>,
) -> Entity<TextField> {
    let text = text.to_owned();
    cx.new(|cx| {
        let field = TextField::new("s3.secret", "Secret access key", window, cx)
            .with_text(text)
            .placeholder(if saved {
                "Saved. Leave empty to keep it."
            } else {
                ""
            });
        if shown { field } else { field.password() }
    })
}

/// The name of a field, and the field.
fn row(theme: &Theme, name: &'static str, field: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_none()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .w(LABEL_WIDTH)
                .h(theme.sizes.control_height)
                .child(name),
        )
        .child(div().flex_1().min_w_0().child(field))
}

impl LocationDialog {
    fn render_secret(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, name) = if self.secret_shown {
            (IconName::Hide, "Hide secret access key")
        } else {
            (IconName::QuickLook, "Show secret access key")
        };
        // Nothing to look at: a saved secret never comes back out of Windows' vault.
        let empty = self.fields.secret.read(cx).text().is_empty();
        div()
            .flex()
            .gap(metrics::SPACE_XS)
            .child(div().flex_1().min_w_0().child(self.fields.secret.clone()))
            .child(
                IconButton::new("s3.secret.show", icon, name)
                    .disabled(empty)
                    .track_focus(&self.stops.reveal)
                    .on_press(
                        cx.listener(|dialog, _, window, cx| dialog.toggle_secret(window, cx)),
                    ),
            )
    }

    /// Only when it isn't the usual one.
    fn render_trust(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let text: SharedString = match &self.trust {
            Trust::System => return None,
            Trust::File(path) => file_name(path),
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(metrics::SPACE_XS)
                .child(
                    div()
                        .control("s3.certificate", Role::Label, text.clone())
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(text)),
                )
                .child(
                    IconButton::new(
                        "s3.certificate.clear",
                        IconName::Close,
                        "Trust what Windows trusts",
                    )
                    .icon_size(metrics::DISMISS_GLYPH_SIZE)
                    .track_focus(&self.stops.forget_certificate)
                    .on_press(cx.listener(|dialog, _, window, cx| {
                        dialog.set_trust(Trust::System, cx);
                        window.focus(&dialog.stops.test, cx);
                    })),
                ),
        )
    }

    /// Certificates that Windows refuses and somebody trusts, and those that were fetched, each with "Forget".
    fn render_kept(&self, theme: &Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let format = self.places.read(cx).format.clone();
        let kept = certificate::kept(&self.accepted, &self.fetched);
        let rows = kept.into_iter().zip(&self.stops.forget);
        rows.map(|((index, kept), stop)| {
            let text = SharedString::from(kept.in_short(&*format));
            let why = kept.why(&*format);
            let said = match &why {
                Some(why) => SharedString::from(format!("{text}. {why}")),
                None => text.clone(),
            };
            let (id, full, name) = (kept.id(index), kept.in_full(&*format), kept.label());
            let what = div()
                .flex()
                .items_center()
                .gap(metrics::SPACE_S)
                .child(
                    div()
                        .control(id.clone(), Role::Label, said)
                        .aria_description(full.clone())
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(text))
                        .children(why.map(|why| {
                            div()
                                .text_color(theme.colors.text_fill_color_secondary)
                                .child(why)
                        }))
                        .tooltip_text(id.clone(), full, TooltipPlacement::Below),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id}.forget.place")))
                        .flex_none()
                        .child(
                            Button::new(format!("{id}.forget"), "Forget")
                                .track_focus(stop)
                                .on_press(cx.listener(move |dialog, _, window, cx| {
                                    dialog.forget(&kept, window, cx);
                                })),
                        )
                        .tooltip_text(
                            format!("{id}.forget.tip"),
                            certificate::FORGET,
                            TooltipPlacement::Below,
                        ),
                );
            row(theme, name, what)
        })
        .collect()
    }

    fn render_outcome(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = theme.colors;
        let working = self.working.as_ref();
        if let Some(mut text) = working.and_then(|w| w.shown.clone()) {
            let s3 = &self.places.read(cx).s3;
            if working.is_some_and(|w| w.checks.as_ref().is_some_and(|id| s3.is_checking(id))) {
                text = explain::CHECKING.into();
            }
            let bar = result_bar(
                theme,
                text.clone(),
                None,
                colors.card_background_fill_color_default,
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(ProgressBar::waiting("s3.progress", text)),
            );
            return Some(bar.into_any_element());
        }
        let bar = match self.outcome.as_ref()? {
            Outcome::Works { text, remembered } => result_bar(
                theme,
                text.clone(),
                Some((IconName::Done, colors.system_fill_color_success)),
                colors.system_fill_color_success_background,
            )
            // "Don't trust it" is in front of the certificate, and "Forget" in its row. Here it would come to lie under a
            // pointer that has just pressed "Test connection".
            .when(remembered.is_some(), |bar| {
                bar.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(metrics::SPACE_S)
                        .pl(metrics::ICON_SIZE + metrics::SPACE_M)
                        .child(
                            Button::new(
                                "s3.result.certificate",
                                Remedy::ShowCertificate.label(None),
                            )
                            .track_focus(&self.stops.remedies[0])
                            .on_press(cx.listener(
                                |dialog, _, window, cx| {
                                    window.focus(&dialog.stops.test, cx);
                                    dialog.show_remembered(window, cx);
                                },
                            )),
                        ),
                )
            }),
            Outcome::Fails { text, remedies, .. } => {
                let offer = self.offer();
                let buttons: Vec<_> = remedies
                    .iter()
                    .zip(&self.stops.remedies)
                    .map(|(remedy, stop)| {
                        let remedy = *remedy;
                        let id = match remedy {
                            Remedy::FetchCertificate | Remedy::FetchAgain => "s3.result.fetch",
                            Remedy::ShowCertificate => "s3.result.certificate",
                            Remedy::CopyDetails => "s3.result.details",
                            _ => "s3.result.action",
                        };
                        Button::new(id, remedy.label(offer.as_ref()))
                            .track_focus(stop)
                            .on_press(cx.listener(move |dialog, _, window, cx| {
                                dialog.apply(remedy, window, cx);
                            }))
                    })
                    .collect();
                result_bar(
                    theme,
                    text.clone(),
                    Some((IconName::Error, colors.system_fill_color_critical)),
                    colors.system_fill_color_critical_background,
                )
                .when(!buttons.is_empty(), |bar| {
                    bar.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(metrics::SPACE_S)
                            .pl(metrics::ICON_SIZE + metrics::SPACE_M)
                            .children(buttons),
                    )
                })
            }
        };
        Some(bar.into_any_element())
    }
}

/// Windows' "info bar": an icon and a sentence on a coloured ground.
fn result_bar(
    theme: &Theme,
    text: SharedString,
    icon: Option<(IconName, Hsla)>,
    ground: Hsla,
) -> gpui::Stateful<Div> {
    div()
        .control("s3.result", Role::Alert, text.clone())
        .relative()
        .flex()
        .flex_none()
        .flex_col()
        .gap(metrics::SPACE_M)
        .px(px(13.))
        .py(px(12.))
        .rounded(metrics::CONTROL_CORNER_RADIUS)
        .border_1()
        .border_color(theme.colors.card_stroke_color_default)
        .bg(ground)
        .child(
            div()
                .flex()
                .gap(metrics::SPACE_M)
                .when_some(icon, |line, (icon, color)| {
                    line.child(
                        // As high as a line of the text, so that it is centred on the first one.
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(20.))
                            .child(Icon::new(icon).size(metrics::ICON_SIZE).color(color)),
                    )
                })
                .child(div().flex_1().min_w_0().child(text)),
        )
}

/// The rows of the dialog, and which of them has the keyboard.
struct Rows<'a> {
    window: &'a Window,
    all: Vec<AnyElement>,
    focused: Option<usize>,
}

impl Rows<'_> {
    /// `stops` are the places in the row where the keyboard can be.
    fn add(&mut self, row: Div, stops: &[&FocusHandle]) {
        if stops.iter().any(|stop| stop.is_focused(self.window)) {
            self.focused = Some(self.all.len());
        }
        self.all.push(row.into_any_element());
    }
}

fn file_name(path: &Path) -> SharedString {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
        .into()
}

impl Render for LocationDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let is_new = self.start.id.is_empty();
        let title = if is_new { TITLE_ADD } else { TITLE_EDIT };
        let failed = matches!(self.outcome, Some(Outcome::Fails { .. })) && self.tried.is_some();
        let primary = match (is_new, failed) {
            (true, false) => "Add",
            (true, true) => "Add anyway",
            (false, false) => "Save",
            (false, true) => "Save anyway",
        };
        let busy = self.working.is_some();
        while self.stops.forget.len() < self.accepted.len() + self.fetched.len() {
            let stop = cx.focus_handle().tab_index(0).tab_stop(true);
            self.stops.forget.push(stop);
        }
        let window_size = window.viewport_size();
        let margin = metrics::OVERLAY_WINDOW_MARGIN * 2.;

        let fields = &self.fields;
        let mut rows = Rows {
            window,
            all: Vec::new(),
            focused: None,
        };
        for (name, field) in [
            ("Name", &fields.name),
            ("Endpoint", &fields.endpoint),
            ("Region", &fields.region),
            ("Bucket", &fields.bucket),
            ("Prefix", &fields.prefix),
        ] {
            let stop = field.read(cx).focus_handle(cx);
            rows.add(row(&theme, name, field.clone()), &[&stop]);
        }
        let stop = self.sign_in.read(cx).focus_handle(cx);
        rows.add(row(&theme, "Sign in with", self.sign_in.clone()), &[&stop]);
        match self.kind {
            SignInKind::Profile => {
                let stop = self.profile.read(cx).focus_handle(cx);
                rows.add(row(&theme, "Profile", self.profile.clone()), &[&stop]);
            }
            SignInKind::AccessKey => {
                let stop = fields.key_id.read(cx).focus_handle(cx);
                rows.add(
                    row(&theme, "Access key ID", fields.key_id.clone()),
                    &[&stop],
                );
                let stop = fields.secret.read(cx).focus_handle(cx);
                rows.add(
                    row(&theme, "Secret access key", self.render_secret(cx)),
                    &[&stop, &self.stops.reveal],
                );
            }
            SignInKind::Environment | SignInKind::None => {}
        }
        if let Some(trust) = self.render_trust(cx) {
            rows.add(
                row(&theme, "Certificate", trust),
                &[&self.stops.forget_certificate],
            );
        }
        for (line, stop) in self
            .render_kept(&theme, cx)
            .into_iter()
            .zip(&self.stops.forget)
        {
            rows.add(line, &[stop]);
        }
        let this = cx.weak_entity();
        rows.add(
            div().flex().flex_none().pl(LABEL_WIDTH).child(
                Checkbox::new("s3.pathstyle", "Use path-style addresses", self.path_style)
                    .track_focus(&self.stops.path_style)
                    .on_change(move |on, _, cx| {
                        this.update(cx, |dialog, cx| {
                            dialog.path_style = on;
                            dialog.changed(cx);
                        })
                        .ok();
                    }),
            ),
            &[&self.stops.path_style],
        );
        let Rows {
            all: rows, focused, ..
        } = rows;
        // Who goes through the fields with Tab in a low window sees where that leads.
        if focused != self.focused_row {
            self.focused_row = focused;
            if let Some(row) = focused {
                self.scroll.scroll_to_item(row);
            }
        }
        let outcome = self.render_outcome(&theme, cx);

        let button = |id: &'static str, name: &'static str, stop: &FocusHandle| {
            Button::new(id, name).fill_width().track_focus(stop)
        };
        let buttons = div()
            .flex()
            .flex_none()
            .gap(metrics::SPACE_S)
            .p(metrics::SPACE_XL)
            .child(
                button("dialog.primary", primary, &self.stops.primary)
                    .accent(true)
                    .disabled(busy)
                    .on_press(cx.listener(|dialog, _, window, cx| dialog.confirm(window, cx))),
            )
            .child(
                button("s3.test", "Test connection", &self.stops.test)
                    .disabled(busy)
                    .on_press(cx.listener(|dialog, _, window, cx| dialog.press_test(window, cx))),
            )
            .child(
                button("dialog.cancel", "Cancel", &self.stops.cancel)
                    .on_press(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))),
            );

        div()
            .control("dialog.s3", Role::Dialog, title)
            .key_context(context::DIALOG)
            .on_action(cx.listener(|dialog, _: &ConfirmDialog, window, cx| {
                dialog.confirm(window, cx);
            }))
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(DismissEvent)))
            .flex()
            .flex_col()
            .w(metrics::DIALOG_MAX_WIDTH.min(window_size.width - margin))
            .max_h(window_size.height - margin)
            .rounded(metrics::OVERLAY_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_base)
            .border_1()
            .border_color(colors.surface_stroke_color_default)
            .type_body(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .rounded_t(metrics::OVERLAY_CORNER_RADIUS - metrics::STROKE_WIDTH)
                    .bg(colors.solid_background_fill_color_quarternary)
                    .border_b_1()
                    .border_color(colors.card_stroke_color_default)
                    .child(
                        div()
                            .flex_none()
                            .px(metrics::SPACE_XL)
                            .pt(metrics::SPACE_XL)
                            .pb(metrics::SPACE_M)
                            .type_subtitle(&theme.fonts)
                            .child(title),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .child(
                                div()
                                    .id("s3.fields")
                                    .flex()
                                    .flex_col()
                                    .min_h_0()
                                    .gap(metrics::SPACE_M)
                                    .px(metrics::SPACE_XL)
                                    .pb(if outcome.is_some() {
                                        metrics::SPACE_M
                                    } else {
                                        metrics::SPACE_XL
                                    })
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .children(rows),
                            )
                            .child(Scrollbar::vertical("s3.scroll", &self.scroll)),
                    )
                    // Not among the fields: in a low window it would be below what can be seen, and it is the answer.
                    .when_some(outcome, |content, outcome| {
                        content.child(
                            div()
                                .flex_none()
                                .px(metrics::SPACE_XL)
                                .pb(metrics::SPACE_XL)
                                .child(outcome),
                        )
                    }),
            )
            .child(buttons)
    }
}

/// What tests in other files do with the dialog.
#[cfg(test)]
pub(crate) mod tests_only {
    use super::*;

    pub fn open(form: Form, cx: &mut gpui::VisualTestContext) -> Entity<LocationDialog> {
        cx.update(|window, cx| {
            cx.new(|cx| LocationDialog::new(form, Box::new(|_, _, _| {}), window, cx))
        })
    }

    pub fn press_test(view: &Entity<LocationDialog>, window: &mut Window, cx: &mut App) {
        view.update(cx, |dialog, cx| dialog.press_test(window, cx));
    }

    pub fn press(view: &Entity<LocationDialog>, remedy: Remedy, window: &mut Window, cx: &mut App) {
        view.update(cx, |dialog, cx| dialog.apply(remedy, window, cx));
    }

    /// The sentence and the buttons.
    pub fn outcome(
        view: &Entity<LocationDialog>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<(String, Vec<String>)> {
        view.read_with(cx, |dialog, _| {
            let offer = dialog.offer();
            match dialog.outcome.as_ref()? {
                Outcome::Works { text, .. } => Some((text.to_string(), Vec::new())),
                Outcome::Fails { text, remedies, .. } => {
                    let labels = remedies.iter().map(|r| r.label(offer.as_ref()).to_string());
                    Some((text.to_string(), labels.collect()))
                }
            }
        })
    }

    pub fn connection(view: &Entity<LocationDialog>, cx: &App) -> Connection {
        view.read(cx).form(cx).connection()
    }
}

#[cfg(test)]
mod tests;
