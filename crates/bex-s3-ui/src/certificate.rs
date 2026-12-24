//! "Show certificate": what a server has shown that Windows refuses, and the button that trusts it all the same.
//!
//! Trusting is only possible here, in front of the certificate. What is remembered is the value that is drawn: no
//! connection is made in between, in which a server could show another one.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use bex_core::entry::Time;
use bex_platform::Format;
use bex_s3::{CertificateFault, Found, Offer, Origin, ServerCertificate, Step};
use bex_settings::{AcceptedCertificate, ByItself, Connection, Connections, FetchedCertificate};
use bex_ui::{
    ActiveTheme as _, Button, ControlExt as _, IconButton, IconName, TypeExt as _, metrics,
};
use bex_workbench::{Dialog, DialogAnswer, actions::Dismiss, show_dialog};
use gpui::{
    App, AppContext as _, ClipboardItem, ClipboardKind, Context, Div, FocusHandle, IntoElement,
    ParentElement as _, Pixels, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    details,
    explain::{self, Remedy, list},
};

const LABEL_WIDTH: Pixels = px(112.);
/// So many bytes of a fingerprint are in a line: half of it.
const IN_A_LINE: usize = 16;

const WHICH: &str = "The server may have a new one, it may be several machines with a certificate each, or somebody is \
    between this PC and the server. Ask IT which it is before you trust it.";
const MEANING: &str = "Trust it only if it is your company's. If it isn't, somebody between this PC and the server can \
    read and change everything you transfer. Anybody can make a certificate with these names, so ask IT for the \
    SHA-256 fingerprint and compare the two.";
const REMEMBERED: &str = "Bex has remembered this certificate for this location. Nobody has checked it: ask IT for the \
    SHA-256 fingerprint and compare the two. If they differ, somebody between this PC and the server can read and change \
    everything you transfer.";
const REFUSED: &str = "In Settings, Bex is set to refuse certificates that Windows doesn't know, so it can't be trusted \
    here.";
const FILE: &str = "If IT gave you a file with the certificates above this one, up to the authority at the top, choose that \
    file instead. Then every server with a certificate from there is trusted in this location, also after a renewal.";
/// A server chooses what it sends, and the way up is three or four long.
const MOST_STEPS: usize = 6;

/// What can be decided in front of a certificate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Question {
    /// It was refused: whether to trust it.
    Trust,
    /// It was refused, and the settings don't let anybody trust it.
    Nothing,
    /// Bex has remembered it: whether to take that back.
    Distrust,
}

/// What somebody decided in front of a certificate. Nothing, if they only closed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// To trust this one.
    Trust,
    /// Not to trust it any more.
    Distrust,
    /// To trust whoever issued it, from a file.
    ChooseFile,
    /// To ask the server that this names for the certificate that is missing above it. That trusts nobody.
    Fetch(Offer),
}

type Decide = Box<dyn FnOnce(Decision, &mut Window, &mut App)>;

/// What this PC knows about an address that now shows a certificate which is refused.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Known {
    /// Nothing that speaks against it: it's the first one, or one that was seen before.
    Nothing,
    /// Another one was trusted in this location.
    Trusted(AcceptedCertificate),
    /// Another one is trusted for the address in the location with this name.
    TrustedIn(String, AcceptedCertificate),
    /// Windows accepted another one.
    Vouched,
}

