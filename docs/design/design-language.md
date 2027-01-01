# Bex design language

Written 2026-12-23. This is the visual contract: tokens, sizes and component specs. What each part does is in
[`ux-spec.md`](ux-spec.md). What it looks like is in [`mockups/`](mockups), one HTML file and two PNGs per screen.

All sizes are pixels at 100% scale. Values marked:

- **[source]** read in Microsoft's code or documentation, listed in section 14
- **[measured]** measured on a public 100% screenshot of File Explorer
- **[inferred]** a conclusion nobody has confirmed. Check it before relying on it
- unmarked values are Bex decisions

Token names here are the names in [`mockups/tokens.css`](mockups/tokens.css) without the leading `--`. A name such as
`text-fill-color-primary` is WinUI's `TextFillColorPrimary` in kebab case. Names that start with `bex-` are ours.

## 1. Principles

1. It should pass for File Explorer until you use it. Same regions, same shortcuts, same words.
2. The list is the product. Chrome gives way to rows.
3. Input is answered on the next frame. Nothing waits for an animation, an icon, a size or a network.
4. Never fake content. Show rows when they exist and nothing before that. No skeletons.
5. Space is information. Drives, folders and the Storage tab always say how much room is used.
6. Accent color means selected, focused or in progress. Nothing else is blue.
7. Motion explains where something came from. If the keyboard asked for it, it doesn't move. Opening and closing a tab is the one exception.
8. One loud screen: the treemap. Everything else stays quiet so that it can be.

## 2. File Explorer's metrics, and where Bex departs

Measured on Windows 11 21H2 and 22H2 captures, using the 46 px caption button as the ruler. 24H2 was not measured, so confirm these on the VM.

| Part | File Explorer | Bex | Token |
| --- | --- | --- | --- |
| Tab strip and title bar | 40 [measured] | 40 | `bex-titlebar-height` |
| Tab | 32 high, 100 to 240 wide [source] | 32 high, 100 to 208 wide | `bex-tab-height`, `bex-tab-min-width`, `bex-tab-max-width` |
| Caption button | 46 wide [measured] | 46 | `bex-caption-button-width` |
| Navigation and address row | about 53 [measured] | 44 | `bex-navrow-height` |
| Address field | 34 [measured] | 32 | `bex-control-height` |
| Command bar | about 55 [measured] | 40 | `bex-commandbar-height` |
| Column header | about 30 [measured] | 28 | `bex-columnheader-height` |
| Details row | 31 [measured] | 28 | `bex-row-height` |
| Details row, compact view | not measured | 24 | `bex-row-height-compact` |
| Status bar | about 25 [measured] | 24 | `bex-statusbar-height` |
| Navigation pane row | 32 [measured] | 28 | `bex-navpane-row-height` |
| Menu item | 32 [measured, source] | 32 | `bex-menu-item-height` |
| **All horizontal chrome** | **about 203** | **176** | |
| **Rows visible in a 900 px window** | **about 22** | **25, or 30 in compact** | |

With tabs down the side, the title bar and navigation row become one, chrome falls to 136 px, and about 27 rows fit.

### Deliberate departures

| Bex does | File Explorer does | Why |
| --- | --- | --- |
| 28 px rows, 24 and 32 as options | 31 px rows, one compact switch | About 14% more files on screen without going below the 24 px minimum target |
| Selection is a tint of the accent color | Not captured. WinUI's standard list uses a 3.5% grey [source] | Forty selected rows must be countable at a glance, and WinUI's fill is too faint for that |
| Neighbouring selected rows join into one shape | Each row is a separate rounded shape | A range reads as one thing, and there are fewer edges to look at |
| Sizes use the largest sensible unit: `1.84 GB` | Always KB: `1,929,380 KB` | Nobody compares seven-digit KB values by eye |
| Folder sizes in the Size column | Blank | "What is taking the space?" is the most common question a file manager doesn't answer |
| A usage meter under each drive in the navigation pane | Only in This PC | You learn a drive is full before a copy fails, not after |
| Drives come first on Home | Pinned folders come first | The navigation pane, always visible beside Home, already lists the pinned folders |
| The preview toggle shows a label and sits at the right end of the command bar | A button at the right end or an entry in View, by version [inferred] | The button is next to the pane it opens |
| Quick Look on Space | Nothing | The fastest answer to "is this the right file?" |
| Tabs can run down the side | Top only | Ten or more tabs are readable, and list height is worth more than width |
| Each tab has the icon of its kind | Folder icon | A terminal, a bucket and a folder must not be confused |
| Menus and flyouts are opaque | Acrylic | Blur costs GPU time on every frame it is visible, and GPUI's only blur uses an undocumented API |
| No animation when navigating, selecting, opening a menu, or opening anything by keyboard | Short fades and slides | See section 10 |
| Conflicts are one table with a choice per file | A dialog, then a second dialog of check boxes | One decision, one place, no "let me decide for each file" detour |
| Tabs have plain bottom corners | Concave corners that flare into the toolbar | The flare is a custom path on every tab for 4 px of effect |

Things Bex keeps although they are tempting to change: region order, icon-only Cut / Copy / Paste / Rename / Share / Delete, the
Name / Date modified / Type / Size columns, the breadcrumb, and the labels on every command.

## 3. Layout

```
top tabs                                          side tabs
+---------------------------------------------+   +------+--------------------------------------+
| tabs                          + v   _ [] X  |40 | tabs | < > ^ o | address      | search _ []X|44
+---------------------------------------------+   |      +--------------------------------------+
| < > ^ o | address              | search     |44 | 200  | command bar                          |40
| command bar                         Preview |40 | or   +--------+--------------------+--------+
+---------+--------------------------+--------+   | 48   | nav    | columns            | preview|
| nav     | columns                  |        |28 |      | pane   +--------------------+        |
| pane    +--------------------------+ preview|   |      | 248    | rows               | 360    |
| 248     | rows                     | 360    |   |      |        |                    |        |
+---------+--------------------------+--------+   |      +--------+--------------------+--------+
| status bar                                  |24 |      | status bar                           |24
+---------------------------------------------+   +------+--------------------------------------+
```

Spacing is a 4 px grid: 4 inside a group, 8 between an icon and its label, 12 to 16 at the edge of a pane, 24 inside dialogs.

### Size tokens

| Token | Value | Notes |
| --- | --- | --- |
| `bex-titlebar-height` | 40 | |
| `bex-tab-height` | 32 | Sits on the bottom of the title bar, 8 above it |
| `bex-tab-min-width` / `bex-tab-max-width` | 100 / 208 | Tabs share the width equally, then scroll |
| `bex-caption-button-width` | 46 | 40 high |
| `bex-navrow-height` | 44 | 32 px controls, 6 above and below |
| `bex-commandbar-height` | 40 | 32 px buttons, 2 above and 6 below |
| `bex-columnheader-height` | 28 | Then 2 px before the first row |
| `bex-row-height-compact` / `bex-row-height` / `bex-row-height-comfortable` | 24 / 28 / 32 | View > Row height. Also sets navigation rows. Drive rows are 8 px taller than the row. All of them grow with Windows' text size: use `theme.sizes`, not a constant |
| `bex-group-header-height` | 32 | |
| `bex-statusbar-height` | 24 | |
| `bex-navpane-width` | 248 | Resizable, 180 to 480. Remembered |
| `bex-navpane-row-height` | 28 | Follows the row height setting |
| `bex-navpane-drive-row-height` | 36 | Name, free space and a meter |
| `bex-tabstrip-width` / `bex-tabstrip-width-collapsed` | 200 / 48 | Resizable, 140 to 320 |
| `bex-preview-width` | 360 | Resizable, 240 up to half the window. Remembered |
| `bex-control-height` | 32 | Buttons, text boxes, combo boxes |
| `bex-icon-button-size` | 32 | Navigation and command buttons |
| `bex-menu-item-height` | 32 | A 28 px shape with 2 px above and below |
| `bex-meter-height` / `bex-meter-height-large` | 3 / 8 | Navigation pane and progress / Home and Storage |
| `bex-control-corner-radius` | 4 | |
| `bex-overlay-corner-radius` | 8 | |

### When the window is narrow

The smallest window is 640 x 400. Panes give way in this order, and come back in reverse. The user's own setting is never changed.

| Window width | What happens |
| --- | --- |
| Under 1,100 | The preview pane shrinks to 280 |
| Under 960 | The preview pane hides. Its button stays, and pressing it opens Quick Look instead. The setting is not changed |
| Under 860 | Command labels hide, icons stay. Then commands move into See more, from the right |
| Under 760 | The search box becomes a 32 px button that expands over the address bar |
| Under 720 | The navigation pane hides. A button before Back opens it over the list. In Settings, the list of the sections shrinks to its icons, 48 wide |

The breadcrumb always keeps the last folder. Earlier folders collapse, from the left, into a `«` button that lists them.

## 4. Color

### How surfaces stack

The strip of tabs is Mica Alt, set through GPUI's `WindowBackgroundAppearance::MicaAltBackdrop`. Everything below the navigation row is opaque, as in
File Explorer: names are read there all day, and the wallpaper must not tint them.

