//! Das Bedienfeld rechts und die Frage vor dem Schliessen.
use super::*;
use crate::edits::{RATIOS, SHARPEN, SLIDERS};

const W: f32 = 300.0;
const PAD: f32 = 16.0;
const IN: f32 = W - 2.0 * PAD;
/// Oberkante des unteren Teils, der in allen Reitern gleich bleibt.
const FOOT: f32 = 312.0;
const H: f32 = FOOT + 288.0;
/// Kein Teil der Aenderungen am Bild, deshalb hinter den anderen Reglern.
const QUALITY: usize = SLIDERS;
const MARGIN: f32 = 12.0;
/// Darueber liegen die Fensterknoepfe.
const TOP: f32 = 42.0;
const ASK: (f32, f32) = (340.0, 196.0);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Tab(Tab),
    Ratio(Option<usize>),
    Swap,
    /// Seitenverhaeltnis des Ausschnitts festhalten.
    Lock,
    /// Seitenverhaeltnis der Bildgroesse festhalten.
    Chain,
    /// 0, 1 = Ausschnitt, 2, 3 = Bildgroesse, 4 = Bildgroesse in Prozent, 5 = eigenes Seitenverhaeltnis.
    Field(usize),
    Anchor(u8, u8),
    /// 0 links, 1 rechts, 2 waagerecht, 3 senkrecht spiegeln.
    Turn(usize),
    Slider(usize),
    Value(usize),
    Clear,
    Format(usize),
    Undo,
    Redo,
    Hold,
    Reset,
    Copy,
    Clipboard,
    Replace,
    /// Antworten vor dem Schliessen.
    CopyLeave,
    ReplaceLeave,
    Discard,
    Stay,
    Inside,
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    Button,
    /// Der wichtigste Knopf.
    Main,
    Label,
    Small,
    Field,
    Slider,
    Value,
    Anchor,
    /// Selbst gezeichnete Symbole.
    Icon,
}

struct Item {
    r: [f32; 4],
    hit: Hit,
    look: Look,
    text: String,
    on: bool,
    off: bool,
}

const NAMES: [&str; SLIDERS + 1] =
    ["Begradigen", "Beleuchtung", "Helligkeit", "Kontrast", "Lichter", "Tiefen", "Sättigung", "Temperatur", "Schärfe", "Stärke", "Qualität"];

fn range(i: usize) -> (f64, f64) {
    match i {
        ANGLE => (-45.0, 45.0),
        QUALITY => (10.0, 100.0),
        SHARPEN | PIXELS => (0.0, 100.0),
        _ => (-100.0, 100.0),
    }
}

fn rest(i: usize) -> f64 {
    if i == PIXELS { 50.0 } else { 0.0 }
}

/// Stelle auf der Schiene (0 bis 1) nach Wert. Beim Winkel um die Mitte herum feiner.
fn value_at(i: usize, p: f64) -> f64 {
    let (lo, hi) = range(i);
    let p = p.clamp(0.0, 1.0);
    if i == ANGLE {
        let x = 2.0 * p - 1.0;
        return ((0.25 * x + 0.75 * x * x * x) * 45.0 * 10.0).round() / 10.0;
    }
    (lo + (hi - lo) * p).round()
}

fn place_of(i: usize, v: f64) -> f64 {
    let (lo, hi) = range(i);
    if i != ANGLE {
        return (v - lo) / (hi - lo);
    }
    let (mut a, mut b) = (-1.0, 1.0);
    for _ in 0..30 {
        let x: f64 = (a + b) / 2.0;
        if 0.25 * x + 0.75 * x * x * x < v / 45.0 { a = x } else { b = x }
    }
    (a + 1.0) / 2.0
}

fn number(i: usize, v: f64) -> String {
    if i == ANGLE {
        let t = format!("{v:.1}°");
        return if lang::german() { t.replace('.', ",") } else { t };
    }
    format!("{v:.0}")
}

/// "21:9", "21/9", "21x9" oder "2,35".
fn parse_ratio(t: &str) -> Option<(f64, f64)> {
    let t = t.trim().replace(',', ".");
    let n = |t: &str| t.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v > 0.0);
    let (a, b) = match t.split_once([':', '/', 'x']) {
        Some((a, b)) => (n(a)?, n(b)?),
        None => (n(&t)?, 1.0),
    };
    // Schmaler als 1:50 waere kaum noch zu greifen.
    (0.02..=50.0).contains(&(a / b)).then_some((a, b))
}

fn ratio_text(a: f64, b: f64) -> String {
    comma(if b == 1.0 && a.fract() != 0.0 { format!("{a}") } else { format!("{a}:{b}") })
}

fn comma(t: String) -> String {
    if lang::german() { t.replace('.', ",") } else { t }
}

fn file_size(n: u64) -> String {
    let kb = n as f64 / 1024.0;
    comma(if kb < 1000.0 { format!("{:.0} KB", kb.max(1.0)) } else { format!("{:.1} MB", kb / 1024.0) })
}

impl App {
    pub fn slider(&self, i: usize) -> f64 {
        match i {
            QUALITY => self.quality_now() as f64,
            i => self.doc.as_ref().map_or(0.0, |d| d.now.sliders[i]),
        }
    }

    fn rest(&self, i: usize) -> f64 {
        match i {
            QUALITY if self.format == Format::WebP => 92.0,
            QUALITY => 95.0,
            i => rest(i),
        }
    }

