//! Facts about files that have nothing to draw: programs, shortcuts, fonts, video and music, and everything unknown.

mod font;
mod link;
mod media;
mod program;

use crate::{
    api::{Content, Cost, Fact, Fail, FileKind, Provider, Reach, Request, Tier},
    audio::SoundInfo,
    model::{CardAction, CardReason, InfoCard},
    source::from_internet,
};

/// Whatever no other provider wants. Always has an answer, so it comes last.
pub struct Cards;

/// Facts with a value, in order.
#[derive(Default)]
struct Facts(Vec<Fact>);

impl Facts {
    fn add(&mut self, label: &str, value: Option<impl AsRef<str>>) {
        if let Some(value) = value {
            let value = value.as_ref().trim();
            if !value.is_empty() {
                self.0.push((label.into(), value.into()));
            }
        }
    }
}

impl Provider for Cards {
    fn name(&self) -> &'static str {
        "card"
    }

    fn handles(&self, _: FileKind) -> bool {
        true
    }

    fn cost(&self, tier: Tier, req: &Request) -> Option<Cost> {
        use FileKind::*;
        (tier == Tier::Full).then_some(match req.kind {
            Font if req.source.reach() != Reach::Local && req.source.len() > 1 << 20 => Cost::Heavy,
            Font => Cost::Slow,
            Video | Audio => Cost::Slow,
            Program | Shortcut | InternetShortcut => Cost::Fast,
            _ => Cost::Instant,
        })
    }

    fn load(&self, _: Tier, req: &Request, emit: &mut dyn FnMut(Content)) -> Result<(), Fail> {
        use FileKind::*;
        let facts = match req.kind {
            Program => program::facts(&*req.source, &req.cancel).map(Some),
            Shortcut => link::shortcut(&*req.source, &req.cancel).map(Some),
            InternetShortcut => link::internet(&*req.source, &req.cancel).map(Some),
            Video | Audio => media::facts(req).map(Some),
            Font => match font::card(req) {
                Ok(card) => {
                    emit(Content::Card(card));
                    return Ok(());
                }
                Err(e) => Err(e),
            },
            _ => Ok(None),
        };
        let mut card = match facts {
            Ok(Some(facts)) => InfoCard {
                facts: facts.0,
                ..InfoCard::default()
            },
            Ok(None) => InfoCard {
                reason: Some(if has_no_preview(req.kind) {
                    CardReason::NoPreview
                } else {
                    CardReason::Damaged
                }),
                ..InfoCard::default()
            },
            // Under a program's name, but not one.
            Err(Fail::Damaged | Fail::Unsupported) => InfoCard {
                reason: Some(CardReason::Damaged),
                ..InfoCard::default()
            },
            Err(e) => return Err(e),
        };
        if req.kind == LegacyOffice && req.source.local_path().is_some_and(|p| !from_internet(p)) {
            card.actions.push(CardAction::UseWindowsPreview);
        }
        if card.reason.is_some() {
            // RTF is text, if not pretty.
            if req.kind == Unknown || req.name.to_ascii_lowercase().ends_with(".rtf") {
                card.actions.push(CardAction::ShowAsText);
            }
            card.actions.push(CardAction::ShowAsHex);
        }
        emit(Content::Card(card));
        Ok(())
    }
}

/// What Windows knows about a sound that isn't an MP3.
pub(crate) fn sound(req: &Request, mime: &'static str) -> Result<SoundInfo, Fail> {
    media::sound(req, mime)
}

/// Kinds that nobody here shows. A file of any other kind only comes this far if it isn't what its name says.
fn has_no_preview(kind: FileKind) -> bool {
    use FileKind::*;
    matches!(
        kind,
        Unknown | LegacyOffice | Metafile | Rar | Iso | Cabinet | AsText | AsHex
    )
}

/// Little-endian numbers and text at fixed places, with nothing assumed about how long the bytes are.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn from(self, at: usize) -> Option<Self> {
        self.0.get(at..).map(Bytes)
    }

    fn part(self, at: usize, len: usize) -> Option<Self> {
        self.0.get(at..at.checked_add(len)?).map(Bytes)
    }

    fn u16(self, at: usize) -> Option<u16> {
        let bytes = self.0.get(at..at.checked_add(2)?)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(self, at: usize) -> Option<u32> {
        let bytes = self.0.get(at..at.checked_add(4)?)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// UTF-16 up to a zero, and how many bytes that took with the zero.
    fn wide(self, at: usize) -> Option<(String, usize)> {
        let units = self.0.get(at..)?.as_chunks::<2>().0;
        let units: Vec<u16> = units
            .iter()
            .map(|unit| u16::from_le_bytes(*unit))
            .take_while(|unit| *unit != 0)
            .collect();
        Some((String::from_utf16_lossy(&units), units.len() * 2 + 2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::request;

    fn card(kind: Option<FileKind>, bytes: &[u8], name: &str) -> InfoCard {
        let mut req = request(bytes, name, (300, 300));
        req.kind = kind.unwrap_or(req.kind);
        let mut got = None;
        Cards
            .load(Tier::Full, &req, &mut |content| got = Some(content))
            .unwrap();
        match got {
            Some(Content::Card(card)) => card,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn there_is_always_an_answer() {
        let nonsense: Vec<u8> = (0..3000u32).map(|i| ((i * 7919) >> 5) as u8).collect();
        for name in [
            "a.bak", "a.exe", "a.lnk", "a.url", "a.ttf", "a.mp4", "a.rar", "a.doc", "a.emf",
        ] {
            for bytes in [&nonsense[..], b"", b"MZ", &nonsense[..100]] {
                let kind = FileKind::from_name(name);
                let card = card(Some(kind), bytes, name);
                assert!(card.facts.is_empty(), "{name} {card:?}");
            }
        }
        let card = card(None, &nonsense, "a.bak");
        assert_eq!(card.reason, Some(CardReason::NoPreview));
        assert_eq!(
            card.actions,
            [CardAction::ShowAsText, CardAction::ShowAsHex]
        );
    }

    #[test]
    fn what_could_have_been_shown_is_damaged() {
        let nonsense = [0x5Au8; 900];
        for (kind, reason) in [
            (FileKind::Jpeg, CardReason::Damaged),
            (FileKind::Pdf, CardReason::Damaged),
            (FileKind::Docx, CardReason::Damaged),
            (FileKind::Zip, CardReason::Damaged),
            (FileKind::Rar, CardReason::NoPreview),
            (FileKind::LegacyOffice, CardReason::NoPreview),
        ] {
            let card = card(Some(kind), &nonsense, "a.bin");
            assert_eq!(card.reason, Some(reason), "{kind:?}");
        }
    }
}
