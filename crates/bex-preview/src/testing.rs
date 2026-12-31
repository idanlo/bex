//! Requests for tests.

use std::sync::Arc;

use bex_core::{Location, Time};

use crate::{
    api::{ByteSource, Cancel, FileKind, Identity, Key, Request},
    source::MemSource,
};

/// A request for bytes under a name.
pub fn request(bytes: impl Into<Arc<[u8]>>, name: &str, px: (u16, u16)) -> Request {
    let bytes = bytes.into();
    let kind = FileKind::of(name, &bytes[..bytes.len().min(4096)]);
    request_for(Arc::new(MemSource::new(bytes)), kind, name, px)
}

/// A request for a source.
pub fn request_for(
    source: Arc<dyn ByteSource>,
    kind: FileKind,
    name: &str,
    px: (u16, u16),
) -> Request {
    Request {
        key: Key {
            id: Identity {
                location: Location::Home,
                len: source.len(),
                modified: Time::UNKNOWN,
                version: None,
            },
            part: 0,
            px,
            dark: false,
            cover: 360,
        },
        source,
        kind,
        name: name.into(),
        password: None,
        cancel: Cancel::new(),
    }
}