    /// Geschaetzte Dateigroesse und Hinweis beim Vergroessern.
    fn info(&self) -> (String, bool) {
        let Some(d) = &self.doc else { return (String::new(), false) };
        let mut t = match &self.guess {
            Some((_, n)) if *n > 0 => format!("{} {}", tr("ca."), file_size(*n)),
            _ => String::new(),
        };
        let big = d.now.blown_up();
        if big {
            if !t.is_empty() {
                t += "  ·  ";
            }
            t += tr("vergrößert, evtl. unscharf");
        }
        (t, big)
    }

    fn panel_scale(&self) -> f32 {
        self.dpi.min((self.size.1 - TOP * self.dpi - MARGIN * self.dpi) / H).min(self.size.0 * 0.45 / W).max(0.3)
    }

    /// Linke obere Ecke und Skalierung.
    fn panel_origin(&self) -> (f32, f32, f32) {
        let k = self.panel_scale();
        if self.asking {
            return (((self.size.0 - ASK.0 * k) / 2.0).round(), ((self.size.1 - ASK.1 * k) / 2.0).round(), k);
        }
        ((self.size.0 - (W + MARGIN) * k).round(), ((self.size.1 - H * k) / 2.0).max(TOP * self.dpi).round(), k)
    }

    /// Bis hier reicht der Platz fuer das Bild.
    pub fn panel_left(&self) -> f32 {
        self.size.0 - (W + MARGIN) * self.panel_scale()
    }

