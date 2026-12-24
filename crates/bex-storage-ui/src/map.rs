//! The map: a rectangle for each item, as large as the room it takes.
//!
//! Hundreds of tiles are one canvas, not hundreds of elements. [`Tiles`] paints them and is only drawn again when the
//! board or the size of the window changes; the ring around a tile and its tooltip are drawn over it by [`MapView`], so
//! moving the pointer never paints the tiles again. The width of a text is measured once. Making a window smaller cuts
//! names off without shaping them anew, and a resize costs little more than the arithmetic of the layout.
//!
//! While the size changes, every tile stays where it is in relation to the others. They are laid out anew when the person
//! has let go of the window's edge, or holds it still.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use bex_platform::Format;
use bex_scan::{
    Category, NodeId, Tree,
    map::{self, Direction, MapStyle, Rect, Tile, TileKind},
};
use bex_ui::{
    ActiveTheme as _, Colors, ControlExt as _, Elevation, ElevationExt as _, GROUP_LABEL, LIST,
    Sentence, Theme, ThemeMode, TypeExt as _, TypeStyle, metrics, motion, name_from_left,
};
use bex_workbench::{
    actions::{
        Activate, MoveDown, MoveFirst, MoveLast, MoveLeft, MoveRight, MoveUp, ShowContextMenu,
    },
    context,
};
use gpui::{
    AppContext as _, Bounds, ContentMask, Context, Corners, Entity, EventEmitter, FocusHandle,
    Font, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Point, Render, Role, ShapedLine, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Task, TextAlign, TextRun,
    TruncateFrom, Window, accesskit, anchored, canvas, deferred, div, fill, outline, point, px,
    size,
};

use crate::{
    board::{Board, Details},
    picture::{Picture, Target},
    text,
};

/// Text on a tile: 6 from the sides, 3 from the top (design-language.md, section 8).
const PADDING: Point<Pixels> = point(px(6.), px(3.));
/// A folder's name starts further out than those of its tiles, which shows what contains what.
const LABEL_PADDING: Pixels = px(2.);
/// Between a folder's name and its size.
const LABEL_GAP: Pixels = metrics::SPACE_S;
/// A tile that is wider than this and higher than the next has its name on it.
const NAME_FITS: (f32, f32) = (58., 20.);
const SIZE_FITS: f32 = 38.;
/// How long the pointer rests on a tile before the details show.
const DETAILS_DELAY: Duration = Duration::from_millis(100);
/// How far from the pointer they are.
const DETAILS_OFFSET: Point<Pixels> = point(px(12.), px(20.));
/// What is left of the colour of everything that is not of the category that was chosen.
pub const FADED: f32 = 0.25;
/// A size that didn't change for so long is the one the person wanted.
const SIZE_SETTLES: Duration = Duration::from_millis(150);
/// A step of an edge that somebody drags is smaller. A window that is maximized makes a larger one, and only one.
const LARGE_STEP: Pixels = px(64.);

/// What a person did on the map. The tab does the rest.
pub enum MapEvent {
    Select(Option<Target>),
    /// Double click or Enter.
    Open(Target),
    /// The menu for what is selected, at a point of the window.
    Menu {
        at: Point<Pixels>,
        by_keyboard: bool,
    },
}

/// The tiles as they are drawn.
#[derive(Default)]
pub struct Laid {
    pub tiles: Vec<Tile>,
    /// Of the map in the window.
    pub bounds: Bounds<Pixels>,
    /// Version of the picture, scale of the screen and of texts.
    made_for: Option<(usize, u32, u32)>,
    /// While the size changes: the tiles that were laid out last and where. Those that are drawn are stretched from them.
    settled: Option<(Vec<Tile>, Rect)>,
    /// When the size changed last.
    resized: Option<Instant>,
    /// The size stays as it is now.
    has_settled: bool,
    lines: Lines,
    /// What the lines were shaped for. Another theme has other colours.
    lines_for: Option<(ThemeMode, u32)>,
    /// The tiles in the accessibility tree, while something reads it.
    nodes: Vec<(accesskit::NodeId, Target)>,
    /// How to get to the next board.
    next_zoom: Option<Zoom>,
    zoom: Option<Zooming>,
}

/// The movement that shows how two maps belong together: design-language.md, section 9. Only for the mouse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom {
    /// The folder at this place of the old map grows to fill the new one.
    Into(NodeId),
    /// The map becomes the tile of this folder.
    OutOf(NodeId),
}

