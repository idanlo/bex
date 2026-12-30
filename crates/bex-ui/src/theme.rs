//! The theme: which mode is shown, its colours, the fonts, and what Windows says about both.

use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, Global, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Size, TextRenderingMode, Window, WindowAppearance, px, size,
};

use crate::{AccentRamp, Colors, Fonts, metrics, typography};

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

/// The row height setting. It changes list rows and navigation rows, and nothing else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Density {
    /// Rows of 24 px.
    Compact,
    /// Rows of 28 px.
    #[default]
    Default,
    /// Rows of 32 px.
    Comfortable,
}

/// The heights that are not the same for everybody: they follow [`Density`] and the text size of Windows.
///
/// Read them from `cx.theme().sizes` while drawing. The space around the text stays what the design says and the text
/// grows inside it, so at the normal text size these are the numbers of the design.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sizes {
    /// A row of the file list and of every other list.
    pub row_height: Pixels,
    /// A row of the navigation pane.
    pub navpane_row_height: Pixels,
    /// An item of a menu, with the 2 px above and below its shape.
    pub menu_item_height: Pixels,
    /// Buttons, text fields and combo boxes in dialogs and settings.
    pub control_height: Pixels,
    /// The column header of the file list.
    pub columnheader_height: Pixels,
    /// The header of a group in the file list.
    pub group_header_height: Pixels,
    /// The status bar.
    pub statusbar_height: Pixels,
}

impl Sizes {
    /// The heights for a row height setting and a text size.
    pub fn new(density: Density, text_scale: f32) -> Self {
        let grow = |height: f32, style: typography::TypeStyle| {
            px(height) + style.scaled(text_scale).line_height - style.line_height
        };
        let row = grow(
            match density {
                Density::Compact => 24.,
                Density::Default => 28.,
                Density::Comfortable => 32.,
            },
            typography::LIST,
        );
        Self {
            row_height: row,
            navpane_row_height: row,
            menu_item_height: grow(32., typography::BODY),
            control_height: grow(32., typography::BODY),
            columnheader_height: grow(28., typography::LIST),
            group_header_height: grow(32., typography::GROUP_LABEL),
            statusbar_height: grow(24., typography::LIST),
        }
    }

    /// A cell of the icon views for pictures of this size: the picture, and below it a name of
    /// [`ICON_NAME_LINES`](metrics::ICON_NAME_LINES) lines. Only the text grows with the text size.
    pub fn icon_cell(picture: Pixels, text_scale: f32) -> Size<Pixels> {
        let around = metrics::ICON_CELL_PADDING * 2.;
        let line = typography::LIST.scaled(text_scale).line_height;
        size(
            (picture + around).max((metrics::ICON_CELL_MIN_WIDTH * text_scale).round()),
            around + picture + metrics::ICON_NAME_GAP + line * metrics::ICON_NAME_LINES as f32,
        )
    }
}

/// What Windows says about colours, motion and text. Reading it can block, so it is read on another thread and
/// handed to [`Theme::set_system`]; until then the defaults are in use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SystemLook {
    /// The person's accent colour.
    pub accent: AccentRamp,
    /// "Animation effects" is off in Windows. Everything that would move happens at once.
    pub reduced_motion: bool,
    /// Why Windows draws no Mica behind the window, in a few words for the log. `None`: it does. See [`Theme::mica`].
    pub no_mica: Option<&'static str>,
    /// Settings > Accessibility > Text size: 1 at 100%, 2.25 at the most.
    pub text_scale: f32,
    /// How long the text caret stays on and off, `GetCaretBlinkTime`. `None` when it should not blink.
    pub caret_blink: Option<Duration>,
}