    fn items(&self) -> Vec<Item> {
        let mut v: Vec<Item> = vec![];
        let none = self.doc.is_none();
        let mut add = |r: [f32; 4], hit: Hit, look: Look, text: &str, on: bool, off: bool| {
            v.push(Item { r, hit, look, text: text.into(), on, off: off || none });
        };
        let armed = self.armed.is_some();
        let replace = if armed { tr("Wirklich ersetzen?") } else { tr("Ersetzen") };
        let no_replace = self.saving || !self.can_replace();
        if self.asking {
            let w = (ASK.0 - 2.0 * PAD - 8.0) / 2.0;
            add([PAD, 12.0, ASK.0 - 2.0 * PAD, 30.0], Hit::Inside, Look::Label, tr("Änderungen speichern?"), true, false);
            add([PAD, 52.0, ASK.0 - 2.0 * PAD, 34.0], Hit::CopyLeave, Look::Main, tr("Kopie speichern"), false, self.saving);
            add([PAD, 94.0, ASK.0 - 2.0 * PAD, 34.0], Hit::ReplaceLeave, Look::Button, replace, armed, no_replace);
            add([PAD, 146.0, w, 34.0], Hit::Discard, Look::Button, tr("Verwerfen"), false, self.saving);
            add([PAD + w + 8.0, 146.0, w, 34.0], Hit::Stay, Look::Button, tr("Abbrechen"), false, self.saving);
            return v;
        }
        let e = self.doc.as_ref().map(|d| &d.now);
        // Gleich breite Plaetze in einer Reihe.
        let slot = |i: usize, n: usize| {
            let w = (IN - 4.0 * (n - 1) as f32) / n as f32;
            (PAD + i as f32 * (w + 4.0), w)
        };
        for (i, (t, name)) in [(Tab::Crop, tr("Zuschneiden")), (Tab::Adjust, tr("Anpassen")), (Tab::Pixelate, tr("Verpixeln"))].into_iter().enumerate() {
            let (x, w) = slot(i, 3);
            add([x, 14.0, w, 30.0], Hit::Tab(t), Look::Button, name, self.tab == t, false);
        }
        let lossless = self.format == Format::Png;
        let mut slider = |y: f32, i: usize| {
            let off = i == QUALITY && lossless;
            let t = tr(NAMES[i]);
            add([PAD, y, 84.0, 30.0], Hit::Slider(i), Look::Label, t, false, off);
            add([PAD + 90.0, y, 126.0, 30.0], Hit::Slider(i), Look::Slider, "", false, off);
            add([PAD + 222.0, y + 3.0, 46.0, 24.0], Hit::Value(i), Look::Value, &if off || e.is_none() { "–".into() } else { number(i, self.slider(i)) }, false, off);
        };
        slider(FOOT + 73.0, QUALITY);
        match self.tab {
            Tab::Crop => {
                slider(260.0, ANGLE);
                // Zwei Reihen zu fuenf, das eigene Verhaeltnis belegt den achten und neunten Platz.
                let (x, w) = slot(2, 5);
                let own = e.and_then(|e| e.own);
                let t = own.map_or(tr("Eigenes").to_string(), |(a, b)| ratio_text(a, b));
                add([x, 90.0, 2.0 * w + 4.0, 28.0], Hit::Field(5), Look::Field, &t, own.is_some(), false);
                for n in 0..8 {
                    let at = if n == 7 { 9 } else { n };
                    let (x, w) = slot(at % 5, 5);
                    let r = [x, 58.0 + 32.0 * (at / 5) as f32, w, 28.0];
                    match n {
                        0 => add(r, Hit::Ratio(None), Look::Button, tr("Frei"), e.is_some_and(|e| e.fixed().is_none()), false),
                        7 => add(r, Hit::Swap, Look::Icon, "", false, e.is_none_or(|e| e.fixed().is_none_or(|r| r == 1.0))),
                        n => {
                            let i = n - 1;
                            let t = match i {
                                0 => tr("Original").to_string(),
                                _ => {
                                    let (a, b) = RATIOS[i - 1];
                                    let high = e.is_some_and(|e| e.ratio_of(i) < 1.0);
                                    if high { format!("{b}:{a}") } else { format!("{a}:{b}") }
                                }
                            };
                            add(r, Hit::Ratio(Some(i)), Look::Button, &t, e.is_some_and(|e| e.ratio == Some(i)), false);
                        }
                    }
                }
                let c = e.map(|e| e.crop());
                for (i, (name, v)) in [(tr("Breite"), c.map(|c| c.w())), (tr("Höhe"), c.map(|c| c.h()))].into_iter().enumerate() {
                    let y = 134.0 + 34.0 * i as f32;
                    add([PAD, y, 60.0, 28.0], Hit::Inside, Look::Label, name, false, false);
                    add([PAD + 64.0, y, 96.0, 28.0], Hit::Field(i), Look::Field, &v.map_or(String::new(), |v| format!("{v:.0}")), false, false);
                }
                add([PAD + 165.0, 134.0, 26.0, 62.0], Hit::Lock, Look::Icon, "", e.is_some_and(|e| e.fixed().is_some()), false);
                for i in 0..9u8 {
                    let (x, y) = (i % 3, i / 3);
                    let on = self.anchor == (x as f64 / 2.0, y as f64 / 2.0);
                    add([PAD + 196.0 + 24.0 * x as f32, 130.0 + 23.0 * y as f32, 24.0, 23.0], Hit::Anchor(x, y), Look::Anchor, "", on, false);
                }
                for i in 0..4 {
                    let (x, w) = slot(i, 4);
                    add([x, 214.0, w, 32.0], Hit::Turn(i), Look::Icon, "", false, false);
                }
            }
            Tab::Adjust => (1..=SHARPEN).for_each(|i| slider(56.0 + 31.0 * (i - 1) as f32, i)),
            Tab::Pixelate => {
                slider(118.0, PIXELS);
                add([PAD, 56.0, IN, 24.0], Hit::Inside, Look::Small, tr("Ziehe auf dem Bild einen Bereich auf."), false, false);
                add([PAD, 78.0, IN, 24.0], Hit::Inside, Look::Small, tr("Entf oder Rechtsklick entfernt ihn wieder."), false, false);
                add([PAD, 162.0, IN, 30.0], Hit::Clear, Look::Button, tr("Alle entfernen"), false, e.is_none_or(|e| e.areas.is_empty()));
            }
        }
        for (i, (f, name)) in FORMATS.iter().enumerate() {
            let (x, w) = slot(i, 3);
            add([x, FOOT + 8.0, w, 28.0], Hit::Format(i), Look::Button, name, self.format == *f, false);
        }
        add([PAD, FOOT + 42.0, 64.0, 28.0], Hit::Inside, Look::Label, tr("Bildgröße"), false, false);
        let s = e.map(|e| e.size());
        for (i, v) in [s.map(|s| s.0), s.map(|s| s.1)].into_iter().enumerate() {
            let x = PAD + 66.0 + 82.0 * i as f32;
            add([x, FOOT + 42.0, 54.0, 28.0], Hit::Field(2 + i), Look::Field, &v.map_or(String::new(), |v| v.to_string()), false, false);
        }
        let p = e.map(|e| e.scales().0);
        add([PAD + 212.0, FOOT + 42.0, 56.0, 28.0], Hit::Field(4), Look::Field, &p.map_or(String::new(), |p| format!("{p:.0} %")), false, false);
        add([PAD + 122.0, FOOT + 42.0, 24.0, 28.0], Hit::Chain, Look::Icon, "", e.is_some_and(|e| !e.stretch), false);
        let d = self.doc.as_ref();
        add([PAD, FOOT + 134.0, 36.0, 30.0], Hit::Undo, Look::Icon, "", false, d.is_none_or(|d| d.undo.is_empty() && d.before.is_none()));
        add([PAD + 40.0, FOOT + 134.0, 36.0, 30.0], Hit::Redo, Look::Icon, "", false, d.is_none_or(|d| d.redo.is_empty()));
        add([PAD + 80.0, FOOT + 134.0, 84.0, 30.0], Hit::Hold, Look::Button, tr("Original"), self.hold, false);
        add([PAD + 168.0, FOOT + 134.0, 100.0, 30.0], Hit::Reset, Look::Button, tr("Zurücksetzen"), false, d.is_none_or(|d| d.now == d.start));
        let (x, w) = slot(0, 2);
        add([x, FOOT + 176.0, w, 36.0], Hit::Copy, Look::Main, tr("Kopie speichern"), false, self.saving);
        let (x, w) = slot(1, 2);
        add([x, FOOT + 176.0, w, 36.0], Hit::Replace, Look::Button, replace, armed, no_replace);
        add([PAD, FOOT + 218.0, IN, 32.0], Hit::Clipboard, Look::Button, tr("Ausschnitt kopieren"), false, self.saving);
        v
    }

    /// Was im Bedienfeld unter der Maus liegt, None = daneben.
    pub fn panel_hit(&self, x: i32, y: i32) -> Option<Hit> {
        let (ox, oy, k) = self.panel_origin();
        let (x, y) = ((x as f32 - ox) / k, (y as f32 - oy) / k);
        let (w, h) = if self.asking { ASK } else { (W, H) };
        if x < 0.0 || y < 0.0 || x > w || y > h {
            return None;
        }
        let on = |i: &Item| x >= i.r[0] && y >= i.r[1] && x < i.r[0] + i.r[2] && y < i.r[1] + i.r[3];
        Some(self.items().iter().find(|i| i.hit != Hit::Inside && on(i)).map_or(Hit::Inside, |i| i.hit))
    }

