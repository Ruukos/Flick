//! Lage von Bild und Zuschnitt. Alles in Bildpunkten, y zeigt nach unten.
//!
//! Der Zuschnitt liegt achsparallel im gedrehten Bild, der Ursprung ist die linke obere Ecke des Bilds vor dem
//! Begradigen. Beim Begradigen dreht sich das Bild um seine Mitte unter dem Zuschnitt.

/// Vierteldrehung oder Spiegelung: x' = x*a + y*c, y' = x*b + y*d.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mat(pub i8, pub i8, pub i8, pub i8);

pub const RIGHT: Mat = Mat(0, 1, -1, 0);
pub const LEFT: Mat = Mat(0, -1, 1, 0);
pub const MIRROR: Mat = Mat(-1, 0, 0, 1);
pub const UPSIDE: Mat = Mat(1, 0, 0, -1);

impl Mat {
    /// EXIF-Ausrichtung 1 bis 8.
    pub fn exif(o: u8) -> Mat {
        match o {
            2 => MIRROR,
            3 => Mat(-1, 0, 0, -1),
            4 => UPSIDE,
            5 => Mat(0, 1, 1, 0),
            6 => RIGHT,
            7 => Mat(0, -1, -1, 0),
            8 => LEFT,
            _ => Mat(1, 0, 0, 1),
        }
    }
    /// Erst self, dann o.
    pub fn then(self, o: Mat) -> Mat {
        Mat(
            self.0 * o.0 + self.1 * o.2,
            self.0 * o.1 + self.1 * o.3,
            self.2 * o.0 + self.3 * o.2,
            self.2 * o.1 + self.3 * o.3,
        )
    }
    pub fn swaps(self) -> bool {
        self.0 == 0
    }
    pub fn flips(self) -> bool {
        self.0 * self.3 - self.1 * self.2 < 0
    }
    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (x * self.0 as f64 + y * self.2 as f64, x * self.1 as f64 + y * self.3 as f64)
    }
    pub fn undo(self, x: f64, y: f64) -> (f64, f64) {
        (x * self.0 as f64 + y * self.1 as f64, x * self.2 as f64 + y * self.3 as f64)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub l: f64,
    pub t: f64,
    pub r: f64,
    pub b: f64,
}

impl Rect {
    pub fn new(l: f64, t: f64, w: f64, h: f64) -> Rect {
        Rect { l, t, r: l + w, b: t + h }
    }
    pub fn w(&self) -> f64 {
        self.r - self.l
    }
    pub fn h(&self) -> f64 {
        self.b - self.t
    }
    pub fn mid(&self) -> (f64, f64) {
        ((self.l + self.r) / 2.0, (self.t + self.b) / 2.0)
    }
    fn mix(&self, o: &Rect, k: f64) -> Rect {
        let f = |a: f64, b: f64| a + (b - a) * k;
        Rect { l: f(self.l, o.l), t: f(self.t, o.t), r: f(self.r, o.r), b: f(self.b, o.b) }
    }
}

const MIN: f64 = 8.0;

/// Das Bild, in dem zugeschnitten wird: Groesse vor dem Begradigen und Winkel in Grad.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Area {
    pub w: f64,
    pub h: f64,
    pub angle: f64,
}

impl Area {
    pub fn all(&self) -> Rect {
        Rect::new(0.0, 0.0, self.w, self.h)
    }

    /// Halbe Ausdehnung und Mitte des Zuschnitts, vom ungedrehten Bild aus gesehen.
    fn seen(&self, c: &Rect) -> (f64, f64, f64, f64) {
        let (s, k) = self.angle.to_radians().sin_cos();
        let (w, h) = (c.w() / 2.0, c.h() / 2.0);
        let (x, y) = (c.mid().0 - self.w / 2.0, c.mid().1 - self.h / 2.0);
        (w * k.abs() + h * s.abs(), w * s.abs() + h * k.abs(), x * k + y * s, -x * s + y * k)
    }

    fn holds(&self, c: &Rect) -> bool {
        let (ex, ey, x, y) = self.seen(c);
        x.abs() + ex <= self.w / 2.0 + 1e-6 && y.abs() + ey <= self.h / 2.0 + 1e-6
    }