/// A movement that runs.
struct Zooming {
    /// The tiles of the map that is left.
    old: Vec<Tile>,
    /// Where the folder is on the map of what contains it.
    folder: Rect,
    into: bool,
    since: Instant,
}

impl Zooming {
    /// How far it is, from 0 to 1. `None` when it is over.
    fn progress(&self, now: Instant) -> Option<f32> {
        let whole = if self.into {
            motion::DURATION_DRILL
        } else {
            motion::DURATION_DRILL_OUT
        };
        let gone = now.saturating_duration_since(self.since);
        (gone < whole).then(|| motion::ease_in_out(gone.as_secs_f32() / whole.as_secs_f32()))
    }
}

/// A rectangle of the way from one to another.
fn between(from: Rect, to: Rect, t: f32) -> Rect {
    let mix = |from: f32, to: f32| from + (to - from) * t;
    Rect::new(
        mix(from.x, to.x),
        mix(from.y, to.y),
        mix(from.w, to.w),
        mix(from.h, to.h),
    )
}

/// Where a tile of `whole` is when all of `whole` is drawn in `place`.
fn moved(tile: Rect, whole: Rect, place: Rect) -> Rect {
    let (x, y) = (place.w / whole.w, place.h / whole.h);
    Rect::new(
        place.x + (tile.x - whole.x) * x,
        place.y + (tile.y - whole.y) * y,
        (tile.w * x).max(0.),
        (tile.h * y).max(0.),
    )
}

type Lines = HashMap<(SharedString, bool, Ink), ShapedLine>;

/// The colour of a text, as something that can be compared.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Ink {
    On(Category, bool),
    Label(bool),
    LabelSize(bool),
}

impl Laid {
    fn target_of(tile: &Tile) -> Target {
        match tile.kind {
            TileKind::Rest { .. } => Target::Rest(tile.node),
            TileKind::Item | TileKind::Group => Target::Item(tile.node),
        }
    }

    fn tile_of(&self, target: Target) -> Option<&Tile> {
        self.tiles.get(index_of(&self.tiles, target)?)
    }

    /// See [`nearest`].
    fn nearest(&self, target: Target, tree: &Tree) -> Option<usize> {
        nearest(&self.tiles, target, tree)
    }

    fn tile_at(&self, position: Point<Pixels>) -> Option<&Tile> {
        let at = position - self.bounds.origin;
        let tile = map::tile_at(&self.tiles, at.x.into(), at.y.into())?;
        self.tiles.get(tile)
    }

    /// Where a tile is in the window.
    fn bounds_of(&self, tile: &Tile) -> Bounds<Pixels> {
        self.in_window(tile.rect)
    }

    fn in_window(&self, rect: Rect) -> Bounds<Pixels> {
        let Rect { x, y, w, h } = rect;
        Bounds::new(self.bounds.origin + point(px(x), px(y)), size(px(w), px(h)))
    }
}

fn index_of(tiles: &[Tile], target: Target) -> Option<usize> {
    tiles
        .iter()
        .position(|tile| Laid::target_of(tile) == target)
}

/// The tile that shows an item, also when the item has none of its own because it is part of something larger, or
/// because the map goes straight to what is in it.
fn nearest(tiles: &[Tile], target: Target, tree: &Tree) -> Option<usize> {
    let item = match (index_of(tiles, target), target) {
        (Some(tile), _) => return Some(tile),
        (None, Target::Item(item)) if tree.is_live(item) => item,
        _ => return None,
    };
    let around = tree
        .ancestors(item)
        .find_map(|folder| index_of(tiles, Target::Item(folder)));
    around.or_else(|| own_tile(tiles, item, tree))
}

/// The tile that is all of an item: its own, or the group with it in the label. Below `Users\sam` is all of `Users`.
fn own_tile(tiles: &[Tile], item: NodeId, tree: &Tree) -> Option<usize> {
    index_of(tiles, Target::Item(item)).or_else(|| {
        tiles.iter().position(|tile| {
            tile.kind == TileKind::Group && tree.ancestors(tile.node).any(|up| up == item)
        })
    })
}

/// Fill and ink of a category.
pub fn colors_of(category: Category, colors: &Colors) -> (Hsla, Hsla) {
    match category {
        Category::Documents => (
            colors.bex_category_documents,
            colors.bex_category_documents_ink,
        ),
        Category::Pictures => (
            colors.bex_category_pictures,
            colors.bex_category_pictures_ink,
        ),
        Category::Media => (colors.bex_category_media, colors.bex_category_media_ink),
        Category::Archives => (
            colors.bex_category_archives,
            colors.bex_category_archives_ink,
        ),
        Category::Apps => (colors.bex_category_apps, colors.bex_category_apps_ink),
        Category::Code => (colors.bex_category_code, colors.bex_category_code_ink),
        Category::Other => (colors.bex_category_other, colors.bex_category_other_ink),
    }
}

