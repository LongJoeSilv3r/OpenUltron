//! The HUD look, after Ultron's neural interface: a living web of filaments for a core,
//! turning dashed rings, glowing meters, corner-bracketed glass panels and a dark grid.

use rust_glass::prelude::*;
use rust_glass::Painter;

use std::f32::consts::{PI, TAU};

/// Interface colours that follow the accent.
#[derive(Clone, Copy)]
pub struct Palette {
    pub acc: Color,
    pub text: Color,
    pub muted: Color,
    pub hot: Color,
}

impl Palette {
    pub fn new(acc: Color) -> Self {
        Palette {
            acc,
            text: Color::rgb(1.0, 0.95, 0.92).lerp(acc, 0.06),
            muted: Color::rgb(0.70, 0.66, 0.64).lerp(acc, 0.28),
            hot: Color::hex(0xffcf6b),
        }
    }
}

pub const ACCENTS: [(&str, u32); 8] = [
    ("Mesa amber", 0xff8a1f),
    ("Ultron red", 0xff2a1f),
    ("Neon blue", 0x2f9bff),
    ("Arc cyan", 0x3ee6ff),
    ("Crimson", 0xff4d5e),
    ("Gold", 0xffc247),
    ("Emerald", 0x3dffa8),
    ("Violet", 0xb388ff),
];

pub fn parse_hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0xff8a1f)
}

/// The backdrop: a dark radial glow in the accent colour with a fading grid.
pub fn backdrop(w: u32, h: u32, acc: Color) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    let bg = [0.027, 0.008, 0.012];
    let centre = [0.086 + acc.r * 0.14, 0.016 + acc.g * 0.14, 0.02 + acc.b * 0.14];
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.45);
    let diag = ((w * w + h * h) as f32).sqrt() * 0.5;
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f32 - cx) / (w as f32 * 0.5);
            let dy = (y as f32 - cy) / (h as f32 * 0.5);
            let d = (dx * dx + dy * dy).sqrt();
            let mut c = if d < 0.55 {
                let t = d / 0.55;
                [centre[0] + (bg[0] - centre[0]) * t, centre[1] + (bg[1] - centre[1]) * t, centre[2] + (bg[2] - centre[2]) * t]
            } else {
                let t = ((d - 0.55) / 0.45).min(1.0);
                [bg[0] * (1.0 - t), bg[1] * (1.0 - t), bg[2] * (1.0 - t)]
            };
            // Grid, 56 px, fading out towards the edges.
            let gx = (x % 56) == 0;
            let gy = (y % 56) == 0;
            if gx || gy {
                let r = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt() / diag;
                let mask = (1.0 - ((r - 0.2) / 0.45).clamp(0.0, 1.0)) * 0.03;
                c = [c[0] + acc.r * mask, c[1] + acc.g * mask, c[2] + acc.b * mask];
            }
            let i = ((y * w + x) * 4) as usize;
            let dither = ((x * 7 + y * 13) % 5) as f32 / 5.0 / 255.0;
            px[i] = ((c[0] + dither).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
            px[i + 1] = ((c[1] + dither).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
            px[i + 2] = ((c[2] + dither).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
            px[i + 3] = 255;
        }
    }
    px
}

struct Impulse {
    a: usize,
    b: usize,
    u: f32,
    gen: u8,
    speed: f32,
}

/// The neural core: nodes on and inside a sphere, wired to their nearest neighbours.
pub struct Mesh {
    pts: Vec<[f32; 3]>,
    seed: Vec<f32>,
    edges: Vec<(usize, usize)>,
    adj: Vec<Vec<usize>>,
    sparks: Vec<(usize, f32)>,
    imp: Vec<Impulse>,
    flash: Vec<f32>,
    kick: f32,
    proj: Vec<[f32; 3]>,
    rng: u32,
    last_mode: u8,
}

