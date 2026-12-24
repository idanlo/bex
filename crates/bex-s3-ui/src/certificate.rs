//! "Show certificate": what a server has shown that Windows refuses, and the button that trusts it all the same.
//!
//! Trusting is only possible here, in front of the certificate. What is remembered is the value that is drawn: no
//! connection is made in between, in which a server could show another one.

use std::sync::Arc;

use bex_core::entry::Time;
use bex_platform::Format;
use bex_s3::{CertificateFault, ServerCertificate};
use bex_settings::AcceptedCertificate;
use bex_ui::{ActiveTheme as _, ControlExt as _, IconButton, IconName, TypeExt as _, metrics};
use bex_workbench::{Dialog, DialogAnswer, show_dialog};
use gpui::{
    App, AppContext as _, ClipboardItem, ClipboardKind, Context, Div, FocusHandle, IntoElement,
    ParentElement as _, Pixels, Render, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};

use crate::explain::list;

const LABEL_WIDTH: Pixels = px(112.);
/// So many bytes of a fingerprint are in a line: half of it.
const IN_A_LINE: usize = 16;

const CHANGED: &str = "This isn't the certificate you trusted before. The server may have a new one, or somebody is \
    between this PC and the server. Ask IT which it is before you trust it.";
const MEANING: &str = "Trust it only if it is your company's. If it isn't, somebody between this PC and the server can \
    read and change everything you transfer. When unsure, ask IT for the SHA-256 fingerprint and compare the two.";
const FILE: &str = "If IT gave you the certificate of whoever issued it, choose that file instead. Then every server with \
    a certificate from there is trusted in this location, also after a renewal.";

/// What somebody decided in front of a certificate. Nothing, if they only closed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// To trust this one.
    Trust,
    /// To trust whoever issued it, from a file.
    ChooseFile,
}

