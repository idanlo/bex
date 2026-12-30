//! Sizes from `docs/design/design-language.md` section 3, in logical pixels.
//!
//! Only sizes that never change are here. The heights that follow the row height setting or the text size of Windows
//! are in [`crate::Theme::sizes`], and so there is no constant for them.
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

/// Default, smallest and largest width of the navigation pane.
pub const NAVPANE_WIDTH: Pixels = px(248.);
/// Smallest width the navigation pane can be dragged to.
pub const NAVPANE_MIN_WIDTH: Pixels = px(180.);
/// Largest width the navigation pane can be dragged to.
pub const NAVPANE_MAX_WIDTH: Pixels = px(480.);
/// A drive's row is this much higher than other navigation rows: it has a meter under its name.
pub const NAVPANE_DRIVE_EXTRA_HEIGHT: Pixels = px(8.);
/// How far each level of the navigation tree moves to the right.
pub const NAVPANE_INDENT: Pixels = px(16.);
/// Width of the area that opens and closes a node of a tree. It is as high as the row; the chevron in it is
/// [`CHEVRON_SIZE`].
pub const TREE_CHEVRON_WIDTH: Pixels = px(24.);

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

/// Height of a control in a bar: the address field, the search box. Everywhere else it is
/// [`crate::Sizes::control_height`], which grows with the text.
pub const CONTROL_HEIGHT: Pixels = px(32.);
/// Side of the square buttons in the navigation row and the command bar.
pub const ICON_BUTTON_SIZE: Pixels = px(32.);
/// Side of a small button inside another control: close on a tab, clear in a field.
pub const SMALL_BUTTON_SIZE: Pixels = px(24.);
/// Width of the search box.
pub const SEARCH_WIDTH: Pixels = px(240.);
/// Space beside the shape of a menu item, to the edge of the menu.
pub const MENU_ITEM_MARGIN_X: Pixels = px(4.);
/// Space above and below the shape of a menu item, and at the top and the bottom of a menu.
pub const MENU_ITEM_MARGIN_Y: Pixels = px(2.);
/// Space above and below a line between groups of a menu.
pub const MENU_SEPARATOR_MARGIN: Pixels = px(4.);
/// How far a submenu reaches over the edge of its menu.
pub const MENU_SUBMENU_OVERLAP: Pixels = px(5.);
/// Width of the bar that marks the current choice of a dropdown.
pub const MENU_CHOICE_BAR_WIDTH: Pixels = px(3.);
/// Space inside the shape of a menu item, at both sides.
pub const MENU_ITEM_PADDING: Pixels = px(10.);
/// Smallest space between a menu item's label and its shortcut.
pub const MENU_SHORTCUT_GAP: Pixels = px(24.);
/// Height of a button in the row of verbs at the top of the file menu.
pub const MENU_VERB_HEIGHT: Pixels = px(48.);
/// From one button in the row of verbs to the next. Its shape is 4 px narrower.
pub const MENU_VERB_WIDTH: Pixels = px(60.);
/// Rows of a suggestion list before it scrolls.
pub const SUGGESTION_ROWS: usize = 8;
/// Smallest and largest width of a menu.
pub const MENU_MIN_WIDTH: Pixels = px(180.);
/// Largest width of a menu.
pub const MENU_MAX_WIDTH: Pixels = px(456.);
/// Smallest width of a dialog.
pub const DIALOG_MIN_WIDTH: Pixels = px(320.);
/// Largest width of a dialog.
pub const DIALOG_MAX_WIDTH: Pixels = px(548.);
/// Width of a dialog with a table in it: the files that are already there.
pub const DIALOG_WIDE_WIDTH: Pixels = px(680.);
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

/// Space inside a cell of the icon views, around its picture and its name.
pub const ICON_CELL_PADDING: Pixels = px(8.);
/// Space between two cells of the icon views.
pub const ICON_CELL_GAP: Pixels = px(4.);
/// Between a picture and the name below it.
pub const ICON_NAME_GAP: Pixels = px(4.);
/// Lines a name below a picture can have.
pub const ICON_NAME_LINES: usize = 2;
/// The smallest cell of the icon views is this wide at the normal text size, so that a name can be read below a small
/// picture.
pub const ICON_CELL_MIN_WIDTH: Pixels = px(88.);

/// The field for a new name below a small picture is at least this wide, over the names beside it.
pub const ICON_RENAME_MIN_WIDTH: Pixels = px(176.);

/// From the left edge of a list to its rows and to the first column.
pub const LIST_MARGIN_START: Pixels = px(4.);
/// From the rows of a list to its right edge: the scroll bar's lane.
pub const LIST_MARGIN_END: Pixels = SCROLLBAR_LANE;
/// Smallest width of the Name column.
pub const NAME_COLUMN_MIN_WIDTH: Pixels = px(160.);
/// Smallest width of every other column.
pub const COLUMN_MIN_WIDTH: Pixels = px(48.);
/// Width of a scroll bar's lane. All of it takes the pointer.
pub const SCROLLBAR_LANE: Pixels = px(16.);
/// Thickness of a scroll bar's thumb under the pointer.
pub const SCROLLBAR_THUMB: Pixels = px(6.);
/// Thickness of a scroll bar's thumb while nobody uses it.
pub const SCROLLBAR_THUMB_REST: Pixels = px(2.);
/// Distance of the thumb from the edge of the pane.
pub const SCROLLBAR_INSET: Pixels = px(3.);
/// A thumb never gets shorter than this.
pub const SCROLLBAR_THUMB_MIN: Pixels = px(30.);
/// Height of a badge.
pub const BADGE_HEIGHT: Pixels = px(16.);
/// Side of a check box and of a radio button.
pub const CHECKBOX_SIZE: Pixels = px(20.);
/// Width of a switch.
pub const SWITCH_WIDTH: Pixels = px(40.);
/// Height of a switch.
pub const SWITCH_HEIGHT: Pixels = px(20.);
/// Side of a switch's knob.
pub const SWITCH_KNOB: Pixels = px(12.);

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
