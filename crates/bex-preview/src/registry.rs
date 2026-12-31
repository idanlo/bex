//! The list of providers.
//!
//! Three people add to this file at the same time, so each has a marked place: put your lines under your own comment
//! and leave the others alone, and merges stay clean.

use std::sync::Arc;

use crate::{
    api::{FileKind, Provider},
    audio, card, html, image, text, tree,
};

/// Every provider, in the order they are tried: the first that [`handles`](Provider::handles) a kind and does not
/// answer `Unsupported` wins. Cheap; providers hold no state worth sharing.
#[allow(clippy::vec_init_then_push)] // everybody has lines of their own
pub fn providers() -> Vec<Arc<dyn Provider>> {
    let mut all: Vec<Arc<dyn Provider>> = Vec::new();

    // --- PDF, DOCX, spreadsheets, CSV, Markdown (src/pdf, src/docs) ---
    all.push(Arc::new(crate::pdf::PdfProvider));
    all.push(Arc::new(crate::docs::docx::DocxProvider));
    all.push(Arc::new(crate::docs::sheet::SheetProvider));
    all.push(Arc::new(crate::docs::csv::CsvProvider));
    all.push(Arc::new(crate::docs::markdown::MarkdownProvider));
    all.push(Arc::new(crate::docs::rtf::RtfProvider));

    // --- slides (src/pptx) ---
    all.push(Arc::new(crate::pptx::PptxProvider));

    // --- pictures, text, trees, cards (the pipeline's owner). Cards last: they take whatever is left. ---
    all.push(Arc::new(image::Pictures));
    all.push(Arc::new(image::Vectors::default()));
    all.push(Arc::new(html::WebPages));
    all.push(Arc::new(tree::Archives));
    all.push(Arc::new(tree::Folders));
    all.push(Arc::new(text::Texts));
    all.push(Arc::new(audio::Sounds));
    all.push(Arc::new(card::Cards));

    all
}

/// The providers that want `kind`, in order.
pub fn providers_for(kind: FileKind) -> Vec<Arc<dyn Provider>> {
    providers()
        .into_iter()
        .filter(|provider| provider.handles(kind))
        .collect()
}