1. **Backdrop.** Mica Alt. Tab strip and title bar. When it is unavailable (before Windows 11 22H2, Windows Server, transparency off, a contrast theme, battery saver, remote session) or the person chose "Solid" in Settings, paint `solid-background-fill-color-base-alt`: `Theme::mica` says which. Asking for Mica succeeds where Windows never draws it, and the strip is then see-through.
2. **Commanding layer.** `layer-on-mica-base-alt-fill-color-default`, translucent. The selected tab and the navigation row are one continuous surface. **[source]** Microsoft's layering guidance for Mica Alt
3. **Chrome.** `surface-chrome`, opaque. Command bar, navigation pane and status bar.
4. **Content.** `surface-content`, opaque, with a 1 px `card-stroke-color-default` edge on the left, top and bottom and an 8 px top-left corner. List and preview pane. It is one step lighter than the chrome in both themes.
5. **Overlay.** `solid-background-fill-color-quarternary`, opaque. Menus, flyouts, dialogs, Quick Look.

An earlier version made 3 and 4 translucent layers too. On a VM a dark wallpaper then turned the light theme grey and gave the list a hue, and an inactive window
swapped which of the two was lighter.

The window paints all of these except the overlays. A tab, a pane or a row does not paint them again.

When the window is inactive, Mica changes by itself. Bex changes two things: selected rows use `bex-selection-fill-inactive`, and the selected tab's text uses `text-fill-color-secondary`.

### Tokens

Percentages are alpha. All WinUI values are **[source]**.

#### Text

| Token | WinUI name | Light | Dark | Used for |
| --- | --- | --- | --- | --- |
| `text-fill-color-primary` | `TextFillColorPrimary` | `#000000` 89.4% | `#FFFFFF` | File names, labels, headings |
| `text-fill-color-secondary` | `TextFillColorSecondary` | `#000000` 62.0% | `#FFFFFF` 77.3% | Dates, types, sizes, column headers, accelerators, status bar |
| `text-fill-color-tertiary` | `TextFillColorTertiary` | `#000000` 44.7% | `#FFFFFF` 52.9% | Pressed text and decoration only: 3.3:1 in light, so never the only copy of information |
| `text-fill-color-disabled` | `TextFillColorDisabled` | `#000000` 36.1% | `#FFFFFF` 36.5% | Disabled text and icons |
| `text-fill-color-inverse` | `TextFillColorInverse` | `#FFFFFF` | `#000000` 89.4% | Text on inverse surfaces |
| `text-on-accent-fill-color-primary` | `TextOnAccentFillColorPrimary` | `#FFFFFF` | `#000000` | Text and glyphs on accent fill |
| `text-on-accent-fill-color-secondary` | `TextOnAccentFillColorSecondary` | `#FFFFFF` 70.2% | `#000000` 50.2% | Pressed text on accent fill |
| `text-on-accent-fill-color-disabled` | `TextOnAccentFillColorDisabled` | `#FFFFFF` | `#FFFFFF` 52.9% | Disabled text on accent fill |

#### Control fill

| Token | WinUI name | Light | Dark | Used for |
| --- | --- | --- | --- | --- |
| `control-fill-color-default` | `ControlFillColorDefault` | `#FFFFFF` 70.2% | `#FFFFFF` 5.9% | Button, address bar, search box, combo box at rest |
| `control-fill-color-secondary` | `ControlFillColorSecondary` | `#F9F9F9` 50.2% | `#FFFFFF` 8.2% | Same, hover |
| `control-fill-color-tertiary` | `ControlFillColorTertiary` | `#F9F9F9` 30.2% | `#FFFFFF` 3.1% | Same, pressed |
| `control-fill-color-disabled` | `ControlFillColorDisabled` | `#F9F9F9` 30.2% | `#FFFFFF` 4.3% | Same, disabled |
| `control-fill-color-input-active` | `ControlFillColorInputActive` | `#FFFFFF` | `#1E1E1E` 70.2% | Text box with focus, rename box |
| `control-strong-fill-color-default` | `ControlStrongFillColorDefault` | `#000000` 44.7% | `#FFFFFF` 54.5% | Scroll bar thumb |
| `control-strong-fill-color-disabled` | `ControlStrongFillColorDisabled` | `#000000` 31.8% | `#FFFFFF` 24.7% | Scroll bar thumb, disabled |
| `control-solid-fill-color-default` | `ControlSolidFillColorDefault` | `#FFFFFF` | `#454545` | Drag image backplate, toggle knob backplate |
| `control-alt-fill-color-secondary` | `ControlAltFillColorSecondary` | `#000000` 2.4% | `#000000` 9.8% | Check box and toggle, off |
| `control-alt-fill-color-tertiary` | `ControlAltFillColorTertiary` | `#000000` 5.9% | `#FFFFFF` 4.3% | Check box and toggle, off, hover |
| `control-alt-fill-color-quarternary` | `ControlAltFillColorQuarternary` | `#000000` 9.4% | `#FFFFFF` 7.1% | Usage meter and progress track |
| `subtle-fill-color-transparent` | `SubtleFillColorTransparent` | `#FFFFFF` 0.0% | `#FFFFFF` 0.0% | Toolbar button, list row, nav row at rest |
| `subtle-fill-color-secondary` | `SubtleFillColorSecondary` | `#000000` 3.5% | `#FFFFFF` 5.9% | Same, hover; nav row selected |
| `subtle-fill-color-tertiary` | `SubtleFillColorTertiary` | `#000000` 2.4% | `#FFFFFF` 3.9% | Same, pressed |
| `accent-fill-color-disabled` | `AccentFillColorDisabled` | `#000000` 21.6% | `#FFFFFF` 15.7% | Accent button, disabled |

#### Stroke

| Token | WinUI name | Light | Dark | Used for |
| --- | --- | --- | --- | --- |
| `control-stroke-color-default` | `ControlStrokeColorDefault` | `#000000` 5.9% | `#FFFFFF` 7.1% | 1 px control border |
| `control-stroke-color-secondary` | `ControlStrokeColorSecondary` | `#000000` 16.1% | `#FFFFFF` 9.4% | Bottom edge of the control border |
| `control-stroke-color-on-accent-default` | `ControlStrokeColorOnAccentDefault` | `#FFFFFF` 7.8% | `#FFFFFF` 7.8% | Accent button border |
| `control-stroke-color-on-accent-secondary` | `ControlStrokeColorOnAccentSecondary` | `#000000` 40.0% | `#000000` 13.7% | Bottom edge of the accent button border |
| `control-strong-stroke-color-default` | `ControlStrongStrokeColorDefault` | `#000000` 44.7% | `#FFFFFF` 54.5% | Text box bottom edge, check box and toggle border |
| `control-strong-stroke-color-disabled` | `ControlStrongStrokeColorDisabled` | `#000000` 21.6% | `#FFFFFF` 15.7% | Same, disabled |
| `card-stroke-color-default` | `CardStrokeColorDefault` | `#000000` 5.9% | `#000000` 9.8% | Edge of the content layer, settings group border |
| `surface-stroke-color-default` | `SurfaceStrokeColorDefault` | `#757575` 40.0% | `#757575` 40.0% | Window and dialog outline |
| `surface-stroke-color-flyout` | `SurfaceStrokeColorFlyout` | `#000000` 5.9% | `#000000` 20.0% | Menu, flyout and tooltip outline |
| `divider-stroke-color-default` | `DividerStrokeColorDefault` | `#000000` 5.9% | `#FFFFFF` 8.2% | All hairline dividers |
| `focus-stroke-color-outer` | `FocusStrokeColorOuter` | `#000000` 89.4% | `#FFFFFF` | Focus ring, outer |
| `focus-stroke-color-inner` | `FocusStrokeColorInner` | `#FFFFFF` 70.2% | `#000000` 70.2% | Focus ring, inner |

#### Layer and background

| Token | WinUI name | Light | Dark | Used for |
| --- | --- | --- | --- | --- |
| `solid-background-fill-color-base-alt` | `SolidBackgroundFillColorBaseAlt` | `#DADADA` | `#0A0A0A` | Backdrop when Mica Alt is unavailable |
| `solid-background-fill-color-base` | `SolidBackgroundFillColorBase` | `#F3F3F3` | `#202020` | Backdrop when Mica is unavailable; dialog button row |
| `solid-background-fill-color-tertiary` | `SolidBackgroundFillColorTertiary` | `#F9F9F9` | `#282828` | Dragged tab |
| `solid-background-fill-color-quarternary` | `SolidBackgroundFillColorQuarternary` | `#FFFFFF` | `#2C2C2C` | Opaque menu, dialog and Quick Look surface |
| `layer-on-mica-base-alt-fill-color-default` | `LayerOnMicaBaseAltFillColorDefault` | `#FFFFFF` 70.2% | `#3A3A3A` 45.1% | Commanding layer: selected tab, navigation row |
| `layer-on-mica-base-alt-fill-color-secondary` | `LayerOnMicaBaseAltFillColorSecondary` | `#000000` 3.9% | `#FFFFFF` 5.9% | Unselected tab, hover |
| `layer-fill-color-default` | `LayerFillColorDefault` | `#FFFFFF` 50.2% | `#3A3A3A` 29.8% | Nothing in the window: `surface-content` took its place |
| `layer-fill-color-alt` | `LayerFillColorAlt` | `#FFFFFF` | `#FFFFFF` 5.1% | Dialog content area |
| `card-background-fill-color-default` | `CardBackgroundFillColorDefault` | `#FFFFFF` 70.2% | `#FFFFFF` 5.1% | Settings group |
| `card-background-fill-color-secondary` | `CardBackgroundFillColorSecondary` | `#F6F6F6` 50.2% | `#FFFFFF` 3.1% | Settings group row, hover |
| `smoke-fill-color-default` | `SmokeFillColorDefault` | `#000000` 30.2% | `#000000` 30.2% | Behind modal dialogs only |