    pub fn panel_down(&mut self, h: Hit, x: i32, double: bool) {
        if self.items().iter().any(|i| i.hit == h && i.off) {
            return;
        }
        if !matches!(h, Hit::Replace | Hit::ReplaceLeave) {
            self.armed = None;
        }
        match h {
            Hit::Inside => {}
            Hit::Slider(i) if double => {
                self.commit();
                self.begin();
                self.set_slider(i, self.rest(i));
                self.commit();
            }
            Hit::Slider(i) => {
                // Auf den Namen geklickt: nur der Doppelklick zaehlt.
                let (ox, _, k) = self.panel_origin();
                if (x as f32 - ox) / k < PAD + 86.0 {
                    return;
                }
                self.commit();
                self.begin();
                self.drag = Drag::Slider(i);
                self.slide_to(i, x);
            }
            Hit::Field(i) => self.field_open(i, x, double),
            Hit::Value(i) => self.field_open(10 + i, x, double),
            _ => {
                self.drag = Drag::Press(h);
                self.hold = h == Hit::Hold;
            }
        }
    }

    pub fn slide_to(&mut self, i: usize, x: i32) {
        let (ox, _, k) = self.panel_origin();
        // Der Griff bleibt innerhalb der Schiene.
        let p = ((x as f32 - ox) / k - PAD - 97.0) / 112.0;
        let mut v = value_at(i, p as f64);
        // Um die Ruhestellung herum rastet der Regler leicht ein.
        if (place_of(i, v) - place_of(i, self.rest(i))).abs() < 0.012 && i != ANGLE {
            v = self.rest(i);
        }
        self.set_slider(i, v);
    }

    pub fn set_slider(&mut self, i: usize, v: f64) {
        let (lo, hi) = range(i);
        if i == QUALITY {
            self.quality[(self.format == Format::WebP) as usize] = v.clamp(lo, hi).round() as u32;
            self.dirty = true;
        } else if let Some(d) = &mut self.doc {
            // Auf Zehntel genau, sonst sammeln sich beim Mausrad Rundungsfehler.
            d.now.sliders[i] = (v.clamp(lo, hi) * 10.0).round() / 10.0 + 0.0;
            self.dirty = true;
        }
    }

    pub fn press(&mut self, h: Hit) {
        if self.items().iter().any(|i| i.hit == h && i.off) || self.doc.is_none() {
            return;
        }
        let anchor = self.anchor;
        match h {
            Hit::Tab(t) => {
                self.field_done();
                self.tab = t;
                self.picked = None;
            }
            Hit::Ratio(r) => self.change(|e| {
                if r != e.ratio {
                    e.swap = false;
                }
                e.set_ratio(r, anchor)
            }),
            Hit::Swap => self.change(|e| e.swap_ratio(anchor)),
            Hit::Lock => self.change(|e| e.hold_ratio()),
            Hit::Chain => self.change(|e| e.toggle_stretch()),
            Hit::Anchor(x, y) => {
                self.anchor = (x as f64 / 2.0, y as f64 / 2.0);
                let a = self.anchor;
                self.change(|e| {
                    // Nur ein echter Zuschnitt wandert mit, sonst aenderte die Auswahl schon das Bild.
                    if e.crop() != e.area().fit(&e.area().all()) {
                        e.want = e.area().align(&e.crop(), a);
                    }
                });
            }
            Hit::Turn(i) => {
                self.change(|e| e.turn([geo::LEFT, geo::RIGHT, geo::MIRROR, geo::UPSIDE][i]));
                self.clamp_pan();
            }
            Hit::Clear => self.change(|e| e.areas.clear()),
            Hit::Format(i) => {
                self.format = FORMATS[i].0;
                self.armed = None;
            }
            Hit::Undo => self.step(true),
            Hit::Redo => self.step(false),
            Hit::Reset => {
                let s = self.doc.as_ref().unwrap().start.clone();
                self.change(|e| *e = s);
            }
            Hit::Copy => self.save(Goal::Copy),
            Hit::Clipboard => self.save(Goal::Clipboard),
            Hit::CopyLeave => {
                self.leave = true;
                self.save(Goal::Copy);
            }
            // Erst der zweite Klick ueberschreibt.
            Hit::Replace | Hit::ReplaceLeave => {
                if self.armed.is_none() {
                    self.armed = Some(Instant::now());
                } else {
                    self.leave = h == Hit::ReplaceLeave;
                    self.save(Goal::Replace);
                }
            }
            Hit::Discard => {
                if let Some(d) = &mut self.doc {
                    d.saved = d.now.clone();
                }
                close(self.hwnd);
            }
            Hit::Stay => {
                self.asking = false;
                self.armed = None;
            }
            _ => {}
        }
        self.dirty = true;
    }

    // ---------- Textfelder ----------

    fn field_text(&self, f: usize) -> String {
        let Some(d) = &self.doc else { return String::new() };
        let (c, s) = (d.now.crop(), d.now.size());
        match f {
            0 => format!("{:.0}", c.w()),
            1 => format!("{:.0}", c.h()),
            2 => s.0.to_string(),
            3 => s.1.to_string(),
            4 => format!("{:.0}", d.now.scales().0),
            5 => d.now.own.map_or(String::new(), |(a, b)| ratio_text(a, b)),
            f => number(f - 10, self.slider(f - 10)).replace('°', ""),
        }
    }