/// Looks for another certificate of the same address. Accepting counts for one location only, and so does forgetting,
/// but that the server had another certificate until now is worth knowing in all of them.
pub(crate) fn known(
    shown: &ServerCertificate,
    connection: &Connection,
    saved: &Connections,
) -> Known {
    // The buckets in front of a server are that server.
    let is_there = bex_s3::same_server(&shown.address, connection, saved);
    let here = |one: &&AcceptedCertificate| is_there(&one.address);
    let same = |one: &AcceptedCertificate| one.sha256 == shown.sha256;
    // The location's own list comes from `connection`: it may be open in its dialog, and other there than on the disk.
    if let Some(before) = connection.accepted.iter().rfind(here) {
        return if connection.accepted.iter().filter(here).any(same) {
            Known::Nothing
        } else {
            Known::Trusted(before.clone())
        };
    }
    let others = || saved.connections.iter().filter(|c| c.id != connection.id);
    if others().any(|c| c.accepted.iter().filter(here).any(same)) {
        return Known::Nothing;
    }
    if let Some((name, before)) =
        others().find_map(|c| Some((c.name.clone(), c.accepted.iter().rfind(here)?.clone())))
    {
        return Known::TrustedIn(name, before);
    }
    let vouched = saved.vouched.iter().filter(|one| is_there(&one.address));
    // The same one can be refused later: it is too old by now, or its authority isn't in Windows any more.
    if vouched.clone().next().is_some() && !vouched.clone().any(|one| one.sha256 == shown.sha256) {
        return Known::Vouched;
    }
    Known::Nothing
}

impl Known {
    /// That this is another certificate, and what that can mean. `of` is what the sentence calls the server.
    pub fn warning(&self, of: &str) -> Option<String> {
        let what = match self {
            Self::Nothing => return None,
            Self::Trusted(before) if before.by_itself.is_some() => {
                format!("The certificate of {of} isn't the one that Bex has remembered for it.")
            }
            Self::Trusted(_) => {
                format!("The certificate of {of} isn't the one you trusted before.")
            }
            Self::TrustedIn(name, _) => format!(
                "The certificate of {of} isn't the one that is trusted for this address in the location {name}."
            ),
            Self::Vouched => format!(
                "Until now Windows trusted the certificate of {of}. Now the server shows another one."
            ),
        };
        Some(format!("{what} {WHICH}"))
    }

    fn before(&self) -> Option<&AcceptedCertificate> {
        match self {
            Self::Trusted(before) | Self::TrustedIn(_, before) => Some(before),
            Self::Nothing | Self::Vouched => None,
        }
    }
}