#### System

| Token | WinUI name | Light | Dark | Used for |
| --- | --- | --- | --- | --- |
| `system-fill-color-success` | `SystemFillColorSuccess` | `#0F7B0F` | `#6CCB5F` | Finished |
| `system-fill-color-caution` | `SystemFillColorCaution` | `#9D5D00` | `#FCE100` | Warning icon |
| `system-fill-color-critical` | `SystemFillColorCritical` | `#C42B1C` | `#FF99A4` | Error icon, nearly full drive meter |
| `system-fill-color-neutral` | `SystemFillColorNeutral` | `#000000` 44.7% | `#FFFFFF` 54.5% | Neutral badge |
| `system-fill-color-success-background` | `SystemFillColorSuccessBackground` | `#DFF6DD` | `#393D1B` | Success info bar |
| `system-fill-color-caution-background` | `SystemFillColorCautionBackground` | `#FFF4CE` | `#433519` | Warning info bar |
| `system-fill-color-critical-background` | `SystemFillColorCriticalBackground` | `#FDE7E9` | `#442726` | Error info bar |

#### Accent

| Token | WinUI name | Light | Dark | Resolves to | Used for |
| --- | --- | --- | --- | --- | --- |
| `system-accent-color` | `SystemAccentColor` | `#0078D4` | `#0078D4` | `SystemAccentColor` | User accent; selected text background |
| `accent-fill-color-default` | `AccentFillColorDefault` | `#0067C0` | `#4CC2FF` | `SystemAccentColorDark1` / `Light2` | Primary button, check, indicator pill, progress and meter fill |
| `accent-fill-color-secondary` | `AccentFillColorSecondary` | `#0067C0` 90% | `#4CC2FF` 90% | same at 90% | Primary button, hover |
| `accent-fill-color-tertiary` | `AccentFillColorTertiary` | `#0067C0` 80% | `#4CC2FF` 80% | same at 80% | Primary button, pressed |
| `accent-text-fill-color-primary` | `AccentTextFillColorPrimary` | `#003E92` | `#99EBFF` | `SystemAccentColorDark2` / `Light3` | Links, group headings that act as links |
| `accent-text-fill-color-tertiary` | `AccentTextFillColorTertiary` | `#0067C0` | `#4CC2FF` | `SystemAccentColorDark1` / `Light2` | Link, pressed |

#### Bex additions

| Token | Light | Dark | Used for |
| --- | --- | --- | --- |
| `surface-chrome` | `#F3F3F3` | `#202020` | Command bar, navigation pane, status bar |
| `surface-content` | `#F9F9F9` | `#282828` | File list, preview pane, the view of every other tab |
| `bex-caption-close-fill` | `#C42B1C` | `#C42B1C` | Close button, hover. Its glyph turns white |
| `bex-selection-fill` | `#0067C0` 12% | `#4CC2FF` 16% | Selected row, list has focus |
| `bex-selection-fill-hover` | `#0067C0` 17% | `#4CC2FF` 22% | Selected row, hover; drop target |
| `bex-selection-fill-inactive` | `#000000` 7% | `#FFFFFF` 9% | Selected row, focus is elsewhere or the window is inactive |
| `bex-marquee-fill` | `#0067C0` 10% | `#4CC2FF` 12% | Selection rectangle |
| `bex-marquee-stroke` | `#0067C0` 60% | `#4CC2FF` 60% | Selection rectangle, 1 px |
| `bex-find-match-fill` | `#FFC800` 42% | `#FFC800` 30% | Characters matched by search and type-ahead |

`quarternary` is spelled that way in WinUI. Keep it, so that a search finds both.

### Accent color

The hex values above are for the default blue. The app must read the user's own accent at startup and on `UISettings.ColorValuesChanged`, and derive the
rest: `UIColorType.AccentDark1` for light theme fills and `AccentLight2` for dark, `AccentDark2` and `AccentLight3` for text. Bex's selection and marquee
colors are the fill color at the alphas above, so they follow. The ramp for the default blue comes from third-party documentation of what Windows returns, not from a Microsoft page. **[inferred]**

### Contrast

Worked out for the opaque surfaces, and for the backdrop when Mica is off. AA needs 4.5 for this text.

| Theme | Surface | Opaque result | Primary text | Secondary text | Tertiary text |
| --- | --- | --- | --- | --- | --- |
| Light | Backdrop fallback | `#DADADA` | 12.8 | 5.5 | 3.1 |
| Light | Chrome | `#F3F3F3` | 15.7 | 6.0 | 3.3 |
| Light | Content | `#F9F9F9` | 16.5 | 6.1 | 3.3 |
| Light | Selected row | `#DBE7F2` | 14.1 | 5.7 | 3.2 |
| Light | Selected row, hover | `#CFE0EF` | 13.2 | 5.6 | 3.2 |
| Light | Selected row, inactive | `#E8E8E8` | 14.3 | 5.8 | 3.2 |
| Dark | Backdrop fallback | `#0A0A0A` | 19.8 | 11.7 | 5.9 |
| Dark | Chrome | `#202020` | 16.3 | 10.1 | 5.5 |
| Dark | Content | `#282828` | 14.7 | 9.4 | 5.2 |
| Dark | Selected row | `#2E414A` | 10.7 | 7.1 | 4.3 |
| Dark | Selected row, hover | `#304A57` | 9.4 | 6.4 | 3.9 |
| Dark | Selected row, inactive | `#3B3B3B` | 11.2 | 7.5 | 4.4 |

Two rules follow. `text-fill-color-tertiary` fails in light, so it never carries information by itself. Everything a person needs to read uses primary or secondary.

### File categories

Used only in the Storage tab, for the bar, the treemap and the ranked list.

| Category | Token | Light fill | Light ink | Dark fill | Dark ink |
| --- | --- | --- | --- | --- | --- |
| Documents | `bex-category-documents` | `#34559C` | `#FFFFFF` | `#4F74C1` | `#FFFFFF` |
| Pictures | `bex-category-pictures` | `#007F68` | `#FFFFFF` | `#319C84` | `#1A1A1A` |
| Video and audio | `bex-category-media` | `#D78EDD` | `#1A1A1A` | `#DD8BE4` | `#1A1A1A` |
| Archives and disk images | `bex-category-archives` | `#A37C0E` | `#1A1A1A` | `#C39300` | `#1A1A1A` |
| Apps | `bex-category-apps` | `#903A1D` | `#FFFFFF` | `#C3522C` | `#FFFFFF` |
| Code and data | `bex-category-code` | `#79B976` | `#1A1A1A` | `#71CA6D` | `#1A1A1A` |
| System and other | `bex-category-other` | `#8F8F8F` | `#1A1A1A` | `#6E6E6E` | `#FFFFFF` |

Ink is the text color on that fill, for example `bex-category-documents-ink`: the token's name plus `-ink`. It was chosen as the one with the higher contrast. Every pair is at least 4.5:1.

What was checked, with a palette validator over all pairs:

- **Light, on `#F9F9F9`:** passes color-blind separation (worst 10.0 for red-green, 8.5 for blue-yellow; 8 is the target) and normal-vision separation (16.4, floor 15). Video and Code are under 3:1 against the
  background, which is why every tile and legend entry carries its name.
- **Dark, on `#282828`:** passes separation (8.6 red-green, 7.2 blue-yellow, 16.0 normal) and contrast. It misses one guideline: Video and Code are lighter than the recommended band. Darkening them made
  them collide with Archives, so this is a deliberate exception.
- **Against System and other:** grey is at least 12.8 from every category. That is slightly under the 15 floor for two hues, and accepted because grey here means "not a category".

Never use these colors for status. Error red and warning yellow are the `system-fill-color-*` tokens, always with an icon and words.

### Contrast themes

When Windows reports a contrast theme, ignore every table above and use the system colors: `Window` and `WindowText` for surfaces and text, `Highlight` and `HighlightText` for selection, `ButtonFace` and
`ButtonText` for buttons, `GrayText` for disabled, `Hotlight` for links. Every surface edge becomes a 1 px `WindowText` line, and Mica and shadows are off. Treemap tiles use `Window` with a `WindowText` border: the
category is then written on the tile's second line.

## 5. Type

