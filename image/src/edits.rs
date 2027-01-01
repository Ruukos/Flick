//! Alle Aenderungen an einem Bild. Das Original bleibt unberuehrt, gerechnet wird erst beim Anzeigen und Speichern.
use crate::geo::{turned, Area, Mat, Rect};
use crate::ops::{self, Img, Tone};

pub const RATIOS: [(u32, u32); 5] = [(1, 1), (5, 4), (4, 3), (3, 2), (16, 9)];

/// Nummern der Regler.
pub const ANGLE: usize = 0;
pub const SHARPEN: usize = 8;
pub const PIXELS: usize = 9;
pub const SLIDERS: usize = 10;

/// Eigene Bildgroesse beim Speichern.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Out {
    /// Breite (false) oder Hoehe (true), die andere Seite folgt dem Ausschnitt.
    Side(bool, u32),
    /// Beide Seiten fest, das Bild wird dafuer gestreckt.
    Both(u32, u32),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Edits {
    /// Groesse der Quelle.
    pub src: (f64, f64),
    pub turn: Mat,
    /// Gewuenschter Zuschnitt. Beim Begradigen gilt crop(), so geht beim Zurueckdrehen nichts verloren.
    pub want: Rect,
    /// 0 = Original, danach RATIOS.
    pub ratio: Option<usize>,
    /// Hoch und quer vertauscht.
    pub swap: bool,
    /// Von Hand festgehaltenes Seitenverhaeltnis, nur ohne `ratio`.
    pub held: Option<f64>,
    /// Selbst eingegebenes Verhaeltnis, aus dem `held` stammt.
    pub own: Option<(f64, f64)>,
    pub sliders: [f64; SLIDERS],
    /// Verpixelte Bereiche in Bildpunkten der Quelle.
    pub areas: Vec<Rect>,
    pub out: Option<Out>,
    /// Breite und Hoehe der Bildgroesse getrennt aendern.
    pub stretch: bool,
}

impl Edits {
    pub fn new(src: (u32, u32), turn: Mat) -> Edits {
        let src = (src.0 as f64, src.1 as f64);
        let (w, h) = if turn.swaps() { (src.1, src.0) } else { src };
        let mut sliders = [0.0; SLIDERS];
        sliders[PIXELS] = 50.0;
        Edits { src, turn, want: Rect::new(0.0, 0.0, w, h), ratio: None, swap: false, held: None, own: None, sliders, areas: vec![], out: None, stretch: false }
    }

    pub fn area(&self) -> Area {
        let (w, h) = if self.turn.swaps() { (self.src.1, self.src.0) } else { self.src };
        Area { w, h, angle: self.sliders[ANGLE] }
    }

    pub fn crop(&self) -> Rect {
        self.area().fit(&self.want)
    }

    pub fn cropped(&self) -> bool {
        let (c, a) = (self.crop(), self.area());
        a.angle != 0.0 || c != a.all()
    }

    /// Breite durch Hoehe. Die Liste ist querformatig, ein hohes Bild bekommt sie hochkant.
    pub fn ratio_of(&self, i: usize) -> f64 {
        let a = self.area();
        let r = match i {
            0 => a.w / a.h,
            i => {
                let (x, y) = RATIOS[i - 1];
                let r = x as f64 / y as f64;
                if a.w >= a.h { r } else { 1.0 / r }
            }
        };
        if self.swap { 1.0 / r } else { r }
    }

    pub fn fixed(&self) -> Option<f64> {
        self.ratio.map(|i| self.ratio_of(i)).or(self.held)
    }

    pub fn set_ratio(&mut self, i: Option<usize>, anchor: (f64, f64)) {
        self.want = self.crop();
        self.ratio = i;
        (self.held, self.own) = (None, None);
        if let Some(r) = self.fixed() {
            self.want = self.area().largest(r, anchor);
        }
    }

    /// Eigenes Seitenverhaeltnis, genau so herum wie eingegeben.
    pub fn set_own(&mut self, a: f64, b: f64, anchor: (f64, f64)) {
        (self.ratio, self.swap, self.held, self.own) = (None, false, Some(a / b), Some((a, b)));
        self.want = self.area().largest(a / b, anchor);
    }