impl Mesh {
    pub fn new() -> Self {
        let (shell, inner, links, sparks) = (520usize, 150usize, 3usize, 70usize);
        let n = shell + inner;
        let mut s: u64 = 7;
        let mut rnd = move || {
            s = (s * 16807) % 2147483647;
            s as f32 / 2147483647.0
        };
        let golden = PI * (3.0 - 5f32.sqrt());
        let mut pts = Vec::with_capacity(n);
        let mut seed = Vec::with_capacity(n);
        for i in 0..n {
            let (x, y, z, r);
            if i < shell {
                y = 1.0 - (i as f32 / (shell - 1) as f32) * 2.0;
                let ring = (1.0 - y * y).sqrt();
                x = (golden * i as f32).cos() * ring;
                z = (golden * i as f32).sin() * ring;
                r = 0.72 + rnd() * 0.32;
            } else {
                let u = rnd() * 2.0 - 1.0;
                let a = rnd() * TAU;
                let ring = (1.0 - u * u).sqrt();
                x = a.cos() * ring;
                y = u;
                z = a.sin() * ring;
                r = 0.08 + rnd().powf(0.7) * 0.6;
            }
            pts.push([x * r, y * r, z * r]);
            seed.push(rnd() * TAU);
        }
        let mut edges = vec![];
        let mut seen = std::collections::HashSet::new();
        for i in 0..n {
            let mut near: Vec<(f32, usize)> = (0..n)
                .filter(|&j| j != i)
                .map(|j| {
                    let d = (pts[i][0] - pts[j][0]).powi(2) + (pts[i][1] - pts[j][1]).powi(2) + (pts[i][2] - pts[j][2]).powi(2);
                    (d, j)
                })
                .collect();
            let k = if i < shell { links } else { links + 1 };
            near.select_nth_unstable_by(k, |a, b| a.0.total_cmp(&b.0));
            for &(_, j) in &near[..k] {
                let key = (i.min(j), i.max(j));
                if seen.insert(key) {
                    edges.push(key);
                }
            }
        }
        let mut adj = vec![vec![]; n];
        for &(a, b) in &edges {
            adj[a].push(b);
            adj[b].push(a);
        }
        let sparks = (0..sparks).map(|_| (((rnd() * edges.len() as f32) as usize).min(edges.len() - 1), rnd())).collect();
        Mesh { pts, seed, edges, adj, sparks, imp: vec![], flash: vec![0.0; n], kick: 0.0, proj: vec![[0.0; 3]; n], rng: 12345, last_mode: 255 }
    }

    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng % 100_000) as f32 / 100_000.0
    }

    /// Fires `count` synapses: currents that start at random neurons and branch outward.
    pub fn fire(&mut self, count: usize, gen: u8) {
        if count >= 8 {
            self.kick = (self.kick + 0.14).min(0.3);
        }
        for _ in 0..count {
            if self.imp.len() >= 400 {
                break;
            }
            let a = (self.rand() * self.adj.len() as f32) as usize % self.adj.len();
            if self.adj[a].is_empty() {
                continue;
            }
            let pick = self.rand();
            let b = self.adj[a][(pick * self.adj[a].len() as f32) as usize % self.adj[a].len()];
            let speed = 0.035 + self.rand() * 0.03;
            self.imp.push(Impulse { a, b, u: 0.0, gen, speed });
        }
    }

    /// Draws one frame. `t` in seconds, `level` 0..1 voice loudness, `mode` 0 idle, 1 thinking, 2 speaking, 3 listening.
    pub fn draw(&mut self, p: &mut Painter, c: Vec2, radius: f32, t: f32, level: f32, mode: u8, col: Color) {
        if mode != self.last_mode {
            self.fire(match mode {
                1 => 14,
                0 => 2,
                _ => 8,
            }, 6);
            self.last_mode = mode;
        }
        let rate = match mode {
            1 => 0.45,
            0 => 0.012,
            _ => 0.03 + level * 0.9,
        };
        if self.rand() < rate {
            self.fire(1 + (level * 3.0) as usize, 4);
        }

        let tm = t * 1000.0;
        self.kick *= 0.965;
        let r = radius * (1.0 + 0.13 * (tm * 0.00033).sin() + 0.05 * (tm * 0.00011 + 1.0).sin() + self.kick);
        let cxp = c.x + r * 0.05 * (tm * 0.00021).sin();
        let cyp = c.y + r * 0.04 * (tm * 0.00017 + 2.0).sin();
        let ay = tm * 0.00016 + level * 0.4;
        let ax = 0.35 + (tm * 0.00007).sin() * 0.25;
        let (cx, sx) = (ax.cos(), ax.sin());
        let f = 3.2;
        for i in 0..self.pts.len() {
            let [px, py, pz] = self.pts[i];
            let k = 1.0 + 0.2 * (px * 5.2 + tm * 0.0007).sin() * (py * 4.1 - tm * 0.00055).cos()
                + 0.13 * (pz * 6.3 + py * 2.0 + tm * 0.0009).sin()
                + 0.04 * (tm * 0.0013 + self.seed[i]).sin()
                + level * (0.1 + 0.16 * (tm * 0.011 + self.seed[i] * 3.0).sin());
            let sw = ay + 0.7 * (tm * 0.00031 + py * 2.4).sin();
            let (cy, sy) = (sw.cos(), sw.sin());
            let (x0, y0, z0) = (px * k, py * k, pz * k);
            let x1 = x0 * cy + z0 * sy;
            let z1 = -x0 * sy + z0 * cy;
            let y2 = y0 * cx - z1 * sx;
            let z2 = y0 * sx + z1 * cx;
            let pr = f / (f - z2);
            self.proj[i] = [cxp + x1 * r * pr, cyp + y2 * r * pr, z2];
        }

        // Back glow and churning smoke.
        let glow = |p: &mut Painter, at: Vec2, rad: f32, color: Color| {
            p.shadow(Rect::from_center_size(at, Vec2::splat(rad)), rad * 0.5, rad * 0.9, color);
        };
        glow(p, vec2(c.x, c.y), r * 1.6, col.fade(0.22));
        for i in 0..6 {
            let a = tm * 0.00022 * if i % 2 == 1 { 1.0 } else { -1.0 } + i as f32 * 0.9;
            let d = r * 0.42 * (0.55 + 0.45 * (tm * 0.0004 + i as f32 * 1.7).sin());
            let at = vec2(cxp + a.cos() * d, cyp + a.sin() * d * 0.8);
            let br = r * (0.42 + 0.18 * (tm * 0.0005 + i as f32 * 2.0).sin() + level * 0.15);
            glow(p, at, br, col.fade(0.10));
        }

        // Strands in three depth layers: far ones dim and thin, near ones bright.
        let lw = (r / 260.0).max(0.6);
        let bright = col.lerp(Color::WHITE, 0.55);
        for layer in 0..3 {
            let bloom = col.fade((0.06 + layer as f32 * 0.07) * (0.8 + level * 0.6));
            let core = if layer == 2 { bright } else { col }.fade(((0.22 + layer as f32 * 0.22) * (0.85 + level * 0.5)).min(1.0));
            for e in 0..self.edges.len() {
                let (a, b) = self.edges[e];
                let z = (self.proj[a][2] + self.proj[b][2]) / 2.0;
                let l = if z < -0.33 { 0 } else if z < 0.33 { 1 } else { 2 };
                if l != layer {
                    continue;
                }
                let (x0, y0, x1, y1) = (self.proj[a][0], self.proj[a][1], self.proj[b][0], self.proj[b][1]);
                // Bent like a nerve fibre: two segments through a drifting midpoint.
                let bend = 0.16 * (self.seed[a] * 5.0 + self.seed[b] + tm * 0.0006).sin();
                let m = vec2((x0 + x1) / 2.0 - (y1 - y0) * bend, (y0 + y1) / 2.0 + (x1 - x0) * bend);
                if layer > 0 {
                    p.line(vec2(x0, y0), m, lw * (2.2 + layer as f32 * 0.8), bloom);
                    p.line(m, vec2(x1, y1), lw * (2.2 + layer as f32 * 0.8), bloom);
                }
                p.line(vec2(x0, y0), m, lw * (0.45 + layer as f32 * 0.3), core);
                p.line(m, vec2(x1, y1), lw * (0.45 + layer as f32 * 0.3), core);
            }
        }

        // Sparks racing along strands.
        let speed = 0.4 + level * 2.5;
        for k in 0..self.sparks.len() {
            let (e, off) = self.sparks[k];
            let u = (off + t * speed).fract();
            let (a, b) = self.edges[e];
            let x = self.proj[a][0] + (self.proj[b][0] - self.proj[a][0]) * u;
            let y = self.proj[a][1] + (self.proj[b][1] - self.proj[a][1]) * u;
            let z = self.proj[a][2];
            let s = (lw * (1.2 + z)).max(0.3) * 2.0;
            p.fill(Rect::from_center_size(vec2(x, y), Vec2::splat(s)), s * 0.5, Color::WHITE.fade(0.35 + 0.5 * (z + 1.0) / 2.0));
        }

        // Synapses: current running along strands, the neuron flashing on arrival.
        let mut next = Vec::with_capacity(self.imp.len());
        let imps = std::mem::take(&mut self.imp);
        let hot = col.lerp(Color::WHITE, 0.7);
        for mut m in imps {
            m.u += m.speed * (1.0 + level);
            let (a, b) = (self.proj[m.a], self.proj[m.b]);
            let u = m.u.min(1.0);
            let h = vec2(a[0] + (b[0] - a[0]) * u, a[1] + (b[1] - a[1]) * u);
            let t0 = (u - 0.8).max(0.0);
            let tail = vec2(a[0] + (b[0] - a[0]) * t0, a[1] + (b[1] - a[1]) * t0);
            let near = 0.55 + 0.45 * (b[2] + 1.0) / 2.0;
            p.line(tail, h, lw * 6.0, col.fade(0.6 * near));
            p.line(tail, h, lw * 2.0, hot.fade(0.95 * near));
            p.fill(Rect::from_center_size(h, Vec2::splat(lw * 6.4)), lw * 3.2, Color::WHITE);
            if m.u < 1.0 {
                next.push(m);
            } else {
                self.flash[m.b] = 1.0;
                if m.gen > 0 {
                    let kids = 1 + (self.rand() < 0.45) as usize;
                    for _ in 0..kids {
                        let pick = self.rand();
                        let nb = &self.adj[m.b];
                        if nb.is_empty() || next.len() >= 400 {
                            break;
                        }
                        let c2 = nb[(pick * nb.len() as f32) as usize % nb.len()];
                        if c2 != m.a {
                            next.push(Impulse { a: m.b, b: c2, u: 0.0, gen: m.gen - 1, speed: m.speed });
                        }
                    }
                }
            }
        }
        self.imp = next;
        for i in 0..self.flash.len() {
            let fl = self.flash[i];
            if fl < 0.02 {
                continue;
            }
            let at = vec2(self.proj[i][0], self.proj[i][1]);
            glow(p, at, lw * 10.0 * fl, col.lerp(Color::WHITE, 0.4).fade(fl));
            p.fill(Rect::from_center_size(at, Vec2::splat(lw * 4.0 * fl)), lw * 2.0 * fl, Color::WHITE.fade(fl));
            self.flash[i] = fl * 0.9;
        }

        // White-hot core.
        let cr = r * (0.22 + level * 0.25 + 0.02 * (tm / 500.0).sin());
        glow(p, vec2(cxp, cyp), cr * 2.2, col.fade(0.35));
        glow(p, vec2(cxp, cyp), cr * 1.2, col.lerp(Color::WHITE, 0.6).fade(0.55));
        glow(p, vec2(cxp, cyp), cr * 0.5, Color::WHITE.fade(0.9));
    }
}