Segoe UI Variable has three optical cuts. Name the cut, because that is the predictable choice in GPUI. If it isn't installed (Windows 10), use Segoe UI for all three.

| Style | Family token | Size / line | Weight | Used for | WinUI style [source] |
| --- | --- | --- | --- | --- | --- |
| List text | `font-small` | 12 / 16 | 400 | Rows, navigation pane, tabs, column headers, address, status bar, tooltips, accelerators | Caption |
| Group label | `font-small` | 12 / 16 | 600 | Group headers, treemap folder names, "Largest items" | Caption, semibold |
| Body | `font-text` | 14 / 20 | 400 | Menus, dialogs, settings, text boxes, buttons, empty states | Body |
| Body strong | `font-text` | 14 / 20 | 600 | Preview and Quick Look title, Home and settings section names | Body strong |
| Subtitle | `font-display` | 20 / 28 | 600 | Dialog titles, the Storage headline | Subtitle |
| Terminal | `font-mono` | 13 / 18 | 400 | Terminal tab and text preview only | |

- 12 px is Microsoft's minimum for regular weight, 14 for semibold. **[source]** The 12 px semibold group label breaks that rule on purpose: a 14 px label between 12 px rows looks like a heading.
- That File Explorer's list uses the same 12 px is **[inferred]** from the shell's 9 pt default.
- Numbers in columns, meters and the status bar use tabular figures: GPUI `font_features` with `tnum`. File names do not, so that they keep the font's normal spacing.
- Dates, sizes and paths are not monospace.
- Text is greyscale, not ClearType as in File Explorer's list, so it looks slightly lighter at 100%. GPUI uses ClearType only in a window with an opaque background (`can_use_subpixel_rendering` at the pinned commit), and Mica needs
  a translucent one. With transparency effects off in Windows, or without Mica, it is ClearType. Not worth chasing before GPUI decides it per surface.
- Sentence case everywhere. No all-caps, no letter spacing.
- File names shorten in the middle, so the extension survives: `text_ellipsis_middle`. Everything else shortens at the end. The mockups shorten names at the end because HTML can't do it.

## 6. Shape, strokes and elevation

| Token | Value | Used for |
| --- | --- | --- |
| `bex-control-corner-radius` | 4 | Buttons, fields, rows, tooltips, menu items, side tabs |
| `bex-overlay-corner-radius` | 8 | Menus, flyouts, dialogs, Quick Look, top corners of a tab, top-left corner of the content layer |
| | 2 | Treemap tiles, legend squares |
| | half the height | Meters, progress, scroll bar thumb, toggle |

Strokes are 1 px, drawn inside the shape, and never thinner than one device pixel at any scale. Dividers use `divider-stroke-color-default`. The only 2 px strokes are the
bottom edge of a focused text box, the bottom edge of a drawn key, and the focus ring on controls.

| Token | CSS value, light | Dark | GPUI, per shadow |
| --- | --- | --- | --- |
| `bex-elevation-tooltip` | `0 4px 8px` black 14% | 26% | offset y 4, `blur_radius` 4 |
| `bex-elevation-flyout` | `0 8px 16px` black 14% | 26% | offset y 8, `blur_radius` 8 |
| `bex-elevation-dialog` | `0 32px 64px` black 19%, `0 2px 21px` black 15% | 37%, 37% | y 32, blur 32; y 2, blur 10.5 |

**Halve the blur in Rust.** CSS blur is twice the Gaussian sigma, and GPUI passes `blur_radius` to the shader as sigma. **[source]** `gpui_renderer_d3d11/src/shaders.hlsl`. The recipe itself is WinUI's
`DropShadowRecipe.h`, with its documented heights: tooltip 16, flyout 32, dialog 128. **[source]**

Rows, tabs, panes, tiles and settings groups have no shadow. A dragged tab and a drag image use `bex-elevation-flyout`.

## 7. Icons

Files, folders, drives and known folders always use the real shell icon for the current theme and scale. Commands use Segoe Fluent Icons (`font-icons`) by codepoint, at 16 px, in the text color of the control, never the accent color.

- Chevrons are 12 px. Caption buttons, tab close and other dismiss glyphs are 10 px.
- Terminal, Storage, Home and Settings tabs use the glyph. Folder tabs use the shell icon of the folder. S3 tabs use Bex's bucket icon, the only custom icon, because Windows has none.
- Windows 10 has Segoe MDL2 Assets instead. All but two of these codepoints are in Microsoft's list of that font, with the same meaning. **[source]** Where Bex finds no Segoe Fluent Icons it draws `extract` as `U+E8DE` (MoveToFolder) and `hide` as `U+E890` (View). A test holds every glyph against the list, so a new one that Windows 10 lacks needs a substitute in `IconName::old_glyph`.

All 81 codepoints were compared by script with Microsoft's published list of 1,533 glyphs: code and name both match. **[source]**

| Name in the mockups | Codepoint | Microsoft name | Used for |
| --- | --- | --- | --- |
| `back` | `U+E72B` | Back | Back |
| `forward` | `U+E72A` | Forward | Forward |
| `up` | `U+E74A` | Up | Up one level |
| `refresh` | `U+E72C` | Refresh | Refresh, Rescan |
| `search` | `U+E721` | Search | Search box |
| `chevronRight` | `U+E974` | ChevronRightMed | Breadcrumb separator, submenu, collapsed node |
| `chevronDown` | `U+E972` | ChevronDownMed | Dropdown, expanded node |
| `chevronUp` | `U+E971` | ChevronUpMed | Sort ascending |
| `add` | `U+E710` | Add | New tab, New, Add S3 location, add an artist |
| `close` | `U+E8BB` | ChromeClose | Close window, close tab, dismiss, remove an artist |
| `minimize` | `U+E921` | ChromeMinimize | Minimize |
| `maximize` | `U+E922` | ChromeMaximize | Maximize |
| `restore` | `U+E923` | ChromeRestore | Restore down |
| `more` | `U+E712` | More | See more |
| `settings` | `U+E713` | Settings | Settings |
| `cut` | `U+E8C6` | Cut | Cut |
| `copy` | `U+E8C8` | Copy | Copy |
| `paste` | `U+E77F` | Paste | Paste |
| `rename` | `U+E8AC` | Rename | Rename |
| `share` | `U+E72D` | Share | Share |
| `delete` | `U+E74D` | Delete | Delete |
| `sort` | `U+E8CB` | Sort | Sort |
| `view` | `U+E8FD` | BulletedList | View |
| `grid` | `U+E8A9` | ViewAll | Large icons |
| `home` | `U+E80F` | Home | Home tab, Home |
| `folder` | `U+E8B7` | Folder | Folder tab when the shell icon is unavailable |
| `folderOpen` | `U+E838` | FolderOpen | Open file location |
| `newFolder` | `U+E8F4` | NewFolder | New folder |
| `cloud` | `U+E753` | Cloud | S3 tab, S3 location |
| `terminal` | `U+E756` | CommandPrompt | Terminal tab, Open in terminal |
| `storage` | `U+EB05` | PieSingle | Storage tab, Scan storage |
| `pc` | `U+EC4E` | ThisPC | This PC |
| `network` | `U+E968` | Network | Network |
| `mapDrive` | `U+E8CE` | MapDrive | Map network drive |
| `pin` | `U+E718` | Pin | Pin |
| `unpin` | `U+E77A` | Unpin | Unpin |
| `info` | `U+E946` | Info | Properties, information |
| `warning` | `U+E7BA` | Warning | Warning |
| `error` | `U+E783` | Error | Error, Retry prompt |
| `done` | `U+E930` | Completed | Finished operation |
| `check` | `U+E73E` | CheckMark | Checked menu item, check box |
| `openNew` | `U+E8A7` | OpenInNewWindow | Open, Open in new window |
| `openWith` | `U+E7AC` | OpenWith | Open with |
| `undo` | `U+E7A7` | Undo | Undo |
| `pause` | `U+E769` | Pause | Pause |
| `play` | `U+E768` | Play | Resume, play media |
| `stop` | `U+E71A` | Stop | Stop scan |
| `fullScreen` | `U+E740` | FullScreen | Quick Look full screen |
| `exitFullScreen` | `U+E73F` | BackToWindow | Quick Look exit full screen |
| `zoomIn` | `U+E8A3` | ZoomIn | Zoom in |
| `zoomOut` | `U+E71F` | ZoomOut | Zoom out |
| `fitPage` | `U+E9A6` | FitPage | Fit page |
| `filter` | `U+E71C` | Filter | Filter, column filter |
| `lock` | `U+E72E` | Lock | No access |
| `link` | `U+E71B` | Link | Copy as path, Copy S3 URI |
| `extract` | `U+F012` | ZipFolder | Extract here, Extract to |
| `compress` | `U+E7B8` | Package | Compress to |
| `paneRight` | `U+E90D` | DockRight | Preview pane toggle |
| `paneLeft` | `U+E90C` | DockLeft | Vertical tabs, collapse tab strip |
| `copyTo` | `U+F413` | CopyTo | Copy to |
| `quickLook` | `U+E7B3` | RedEye | Quick Look |
| `hide` | `U+ED1A` | Hide | Hidden items off |
| `appearance` | `U+E771` | Personalize | Settings: Appearance |
| `recent` | `U+E823` | Recent | Recent |
| `history` | `U+E81C` | History | Reopen closed tab |
| `upload` | `U+E898` | Upload | Upload to S3 |
| `download` | `U+E896` | Download | Download from S3 |
| `code` | `U+E943` | Code | Settings: Terminal |
| `clear` | `U+EA99` | Broom | Clear terminal |
| `selectAll` | `U+E8B3` | SelectAll | Select all |
| `group` | `U+E7C4` | TaskView | Group by |
| `newWindow` * | `U+E78B` | NewWindow | Open in new window |
| `disconnect` * | `U+E8CD` | DisconnectDrive | Disconnect a network drive |
| `eject` * | `U+F847` | Eject | Eject a removable drive |
| `shield` * | `U+EA18` | Shield | Continue as administrator |
| `tiles` * | `U+ECA5` | Tiles | Tiles view |
| `radio` * | `U+E915` | RadioBullet | Current choice in a menu |
| `volume` * | `U+E767` | Volume | Media preview: sound on |
| `mute` * | `U+E74F` | Mute | Media preview: sound off |
| `previous` * | `U+E892` | Previous | Media preview: previous |
| `next` * | `U+E893` | Next | Media preview: next |
| `music` * | `U+EC4F` | MusicNote | Media preview: a sound without a cover |
| `edit` * | `U+E70F` | Edit | Media preview: edit tags |

