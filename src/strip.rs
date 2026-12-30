//! Galerieleiste am unteren Rand: Position, Animation und Treffertest (reine Rechnung, kein Zeichnen).
use std::time::{Duration, Instant};

pub const CELL: f32 = 56.0;
pub const BIG: f32 = 84.0;
const GAP: f32 = 6.0;
const STAY: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Scroll,
    Always,
    Off,
}

pub const MODES: [(Mode, &str); 3] =
    [(Mode::Scroll, "Beim Scrollen"), (Mode::Always, "Immer"), (Mode::Off, "Aus")];

pub struct Strip {
    pub mode: Mode,
    /// Aktuelle, animierte Position in der Liste (Bruchteile moeglich).
    pub pos: f32,
    /// Einblendung 0..1.
    pub alpha: f32,
    until: Instant,
    pub hover: bool,
    last: Instant,
}

impl Strip {
    pub fn new(mode: Mode) -> Self {
        let now = Instant::now();
        Strip { mode, pos: 0.0, alpha: 0.0, until: now, hover: false, last: now }
    }

    pub fn poke(&mut self) {
        self.until = Instant::now() + STAY;
    }

    pub fn jump(&mut self, target: usize) {
        self.pos = target as f32;
    }

    fn shown(&self) -> bool {
        match self.mode {
            Mode::Off => false,
            Mode::Always => true,
            Mode::Scroll => self.hover || Instant::now() < self.until,
        }
    }

    /// Ein Animationsschritt, unabhaengig von der Bildrate. Liefert true, solange sich etwas bewegt.
    pub fn step(&mut self, target: usize) -> bool {
        let now = Instant::now();
        // Nach einer Ruhephase nicht mit einem Riesenschritt beginnen.
        let dt = (now - self.last).as_secs_f32().min(0.034);
        self.last = now;
        self.advance(target as f32, self.shown(), dt)
    }

    fn advance(&mut self, target: f32, shown: bool, dt: f32) -> bool {
        let (p0, a0) = (self.pos, self.alpha);
        // Bei Spruengen (Pos1/Ende) nur das letzte Stueck fahren.
        self.pos = self.pos.clamp(target - 25.0, target + 25.0);
        self.pos += (target - self.pos) * (1.0 - (-dt * 16.0).exp());
        if (target - self.pos).abs() < 0.004 {
            self.pos = target;
        }
        let goal = if shown { 1.0 } else { 0.0 };
        let rate = if shown { 18.0 } else { 9.0 };
        self.alpha += (goal - self.alpha) * (1.0 - (-dt * rate).exp());
        if (goal - self.alpha).abs() < 0.01 {
            self.alpha = goal;
        }
        p0 != self.pos || a0 != self.alpha
    }

    /// Wann muss ohne Bewegung wieder nachgesehen werden (Ausblenden)?
    pub fn wait(&self) -> Option<Duration> {
        (self.mode == Mode::Scroll && self.alpha > 0.0 && !self.hover)
            .then(|| self.until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)))
    }

    /// Mitte (relativ zur Fenstermitte) und Kantenlaenge des i-ten Bildes, vor DPI-Skalierung.
    /// Das aktuelle Bild waechst stufenlos, waehrend es in die Mitte faehrt.
    pub fn cell(&self, i: usize) -> (f32, f32) {
        let d = i as f32 - self.pos;
        let grow = (1.0 - d.abs()).max(0.0);
        let x = d * (CELL + GAP) + d.clamp(-1.0, 1.0) * ((BIG - CELL) / 2.0 + GAP);
        (x, CELL + (BIG - CELL) * grow)
    }

    /// Sichtbare Eintraege bei gegebener halber Breite.
    pub fn range(&self, half: f32, len: usize) -> std::ops::Range<usize> {
        let n = half / (CELL + GAP) + 1.0;
        let a = (self.pos - n).floor().max(0.0) as usize;
        let b = ((self.pos + n).ceil().max(0.0) as usize + 1).min(len);
        a.min(b)..b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faehrt_ans_ziel_ohne_ueberschwingen() {
        let mut s = Strip::new(Mode::Scroll);
        let mut last = 0.0;
        let mut n = 0;
        while s.advance(5.0, true, 1.0 / 144.0) {
            assert!(s.pos >= last && s.pos <= 5.0);
            last = s.pos;
            n += 1;
            assert!(n < 200);
        }
        assert_eq!((s.pos, s.alpha), (5.0, 1.0));
    }

    #[test]
    fn bilder_ueberlappen_nie() {
        let mut s = Strip::new(Mode::Always);
        for k in 0..40 {
            s.pos = 3.0 + k as f32 / 20.0;
            for i in 0..9 {
                let ((x0, w0), (x1, w1)) = (s.cell(i), s.cell(i + 1));
                assert!(x1 - x0 >= (w0 + w1) / 2.0, "{} {i}", s.pos);
            }
        }
    }

    #[test]
    fn bereich_bleibt_in_der_liste() {
        let mut s = Strip::new(Mode::Always);
        assert_eq!(s.range(400.0, 0), 0..0);
        s.pos = 9.0;
        let r = s.range(200.0, 10);
        assert!(r.end == 10 && r.start < 9);
    }
}