/// Opens the certificate. `said` is the sentence that brought the person here, and `decided` what was decided there before,
/// for "Copy details".
pub(crate) fn show(
    certificate: Arc<ServerCertificate>,
    (question, known): (Question, &Known),
    (said, decided): (String, String),
    format: &dyn Format,
    on_decision: impl FnOnce(Decision, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Certificate of {}", certificate.host());
    let changed = known.warning(certificate.host()).map(Into::into);
    let mut lines = lines(&certificate, Time::now(), format);
    lines.extend(known.before().map(|before| before_line(before, format)));
    let view = cx.new(|_| Details {
        lines,
        changed,
        has_file: question != Question::Distrust,
    });
    let fingerprint = certificate.fingerprint();
    let decide: Rc<RefCell<Option<Decide>>> = Rc::new(RefCell::new(Some(Box::new(on_decision))));
    let decisive = cx.new(|cx| Decisive {
        fingerprint,
        offer: explain::offer(&certificate).filter(|_| question != Question::Distrust),
        meaning: match question {
            Question::Trust => MEANING,
            Question::Nothing => REFUSED,
            Question::Distrust => REMEMBERED,
        },
        fetch: cx.focus_handle().tab_index(0).tab_stop(true),
        decide: decide.clone(),
        copy: cx.focus_handle().tab_index(0).tab_stop(true),
        certificate,
        said,
        decided,
        copied: false,
        copy_details: cx.focus_handle().tab_index(0).tab_stop(true),
    });
    let (primary, secondary) = match question {
        Question::Trust => ("Trust this certificate", "Choose file\u{2026}"),
        Question::Nothing => ("Close", "Choose file\u{2026}"),
        Question::Distrust => ("Close", "Don't trust it"),
    };
    let mut dialog = Dialog::new("s3certificate", title, primary)
        .content(view)
        // Whoever made the certificate decides how much there is to read above.
        .pinned(decisive)
        .wide()
        .secondary(secondary);
    dialog = if question == Question::Trust {
        // Enter alone must not trust anybody.
        dialog
            .cancel_is_main(*known != Known::Nothing)
            .start_on_cancel()
    } else {
        dialog.without_cancel()
    };
    let dialog = dialog.on_answer(move |answer, window, cx| {
        let decision = match (answer, question) {
            (DialogAnswer::Primary, Question::Trust) => Decision::Trust,
            (DialogAnswer::Secondary, Question::Distrust) => Decision::Distrust,
            (DialogAnswer::Secondary, _) => Decision::ChooseFile,
            (DialogAnswer::Primary | DialogAnswer::Cancel, _) => return,
        };
        let decide = decide.take();
        if let Some(decide) = decide {
            decide(decision, window, cx);
        }
    });
    show_dialog(dialog, window, cx);
}

/// The end of the automation id, the name, and what it says.
type Line = (&'static str, &'static str, SharedString);

fn lines(certificate: &ServerCertificate, now: Time, format: &dyn Format) -> Vec<Line> {
    // In quotation marks, because whoever made the certificate says so and not Bex.
    let or_unknown = |text: &str| match text {
        "" => SharedString::from("It doesn't say."),
        text => format!("\u{201C}{text}\u{201D}").into(),
    };
    let mut lines = vec![
        ("address", "Shown by", certificate.address.clone().into()),
        ("subject", "Issued to", or_unknown(&certificate.subject)),
    ];
    if certificate.names != [certificate.subject.clone()] && !certificate.names.is_empty() {
        lines.push(("names", "For", list(&certificate.names).into()));
    }
    lines.push((
        "issuer",
        "Issued by",
        if certificate.self_signed {
            format!("{} (itself)", or_unknown(&certificate.issuer)).into()
        } else {
            or_unknown(&certificate.issuer)
        },
    ));
    if let Some((from, until)) = certificate.valid {
        let text = format!("{} to {}", format.date(from), format.date(until));
        lines.push(("valid", "Valid", text.into()));
    }
    let mut reasons: Vec<String> = certificate
        .faults(now)
        .into_iter()
        .map(|fault| in_words(fault, certificate, format))
        .collect();
    // Nothing in this line is out of the certificate but its dates.
    if let (Some(first), Some(code)) = (reasons.first_mut(), certificate.code) {
        // For whoever looks it up: the words of Windows itself are in the log.
        *first = format!("{first} (0x{code:08X})");
    }
    lines.push(("reason", "Windows' reason", reasons.join(" ").into()));
    let steps = certificate.evidence.steps();
    if steps.len() > 1 {
        lines.push(("chain", "Issued through", way_up(&steps, format).into()));
    }
    lines
}

/// Who vouches for whom, from the server up, and where each certificate came from. What IT has to install is in the last
/// line. In quotation marks like the other names.
fn way_up(steps: &[Step], format: &dyn Format) -> String {
    let line = |step: &Step| {
        let place = match step.found {
            Found::Sent => "sent by the server".into(),
            Found::Chosen => "from the chosen file".into(),
            Found::Store(_) | Found::Windows => "found in Windows".into(),
            Found::Fetched => fetched_from(&step.origin.clone().unwrap_or_default(), format),
            Found::Nowhere => String::from("missing on this PC"),
        };
        match &*step.name {
            "" => format!("One without a name: {place}"),
            name => format!("\u{201C}{name}\u{201D}: {place}"),
        }
    };
    let mut lines: Vec<String> = steps.iter().map(line).collect();
    if lines.len() > MOST_STEPS {
        let last = lines.pop();
        lines.truncate(MOST_STEPS - 2);
        lines.push("\u{2026}".into());
        lines.extend(last);
    }
    lines.join("\n")
}

const BEFORE: &str = "Trusted before";
/// What "Forget" does, before it is pressed.
pub(crate) const FORGET: &str = "This location stops until somebody trusts a certificate again.";

/// The certificate that was trusted until now, for IT to compare.
fn before_line(before: &AcceptedCertificate, format: &dyn Format) -> Line {
    let mut text = broken(&bex_s3::fingerprint(&before.sha256));
    let day = |seconds| format.date(Time::from_unix(seconds, 0));
    let dates: Vec<String> = [
        before
            .valid_until
            .map(|until| format!("valid until {}", day(until))),
        before.accepted_on.map(|on| match before.by_itself {
            None => format!("trusted on {}", day(on)),
            Some(_) => format!("remembered by Bex on {}", day(on)),
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !dates.is_empty() {
        text = format!("{text}\n{}", dates.join(", "));
    }
    ("before", BEFORE, text.into())
}

/// What is wrong with a certificate, as a sentence about "it". Without its names: whoever made it chose them, and these
/// are the words of Bex.
pub(crate) fn in_words(
    fault: CertificateFault,
    certificate: &ServerCertificate,
    format: &dyn Format,
) -> String {
    let (from, until) = certificate.valid.unwrap_or_default();
    match fault {
        CertificateFault::SelfSigned => {
            "The server made it itself (self-signed), so nobody else vouches for it.".into()
        }
        CertificateFault::UnknownAuthority => "This PC doesn't trust whoever issued it.".into(),
        CertificateFault::IssuerMissing => {
            "A certificate above it is missing on this PC, and the server doesn't send it.".into()
        }
        CertificateFault::OtherName => {
            format!("It is for another name, not for {}.", certificate.host())
        }
        CertificateFault::Expired => format!("It expired on {}.", format.date(until)),
        CertificateFault::NotYetValid => format!(
            "It isn't valid before {}. Check the clock of this PC.",
            format.date(from)
        ),
        CertificateFault::Revoked => {
            "Whoever issued it has withdrawn it. Somebody may have stolen its key.".into()
        }
        CertificateFault::Distrusted => "Windows is set to distrust it.".into(),
        CertificateFault::Damaged => "Its signature is wrong: somebody may have changed it.".into(),
        CertificateFault::OtherPurpose => "It isn't made for servers.".into(),
        CertificateFault::Refused => "Windows refuses it.".into(),
    }
}

/// "fetched from pki.company.local on 24 Dec 2026".
fn fetched_from(origin: &Origin, format: &dyn Format) -> String {
    let from = match &*origin.host {
        "" => "the network",
        host => host,
    };
    match origin.on {
        Some(on) => format!(
            "fetched from {from} on {}",
            format.date(Time::from_unix(on, 0))
        ),
        None => format!("fetched from {from}"),
    }
}

/// A certificate that is saved with a location, each with a row and "Forget" in its settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kept {
    /// One of a server, which somebody trusts.
    Accepted(AcceptedCertificate),
    /// One of an issuer, which nobody trusts for being here.
    Fetched(FetchedCertificate),
}

/// Those of a location, each with its number among those of its kind.
pub(crate) fn kept(
    accepted: &[AcceptedCertificate],
    fetched: &[FetchedCertificate],
) -> Vec<(usize, Kept)> {
    let accepted = accepted.iter().cloned().map(Kept::Accepted).enumerate();
    let fetched = fetched.iter().cloned().map(Kept::Fetched).enumerate();
    accepted.chain(fetched).collect()
}

impl Kept {
    /// The automation id of its row. "Forget" has `.forget` behind it.
    pub fn id(&self, index: usize) -> String {
        match self {
            Self::Accepted(_) => format!("s3.accepted:{index}"),
            Self::Fetched(_) => format!("s3.fetched:{index}"),
        }
    }

    /// The name of its row.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Accepted(_) => "Trusted certificate",
            Self::Fetched(_) => "Fetched certificate",
        }
    }

    pub fn in_short(&self, format: &dyn Format) -> String {
        match self {
            Self::Accepted(accepted) => in_short(accepted, format),
            Self::Fetched(fetched) => match &*Origin::of(fetched).name {
                "" => "One without a name".into(),
                name => format!("\u{201C}{name}\u{201D}"),
            },
        }
    }

    /// When and why Bex trusts it by itself, or where and when it was fetched. `None` for one that a person has decided
    /// about.
    pub fn why(&self, format: &dyn Format) -> Option<String> {
        let accepted = match self {
            Self::Accepted(accepted) => accepted,
            Self::Fetched(fetched) => {
                let from = fetched_from(&Origin::of(fetched), format);
                return Some(from.replacen("fetched from", "Fetched by Bex from", 1));
            }
        };
        let why = match (accepted.by_itself?, ServerCertificate::of(accepted)) {
            (ByItself::Renewed, _) => "a new one from the same authority".into(),
            (ByItself::First, Some(certificate)) => explain::reasons(&certificate),
            (ByItself::First, None) => "Windows refuses it".into(),
        };
        let on = accepted.accepted_on.map_or_else(String::new, |on| {
            format!(" on {}", format.date(Time::from_unix(on, 0)))
        });
        Some(format!("Remembered by Bex{on}: {why}"))
    }

    pub fn in_full(&self, format: &dyn Format) -> String {
        match self {
            Self::Accepted(accepted) => in_full(accepted, format),
            Self::Fetched(fetched) => {
                let origin = Origin::of(fetched);
                let from = fetched_from(&origin, format);
                format!(
                    "Bex {from}{why}. It helps Windows to check the server, and nobody is trusted because of it. Address: {}. SHA-256 {}",
                    origin.from,
                    bex_s3::fingerprint(&origin.sha256),
                    why = if fetched.by_itself {
                        " by itself"
                    } else {
                        ", because somebody asked for it"
                    }
                )
            }
        }
    }
}

/// How a trusted certificate is called in the location's settings: whose it is, and enough of the fingerprint to tell it
/// from another.
fn in_short(accepted: &AcceptedCertificate, format: &dyn Format) -> String {
    let address = accepted.address.trim_start_matches("https://");
    let address = address.strip_suffix(":443").unwrap_or(address);
    let print = bex_s3::fingerprint(accepted.sha256.get(..16).unwrap_or(&accepted.sha256));
    let until = accepted.valid_until.map_or_else(String::new, |until| {
        format!(", valid until {}", format.date(Time::from_unix(until, 0)))
    });
    format!("{address}: {print}\u{2026}{until}")
}

/// The same with everything that is known, for a tooltip or a screen reader.
fn in_full(accepted: &AcceptedCertificate, format: &dyn Format) -> String {
    let on = accepted.accepted_on.map_or_else(String::new, |on| {
        format!(" on {}", format.date(Time::from_unix(on, 0)))
    });
    let how = match accepted.by_itself {
        None => "Trusted",
        Some(_) => "Remembered by Bex",
    };
    format!(
        "{how}{on} for {}. Issued to {} by {}. SHA-256 {}",
        accepted.address,
        accepted.issued_to,
        accepted.issued_by,
        bex_s3::fingerprint(&accepted.sha256)
    )
}

/// What the certificate says, and what speaks against it.
struct Details {
    lines: Vec<Line>,
    /// That it is another one than before.
    changed: Option<SharedString>,
    /// Whether a file from IT can be chosen here.
    has_file: bool,
}

/// What a person has to see to decide: the fingerprint, and what trusting means. Always in sight, above the buttons.
struct Decisive {
    fingerprint: String,
    copy: FocusHandle,
    certificate: Arc<ServerCertificate>,
    /// The sentence that brought the person here.
    said: String,
    decided: String,
    copied: bool,
    copy_details: FocusHandle,
    /// Whom Bex could ask for the certificate that is missing above this one.
    offer: Option<Offer>,
    fetch: FocusHandle,
    /// What trusting means.
    meaning: &'static str,
    decide: Rc<RefCell<Option<Decide>>>,
}

impl Decisive {
    /// Closes the certificate, and asks the server whose name is on the button.
    fn press_fetch(&mut self, offer: Offer, window: &mut Window, cx: &mut Context<Self>) {
        let decide = self.decide.take();
        window.dispatch_action(Box::new(Dismiss), cx);
        window.defer(cx, move |window, cx| {
            if let Some(decide) = decide {
                decide(Decision::Fetch(offer), window, cx);
            }
        });
    }
}

/// In two lines, broken between bytes.
fn broken(fingerprint: &str) -> String {
    let bytes: Vec<&str> = fingerprint.split(':').collect();
    let lines: Vec<String> = bytes.chunks(IN_A_LINE).map(|line| line.join(":")).collect();
    lines.join("\n")
}

fn label(name: &'static str, cx: &App) -> Div {
    div()
        .flex_none()
        .w(LABEL_WIDTH)
        .text_color(cx.theme().colors.text_fill_color_secondary)
        .child(name)
}

impl Render for Details {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let rows = self.lines.iter().map(|(id, label, value)| {
            // The names are short already. This is for a font that makes them long.
            let is_theirs = matches!(*id, "subject" | "names" | "issuer");
            let value = div()
                .control(format!("s3.certificate.{id}"), Role::Label, value.clone())
                .aria_description(*label)
                .flex_1()
                .min_w_0()
                .when(is_theirs, |view| view.line_clamp(2))
                .map(|view| {
                    if *id != "before" {
                        return view.child(value.clone());
                    }
                    // Its last line are dates.
                    let (print, dates) = match value.rsplit_once('\n') {
                        Some((print, dates)) if !dates.contains(':') => (print, Some(dates)),
                        _ => (&**value, None),
                    };
                    view.child(
                        div()
                            .type_terminal(&theme.fonts)
                            .child(SharedString::from(print.to_owned())),
                    )
                    .children(dates.map(|dates| SharedString::from(dates.to_owned())))
                });
            div()
                .flex()
                .gap(metrics::SPACE_M)
                .child(self::label(label, cx))
                .child(value)
        });
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .type_body(&theme.fonts)
            .children(self.changed.clone().map(|changed| {
                div()
                    .control("s3.certificate.changed", Role::Alert, changed.clone())
                    .px(metrics::SPACE_M)
                    .py(metrics::SPACE_S)
                    .rounded(metrics::CONTROL_CORNER_RADIUS)
                    .bg(colors.system_fill_color_critical_background)
                    .child(changed)
            }))
            .children(rows)
            .when(self.has_file, |view| {
                view.child(
                    div()
                        .control("s3.certificate.file", Role::Label, FILE)
                        .pt(metrics::SPACE_S)
                        .text_color(colors.text_fill_color_secondary)
                        .child(FILE),
                )
            })
    }
}