\* Not drawn in the mockups.

## 8. Component specs

States are listed as rest, hover, pressed, disabled. `transparent` means `subtle-fill-color-transparent`.

### Window frame

**Caption buttons.** 46 x 40, glyph 10. In File Explorer they are about 30 high, at the top of its bar. **[measured]** Bex keeps the full 40 on purpose: the whole column is a target, down to the edge of the bar, and
the glyphs line up with the tabs beside them. Rest transparent, hover `subtle-fill-color-secondary`, pressed `subtle-fill-color-tertiary`. Close: hover `bex-caption-close-fill` with a white glyph, pressed the same at 90%. **[inferred]** Glyph
`text-fill-color-disabled` when the window is inactive.

**Edges.** The top 8 px of a window that is not maximized belong to resizing, above the tabs and the caption buttons too. A press there never reaches what is below it.

**Tab, on top.** 32 high, 8 px from the top of the window, first tab 8 px from the left. Padding 10 left, 4 right. Icon 16, gap 8, label, close button 24 x 24 with a 4 px radius.

| State | Fill | Label |
| --- | --- | --- |
| Rest | none | `text-fill-color-secondary` |
| Hover | `layer-on-mica-base-alt-fill-color-secondary` | `text-fill-color-secondary`, close button appears |
| Selected | `layer-on-mica-base-alt-fill-color-default` | `text-fill-color-primary`, or `text-fill-color-secondary` while the window is inactive. Close button always shown |
| Dragged | `solid-background-fill-color-tertiary`, `bex-elevation-flyout` | `text-fill-color-primary` |
| Files dragged over it | as hover, then selects after 500 ms | |

- A 1 px divider, inset 8 at top and bottom, separates two tabs that are both unselected.
- Tabs narrower than 120 show the close button only on the selected tab.
- New tab `+` (glyph 12) and the chevron for other kinds: 32 x 24, 4 px apart, right after the last tab. Both stay visible when tabs scroll.

**Tab, down the side.** 32 high, 2 px apart, radius 4, padding 10 left. The strip sits on the backdrop, 4 px of padding on each side. Its head is as tall as the navigation row and holds the collapse
button and `+`. Collapsed, it is 48 wide with centered icons, and the tooltip shows the full path.

### Navigation row

Padding 8 left and right, 4 between items. Back, Forward, Up, Refresh: 32 x 32, radius 4, glyph 14: at 16 the arrows are heavier than the text beside them.

**Address bar.** 32 high, radius 4, fill `control-fill-color-default`, border 1 px `control-stroke-color-default`. Hover `control-fill-color-secondary`.
- Location icon 16 with 8 px before it. Each folder is a 24 px high button with 6 px side padding. The 16 x 24 chevron between folders is a separate button that opens a menu of subfolders.
- Editing: fill `control-fill-color-input-active`, 2 px bottom edge in `accent-fill-color-default`, text 12 / 16, all of it selected. The suggestion list is a menu, same width as the field, 4 px below it, at most 8 rows.

**Search box.** 240 wide, same field, 16 px search glyph, gap 8. Placeholder in `text-fill-color-secondary`. When it has text, a 24 px clear button appears at the right end.

### Command bar

Buttons are 32 high, radius 4, 8 px side padding, icon 16, gap 8, label 12 / 16. Icon-only buttons are 32 wide. 2 px between buttons. A 1 x 20 divider with 4 px each side separates groups.

| State | Fill | Content |
| --- | --- | --- |
| Rest | transparent | `text-fill-color-primary` |
| Hover, menu open, or toggled on | `subtle-fill-color-secondary` | same |
| Pressed | `subtle-fill-color-tertiary` | `text-fill-color-secondary` |
| Disabled | transparent | `text-fill-color-disabled` |

Commands that don't apply are disabled, not removed, so that positions stay learnable. Whole groups may change with the tab kind.

### Navigation pane

Rows have a 4 px margin at each side of the pane, radius 4. Chevron column 16, icon 16, gap 8. Children indent 16 per level. The chevron answers to a press in 24 px over the whole height of the row, and has a hover fill of
its own there, because it does something else than the row.

- **Rest, hover, selected:** transparent, `subtle-fill-color-secondary`, `subtle-fill-color-secondary`. Selected also has the 3 x 16 indicator, radius 2, `accent-fill-color-default`, at the left edge. The indicator doesn't slide.
- **Section header:** same row, 6 px extra space above, chevron and label. The label is regular weight.
- **Drive:** 36 high. First line: name, then free space in `text-fill-color-secondary`, right-aligned. Second line: a 3 px meter, 3 px below. A name that is too long is cut before its letter, never in it: "projects (\\file… (P:)". The free space goes before the name is cut, because the meter shows it too. "Not connected" goes when less than 64 px would be left for the name (more with larger text), and the crossed-out icon stays. The tooltip has the whole name.
- **Meter:** track `control-alt-fill-color-quarternary`, fill `accent-fill-color-default`, and `system-fill-color-critical` when 90% or more is used. Color is not the only signal: the free space is written above it.
- **Divider to the list:** none. The content layer's edge is enough. An 8 px wide zone over it resizes the pane.

### Column header

28 high, 1 px bottom divider, text `text-fill-color-secondary`, 8 px side padding per column. A 1 px divider inset 6 separates columns. The sort arrow is a 12 px chevron 4 px after the label: up for ascending, down for descending.
Hover `subtle-fill-color-secondary`, pressed `subtle-fill-color-tertiary`.

| Column | Default width | Smallest |
| --- | --- | --- |
| Name | The space that is left | 160 |
| Date modified | 156 | 48 |
| Type | 184 | 48 |
| Size | 92, right-aligned | 48 |
| Storage class (S3) | 148 | 48 |

The resize zone is 8 px wide, centered on the divider. These widths, and the smallest of Name, grow with Windows' text size.

While nobody has set widths, Type gives up its room first: it shrinks to 96 once Name would get narrower than 200, and is
left out below that. Widths that somebody set stay, and the list scrolls sideways when they need more room than there is.

### List row

Margin 4 left, 40 right: 24 that belong to the folder, for its menu and for the selection rectangle in a full list, and the scroll bar's lane of 16. Cells have 8 px side padding. Icon 16, gap 8. Name in `text-fill-color-primary`, other columns in `text-fill-color-secondary`.

| State | Look |
| --- | --- |
| Hover | `subtle-fill-color-secondary`, radius 4, on the same frame |
| Selected | `bex-selection-fill`. In a run of selected rows only the first and last have rounded corners |
| Selected, hover | `bex-selection-fill-hover` |
| Selected, focus elsewhere | `bex-selection-fill-inactive` |
| Focused by keyboard | 1 px `focus-stroke-color-outer` inside the row, radius 4. Independent of selection. Not drawn after a mouse click |
| Cut | Icon at 50%. The name stays readable |
| Hidden item | Icon at 50% |
| Drop target | `bex-selection-fill-hover` plus a 1 px inner border in `accent-fill-color-default` |
| Matched text | `bex-find-match-fill` behind the characters |

The inner ring of WinUI (`focus-stroke-color-inner`) is not used in rows: one line is enough on a flat list and reads as quieter.

**Folder size.** Empty until known. While counting it shows a running total with a plus, `12.4 GB+`, in the same secondary text. No spinner per row.

**Group header.** 32 high, chevron 12, label semibold, count in `text-fill-color-secondary` after 6 px. No line.

**Rename box.** 22 high, over the name, text on the same pixel as before. Radius 4, fill `solid-background-fill-color-quarternary`, 1 px `control-stroke-color-default`, 2 px bottom edge `accent-fill-color-default`. It grows with the text up to
the end of the Name column. Selected text is white on `system-accent-color`.