/// The canvas with the tiles.
struct Tiles {
    picture: Entity<Picture>,
    laid: Rc<RefCell<Laid>>,
    format: Arc<dyn Format>,
    /// Waits for the size to stay as it is.
    settling: Option<Task<()>>,
}

impl Tiles {
    fn new(
        picture: Entity<Picture>,
        laid: Rc<RefCell<Laid>>,
        format: Arc<dyn Format>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut shown = 0;
        cx.observe(&picture, move |_, picture, cx| {
            let version = picture.read(cx).version();
            if version != shown {
                shown = version;
                cx.notify();
            }
        })
        .detach();
        Self {
            picture,
            laid,
            format,
            settling: None,
        }
    }

    fn lay_out_when_settled(&mut self, cx: &mut Context<Self>) {
        self.settling = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SIZE_SETTLES).await;
            this.update(cx, |this, cx| {
                this.laid.borrow_mut().has_settled = true;
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Render for Tiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (picture, laid) = (self.picture.clone(), self.laid.clone());
        let format = self.format.clone();
        let this = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let picture = picture.read(cx);
                let version = picture.version();
                let board = picture.board().cloned();
                let only = picture.only();
                let theme = cx.theme();
                let now = cx.background_executor().now();
                let (zoom, is_stretched) = {
                    let mut laid = laid.borrow_mut();
                    let is_stretched =
                        laid.lay_out(board.as_ref(), version, bounds, &theme, window, now);
                    let zoom = laid.zoom.as_ref().and_then(|zoom| zoom.progress(now));
                    if zoom.is_none() {
                        laid.zoom = None;
                    }
                    (zoom, is_stretched)
                };
                if is_stretched {
                    this.update(cx, Self::lay_out_when_settled).ok();
                }
                if zoom.is_some() {
                    window.request_animation_frame();
                }
                Painting {
                    zoom,
                    board,
                    only,
                    laid,
                    theme,
                    format,
                }
            },
            |bounds, painting, window, cx| {
                let since = log::log_enabled!(log::Level::Trace).then(Instant::now);
                painting.paint(bounds, window, cx);
                if let Some(since) = since {
                    log::trace!("painted the map in {} \u{b5}s", since.elapsed().as_micros());
                }
            },
        )
        .size_full()
    }
}

impl Laid {
    /// Makes the tiles for a size of the map, if they aren't there yet. True when it only stretched them, so that they
    /// have to be laid out anew once the size stays as it is.
    fn lay_out(
        &mut self,
        board: Option<&Arc<Board>>,
        version: usize,
        bounds: Bounds<Pixels>,
        theme: &Theme,
        window: &Window,
        now: Instant,
    ) -> bool {
        let scale = window.scale_factor();
        let text_scale = theme.fonts.scale.to_bits();
        let lines_for = Some((theme.mode, text_scale));
        if self.lines_for != lines_for {
            self.lines_for = lines_for;
            self.lines.clear();
        }
        let made_for = Some((version, scale.to_bits(), text_scale));
        let is_same = self.made_for == made_for;
        let before = std::mem::replace(&mut self.bounds, bounds).size;
        let same_size = before == bounds.size;
        let is_due = std::mem::take(&mut self.has_settled) && self.settled.is_some();
        if is_same && same_size && !is_due {
            return false;
        }
        self.made_for = made_for;
        let style = MapStyle {
            label: MapStyle::default().label * theme.fonts.scale,
            scale,
            ..MapStyle::default()
        };
        let area = area_of(bounds.size);
        if !same_size {
            let since = self.resized.replace(now);
            let step = (bounds.size.width - before.width)
                .abs()
                .max((bounds.size.height - before.height).abs());
            let is_dragged = step < LARGE_STEP
                || since.is_some_and(|since| now.duration_since(since) < SIZE_SETTLES);
            if is_same && is_dragged && !self.tiles.is_empty() {
                let (tiles, from) = self
                    .settled
                    .get_or_insert_with(|| (std::mem::take(&mut self.tiles), area_of(before)));
                self.tiles = map::stretch(tiles, *from, area, &style);
                self.zoom = None;
                return true;
            }
        }
        self.settled = None;
        let old = std::mem::take(&mut self.tiles);
        let zoom = self.next_zoom.take();
        self.zoom = None;
        let Some(board) = board else { return false };
        self.tiles = board.overview.layout(area, &style);
        let Some(zoom) = zoom.filter(|_| same_size && !old.is_empty()) else {
            return false;
        };
        let (into, folder) = match zoom {
            Zoom::Into(folder) => (true, nearest(&old, Target::Item(folder), &board.tree)),
            Zoom::OutOf(folder) => {
                let tile = nearest(&self.tiles, Target::Item(folder), &board.tree);
                (false, tile)
            }
        };
        let tiles = if into { &old } else { &self.tiles };
        let Some(folder) = folder.map(|tile| tiles[tile].rect) else {
            return false;
        };
        self.zoom = Some(Zooming {
            old,
            folder,
            into,
            since: now,
        });
        false
    }
}