/// A dashed ring. `dash` and `gap` are lengths along the ring; `rot` turns it.
pub fn dashed_ring(p: &mut Painter, c: Vec2, r: f32, width: f32, dash: f32, gap: f32, rot: f32, color: Color) {
    let step = dash + gap;
    let n = ((TAU * r) / step).floor().max(1.0) as usize;
    let step_a = TAU / n as f32;
    let dash_a = step_a * dash / step;
    for i in 0..n {
        p.arc(c, r, width, rot + i as f32 * step_a, dash_a, color, color);
    }
}

/// Ultron's ring set around the core, scaled from a 400-unit design. `busy` spins the thinking arc.
pub fn rings(p: &mut Painter, c: Vec2, size: f32, t: f32, busy: bool, idle: bool, col: Color) {
    let s = size / 400.0;
    let alpha = if idle { 0.14 } else { 0.24 };
    let fast = if busy { 6.0 } else { 1.0 };
    let rot = |period: f32, dir: f32| dir * TAU * (t / period).fract();
    let k = col.fade(alpha);
    // Fine tick ring.
    dashed_ring(p, c, 192.0 * s, 9.0 * s, 1.4 * s, 5.3 * s, rot(120.0, 1.0), col.fade(alpha * 0.55));
    dashed_ring(p, c, 192.0 * s, 16.0 * s, 2.5 * s, 98.0 * s, rot(120.0, 1.0), k);
    dashed_ring(p, c, 172.0 * s, 2.5 * s, 290.0 * s, 70.0 * s, rot(40.0 / fast, -1.0), k);
    dashed_ring(p, c, 156.0 * s, 7.0 * s, 38.0 * s, 13.0 * s, rot(70.0, 1.0), col.fade(alpha * 0.3));
    dashed_ring(p, c, 140.0 * s, 1.5 * s, 210.0 * s, 230.0 * s, rot(22.0 / fast, -1.0), k);
    dashed_ring(p, c, 124.0 * s, 3.0 * s, 60.0 * s, 120.0 * s, rot(30.0, 1.0), col.fade(alpha * 0.8));
    p.arc(c, 112.0 * s, 1.0 * s, 0.0, TAU, col.fade(alpha * 0.5), col.fade(alpha * 0.5));
    if busy {
        let a = TAU * (t / 1.1).fract();
        p.arc(c, 132.0 * s, 4.0 * s, a, 90.0 / 132.0, col.fade(0.9), col.fade(0.2));
    }
}