**Selection rectangle.** Fill `bex-marquee-fill`, 1 px `bex-marquee-stroke`, no radius.

**Drag image.** Up to three 32 px icons stacked with 4 px offsets, and for more than one item a count in an accent pill, 20 high. Below the pointer, a tooltip-style tag names the result: "Move to invoices-2026".

### Other views

| View | Cell | Picture | Text |
| --- | --- | --- | --- |
| Extra large icons | 272 wide | 256 | Two lines, centered |
| Large icons | 112 wide, 148 high for two lines | 96 | Two lines, centered, 4 px below |
| Medium icons | 88 wide | 48 | Two lines, centered |

Sizes between these, in steps of 16 px, follow the same rule: a cell is as wide as its picture and the padding, and at least 88. They stand at the left; what is left of the width belongs to the folder. List and Tiles aren't built.

Cells have 8 px padding and a 4 px gap. States match rows, but selected cells don't join. Thumbnails fit inside the square, keep their proportions, and have a 1 px `card-stroke-color-default` edge.

### Scroll bar

A 16 px lane. The thumb is 6 wide, radius 3, 3 px from the edge, at least 30 long, `control-strong-fill-color-default`. The whole lane accepts the pointer. It is always visible when there is something to scroll: in a folder
of 40,000 files, position is information. It doesn't expand or fade. While dragging in a sorted list, a tooltip beside the thumb shows the first visible item's group, date or first letter.

### Status bar

24 high, 12 px side padding, 16 between items, `text-fill-color-secondary`. Left: counts. Right: operations, free space, two 24 x 20 view buttons. The operations item is a button in `text-fill-color-primary` with a 64 px meter.

### Preview pane

1 px left divider. Header 44: icon 16, name in body strong, page count, a Details toggle (`info`, only for a single file) and an Open button, each 32 x 32 as in the toolbar. Then the stage: `layer-on-mica-base-alt-fill-color-secondary`, 12 px padding, content centered. The preview has all of that space until
Details is on. Then facts are below it: label column 88, value, 6 px between rows, 12 px padding, only as high as the facts there are. They come and go at once.
A folder or an archive has its total in one line above its list, `text-fill-color-secondary`, 12 px at the sides. Several items have their number, total size and types in the middle. Pages are white in both themes with a 1 px black 8% edge and `bex-elevation-tooltip`.

Facts never repeat what the list already shows. No toolbar: zoom is Ctrl+wheel, paging is scrolling.

### Card at the first start

A part of the window, not a floating thing: `surface-chrome`, so that it reads as one with the status bar below it and the content layer ends higher up. 1 px `divider-stroke-color-default` on top, no shadow, no radius. As wide as list
and preview pane together. This is the only form for something Bex offers by itself: one card, at the bottom, answered once. What a list has to say about its place stays above that list.

- Padding 16 left and right, 12 above and below. Columns: picture, text, the button of the row, "Not now". 16 px after the picture, 24 before the buttons, 8 between them. The buttons of all rows are as wide as the widest. Rows are 12 apart.
- First line in body strong, 2 px, then the second text in list text, `text-fill-color-secondary`, at most 640 wide. With two lines of it the card is 79 high. It grows with Windows' text size.
- The yes is the accent button, other buttons are plain. One accent button on the card, also with two rows.
- **Picture for Win+E:** two keys, "Win" and "E", 28 high and at least 28 wide, 4 px apart, 7 px side padding, radius 4, list text at weight 600. Fill `control-fill-color-default`, border `control-stroke-color-default`, bottom edge 2 px `control-strong-stroke-color-default`. The
  word, not the Windows logo: no icon font has to have it. Any other row has its 28 px icon in the same column.
- Narrower than 760, the buttons go below the text, 12 px under it and in line with it: the yes, then "Not now". With two rows, "Not now" is below the last one. The picture then has 8 px after it, and the card is 123 high with two lines of text.
- The operations flyout keeps its 8 px above the card instead of the status bar, so it never covers a button.

### Quick Look

- Width is the smaller of 1,000 and the window minus 80. Height is the smaller of 640 and the window minus 160. For one picture or video it shrinks to fit the media, down to 480 x 320. Centered over the window.
- `solid-background-fill-color-quarternary`, 1 px `surface-stroke-color-default`, radius 8, `bex-elevation-dialog`. The window behind is not dimmed, because its list stays live.
- It is drawn inside the window, so opening it creates no window. If a preview needs a child window of its own (WebView2), hide that child while a menu covers it.
- Header 44: icon, name, "Item 2 of 3" when several are selected, then Previous, Next, a divider, "Open with PowerPoint", Full screen, Close. The stage uses `solid-background-fill-color-base`. Footer 28: page or slide, size, date.
- Presentations and documents show 120 x 67 page thumbnails at the left. The current one has a 2 px `accent-fill-color-default` outline, 1 px outside it.

### Menus

- 2 px padding above and below, `solid-background-fill-color-quarternary`, 1 px `surface-stroke-color-flyout`, radius 8, `bex-elevation-flyout`. Width follows the content, 180 to 456.
- Item: 28 px shape, radius 4, margin 2 above and below and 4 at the sides, 10 px side padding, 16 px icon slot, gap 12, label 14 / 20. The slot is reserved in every item once one item of the menu has an icon or a mark, so labels align; a menu without any has no slot **[measured]**. A menu with marks and icons has a slot for each **[measured]**.
- Shortcut: in a column of its own whose left edges align, as in File Explorer **[measured]**, 12 px, `text-fill-color-secondary`, at least 24 px from the label. Submenu chevron: 12 px.
- Highlighted with the pointer: `subtle-fill-color-secondary`. Highlighted with a key: the focus ring and no fill, around the whole 32 px line from edge to edge, and around the shape of a verb, as in File Explorer **[measured]**. An item whose submenu has the keyboard keeps the fill. Keys pass greyed out items by, unless the menu has no others **[measured]**. Pressed `subtle-fill-color-tertiary`. Checked: `E73E` in the icon slot. One of a set: `E915` in the slot.
- Separator: 1 px, full width, 4 px above and below, so that the next item is 41 px down, as in the menus of File Explorer **[measured]**.
- The file menu starts with a row of verbs: Cut, Copy, Rename, Share, Delete. Each is a 56 x 48 shape with a 16 px icon, 5 px, and a 12 px label. They stand 60 apart from the left, whatever the width of the menu, so that Cut and Copy are always at the same place **[measured]**. A name that needs more room moves all of them further apart. Left and Right move in it.
- A submenu whose items are looked up shows once they are there. After `bex-duration-submenu-note` it shows "Loading…" until then, and "Nothing here" when there are none.
- Menus open at the pointer, or 2 px below their button, left edges aligned. They stay inside the window, 8 px from its edge, because GPUI can't draw outside it. Where there is no room they open to the other side of the pointer or the button, as in Windows. A menu taller than the window scrolls.
- A submenu overlaps its parent by 5 px, and its top edge is level with its item **[measured]**.

### Tooltip

`solid-background-fill-color-quarternary`, 1 px `surface-stroke-color-flyout`, radius 4, `bex-elevation-tooltip`, padding 9, 6, 9, 8 (left, top, right, bottom) **[source]**, 12 / 16, at most 320 wide. The shortcut follows the name: "Refresh (F5)".

### Dialog

- 320 to 548 wide **[source]**, 680 for the conflict table. `bex-elevation-dialog`, radius 8, 1 px `surface-stroke-color-default`. Behind it, `smoke-fill-color-default`.
- Content: 24 padding, `solid-background-fill-color-quarternary`. Title 20 / 28 semibold, 12 below it, body 14 / 20.
- Buttons: 24 padding, `solid-background-fill-color-base`, equal widths, 8 apart. The main action comes first and is the only accent button. Cancel is last.

### Controls

| Control | Spec |
| --- | --- |
| Button | 32 high, 11 px side padding, radius 4, 14 / 20. Fill `control-fill-color-default`, `-secondary`, `-tertiary`, `-disabled`. Border `control-stroke-color-default` with a bottom edge of `control-stroke-color-secondary` in light, a top edge in dark |
| Accent button | Fill `accent-fill-color-default`, `-secondary`, `-tertiary`, `-disabled`. Text `text-on-accent-fill-color-primary`. Border `control-stroke-color-on-accent-default`, bottom edge `control-stroke-color-on-accent-secondary` |
| Text box | 32 high, 10 px side padding. Border as a button, bottom edge `control-strong-stroke-color-default`. Focus: `control-fill-color-input-active` and a 2 px accent bottom edge |
| Combo box | A button with 12 px left padding and a 12 px chevron 14 px from the right **[measured]**. Its list is a menu whose current item covers the box: items 36 high, the current one with a fill and a 3 x 16 accent bar at its left |
| Toggle | 40 x 20, knob 12. Off: `control-alt-fill-color-secondary`, border `control-strong-stroke-color-default`, knob `text-fill-color-secondary`. On: `accent-fill-color-default`, knob `text-on-accent-fill-color-primary` |
| Check box | 20 x 20, radius 4, glyph 12. Off as the toggle. On: accent fill |
| Info bar | Radius 4, 12 px padding, icon 16, gap 10. Success, caution and critical backgrounds with the matching icon color |
| Focus ring | 2 px `focus-stroke-color-outer` on the control's edge, 1 px `focus-stroke-color-inner` inside it. Only after keyboard input |