/// The map in its own coordinates.
fn area_of(size: gpui::Size<Pixels>) -> Rect {
    Rect::new(0., 0., size.width.into(), size.height.into())
}

/// One drawing of the tiles.
struct Painting {
    /// How far the movement from the last map is, if there is one.
    zoom: Option<f32>,
    board: Option<Arc<Board>>,
    only: Option<Category>,
    laid: Rc<RefCell<Laid>>,
    theme: Rc<Theme>,
    format: Arc<dyn Format>,
}

impl Painting {
    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        let Some(board) = self.board.clone() else {
            return;
        };
        let laid = &mut *self.laid.borrow_mut();
        let fonts = &self.theme.fonts;
        let mut pen = Pen {
            old: std::mem::take(&mut laid.lines),
            used: HashMap::new(),
            colors: self.theme.colors,
            font: fonts.small.clone(),
            line: LIST.scaled(fonts.scale),
            label: GROUP_LABEL.scaled(fonts.scale),
        };
        let colors = self.theme.colors;
        let paint_tiles = |tiles: &[Tile], place: &dyn Fn(Rect) -> Rect, window: &mut Window| {
            for tile in tiles {
                if tile.kind == TileKind::Group {
                    continue;
                }
                let lit = self.only.is_none_or(|only| only == tile.category);
                let (color, _) = colors_of(tile.category, &colors);
                let color = if lit { color } else { color.opacity(FADED) };
                window.paint_quad(
                    fill(laid.in_window(place(tile.rect)), color)
                        .corner_radii(Corners::all(metrics::TILE_CORNER_RADIUS)),
                );
            }
        };
        if let (Some(t), Some(zoom)) = (self.zoom, &laid.zoom) {
            let whole = area_of(bounds.size);
            let (behind, front, t) = match zoom.into {
                true => (&zoom.old, &laid.tiles, t),
                false => (&laid.tiles, &zoom.old, 1. - t),
            };
            let place = between(zoom.folder, whole, t);
            paint_tiles(behind, &|rect| rect, window);
            window.paint_quad(fill(laid.in_window(place), colors.surface_content));
            paint_tiles(front, &|rect| moved(rect, whole, place), window);
            // The texts come at the end. They would only be a blur.
            laid.lines = pen.old;
            return;
        }
        // All tiles before all texts: two layers for the graphics card instead of one for each tile.
        paint_tiles(&laid.tiles, &|rect| rect, window);
        let line_height = pen.line.line_height;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for tile in &laid.tiles {
                let area = laid.bounds_of(tile);
                let lit = self.only.is_none_or(|only| only == tile.category);
                if tile.kind == TileKind::Group {
                    let Some(words) = board.words(tile.node) else {
                        continue;
                    };
                    let any_lit = self.only.is_none();
                    let left = area.left() + LABEL_PADDING;
                    let room = area.right() - left;
                    let name = name_from_left(words.name.clone());
                    let name = pen.line(&name, true, Ink::Label(any_lit), window);
                    let size = pen.line(&words.size, false, Ink::LabelSize(any_lit), window);
                    let height = px(MapStyle::default().label) * fonts.scale;
                    let top = area.top() + (height - line_height) / 2.;
                    let used = name.width() + LABEL_GAP + size.width();
                    pen.write(
                        &name,
                        point(left, top),
                        room,
                        true,
                        Ink::Label(any_lit),
                        window,
                        cx,
                    );
                    if used <= room {
                        let at = point(left + name.width() + LABEL_GAP, top);
                        pen.write(&size, at, room, false, Ink::LabelSize(any_lit), window, cx);
                    }
                    continue;
                }
                let (width, height) = (tile.rect.w, tile.rect.h);
                if width <= NAME_FITS.0 || height <= NAME_FITS.1 * fonts.scale {
                    continue;
                }
                let (name, size): (SharedString, SharedString) = match tile.kind {
                    TileKind::Rest { count } => (
                        text::smaller_items(count, &*self.format).into(),
                        self.format.size(tile.size).into(),
                    ),
                    _ => match board.words(tile.node) {
                        Some(words) => (words.name.clone(), words.size.clone()),
                        None => continue,
                    },
                };
                let ink = Ink::On(tile.category, lit);
                let at = area.origin + PADDING;
                let room = area.size.width - PADDING.x * 2.;
                let name = pen.line(&name_from_left(name), false, ink, window);
                pen.write(&name, at, room, false, ink, window, cx);
                if height > SIZE_FITS * fonts.scale {
                    let size = pen.line(&size, false, ink, window);
                    let at = at + point(px(0.), line_height);
                    pen.write(&size, at, room, false, ink, window, cx);
                }
            }
        });
        laid.lines = pen.used;
    }
}