    /// Bildgroesse in Prozent des Ausschnitts.
    pub fn scale(&mut self, percent: f64) {
        self.out = None;
        let (w, h) = self.size();
        let f = |v: u32| (v as f64 * percent / 100.0).round().clamp(1.0, 1e6) as u32;
        // Die laengere Seite gibt vor, so rundet die kuerzere am genauesten.
        let stretch = std::mem::take(&mut self.stretch);
        self.resize(h > w, f(w.max(h)));
        self.stretch = stretch;
        if stretch && self.out.is_some() {
            let (w, h) = self.size();
            self.out = Some(Out::Both(w, h));
        }
    }

    /// Prozent je Seite, auf die das Bild vergroessert oder verkleinert wird.
    pub fn scales(&self) -> (f64, f64) {
        let (c, s) = (self.crop(), self.size());
        (s.0 as f64 / c.w().round().max(1.0) * 100.0, s.1 as f64 / c.h().round().max(1.0) * 100.0)
    }

    /// Wird vergroessert? Einzelne Pixel durch Runden zaehlen nicht.
    pub fn blown_up(&self) -> bool {
        let (c, s) = (self.crop(), self.size());
        s.0 as f64 > c.w() + 1.5 || s.1 as f64 > c.h() + 1.5
    }

    /// Kleine Probe des fertigen Bilds und das Verhaeltnis der ganzen Flaeche dazu, um die Dateigroesse zu schaetzen.
    pub fn sample(&self, base: &Img) -> (Img, f64) {
        const T: u32 = 256;
        const N: u32 = 6;
        let (w, h) = self.size();
        if w < T * N || h < T * N || (w as u64 * h as u64) < 3_000_000 {
            return (self.render(base), 1.0);
        }
        let hidden;
        let mut e = self.clone();
        let base = if self.areas.is_empty() {
            base
        } else {
            let mut b = base.clone();
            self.cover(&mut b);
            e.areas.clear();
            hidden = b;
            &hidden
        };
        let c = self.crop();
        let (kx, ky) = (c.w() / w as f64, c.h() / h as f64);
        let mut px = Vec::with_capacity((T * T * N * N * 4) as usize);
        for i in 0..N * N {
            let (x, y) = ((w - T) * (i % N) / (N - 1), (h - T) * (i / N) / (N - 1));
            e.want = Rect::new(c.l + x as f64 * kx, c.t + y as f64 * ky, T as f64 * kx, T as f64 * ky);
            e.out = Some(Out::Both(T, T));
            px.extend(e.render(base).px);
        }
        (Img::new(px, T as usize, (T * N * N) as usize), (w as f64 * h as f64) / (T * T * N * N) as f64)
    }

    /// Haelt das jetzige Seitenverhaeltnis fest oder gibt es frei.
    pub fn hold_ratio(&mut self) {
        if self.fixed().is_some() {
            (self.ratio, self.held, self.own) = (None, None, None);
        } else {
            let c = self.crop();
            self.held = Some(c.w() / c.h());
        }
        self.swap = false;
    }

    pub fn swap_ratio(&mut self, anchor: (f64, f64)) {
        if self.ratio.is_some() {
            self.swap = !self.swap;
            self.set_ratio(self.ratio, anchor);
        } else if let Some(r) = self.held {
            self.held = Some(1.0 / r);
            self.own = self.own.map(|o| (o.1, o.0));
            self.want = self.area().largest(1.0 / r, anchor);
        }
    }

    pub fn toggle_stretch(&mut self) {
        self.stretch = !self.stretch;
        if let Some(Out::Both(w, _)) = self.out {
            self.out = None;
            self.resize(false, w);
        }
    }

    /// Um wie viel hoeher als breiter das gespeicherte Bild gestreckt ist.
    pub fn pull(&self) -> f64 {
        match self.out {
            Some(Out::Both(w, h)) => {
                let c = self.crop();
                (h as f64 / w as f64 * c.w() / c.h()).clamp(0.02, 50.0)
            }
            _ => 1.0,
        }
    }

