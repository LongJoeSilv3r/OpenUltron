//! Drawn art: the desert-mesa wallpaper behind the glass, and the voice orb.

use rust_glass::prelude::*;
use rust_glass::Painter;

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// A ridge line from a few sine waves: deterministic, smooth, no noise crate needed.
fn ridge(x: f32, seed: f32, base: f32, amp: f32) -> f32 {
    // A slow wave turned into plateaus with steep sides: buttes and mesas.
    let s = (x * 3.6 + seed).sin() * 0.6 + (x * 8.1 + seed * 1.9).sin() * 0.3 + (x * 1.7 + seed * 0.7).sin() * 0.35;
    let mesa = smooth(0.18, 0.30, s);
    let detail = (x * 17.0 + seed * 5.0).sin() * 0.0012;
    base - amp * (0.12 + 0.88 * mesa) + detail
}

/// Renders the night-desert wallpaper: dusk sky, amber horizon glow, layered mesas, stars.
pub fn wallpaper(w: u32, h: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    let sky_top = [0.020, 0.024, 0.055];
    let sky_mid = [0.090, 0.050, 0.110];
    let horizon = [0.95, 0.42, 0.10];
    let layers: [([f32; 3], f32, f32, f32); 4] = [
        ([0.42, 0.16, 0.13], 0.70, 0.16, 0.3),
        ([0.24, 0.08, 0.09], 0.78, 0.15, 2.1),
        ([0.11, 0.045, 0.06], 0.87, 0.12, 4.4),
        ([0.04, 0.02, 0.03], 0.96, 0.08, 6.8),
    ];
    let glows: [(f32, f32, f32, [f32; 3], f32); 4] = [
        (0.70, 0.58, 0.30, [1.0, 0.55, 0.15], 0.85),
        (0.22, 0.52, 0.24, [0.95, 0.25, 0.35], 0.45),
        (0.50, 0.20, 0.35, [0.35, 0.20, 0.65], 0.35),
        (0.90, 0.25, 0.18, [0.20, 0.45, 0.85], 0.25),
    ];
    let aspect = w as f32 / h as f32;
    for j in 0..h {
        let v = j as f32 / h as f32;
        for i in 0..w {
            let u = i as f32 / w as f32;
            // Sky gradient, warm near the horizon line at v≈0.62.
            let mut c = mix(sky_top, sky_mid, smooth(0.0, 0.5, v));
            c = mix(c, horizon, smooth(0.36, 0.70, v) * 0.9);
            for (gx, gy, r, col, k) in glows {
                let dx = (u - gx) * aspect;
                let dy = v - gy;
                let d = (dx * dx + dy * dy).sqrt() / r;
                let g = (-d * d * 2.2).exp() * k;
                c = [c[0] + col[0] * g, c[1] + col[1] * g, c[2] + col[2] * g];
            }
            // Stars in the upper sky.
            if v < 0.45 {
                let hsh = ((i.wrapping_mul(73856093) ^ j.wrapping_mul(19349663)) % 10007) as f32 / 10007.0;
                if hsh > 0.9985 {
                    let b = (hsh - 0.9985) / 0.0015 * (1.0 - v / 0.45);
                    c = [c[0] + b * 0.8, c[1] + b * 0.8, c[2] + b * 0.9];
                }
            }
            // Mesa layers, back to front, with a lit rim.
            for (col, base, amp, seed) in layers {
                let y = ridge(u * aspect, seed, base, amp);
                if v > y {
                    let depth = smooth(y, y + 0.25, v);
                    let lit = (1.0 - smooth(y, y + 0.012, v)) * 0.6;
                    let body = mix(col, [col[0] * 0.5, col[1] * 0.5, col[2] * 0.6], depth);
                    c = [body[0] + horizon[0] * lit * 0.5, body[1] + horizon[1] * lit * 0.5, body[2] + horizon[2] * lit * 0.3];
                }
            }
            let k = ((j * w + i) * 4) as usize;
            for ch in 0..3 {
                // Light dithering avoids banding in the gradients.
                let n = (((i * 7 + j * 13 + ch as u32 * 5) % 17) as f32 / 17.0 - 0.5) / 255.0;
                px[k + ch] = ((c[ch] + n).clamp(0.0, 1.0).powf(1.0 / 1.1) * 255.0) as u8;
            }
            px[k + 3] = 255;
        }
    }
    px
}