/// Writes on the map, and keeps every line it shaped for the next drawing.
struct Pen {
    old: Lines,
    used: Lines,
    colors: Colors,
    font: Font,
    line: TypeStyle,
    label: TypeStyle,
}

impl Pen {
    fn color(&self, ink: Ink) -> Hsla {
        let (color, lit) = match ink {
            Ink::On(category, lit) => (colors_of(category, &self.colors).1, lit),
            Ink::Label(lit) => (self.colors.text_fill_color_primary, lit),
            Ink::LabelSize(lit) => (self.colors.text_fill_color_secondary, lit),
        };
        match (ink, lit) {
            (_, true) => color,
            // White on a pale tile can't be read, and black can: on what is left of the colour both themes put their
            // own text colour. Not a paler one than the second, which can still be read on all of them.
            (Ink::On(..), false) => self.colors.text_fill_color_secondary,
            (_, false) => color,
        }
    }

    fn line(&mut self, text: &SharedString, strong: bool, ink: Ink, window: &Window) -> ShapedLine {
        let key = (text.clone(), strong, ink);
        if let Some(line) = self.used.get(&key) {
            return line.clone();
        }
        let color = self.color(ink);
        let line = match self.old.remove(&key) {
            Some(line) => line,
            None => {
                let style = if strong { self.label } else { self.line };
                let mut font = self.font.clone();
                font.weight = style.weight;
                let run = TextRun {
                    len: text.len(),
                    font,
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(text.clone(), style.size, &[run], None)
            }
        };
        self.used.insert(key, line.clone());
        line
    }

    /// Paints a line, and as much of it as fits followed by "…" where it doesn't fit.
    #[allow(
        clippy::too_many_arguments,
        reason = "one place to write at, and what every call needs"
    )]
    fn write(
        &mut self,
        line: &ShapedLine,
        at: Point<Pixels>,
        room: Pixels,
        strong: bool,
        ink: Ink,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let height = self.line.line_height;
        let paint = |line: &ShapedLine, at, window: &mut Window, cx: &mut gpui::App| {
            if let Err(error) = line.paint(at, height, TextAlign::Left, None, window, cx) {
                log::debug!("text on the map: {error}");
            }
        };
        if line.width() <= room {
            return paint(line, at, window, cx);
        }
        // Hebrew and Arabic begin at the right, so the text itself loses its last letters. They come after U+0590.
        if line.text.chars().any(|letter| letter >= '\u{590}') {
            let style = if strong { self.label } else { self.line };
            let mut font = self.font.clone();
            font.weight = style.weight;
            let mut wrapper = window.text_system().line_wrapper(font, style.size);
            let dots = "\u{2026}";
            let (text, _) =
                wrapper.truncate_line(line.text.clone(), room, dots, &[], TruncateFrom::End);
            drop(wrapper);
            let short = self.line(&text, strong, ink, window);
            if short.width() <= room {
                paint(&short, at, window, cx);
            }
            return;
        }
        let dots = self.line(&"\u{2026}".into(), strong, ink, window);
        let end = room - dots.width();
        if end <= px(0.) {
            return;
        }
        // The start of the letter that would be cut.
        let end = line
            .index_for_x(end)
            .map_or(end, |index| line.x_for_index(index));
        let shown = Bounds::new(at, size(end, height));
        window.with_content_mask(Some(ContentMask { bounds: shown }), |window| {
            paint(line, at, window, cx);
        });
        paint(&dots, at + point(end, px(0.)), window, cx);
    }
}