    pub fn turn(&mut self, m: Mat) {
        let a = self.area();
        self.want = turned(&self.want, m, a.w, a.h);
        self.turn = self.turn.then(m);
        if m.flips() {
            self.sliders[ANGLE] = 0.0 - self.sliders[ANGLE];
        }
        if m.swaps() {
            self.held = self.held.map(|r| 1.0 / r);
            self.own = self.own.map(|o| (o.1, o.0));
            self.out = self.out.map(|o| match o {
                Out::Side(high, v) => Out::Side(!high, v),
                Out::Both(w, h) => Out::Both(h, w),
            });
        }
    }

    pub fn tone(&self) -> Tone {
        let s = &self.sliders;
        Tone {
            exposure: s[1],
            brightness: s[2],
            contrast: s[3],
            lights: s[4],
            shadows: s[5],
            saturation: s[6],
            warmth: s[7],
            sharpen: s[SHARPEN],
        }
    }

    /// Was die Pixel der Quelle veraendert, unabhaengig von Lage und Groesse.
    pub fn same_look(&self, o: &Edits) -> bool {
        self.tone() == o.tone() && self.areas == o.areas && (self.areas.is_empty() || self.sliders[PIXELS] == o.sliders[PIXELS])
    }

    pub fn plain_look(&self) -> bool {
        self.tone() == Tone::default() && self.areas.is_empty()
    }

    /// Groesse der gespeicherten Datei.
    pub fn size(&self) -> (u32, u32) {
        let c = self.crop();
        let (w, h) = (c.w().round().max(1.0), c.h().round().max(1.0));
        let part = |v: u32, a: f64, b: f64| (v as f64 * a / b).round().max(1.0) as u32;
        match self.out {
            None => (w as u32, h as u32),
            Some(Out::Side(false, v)) => (v, part(v, h, w)),
            Some(Out::Side(true, v)) => (part(v, w, h), v),
            Some(Out::Both(w, h)) => (w, h),
        }
    }

    /// Hoechstens 30000 Pixel je Seite und 200 Megapixel. Groesse wie der Ausschnitt heisst: keine eigene Groesse.
    pub fn resize(&mut self, high: bool, v: u32) {
        if self.stretch {
            let now = self.size();
            let other = if high { now.0 } else { now.1 };
            let v = v.clamp(1, 30000).min((200_000_000 / other).max(1));
            let both = if high { (other, v) } else { (v, other) };
            self.out = None;
            if self.size() != both {
                self.out = Some(Out::Both(both.0, both.1));
            }
            return;
        }
        self.out = None;
        let (w, h) = self.size();
        if v == if high { h } else { w } {
            return;
        }
        let (w, h) = (w as f64, h as f64);
        let most = (200e6 / (w * h)).sqrt().min(30000.0 / w.max(h)).max(1.0);
        let side = if high { h } else { w };
        self.out = Some(Out::Side(high, (v as f64).clamp(1.0, (side * most).floor()) as u32));
    }

    fn cover(&self, img: &mut Img) {
        let k = (img.w as f64 / self.src.0, img.h as f64 / self.src.1);
        for r in &self.areas {
            ops::pixelate(img, r, ops::block(r, self.src, self.sliders[PIXELS]), k);
        }
    }

    /// Fuer die Vorschau: die Quelle (auch verkleinert) mit allen Farben, ohne Zuschnitt, fertig fuer die Grafikkarte.
    pub fn look(&self, base: &Img) -> Img {
        let mut img = base.clone();
        self.cover(&mut img);
        let t = self.tone();
        t.apply(&mut img);
        // Auf einer verkleinerten Fassung faellt Schaerfe entsprechend weniger auf.
        let (c, out) = (self.crop(), self.size());
        let k = img.w as f64 / self.src.0 / (out.0 as f64 / c.w()).clamp(0.05, 1.0);
        ops::sharpen(&mut img, ops::strength(t.sharpen) * k.min(1.0));
        ops::premultiply(&mut img);
        img
    }

