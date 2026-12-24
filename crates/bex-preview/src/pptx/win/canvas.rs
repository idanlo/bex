//! Shapes on a Direct2D render target.
//!
//! Coordinates inside a shape are its own, in points; the render target's transform takes them to pixels. The
//! transform never stretches, so lines keep their width whatever the shape went through.

use std::{
    ffi::c_void,
    sync::{Arc, Mutex, PoisonError},
};

use windows::Win32::Graphics::{
    Direct2D::{
        Common::{
            D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT,
            D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
            D2D1_FILL_MODE_ALTERNATE, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
        },
        D2D1_ANTIALIAS_MODE_ALIASED, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        D2D1_BITMAP_BRUSH_PROPERTIES, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
        D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_BITMAP_PROPERTIES,
        D2D1_BRUSH_PROPERTIES, D2D1_CAP_STYLE, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND,
        D2D1_CAP_STYLE_SQUARE, D2D1_DASH_STYLE_CUSTOM, D2D1_DASH_STYLE_SOLID,
        D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_MIRROR, D2D1_EXTEND_MODE_WRAP, D2D1_GAMMA_2_2,
        D2D1_LINE_JOIN_BEVEL, D2D1_LINE_JOIN_MITER, D2D1_LINE_JOIN_ROUND,
        D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES,
        D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1Bitmap, ID2D1Brush,
        ID2D1PathGeometry, ID2D1RenderTarget, ID2D1StrokeStyle,
    },
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows_core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use super::{
    Tools, fail,
    metafile::Metafile,
    pictures::{Frame, Pictures, Pixels, Size, Wanted},
    pixels,
};
use crate::{
    api::{Cancel, Fail},
    pptx::{
        color::Color,
        geometry::{Matrix, Outline, Path, Point, Rect, Shade, Step, arrows},
        package::Package,
        scene::{
            Cap, Fill, Fit, Gradient, GradientKind, Item, Join, Picture, Scene, Shadow, Shape,
            Stroke, TextBox,
        },
    },
};

/// Pixels of shadow blurred per slide. A full page of soft shadows costs a few of these; a file made to cost time
/// runs out and gets none.
pub const SHADOW_BUDGET: u32 = 16 << 20;
/// Pictures are not decoded larger than this on either side.
const MAX_SIDE: f32 = 8192.0;

pub struct Canvas<'a> {
    pub tools: &'a Tools,
    pub pictures: &'a Mutex<Pictures>,
    pub package: &'a Package,
    pub cancel: &'a Cancel,
    /// EMF and WMF pictures may be drawn.
    pub metafiles: bool,
    pub target: ID2D1RenderTarget,
    /// From the slide, in points, to pixels.
    pub base: Matrix,
    /// From the shape being drawn to the slide.
    pub placed: Matrix,
    /// Pixels per point.
    pub scale: f32,
    /// A picture could not be read.
    pub simplified: bool,
    pub shadow_budget: u32,
}

pub fn matrix(m: Matrix) -> Matrix3x2 {
    Matrix3x2 {
        M11: m.a,
        M12: m.b,
        M21: m.c,
        M22: m.d,
        M31: m.e,
        M32: m.f,
    }
}

fn point((x, y): Point) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.l,
        top: r.t,
        right: r.r,
        bottom: r.b,
    }
}

