//! Die Bildberechnung. Vorschau und gespeicherte Datei benutzen dieselben Funktionen.
use crate::geo::{Area, Mat, Rect};
use std::sync::OnceLock;

/// BGRA, nicht vormultipliziert.
#[derive(Clone)]
pub struct Img {
    pub px: Vec<u8>,
    pub w: usize,
    pub h: usize,
    pub opaque: bool,
}

impl Img {
    pub fn new(px: Vec<u8>, w: usize, h: usize) -> Img {
        let opaque = px.chunks_exact(4).all(|p| p[3] == 255);
        Img { px, w, h, opaque }
    }
}

/// Verteilt Zeilen auf alle Kerne.
pub fn rows<T: Send>(out: &mut [T], row: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let lines = out.len() / row.max(1);
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16).min(lines / 32 + 1);
    let block = lines.div_ceil(n).max(1);
    if n == 1 {
        return out.chunks_mut(row).enumerate().for_each(|(y, r)| f(y, r));
    }
    std::thread::scope(|s| {
        for (b, part) in out.chunks_mut(block * row).enumerate() {
            let f = &f;
            s.spawn(move || part.chunks_mut(row).enumerate().for_each(|(y, r)| f(b * block + y, r)));
        }
    });
}

// ---------- Farben ----------

/// Regler von -100 bis 100, Schaerfen von 0 bis 100.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Tone {
    pub exposure: f64,
    pub brightness: f64,
    pub contrast: f64,
    pub lights: f64,
    pub shadows: f64,
    pub saturation: f64,
    pub warmth: f64,
    pub sharpen: f64,
}