/// Darkens a glass panel and washes its top-left with the accent, like Ultron's panels.
pub fn wash(p: &mut Painter, r: Rect, corner: f32, pal: &Palette) {
    p.fill(r, corner, Color::black(0.28));
    p.gradient(r, corner, pal.acc.fade(0.09), pal.acc.fade(0.0), vec2(0.6, 1.0));
}

/// Accent brackets on a panel's top-left and bottom-right corners.
pub fn brackets(p: &mut Painter, r: Rect, corner: f32, col: Color) {
    let w = 2.0;
    p.arc(r.min + vec2(corner, corner), corner, w, PI, PI / 2.0, col, col);
    p.arc(r.max - vec2(corner, corner), corner, w, 0.0, PI / 2.0, col, col);
}

/// A thin glowing bar: `pct` 0..100.
pub fn track(p: &mut Painter, r: Rect, pct: f32, col: Color, hot: bool, pal: &Palette) {
    p.fill(r, r.height() / 2.0, pal.acc.fade(0.12));
    let w = r.width() * (pct / 100.0).clamp(0.0, 1.0);
    if w > 0.5 {
        let fr = Rect { min: r.min, max: vec2(r.min.x + w, r.max.y) };
        let c = if hot { pal.hot } else { col };
        p.shadow(fr, r.height() / 2.0, 8.0, c.fade(0.45));
        p.gradient(fr, r.height() / 2.0, c.fade(0.55), c, vec2(1.0, 0.0));
    }
}

