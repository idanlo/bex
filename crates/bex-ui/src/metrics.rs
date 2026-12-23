//! Sizes from `docs/design/design-language.md` section 3, in logical pixels.
//!
//! The names are the design's tokens without the `bex-` prefix. Everything sits on a 4 px grid: 4 inside a
//! group, 8 between an icon and its label, 12 to 16 at the edge of a pane, 24 inside dialogs.

use gpui::{Pixels, px};

/// Space inside a group of related things.
pub const SPACE_XS: Pixels = px(4.);
/// Space between an icon and its label.
pub const SPACE_S: Pixels = px(8.);
/// Space at the edge of a pane.
pub const SPACE_M: Pixels = px(12.);
/// Space between separate items in one bar, and at the wider edge of a pane.
pub const SPACE_L: Pixels = px(16.);
/// Space inside a dialog.
pub const SPACE_XL: Pixels = px(24.);

/// Height of the title bar when tabs run along the top.
pub const TITLEBAR_HEIGHT: Pixels = px(40.);
/// Height of a tab, in both layouts.
pub const TAB_HEIGHT: Pixels = px(32.);
/// A tab along the top never gets narrower than this; the strip scrolls instead.
pub const TAB_MIN_WIDTH: Pixels = px(100.);
/// A tab along the top never gets wider than this.
pub const TAB_MAX_WIDTH: Pixels = px(208.);
/// Below this width only the selected tab shows its close button.
pub const TAB_CLOSE_MIN_WIDTH: Pixels = px(120.);
/// Width of one caption button (minimize, maximize, close). It is as high as the title bar.
pub const CAPTION_BUTTON_WIDTH: Pixels = px(46.);
/// Height of the navigation row, and of the title bar when tabs run down the side.
pub const NAVROW_HEIGHT: Pixels = px(44.);
/// Height of the command bar.
pub const COMMANDBAR_HEIGHT: Pixels = px(40.);
/// Height of the file list's column header.
pub const COLUMNHEADER_HEIGHT: Pixels = px(28.);
/// List row height, compact.
pub const ROW_HEIGHT_COMPACT: Pixels = px(24.);
/// List row height, default.
pub const ROW_HEIGHT: Pixels = px(28.);
/// List row height, comfortable.
pub const ROW_HEIGHT_COMFORTABLE: Pixels = px(32.);
/// Height of a group header in the file list.
pub const GROUP_HEADER_HEIGHT: Pixels = px(32.);
/// Height of the status bar.
pub const STATUSBAR_HEIGHT: Pixels = px(24.);

/// Default, smallest and largest width of the navigation pane.
pub const NAVPANE_WIDTH: Pixels = px(248.);
/// Smallest width the navigation pane can be dragged to.
pub const NAVPANE_MIN_WIDTH: Pixels = px(180.);
/// Largest width the navigation pane can be dragged to.
pub const NAVPANE_MAX_WIDTH: Pixels = px(480.);
/// Default height of a navigation row. It follows the row height setting.
pub const NAVPANE_ROW_HEIGHT: Pixels = px(28.);
/// A drive's row is this much higher than other navigation rows: it has a meter under its name.
pub const NAVPANE_DRIVE_EXTRA_HEIGHT: Pixels = px(8.);
/// How far each level of the navigation tree moves to the right.
pub const NAVPANE_INDENT: Pixels = px(16.);

/// Default width of the tab strip when tabs run down the side.
pub const TABSTRIP_WIDTH: Pixels = px(200.);
/// Smallest width the side tab strip can be dragged to.
pub const TABSTRIP_MIN_WIDTH: Pixels = px(140.);
/// Largest width the side tab strip can be dragged to.
pub const TABSTRIP_MAX_WIDTH: Pixels = px(320.);
/// Width of the side tab strip when it is collapsed to icons.
pub const TABSTRIP_WIDTH_COLLAPSED: Pixels = px(48.);

/// Default width of the preview pane.
pub const PREVIEW_WIDTH: Pixels = px(360.);
/// Smallest width the preview pane can be dragged to. Its largest is half the window.
pub const PREVIEW_MIN_WIDTH: Pixels = px(240.);
/// Width of the preview pane in a window narrower than [`BREAKPOINT_PREVIEW_SHRINKS`].
pub const PREVIEW_NARROW_WIDTH: Pixels = px(280.);