    fn field_open(&mut self, f: usize, x: i32, double: bool) {
        if self.field.as_ref().is_some_and(|e| e.0 == f) {
            let i = if double { None } else { self.caret_at(f, x) };
            if let Some((_, e)) = &mut self.field {
                match i {
                    Some(i) => e.move_to(i, down(VK_SHIFT)),
                    None => e.select_all(),
                }
            }
            return;
        }
        self.field_done();
        let mut e = Edit::new(&self.field_text(f));
        e.select_all();
        self.field = Some((f, e));
    }

    /// Uebernimmt die getippte Zahl. Unlesbares bleibt ohne Wirkung.
    pub fn field_done(&mut self) {
        let Some((f, e)) = self.field.take() else { return };
        self.dirty = true;
        let anchor = self.anchor;
        if f == 5 {
            if let Some((a, b)) = parse_ratio(&e.string()).filter(|_| e.string() != self.field_text(f)) {
                self.change(|e| e.set_own(a, b, anchor));
            }
            return;
        }
        // Prozent gehen auch in den Feldern fuer Breite und Hoehe der Bildgroesse.
        let t = e.string().trim().replace(',', ".").replace('°', "");
        let percent = t.ends_with('%') && matches!(f, 2..=4);
        let t = t.trim_end_matches('%').trim_end();
        let Ok(v) = t.parse::<f64>() else { return };
        if e.string() == self.field_text(f) || !v.is_finite() {
            return;
        }
        match f {
            4 if v > 0.0 => self.change(|e| e.scale(v)),
            2 | 3 if percent && v > 0.0 => self.change(|e| {
                let c = e.crop();
                let side = if f == 3 { c.h() } else { c.w() };
                e.resize(f == 3, (side * v / 100.0).round().clamp(1.0, 1e6) as u32)
            }),
            0 | 1 => self.change(|e| {
                let (c, a) = (e.crop(), e.area());
                let (mut w, mut h) = (c.w(), c.h());
                if f == 0 {
                    w = v.round().clamp(1.0, a.w);
                    h = e.fixed().map_or(h, |r| w / r);
                } else {
                    h = v.round().clamp(1.0, a.h);
                    w = e.fixed().map_or(w, |r| h * r);
                }
                e.want = a.sized(&c, w.max(1.0), h.max(1.0), anchor);
            }),
            2 | 3 if v >= 1.0 => self.change(|e| e.resize(f == 3, v.min(1e6).round() as u32)),
            2..=4 => {}
            f => {
                self.commit();
                self.begin();
                self.set_slider(f - 10, if f - 10 == ANGLE { v } else { v.round() });
                self.commit();
            }
        }
    }

