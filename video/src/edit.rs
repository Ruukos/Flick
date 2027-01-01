//! Der Schnitt: welche Stuecke aus welchen Dateien in welcher Reihenfolge, mit Rueckgaengig.

/// Ein Stueck aus einer Datei, Zeiten in Sekunden der Datei.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Clip {
    pub src: usize,
    pub a: f64,
    pub b: f64,
}

impl Clip {
    pub fn len(&self) -> f64 {
        self.b - self.a
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    pub clips: Vec<Clip>,
    /// Zusaetzliche Drehung im Uhrzeigersinn.
    pub rot: u32,
    /// Ohne Ton exportieren.
    pub mute: bool,
    /// Bildausschnitt: links, oben, rechts, unten als Anteil am ersten Clip, ohne die zusaetzliche Drehung.
    pub crop: Option<Rect4>,
    /// Lautstaerke in Prozent, gezaehlt ab 100.
    pub boost: i32,
    /// Ein- und Ausblenden in Sekunden.
    pub fade: (u32, u32),
    /// Nur diese Tonspur, sonst alle.
    pub track: Option<usize>,
}

pub type Rect4 = [f64; 4];
pub const WHOLE: Rect4 = [0.0, 0.0, 1.0, 1.0];

/// Dreht ein Rechteck aus Anteilen mit dem Bild im Uhrzeigersinn.
pub fn turn_box([l, t, r, b]: Rect4, rot: u32) -> Rect4 {
    match rot % 360 {
        90 => [1.0 - b, l, 1.0 - t, r],
        180 => [1.0 - r, 1.0 - b, 1.0 - l, 1.0 - t],
        270 => [t, 1.0 - r, b, 1.0 - l],
        _ => [l, t, r, b],
    }
}

/// Kleinster Ausschnitt in Pixeln.
const LEAST: f64 = 32.0;

/// Zieht an einer Kante oder Ecke (sx, sy sind -1, 0 oder 1) oder verschiebt den ganzen Ausschnitt (0, 0).
/// Alles in Pixeln der Flaeche w x h. Mit ratio bleibt das Seitenverhaeltnis.
pub fn drag_box([l, t, r, b]: Rect4, (sx, sy): (i32, i32), (dx, dy): (f64, f64), ratio: Option<f64>, (w, h): (f64, f64)) -> Rect4 {
    if (sx, sy) == (0, 0) {
        let (dx, dy) = (dx.clamp(-l, w - r), dy.clamp(-t, h - b));
        return [l + dx, t + dy, r + dx, b + dy];
    }
    let (sxf, syf) = (sx as f64, sy as f64);
    let Some(q) = ratio else {
        return [
            if sx < 0 { (l + dx).clamp(0.0, r - LEAST) } else { l },
            if sy < 0 { (t + dy).clamp(0.0, b - LEAST) } else { t },
            if sx > 0 { (r + dx).clamp(l + LEAST, w) } else { r },
            if sy > 0 { (b + dy).clamp(t + LEAST, h) } else { b },
        ];
    };
    // Der Punkt gegenueber bleibt stehen, an einer Kante deren Mitte.
    let (nw, nh) = (r - l + sxf * dx, b - t + syf * dy);
    let want = if sy == 0 { nw } else if sx == 0 { nh * q } else { nw.max(nh * q) };
    let (cx, cy) = ((l + r) / 2.0, (t + b) / 2.0);
    let room_x = match sx { 1 => w - l, -1 => r, _ => 2.0 * cx.min(w - cx) };
    let room_y = match sy { 1 => h - t, -1 => b, _ => 2.0 * cy.min(h - cy) };
    let nw = want.max(LEAST * q.max(1.0)).min(room_x).min(room_y * q);
    let nh = nw / q;
    let (x, y) = (match sx { 1 => l, -1 => r - nw, _ => cx - nw / 2.0 }, match sy { 1 => t, -1 => b - nh, _ => cy - nh / 2.0 });
    [x, y, x + nw, y + nh]
}

/// Groesster Ausschnitt in diesem Seitenverhaeltnis, moeglichst mit derselben Mitte.
pub fn ratio_box([l, t, r, b]: Rect4, q: f64, (w, h): (f64, f64)) -> Rect4 {
    let nw = w.min(h * q);
    let nh = nw / q;
    let (x, y) = (((l + r - nw) / 2.0).clamp(0.0, w - nw), ((t + b - nh) / 2.0).clamp(0.0, h - nh));
    [x, y, x + nw, y + nh]
}

#[derive(Default)]
pub struct Edit {
    pub now: State,
    undo: Vec<State>,
    redo: Vec<State>,
}

impl State {
    /// Faktor fuer den Ton an dieser Stelle.
    pub fn loudness(&self, pos: f64) -> f64 {
        let ramp = |t: f64, len: u32| if len > 0 && t < len as f64 { (std::f64::consts::FRAC_PI_2 * t.max(0.0) / len as f64).sin() } else { 1.0 };
        (100 + self.boost) as f64 / 100.0 * ramp(pos, self.fade.0) * ramp(self.total() - pos, self.fade.1)
    }

    pub fn total(&self) -> f64 {
        self.clips.iter().map(Clip::len).sum()
    }

    /// Beginn eines Stuecks im Ergebnis.
    pub fn start(&self, i: usize) -> f64 {
        self.clips[..i].iter().map(Clip::len).sum()
    }

