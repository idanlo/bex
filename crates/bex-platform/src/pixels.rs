//! Arithmetic on [`Image`]s. Straight alpha everywhere, except inside the functions that need it otherwise.

#![cfg_attr(not(windows), allow(dead_code))] // only the shell of Windows gives pictures that need work

use crate::Image;

impl Image {
    /// The same picture with its colours multiplied by the alpha, as GDI, Direct2D and drag images want it.
    pub fn premultiplied(mut self) -> Self {
        for pixel in self.pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            for color in &mut pixel[..3] {
                *color = ((u32::from(*color) * alpha + 127) / 255) as u8;
            }
        }
        self
    }

    /// Undoes [`premultiplied`](Self::premultiplied), as far as rounding allows.
    pub(crate) fn with_straight_alpha(mut self) -> Self {
        for pixel in self.pixels.as_chunks_mut::<4>().0 {
            let alpha = u32::from(pixel[3]);
            if alpha == 255 {
                continue; // nearly always: a photo has no other pixels
            }
            for color in &mut pixel[..3] {
                *color = match alpha {
                    0 => 0,
                    _ => ((u32::from(*color) * 255 + alpha / 2) / alpha).min(255) as u8,
                };
            }
        }
        self
    }

    /// Whether every pixel outside the square of `side` pixels at the top left is transparent.
    pub(crate) fn is_empty_outside(&self, side: u32) -> bool {
        let rows = self.pixels.chunks_exact(self.width as usize * 4);
        rows.enumerate().all(|(y, row)| {
            let from = if y < side as usize { side as usize } else { 0 };
            row.as_chunks::<4>()
                .0
                .iter()
                .skip(from)
                .all(|pixel| pixel[3] == 0)
        })
    }

    /// The square of `side` pixels at the top left.
    pub(crate) fn corner(&self, side: u32) -> Self {
        let (width, height) = (side.min(self.width), side.min(self.height));
        let rows = self.pixels.chunks_exact(self.width as usize * 4);
        Self {
            width,
            height,
            pixels: rows
                .take(height as usize)
                .flat_map(|row| &row[..width as usize * 4])
                .copied()
                .collect(),
        }
    }

    /// Lays `top` over this picture. Both have the same size, or nothing happens.
    pub(crate) fn draw_over(&mut self, top: &Image) {
        if (self.width, self.height) != (top.width, top.height) {
            return;
        }
        for (below, above) in self
            .pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(top.pixels.as_chunks::<4>().0)
        {
            let (a, b) = (u32::from(above[3]), u32::from(below[3]));
            // In 255ths of 255ths, so that nothing is rounded twice.
            let (over, under) = (a * 255, b * (255 - a));
            let alpha = over + under;
            if a == 0 || alpha == 0 {
                continue;
            }
            for (color, new) in below[..3].iter_mut().zip(&above[..3]) {
                *color = ((u32::from(*new) * over + u32::from(*color) * under + alpha / 2) / alpha)
                    as u8;
            }
            below[3] = ((alpha + 127) / 255) as u8;
        }
    }

    /// The picture in another, smaller size, as sharp as it can be without rings around edges.
    pub(crate) fn scaled_down(&self, width: u32, height: u32) -> Self {
        let (across, down) = (weights(self.width, width), weights(self.height, height));
        // Colours count by how much of them is there, or transparent pixels would bleed into the edges.
        let source: Vec<[f32; 4]> = self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let alpha = f32::from(p[3]) / 255.0;
                [
                    f32::from(p[0]) * alpha,
                    f32::from(p[1]) * alpha,
                    f32::from(p[2]) * alpha,
                    alpha,
                ]
            })
            .collect();
        let sum = |pixels: &mut dyn Iterator<Item = &[f32; 4]>, weights: &[f32]| {
            let mut out = [0.0f32; 4];
            for (pixel, weight) in pixels.zip(weights) {
                for (out, value) in out.iter_mut().zip(pixel) {
                    *out += value * weight;
                }
            }
            out
        };
        let mut narrow = Vec::with_capacity(width as usize * self.height as usize);
        for row in source.chunks_exact(self.width as usize) {
            narrow.extend(across.iter().map(|(at, w)| sum(&mut row[*at..].iter(), w)));
        }
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for (at, w) in &down {
            for x in 0..width as usize {
                let mut column = narrow[at * width as usize + x..]
                    .iter()
                    .step_by(width as usize);
                let [b, g, r, a] = sum(&mut column, w);
                let a = a.clamp(0.0, 1.0);
                // The cast cuts off below 0 and above 255.
                let color = |c: f32| {
                    if a > 0.0 { (c / a + 0.5) as u8 } else { 0 }
                };
                pixels.extend([color(b), color(g), color(r), (a * 255.0 + 0.5) as u8]);
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }
}