/// Opens the certificate. `before` is what was accepted in this location until now.
pub(crate) fn show(
    certificate: Arc<ServerCertificate>,
    before: &[AcceptedCertificate],
    format: &dyn Format,
    on_decision: impl FnOnce(Decision, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Certificate of {}", certificate.host());
    let changed = has_changed(&certificate, before);
    let lines = lines(&certificate, Time::now(), format);
    let fingerprint = certificate.fingerprint();
    let view = cx.new(|cx| Details {
        lines,
        changed,
        fingerprint,
        copy: cx.focus_handle().tab_index(0).tab_stop(true),
    });
    let dialog = Dialog::new("s3certificate", title, "Trust this certificate")
        .content(view)
        .wide()
        .secondary("Choose file\u{2026}")
        // Enter alone must not trust anybody.
        .start_on_cancel()
        .on_answer(move |answer, window, cx| match answer {
            DialogAnswer::Primary => on_decision(Decision::Trust, window, cx),
            DialogAnswer::Secondary => on_decision(Decision::ChooseFile, window, cx),
            DialogAnswer::Cancel => {}
        });
    show_dialog(dialog, window, cx);
}

/// Whether another certificate was accepted for this address before.
pub(crate) fn has_changed(certificate: &ServerCertificate, before: &[AcceptedCertificate]) -> bool {
    before
        .iter()
        .any(|one| one.address == certificate.address && one.sha256 != certificate.sha256)
}

/// The end of the automation id, the name, and what it says.
type Line = (&'static str, &'static str, SharedString);

fn lines(certificate: &ServerCertificate, now: Time, format: &dyn Format) -> Vec<Line> {
    let or_unknown = |text: &str| match text {
        "" => SharedString::from("It doesn't say."),
        text => text.to_owned().into(),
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
    if let (Some(first), Some(code)) = (reasons.first_mut(), certificate.code) {
        // For whoever looks it up: the words of Windows itself are in the log.
        *first = format!("{first} (0x{code:08X})");
    }
    lines.push(("reason", "Windows' reason", reasons.join(" ").into()));
    lines
}

/// What is wrong with a certificate, as a sentence about "it".
pub(crate) fn in_words(
    fault: CertificateFault,
    certificate: &ServerCertificate,
    format: &dyn Format,
) -> String {
    let issuer = match certificate.issuer.as_str() {
        "" => "Whoever issued it".to_owned(),
        issuer => format!("\u{201C}{issuer}\u{201D}"),
    };
    let (from, until) = certificate.valid.unwrap_or_default();
    match fault {
        CertificateFault::SelfSigned => {
            "The server made it itself (self-signed), so nobody else vouches for it.".into()
        }
        CertificateFault::UnknownAuthority => {
            format!("It was issued by {issuer}, which this PC doesn't trust.")
        }
        CertificateFault::IssuerMissing => format!(
            "It was issued by {issuer}, and neither the server nor Windows has the certificate of that issuer."
        ),
        CertificateFault::OtherName => format!(
            "It is for {}, not for {}.",
            list(&certificate.names),
            certificate.host()
        ),
        CertificateFault::Expired => format!("It expired on {}.", format.date(until)),
        CertificateFault::NotYetValid => format!(
            "It isn't valid before {}. Check the clock of this PC.",
            format.date(from)
        ),
        CertificateFault::Revoked => {
            format!("{issuer} has withdrawn it. Somebody may have stolen its key.")
        }
        CertificateFault::Distrusted => "Windows is set to distrust it.".into(),
        CertificateFault::Damaged => "Its signature is wrong: somebody may have changed it.".into(),
        CertificateFault::OtherPurpose => "It isn't made for servers.".into(),
        CertificateFault::Refused => "Windows refuses it.".into(),
    }
}

/// How a trusted certificate is called in the location's settings: whose it is, and enough of the fingerprint to tell it
/// from another.
pub(crate) fn in_short(accepted: &AcceptedCertificate, format: &dyn Format) -> String {
    let address = accepted.address.trim_start_matches("https://");
    let address = address.strip_suffix(":443").unwrap_or(address);
    let print = bex_s3::fingerprint(accepted.sha256.get(..16).unwrap_or(&accepted.sha256));
    let until = accepted.valid_until.map_or_else(String::new, |until| {
        format!(", valid until {}", format.date(Time::from_unix(until, 0)))
    });
    format!("{address}: {print}\u{2026}{until}")
}

/// The same with everything that is known, for a tooltip or a screen reader.
pub(crate) fn in_full(accepted: &AcceptedCertificate, format: &dyn Format) -> String {
    let on = accepted.accepted_on.map_or_else(String::new, |on| {
        format!(" on {}", format.date(Time::from_unix(on, 0)))
    });
    format!(
        "Trusted{on} for {}. Issued to {} by {}. SHA-256 {}",
        accepted.address,
        accepted.issued_to,
        accepted.issued_by,
        bex_s3::fingerprint(&accepted.sha256)
    )
}

struct Details {
    lines: Vec<Line>,
    changed: bool,
    fingerprint: String,
    copy: FocusHandle,
}

/// In two lines, broken between bytes.
fn broken(fingerprint: &str) -> String {
    let bytes: Vec<&str> = fingerprint.split(':').collect();
    let lines: Vec<String> = bytes.chunks(IN_A_LINE).map(|line| line.join(":")).collect();
    lines.join("\n")
}

impl Render for Details {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let name = |name: &'static str| -> Div {
            div()
                .flex_none()
                .w(LABEL_WIDTH)
                .text_color(colors.text_fill_color_secondary)
                .child(name)
        };
        let rows = self.lines.iter().map(|(id, label, value)| {
            div().flex().gap(metrics::SPACE_M).child(name(label)).child(
                div()
                    .control(format!("s3.certificate.{id}"), Role::Label, value.clone())
                    .aria_description(*label)
                    .flex_1()
                    .min_w_0()
                    .child(value.clone()),
            )
        });
        let fingerprint = SharedString::from(self.fingerprint.clone());
        let copied = fingerprint.clone();
        div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_S)
            .type_body(&theme.fonts)
            .when(self.changed, |view| {
                view.child(
                    div()
                        .control("s3.certificate.changed", Role::Alert, CHANGED)
                        .px(metrics::SPACE_M)
                        .py(metrics::SPACE_S)
                        .rounded(metrics::CONTROL_CORNER_RADIUS)
                        .bg(colors.system_fill_color_critical_background)
                        .child(CHANGED),
                )
            })
            .children(rows)
            .child(
                div()
                    .flex()
                    .gap(metrics::SPACE_M)
                    .child(name("SHA-256"))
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
                    .control("s3.certificate.meaning", Role::Label, MEANING)
                    .pt(metrics::SPACE_S)
                    .child(MEANING),
            )
            .child(
                div()
                    .control("s3.certificate.file", Role::Label, FILE)
                    .text_color(colors.text_fill_color_secondary)
                    .child(FILE),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
