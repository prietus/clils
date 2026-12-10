//! Hand-drawn icons (folder, file, padlock) so we don't depend on fonts.

use image::{imageops, DynamicImage, Rgba, RgbaImage};

use crate::entry::Kind;

#[derive(Clone, Copy, Debug)]
pub struct Icon {
    pub kind: Kind,
    pub locked: bool,
}

const SS: u32 = 3; // supersampling to smooth edges

struct Canvas {
    img: RgbaImage,
    s: f32,
}

impl Canvas {
    fn new(size: u32) -> Self {
        let px = size.max(8) * SS;
        Canvas {
            img: RgbaImage::new(px, px),
            s: px as f32,
        }
    }

    fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Rgba<u8>, inside: impl Fn(f32, f32) -> bool) {
        let w = self.img.width() as i64;
        let (ax, ay) = ((x0 * self.s).floor() as i64, (y0 * self.s).floor() as i64);
        let (bx, by) = ((x1 * self.s).ceil() as i64, (y1 * self.s).ceil() as i64);
        for py in ay.max(0)..by.min(w) {
            for px in ax.max(0)..bx.min(w) {
                let (x, y) = ((px as f32 + 0.5) / self.s, (py as f32 + 0.5) / self.s);
                if inside(x, y) {
                    self.img.put_pixel(px as u32, py as u32, c);
                }
            }
        }
    }

    /// Rounded rectangle (coordinates 0..1).
    fn rrect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: Rgba<u8>) {
        self.fill(x0, y0, x1, y1, c, |x, y| {
            // max/min instead of clamp: with r≈0 rounding can make the bounds cross.
            let cx = x.max(x0 + r).min((x1 - r).max(x0 + r));
            let cy = y.max(y0 + r).min((y1 - r).max(y0 + r));
            let (dx, dy) = (x - cx, y - cy);
            x >= x0 && x <= x1 && y >= y0 && y <= y1 && dx * dx + dy * dy <= r * r
        });
    }

    fn triangle(&mut self, p: [(f32, f32); 3], c: Rgba<u8>) {
        let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
            (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
        };
        let x0 = p.iter().map(|q| q.0).fold(1.0, f32::min);
        let x1 = p.iter().map(|q| q.0).fold(0.0, f32::max);
        let y0 = p.iter().map(|q| q.1).fold(1.0, f32::min);
        let y1 = p.iter().map(|q| q.1).fold(0.0, f32::max);
        self.fill(x0, y0, x1, y1, c, |x, y| {
            let (a, b, d) = (
                edge(p[0], p[1], x, y),
                edge(p[1], p[2], x, y),
                edge(p[2], p[0], x, y),
            );
            (a >= 0.0 && b >= 0.0 && d >= 0.0) || (a <= 0.0 && b <= 0.0 && d <= 0.0)
        });
    }

    /// Upper half ring (a padlock shackle).
    fn arch(&mut self, cx: f32, cy: f32, r_out: f32, r_in: f32, c: Rgba<u8>) {
        self.fill(cx - r_out, cy - r_out, cx + r_out, cy, c, |x, y| {
            let d = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            y <= cy && d <= r_out * r_out && d >= r_in * r_in
        });
    }

    fn finish(self, size: u32) -> DynamicImage {
        let size = size.max(8);
        DynamicImage::ImageRgba8(imageops::resize(
            &self.img,
            size,
            size,
            imageops::FilterType::Triangle,
        ))
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Rgba<u8> {
    Rgba([r, g, b, 255])
}

fn themed(c: crate::theme::Rgb) -> Rgba<u8> {
    rgb(c.0[0], c.0[1], c.0[2])
}

fn accent(kind: Kind) -> Rgba<u8> {
    let t = &crate::theme::get().icons;
    themed(match kind {
        Kind::Image => t.image,
        Kind::Video => t.video,
        Kind::Audio => t.audio,
        Kind::Text => t.text,
        Kind::Archive => t.archive,
        Kind::Pdf => t.pdf,
        Kind::Dir | Kind::Other => t.other,
    })
}

/// Draws a square icon of `size` pixels on a transparent background.
pub fn draw(icon: Icon, size: u32) -> DynamicImage {
    let mut c = Canvas::new(size);
    let t = &crate::theme::get().icons;
    if icon.kind == Kind::Dir {
        let dark = themed(t.folder_shade);
        let light = themed(t.folder);
        c.rrect(0.08, 0.15, 0.46, 0.36, 0.05, dark); // tab
        c.rrect(0.08, 0.24, 0.92, 0.85, 0.05, dark); // back
        c.rrect(0.08, 0.33, 0.92, 0.85, 0.06, light); // front
    } else {
        let paper = themed(t.paper);
        let line = themed(t.paper_shade);
        let a = accent(icon.kind);
        c.rrect(0.20, 0.07, 0.80, 0.93, 0.04, paper);
        // Folded corner
        c.triangle([(0.60, 0.06), (0.81, 0.06), (0.81, 0.27)], Rgba([0, 0, 0, 0]));
        c.triangle([(0.60, 0.07), (0.60, 0.27), (0.80, 0.27)], line);
        if icon.kind == Kind::Text {
            for (i, w) in [0.44, 0.50, 0.38, 0.50, 0.30].iter().enumerate() {
                let y = 0.36 + i as f32 * 0.10;
                c.rrect(0.28, y, 0.28 + w, y + 0.04, 0.02, a);
            }
        } else {
            c.rrect(0.28, 0.36, 0.60, 0.40, 0.02, line);
            c.rrect(0.28, 0.46, 0.72, 0.50, 0.02, line);
            c.rrect(0.20, 0.60, 0.80, 0.80, 0.0, a); // color band by type
        }
    }
    if icon.locked {
        let red = themed(t.lock);
        c.arch(0.76, 0.68, 0.125, 0.07, rgb(0xF2, 0xF2, 0xF2));
        c.rrect(0.585, 0.66, 0.935, 0.95, 0.045, rgb(0x20, 0x20, 0x24));
        c.rrect(0.60, 0.675, 0.92, 0.935, 0.04, red);
    }
    c.finish(size)
}

/// "Play" badge in the corner to tell videos from photos.
pub fn play_badge(img: &mut RgbaImage) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let r = (w.min(h) * 0.16).max(5.0);
    let (cx, cy) = (r * 1.35, h - r * 1.35);
    let blend = |p: &mut Rgba<u8>, c: [u8; 3], a: f32| {
        for i in 0..3 {
            p.0[i] = (p.0[i] as f32 * (1.0 - a) + c[i] as f32 * a) as u8;
        }
        p.0[3] = 255;
    };
    let tri = [
        (cx - r * 0.35, cy - r * 0.5),
        (cx - r * 0.35, cy + r * 0.5),
        (cx + r * 0.55, cy),
    ];
    let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
        (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
    };
    let (x0, x1) = ((cx - r).max(0.0) as u32, ((cx + r) as u32).min(img.width() - 1));
    let (y0, y1) = ((cy - r).max(0.0) as u32, ((cy + r) as u32).min(img.height() - 1));
    for py in y0..=y1 {
        for px in x0..=x1 {
            let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
            if (x - cx).powi(2) + (y - cy).powi(2) > r * r {
                continue;
            }
            let s = [
                edge(tri[0], tri[1], x, y),
                edge(tri[1], tri[2], x, y),
                edge(tri[2], tri[0], x, y),
            ];
            let in_tri = s.iter().all(|v| *v >= 0.0) || s.iter().all(|v| *v <= 0.0);
            let p = img.get_pixel_mut(px, py);
            if in_tri {
                blend(p, [255, 255, 255], 0.95);
            } else {
                blend(p, [0, 0, 0], 0.6);
            }
        }
    }
}

/// Flattens transparency onto the terminal background color.
pub fn flatten(img: DynamicImage, bg: [u8; 3]) -> DynamicImage {
    if !img.color().has_alpha() {
        return img;
    }
    let mut rgba = img.into_rgba8();
    for p in rgba.pixels_mut() {
        let a = p.0[3] as u32;
        if a < 255 {
            for i in 0..3 {
                p.0[i] = ((p.0[i] as u32 * a + bg[i] as u32 * (255 - a)) / 255) as u8;
            }
            p.0[3] = 255;
        }
    }
    DynamicImage::ImageRgba8(rgba)
}