fn to_linear(v: f64) -> f64 {
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn from_linear(v: f64) -> f64 {
    if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

impl Tone {
    /// Eine Kurve je Farbkanal in der Reihenfolge B, G, R.
    fn curves(&self) -> [[u8; 256]; 3] {
        // Farbtemperatur: Rot und Blau gegenlaeufig, Gruen gleicht die Helligkeit aus.
        let t = self.warmth / 100.0;
        let (r, b) = (2f64.powf(0.45 * t), 2f64.powf(-0.6 * t));
        let level = 1.0 / (0.2126 * r + 0.7152 + 0.0722 * b);
        let light = 2f64.powf(self.exposure / 50.0);
        [b, 1.0, r].map(|c| std::array::from_fn(|i| (self.curve(i as f64 / 255.0, c * level * light) * 255.0).round() as u8))
    }

    fn curve(&self, v: f64, gain: f64) -> f64 {
        // Beleuchtung: mehr oder weniger Licht, wie bei der Aufnahme.
        let mut v = if gain == 1.0 { v } else { from_linear(to_linear(v) * gain).min(1.0) };
        // Helligkeit: nur die Mitten, Schwarz und Weiss bleiben.
        if self.brightness != 0.0 {
            v = v.powf(2f64.powf(-self.brightness / 100.0));
        }
        // Tiefen und Lichter: je eine weiche Beule in der unteren und oberen Haelfte. Der Faktor haelt die Kurve steigend.
        v += self.shadows / 100.0 * 0.95 * v * (1.0 - v).powi(3);
        v += self.lights / 100.0 * 0.95 * v.powi(3) * (1.0 - v);
        v = v.clamp(0.0, 1.0);
        let c = self.contrast / 100.0;
        if c > 0.0 {
            let k = 2f64.powf(1.3 * c);
            v = if v < 0.5 { 0.5 * (2.0 * v).powf(k) } else { 1.0 - 0.5 * (2.0 - 2.0 * v).powf(k) };
        } else if c < 0.0 {
            v = 0.5 + (v - 0.5) * (1.0 + 0.6 * c);
        }
        v
    }

    fn colors(&self) -> bool {
        *self != Tone { sharpen: self.sharpen, ..Default::default() }
    }

    /// Wendet die Farbregler an.
    pub fn apply(&self, img: &mut Img) {
        if !self.colors() {
            return;
        }
        let t = self.curves();
        // Saettigung: Abstand zum Grauwert, in 1/1024.
        let s = self.saturation / 100.0;
        let s = ((1.0 + s) * 1024.0).round() as i32;
        rows(&mut img.px, img.w * 4, |_, line| {
            for p in line.chunks_exact_mut(4) {
                let c = [t[0][p[0] as usize], t[1][p[1] as usize], t[2][p[2] as usize]];
                if s == 1024 {
                    p[..3].copy_from_slice(&c);
                    continue;
                }
                let y = (74 * c[0] as i32 + 732 * c[1] as i32 + 218 * c[2] as i32) >> 10;
                for i in 0..3 {
                    p[i] = (y + (((c[i] as i32 - y) * s + 512) >> 10)).clamp(0, 255) as u8;
                }
            }
        });
    }
}

/// Unscharf maskieren mit einem kleinen Gauss (1 4 6 4 1), nur auf die Helligkeit, damit keine Farbsaeume entstehen.
pub fn sharpen(img: &mut Img, amount: f64) {
    let k = (amount * 1024.0).round() as i32;
    let (w, h) = (img.w, img.h);
    if k <= 0 || w < 3 || h < 3 {
        return;
    }
    let mut luma = vec![0i16; w * h];
    rows(&mut luma, w, |y, out| {
        for (o, p) in out.iter_mut().zip(img.px[y * w * 4..].chunks_exact(4)) {
            *o = ((74 * p[0] as i32 + 732 * p[1] as i32 + 218 * p[2] as i32) >> 7) as i16;
        }
    });
    let mut soft = vec![0i32; w * h];
    rows(&mut soft, w, |y, out| {
        let at = |x: isize| luma[y * w + x.clamp(0, w as isize - 1) as usize] as i32;
        for (x, o) in out.iter_mut().enumerate() {
            let x = x as isize;
            *o = at(x - 2) + at(x + 2) + 4 * (at(x - 1) + at(x + 1)) + 6 * at(x);
        }
    });
    rows(&mut img.px, w * 4, |y, line| {
        let row = |d: isize| &soft[(y as isize + d).clamp(0, h as isize - 1) as usize * w..][..w];
        let (a, b, c, d, e) = (row(-2), row(-1), row(0), row(1), row(2));
        for (x, p) in line.chunks_exact_mut(4).enumerate() {
            let blur = (a[x] + e[x] + 4 * (b[x] + d[x]) + 6 * c[x]) >> 8;
            let add = ((luma[y * w + x] as i32 - blur) * k) >> 13;
            for v in &mut p[..3] {
                *v = (*v as i32 + add).clamp(0, 255) as u8;
            }
        }
    });
}

pub fn strength(slider: f64) -> f64 {
    slider / 100.0 * 1.8
}

// ---------- Verpixeln ----------

/// Kantenlaenge der Kaestchen: hoechstens acht auf der kurzen Seite, damit nichts mehr zu erkennen ist.
pub fn block(r: &Rect, img: (f64, f64), slider: f64) -> f64 {
    let n = 8.0 * 2f64.powf(-(slider - 50.0) / 25.0).min(1.5);
    (r.w().min(r.h()) / n).max(img.0.max(img.1) / 200.0).max(4.0)
}

/// Ersetzt den Bereich durch gemittelte Kaestchen. `scale` rechnet volle Groesse in die des Bilds um.
pub fn pixelate(img: &mut Img, r: &Rect, size: f64, scale: (f64, f64)) {
    let cut = |v: f64, k: f64, n: usize| ((v * k).round().max(0.0) as usize).min(n);
    let (x0, x1) = ((r.l * scale.0).floor().max(0.0) as usize, ((r.r * scale.0).ceil().max(0.0) as usize).min(img.w));
    let (y0, y1) = ((r.t * scale.1).floor().max(0.0) as usize, ((r.b * scale.1).ceil().max(0.0) as usize).min(img.h));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (nx, ny) = ((r.w() / size).ceil().max(1.0) as usize, (r.h() / size).ceil().max(1.0) as usize);
    let edge = |i: usize, n: usize, from: f64, k: f64, lo: usize, hi: usize, max: usize| match i {
        0 => lo,
        i if i >= n => hi,
        i => cut(from + i as f64 * size, k, max).clamp(lo, hi),
    };
    for j in 0..ny {
        let (a, b) = (edge(j, ny, r.t, scale.1, y0, y1, img.h), edge(j + 1, ny, r.t, scale.1, y0, y1, img.h));
        for i in 0..nx {
            let (l, e) = (edge(i, nx, r.l, scale.0, x0, x1, img.w), edge(i + 1, nx, r.l, scale.0, x0, x1, img.w));
            if l >= e || a >= b {
                continue;
            }
            let mut s = [0u64; 4];
            for y in a..b {
                for p in img.px[(y * img.w + l) * 4..(y * img.w + e) * 4].chunks_exact(4) {
                    let al = p[3] as u64;
                    for c in 0..3 {
                        s[c] += p[c] as u64 * al;
                    }
                    s[3] += al;
                }
            }
            let n = ((b - a) * (e - l)) as u64;
            let d = s[3].max(1);
            let v = [(s[0] / d) as u8, (s[1] / d) as u8, (s[2] / d) as u8, (s[3] / n) as u8];
            for y in a..b {
                for p in img.px[(y * img.w + l) * 4..(y * img.w + e) * 4].chunks_exact_mut(4) {
                    p.copy_from_slice(&v);
                }
            }
        }
    }
}

// ---------- Form ----------

fn cubic(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [-0.5 * t + t2 - 0.5 * t3, 1.0 - 2.5 * t2 + 1.5 * t3, 0.5 * t + 2.0 * t2 - 1.5 * t3, -0.5 * t2 + 0.5 * t3]
}

/// Schneidet den Zuschnitt aus, gedreht und begradigt. Ohne Begradigen werden Pixel nur umsortiert.
pub fn warp(src: &Img, m: Mat, angle: f64, crop: &Rect) -> Img {
    let (sw, sh) = (src.w as f64, src.h as f64);
    let (w, h) = if m.swaps() { (sh, sw) } else { (sw, sh) };
    let a = Area { w, h, angle };
    let (ow, oh) = ((crop.w().round() as usize).max(1), (crop.h().round() as usize).max(1));
    let mut px = vec![0u8; ow * oh * 4];
    // Punkt im Zuschnitt nach Punkt in der Quelle. Linear, also genuegen Ursprung und Schrittweite.
    let to = |x: f64, y: f64| {
        let (x, y) = a.level(x, y);
        let (x, y) = m.undo(x - w / 2.0, y - h / 2.0);
        (x + sw / 2.0, y + sh / 2.0)
    };
    let (kx, ky) = (crop.w() / ow as f64, crop.h() / oh as f64);
    let (o, ex) = (to(0.0, 0.0), to(1.0, 0.0));
    let (dx, dy) = ((ex.0 - o.0) * kx, (ex.1 - o.1) * kx);
    let (iw, ih) = (src.w as isize, src.h as isize);
    rows(&mut px, ow * 4, |y, line| {
        let (fx, fy) = to(crop.l + 0.5 * kx, crop.t + (y as f64 + 0.5) * ky);
        for (x, d) in line.chunks_exact_mut(4).enumerate() {
            let (sx, sy) = (fx + dx * x as f64, fy + dy * x as f64);
            if angle == 0.0 {
                let (ix, iy) = ((sx as isize).clamp(0, iw - 1), (sy as isize).clamp(0, ih - 1));
                d.copy_from_slice(&src.px[(iy * iw + ix) as usize * 4..][..4]);
                continue;
            }
            let (sx, sy) = (sx - 0.5, sy - 0.5);
            let (bx, by) = (sx.floor(), sy.floor());
            let (cx, cy) = (cubic((sx - bx) as f32), cubic((sy - by) as f32));
            let (bx, by) = (bx as isize, by as isize);
            let mut s = [0f32; 4];
            for (j, wy) in cy.iter().enumerate() {
                let iy = (by + j as isize - 1).clamp(0, ih - 1) * iw;
                for (i, wx) in cx.iter().enumerate() {
                    let ix = (bx + i as isize - 1).clamp(0, iw - 1);
                    let p = &src.px[(iy + ix) as usize * 4..][..4];
                    let k = wx * wy * p[3] as f32;
                    for c in 0..3 {
                        s[c] += p[c] as f32 * k;
                    }
                    s[3] += k;
                }
            }
            store(d, s);
        }
    });
    Img { px, w: ow, h: oh, opaque: src.opaque }
}

/// Summe mit vormultiplizierter Deckkraft nach Pixel.
fn store(d: &mut [u8], s: [f32; 4]) {
    let a = s[3];
    if a > 0.5 {
        for c in 0..3 {
            d[c] = (s[c] / a + 0.5).clamp(0.0, 255.0) as u8;
        }
        d[3] = (a + 0.5).min(255.0) as u8;
    } else {
        d.fill(0);
    }
}

/// Gewichte je Zielpunkt: erster Quellpunkt und Anteile. Beim Verkleinern wird der Filter breiter.
fn filter(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let k = from as f64 / to as f64;
    let wide = k.max(1.0);
    let f = |x: f64| {
        let x = x.abs();
        if x < 1.0 {
            1.0 - 2.5 * x * x + 1.5 * x * x * x
        } else if x < 2.0 {
            2.0 - 4.0 * x + 2.5 * x * x - 0.5 * x * x * x
        } else {
            0.0
        }
    };
    (0..to)
        .map(|i| {
            let mid = (i as f64 + 0.5) * k;
            let a = (mid - 2.0 * wide).floor().max(0.0) as usize;
            let b = ((mid + 2.0 * wide).ceil() as usize).clamp(a + 1, from);
            let mut v: Vec<f64> = (a..b).map(|s| f((s as f64 + 0.5 - mid) / wide)).collect();
            let n: f64 = v.iter().sum();
            v.iter_mut().for_each(|x| *x /= n);
            (a, v.into_iter().map(|x| x as f32).collect())
        })
        .collect()
}

pub fn resize(src: &Img, w: usize, h: usize) -> Img {
    if (w, h) == (src.w, src.h) {
        return src.clone();
    }
    // Erst senkrecht, dann waagerecht, damit nie das ganze Bild in Fliesskommazahlen vorliegt.
    let (fx, fy) = (filter(src.w, w), filter(src.h, h));
    let mut px = vec![0u8; w * h * 4];
    rows(&mut px, w * 4, |y, line| {
        let (first, weights) = &fy[y];
        let mut mid = vec![[0f32; 4]; src.w];
        for (j, k) in weights.iter().enumerate() {
            let row = &src.px[(first + j) * src.w * 4..][..src.w * 4];
            for (m, p) in mid.iter_mut().zip(row.chunks_exact(4)) {
                let a = k * p[3] as f32;
                m[0] += p[0] as f32 * a;
                m[1] += p[1] as f32 * a;
                m[2] += p[2] as f32 * a;
                m[3] += a;
            }
        }
        for (d, (first, weights)) in line.chunks_exact_mut(4).zip(&fx) {
            let mut s = [0f32; 4];
            for (k, m) in weights.iter().zip(&mid[*first..]) {
                for c in 0..4 {
                    s[c] += m[c] * k;
                }
            }
            store(d, s);
        }
    });
    Img { px, w, h, opaque: src.opaque }
}

/// Auf weissen Grund legen, fuer JPG.
pub fn flatten(img: &mut Img) {
    if img.opaque {
        return;
    }
    rows(&mut img.px, img.w * 4, |_, line| {
        for p in line.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for v in &mut p[..3] {
                *v = ((*v as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
            }
            p[3] = 255;
        }
    });
    img.opaque = true;
}

/// Fuer die Grafikkarte.
pub fn premultiply(img: &mut Img) {
    if img.opaque {
        return;
    }
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    let t = T.get_or_init(|| (0..65536u32).map(|i| (((i >> 8) * (i & 255) + 127) / 255) as u8).collect());
    rows(&mut img.px, img.w * 4, |_, line| {
        for p in line.chunks_exact_mut(4) {
            let a = (p[3] as usize) << 8;
            for v in &mut p[..3] {
                *v = t[a | *v as usize];
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: usize, h: usize) -> Img {
        let px = (0..w * h).flat_map(|i| [(i % w * 255 / w) as u8, (i / w * 255 / h) as u8, 90, 255]).collect();
        Img::new(px, w, h)
    }

    #[test]
    fn kurven_steigen() {
        let all = [-100.0, -50.0, 0.0, 50.0, 100.0];
        for a in all {
            for b in all {
                for c in all {
                    let t = Tone { shadows: a, lights: b, contrast: c, brightness: a, exposure: b, warmth: c, ..Default::default() };
                    for k in t.curves() {
                        assert!(k.windows(2).all(|w| w[0] <= w[1]), "{t:?}");
                    }
                    let t = Tone { shadows: a, lights: b, ..Default::default() };
                    let k = t.curves()[1];
                    assert_eq!((k[0], k[255]), (0, 255));
                    assert!(k.windows(2).all(|w| w[0] <= w[1]), "{t:?}");
                }
            }
        }
        assert!(Tone::default().curves().iter().all(|k| k.iter().enumerate().all(|(i, v)| i == *v as usize)));
    }

    #[test]
    fn regler_wirken_in_die_richtige_richtung() {
        let look = |t: Tone, p: [u8; 4]| {
            let mut i = Img::new(p.to_vec(), 1, 1);
            t.apply(&mut i);
            i.px
        };
        let d = Tone::default();
        let g = [100, 100, 100, 255];
        assert!(look(Tone { exposure: 50.0, ..d }, g)[1] > 120);
        assert!(look(Tone { brightness: -50.0, ..d }, g)[1] < 90);
        assert!(look(Tone { contrast: 50.0, ..d }, g)[1] < 100);
        assert!(look(Tone { shadows: 100.0, ..d }, [40, 40, 40, 255])[1] > 55);
        assert!(look(Tone { lights: -100.0, ..d }, [200, 200, 200, 255])[1] < 185);
        let w = look(Tone { warmth: 60.0, ..d }, g);
        assert!(w[2] > 105 && w[0] < 95, "{w:?}");
        assert_eq!(look(Tone { saturation: -100.0, ..d }, [10, 200, 60, 255])[0], look(Tone { saturation: -100.0, ..d }, [10, 200, 60, 255])[2]);
        assert_eq!(look(Tone { saturation: 50.0, ..d }, g), g);
    }

    #[test]
    fn drehen_ohne_verlust() {
        let s = ramp(7, 5);
        let all = |w, h| Rect::new(0.0, 0.0, w, h);
        assert_eq!(warp(&s, Mat::exif(1), 0.0, &all(7.0, 5.0)).px, s.px);
        let r = warp(&s, crate::geo::RIGHT, 0.0, &all(5.0, 7.0));
        // Die linke untere Ecke liegt nach der Rechtsdrehung links oben.
        assert_eq!(r.px[..4], s.px[4 * 7 * 4..][..4]);
        assert_eq!(warp(&r, crate::geo::LEFT, 0.0, &all(7.0, 5.0)).px, s.px);
        let m = warp(&s, crate::geo::MIRROR, 0.0, &all(7.0, 5.0));
        assert_eq!(m.px[..4], s.px[6 * 4..][..4]);
        let c = warp(&s, Mat::exif(1), 0.0, &Rect::new(2.0, 1.0, 3.0, 2.0));
        assert_eq!((c.w, c.h, &c.px[..4]), (3, 2, &s.px[(7 + 2) * 4..][..4]));
    }

    #[test]
    fn begradigen_trifft_die_mitte() {
        let s = ramp(200, 100);
        let o = warp(&s, Mat::exif(1), 10.0, &Rect::new(80.0, 30.0, 40.0, 40.0));
        let (a, b) = (&o.px[(20 * 40 + 20) * 4..][..2], &s.px[(50 * 200 + 100) * 4..][..2]);
        assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 3), "{a:?} {b:?}");
        // Winkel im Uhrzeigersinn: rechts neben der Mitte lag vorher etwas weiter oben.
        assert!(o.px[(20 * 40 + 39) * 4 + 1] < o.px[20 * 40 * 4 + 1]);
    }

    #[test]
    fn groesse_aendern() {
        let s = Img::new([10, 20, 30, 255].repeat(64 * 48), 64, 48);
        for (w, h) in [(13, 9), (200, 100), (64, 10), (1, 1)] {
            let r = resize(&s, w, h);
            assert_eq!((r.w, r.h), (w, h));
            assert!(r.px.chunks_exact(4).all(|p| p == [10, 20, 30, 255]), "{w}x{h}");
        }
        let r = resize(&ramp(300, 200), 30, 20);
        assert!(r.px[15 * 4].abs_diff(131) < 4, "{}", r.px[15 * 4]);
    }

    #[test]
    fn verpixeln_nur_im_bereich() {
        let s = ramp(100, 100);
        let mut p = s.clone();
        let r = Rect::new(20.0, 30.0, 40.0, 24.0);
        pixelate(&mut p, &r, 10.0, (1.0, 1.0));
        for y in 0..100 {
            for x in 0..100 {
                let i = (y * 100 + x) * 4;
                let inside = (20..60).contains(&x) && (30..54).contains(&y);
                if !inside {
                    assert_eq!(p.px[i..i + 4], s.px[i..i + 4]);
                }
            }
        }
        let at = |x: usize, y: usize| &p.px[(y * 100 + x) * 4..][..4];
        assert_eq!(at(20, 30), at(29, 39));
        assert_ne!(at(29, 30), at(30, 30));
    }

    #[test]
    fn schaerfen_hebt_kanten() {
        let mut i = Img::new((0..20 * 20).flat_map(|i| [if i % 20 < 10 { 80 } else { 160 }; 3].into_iter().chain([255])).collect(), 20, 20);
        sharpen(&mut i, 1.0);
        let at = |x: usize| i.px[(10 * 20 + x) * 4];
        assert_eq!((at(2), at(17)), (80, 160));
        assert!(at(9) < 75 && at(10) > 165);
    }

    #[test]
    fn durchsichtig() {
        let mut i = Img::new(vec![200, 100, 50, 128], 1, 1);
        let mut f = i.clone();
        premultiply(&mut i);
        assert_eq!(i.px, [100, 50, 25, 128]);
        flatten(&mut f);
        assert_eq!(f.px, [227, 177, 152, 255]);
    }
}