/// Height of buttons, text boxes and combo boxes.
pub const CONTROL_HEIGHT: Pixels = px(32.);
/// Side of the square buttons in the navigation row and the command bar.
pub const ICON_BUTTON_SIZE: Pixels = px(32.);
/// Side of a small button inside another control: close on a tab, clear in a field.
pub const SMALL_BUTTON_SIZE: Pixels = px(24.);
/// Width of the search box.
pub const SEARCH_WIDTH: Pixels = px(240.);
/// Height of a menu item: a 28 px shape with 2 px above and below.
pub const MENU_ITEM_HEIGHT: Pixels = px(32.);
/// Smallest and largest width of a menu.
pub const MENU_MIN_WIDTH: Pixels = px(180.);
/// Largest width of a menu.
pub const MENU_MAX_WIDTH: Pixels = px(456.);
/// Smallest width of a dialog.
pub const DIALOG_MIN_WIDTH: Pixels = px(320.);
/// Largest width of a dialog.
pub const DIALOG_MAX_WIDTH: Pixels = px(548.);
/// Largest width of a tooltip. Longer text wraps.
pub const TOOLTIP_MAX_WIDTH: Pixels = px(320.);
/// Height of a usage meter in the navigation pane and of a progress bar.
pub const METER_HEIGHT: Pixels = px(3.);
/// Height of a usage meter on Home and in Storage.
pub const METER_HEIGHT_LARGE: Pixels = px(8.);

/// Size of an icon in a button, a row or a tab.
pub const ICON_SIZE: Pixels = px(16.);
/// Size of the glyphs of Back, Forward, Up and Refresh. File Explorer draws them smaller than the commands, at 12;
/// at 16 the full circle of Refresh is louder than everything around it.
pub const NAVIGATION_GLYPH_SIZE: Pixels = px(14.);
/// Size of the plus that opens a tab.
pub const NEW_TAB_GLYPH_SIZE: Pixels = px(12.);
/// Size of a chevron.
pub const CHEVRON_SIZE: Pixels = px(12.);
/// Size of caption button glyphs, tab close and other dismiss glyphs.
pub const DISMISS_GLYPH_SIZE: Pixels = px(10.);

/// Corner radius of buttons, fields, rows, tooltips, menu items and side tabs.
pub const CONTROL_CORNER_RADIUS: Pixels = px(4.);
/// Corner radius of menus, flyouts, dialogs, the top of a tab and the content layer.
pub const OVERLAY_CORNER_RADIUS: Pixels = px(8.);
/// Corner radius of treemap tiles, legend squares and the navigation indicator.
pub const TILE_CORNER_RADIUS: Pixels = px(2.);
/// Width of every ordinary line.
pub const STROKE_WIDTH: Pixels = px(1.);
/// Width of the outer line of the focus ring and of the bottom edge of a focused field.
pub const STROKE_WIDTH_THICK: Pixels = px(2.);
/// Width of the invisible zone that resizes a pane. It is centred on the pane's edge.
pub const RESIZE_ZONE: Pixels = px(8.);
/// Overlays keep this distance from the edge of the window.
pub const OVERLAY_WINDOW_MARGIN: Pixels = px(8.);

/// Smallest width of a Bex window.
pub const WINDOW_MIN_WIDTH: Pixels = px(640.);
/// Smallest height of a Bex window.
pub const WINDOW_MIN_HEIGHT: Pixels = px(400.);

/// Under this window width the preview pane shrinks to [`PREVIEW_NARROW_WIDTH`].
pub const BREAKPOINT_PREVIEW_SHRINKS: Pixels = px(1100.);
/// Under this window width the preview pane hides.
pub const BREAKPOINT_PREVIEW_HIDES: Pixels = px(960.);
/// Under this window width command labels hide.
pub const BREAKPOINT_COMMAND_LABELS: Pixels = px(860.);
/// Under this window width the search box becomes a button.
pub const BREAKPOINT_SEARCH: Pixels = px(760.);
/// Under this window width the navigation pane hides behind a button.
pub const BREAKPOINT_NAVPANE: Pixels = px(720.);
