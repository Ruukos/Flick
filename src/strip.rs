//! Galerieleiste am unteren Rand: Position, Animation und Treffertest (reine Rechnung, kein Zeichnen).
use std::time::{Duration, Instant};

pub const CELL: f32 = 56.0;
pub const BIG: f32 = 84.0;
const GAP: f32 = 6.0;
/// Zeitkonstante des Ausrollens in Sekunden.
const COAST: f32 = 0.6;
const STAY: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Scroll,
    Always,
    Off,
}

pub const MODES: [(Mode, &str); 3] =
    [(Mode::Scroll, "Beim Scrollen"), (Mode::Always, "Immer"), (Mode::Off, "Aus")];

/// Wer bestimmt gerade die Position?
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Motion {
    /// Faehrt weich zum aktuellen Bild.
    Follow,
    /// Haengt an der Maus.
    Drag,
    /// Rollt nach dem Loslassen aus (Bilder pro Sekunde).
    Coast(f32),
    /// Mittelklick: laeuft mit fester Geschwindigkeit, bis geklickt wird.
    Auto(f32),
}

pub struct Strip {
    pub mode: Mode,
    /// Aktuelle, animierte Position in der Liste (Bruchteile moeglich).
    pub pos: f32,
    /// Einblendung 0..1.
    pub alpha: f32,
    until: Instant,
    pub hover: bool,
    pub motion: Motion,
    /// Per Klick versteckt, obwohl die Maus noch unten steht.
    dismissed: bool,
    last: Instant,
}

impl Strip {
    pub fn new(mode: Mode) -> Self {
        let now = Instant::now();
        Strip { mode, pos: 0.0, alpha: 0.0, until: now, hover: false, motion: Motion::Follow, dismissed: false, last: now }
    }

    pub fn poke(&mut self) {
        self.until = Instant::now() + STAY;
        self.dismissed = false;
    }

    /// Versteckt die Leiste. Liefert false, wenn es nichts zu verstecken gab.
    pub fn dismiss(&mut self) -> bool {
        if self.mode != Mode::Scroll || !self.shown() {
            return false;
        }
        self.until = Instant::now();
        self.dismissed = true;
        true
    }

    /// Maus im unteren Bereich? Nach dem Verstecken muss sie ihn erst einmal verlassen.
    pub fn set_hover(&mut self, near: bool) {
        self.hover = near;
        self.dismissed &= near;
    }

    pub fn jump(&mut self, target: usize) {
        self.pos = target as f32;
    }

    fn shown(&self) -> bool {
        match self.mode {
            Mode::Off => false,
            Mode::Always => true,
            Mode::Scroll => self.free() || (self.hover && !self.dismissed) || Instant::now() < self.until,
        }
    }

    /// Wird die Leiste gerade schnell bewegt, statt dem aktuellen Bild zu folgen?
    pub fn free(&self) -> bool {
        self.motion != Motion::Follow
    }

    /// Ein Animationsschritt, unabhaengig von der Bildrate. Liefert true, solange sich etwas bewegt.
    pub fn step(&mut self, target: usize, len: usize) -> bool {
        let now = Instant::now();
        // Nach einer Ruhephase nicht mit einem Riesenschritt beginnen.
        let dt = (now - self.last).as_secs_f32().min(0.034);
        self.last = now;
        let rolling = self.roll(len, dt);
        let target = if self.free() { self.pos } else { target as f32 };
        self.advance(target, self.shown(), dt) || rolling
    }

    fn roll(&mut self, len: usize, dt: f32) -> bool {
        let v = match self.motion {
            Motion::Coast(v) | Motion::Auto(v) => v,
            _ => return false,
        };
        self.shift(v * dt, len);
        let end = self.pos <= 0.0 && v < 0.0 || self.pos >= len.saturating_sub(1) as f32 && v > 0.0;
        if let Motion::Coast(v) = &mut self.motion {
            *v *= (-dt / COAST).exp();
            if end || v.abs() < 3.0 {
                self.motion = Motion::Follow;
            }
            return true;
        }
        v != 0.0 && !end
    }

    pub fn shift(&mut self, items: f32, len: usize) {
        self.pos = (self.pos + items).clamp(0.0, len.saturating_sub(1) as f32);
    }

    /// Bild, das der Mitte am naechsten ist.
    pub fn nearest(&self) -> usize {
        self.pos.round() as usize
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
        (self.mode == Mode::Scroll && self.alpha > 0.0 && !self.free() && (!self.hover || self.dismissed))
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

/// Uebersetzt Mausgeschwindigkeit (Pixel pro Sekunde, DPI-bereinigt) in Bilder pro Sekunde.
/// Langsam gezogen klebt die Leiste an der Maus, schnelle Wische greifen umso weiter, je groesser der Ordner.
pub fn drag_speed(px: f32, len: usize) -> f32 {
    let k = (len as f32 / 400.0).clamp(0.1, 100.0);
    px / (CELL + GAP) * (1.0 + (px / 1500.0).powi(2) * k)
}

/// Mittelklick-Scrollen: Tempo (Bilder pro Sekunde) nach Abstand vom Klickpunkt.
/// Bei 400 Pixeln Abstand ist der ganze Ordner in etwa 3 Sekunden durch.
pub fn auto_speed(px: f32, len: usize) -> f32 {
    let u = ((px.abs() - DEAD) / 400.0).clamp(0.0, 1.5);
    px.signum() * (u * 20.0 + u.powf(2.5) * len as f32 / 3.0)
}

/// Totzone um den Klickpunkt.
pub const DEAD: f32 = 10.0;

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

    fn coast(len: usize, px: f32) -> f32 {
        let mut s = Strip::new(Mode::Scroll);
        s.motion = Motion::Coast(drag_speed(px, len));
        let mut n = 0;
        while s.free() {
            s.roll(len, 1.0 / 144.0);
            n += 1;
            assert!(n < 144 * 8, "rollt zu lange");
        }
        s.pos
    }

    #[test]
    fn wischgeste() {
        // Langsam: praktisch 1:1 mit der Maus.
        assert!((drag_speed(100.0, 20000) * (CELL + GAP) / 100.0) < 1.5);
        assert_eq!(drag_speed(-900.0, 500), -drag_speed(900.0, 500));
        // Ein kraeftiger Wisch kommt in 20.000 Bildern tausende weit, bleibt aber in der Liste.
        let far = coast(20000, 3000.0);
        assert!(far > 3000.0 && far <= 19999.0, "{far}");
        assert!(coast(50, 3000.0) <= 49.0);
        assert!(coast(0, 3000.0) == 0.0);
    }

    #[test]
    fn mittelklick_tempo() {
        assert_eq!(auto_speed(DEAD - 1.0, 20000), 0.0);
        assert!(auto_speed(60.0, 20000) < 80.0 && auto_speed(60.0, 20000) > 0.0);
        assert!(auto_speed(-410.0, 20000) < -6000.0);
    }

    #[test]
    fn versteckt_bis_die_maus_weg_war() {
        let mut s = Strip::new(Mode::Scroll);
        assert!(!s.dismiss());
        s.set_hover(true);
        assert!(s.dismiss() && !s.shown());
        s.set_hover(true);
        assert!(!s.shown());
        s.set_hover(false);
        s.set_hover(true);
        assert!(s.shown());
        s.dismiss();
        s.poke();
        assert!(s.shown());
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