/// A circular gauge with a number in the middle.
pub fn gauge(ui: &mut Ui, size: f32, pct: f32, label: &str, pal: &Palette) {
    let r = ui.allocate(vec2(size, size));
    let c = r.center();
    let rad = size / 2.0 - 5.0;
    let col = if pct < 60.0 { Color::hex(0xffb13d) } else { pal.acc };
    {
        let mut p = ui.painter();
        p.arc(c, rad, 6.0, 0.0, TAU, pal.acc.fade(0.14), pal.acc.fade(0.14));
        p.arc(c, rad, 6.0, -PI / 2.0, TAU * (pct / 100.0).clamp(0.001, 1.0), col, col);
    }
    let n = ui.layout_text(&format!("{}%", pct.round() as i32), &TextStyle::new(16.0).weight(Weight::Semibold).mono());
    let l = ui.layout_text(label, &TextStyle::new(8.0).mono());
    let mut p = ui.painter();
    p.text(c - vec2(n.size.x / 2.0, n.size.y * 0.75), &n, pal.text);
    p.text(c + vec2(-l.size.x / 2.0, n.size.y * 0.3), &l, pal.muted);
}

/// "LABEL ............ value" over a glowing track, with an optional sparkline.
pub fn meter(ui: &mut Ui, label: &str, value: &str, pct: f32, spark: Option<&[f32]>, warn_high: bool, pal: &Palette) {
    let w = ui.available_width();
    let lab = ui.layout_text(label, &TextStyle::new(10.5).mono());
    let val = ui.layout_text(value, &TextStyle::new(11.5).weight(Weight::Semibold).mono());
    let th = if spark.is_some() { 22.0 } else { 6.0 };
    let r = ui.allocate(vec2(w, lab.size.y + 5.0 + th));
    let hot = if warn_high { pct > 85.0 } else { pct < 30.0 };
    let mut p = ui.painter();
    p.text(r.min, &lab, pal.muted);
    p.text(vec2(r.max.x - val.size.x, r.min.y), &val, if hot { pal.hot } else { pal.text });
    let tr = Rect { min: vec2(r.min.x, r.max.y - th), max: r.max };
    match spark {
        Some(s) if s.len() > 1 => {
            p.fill(tr, 3.0, pal.acc.fade(0.08));
            let n = 40.0;
            let step = tr.width() / (n - 1.0);
            let start = n as usize - s.len().min(40);
            let pts: Vec<Vec2> = s.iter().rev().take(40).rev().enumerate().map(|(i, v)| vec2(tr.min.x + (start + i) as f32 * step, tr.max.y - 2.0 - (v / 100.0).clamp(0.0, 1.0) * (th - 4.0))).collect();
            for w in pts.windows(2) {
                p.line(w[0], w[1], 3.0, pal.acc.fade(0.25));
                p.line(w[0], w[1], 1.2, pal.acc);
            }
        }
        _ => track(&mut p, tr, pct, pal.acc, hot, pal),
    }
}