    /// Schiebt den Zuschnitt ins Bild. Passt er auch dann nicht, wird er im selben Seitenverhaeltnis kleiner.
    pub fn fit(&self, c: &Rect) -> Rect {
        self.whole(self.inside(c))
    }

    fn inside(&self, c: &Rect) -> Rect {
        if self.holds(c) {
            return *c;
        }
        let (ex, ey, x, y) = self.seen(c);
        let (hw, hh) = (self.w / 2.0, self.h / 2.0);
        let k = (hw / ex).min(hh / ey).min(1.0);
        let (mx, my) = ((hw - ex * k).max(0.0), (hh - ey * k).max(0.0));
        let (x, y) = (x.clamp(-mx, mx), y.clamp(-my, my));
        let (s, co) = self.angle.to_radians().sin_cos();
        let (x, y) = (x * co - y * s + hw, x * s + y * co + hh);
        let (w, h) = (c.w() * k, c.h() * k);
        Rect::new(x - w / 2.0, y - h / 2.0, w, h)
    }

    /// Macht den Zuschnitt um `f` groesser oder kleiner, der Punkt p darin bleibt liegen. Liefert auch den wirklichen Faktor.
    /// Absichtlich nicht gerundet, sonst verschoebe sich das Seitenverhaeltnis mit jeder Raste des Mausrads.
    pub fn zoom(&self, c: &Rect, f: f64, p: (f64, f64)) -> (Rect, f64) {
        let c = self.inside(c);
        let f = f.max((MIN / c.w().min(c.h())).min(1.0));
        let p = (p.0.clamp(c.l, c.r), p.1.clamp(c.t, c.b));
        let r = self.inside(&Rect::new(p.0 + (c.l - p.0) * f, p.1 + (c.t - p.1) * f, c.w() * f, c.h() * f));
        (if self.angle == 0.0 && self.whole(r) == self.all() { self.all() } else { r }, f)
    }

    /// Ohne Begradigen liegt der Zuschnitt auf ganzen Bildpunkten.
    fn whole(&self, c: Rect) -> Rect {
        if self.angle != 0.0 {
            return c;
        }
        let (w, h) = (c.w().round().clamp(1.0, self.w), c.h().round().clamp(1.0, self.h));
        Rect::new(c.l.round().clamp(0.0, self.w - w), c.t.round().clamp(0.0, self.h - h), w, h)
    }