/// The map with everything that moves on it.
pub struct MapView {
    picture: Entity<Picture>,
    tiles: Entity<Tiles>,
    laid: Rc<RefCell<Laid>>,
    format: Arc<dyn Format>,
    focus: FocusHandle,
    /// "Map of Local Disk (C:)".
    pub name: SharedString,
    details: Option<Shown>,
    waiting: Option<Task<()>>,
    pointer: Point<Pixels>,
}

/// The details beside the pointer.
struct Shown {
    details: Details,
    at: Point<Pixels>,
}

impl EventEmitter<MapEvent> for MapView {}

impl MapView {
    pub fn new(
        picture: Entity<Picture>,
        format: Arc<dyn Format>,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        let laid = Rc::new(RefCell::new(Laid::default()));
        let tiles = cx.new(|cx| Tiles::new(picture.clone(), laid.clone(), format.clone(), cx));
        cx.observe(&picture, |this, picture, cx| {
            if picture.read(cx).hovered.is_none() {
                this.hide_details();
            }
            cx.notify();
        })
        .detach();
        Self {
            picture,
            tiles,
            laid,
            format,
            focus,
            name: SharedString::default(),
            details: None,
            waiting: None,
            pointer: Point::default(),
        }
    }

    /// Makes the next board come out of the one that is shown now, or go back into it.
    pub fn zoom_next(&mut self, zoom: Option<Zoom>) {
        self.laid.borrow_mut().next_zoom = zoom;
    }

    /// Whether an item has a tile or a label of its own on the map as it was drawn last.
    pub fn has_tile(&self, node: NodeId, tree: &Tree) -> bool {
        own_tile(&self.laid.borrow().tiles, node, tree).is_some()
    }

    /// What is drawn, and whether it is only stretched.
    #[cfg(test)]
    pub fn tiles(&self) -> (Vec<Tile>, bool) {
        let laid = self.laid.borrow();
        (laid.tiles.clone(), laid.settled.is_some())
    }

    fn hide_details(&mut self) {
        self.details = None;
        self.waiting = None;
    }

    /// Below the tile that is selected, for a menu that the keyboard opens.
    fn place_for_menu(&self, target: Target, cx: &Context<Self>) -> Option<Point<Pixels>> {
        let laid = self.laid.borrow();
        let tree = &self.picture.read(cx).board()?.tree;
        let area = laid.bounds_of(&laid.tiles[laid.nearest(target, tree)?]);
        Some(area.origin + PADDING + point(px(0.), LIST.line_height))
    }

    fn pointed_at(&self, position: Point<Pixels>) -> Option<Target> {
        let laid = self.laid.borrow();
        laid.tile_at(position).map(Laid::target_of)
    }

