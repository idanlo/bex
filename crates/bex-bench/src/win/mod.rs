//! Everything that talks to Windows.

pub mod console;
pub mod desktop;
pub mod engines;
pub mod explorer;
pub mod facts;
pub mod input;
pub mod process;
pub mod run;
pub mod screen;

/// For trying the kit itself, never for numbers: `BEX_BENCH_PRETEND` can name things that go differently on a Windows that
/// is not at hand. The results say in their first lines that this was so.
///
/// - `old memory`: Windows does not know the private part of the memory (Windows 10 before September 2023).
/// - `keys taken`: another program has Ctrl+C for itself.
/// - `slow list`: the screen counts as quiet after 30 ms, so a list that is put in order later is caught too early.
pub fn pretends(what: &str) -> bool {
    pretended().split(',').any(|one| one.trim() == what)
}

pub fn pretended() -> &'static str {
    static WORDS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    WORDS.get_or_init(|| std::env::var("BEX_BENCH_PRETEND").unwrap_or_default())
}