/// A compact row for the health list: label, bar, value.
pub fn health_row(ui: &mut Ui, label: &str, pct: f32, pal: &Palette) {
    let w = ui.available_width();
    let lab = ui.layout_text(label, &TextStyle::new(9.5).mono());
    let val = ui.layout_text(&format!("{}%", pct.round() as i32), &TextStyle::new(10.0).weight(Weight::Semibold).mono());
    let r = ui.allocate(vec2(w, lab.size.y.max(val.size.y)));
    let hot = pct < 30.0;
    let mut p = ui.painter();
    p.text(r.min, &lab, pal.muted);
    p.text(vec2(r.max.x - val.size.x, r.min.y), &val, if hot { pal.hot } else { pal.text });
    let bar = Rect { min: vec2(r.min.x + 92.0, r.center().y - 2.0), max: vec2(r.max.x - 40.0, r.center().y + 2.0) };
    track(&mut p, bar, pct, pal.acc, hot, pal);
}

/// Panel heading in spaced capitals.
pub fn heading(ui: &mut Ui, text: &str, pal: &Palette) {
    let spaced: String = text.chars().flat_map(|c| [c, ' ']).collect();
    ui.styled_text(spaced.trim_end(), TextStyle::new(11.0).weight(Weight::Semibold).mono(), pal.acc);
}

/// Label / value pair for the panel's fact list.
pub fn fact(ui: &mut Ui, label: &str, value: &str, pal: &Palette) {
    let w = ui.available_width();
    let lab = ui.layout_text(label, &TextStyle::new(10.0).mono());
    let maxv = w - lab.size.x - 12.0;
    let mut v = value.to_string();
    let mut val = ui.layout_text(&v, &TextStyle::new(11.5));
    while val.size.x > maxv && v.chars().count() > 4 {
        let n = v.chars().count();
        v = v.chars().take(n - 2).collect::<String>() + "…";
        v = v.replace("……", "…");
        val = ui.layout_text(&v, &TextStyle::new(11.5));
    }
    let r = ui.allocate(vec2(w, val.size.y.max(lab.size.y)));
    let mut p = ui.painter();
    p.text(r.min + vec2(0.0, 1.0), &lab, pal.muted);
    p.text(vec2(r.max.x - val.size.x, r.min.y), &val, pal.text);
}