pub fn color(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

impl Canvas<'_> {
    /// Draws everything, from an empty sheet to a finished one.
    pub fn scene(&mut self, scene: &Scene) -> Result<(), Fail> {
        // SAFETY: the target is alive, drawing begins here and ends below. If an error leaves early the target is
        // dropped without `EndDraw`, which discards what was drawn.
        unsafe {
            self.target.BeginDraw();
            self.target
                .SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            self.target
                .SetTextRenderingParams(self.tools.type_.rendering());
            self.target.Clear(Some(&color(Color::WHITE)));
        }
        let page = Rect::new(0.0, 0.0, scene.size.0, scene.size.1);
        self.place(Matrix::IDENTITY);
        self.fill(
            &Path::rect(page),
            &scene.background,
            scene.size,
            Shade::Normal,
        )?;
        let mut clipped = false;
        for item in &scene.items {
            if self.cancel.is_cancelled() {
                return Err(Fail::Cancelled);
            }
            match item {
                Item::Shape(shape) => self.shape(shape, page)?,
                Item::Text(text) => self.text(text)?,
                Item::Cell(rect, fill) => self.cell(*rect, fill)?,
                Item::Clip(part) => {
                    if clipped {
                        self.unclip();
                    }
                    if let Some(part) = part {
                        self.place(Matrix::IDENTITY);
                        self.clip(*part);
                    }
                    clipped = part.is_some();
                }
            }
        }
        if clipped {
            self.unclip();
        }
        // SAFETY: ends the drawing begun above.
        unsafe { self.target.EndDraw(None, None) }.map_err(fail)
    }

    fn place(&mut self, m: Matrix) {
        self.placed = m;
        // SAFETY: the matrix outlives the call.
        unsafe { self.target.SetTransform(&matrix(m.then(self.base))) };
    }

    fn text(&mut self, text: &TextBox) -> Result<(), Fail> {
        let set = self.tools.type_.fit(&text.body, text.frame, self.cancel);
        let set = set.map_err(fail)?.ok_or(Fail::Cancelled)?;
        self.place(text.matrix);
        set.draw(self, text.frame, &text.body).map_err(fail)
    }

    fn cell(&mut self, rect: Rect, fill: &Fill) -> Result<(), Fail> {
        let size = (rect.width(), rect.height());
        self.place(Matrix::translate(rect.l, rect.t));
        // SAFETY: the target is alive.
        unsafe { self.target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED) };
        let path = Path::rect(Rect::new(0.0, 0.0, size.0, size.1));
        let done = self.fill(&path, fill, size, Shade::Normal);
        // SAFETY: as above.
        unsafe {
            self.target
                .SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE)
        };
        done
    }

    fn shape(&mut self, shape: &Shape, page: Rect) -> Result<(), Fail> {
        if let Some(shadow) = &shape.shadow {
            self.shadow(shape, shadow, page)?;
        }
        self.place(shape.matrix);
        self.outlines(shape)
    }

    fn outlines(&mut self, shape: &Shape) -> Result<(), Fail> {
        for Outline {
            path,
            shade,
            stroked,
        } in &shape.outlines
        {
            if *shade != Shade::None {
                self.fill(path, &shape.fill, shape.size, *shade)?;
            }
            if let Some(stroke) = shape.stroke.as_ref().filter(|_| *stroked) {
                self.stroke(path, stroke, shape.size)?;
            }
        }
        Ok(())
    }

    fn fill(
        &mut self,
        path: &Path,
        fill: &Fill,
        size: (f32, f32),
        shade: Shade,
    ) -> Result<(), Fail> {
        let Some(brush) = self.brush(fill, size)? else {
            return Ok(());
        };
        let geometry = self.geometry(path).map_err(fail_)?;
        // SAFETY: geometry and brush were made for this target and are alive.
        unsafe { self.target.FillGeometry(&geometry, &brush, None) };
        // The lit and shaded faces of a can or a bevel.
        let over = match shade {
            Shade::None | Shade::Normal => return Ok(()),
            Shade::Lighten => Color::WHITE.alpha(0.4),
            Shade::LightenLess => Color::WHITE.alpha(0.2),
            Shade::Darken => Color::BLACK.alpha(0.4),
            Shade::DarkenLess => Color::BLACK.alpha(0.2),
        };
        let over = self.solid(over).map_err(fail_)?;
        // SAFETY: as above.
        unsafe { self.target.FillGeometry(&geometry, &over, None) };
        Ok(())
    }

    fn stroke(&mut self, path: &Path, stroke: &Stroke, size: (f32, f32)) -> Result<(), Fail> {
        let Some(brush) = self.brush(&stroke.fill, size)? else {
            return Ok(());
        };
        let mut path = path.clone();
        let heads = arrows(&mut path, stroke.head, stroke.tail, stroke.width);
        // A line thinner than a pixel only gets paler. Below this it would vanish.
        let width = stroke.width.max(0.7 / self.scale);
        let geometry = self.geometry(&path).map_err(fail_)?;
        let style = self.pen(stroke, true).map_err(fail_)?;
        // SAFETY: all of these are alive and made by the factory of this target.
        unsafe {
            self.target.DrawGeometry(&geometry, &brush, width, &style);
        }
        for head in heads {
            let geometry = self.geometry(&head.path).map_err(fail_)?;
            // SAFETY: as above.
            unsafe {
                if head.open {
                    let style = self.pen(stroke, false).map_err(fail_)?;
                    self.target.DrawGeometry(&geometry, &brush, width, &style);
                } else {
                    self.target.FillGeometry(&geometry, &brush, None);
                }
            }
        }
        Ok(())
    }

    fn pen(&self, stroke: &Stroke, dashed: bool) -> WinResult<ID2D1StrokeStyle> {
        let cap = cap(stroke.cap);
        let dash = if dashed { &stroke.dash[..] } else { &[] };
        // Direct2D adds the caps to a dash's length; a file's lengths include them.
        let extra = if stroke.cap == Cap::Flat { 0.0 } else { 1.0 };
        let mut lengths: Vec<f32> = dash
            .chunks(2)
            .flat_map(|pair| {
                let (on, off) = (pair[0], pair.get(1).copied().unwrap_or(1.0));
                [(on - extra).max(0.0), off + extra]
            })
            .collect();
        // Dashes that add up to nothing never end.
        if lengths.iter().sum::<f32>() < 0.05 {
            lengths.clear();
        }
        let style = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: cap,
            endCap: cap,
            dashCap: cap,
            lineJoin: match stroke.join {
                Join::Round => D2D1_LINE_JOIN_ROUND,
                Join::Bevel => D2D1_LINE_JOIN_BEVEL,
                Join::Miter => D2D1_LINE_JOIN_MITER,
            },
            miterLimit: 8.0,
            dashStyle: if lengths.is_empty() {
                D2D1_DASH_STYLE_SOLID
            } else {
                D2D1_DASH_STYLE_CUSTOM
            },
            dashOffset: 0.0,
        };
        let lengths = (!lengths.is_empty()).then_some(&lengths[..]);
        // SAFETY: the structure and the lengths outlive the call.
        unsafe { self.tools.d2d.CreateStrokeStyle(&style, lengths) }
    }

    fn geometry(&self, path: &Path) -> WinResult<ID2D1PathGeometry> {
        // SAFETY: plain calls on objects made here. Every figure that is begun is ended before the sink is closed,
        // which the loop sees to.
        unsafe {
            let geometry = self.tools.d2d.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            let mut open = false;
            let mut start = (0.0, 0.0);
            let begin = |open: &mut bool, at: Point| {
                if *open {
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                }
                sink.BeginFigure(point(at), D2D1_FIGURE_BEGIN_FILLED);
                *open = true;
            };
            for step in &path.0 {
                match *step {
                    Step::Move(p) => {
                        begin(&mut open, p);
                        start = p;
                    }
                    Step::Line(p) => {
                        if !open {
                            begin(&mut open, start);
                        }
                        sink.AddLine(point(p));
                    }
                    Step::Cubic(a, b, c) => {
                        if !open {
                            begin(&mut open, start);
                        }
                        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                            point1: point(a),
                            point2: point(b),
                            point3: point(c),
                        });
                    }
                    Step::Close => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            open = false;
                        }
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(geometry)
        }
    }

    pub fn solid(&self, c: Color) -> WinResult<ID2D1Brush> {
        // SAFETY: the colour outlives the call.
        unsafe {
            self.target
                .CreateSolidColorBrush(&color(c), None)
                .and_then(|brush| brush.cast())
        }
    }

    /// What paints a fill over a shape of this size. `None` if nothing does.
    fn brush(&mut self, fill: &Fill, size: (f32, f32)) -> Result<Option<ID2D1Brush>, Fail> {
        Ok(Some(match fill {
            Fill::None => return Ok(None),
            Fill::Solid(color) => self.solid(*color).map_err(fail_)?,
            Fill::Gradient(gradient) if gradient.level => {
                self.level_gradient(gradient, size).map_err(fail_)?
            }
            Fill::Gradient(gradient) => self.gradient(gradient, size).map_err(fail_)?,
            Fill::Pattern { front, back, name } => {
                self.pattern(*front, *back, name).map_err(fail_)?
            }
            Fill::Picture(picture) => match self.picture(picture, size) {
                Ok(brush) => return Ok(brush),
                Err(Fail::Cancelled) => return Err(Fail::Cancelled),
                Err(error) => {
                    log::debug!("pptx: {}: {error}", picture.part);
                    self.simplified = true;
                    self.solid(Color::rgb(0x808080).alpha(0.15))
                        .map_err(fail_)?
                }
            },
        }))
    }

    /// A gradient that stays as it is when its shape is turned: it runs over the box around the turned shape.
    fn level_gradient(&self, gradient: &Gradient, (w, h): (f32, f32)) -> WinResult<ID2D1Brush> {
        let Some(back) = self.placed.inverse() else {
            return self.gradient(gradient, (w, h));
        };
        let corners = Path::rect(Rect::new(0.0, 0.0, w, h)).mapped(self.placed);
        let around = corners.bounds().unwrap_or_default();
        let brush = self.gradient_over(gradient, around)?;
        let mut place = Matrix3x2::default();
        // SAFETY: a live brush, and a structure that outlives the calls.
        unsafe {
            brush.GetTransform(&mut place);
            let on_slide = Matrix {
                a: place.M11,
                b: place.M12,
                c: place.M21,
                d: place.M22,
                e: place.M31,
                f: place.M32,
            };
            // Brushes live in the shape's space, which the target turns.
            brush.SetTransform(&matrix(on_slide.then(back)));
        }
        Ok(brush)
    }

    /// A gradient that runs from one side of a rectangle of the current space to the other: for text.
    pub fn gradient_over(&self, gradient: &Gradient, at: Rect) -> WinResult<ID2D1Brush> {
        let brush = self.gradient(gradient, (at.width(), at.height()))?;
        let mut place = Matrix3x2::default();
        // SAFETY: a live brush, and a structure that outlives the calls.
        unsafe {
            brush.GetTransform(&mut place);
            place.M31 += at.l;
            place.M32 += at.t;
            brush.SetTransform(&place);
        }
        Ok(brush)
    }

    fn gradient(&self, gradient: &Gradient, (w, h): (f32, f32)) -> WinResult<ID2D1Brush> {
        let stops: Vec<_> = gradient
            .stops
            .iter()
            .map(|(position, c)| D2D1_GRADIENT_STOP {
                position: *position,
                color: color(*c),
            })
            .collect();
        let (w, h) = (w.max(0.01), h.max(0.01));
        // SAFETY: the stops and the structures outlive the calls.
        unsafe {
            let stops = self.target.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            match gradient.kind {
                GradientKind::Linear { angle, scaled } => {
                    // Long enough that the first and last colour just reach the corners. A direction that leans with
                    // the shape is worked out in a square, which the brush then stretches over the shape.
                    let (bw, bh) = if scaled { (1.0, 1.0) } else { (w, h) };
                    let (sin, cos) = angle.to_radians().sin_cos();
                    let half = (bw * cos.abs() + bh * sin.abs()) / 2.0;
                    let (cx, cy) = (bw / 2.0, bh / 2.0);
                    let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: point((cx - cos * half, cy - sin * half)),
                        endPoint: point((cx + cos * half, cy + sin * half)),
                    };
                    let stretch = if scaled {
                        Matrix::scale(w, h)
                    } else {
                        Matrix::IDENTITY
                    };
                    self.target
                        .CreateLinearGradientBrush(&line, Some(&stretched(stretch)), &stops)?
                        .cast()
                }
                GradientKind::Path { from } => {
                    // From the middle of the inner rectangle out to the farthest corner.
                    let center = ((from.l + 1.0 - from.r) / 2.0, (from.t + 1.0 - from.b) / 2.0);
                    let reach = |c: f32| c.abs().max((1.0 - c).abs());
                    let radius = reach(center.0).hypot(reach(center.1)).max(0.01);
                    let circle = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                        center: point(center),
                        gradientOriginOffset: point((0.0, 0.0)),
                        radiusX: radius,
                        radiusY: radius,
                    };
                    let stretch = stretched(Matrix::scale(w, h));
                    self.target
                        .CreateRadialGradientBrush(&circle, Some(&stretch), &stops)?
                        .cast()
                }
            }
        }
    }

    /// A pattern of 8 by 8 dots in two colours.
    fn pattern(&self, front: Color, back: Color, name: &str) -> WinResult<ID2D1Brush> {
        let mut bytes = Vec::with_capacity(8 * 8 * 4);
        for y in 0..8 {
            for x in 0..8 {
                let c = if dot(name, x, y) { front } else { back };
                let byte = |v: f32| (v * c.a * 255.0).round() as u8;
                bytes.extend([byte(c.b), byte(c.g), byte(c.r), byte(1.0)]);
            }
        }
        let tile = self.bitmap((8, 8), &bytes)?;
        // One dot is three quarters of a point: a pixel on the screens these patterns were made for. Small previews
        // use whole pixels, or the pattern would turn into noise.
        let dot = 0.75f32.max(1.0 / self.scale);
        let repeat = D2D1_BITMAP_BRUSH_PROPERTIES {
            extendModeX: D2D1_EXTEND_MODE_WRAP,
            extendModeY: D2D1_EXTEND_MODE_WRAP,
            interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
        };
        // SAFETY: the structures outlive the call.
        unsafe {
            self.target
                .CreateBitmapBrush(
                    &tile,
                    Some(&repeat),
                    Some(&stretched(Matrix::scale(dot, dot))),
                )?
                .cast()
        }
    }

    fn bitmap(&self, (width, height): (u32, u32), bytes: &[u8]) -> WinResult<ID2D1Bitmap> {
        assert_eq!(bytes.len(), width as usize * height as usize * 4);
        let format = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        // SAFETY: Direct2D copies `height` rows of `width` pixels of four bytes, which the check above says are
        // there.
        unsafe {
            self.target.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(bytes.as_ptr().cast::<c_void>()),
                width * 4,
                &format,
            )
        }
    }

    fn picture(
        &mut self,
        picture: &Picture,
        (w, h): (f32, f32),
    ) -> Result<Option<ID2D1Brush>, Fail> {
        let pixels = |points: f32| (points * self.scale).ceil().clamp(1.0, MAX_SIDE) as u32;
        let mut wanted = Wanted {
            part: picture.part.clone(),
            region: None,
            size: Size::Pixels(1, 1),
            recolor: picture.recolor.clone(),
            framed: false,
        };
        let (found, map, extend) = match picture.fit {
            Fit::Stretch(inset) => {
                let crop = picture.crop;
                let shown = (1.0 - crop.l - crop.r, 1.0 - crop.t - crop.b);
                let (dw, dh) = (w * (1.0 - inset.l - inset.r), h * (1.0 - inset.t - inset.b));
                if shown.0 < 1e-3 || shown.1 < 1e-3 || dw <= 0.0 || dh <= 0.0 {
                    return Ok(None);
                }
                // Where the whole picture would be, cropped parts included.
                let (fw, fh) = (dw / shown.0, dh / shown.1);
                let mut whole =
                    Rect::sized(w * inset.l - crop.l * fw, h * inset.t - crop.t * fh, fw, fh);
                // Decoding what is cropped away is only worth avoiding when it is most of the picture.
                let [l, t] = [crop.l, crop.t].map(|side| side.clamp(0.0, 1.0));
                let [r, b] = [1.0 - crop.r, 1.0 - crop.b].map(|side| side.clamp(0.0, 1.0));
                if (r - l) * (b - t) < 0.5 {
                    wanted.region = Some([l, t, r, b]);
                    whole = Rect::new(
                        whole.l + fw * l,
                        whole.t + fh * t,
                        whole.l + fw * r,
                        whole.t + fh * b,
                    );
                }
                wanted.size = Size::Pixels(pixels(whole.width()), pixels(whole.height()));
                // Something shows beside the picture: the shape's box is larger than it.
                wanted.framed =
                    whole.l > 0.01 || whole.t > 0.01 || whole.r < w - 0.01 || whole.b < h - 0.01;
                let found = self.pixels(wanted)?;
                let mut size = (found.size.0 as f32, found.size.1 as f32);
                let mut map = Matrix::IDENTITY;
                if whole.l > 0.01 || whole.t > 0.01 || whole.r < w - 0.01 || whole.b < h - 0.01 {
                    size = (size.0 - 2.0, size.1 - 2.0);
                    map = Matrix::translate(-1.0, -1.0);
                }
                let map = map
                    .then(Matrix::scale(
                        whole.width() / size.0,
                        whole.height() / size.1,
                    ))
                    .then(Matrix::translate(whole.l, whole.t));
                (found, map, (D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP))
            }
            Fit::Tile {
                offset,
                scale,
                align,
                flip,
            } => {
                wanted.size = Size::Scale(scale.0 * self.scale, scale.1 * self.scale);
                let found = self.pixels(wanted)?;
                let tile = (found.natural.0 * scale.0, found.natural.1 * scale.1);
                if tile.0.abs() < 0.1 || tile.1.abs() < 0.1 {
                    return Ok(None);
                }
                let origin = (
                    offset.0 + align.0 * (w - tile.0),
                    offset.1 + align.1 * (h - tile.1),
                );
                let map = Matrix::scale(tile.0 / found.size.0 as f32, tile.1 / found.size.1 as f32)
                    .then(Matrix::translate(origin.0, origin.1));
                let mode = |flip| {
                    if flip {
                        D2D1_EXTEND_MODE_MIRROR
                    } else {
                        D2D1_EXTEND_MODE_WRAP
                    }
                };
                (found, map, (mode(flip.0), mode(flip.1)))
            }
        };
        let bitmap = self.bitmap(found.size, &found.bytes).map_err(fail_)?;
        let extend = D2D1_BITMAP_BRUSH_PROPERTIES {
            extendModeX: extend.0,
            extendModeY: extend.1,
            interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
        };
        let look = D2D1_BRUSH_PROPERTIES {
            opacity: picture.opacity,
            transform: matrix(map),
        };
        // SAFETY: the structures outlive the call.
        let brush = unsafe {
            self.target
                .CreateBitmapBrush(&bitmap, Some(&extend), Some(&look))
                .and_then(|brush| brush.cast())
        };
        brush.map(Some).map_err(fail_)
    }

    /// A picture's pixels, kept from last time or decoded now.
    pub fn pixels(&self, wanted: Wanted) -> Result<Arc<Pixels>, Fail> {
        let kept = || self.pictures.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept().get(&wanted) {
            return Ok(found);
        }
        let bytes = self.package.read(&wanted.part, self.cancel)?;
        let size = |natural: (f32, f32)| match wanted.size {
            Size::Pixels(w, h) => (w, h),
            Size::Scale(x, y) => {
                let side = |points: f32, scale: f32| {
                    (points * scale.abs()).round().clamp(1.0, MAX_SIDE) as u32
                };
                (side(natural.0, x), side(natural.1, y))
            }
        };
        let mut pixels = match Frame::open(&self.tools.wic, &bytes) {
            Ok(frame) => frame.pixels(wanted.region, size(frame.natural), self.cancel)?,
            Err(_) if self.metafiles => Metafile::open(&bytes)
                .and_then(|file| file.pixels(wanted.region, size(file.natural)))
                .ok_or(Fail::Unsupported)?,
            Err(_) => return Err(Fail::Unsupported),
        };
        for recolor in &wanted.recolor {
            recolor.apply(&mut pixels.bytes);
        }
        if wanted.framed {
            pixels.frame();
        }
        let pixels = Arc::new(pixels);
        kept().keep(wanted, pixels.clone());
        Ok(pixels)
    }

    /// Draws a small picture into a box: a bullet.
    pub fn stamp(&self, part: &Arc<str>, at: Rect) -> WinResult<()> {
        let side = |points: f32| (points * self.scale).ceil().clamp(1.0, 512.0) as u32;
        let found = self.pixels(Wanted {
            part: part.clone(),
            region: None,
            size: Size::Pixels(side(at.width()), side(at.height())),
            recolor: Vec::new(),
            framed: false,
        });
        let Ok(found) = found else {
            return Ok(());
        };
        let bitmap = self.bitmap(found.size, &found.bytes)?;
        // SAFETY: the bitmap was made for this target; the rectangle outlives the call.
        unsafe {
            self.target.DrawBitmap(
                &bitmap,
                Some(&rect(at)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        Ok(())
    }

    /// Keeps drawing inside a rectangle of the current space until [`unclip`](Self::unclip).
    pub fn clip(&self, r: Rect) {
        // SAFETY: the rectangle outlives the call; every caller undoes this before the drawing ends.
        unsafe {
            self.target
                .PushAxisAlignedClip(&rect(r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
    }

    pub fn unclip(&self) {
        // SAFETY: undoes `clip`.
        unsafe { self.target.PopAxisAlignedClip() };
    }

    pub fn paint_rect(&self, r: Rect, brush: &ID2D1Brush) {
        // SAFETY: the brush was made for this target; the rectangle outlives the call.
        unsafe { self.target.FillRectangle(&rect(r), brush) };
    }

    /// Draws the shape once more in the shadow's colour, blurred, behind where it will be.
    fn shadow(&mut self, shape: &Shape, shadow: &Shadow, page: Rect) -> Result<(), Fail> {
        let blur = shadow.blur * self.scale;
        let line = shape.stroke.as_ref().map_or(0.0, |stroke| stroke.width);
        // The shape's box and the shadow's, in pixels.
        let map = shape.matrix.then(self.base);
        let (w, h) = shape.size;
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|p| map.apply(p));
        let edge = blur + line * self.scale + 1.0;
        let offset = (shadow.offset.0 * self.scale, shadow.offset.1 * self.scale);
        let side = |pick: fn(f32, f32) -> f32, axis: fn(&Point) -> f32, start| {
            corners.iter().map(axis).fold(start, pick)
        };
        let page = Rect::new(0.0, 0.0, page.r * self.scale, page.b * self.scale);
        // Only what lands on the page.
        let area = Rect::new(
            (side(f32::min, |p| p.0, f32::MAX) - edge).max(page.l - offset.0 - blur),
            (side(f32::min, |p| p.1, f32::MAX) - edge).max(page.t - offset.1 - blur),
            (side(f32::max, |p| p.0, f32::MIN) + edge).min(page.r - offset.0 + blur),
            (side(f32::max, |p| p.1, f32::MIN) + edge).min(page.b - offset.1 + blur),
        );
        if area.width() < 1.0 || area.height() < 1.0 {
            return Ok(());
        }
        // A wide blur hides detail, so it is worked out on a smaller sheet.
        let coarse = match blur {
            b if b > 32.0 => 8.0,
            b if b > 16.0 => 4.0,
            b if b > 6.0 => 2.0,
            _ => 1.0,
        };
        let size = (
            (area.width() / coarse).ceil() as u32,
            (area.height() / coarse).ceil() as u32,
        );
        let cost = size.0.saturating_mul(size.1);
        let Some(left) = self.shadow_budget.checked_sub(cost) else {
            return Ok(());
        };
        self.shadow_budget = left;

        let (sheet, target) = self.tools.sheet(size.0, size.1).map_err(fail_)?;
        let mut small = Canvas {
            tools: self.tools,
            pictures: self.pictures,
            package: self.package,
            cancel: self.cancel,
            metafiles: self.metafiles,
            target,
            base: self
                .base
                .then(Matrix::translate(-area.l, -area.t))
                .then(Matrix::scale(1.0 / coarse, 1.0 / coarse)),
            placed: Matrix::IDENTITY,
            scale: self.scale / coarse,
            simplified: false,
            shadow_budget: 0,
        };
        // SAFETY: a drawing on a target of its own, ended below unless an error discards it.
        unsafe {
            small.target.BeginDraw();
            small.target.Clear(None);
        }
        small.place(shape.matrix);
        small.outlines(shape)?;
        // SAFETY: ends the drawing begun above.
        unsafe { small.target.EndDraw(None, None) }.map_err(fail_)?;
        let mut bytes = pixels(&sheet, size.0, size.1).map_err(fail_)?;

        let mut alpha: Vec<u8> = bytes.as_chunks::<4>().0.iter().map(|p| p[3]).collect();
        soften(&mut alpha, size.0 as usize, size.1 as usize, blur / coarse);
        let c = shadow.color;
        for (pixel, a) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
            let a = f32::from(a) * c.a;
            *pixel = [c.b * a, c.g * a, c.r * a, a].map(|v| v.round() as u8);
        }
        let bitmap = self.bitmap(size, &bytes).map_err(fail_)?;
        let to = Rect::sized(
            area.l + offset.0,
            area.t + offset.1,
            size.0 as f32 * coarse,
            size.1 as f32 * coarse,
        );
        // SAFETY: the bitmap was made for this target; the matrix and the rectangle outlive the calls.
        unsafe {
            self.target.SetTransform(&matrix(Matrix::IDENTITY));
            self.target.DrawBitmap(
                &bitmap,
                Some(&rect(to)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        Ok(())
    }
}

/// [`fail`] where a local is called `fill` or `fail` already.
fn fail_(error: windows_core::Error) -> Fail {
    fail(error)
}

fn stretched(m: Matrix) -> D2D1_BRUSH_PROPERTIES {
    D2D1_BRUSH_PROPERTIES {
        opacity: 1.0,
        transform: matrix(m),
    }
}

fn cap(cap: Cap) -> D2D1_CAP_STYLE {
    match cap {
        Cap::Flat => D2D1_CAP_STYLE_FLAT,
        Cap::Round => D2D1_CAP_STYLE_ROUND,
        Cap::Square => D2D1_CAP_STYLE_SQUARE,
    }
}

/// Blurs over `reach` pixels: three passes of a moving average, which together look like a bell curve.
fn soften(alpha: &mut [u8], width: usize, height: usize, reach: f32) {
    // A blur radius in the file is where the shadow ends. The bell curve ends at about two and a half deviations.
    let deviation = reach / 2.5;
    let window = (deviation * 1.88 + 0.5) as usize;
    let radius = window / 2;
    if radius == 0 {
        return;
    }
    let mut line = Vec::new();
    for _ in 0..3 {
        for row in alpha.chunks_exact_mut(width) {
            line.clear();
            line.extend_from_slice(row);
            average(&line, radius, |i, v| row[i] = v);
        }
        for x in 0..width {
            line.clear();
            line.extend(alpha[x..].iter().step_by(width));
            debug_assert_eq!(line.len(), height);
            average(&line, radius, |y, v| alpha[y * width + x] = v);
        }
    }
}

/// Gives each place the average of itself and `radius` neighbours on both sides. Beyond the ends is nothing.
fn average(line: &[u8], radius: usize, mut put: impl FnMut(usize, u8)) {
    let at = |i: usize| line.get(i).copied().map_or(0, u32::from);
    let count = 2 * radius as u32 + 1;
    let mut sum: u32 = (0..radius).map(at).sum();
    for i in 0..line.len() {
        sum += at(i + radius);
        put(i, ((sum + count / 2) / count) as u8);
        if i >= radius {
            sum -= at(i - radius);
        }
    }
}

/// Whether a preset pattern shows its front colour at a place in its 8 by 8 cell.
///
/// The percentages are ordered dither at that density; the others are written as the rule they follow.
#[allow(clippy::manual_is_multiple_of)] // a table of rules, which compare better when all are written alike
fn dot(name: &str, x: u32, y: u32) -> bool {
    if let Some(percent) = name.strip_prefix("pct") {
        const ORDER: [[u32; 8]; 8] = [
            [0, 32, 8, 40, 2, 34, 10, 42],
            [48, 16, 56, 24, 50, 18, 58, 26],
            [12, 44, 4, 36, 14, 46, 6, 38],
            [60, 28, 52, 20, 62, 30, 54, 22],
            [3, 35, 11, 43, 1, 33, 9, 41],
            [51, 19, 59, 27, 49, 17, 57, 25],
            [15, 47, 7, 39, 13, 45, 5, 37],
            [63, 31, 55, 23, 61, 29, 53, 21],
        ];
        let percent: u32 = percent.parse().unwrap_or(50);
        return ORDER[y as usize][x as usize] * 100 < percent * 64;
    }
    let down = (x + 8 - y) % 8;
    let up = (x + y) % 8;
    let (cx, cy) = (x % 4, y % 4);
    match name {
        "horz" => y == 0,
        "ltHorz" => cy == 0,
        "narHorz" => y % 2 == 0,
        "dkHorz" => cy < 2,
        "vert" => x == 0,
        "ltVert" => cx == 0,
        "narVert" => x % 2 == 0,
        "dkVert" => cx < 2,
        "dashHorz" => (y == 0 && x < 4) || (y == 4 && x >= 4),
        "dashVert" => (x == 0 && y < 4) || (x == 4 && y >= 4),
        "cross" | "lgGrid" => x == 0 || y == 0,
        "smGrid" => cx == 0 || cy == 0,
        "dotGrid" => (x == 0 && y % 2 == 0) || (y == 0 && x % 2 == 0),
        "dnDiag" => down == 0,
        "ltDnDiag" => down % 4 == 0,
        "dkDnDiag" => down % 4 < 2,
        "wdDnDiag" => down < 3,
        "dashDnDiag" => down % 4 == 0 && y < 4,
        "upDiag" => up == 7,
        "ltUpDiag" => up % 4 == 3,
        "dkUpDiag" => up % 4 > 1,
        "wdUpDiag" => up > 4,
        "dashUpDiag" => up % 4 == 3 && y < 4,
        "diagCross" => down == 0 || up == 7,
        "openDmnd" => down == 0 || up == 0,
        "dotDmnd" => (down == 0 || up == 0) && x % 2 == 0,
        "solidDmnd" => x.abs_diff(4) + y.abs_diff(4) < 4,
        "smCheck" => (x / 2 + y / 2) % 2 == 0,
        "lgCheck" => (x / 4 + y / 4) % 2 == 0,
        "horzBrick" => y % 4 == 0 || x == if y < 4 { 0 } else { 4 },
        "diagBrick" => up == 7 || (down == 0 && y < 4),
        "weave" => down % 4 == 0 || (up % 4 == 3 && y % 4 < 2),
        "plaid" => (y < 4 && (x + y) % 2 == 0) || (y >= 4 && x < 4),
        "wave" => cy == [2, 1, 1, 2, 3, 0, 0, 3][x as usize],
        "zigZag" => cy == [0, 1, 2, 3, 3, 2, 1, 0][x as usize],
        "trellis" => y % 2 == 0 || (x + y) % 4 == 1,
        "sphere" => (cx == 1 || cx == 2) != (cy == 1 || cy == 2),
        "shingle" => up == 7 || (down == 3 && y > 4),
        "divot" => (x == 1 && (1..3).contains(&y)) || (x == 5 && (5..7).contains(&y)),
        "smConfetti" => (x * 5 + y * 3) % 8 == 0,
        "lgConfetti" => (x / 2 * 3 + y / 2) % 4 == 0,
        _ => (x + y) % 2 == 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_spreads_and_keeps_its_weight() {
        let (w, h) = (41, 41);
        let mut alpha = vec![0u8; w * h];
        for y in 16..25 {
            for x in 16..25 {
                alpha[y * w + x] = 255;
            }
        }
        let before: u32 = alpha.iter().map(|a| u32::from(*a)).sum();
        soften(&mut alpha, w, h, 8.0);
        let after: u32 = alpha.iter().map(|a| u32::from(*a)).sum();
        assert!(before.abs_diff(after) < before / 20, "{before} {after}");
        assert!(alpha[20 * w + 20] < 255);
        assert!(alpha[20 * w + 12] > 0);
        assert_eq!(alpha[0], 0);
        assert_eq!(alpha[20 * w + 14], alpha[20 * w + 26], "symmetric");
        assert_eq!(alpha[14 * w + 20], alpha[20 * w + 14], "the same both ways");
    }

    #[test]
    fn dots_have_their_density() {
        for percent in [5, 10, 20, 25, 30, 40, 50, 60, 70, 75, 80, 90] {
            let name = format!("pct{percent}");
            let on = (0..64).filter(|i| dot(&name, i % 8, i / 8)).count() as i32;
            assert!((on * 100 / 64 - percent).abs() <= 3, "{name}: {on}");
        }
    }
}