    fn pointer_moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer = event.position;
        let target = self.pointed_at(event.position);
        if self.picture.read(cx).hovered == target {
            return;
        }
        self.picture
            .update(cx, |picture, cx| picture.hover(target, cx));
        if target.is_none() {
            return self.hide_details();
        }
        if self.details.is_some() {
            return self.show_details(cx);
        }
        self.waiting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DETAILS_DELAY).await;
            this.update(cx, Self::show_details).ok();
        }));
    }

    fn show_details(&mut self, cx: &mut Context<Self>) {
        self.waiting = None;
        let picture = self.picture.read(cx);
        let (Some(board), Some(target)) = (picture.board(), picture.hovered) else {
            return;
        };
        let laid = self.laid.borrow();
        let Some(tile) = laid.tile_of(target) else {
            return;
        };
        let details = match tile.kind {
            TileKind::Rest { count } => {
                board.details_of_rest(tile.node, count, tile.size, &*self.format)
            }
            _ => board.details(tile.node, tile.size, &*self.format),
        };
        drop(laid);
        self.details = Some(Shown {
            details,
            at: self.pointer + DETAILS_OFFSET,
        });
        cx.notify();
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.hide_details();
        let target = self.pointed_at(event.position);
        cx.emit(MapEvent::Select(target));
        if event.click_count == 2
            && let Some(target) = target
        {
            cx.emit(MapEvent::Open(target));
        }
    }

    fn pressed_right(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        self.hide_details();
        cx.emit(MapEvent::Select(self.pointed_at(event.position)));
        cx.emit(MapEvent::Menu {
            at: event.position,
            by_keyboard: false,
        });
    }

    fn step(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let laid = self.laid.borrow();
        let picture = self.picture.read(cx);
        let from = picture.selected.zip(picture.board());
        let from = from.and_then(|(target, board)| laid.nearest(target, &board.tree));
        let next = match from {
            Some(from) => map::tile_towards(&laid.tiles, from, direction),
            None => first_tile(&laid.tiles),
        };
        let target = next.map(|next| Laid::target_of(&laid.tiles[next]));
        drop(laid);
        if target.is_some() {
            cx.emit(MapEvent::Select(target));
        }
    }

    /// Home: the largest item. End: the smallest that has a tile.
    fn jump(&mut self, last: bool, cx: &mut Context<Self>) {
        let laid = self.laid.borrow();
        let tiles = laid.tiles.iter().filter(|tile| tile.kind == TileKind::Item);
        let tile = if last {
            tiles.min_by_key(|tile| tile.size)
        } else {
            // The first of equals, as in the list.
            tiles.rev().max_by_key(|tile| tile.size)
        };
        let target = tile.map(Laid::target_of);
        drop(laid);
        if target.is_some() {
            cx.emit(MapEvent::Select(target));
        }
    }

    fn activate(&mut self, _: &Activate, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.picture.read(cx).selected {
            cx.emit(MapEvent::Open(target));
        }
    }

    fn show_menu(&mut self, _: &ShowContextMenu, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.picture.read(cx).selected;
        let at = selected.and_then(|target| self.place_for_menu(target, cx));
        cx.emit(MapEvent::Menu {
            at: at.unwrap_or(self.laid.borrow().bounds.origin),
            by_keyboard: true,
        });
    }

    /// The rings, over the tiles: design-language.md, section 8.
    fn rings(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picture = self.picture.read(cx);
        let colors = cx.theme().colors;
        let mut rings = Vec::new();
        let selected = picture.selected;
        if let Some(hovered) = picture.hovered.filter(|hovered| Some(*hovered) != selected) {
            rings.push((hovered, colors.focus_stroke_color_outer));
        }
        if let Some(selected) = selected {
            let color = if focused {
                colors.focus_stroke_color_outer
            } else {
                colors.accent_fill_color_default
            };
            rings.push((selected, color));
        }
        let laid = self.laid.clone();
        let board = picture.board().cloned();
        let this = cx.weak_entity();
        // The two lines of every focus ring in Bex.
        let ring = move |area: Bounds<Pixels>, radius, color, window: &mut Window| {
            window.paint_quad(
                outline(area, color, gpui::BorderStyle::Solid)
                    .border_widths(metrics::STROKE_WIDTH_THICK)
                    .corner_radii(radius),
            );
            window.paint_quad(
                outline(
                    area.inset(metrics::STROKE_WIDTH_THICK),
                    colors.focus_stroke_color_inner,
                    gpui::BorderStyle::Solid,
                )
                .border_widths(metrics::STROKE_WIDTH),
            );
        };
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                let laid = laid.borrow();
                // Selecting a tile from a screen reader. The numbers of the nodes exist only since the prepaint.
                for (node, target) in laid.nodes.iter().copied() {
                    let this = this.clone();
                    window.on_a11y_action(node, accesskit::Action::Click, move |_, _, cx| {
                        let select = MapEvent::Select(Some(target));
                        this.update(cx, |_, cx| cx.emit(select)).ok();
                    });
                }
                if laid.zoom.is_some() {
                    return;
                }
                let tile_of = |target| {
                    let tile = laid.nearest(target, &board.as_ref()?.tree)?;
                    laid.tiles.get(tile)
                };
                for (target, color) in rings {
                    // Of a folder with a name, this is around everything in it, so it is clear what the name stands for.
                    if let Some(tile) = tile_of(target) {
                        let radius = metrics::TILE_CORNER_RADIUS;
                        ring(laid.bounds_of(tile), radius, color, window);
                    }
                }
                // Without a tile to put it on, the ring is around the map, so that Tab always shows where it went.
                if focused && selected.and_then(tile_of).is_none() {
                    let radius = metrics::CONTROL_CORNER_RADIUS;
                    ring(bounds, radius, colors.focus_stroke_color_outer, window);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    fn details(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let Shown { details, at } = self.details.as_ref()?;
        let theme = cx.theme();
        let colors = theme.colors;
        let secondary = |text: SharedString| {
            div()
                .text_color(colors.text_fill_color_secondary)
                .child(Sentence::new(text))
        };
        let whole = self.picture.read(cx).board()?.whole_name.clone();
        let bubble = div()
            .control("storage.details", Role::Tooltip, details.name.clone())
            .max_w(metrics::TOOLTIP_MAX_WIDTH)
            .pt(px(6.))
            .pb(metrics::SPACE_S)
            .px(px(9.))
            .rounded(metrics::CONTROL_CORNER_RADIUS)
            .bg(colors.solid_background_fill_color_quarternary)
            .border_1()
            .border_color(colors.surface_stroke_color_flyout)
            .elevation(Elevation::Tooltip, &theme)
            .type_list(&theme.fonts)
            .text_color(colors.text_fill_color_primary)
            .child(
                div()
                    .type_group_label(&theme.fonts)
                    .child(Sentence::new(details.name.clone())),
            )
            .child(secondary(details.folder.clone()))
            .child(Sentence::new(format!(
                "{}, {} of {whole}",
                details.size, details.share
            )))
            .children(details.other_size.clone())
            .children(details.modified.clone().map(secondary));
        Some(
            deferred(
                anchored()
                    .position(*at)
                    .snap_to_window_with_margin(metrics::SPACE_S)
                    .child(bubble),
            )
            .with_priority(1),
        )
    }

    /// The tiles for a screen reader, which reads the list of largest items and this map as the same thing.
    fn describe(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl FnOnce(&mut gpui::A11ySubtreeBuilder) + use<> {
        let picture = self.picture.read(cx);
        let board = picture.board().cloned();
        let selected = picture.selected;
        let focused = self.focus.is_focused(window);
        let scale = window.scale_factor();
        let (laid, format) = (self.laid.clone(), self.format.clone());
        move |builder| {
            let laid = &mut *laid.borrow_mut();
            let mut nodes = std::mem::take(&mut laid.nodes);
            nodes.clear();
            let Some(board) = board else { return };
            for tile in &laid.tiles {
                let target = Laid::target_of(tile);
                let details = match tile.kind {
                    TileKind::Rest { count } => {
                        board.details_of_rest(tile.node, count, tile.size, &*format)
                    }
                    _ => board.details(tile.node, tile.size, &*format),
                };
                let mut node = accesskit::Node::new(Role::ListItem);
                node.set_label(format!(
                    "{}, {}, {}",
                    details.name, details.size, details.share
                ));
                let path = match target {
                    Target::Item(node) => board.path_of(node).to_string(),
                    Target::Rest(folder) => format!("{}:smaller", board.path_of(folder)),
                };
                node.set_author_id(format!("storage.tile:{path}"));
                node.set_selected(selected == Some(target));
                node.add_action(accesskit::Action::Click);
                let area = laid.bounds_of(tile);
                let pixel = |at: Pixels| f64::from(f32::from(at) * scale).round();
                node.set_bounds(accesskit::Rect {
                    x0: pixel(area.left()),
                    y0: pixel(area.top()),
                    x1: pixel(area.right()),
                    y1: pixel(area.bottom()),
                });
                let id = builder.synthetic_node_id(&path);
                if !builder.push_child(id, node) {
                    continue;
                }
                nodes.push((id, target));
                if focused && selected == Some(target) {
                    builder.parent_node().set_active_descendant(id);
                }
            }
            laid.nodes = nodes;
        }
    }
}

/// Where the arrow keys start: at the top left.
fn first_tile(tiles: &[Tile]) -> Option<usize> {
    tiles.iter().position(|tile| tile.kind != TileKind::Group)
}

impl Render for MapView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = window.last_input_was_keyboard() && self.focus.is_focused(window);
        let map = div()
            .control("storage.map", Role::List, self.name.clone())
            .key_context(context::STORAGE)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(Direction::Up, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(Direction::Down, cx)))
            .on_action(cx.listener(|this, _: &MoveLeft, _, cx| this.step(Direction::Left, cx)))
            .on_action(cx.listener(|this, _: &MoveRight, _, cx| this.step(Direction::Right, cx)))
            .on_action(cx.listener(|this, _: &MoveFirst, _, cx| this.jump(false, cx)))
            .on_action(cx.listener(|this, _: &MoveLast, _, cx| this.jump(true, cx)))
            .on_action(cx.listener(Self::activate))
            .on_action(cx.listener(Self::show_menu))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::pressed_right))
            .on_mouse_move(cx.listener(Self::pointer_moved))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    this.picture
                        .update(cx, |picture, cx| picture.hover(None, cx));
                }
            }))
            .child(
                self.tiles
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            .child(self.rings(focused, cx))
            .children(self.details(cx));
        if window.is_a11y_active() {
            map.a11y_synthetic_children(self.describe(window, cx))
        } else {
            map
        }
    }
}
