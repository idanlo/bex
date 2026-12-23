//! Preview providers and the preview pipeline. Produces pixels and text, not GPUI elements.
//!
//! Ownership and boundaries: see `docs/architecture.md`, section 3.
//!
//! | Module | Holds |
//! | --- | --- |
//! | [`api`] | The interface every provider is written against: bitmaps, byte sources, requests, content, providers |
//! | [`model`] | What previews are made of besides pixels: lines, blocks, tables, trees, cards |
//! | [`source`] | Byte sources, and `Read + Seek` over one |
//! | [`registry`] | The list of providers |
//! | [`pptx`] | Slides: PPTX decks drawn by Bex itself |
//!
//! Several people work in this crate at once. Each adds modules under their own comment below and in
//! [`registry`], and keeps out of the others' folders.

#![warn(missing_docs)]

pub mod api;
pub mod model;
pub mod registry;
pub mod source;

// --- PDF, DOCX, spreadsheets, CSV, Markdown ---

// --- slides ---
pub mod pptx;

// --- the pipeline, pictures, text, trees, cards ---

pub use api::{
    Bitmap, ByteSource, Cancel, Content, Cost, Fail, FileKind, Identity, Key, PagedDoc, Provider,
    Reach, Request, Tier,
};