impl Default for SystemLook {
    fn default() -> Self {
        Self {
            accent: AccentRamp::default(),
            reduced_motion: false,
            // A grey bar for a moment is better than one that the person sees through.
            no_mica: Some("Windows was not asked yet"),
            text_scale: 1.,
            caret_blink: Some(Duration::from_millis(530)),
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
    /// The heights that follow the settings of the person: rows, menu items, buttons.
    pub sizes: Sizes,
    /// What the person asked for.
    pub choice: ThemeChoice,
    /// The row height setting.
    pub density: Density,
    /// The person switched animation off in Bex, whatever Windows says.
    pub still: bool,
    /// The person wants a plain background, whatever Windows can draw.
    pub solid: bool,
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
            sizes: Sizes::new(Density::Default, system.text_scale),
            choice,
            density: Density::Default,
            still: false,
            solid: false,
            system,
        });
        cx.set_global(ActiveThemeGlobal(RefCell::new(theme)));
    }

    /// Changes between following Windows, light, and dark. Every window is drawn again.
    pub fn set_choice(choice: ThemeChoice, cx: &mut App) {
        apply_choice(choice, cx);
        Self::update(cx, |theme| theme.choice = choice);
    }

    /// Changes the height of rows. Every window is drawn again.
    pub fn set_density(density: Density, cx: &mut App) {
        Self::update(cx, |theme| theme.density = density);
    }

    /// Switches animation off in Bex, or leaves it to Windows again.
    pub fn set_still(still: bool, cx: &mut App) {
        Self::update(cx, |theme| theme.still = still);
        Self::apply_motion(cx);
    }

    /// Paints the background of every window instead of leaving it to Windows, or leaves it to Windows again where that
    /// draws one.
    pub fn set_solid(solid: bool, cx: &mut App) {
        Self::update(cx, |theme| theme.solid = solid);
    }

    /// Mica is behind the window. Everywhere else nothing is, so the root of the window has to be painted with
    /// `solid_background_fill_color_base_alt`.
    pub fn mica(&self) -> bool {
        !self.solid && self.system.no_mica.is_none()
    }

    /// Takes over what Windows says now: accent colour, animation, Mica, text size, caret.
    pub fn set_system(system: SystemLook, cx: &mut App) {
        Self::update(cx, |theme| theme.system = system);
        Self::apply_motion(cx);
    }

    fn apply_motion(cx: &mut App) {
        let theme = cx.theme();
        let still = theme.still || theme.system.reduced_motion;
        if cx.reduce_motion() != still {
            cx.set_reduce_motion(still);
        }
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
        // Outside these limits Windows is not telling the truth, and a height of zero would hide every row.
        theme.fonts.scale = match theme.system.text_scale {
            scale if scale.is_finite() => scale.clamp(1., 2.25),
            _ => 1.,
        };
        theme.sizes = Sizes::new(theme.density, theme.fonts.scale);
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
                    no_mica: Some("it is a test"),
                    ..SystemLook::default()
                },
                cx,
            );
            assert_eq!(cx.theme().colors.accent_fill_color_default, accent.light_2);
            assert!(cx.reduce_motion());
        });
    }

    #[gpui::test]
    fn animation_is_off_when_windows_or_bex_says_so(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Dark, cx);
            Theme::set_still(true, cx);
            assert!(cx.reduce_motion());
            // Windows tells its look again after any change of it.
            Theme::set_system(SystemLook::default(), cx);
            assert!(cx.reduce_motion());
            Theme::set_still(false, cx);
            assert!(!cx.reduce_motion());
        });
    }

    #[gpui::test]
    fn mica_needs_windows_and_the_person(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Light, cx);
            assert!(!cx.theme().mica(), "nobody has asked Windows yet");
            let look = |no_mica| SystemLook {
                no_mica,
                ..SystemLook::default()
            };
            Theme::set_system(look(None), cx);
            assert!(cx.theme().mica());
            Theme::set_solid(true, cx);
            assert!(!cx.theme().mica());
            Theme::set_system(look(Some("this is a remote session")), cx);
            Theme::set_solid(false, cx);
            assert!(!cx.theme().mica());
            Theme::set_system(look(None), cx);
            assert!(cx.theme().mica());
        });
    }

    #[test]
    fn heights_are_the_designs_at_the_normal_text_size() {
        let sizes = Sizes::new(Density::Default, 1.);
        assert_eq!(sizes.row_height, px(28.));
        assert_eq!(sizes.navpane_row_height, px(28.));
        assert_eq!(sizes.menu_item_height, px(32.));
        assert_eq!(sizes.control_height, px(32.));
        assert_eq!(sizes.columnheader_height, px(28.));
        assert_eq!(sizes.group_header_height, px(32.));
        assert_eq!(sizes.statusbar_height, px(24.));
        assert_eq!(Sizes::new(Density::Compact, 1.).row_height, px(24.));
        for (picture, width, height) in [(48., 88., 100.), (96., 112., 148.), (256., 272., 308.)] {
            assert_eq!(
                Sizes::icon_cell(px(picture), 1.),
                size(px(width), px(height))
            );
        }
        assert_eq!(Sizes::new(Density::Comfortable, 1.).row_height, px(32.));
    }

    #[gpui::test]
    fn rows_follow_the_setting_and_the_text_size(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::init(ThemeChoice::Light, cx);
            Theme::set_density(Density::Compact, cx);
            assert_eq!(cx.theme().sizes.row_height, px(24.));
            // The row height setting is about rows, not about menus.
            assert_eq!(cx.theme().sizes.menu_item_height, px(32.));

            let look = |text_scale| SystemLook {
                text_scale,
                ..SystemLook::default()
            };
            Theme::set_system(look(1.5), cx);
            assert_eq!(cx.theme().fonts.scale, 1.5);
            assert_eq!(cx.theme().sizes.row_height, px(32.));
            assert_eq!(cx.theme().sizes.menu_item_height, px(42.));

            Theme::set_system(look(f32::NAN), cx);
            assert_eq!(cx.theme().fonts.scale, 1.);
            assert_eq!(cx.theme().sizes.row_height, px(24.));
        });
    }
}