### Operations flyout

380 wide, 12 px from the right, 8 px above the status bar. Header 40, body strong. Each operation: icon 16, title, pause and cancel as 24 px buttons, a 3 px meter, then one line with amount and speed on the left and time left on the right. 1 px divider between
operations. At most 5 are visible, then it scrolls.

### Storage tab

- **Headline:** 20 / 28 semibold, "405 GB used, 71.4 GB free", then one line of facts on the same baseline.
- **Bar:** 8 px, full width, 2 px gaps, categories by size, free space last in `control-alt-fill-color-quarternary`.
- **Legend:** 10 px squares, name, size. Each entry filters the map.
- **Treemap:** squarified, two levels. A folder has a 22 px label above its tiles: name in semibold, size after it. Tiles have a 1 px gap and radius 2. Padding 6 at the sides, 3 above.
  - A tile shows its name when it is wider than 58 and taller than 20, and its size when taller than 38.
  - Items that would be smaller than 24 x 24 join into one tile: "88 smaller items". Never more than 400 tiles.
  - Hover or focus: 2 px `focus-stroke-color-outer` inside the tile with a 1 px `focus-stroke-color-inner` line inside that. The matching row in the list highlights too.
- **Largest items:** 296 wide, rows 42 high. A 4 x 28 category bar, name, folder, size. Hidden when the content is under 900 wide.
- The tile tooltip has the name, folder, size with its share of used space, and date.

### Terminal tab

Text inset 12 left and 8 top. Colors are Windows Terminal's own schemes: Campbell in dark (`#0C0C0C`, `#CCCCCC`) and One Half Light in light (`#FAFAFA`, `#383A42`). **[source]** The scroll bar is the list's. The caret is a 1 px bar.

### Command palette

600 wide, 44 from the top, centered. Flyout surface, 14 / 20. Field 44 high with no border of its own and a 1 px divider below. Rows 36 high, radius 4, 4 px margin, icon 16, gap 12, shortcut on the right. The selected row uses `bex-selection-fill`. Matched letters are
semibold. At most 8 rows.

### Home

12 px padding. Section names in body strong, 36 high, with a chevron. Drives and pinned items sit in a grid of equal columns, at least 240 wide, 4 px apart. Drive: 40 px icon, name, 8 px meter, free space. Pinned: 32 px icon, name, folder. No borders or
fills until hover, which is `subtle-fill-color-secondary`. Recent is the normal list with a Location column.

### Settings

One page for each section, at most 760 wide, 24 px padding. Section names in body strong. Each group is `card-background-fill-color-default` with a 1 px `card-stroke-color-default` edge and radius 4. Rows are at least 52 high, 16 px side padding, control on the right. Explanations are 12 / 16
in `text-fill-color-secondary`, and only where the name isn't enough.

## 9. Density and scale

Row height is one setting with three values. It changes list rows and navigation rows, and nothing else. Text stays 12 px, times Settings > Accessibility > Text size in Windows.
A larger text size makes rows and menu items taller by as much as their line of text grew. Tabs, the navigation row and the command bar keep their height.

At 125%, 150% and 200%, multiply everything, then round positions to whole device pixels. Never scale a rendered bitmap: ask for shell icons at the real size (16 px at 150% is a 24 px icon).

## 10. Motion

The question for each row is "how often, and what would be lost without it?" Anything done a hundred times a day doesn't move.
What is done tens of times a day moves barely or not at all. An animation never keeps back what the person asked for.

### What moves

| Trigger | What changes | Duration | Easing | Why |
| --- | --- | --- | --- | --- |
| Tooltip, first one | Opacity 0 to 1, 2 px from the target, after the delay below | `bex-duration-tooltip-in` 120 ms | `bex-ease-out` | Nobody asked for it, so it comes softly |
| Dialog opened with the mouse | Opacity 0 to 1, dialog and smoke together | `bex-duration-dialog-in` 160 ms | `bex-ease-out` | The window changes mode. This is rare |
| Dialog closes with the mouse | Opacity to 0 | `bex-duration-dialog-out` 100 ms | `bex-ease-out` | Faster out than in |
| Operations flyout opens by itself | Opacity 0 to 1, 8 px up | `bex-duration-dialog-in` 160 ms | `bex-ease-out` | The person didn't ask for it, so it must be seen arriving. Opened with a click it is there at once |
| Folder opened in the treemap with the mouse | The folder's rectangle grows to fill the map, labels appear at the end | `bex-duration-drill` 180 ms | `bex-ease-in-out` | Shows that the new map is the inside of that rectangle. The one orchestrated moment |
| Treemap, back up | The reverse | `bex-duration-drill-out` 140 ms | `bex-ease-in-out` | Same, faster |
| Card of the first start, only when it comes after the first frame | Opacity 0 to 1, in place. The list has its new height at once | `bex-duration-dialog-in` 160 ms | `bex-ease-out` | The person didn't ask for it, so it must be seen arriving. Usually it is in the first frame, and nothing moves |
| Tab dragged past another | The other tab slides to its new place | `bex-duration-move` 120 ms | `bex-ease-in-out` | Shows which tab made room |
| Field for another artist added to the tags | Opacity 0 to 1, in place. The form has its new height at once | `bex-duration-move` 120 ms | `bex-ease-out` | Shows which field is new. It can be typed in from the first frame |
| Pinned folder dragged and let go | It settles from where the pointer held it, and the rows between make room | `bex-duration-move` 120 ms | `bex-ease-out` for the one that was held, `bex-ease-in-out` for the others | Shows where it went, and which rows moved. Nothing moves with the menu or the keys |
| Tab opened, with the mouse or a key | Only the strip: the tab grows to its width from 0 and the others make room, while it fades in and comes up 12 px from the edge. With room to spare it gets 5% too wide and comes back. Down the side it grows in height and comes in 16 px from the left | `bex-duration-tab-in` 180 ms | `bex-ease-pop` | The owner asked for it (29 Dec 2026): a little fun, and it shows where the new tab went. Its content is there on the next frame and takes keys |
| Tab closed, with the mouse or a key | Only the strip: a picture of the tab shrinks and fades the way it came, and the others move up. Tabs that get wider or narrower do it at the same pace | `bex-duration-tab-out` 120 ms | `bex-ease-out` | Shows which tab went. Its content is gone on the next frame, and the picture takes no click and no drop |
| Toggle clicked | Knob slides | `bex-duration-move` 120 ms | `bex-ease-out` | Shows state |
| Progress changes | Meter width follows the real value, blended over 100 ms | continuous | linear | Constant motion has no reason to accelerate |
| Waiting, unknown length | A third of the bar crosses it every 1,200 ms, starting after 300 ms | loop | linear | Says "still working". Never shown for fast folders |

### What doesn't

| Trigger | Behaviour |
| --- | --- |
| The window when Bex starts | There at once, empty, and filled in one step. Windows' own opening animation would run in a window that is about to be replaced: see [ux-spec](ux-spec.md#until-the-window-can-be-drawn). A further window of a running Bex opens as Windows likes |
| Going to a folder, back, forward, up, refresh | New content on the next frame it is ready |
| Selection, focus ring, marquee, keyboard movement | Next frame |
| Hover and press on anything | Next frame. The fill changes, nothing scales |
| Switching tabs, and the content of one that opens or closes | Next frame |
| The tabs that a window opens with, also those of the last time | In the first frame, in their places |
| Quick Look, palette, address edit, search, rename | Next frame, both ways |
| Menu, submenu or flyout, opened with the mouse or a key | Complete in its first frame, in its place. It hangs at the pointer or its button, which says well enough where it came from |
| The same, dismissed by a press elsewhere or a key | Gone in the next frame |
| Dialog opened or answered by keyboard | Next frame |
| Card of the first start: answered, undone or closed | Next frame, with the mouse too. The new text is the feedback |
| Choosing a menu item | The menu disappears at once: the command is the feedback |
| A second tooltip within 1 second of the last | No delay, no fade |
| Tooltip leaves | At once |
| Preview pane, navigation pane, side tabs, tree nodes, groups | Open and close at once. Animating width would lay out the list on every frame |
| Scrolling | Follows the wheel and thumb directly |
| Storage map during a scan | Redraws at most twice a second, with no morphing between layouts |

### What waits

These are not animations. The pointer passes over many things on its way, and a wait keeps them from opening by accident.