/// The voice orb: a warm glowing sphere that swells with `level` (0..1) and breathes when idle.
/// `mode`: 0 idle, 1 thinking, 2 speaking, 3 listening.
pub fn orb(p: &mut Painter, center: Vec2, radius: f32, level: f32, time: f64, mode: u8) {
    let t = time as f32;
    let breathe = (t * 1.6).sin() * 0.5 + 0.5;
    let pulse = match mode {
        2 | 3 => level.clamp(0.0, 1.0),
        1 => ((t * 4.0).sin() * 0.5 + 0.5) * 0.35,
        _ => breathe * 0.12,
    };
    let (core, rim) = match mode {
        3 => (Color::hex(0xff5a3c), Color::hex(0xffb36b)),
        _ => (Color::hex(0xff8a1f), Color::hex(0xffd08a)),
    };
    let r = radius * (1.0 + pulse * 0.22);
    // Outer halo.
    for k in 0..4 {
        let rr = r * (1.35 + k as f32 * 0.32 + pulse * 0.5);
        let a = (0.16 - k as f32 * 0.035).max(0.02) * (0.6 + pulse);
        p.shadow(Rect::from_center_size(center, vec2(rr * 2.0, rr * 2.0)), rr, rr * 0.6, core.fade(a));
    }
    // Body with a gradient from the lit rim to a deep core.
    let body = Rect::from_center_size(center, vec2(r * 2.0, r * 2.0));
    p.gradient(body, r, rim, Color::hex(0xb3360a), vec2(0.35, 1.0));
    // Swirling inner light.
    for k in 0..3 {
        let a = t * (0.7 + k as f32 * 0.35) + k as f32 * 2.1;
        let off = vec2(a.cos(), a.sin()) * r * (0.28 + pulse * 0.1);
        let s = r * (0.75 - k as f32 * 0.15);
        p.shadow(Rect::from_center_size(center + off, vec2(s, s)), s * 0.5, s * 0.45, Color::hex(0xffe2b8).fade(0.28 + pulse * 0.3));
    }
    // Specular highlight.
    let hl = Rect::from_center_size(center + vec2(-r * 0.28, -r * 0.36), vec2(r * 0.5, r * 0.26));
    p.shadow(hl, r * 0.13, r * 0.18, Color::white(0.30));
    p.stroke(body, r, 1.0, Color::white(0.25));
}

/// A microphone drawn with shapes (the icon set has no mic).
pub fn mic(p: &mut Painter, center: Vec2, size: f32, color: Color) {
    let w = size * 0.36;
    let h = size * 0.56;
    let capsule = Rect::from_center_size(center - vec2(0.0, size * 0.12), vec2(w, h));
    p.fill(capsule, w * 0.5, color);
    let stroke = (size * 0.09).max(1.4);
    let r = size * 0.32;
    let c = center - vec2(0.0, size * 0.08);
    let steps = 10;
    for k in 0..steps {
        let a0 = std::f32::consts::PI * (k as f32 / steps as f32);
        let a1 = std::f32::consts::PI * ((k + 1) as f32 / steps as f32);
        p.line(c + vec2(a0.cos() * r, a0.sin() * r), c + vec2(a1.cos() * r, a1.sin() * r), stroke, color);
    }
    p.line(c + vec2(0.0, r), c + vec2(0.0, r + size * 0.16), stroke, color);
    p.line(c + vec2(-size * 0.16, r + size * 0.16), c + vec2(size * 0.16, r + size * 0.16), stroke, color);
}
