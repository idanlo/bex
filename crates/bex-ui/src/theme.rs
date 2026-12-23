//! The theme: which mode is shown, its colours, the fonts, and what Windows says about both.

use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Global, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, TextRenderingMode, Window, WindowAppearance,
};

use crate::{AccentRamp, Colors, Fonts};

/// Light or dark, as drawn right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    /// Dark text on light surfaces.
    Light,
    /// Light text on dark surfaces.
    Dark,
}

impl From<WindowAppearance> for ThemeMode {
    fn from(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
        }
    }
}

/// What the person asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeChoice {
    /// Follow Windows, and change with it.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl ThemeChoice {
    /// Reads `light` or `dark`; anything else follows the system. This is what `BEX_THEME` holds.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

/// What Windows says about colours and motion. Reading it can block, so it is read on another thread and
/// handed to [`Theme::set_system`]; until then the defaults are in use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SystemLook {
    /// The person's accent colour.
    pub accent: AccentRamp,
    /// "Animation effects" is off in Windows. Everything that would move happens at once.
    pub reduced_motion: bool,
    /// "Transparency effects" is on. Without it, Windows draws no Mica and Bex paints a solid backdrop.
    pub transparency: bool,
}

impl Default for SystemLook {
    fn default() -> Self {
        Self {
            accent: AccentRamp::default(),
            reduced_motion: false,
            transparency: true,
        }
    }
}

/// The theme in use. Get it with [`ActiveTheme::theme`].
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Light or dark.
    pub mode: ThemeMode,
    /// Every colour, resolved for `mode` and the accent.
    pub colors: Colors,
    /// The fonts, resolved against what is installed.
    pub fonts: Fonts,
    /// What the person asked for.
    pub choice: ThemeChoice,
    /// What Windows says.
    pub system: SystemLook,
}

/// The cell lets [`ThemeScope`] swap the theme for part of a frame without telling the observers of the global.
struct ActiveThemeGlobal(RefCell<Rc<Theme>>);
impl Global for ActiveThemeGlobal {}

impl Theme {
    /// Sets the theme up. Call it once at the start, before the first window opens.
    pub fn init(choice: ThemeChoice, cx: &mut App) {
        // Windows 11 draws its own text in greys. Colour fringes would also be wrong on top of Mica, which GPUI
        // cannot see while it blends the letters.
        cx.set_text_rendering_mode(TextRenderingMode::Grayscale);
        let system = SystemLook::default();
        let fonts = Fonts::resolve(cx);
        apply_choice(choice, cx);
        let mode = mode_for(choice, cx);
        let theme = Rc::new(Theme {
            mode,
            colors: Colors::new(mode, &system.accent),
            fonts,
            choice,
            system,
        });
        cx.set_global(ActiveThemeGlobal(RefCell::new(theme)));
    }

    /// Changes between following Windows, light, and dark. Every window is drawn again.
    pub fn set_choice(choice: ThemeChoice, cx: &mut App) {
        apply_choice(choice, cx);
        Self::update(cx, |theme| theme.choice = choice);
    }

    /// Takes over a new accent colour, animation or transparency setting from Windows.
    pub fn set_system(system: SystemLook, cx: &mut App) {
        if cx.reduce_motion() != system.reduced_motion {
            cx.set_reduce_motion(system.reduced_motion);
        }
        Self::update(cx, |theme| theme.system = system);
    }

    /// Looks again whether Windows is light or dark. Windows call this when they are told it changed.
    pub fn appearance_changed(cx: &mut App) {
        Self::update(cx, |_| {});
    }

    fn update(cx: &mut App, change: impl FnOnce(&mut Theme)) {
        let current = cx.theme();
        let mut theme = (*current).clone();
        change(&mut theme);
        theme.mode = mode_for(theme.choice, cx);
        theme.colors = Colors::new(theme.mode, &theme.system.accent);
        if theme != *current {
            cx.set_global(ActiveThemeGlobal(RefCell::new(Rc::new(theme))));
            // Colours are read while drawing, so no view knows that it is out of date.
            cx.refresh_windows();
        }
    }
}

/// Makes Windows draw the frame, the resize border and Mica in the same mode as Bex.
fn apply_choice(choice: ThemeChoice, cx: &App) {
    cx.set_window_appearance(match choice {
        ThemeChoice::System => None,
        ThemeChoice::Light => Some(WindowAppearance::Light),
        ThemeChoice::Dark => Some(WindowAppearance::Dark),
    });
}

fn mode_for(choice: ThemeChoice, cx: &App) -> ThemeMode {
    match choice {
        ThemeChoice::System => cx.window_appearance().into(),
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark => ThemeMode::Dark,
    }
}

/// `cx.theme()` on every GPUI context.
pub trait ActiveTheme {
    /// The theme in use. It is a cheap shared pointer, so it does not keep `cx` borrowed.
    ///
    /// # Panics
    ///
    /// When [`Theme::init`] was not called, which is a mistake in the start-up code.
    fn theme(&self) -> Rc<Theme>;
}

impl ActiveTheme for App {
    fn theme(&self) -> Rc<Theme> {
        self.global::<ActiveThemeGlobal>().0.borrow().clone()
    }
}

/// Draws its child in one mode, whatever the window uses.
///
/// The gallery shows light and dark side by side with it. It only covers controls that read the theme while they
/// are laid out, which is every [`gpui::RenderOnce`] control; a cached view inside it keeps the window's theme.
pub struct ThemeScope {
    mode: ThemeMode,
    child: AnyElement,
}

impl ThemeScope {
    /// Draws `child` in `mode`.
    pub fn new(mode: ThemeMode, child: impl IntoElement) -> Self {
        Self {
            mode,
            child: child.into_any_element(),
        }
    }

    fn scoped<R>(&mut self, cx: &mut App, draw: impl FnOnce(&mut AnyElement, &mut App) -> R) -> R {
        let outer = cx.theme();
        let mut inner = (*outer).clone();
        inner.mode = self.mode;
        inner.colors = Colors::new(self.mode, &inner.system.accent);
        cx.global::<ActiveThemeGlobal>().0.replace(Rc::new(inner));
        let result = draw(&mut self.child, cx);
        cx.global::<ActiveThemeGlobal>().0.replace(outer);
        result
    }
}

impl Element for ThemeScope {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = self.scoped(cx, |child, cx| child.request_layout(window, cx));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.scoped(cx, |child, cx| {
            child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.scoped(cx, |child, cx| child.paint(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn the_test_override_reads_light_and_dark() {
        assert_eq!(ThemeChoice::parse("Dark "), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::parse("light"), ThemeChoice::Light);
        assert_eq!(ThemeChoice::parse(""), ThemeChoice::System);
        assert_eq!(ThemeChoice::parse("blue"), ThemeChoice::System);
    }

    #[gpui::test]
    fn a_choice_wins_over_the_system(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            assert_eq!(cx.theme().mode, ThemeMode::Dark);
            Theme::set_choice(ThemeChoice::Light, cx);
            assert_eq!(cx.theme().mode, ThemeMode::Light);
            assert_eq!(
                cx.theme().colors,
                Colors::new(ThemeMode::Light, &AccentRamp::default())
            );
        });
    }

    #[gpui::test]
    fn the_system_changes_accent_and_motion(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            let accent = AccentRamp::from_rgb(1, 2, 3, 4, 5);
            Theme::set_system(
                SystemLook {
                    accent,
                    reduced_motion: true,
                    transparency: false,
                },
                cx,
            );
            assert_eq!(cx.theme().colors.accent_fill_color_default, accent.light_2);
            assert!(cx.reduce_motion());
        });
    }
}