/// For each new pixel along one side: the first old pixel that counts, and how much each one from there on does.
fn weights(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let one = |i: u32| {
        let center = (i as f32 + 0.5) * ratio;
        let first = (center - 2.0 * ratio).floor().max(0.0) as usize;
        let end = ((center + 2.0 * ratio).ceil() as usize).min(from as usize);
        let mut weights: Vec<f32> = (first..end)
            .map(|at| catmull_rom((at as f32 + 0.5 - center) / ratio))
            .collect();
        let sum: f32 = weights.iter().sum();
        weights.iter_mut().for_each(|w| *w /= sum);
        (first, weights)
    };
    (0..to).map(one).collect()
}

fn catmull_rom(x: f32) -> f32 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Image {
        let all = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Image {
            width,
            height,
            pixels: all.flat_map(|(x, y)| pixel(x, y)).collect(),
        }
    }

    #[test]
    fn premultiplying_and_back() {
        let half = image(2, 1, |x, _| [200, 100, 50, if x == 0 { 128 } else { 255 }]);
        let there = half.clone().premultiplied();
        assert_eq!(there.pixels, [100, 50, 25, 128, 200, 100, 50, 255]);
        let back = there.with_straight_alpha();
        for (a, b) in back.pixels.iter().zip(&half.pixels) {
            assert!(a.abs_diff(*b) <= 1);
        }
        // Colour under full transparency is noise.
        let nothing = image(1, 1, |_, _| [9, 9, 9, 0]).with_straight_alpha();
        assert_eq!(nothing.pixels, [0, 0, 0, 0]);
    }

    #[test]
    fn a_small_icon_in_the_corner_of_a_large_one() {
        let small = image(16, 16, |x, y| {
            [1, 2, 3, if x < 4 && y < 4 { 255 } else { 0 }]
        });
        assert!(small.is_empty_outside(4) && !small.is_empty_outside(3));
        assert_eq!(small.corner(4), image(4, 4, |_, _| [1, 2, 3, 255]));
        let tall = image(16, 16, |_, y| [0, 0, 0, if y == 15 { 1 } else { 0 }]);
        assert!(!tall.is_empty_outside(8));
    }

    #[test]
    fn drawing_over() {
        let mut icon = image(3, 1, |x, _| [10, 10, 10, [255, 0, 128][x as usize]]);
        icon.draw_over(&image(3, 1, |x, _| {
            [200, 200, 200, [0, 128, 128][x as usize]]
        }));
        assert_eq!(icon.pixels[..4], [10, 10, 10, 255], "nothing above");
        assert_eq!(icon.pixels[4..8], [200, 200, 200, 128], "nothing below");
        // Two half-transparent layers: 75% covered, and the upper one shows twice as much.
        assert_eq!(icon.pixels[8..], [137, 137, 137, 192]);
        let before = icon.clone();
        icon.draw_over(&image(1, 1, |_, _| [0, 0, 0, 255]));
        assert_eq!(icon, before, "another size");
    }

    #[test]
    fn scaling_keeps_flat_colour_and_ignores_what_is_transparent() {
        for (from, to) in [(256, 96), (48, 40), (32, 20), (256, 16), (7, 7), (5, 1)] {
            let flat = image(from, from, |_, _| [10, 200, 90, 255]);
            assert_eq!(
                flat.scaled_down(to, to),
                image(to, to, |_, _| [10, 200, 90, 255]),
                "{from} to {to}"
            );
        }
        // White under full transparency must not lighten the edge.
        let edge = image(64, 64, |x, _| {
            if x < 32 {
                [0, 0, 0, 255]
            } else {
                [255, 255, 255, 0]
            }
        });
        let small = edge.scaled_down(9, 9);
        assert!(small.pixels.chunks(4).all(|p| p[3] == 0 || p[0] == 0));
        let wide = image(40, 10, |_, _| [1, 2, 3, 77]).scaled_down(20, 5);
        assert_eq!((wide.width, wide.height, wide.pixels.len()), (20, 5, 400));
        assert!(wide.pixels.chunks(4).all(|p| p == [1, 2, 3, 77]));
    }

    #[test]
    fn a_sharp_edge_stays_sharp() {
        let edge = image(64, 64, |x, _| {
            let c = if x < 32 { 0 } else { 255 };
            [c, c, c, 255]
        });
        let row = &edge.scaled_down(16, 16).pixels[..64];
        assert!(row[7 * 4] < 30 && row[8 * 4] > 225, "{row:?}");
    }
}
