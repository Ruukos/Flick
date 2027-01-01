//! HDR-Bilder (JPEG XR mit Gleitkommawerten): lesen, fuer SDR umrechnen und auf HDR-Monitoren unveraendert zeigen.
//!
//! Die Werte sind scRGB: linear, 1.0 entspricht 80 cd/m². So speichert Windows HDR-Bildschirmfotos.
use std::sync::OnceLock;
use windows::core::GUID;
use windows::Win32::Graphics::Imaging::*;

/// Helligkeit von scRGB 1.0.
pub const NITS: f32 = 80.0;
/// Uebliches Weiss in HDR-Inhalten (203 cd/m²). Alles darueber sind Glanzlichter.
const WHITE: f32 = 203.0 / NITS;
/// Bis hier bleibt die Umrechnung linear, darueber werden Glanzlichter gestaucht.
const KNEE: f32 = 0.75;
/// Mehr als 10000 cd/m² kennt kein Format.
const MAX: f32 = 125.0;
/// MAX als halbe Gleitkommazahl.
const TOP: u16 = 0x57d0;

/// Pixel als halbe Gleitkommazahlen, RGBA, Alpha immer 1.
pub struct Halves {
    pub px: Vec<u16>,
    /// Hellster Wert ohne einzelne Ausreisser, 1.0 = 80 cd/m².
    pub peak: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Half(usize),
    Float(usize),
}

impl Layout {
    pub fn of(f: &GUID) -> Option<Layout> {
        // Anzahl der Kanaele samt Fuellkanal
        Some(match *f {
            f if f == GUID_WICPixelFormat64bppRGBAHalf || f == GUID_WICPixelFormat64bppRGBHalf => Layout::Half(4),
            f if f == GUID_WICPixelFormat64bppPRGBAHalf => Layout::Half(4),
            f if f == GUID_WICPixelFormat48bppRGBHalf => Layout::Half(3),
            f if f == GUID_WICPixelFormat128bppRGBAFloat || f == GUID_WICPixelFormat128bppRGBFloat => Layout::Float(4),
            f if f == GUID_WICPixelFormat128bppPRGBAFloat => Layout::Float(4),
            f if f == GUID_WICPixelFormat96bppRGBFloat => Layout::Float(3),
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize {
        match self {
            Layout::Half(n) => n * 2,
            Layout::Float(n) => n * 4,
        }
    }

    fn get(self, src: &[u8], i: usize, t: &[f32]) -> [f32; 3] {
        let p = &src[i * self.bytes()..][..self.bytes()];
        std::array::from_fn(|c| match self {
            Layout::Half(_) => t[u16::from_le_bytes([p[c * 2], p[c * 2 + 1]]) as usize],
            Layout::Float(_) => sane(f32::from_le_bytes([p[c * 4], p[c * 4 + 1], p[c * 4 + 2], p[c * 4 + 3]])),
        })
    }
}

/// Negative Werte sind erlaubt, das sind Farben ausserhalb von sRGB.
fn sane(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-MAX, MAX) }
}

fn from_half(h: u16) -> f32 {
    let (e, m) = ((h >> 10 & 31) as i32, (h & 1023) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 if m > 0.0 => 0.0,
        31 => MAX,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    };
    if h >> 15 == 1 { -v } else { v }
}

/// Fuer Werte bis MAX, also ohne Ueberlauf.
fn to_half(v: f32) -> u16 {
    let s = if v < 0.0 { 0x8000 } else { 0 };
    let a = v.abs();
    if a < 2f32.powi(-14) {
        return s | (a * 2f32.powi(24)).round() as u16;
    }
    // Vom f32 bleiben 10 Bit Mantisse, gerundet. Ein Uebertrag landet richtig im Exponenten.
    s | (((a.to_bits() + (1 << 12)) >> 13) - ((127 - 15) << 10)) as u16
}

fn halves() -> &'static [f32] {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| (0..=u16::MAX).map(|h| sane(from_half(h))).collect())
}

/// Verteilt Zeilenbloecke auf mehrere Threads.
fn rows<T: Send>(out: &mut [T], row: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 6);
    let block = (out.len() / row).div_ceil(n).max(1);
    std::thread::scope(|s| {
        for (b, part) in out.chunks_mut(block * row).enumerate() {
            let f = &f;
            s.spawn(move || part.chunks_mut(row).enumerate().for_each(|(y, r)| f(b * block + y, r)));
        }
    });
}