    /// Das fertige Bild in voller Groesse.
    pub fn render(&self, base: &Img) -> Img {
        let hidden;
        let base = if self.areas.is_empty() {
            base
        } else {
            let mut b = base.clone();
            self.cover(&mut b);
            hidden = b;
            &hidden
        };
        let mut img = ops::warp(base, self.turn, self.sliders[ANGLE], &self.crop());
        let (w, h) = self.size();
        if (w as usize, h as usize) != (img.w, img.h) {
            img = ops::resize(&img, w as usize, h as usize);
        }
        let t = self.tone();
        t.apply(&mut img);
        ops::sharpen(&mut img, ops::strength(t.sharpen));
        img
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(w: usize, h: usize) -> Img {
        let mut s = 7u32;
        let px = (0..w * h).flat_map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            [(s >> 24) as u8, (s >> 16) as u8, (s >> 8) as u8, 255]
        });
        Img::new(px.collect(), w, h)
    }

    #[test]
    fn unveraendert_heisst_gleiche_pixel() {
        let i = noise(40, 30);
        for o in 1..=8 {
            let e = Edits::new((40, 30), Mat::exif(o));
            let r = e.render(&i);
            assert_eq!((r.w, r.h), if o >= 5 { (30, 40) } else { (40, 30) });
            assert_eq!(r.px[..4] == i.px[..4], o == 1 || o == 5);
        }
        let mut e = Edits::new((40, 30), Mat::exif(1));
        for _ in 0..4 {
            e.turn(crate::geo::RIGHT);
        }
        e.turn(crate::geo::MIRROR);
        e.turn(crate::geo::MIRROR);
        assert_eq!(e, Edits::new((40, 30), Mat::exif(1)));
        assert_eq!(e.render(&i).px, i.px);
    }

    #[test]
    fn seitenverhaeltnis_folgt_der_drehung() {
        let mut e = Edits::new((4000, 3000), Mat::exif(1));
        e.set_ratio(Some(5), (0.5, 0.5));
        assert_eq!(e.size(), (4000, 2250));
        e.turn(crate::geo::RIGHT);
        assert_eq!(e.size(), (2250, 4000));
        assert!((e.fixed().unwrap() - 9.0 / 16.0).abs() < 1e-9);
        e.swap = true;
        e.set_ratio(e.ratio, (0.5, 0.0));
        assert_eq!((e.size(), e.crop().t), ((3000, 1688), 0.0));
        e.set_ratio(None, (0.5, 0.5));
        assert_eq!(e.size(), (3000, 1688));
    }

    #[test]
    fn begradigen_ist_umkehrbar() {
        let mut e = Edits::new((4000, 3000), Mat::exif(6));
        e.sliders[ANGLE] = 7.0;
        let tilted = e.size();
        assert!(tilted.0 < 3000 && tilted.1 < 4000);
        e.turn(crate::geo::MIRROR);
        assert_eq!((e.sliders[ANGLE], e.size()), (-7.0, tilted));
        e.sliders[ANGLE] = 0.0;
        assert!(!e.cropped());
    }

    #[test]
    fn bildgroesse() {
        let mut e = Edits::new((4000, 3000), Mat::exif(1));
        e.resize(false, 1000);
        assert_eq!(e.size(), (1000, 750));
        e.turn(crate::geo::LEFT);
        assert_eq!(e.size(), (750, 1000));
        e.resize(true, 4000);
        assert_eq!((e.size(), e.out), ((3000, 4000), None));
        e.resize(true, 900_000);
        let (w, h) = e.size();
        assert!(h <= 30000 && w as u64 * h as u64 <= 200_100_000);
        assert_eq!(Edits::new((40, 30), Mat::exif(1)).render(&noise(40, 30)).w, 40);
    }

    #[test]
    fn seitenverhaeltnis_festhalten() {
        let mid = (0.5, 0.5);
        let mut e = Edits::new((4000, 3000), Mat::exif(1));
        e.want = Rect::new(0.0, 0.0, 1000.0, 400.0);
        e.hold_ratio();
        assert_eq!(e.fixed(), Some(2.5));
        e.turn(crate::geo::RIGHT);
        assert_eq!((e.fixed(), e.size()), (Some(0.4), (400, 1000)));
        e.swap_ratio(mid);
        assert_eq!((e.fixed(), e.size()), (Some(2.5), (3000, 1200)));
        e.hold_ratio();
        assert_eq!(e.fixed(), None);
        e.set_ratio(Some(1), mid);
        e.hold_ratio();
        assert_eq!((e.ratio, e.fixed()), (None, None));
    }

    #[test]
    fn eigenes_verhaeltnis_und_prozent() {
        let mut e = Edits::new((4200, 3000), Mat::exif(1));
        e.set_own(21.0, 9.0, (0.5, 0.5));
        assert_eq!(e.size(), (4200, 1800));
        e.turn(crate::geo::RIGHT);
        assert_eq!((e.size(), e.own), ((1800, 4200), Some((9.0, 21.0))));
        e.scale(50.0);
        assert_eq!((e.size(), e.scales(), e.blown_up()), ((900, 2100), (50.0, 50.0), false));
        e.scale(200.0);
        assert_eq!((e.size(), e.blown_up()), ((3600, 8400), true));
        e.scale(100.0);
        assert_eq!(e.out, None);
        e.toggle_stretch();
        e.scale(50.0);
        assert_eq!(e.out, Some(Out::Both(900, 2100)));
        e.set_ratio(None, (0.5, 0.5));
        assert_eq!((e.own, e.fixed()), (None, None));
    }

    #[test]
    fn probe_fuer_die_dateigroesse() {
        let mut e = Edits::new((2400, 1800), Mat::exif(1));
        let i = noise(2400, 1800);
        let (s, k) = e.sample(&i);
        assert_eq!((s.w, s.h), (256, 9216));
        assert!((k - 2400.0 * 1800.0 / (256 * 9216) as f64).abs() < 1e-9);
        // Die erste Kachel ist die linke obere Ecke.
        assert_eq!(s.px[..256 * 4], i.px[..256 * 4]);
        e.sliders[ANGLE] = 5.0;
        assert_eq!(e.sample(&i).0.w, 256);
        e.scale(30.0);
        assert_eq!(e.sample(&i).1, 1.0);
    }

    #[test]
    fn strecken() {
        let mut e = Edits::new((400, 300), Mat::exif(1));
        e.toggle_stretch();
        e.resize(true, 600);
        assert_eq!((e.size(), e.pull()), ((400, 600), 2.0));
        let r = e.render(&noise(400, 300));
        assert_eq!((r.w, r.h), (400, 600));
        e.turn(crate::geo::RIGHT);
        assert_eq!((e.size(), e.pull()), ((600, 400), 0.5));
        e.toggle_stretch();
        assert_eq!((e.size(), e.pull()), ((600, 800), 1.0));
        e.toggle_stretch();
        e.resize(false, 300);
        e.resize(true, 400);
        assert_eq!(e.out, None);
    }

    #[test]
    fn verpixeltes_ist_in_der_datei_weg() {
        let i = noise(400, 300);
        let mut e = Edits::new((400, 300), Mat::exif(6));
        e.areas.push(Rect::new(100.0, 100.0, 80.0, 80.0));
        let r = e.render(&i);
        // Nach der Rechtsdrehung liegt der Bereich bei x 120..200, y 100..180.
        let at = |x: usize, y: usize| &r.px[(y * r.w + x) * 4..][..4];
        let mut seen = std::collections::HashSet::new();
        for y in 100..180 {
            for x in 120..200 {
                seen.insert(at(x, y).to_vec());
            }
        }
        assert!(seen.len() <= 64, "{}", seen.len());
        let small = ops::resize(&i, 200, 150);
        assert_eq!(e.look(&small).w, 200);
    }

    /// cargo test --release -- --ignored --nocapture tempo
    #[test]
    #[ignore]
    fn tempo() {
        let (small, big) = (noise(2160, 1440), noise(6000, 4000));
        let mut e = Edits::new((6000, 4000), Mat::exif(1));
        let mut go = |name: &str, f: fn(&mut Edits)| {
            f(&mut e);
            let t = std::time::Instant::now();
            e.look(&small);
            let a = t.elapsed();
            e.render(&big);
            println!("{name}: Vorschau {a:?}, 24 MP {:?}", t.elapsed() - a);
        };
        go("Farben", |e| (e.sliders[1], e.sliders[6]) = (20.0, 20.0));
        go("und Schaerfe", |e| e.sliders[SHARPEN] = 40.0);
        go("und begradigt", |e| e.sliders[ANGLE] = 3.0);
        go("und verkleinert", |e| e.resize(false, 1920));
    }
}