    /// So weit wie moeglich von a (gueltig) nach b.
    fn slide(&self, a: Rect, b: Rect) -> Rect {
        if self.holds(&b) {
            return b;
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..40 {
            let m = (lo + hi) / 2.0;
            if self.holds(&a.mix(&b, m)) { lo = m } else { hi = m }
        }
        a.mix(&b, lo)
    }

    pub fn shift(&self, c: &Rect, dx: f64, dy: f64) -> Rect {
        let a = self.slide(*c, Rect { l: c.l + dx, r: c.r + dx, ..*c });
        self.whole(self.slide(a, Rect { t: a.t + dy, b: a.b + dy, ..a }))
    }

    /// Zieht an einer Kante oder Ecke: sx, sy sind -1, 0 oder 1. Mit `ratio` bleibt das Seitenverhaeltnis.
    pub fn pull(&self, c: &Rect, sx: i32, sy: i32, dx: f64, dy: f64, ratio: Option<f64>) -> Rect {
        let (gx, gy) = (dx * sx as f64, dy * sy as f64);
        if let Some(q) = ratio {
            let w = match (sx, sy) {
                (_, 0) => c.w() + gx,
                (0, _) => (c.h() + gy) * q,
                _ => (c.w() + gx).max((c.h() + gy) * q),
            }
            .max(MIN.min(c.w())).max(MIN.min(c.h()) * q);
            let side = |s: i32, lo: f64, hi: f64, n: f64| match s {
                1 => (lo, lo + n),
                -1 => (hi - n, hi),
                _ => ((lo + hi - n) / 2.0, (lo + hi + n) / 2.0),
            };
            let ((l, r), (t, b)) = (side(sx, c.l, c.r, w), side(sy, c.t, c.b, w / q));
            return self.whole(self.slide(*c, Rect { l, t, r, b }));
        }
        let mut a = *c;
        if sx != 0 {
            let w = (c.w() + gx).max(MIN.min(c.w()));
            a = self.slide(a, if sx > 0 { Rect { r: a.l + w, ..a } } else { Rect { l: a.r - w, ..a } });
        }
        if sy != 0 {
            let h = (c.h() + gy).max(MIN.min(c.h()));
            a = self.slide(a, if sy > 0 { Rect { b: a.t + h, ..a } } else { Rect { t: a.b - h, ..a } });
        }
        self.whole(a)
    }

    /// Neue Groesse, der Ankerpunkt (0, 0.5 oder 1 je Achse) des Zuschnitts bleibt liegen.
    pub fn sized(&self, c: &Rect, w: f64, h: f64, anchor: (f64, f64)) -> Rect {
        let k = (self.w / w).min(self.h / h).min(1.0);
        let (w, h) = (w * k, h * k);
        let (x, y) = (c.l + c.w() * anchor.0 - w * anchor.0, c.t + c.h() * anchor.1 - h * anchor.1);
        self.fit(&Rect::new(x, y, w, h))
    }

    /// Legt den Zuschnitt an einen Ankerpunkt des Bilds.
    pub fn align(&self, c: &Rect, anchor: (f64, f64)) -> Rect {
        self.fit(&Rect::new((self.w - c.w()) * anchor.0, (self.h - c.h()) * anchor.1, c.w(), c.h()))
    }

    /// Groesster Zuschnitt in einem Seitenverhaeltnis.
    pub fn largest(&self, ratio: f64, anchor: (f64, f64)) -> Rect {
        let w = self.w.min(self.h * ratio);
        self.align(&Rect::new(0.0, 0.0, w, w / ratio), anchor)
    }

    /// Punkt im gedrehten Bild nach Punkt im ungedrehten, beide von der linken oberen Ecke aus.
    pub fn level(&self, x: f64, y: f64) -> (f64, f64) {
        let (s, k) = self.angle.to_radians().sin_cos();
        let (x, y) = (x - self.w / 2.0, y - self.h / 2.0);
        (x * k + y * s + self.w / 2.0, -x * s + y * k + self.h / 2.0)
    }
}

/// Dreht oder spiegelt einen Zuschnitt mit dem Bild der Groesse w x h.
pub fn turned(c: &Rect, m: Mat, w: f64, h: f64) -> Rect {
    let (nw, nh) = if m.swaps() { (h, w) } else { (w, h) };
    let f = |x: f64, y: f64| {
        let (x, y) = m.apply(x - w / 2.0, y - h / 2.0);
        (x + nw / 2.0, y + nh / 2.0)
    };
    let (a, b) = (f(c.l, c.t), f(c.r, c.b));
    Rect { l: a.0.min(b.0), t: a.1.min(b.1), r: a.0.max(b.0), b: a.1.max(b.1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mausrad_haelt_verhaeltnis_und_punkt() {
        let a = Area { w: 4000.0, h: 3000.0, angle: 0.0 };
        let (start, p) = (a.all(), (1000.0, 600.0));
        let mut c = start;
        for _ in 0..12 {
            c = a.zoom(&c, 1.0 / 1.2, p).0;
            assert!((c.w() / c.h() - 4.0 / 3.0).abs() < 1e-9);
            assert!(((p.0 - c.l) / c.w() - 0.25).abs() < 1e-9 && ((p.1 - c.t) / c.h() - 0.2).abs() < 1e-9);
        }
        for _ in 0..13 {
            c = a.zoom(&c, 1.2, p).0;
        }
        assert_eq!(c, start);
        for _ in 0..90 {
            c = a.zoom(&c, 1.0 / 1.2, (0.0, 0.0)).0;
        }
        assert!((c.h() - MIN).abs() < 1e-6, "{c:?}");
        // Begradigt bleibt der Zuschnitt im Bild.
        let a = Area { angle: 7.0, ..a };
        let mut c = a.largest(1.0, (0.5, 0.5));
        for f in [0.5, 0.8, 1.9, 1.9, 1.9] {
            c = a.zoom(&c, f, (3900.0, 100.0)).0;
            assert!(a.holds(&c) && (c.w() / c.h() - 1.0).abs() < 1e-9);
        }
    }

    const A: Area = Area { w: 400.0, h: 300.0, angle: 0.0 };

    #[test]
    fn ausrichtungen() {
        for o in 1..=8 {
            let m = Mat::exif(o);
            let p = m.apply(3.0, 5.0);
            assert_eq!(m.undo(p.0, p.1), (3.0, 5.0));
            assert_eq!(m.swaps(), o >= 5);
        }
        assert_eq!(RIGHT.then(LEFT), Mat::exif(1));
        assert_eq!(RIGHT.then(RIGHT), Mat::exif(3));
        // Erst nach rechts drehen, dann waagerecht spiegeln.
        let p = RIGHT.then(MIRROR).apply(2.0, 1.0);
        let q = RIGHT.apply(2.0, 1.0);
        assert_eq!(p, (-q.0, q.1));
    }

    #[test]
    fn ziehen_bleibt_im_bild() {
        let c = A.pull(&A.all(), -1, 0, 50.4, 0.0, None);
        assert_eq!(c, Rect::new(50.0, 0.0, 350.0, 300.0));
        assert_eq!(A.pull(&c, -1, 0, -500.0, 0.0, None), A.all());
        assert_eq!(A.shift(&c, -500.0, 20.0), Rect::new(0.0, 0.0, 350.0, 300.0));
        // Ueber die Gegenkante hinaus bleibt ein Rest.
        assert_eq!(A.pull(&A.all(), 1, 0, -900.0, 0.0, None).w(), MIN);
        let q = A.pull(&Rect::new(100.0, 100.0, 90.0, 90.0), 1, 1, 500.0, 20.0, Some(1.0));
        assert_eq!(q, Rect::new(100.0, 100.0, 200.0, 200.0));
    }

    #[test]
    fn begradigen_ohne_leere_ecken() {
        for angle in [-45.0, -10.0, 0.5, 3.0, 45.0] {
            let a = Area { angle, ..A };
            for c in [A.all(), Rect::new(0.0, 0.0, 100.0, 80.0), Rect::new(390.0, 290.0, 10.0, 10.0)] {
                let f = a.fit(&c);
                assert!(a.holds(&f), "{angle} {c:?}");
                assert!((f.w() / f.h() - c.w() / c.h()).abs() < 1e-6);
                for (sx, sy) in [(1, 1), (-1, 0), (0, 1), (-1, -1)] {
                    assert!(a.holds(&a.pull(&f, sx, sy, 300.0, -250.0, None)));
                    assert!(a.holds(&a.pull(&f, sx, sy, -300.0, 250.0, Some(f.w() / f.h()))));
                }
            }
        }
        // Ein kleiner Zuschnitt am Rand rutscht nur hinein.
        let a = Area { angle: 10.0, ..A };
        assert!((a.fit(&Rect::new(0.0, 0.0, 100.0, 80.0)).w() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn zahlen_und_anker() {
        assert_eq!(A.sized(&A.all(), 200.0, 100.0, (0.0, 0.0)), Rect::new(0.0, 0.0, 200.0, 100.0));
        assert_eq!(A.sized(&A.all(), 200.0, 100.0, (1.0, 1.0)), Rect::new(200.0, 200.0, 200.0, 100.0));
        assert_eq!(A.sized(&A.all(), 200.0, 100.0, (0.5, 0.5)), Rect::new(100.0, 100.0, 200.0, 100.0));
        assert_eq!(A.largest(1.0, (1.0, 0.5)), Rect::new(100.0, 0.0, 300.0, 300.0));
        assert_eq!(A.largest(2.0, (0.5, 0.5)), Rect::new(0.0, 50.0, 400.0, 200.0));
    }

    #[test]
    fn drehen_mit_zuschnitt() {
        let c = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(turned(&c, RIGHT, 400.0, 300.0), Rect::new(230.0, 10.0, 50.0, 100.0));
        assert_eq!(turned(&turned(&c, RIGHT, 400.0, 300.0), LEFT, 300.0, 400.0), c);
        assert_eq!(turned(&c, MIRROR, 400.0, 300.0), Rect::new(290.0, 20.0, 100.0, 50.0));
    }
}