/// Liest die Pixel und verkleinert sie dabei auf `to`, gemittelt in linearem Licht.
pub fn read(src: &[u8], l: Layout, from: (u32, u32), to: (u32, u32)) -> Halves {
    let t = halves();
    let (w, h, tw, th) = (from.0 as usize, from.1 as usize, to.0 as usize, to.1 as usize);
    let mut px = vec![0u16; tw * th * 4];
    let put = |d: &mut [u16], c: [f32; 3]| {
        for i in 0..3 {
            d[i] = to_half(c[i]);
        }
        d[3] = 0x3c00;
    };
    rows(&mut px, tw * 4, |y, out| {
        if (w, h) == (tw, th) {
            if l == Layout::Half(4) {
                // Haeufigster Fall (Bildschirmfotos in Bildschirmgroesse): nur kopieren, Unbrauchbares ersetzen.
                for (d, s) in out.chunks_exact_mut(4).zip(src[y * w * 8..].chunks_exact(8)) {
                    for i in 0..3 {
                        let h = u16::from_le_bytes([s[i * 2], s[i * 2 + 1]]);
                        d[i] = if h & 0x7fff <= TOP { h } else { to_half(t[h as usize]) };
                    }
                    d[3] = 0x3c00;
                }
                return;
            }
            for (x, d) in out.chunks_exact_mut(4).enumerate() {
                put(d, l.get(src, y * w + x, t));
            }
            return;
        }
        let (kx, ky) = (w as f32 / tw as f32, h as f32 / th as f32);
        let mut sum = vec![[0f32; 4]; tw];
        for (sy, wy) in cover(y, ky, h) {
            for (x, s) in sum.iter_mut().enumerate() {
                for (sx, wx) in cover(x, kx, w) {
                    let (c, k) = (l.get(src, sy * w + sx, t), wx * wy);
                    for i in 0..3 {
                        s[i] += c[i] * k;
                    }
                    s[3] += k;
                }
            }
        }
        for (d, s) in out.chunks_exact_mut(4).zip(&sum) {
            put(d, [s[0] / s[3], s[1] / s[3], s[2] / s[3]]);
        }
    });
    let peak = peak(&px, t);
    Halves { px, peak }
}

/// Quellpixel unter dem Zielpixel i samt Anteil.
fn cover(i: usize, k: f32, len: usize) -> impl Iterator<Item = (usize, f32)> {
    let (a, b) = (i as f32 * k, (i + 1) as f32 * k);
    let first = (a as usize).min(len - 1);
    let last = (b.ceil() as usize).clamp(first + 1, len);
    (first..last).map(move |s| (s, ((s + 1) as f32).min(b) - (s as f32).max(a))).map(|(s, w)| (s, w.max(1e-4)))
}

fn brightest(p: &[u16], t: &[f32]) -> f32 {
    t[p[0] as usize].max(t[p[1] as usize]).max(t[p[2] as usize])
}

/// Nur jedes tausendste Pixel darf heller sein.
fn peak(px: &[u16], t: &[f32]) -> f32 {
    let step = (px.len() / 4 / 100_000).max(1);
    let mut v: Vec<f32> = px.chunks_exact(4).step_by(step).map(|p| brightest(p, t)).collect();
    if v.is_empty() {
        return 0.0;
    }
    let i = v.len() - 1 - v.len() / 1000;
    *v.select_nth_unstable_by(i, f32::total_cmp).1
}

/// Helligkeit fuer SDR: `x` ist auf Weiss = 1 bezogen, `peak` wird genau zu 1.
fn squeeze(x: f32, peak: f32) -> f32 {
    if peak <= 1.0 || x <= KNEE {
        return x.min(1.0);
    }
    let (u, top) = ((x - KNEE) / (1.0 - KNEE), (peak - KNEE) / (1.0 - KNEE));
    (KNEE + (1.0 - KNEE) * u * (1.0 + u / (top * top)) / (1.0 + u)).min(1.0)
}

/// sRGB-Kurve als Tabelle ueber die Wurzel, damit dunkle Toene genau genug bleiben.
fn curve() -> &'static [u8] {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| {
        let f = |i: usize| {
            let x = (i as f32 / 4095.0).powi(2);
            let y = if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
            (y * 255.0).round() as u8
        };
        (0..4096).map(f).collect()
    })
}

/// Rechnet fuer SDR um (BGRA). Weiss bleibt weiss, Glanzlichter behalten Zeichnung und Farbton.
pub fn to_sdr(h: &Halves, w: u32) -> Vec<u8> {
    let (t, curve) = (halves(), curve());
    // Bilder ohne echte Glanzlichter nicht abdunkeln.
    let white = h.peak.clamp(1.0, WHITE);
    let peak = h.peak / white;
    let row = w as usize * 4;
    let mut out = vec![0u8; h.px.len()];
    rows(&mut out, row, |y, line| {
        for (d, s) in line.chunks_exact_mut(4).zip(h.px[y * row..].chunks_exact(4)) {
            let m = brightest(s, t) / white;
            let k = if m > 0.0 { squeeze(m, peak) / m / white } else { 0.0 };
            for i in 0..3 {
                let v = (t[s[i] as usize] * k).clamp(0.0, 1.0);
                d[2 - i] = curve[(v.sqrt() * 4095.0 + 0.5) as usize];
            }
            d[3] = 255;
        }
    });
    out
}