impl Render for Decisive {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let fingerprint = SharedString::from(self.fingerprint.clone());
        let copied = fingerprint.clone();
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .type_body(&theme.fonts)
            .child(
                div()
                    .flex()
                    .gap(metrics::SPACE_M)
                    .child(label("SHA-256", cx))
                    .child(
                        div()
                            .control("s3.certificate.sha256", Role::Label, fingerprint.clone())
                            .aria_description("SHA-256")
                            .flex_1()
                            .min_w_0()
                            .type_terminal(&theme.fonts)
                            .child(broken(&fingerprint)),
                    )
                    .child(
                        IconButton::new("s3.certificate.copy", IconName::Copy, "Copy fingerprint")
                            .track_focus(&self.copy)
                            .on_press(move |_, _, cx| {
                                let text = ClipboardItem::new_string(copied.to_string());
                                cx.write_clipboard(ClipboardKind::Standard, text);
                            }),
                    ),
            )
            .child(
                div()
                    .control("s3.certificate.meaning", Role::Label, self.meaning)
                    .child(self.meaning),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(metrics::SPACE_S)
                    .children(self.offer.clone().map(|offer| {
                        let label = Remedy::FetchCertificate.label(Some(&offer));
                        Button::new("s3.certificate.fetch", label)
                            .track_focus(&self.fetch)
                            .on_press(cx.listener(move |this, _, window, cx| {
                                this.press_fetch(offer.clone(), window, cx);
                            }))
                    }))
                    .child(
                        Button::new(
                            "s3.certificate.details",
                            if self.copied {
                                "Details copied"
                            } else {
                                "Copy details"
                            },
                        )
                        .track_focus(&self.copy_details)
                        .on_press(cx.listener(|this, _, _, cx| {
                            let shown = &this.certificate;
                            let evidence = Some(shown.evidence.clone());
                            let (said, decided) = (this.said.clone(), this.decided.clone());
                            details::copy(evidence, shown.address.clone(), said, decided, cx);
                            this.copied = true;
                            cx.notify();
                        })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use bex_ui::{Theme, ThemeChoice};
    use bex_workbench::{WindowRequest, open_window};
    use gpui::{TestAppContext, VisualTestContext, size};

    use super::*;

    /// Whoever makes a certificate decides how much it says. What a person needs to decide is still in sight, also in a
    /// low window.
    #[gpui::test]
    async fn nothing_pushes_the_fingerprint_out_of_sight(cx: &mut TestAppContext) {
        let opening = cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            bex_workbench::init(cx);
            open_window(WindowRequest::default(), cx)
        });
        let window = opening.await.expect("the window opens");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(size(px(760.), px(460.)));
        let wide = "\u{5DE}".repeat(64);
        let shown = ServerCertificate {
            address: "https://nas:9000".into(),
            sha256: "ab".repeat(32),
            problem: bex_s3::Problem::CertificateUntrusted,
            code: Some(0x800B_0109),
            subject: wide.clone(),
            issuer: wide.clone(),
            self_signed: false,
            names: vec!["a".repeat(253); 200],
            valid: Some((Time::from_unix(0, 0), Time::from_unix(1, 0))),
            evidence: Arc::default(),
        };
        let before = AcceptedCertificate {
            sha256: "cd".repeat(32),
            valid_until: Some(1_900_000_000),
            accepted_on: Some(1_800_000_000),
            ..shown.accept()
        };
        let known = Known::TrustedIn("Reports".into(), before);
        let format = bex_platform::Services::fallback().format;
        cx.update(|window, cx| {
            window.activate_window();
            let said = ("It isn't trusted.".into(), String::new());
            show(
                Arc::new(shown),
                (Question::Trust, &known),
                said,
                &*format,
                |_, _, _| {},
                window,
                cx,
            );
        });
        for _ in 0..150 {
            cx.run_until_parked();
            if !cx.platform_window().simulate_scheduled_frame() {
                break;
            }
        }
        let mut at = |id: &'static str| cx.debug_bounds(id).expect(id);
        let (print, meaning) = (at("s3.certificate.sha256"), at("s3.certificate.meaning"));
        let button = at("dialog.primary");
        // It does have to scroll, or this shows nothing.
        assert!(at("s3.certificate.file").bottom() > print.top());
        assert!(print.top() > px(0.) && print.bottom() <= meaning.top());
        assert!(meaning.bottom() <= button.top() && button.bottom() < px(460.));
        // The warning is where the reading starts.
        assert!(at("s3.certificate.changed").bottom() < print.top());
    }

    #[test]
    fn a_fingerprint_is_broken_between_bytes() {
        let print = bex_s3::fingerprint(&"0123456789abcdef".repeat(4));
        let text = broken(&print);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|line| line.len() == 47), "{text}");
        assert_eq!(text.replace('\n', ":"), print);
    }

    #[test]
    fn a_trusted_certificate_in_the_settings() {
        let format = bex_platform::Services::fallback().format;
        let accepted = AcceptedCertificate {
            address: "https://nas.local:443".into(),
            sha256: "0123456789abcdef".repeat(4),
            issued_to: "nas.local".into(),
            issued_by: "Example Corp".into(),
            ..AcceptedCertificate::default()
        };
        assert_eq!(
            in_short(&accepted, &*format),
            "nas.local: 01:23:45:67:89:AB:CD:EF\u{2026}"
        );
        assert!(in_full(&accepted, &*format).contains("Issued to nas.local by Example Corp."));
    }
}