    /// Stueck und Stelle in dessen Datei. An einer Grenze zaehlt das folgende Stueck.
    pub fn at(&self, pos: f64) -> Option<(usize, f64)> {
        let mut left = pos.max(0.0);
        for (i, c) in self.clips.iter().enumerate() {
            if left < c.len() - 1e-6 || i + 1 == self.clips.len() {
                return Some((i, c.a + left.clamp(0.0, c.len())));
            }
            left -= c.len();
        }
        None
    }
}

impl Edit {
    /// Aendert den Schnitt so, dass es sich zuruecknehmen laesst. Ohne Wirkung bleibt nichts zurueck.
    pub fn change(&mut self, f: impl FnOnce(&mut State)) -> bool {
        let old = self.now.clone();
        f(&mut self.now);
        self.keep(old)
    }

    /// Merkt sich den Stand vor einer schon erfolgten Aenderung.
    pub fn keep(&mut self, old: State) -> bool {
        if old == self.now {
            return false;
        }
        self.undo.push(old);
        self.redo.clear();
        true
    }

    /// Das Oeffnen selbst laesst sich nicht zuruecknehmen.
    pub fn fresh(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.now, s));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.now, s));
        true
    }

    /// Teilt das Stueck an dieser Stelle, wenn auf beiden Seiten mindestens ein Bild bleibt.
    pub fn split(&mut self, pos: f64, frame: f64) -> bool {
        let Some((i, t)) = self.now.at(pos) else { return false };
        let c = self.now.clips[i];
        if t - c.a < frame * 0.9 || c.b - t < frame * 0.9 {
            return false;
        }
        self.change(|s| {
            s.clips[i].b = t;
            s.clips.insert(i + 1, Clip { a: t, ..c });
        })
    }

    pub fn remove(&mut self, i: usize) -> bool {
        self.now.clips.len() > 1 && self.change(|s| {
            s.clips.remove(i);
        })
    }

    /// Setzt ein Stueck an eine andere Stelle, to zaehlt ohne das Stueck selbst.
    pub fn shift(&mut self, from: usize, to: usize) -> bool {
        self.change(|s| {
            let c = s.clips.remove(from);
            s.clips.insert(to.min(s.clips.len()), c);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ausschnitt_ziehen() {
        let (r, all) = ([100.0, 100.0, 300.0, 200.0], (400.0, 300.0));
        assert_eq!(drag_box(r, (0, 0), (500.0, -500.0), None, all), [200.0, 0.0, 400.0, 100.0]);
        assert_eq!(drag_box(r, (-1, 1), (-500.0, 10.0), None, all), [0.0, 100.0, 300.0, 210.0]);
        assert_eq!(drag_box(r, (1, 0), (-500.0, 0.0), None, all), [100.0, 100.0, 132.0, 200.0]);
        assert_eq!(drag_box(r, (1, 1), (50.0, 0.0), Some(2.0), all), [100.0, 100.0, 350.0, 225.0]);
        // Am Rand ist Schluss, das Verhaeltnis bleibt.
        assert_eq!(drag_box(r, (1, 1), (900.0, 900.0), Some(2.0), all), [100.0, 100.0, 400.0, 250.0]);
        assert_eq!(ratio_box(r, 1.0, all), [50.0, 0.0, 350.0, 300.0]);
    }

    #[test]
    fn lautstaerke() {
        let s = State { clips: vec![c(0, 0.0, 10.0)], boost: 50, fade: (2, 1), ..Default::default() };
        let near = |t: f64, v: f64| assert!((s.loudness(t) - v).abs() < 1e-9, "{t}");
        near(0.0, 0.0);
        near(5.0, 1.5);
        near(1.0, 1.5 * 0.5f64.sqrt());
        near(10.0, 0.0);
    }

    #[test]
    fn ausschnitt_drehen() {
        let c = [0.125, 0.25, 0.5, 0.75];
        assert_eq!(turn_box(c, 90), [0.25, 0.125, 0.75, 0.5]);
        for rot in [0, 90, 180, 270] {
            assert_eq!(turn_box(turn_box(c, rot), 360 - rot), c);
        }
    }

    fn c(src: usize, a: f64, b: f64) -> Clip {
        Clip { src, a, b }
    }

    #[test]
    fn mitte_herausschneiden_und_zuruecknehmen() {
        let mut e = Edit::default();
        e.now.clips.push(c(0, 0.0, 10.0));
        assert!(e.split(4.0, 0.04) && e.split(6.0, 0.04));
        assert_eq!(e.now.clips, [c(0, 0.0, 4.0), c(0, 4.0, 6.0), c(0, 6.0, 10.0)]);
        assert!(e.remove(1));
        assert_eq!(e.now.total(), 8.0);
        assert_eq!(e.now.at(4.0), Some((1, 6.0)));
        assert_eq!(e.now.at(99.0), Some((1, 10.0)));
        assert!(e.undo() && e.undo());
        assert_eq!(e.now.clips.len(), 2);
        assert!(e.redo() && e.redo() && !e.redo());
        assert_eq!(e.now.clips.len(), 2);
        assert!(e.undo() && e.undo() && e.undo() && !e.undo());
        assert_eq!(e.now.clips, [c(0, 0.0, 10.0)]);
    }

    #[test]
    fn nicht_am_rand_teilen_und_letztes_behalten() {
        let mut e = Edit::default();
        e.now.clips.push(c(0, 1.0, 2.0));
        assert!(!e.split(0.0, 0.04) && !e.split(1.0, 0.04) && !e.split(0.02, 0.04) && !e.remove(0));
    }

    #[test]
    fn reihenfolge() {
        let mut e = Edit::default();
        e.now.clips = vec![c(0, 0.0, 1.0), c(1, 0.0, 1.0), c(2, 0.0, 1.0)];
        assert!(e.shift(0, 2));
        assert_eq!(e.now.clips.iter().map(|c| c.src).collect::<Vec<_>>(), [1, 2, 0]);
        assert!(!e.shift(1, 1));
    }
}