    /// Liefert true, wenn die Taste dem Textfeld gehoert.
    pub fn field_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let Some((f, e)) = &mut self.field else { return false };
        let f = *f;
        match vk {
            VK_RETURN => self.field_done(),
            VK_TAB => {
                self.field_done();
                let first: &[usize] = match self.tab {
                    Tab::Crop => &[5, 0, 1, 10, 2, 3, 4, 20],
                    Tab::Adjust => &[11, 12, 13, 14, 15, 16, 17, 18, 2, 3, 4, 20],
                    Tab::Pixelate => &[19, 2, 3, 4, 20],
                };
                let n = first.len();
                let i = first.iter().position(|x| *x == f).unwrap_or(0);
                let f = first[(i + if shift { n - 1 } else { 1 }) % n];
                self.field_open(f, 0, false);
            }
            VK_LEFT => e.left(shift),
            VK_RIGHT => e.right(shift),
            VK_HOME => e.move_to(0, shift),
            VK_END => e.move_to(usize::MAX, shift),
            VK_BACK => e.delete(true),
            VK_DELETE => e.delete(false),
            VK_A if ctrl => e.select_all(),
            // Speichern und Kopieren uebernehmen das Feld selbst.
            VK_S | VK_C if ctrl => return false,
            VK_UP | VK_DOWN => {
                let step = if f == 10 { 0.1 } else { 1.0 } * if shift { 10.0 } else { 1.0 };
                if let Ok(v) = e.string().trim().replace(',', ".").parse::<f64>() {
                    let v = v + if vk == VK_UP { step } else { -step };
                    *e = Edit::new(&if f == 10 { number(ANGLE, v).replace('°', "") } else { format!("{v:.0}") });
                    e.select_all();
                }
            }
            _ => {}
        }
        true
    }

    pub fn field_char(&mut self, c: u16) {
        // Steuerzeichen kommen schon als Tasten an.
        if let Some((f, e)) = self.field.as_mut().filter(|_| !down(VK_CONTROL)) {
            let more: &[u8] = match f {
                5 => b".,:/x",
                2..=4 => b".,%",
                _ => b"-.,",
            };
            if (b'0' as u16..=b'9' as u16).contains(&c) || more.iter().any(|x| *x as u16 == c) {
                if e.text.len() - e.selection().len() < if *f == 5 { 11 } else { 7 } {
                    e.insert(&[c]);
                }
                self.dirty = true;
            }
        }
    }

    unsafe fn layout(&self, t: &str, w: f32, h: f32, size: f32, mid: bool) -> Result<IDWriteTextLayout> {
        let t: Vec<u16> = t.encode_utf16().collect();
        let l = self.gfx.dwrite.CreateTextLayout(&t, &self.gfx.text, w, h)?;
        l.SetFontSize(size, DWRITE_TEXT_RANGE { startPosition: 0, length: t.len() as u32 })?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        l.SetTextAlignment(if mid { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_LEADING })?;
        Ok(l)
    }

    /// Abstand der Schreibmarke von links, der Text steht mittig im Feld.
    unsafe fn caret_x(&self, l: &IDWriteTextLayout, i: usize) -> Result<f32> {
        let mut n = 0;
        let _ = l.GetClusterMetrics(None, &mut n);
        let mut m = vec![DWRITE_CLUSTER_METRICS::default(); n as usize];
        if n > 0 {
            l.GetClusterMetrics(Some(&mut m), &mut n)?;
        }
        // Im Feld stehen nur einzelne Zeichen, ein Cluster ist also eine Stelle.
        let all: f32 = m.iter().map(|c| c.width).sum();
        Ok((l.GetMaxWidth() - all) / 2.0 + m.iter().take(i).map(|c| c.width).sum::<f32>())
    }

    fn caret_at(&self, f: usize, x: i32) -> Option<usize> {
        let (ox, _, k) = self.panel_origin();
        let hit = if f < 10 { Hit::Field(f) } else { Hit::Value(f - 10) };
        let r = self.items().iter().find(|i| i.hit == hit)?.r;
        let t = self.field.as_ref()?.1.string();
        unsafe {
            let l = self.layout(&t, r[2] * k, r[3] * k, 13.0 * k, true).ok()?;
            let at = x as f32 - ox - r[0] * k;
            let n = t.encode_utf16().count();
            (0..=n).filter_map(|i| Some((i, (self.caret_x(&l, i).ok()? - at).abs()))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|a| a.0)
        }
    }

    // ---------- Zeichnen ----------

    fn hint(&self, h: Hit) -> &'static str {
        match h {
            Hit::Ratio(None) => tr("Seitenverhältnis frei ziehen"),
            Hit::Ratio(Some(0)) => tr("Seitenverhältnis des Originals"),
            Hit::Ratio(_) => tr("Festes Seitenverhältnis"),
            Hit::Swap => tr("Hoch und quer tauschen (X)"),
            Hit::Lock => tr("Seitenverhältnis halten (L), beim Ziehen: Umschalt"),
            Hit::Chain => tr("Seitenverhältnis halten oder Bild strecken"),
            Hit::Field(0 | 1) => tr("Ausschnitt in Pixeln, Eingabetaste übernimmt"),
            Hit::Field(4) => tr("Größe in Prozent des Ausschnitts"),
            Hit::Field(5) => tr("Eigenes Seitenverhältnis, z. B. 21:9"),
            Hit::Field(_) => tr("Größe der gespeicherten Datei in Pixeln"),
            Hit::Anchor(..) => tr("Von diesem Punkt aus wird verkleinert"),
            Hit::Turn(0) => tr("Nach links drehen (Umschalt + R)"),
            Hit::Turn(1) => tr("Nach rechts drehen (R)"),
            Hit::Turn(2) => tr("Waagerecht spiegeln (H)"),
            Hit::Turn(_) => tr("Senkrecht spiegeln (V)"),
            Hit::Slider(_) | Hit::Value(_) => tr("Doppelklick setzt zurück, Mausrad stellt fein ein"),
            Hit::Format(_) => tr("Dateiformat"),
            Hit::Undo => tr("Rückgängig (Strg + Z)"),
            Hit::Redo => tr("Wiederholen (Strg + Y)"),
            Hit::Hold => tr("Gedrückt halten zeigt das Original (Leertaste)"),
            Hit::Reset => tr("Alle Änderungen verwerfen"),
            Hit::Copy => tr("Neue Datei neben dem Original (Strg + S)"),
            Hit::Clipboard => tr("Mit allen Änderungen in die Zwischenablage (Strg + C)"),
            Hit::Replace if self.can_replace() => tr("Überschreibt das Original"),
            Hit::Replace => tr("Ersetzen geht nur im Format des Originals"),
            _ => "",
        }
    }

    pub unsafe fn draw_panel(&self, d: &ID2D1DeviceContext) -> Result<()> {
        let (ox, oy, k) = self.panel_origin();
        let b = &self.gfx.brush;
        let hover = match self.drag {
            Drag::None => self.panel_hit(self.mouse.0, self.mouse.1),
            Drag::Slider(i) => Some(Hit::Slider(i)),
            Drag::Press(h) => Some(h),
            _ => None,
        };
        let px = |r: [f32; 4]| [ox + r[0] * k, oy + r[1] * k, r[2] * k, r[3] * k];
        let fill = |r: [f32; 4], rad: f32, c: D2D1_COLOR_F| {
            b.SetColor(&c);
            let rect = D2D_RECT_F { left: r[0], top: r[1], right: r[0] + r[2], bottom: r[1] + r[3] };
            d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: rad * k, radiusY: rad * k }, b);
        };
        let text = |t: &str, r: [f32; 4], size: f32, mid: bool, a: f32| -> Result<()> {
            let l = self.layout(t, r[2], r[3], size * k, mid)?;
            // Zu lange Texte werden kleiner statt abgeschnitten.
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            if m.width > r[2] - 4.0 * k {
                let s = size * k * ((r[2] - 4.0 * k) / m.width).max(0.5);
                l.SetFontSize(s, DWRITE_TEXT_RANGE { startPosition: 0, length: t.encode_utf16().count() as u32 })?;
            }
            b.SetColor(&rgba(1.0, 1.0, 1.0, a));
            d.DrawTextLayout(Vector2 { x: r[0], y: r[1] }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            Ok(())
        };
        let blue = rgba(0.0, 0.40, 0.75, 1.0);
        if self.asking {
            fill([0.0, 0.0, self.size.0, self.size.1], 0.0, rgba(0.0, 0.0, 0.0, 0.5));
        }
        let (w, h) = if self.asking { ASK } else { (W, H) };
        fill(px([0.0, 0.0, w, h]), 12.0, rgba(0.10, 0.10, 0.11, 0.94));
        if !self.asking {
            fill(px([PAD, FOOT - 6.0, IN, 1.0]), 0.0, rgba(1.0, 1.0, 1.0, 0.12));
            let t = match hover {
                Some(h) => self.hint(h),
                None if self.drag == Drag::None && self.can_nudge() => tr("Pfeiltasten schieben pixelweise, mit Umschalt um 10"),
                None if self.drag == Drag::None && self.tab == Tab::Crop && self.in_crop(self.mouse.0, self.mouse.1) => tr("Mausrad schneidet zu, mit Strg nur Ansicht"),
                None => "",
            };
            let (info, warn) = self.info();
            if !warn {
                text(&info, px([PAD, FOOT + 103.0, IN, 20.0]), 12.5, true, 0.6)?;
            } else {
                let l = self.layout(&info, IN * k, 20.0 * k, 12.5 * k, true)?;
                b.SetColor(&rgba(1.0, 0.72, 0.30, 1.0));
                d.DrawTextLayout(Vector2 { x: ox + PAD * k, y: oy + (FOOT + 103.0) * k }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
            text(t, px([PAD, H - 34.0, IN, 24.0]), 12.0, true, 0.6)?;
        }
        for i in self.items() {
            let r = px(i.r);
            let hot = hover == Some(i.hit) && !i.off;
            let a = if i.off { 0.35 } else { 1.0 };
            let base = match (i.on, hot) {
                (true, _) if matches!(i.hit, Hit::Replace | Hit::ReplaceLeave) => rgba(0.77, 0.17, 0.11, 1.0),
                (true, _) => blue,
                (_, true) => rgba(1.0, 1.0, 1.0, 0.20),
                _ => rgba(1.0, 1.0, 1.0, if i.off { 0.04 } else { 0.08 }),
            };
            match i.look {
                Look::Label => text(&i.text, r, if i.on { 16.0 } else { 13.0 }, i.on, a)?,
                Look::Small => text(&i.text, r, 12.5, i.on, 0.6)?,
                Look::Button => {
                    fill(r, 5.0, base);
                    text(&i.text, r, 13.0, true, a)?;
                }
                Look::Main => {
                    fill(r, 5.0, if i.off { base } else if hot { rgba(0.08, 0.48, 0.85, 1.0) } else { blue });
                    text(&i.text, r, 13.0, true, a)?;
                }
                Look::Icon => {
                    fill(r, 5.0, base);
                    self.draw_icon(d, i.hit, r, k, a)?;
                }
                Look::Anchor => {
                    let (cx, cy, s) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, if i.on { 5.5 } else { 3.5 } * k);
                    fill([cx - s, cy - s, 2.0 * s, 2.0 * s], 2.0, if i.on { rgba(0.30, 0.68, 1.0, a) } else { rgba(1.0, 1.0, 1.0, if hot { 0.8 } else { 0.35 * a }) });
                }
                Look::Field | Look::Value => {
                    let f = match i.hit {
                        Hit::Field(f) => f,
                        Hit::Value(v) => v + 10,
                        _ => 0,
                    };
                    match &self.field {
                        Some((g, e)) if *g == f => {
                            fill([r[0] - 1.5 * k, r[1] - 1.5 * k, r[2] + 3.0 * k, r[3] + 3.0 * k], 6.0, blue);
                            fill(r, 5.0, rgba(0.13, 0.13, 0.14, 1.0));
                            let l = self.layout(&e.string(), r[2], r[3], 13.0 * k, true)?;
                            let (s, n) = (e.selection(), e.caret);
                            if !s.is_empty() {
                                let (x, y) = (self.caret_x(&l, s.start)?, self.caret_x(&l, s.end)?);
                                fill([r[0] + x, r[1] + 5.0 * k, y - x, r[3] - 10.0 * k], 0.0, blue);
                            }
                            b.SetColor(&rgba(1.0, 1.0, 1.0, 1.0));
                            d.DrawTextLayout(Vector2 { x: r[0], y: r[1] }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                            fill([r[0] + self.caret_x(&l, n)?, r[1] + 5.0 * k, 1.2 * k, r[3] - 10.0 * k], 0.0, rgba(1.0, 1.0, 1.0, 1.0));
                        }
                        _ => {
                            if i.look == Look::Field || hot {
                                fill(r, 5.0, if i.on { blue } else { rgba(1.0, 1.0, 1.0, if hot { 0.14 } else { 0.08 * a }) });
                            }
                            text(&i.text, r, 13.0, true, a)?;
                        }
                    }
                }
                Look::Slider => {
                    let Hit::Slider(n) = i.hit else { continue };
                    let (x, w, cy) = (r[0] + 7.0 * k, r[2] - 14.0 * k, r[1] + r[3] / 2.0);
                    fill([x, cy - 1.5 * k, w, 3.0 * k], 1.5, rgba(1.0, 1.0, 1.0, 0.18 * a));
                    if i.off {
                        continue;
                    }
                    let v = self.slider(n);
                    let (p, q) = (place_of(n, v) as f32, place_of(n, if n == PIXELS || n == QUALITY { range(n).0 } else { rest(n) }) as f32);
                    fill([x + w * p.min(q), cy - 1.5 * k, w * (p - q).abs(), 3.0 * k], 1.5, rgba(0.30, 0.68, 1.0, 1.0));
                    let s = if hot { 7.0 } else { 6.0 } * k;
                    fill([x + w * p - s, cy - s, 2.0 * s, 2.0 * s], 8.0, rgba(1.0, 1.0, 1.0, 1.0));
                }
            }
        }
        Ok(())
    }

    /// Symbole aus Linien, damit sie nicht von einer Schriftart abhaengen.
    unsafe fn draw_icon(&self, d: &ID2D1DeviceContext, h: Hit, r: [f32; 4], k: f32, a: f32) -> Result<()> {
        let b = &self.gfx.brush;
        b.SetColor(&rgba(1.0, 1.0, 1.0, a));
        let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        // Punkte auf einem Raster von -8 bis 8, bei Bedarf gespiegelt oder gekippt.
        let (flip, tip) = match h {
            Hit::Turn(0) | Hit::Undo => (true, false),
            Hit::Turn(3) => (false, true),
            _ => (false, false),
        };
        let p = |x: f32, y: f32| {
            let (x, y) = if tip { (y, x) } else { (if flip { -x } else { x }, y) };
            Vector2 { x: cx + x * k, y: cy + y * k }
        };
        let line = |v: &[(f32, f32)], w: f32| {
            for s in v.windows(2) {
                d.DrawLine(p(s[0].0, s[0].1), p(s[1].0, s[1].1), b, w * k, None);
            }
        };
        let arc = |from: f32, to: f32, r: f32, sy: f32, y0: f32| -> Vec<(f32, f32)> {
            (0..=20).map(|i| (from + (to - from) * i as f32 / 20.0).to_radians()).map(|t| (r * t.cos(), y0 + sy * r * t.sin())).collect()
        };
        match h {
            Hit::Turn(0 | 1) => {
                line(&arc(-250.0, -15.0, 6.5, 1.0, 0.5), 1.5);
                line(&[(6.6, -6.5), (6.6, -1.2), (1.3, -1.2)], 1.5);
            }
            Hit::Undo | Hit::Redo => {
                line(&[(6.5, -2.0), (-2.5, -2.0), (-5.0, -1.0), (-6.5, 1.5), (-5.0, 4.0), (-2.5, 5.0), (2.5, 5.0)], 1.5);
                line(&[(3.0, -5.5), (6.5, -2.0), (3.0, 1.5)], 1.5);
            }
            Hit::Turn(_) => {
                line(&[(0.0, -7.5), (0.0, 7.5)], 1.0);
                line(&[(-2.5, -5.5), (-2.5, 5.5), (-8.0, 5.5), (-2.5, -5.5)], 1.4);
                line(&[(2.5, -5.5), (2.5, 5.5), (8.0, 5.5), (2.5, -5.5)], 1.4);
                line(&[(3.6, 1.0), (3.6, 4.6), (5.4, 4.6), (3.6, 1.0)], 1.8);
            }
            Hit::Lock | Hit::Chain => {
                let shut = self.doc.as_ref().is_some_and(|d| if h == Hit::Lock { d.now.fixed().is_some() } else { !d.now.stretch });
                // Offen steht der Buegel hoeher und hat rechts eine Luecke.
                let (top, end) = if shut { (-3.0, 0.0) } else { (-5.5, -4.0) };
                let mut v = vec![(-3.0, 0.0), (-3.0, top)];
                v.extend(arc(-180.0, 0.0, 3.0, 1.0, top));
                v.push((3.0, end));
                line(&v, 1.4);
                let (a, c) = (p(-5.0, 0.0), p(5.0, 7.0));
                let rect = D2D_RECT_F { left: a.x, top: a.y, right: c.x, bottom: c.y };
                d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 1.5 * k, radiusY: 1.5 * k }, b);
            }
            Hit::Swap => {
                line(&[(-7.5, -1.5), (-7.5, 6.5), (4.0, 6.5), (4.0, -1.5), (-7.5, -1.5)], 1.3);
                line(&[(-3.5, -4.0), (-3.5, -7.0), (7.5, -7.0), (7.5, 3.5), (6.5, 3.5)], 1.3);
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eigene_verhaeltnisse_lesen() {
        assert_eq!(parse_ratio("21:9"), Some((21.0, 9.0)));
        assert_eq!(parse_ratio(" 2,35 "), Some((2.35, 1.0)));
        assert_eq!(parse_ratio("9x16"), Some((9.0, 16.0)));
        for t in ["", ":", "21:", "0:9", "abc", "1:900"] {
            assert_eq!(parse_ratio(t), None, "{t}");
        }
    }

    #[test]
    fn regler_hin_und_zurueck() {
        for i in 0..SLIDERS {
            let (lo, hi) = range(i);
            assert_eq!((value_at(i, 0.0), value_at(i, 1.0)), (lo, hi));
            for v in [lo, rest(i), hi, lo + (hi - lo) * 0.3] {
                assert!((value_at(i, place_of(i, v)) - v).abs() < 0.11, "{i} {v}");
            }
        }
        assert!(NAMES.iter().all(|n| n == &"Kontrast" || n == &tr(n) || !lang::german()));
    }
}
