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
//! | [`pipeline`] | From a selected item to something to draw: threads, timing, cache |
//! | [`image`], [`html`], [`text`], [`tree`], [`card`] | Providers: pictures, web pages, text and hex, archives and folders, everything else |
//! | [`audio`], [`player`] | Music: tags and covers, and playing it |
//! | [`pdf`] | PDF, page by page |
//! | [`docs`] | Word, spreadsheets, CSV and Markdown |
//! | [`pptx`] | Slides: PPTX decks drawn by Bex itself |
//!
//! Several people work in this crate at once. Each adds modules under their own comment below and in
//! [`registry`], and keeps out of the others' folders.

#![warn(missing_docs)]

pub mod api;
mod columns;
pub mod model;
pub mod registry;
pub mod source;

// --- PDF, DOCX, spreadsheets, CSV, Markdown ---
pub mod docs;
pub mod pdf;

// --- slides ---
pub mod pptx;

// --- the pipeline, pictures, text, trees, cards ---
pub mod audio;
pub mod card;
mod fonts;
pub mod html;
pub mod image;
pub mod pipeline;
pub mod player;
#[cfg(test)]
mod testing;
pub mod text;
pub mod tree;
#[cfg(windows)]
mod win;

pub use api::{
    Bitmap, ByteSource, Cancel, Content, Cost, Fail, FileKind, Identity, Key, PagedDoc, Provider,
    Reach, Request, Tier,
};
