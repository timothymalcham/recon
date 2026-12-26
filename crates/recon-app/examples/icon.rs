//! Draws the app's icon: `cargo run -p recon-app --features shots --example icon -- <out.png>`.
//!
//! Three boxes of a map and a lit path through them, on the dark rounded
//! square macOS icons sit on. Everything is a distance to a shape, so edges
//! are smooth at any size without drawing it larger first.

use image::{Rgba, RgbaImage};

const SIZE: u32 = 1024;

type P = (f32, f32);

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn hex(c: u32) -> [f32; 3] {
    [(c >> 16 & 255) as f32 / 255.0, (c >> 8 & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
}

/// Distance from a point to a rounded rectangle; negative inside.
fn round_rect(p: P, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let (qx, qy) = ((p.0 - cx).abs() - (w / 2.0 - r), (p.1 - cy).abs() - (h / 2.0 - r));
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

fn segment(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    ((p.0 - a.0 - dx * t).powi(2) + (p.1 - a.1 - dy * t).powi(2)).sqrt()
}

fn curve(c: [P; 4]) -> Vec<P> {
    (0..=48)
        .map(|i| {
            let t = i as f32 / 48.0;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            (0..4).fold((0.0, 0.0), |acc, k| (acc.0 + c[k].0 * w[k], acc.1 + c[k].1 * w[k]))
        })
        .collect()
}

/// How much of a pixel a shape covers, from its distance to the shape's edge.
fn cover(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

fn main() {
    let out = std::env::args().nth(1).expect("where to write the PNG");
    let boxes: [(f32, f32, f32, f32, u32); 3] =
        [(196.0, 232.0, 300.0, 156.0, 0xd39a6a), (528.0, 434.0, 300.0, 156.0, 0x6fa8c7), (196.0, 636.0, 300.0, 156.0, 0xd4c26a)];
    // From the first box's side, down into the second, and back to the third.
    let mut path = curve([(496.0, 310.0), (700.0, 310.0), (772.0, 330.0), (772.0, 434.0)]);
    path.extend(curve([(772.0, 590.0), (772.0, 694.0), (700.0, 714.0), (496.0, 714.0)]));
    let stops: [P; 3] = [(496.0, 310.0), (772.0, 512.0), (496.0, 714.0)];
    let (bg_top, bg_bottom, card, border, accent) = (hex(0x1d2129), hex(0x0f1114), hex(0x262b35), hex(0x3a4250), hex(0x6ea8fe));

    let mut img = RgbaImage::new(SIZE, SIZE);
    for (px, py, pixel) in img.enumerate_pixels_mut() {
        let p = (px as f32 + 0.5, py as f32 + 0.5);
        // The square every macOS icon is drawn on, with its margin.
        let plate = round_rect(p, 100.0, 100.0, 824.0, 824.0, 186.0);
        let alpha = cover(plate);
        if alpha <= 0.0 {
            *pixel = Rgba([0, 0, 0, 0]);
            continue;
        }
        let mut c = mix(bg_top, bg_bottom, ((p.1 - 100.0) / 824.0).clamp(0.0, 1.0));
        // A hairline of light inside the plate's edge.
        c = mix(c, hex(0x4a5261), cover(plate.abs() - 1.5 + 0.5) * 0.55 * cover(plate + 1.0));
        for (x, y, w, h, lang) in boxes {
            let d = round_rect(p, x, y, w, h, 30.0);
            c = mix(c, border, cover(d));
            c = mix(c, card, cover(d + 4.0));
            c = mix(c, hex(lang), cover(round_rect(p, x + 30.0, y + 36.0, 12.0, h - 72.0, 6.0)));
            // Two lines of text, as bars.
            c = mix(c, hex(0xcfd5df), cover(round_rect(p, x + 66.0, y + 46.0, w * 0.40, 20.0, 10.0)) * 0.9);
            c = mix(c, hex(0x6b7485), cover(round_rect(p, x + 66.0, y + 90.0, w * 0.26, 16.0, 8.0)) * 0.9);
        }
        // The middle box hides the path where it passes behind it.
        let near = path.windows(2).filter(|w| (w[0].1 - w[1].1).abs() + (w[0].0 - w[1].0).abs() < 40.0).map(|w| segment(p, w[0], w[1])).fold(f32::MAX, f32::min);
        let behind = cover(round_rect(p, boxes[1].0, boxes[1].1, boxes[1].2, boxes[1].3, 30.0));
        c = mix(c, accent, cover(near - 9.0) * (1.0 - behind));
        for (n, stop) in stops.iter().enumerate() {
            let d = ((p.0 - stop.0).powi(2) + (p.1 - stop.1).powi(2)).sqrt();
            let on_box = n == 1;
            c = mix(c, hex(0x0f1114), cover(d - 40.0));
            c = mix(c, accent, cover(d - 31.0));
            c = mix(c, hex(0x0f1114), cover(d - if on_box { 0.0 } else { 13.0 }));
        }
        *pixel = Rgba([(c[0] * 255.0).round() as u8, (c[1] * 255.0).round() as u8, (c[2] * 255.0).round() as u8, (alpha * 255.0).round() as u8]);
    }
    img.save(&out).expect("write the PNG");
}