| Trigger | How long | Why so long |
| --- | --- | --- |
| Tooltip, first one | `bex-duration-tooltip-delay` 400 ms on the control | What Windows itself calls resting (`SPI_GETMOUSEHOVERTIME`). Crossing a button takes a fraction of it. With a tooltip showing, or within a second after it, the next one doesn't wait |
| Tooltip of an item in the list | 1 second | In a list the pointer is always on something |
| Submenu | `bex-duration-submenu-rest` 120 ms, still on its item for opening it, and on another item for closing it. A click doesn't wait | Going down a menu passes an item in less, or doesn't stop on it: more than 2 px up or down starts the wait again. Along the item is the way into the submenu, so that doesn't |
| Stopping on another item on the way into an open submenu | `bex-duration-submenu-hold` 200 ms | Closing what the person is about to reach costs more than closing it late |
| "Loading…" in a submenu whose items are looked up | `bex-duration-submenu-note` 150 ms after it would have opened | Usually the items are there first, and a line that goes at once is a flash. The lookup starts when the pointer has been still for 40 ms, so the wait covers a part of it |

### Rules for building it

- **No scale, and no motion for menus.** The brief asked for menus that grow from 96% to 100%, and 0.1.5 faded them in over 140 ms with 4 px of travel. Measured there, a menu that a right-click opened showed first after 32 ms and was complete only after 171, and one that a key opened was complete in its first frame. A menu is opened up to a hundred times a day, so the mouse gets what the key had.
- `bex-ease-out` is close enough to GPUI's `ease_out_quint()`: the largest difference is 1.7% of the travel. `bex-ease-in-out` needs a cubic-bezier function; the GPUI guide has one.
- `bex-ease-pop` is `cubic-bezier(0.3, 1.4, 0.6, 1)`. Only for tabs that arrive.
- GPUI has no exit animation. Keep the closing dialog for its 100 ms, but give up its focus and pointer area on the first frame.
- Each animated frame renders the view that contains it. Put each dialog, tooltip and meter in its own entity.
- An interrupted animation continues from where it is. A dialog dismissed while it opens fades from the opacity it has reached: `bex_ui::motion::Entrance` remembers it.
- The durations are the constants of `bex_ui::motion`. A test there compares them with these tables, and the gallery lists them.
- **Animation effects off** in Windows: read `SPI_GETCLIENTAREAANIMATION` at startup and on `WM_SETTINGCHANGE`, and call `cx.set_reduce_motion(true)`. Every row in the first table then happens at once. What waits still waits. The waiting bar becomes a still, full-width bar at 50% opacity.
- The text caret blinks at `GetCaretBlinkTime` and stops after 5 seconds without input, so an idle window draws nothing.

For comparison, WinUI uses 83, 167 and 250 ms with a `0, 0, 0, 1` curve, and waits 800 ms before a tooltip. **[source]** Bex is faster because these are tools, not transitions.

## 11. What we learned from others

What the products say about themselves was read on their sites on 2026-12-23. Lines marked * are my own knowledge of the product.

| Product | What is good about it | In Bex | When |
| --- | --- | --- | --- |
| File Pilot | Starts so fast that a user calls it "almost like bringing it to foreground". 2.46 MB installer | The first frame shows the window and the last folder. Icons, sizes and previews arrive later | v1 |
| | One palette that searches every action | Ctrl+Shift+P, also for tabs, folders and paths | v1 |
| | An inspector that previews without opening | Preview pane and Quick Look, with far more formats | v1 |
| | Any arrangement of panels | One split, two lists side by side | Later |
| | Rename many files at once, live | F2 on several items numbers them. A pattern editor with a live list | v1, later |
| Files | Row sizes from 24 to 48 in its source code | Three row heights | v1 |
| | Tags across folders* | Not planned. Tags kept outside the file system get lost | No |
| OneCommander | Miller columns for deep folders | A Columns view | Later |
| | Tabs that survive a restart | On by default. Only the visible tab loads at start | v1 |
| | Cached folder sizes | Sizes from the Storage index, shown in the list | v1 |
| | Notes and to-dos in folders | Not planned. It isn't a file manager's job | No |
| Directory Opus | Copies wait in a queue | Operations on the same drive wait for each other, with "Start now" | v1 |
| | Prints and exports folder listings | "Copy as path" on a selection. Export to CSV | v1, later |
| | Everything can be configured* | A warning, not an idea. Bex has a few short pages of settings | |
| Finder Quick Look | Space opens, Space closes. Arrows move to the next file while it stays open | The same, and the list behind stays live | v1 |
| | Full screen | Full screen button and F11 | v1 |
| | Slideshow | | Later |
| Everything | Results for every keystroke, over the whole drive | Search uses the same file index as Storage when it exists | v1 for the current drive |
| WizTree | Reads the NTFS file table directly, so a whole drive takes seconds | The Storage scan does the same when it has permission, and walks folders when not | v1 |
| | A flat list of the largest files beside the map | "Largest items" | v1 |
| | Dense technical chrome around the map* | Headline first, then the map. One question at a time | v1 |

## 12. Mockups

Each is `mockups/<name>.html`, with `.light.png` and `.dark.png` at 1440 x 900. Add `#dark` to the address for the dark theme. They are static: Mica is a flat stand-in color, icons are simple drawings in place of the
real glyphs and shell icons, and the Mac shows its own font instead of Segoe UI Variable. Where a picture and this document differ, this document is right.

| Name | Shows |
| --- | --- |
| `main-window` | Downloads, grouped by date, with the preview pane |
| `vertical-tabs`, `vertical-tabs-collapsed` | Tabs down the side, 200 and 48 wide |
| `quick-look` | A presentation over the list |
| `storage` | The treemap, ranked list and hover details |
| `s3`, `s3-add-location` | A bucket that is still loading, and the form |
| `terminal` | PowerShell in the current folder |
| `home` | Drives, pinned, recent |
| `menus` | The file menu for an archive and the View menu, shown together only for reference |
| `states` | Every row state, labelled |
| `operations` | The flyout and the conflict dialog, shown together. In the app the smoke covers the flyout too |
| `settings`, `command-palette` | |
| `first-start` | The card at the first start in its states: five windows of 1180 x 760 and one of 640 x 560, on a page of 2456 x 2472 |

To change them, edit `mockups/build/*.mjs` and run `node build.mjs --render`. `tokens.css` is written by `mockups/build/tokens.py`.

## 13. What I changed after looking at the renders

**The accessory I removed:** the preview pane had a toolbar with zoom, fit and page buttons. The wheel already does all of it, and without the toolbar the page is the only thing in the pane.

| First version | Now | Why |
| --- | --- | --- |
| A "Loading more" row at the end of the S3 list | A 2 px bar under the column header, and words in the status bar | A row that isn't a file breaks counting, End and Select all |
| Preview facts repeated type, size and date | Only pages, author and date created | The list next to it already says the rest |
| Search button in the terminal toolbar and in the search box | Search box only | Two doors to one room |
| Conflict dialog with Continue and Cancel | "Decide later" added | Otherwise 211 files wait for a decision about 3 |
| Treemap in two thirds of the tab, long legend that ran off the edge | Larger map, shorter legend | It is the one loud screen, so it gets the space |
| 405 GB used, but tiles that add up to 403 | "2.2 GB in 3 folders couldn't be read" | A total that doesn't add up looks like a bug |
| White text on the ochre, teal and dark blue tiles | Dark ink where it reads better, and a slightly deeper blue | Three labels were under 4.5:1 |
| Apps in red, next to a red "drive full" meter | Brown | Red is for problems |
| Navigation pane 232 wide | 248 | "Local Disk (C:)" and its free space wrapped |
| Menu rows 30 high | 32 | WinUI's own pitch. Two pixels were not worth being different |
| Tab title "nightly - backups-prod" | "nightly" | The icon says it is a bucket, and the tooltip has the full path |
| Rows under the selection rectangle looked unselected | Selected as it touches them | It is what happens |
| Settings combo boxes in three widths | One width | They lined up on one side only |
| Three lines of small text on the card of the first start | Two | The third was two words, and the card changed its height after the yes |
| Two accent buttons when that card has two rows | One | They shouted louder than the list |
| An 83 ms fade on every hover | None | GPUI redraws the whole toolbar for each step, and nobody would notice it is gone |

**Considered and left out:** size bars behind each row, cards on Home, a speed graph in the operations flyout, a dimmed background behind Quick Look, and colored folder icons.

## 14. Sources

| What | Where |
| --- | --- |
| Colors, control metrics, tab, menu, tooltip and dialog sizes, durations, shadow recipe | `microsoft/microsoft-ui-xaml`, `main` at `e054820941a625079c033fa95272e1951ccc9cb7` |
| Type ramp, geometry, layering, Mica, motion guidance, Segoe Fluent Icons list | `MicrosoftDocs/windows-dev-docs` |
| Shortcuts | Keyboard shortcuts in Windows, support.microsoft.com |
| Terminal colors | `microsoft/terminal`, `defaults.json` |
| Row sizes of the Files app | `files-community/Files` |
| GPUI behaviour | The commit pinned in [`../research/gpui.md`](../research/gpui.md) |

### To confirm on the VM

1. Row heights in 24H2, default and compact.
2. That Mica Alt from GPUI matches Explorer's tab strip in both themes.
3. The accent ramp from `UISettings` for the default blue.
4. That Segoe UI Variable Small is what 12 px text should use, and that `tnum` works in it.
5. Close button pressed color.
6. Shadow strength against a real WinUI menu.
