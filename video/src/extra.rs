//! Bildausschnitt und Export-Optionen: Lage, Maus und Zeichnen.
use super::draw::{inside, rect, Box4, Side};
use super::*;
use crate::edit::{drag_box, ratio_box, turn_box, Rect4, WHOLE};
use crate::gfx::rgba;
use windows::Win32::Graphics::Direct2D::*;

/// Seitenverhaeltnisse zur Auswahl. 0 = frei, negativ = wie das Original.
pub const RATIOS: [(&str, f64); 7] = [("Frei", 0.0), ("Original", -1.0), ("1:1", 1.0), ("4:5", 0.8), ("4:3", 4.0 / 3.0), ("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0)];

/// Solange der Ausschnitt gewaehlt wird.
pub struct Cropping {
    pub before: State,
    pub ratio: usize,
}

/// Eine Wahl in den Export-Optionen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    Sound(bool),
    Limit(u32),
    /// Zielgroesse selbst eintippen.
    Custom,
    Side(u32),
    Fps(u32),
    Copy,
    /// 1 GIF, 2 WebP, 3 PNG
    Anim(u32),
    Split(bool),
    Mute(bool),
    Boost(i32),
    /// Zeigt nur die Lautstaerke, ein Klick setzt sie zurueck.
    Level,
    FadeIn(u32),
    FadeOut(u32),
    Track(Option<usize>),
}

pub fn switch_track(p: &Player, n: usize) -> windows::core::Result<()> {
    p.v.pick_track(n).inspect_err(|e| log(|| format!("Tonspur: {e}")))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Panel {
    Export,
    Sound,
}

const LIMITS: [u32; 4] = [0, 10, 25, 50];
const PANEL: f32 = 470.0;
const LINE: f32 = 36.0;
/// Beschriftung der Zeilen.
const NAMES: f32 = 104.0;

fn even(v: f64, max: f64) -> f64 {
    ((v / 2.0).round() * 2.0).min(max)
}

impl App {
    // ---------- Bildausschnitt ----------

    /// Groesse des gedrehten ersten Clips. An ihm richtet sich das Ergebnis aus.
    pub fn canvas(&self) -> (f64, f64) {
        let Some(i) = self.edit.now.clips.first().map(|c| &self.srcs[c.src].info) else { return (16.0, 9.0) };
        let (w, h) = (i.w as f64, i.h as f64);
        if self.edit.now.rot % 180 == 0 { (w, h) } else { (h, w) }
    }

    /// Ausschnitt so herum, wie er gerade zu sehen ist, in Anteilen.
    pub fn crop_seen(&self) -> Rect4 {
        self.edit.now.crop.map_or(WHOLE, |c| turn_box(c, self.edit.now.rot))
    }

    fn crop_px(&self) -> Rect4 {
        let ((w, h), c) = (self.canvas(), self.crop_seen());
        [c[0] * w, c[1] * h, c[2] * w, c[3] * h]
    }

    fn set_crop(&mut self, [l, t, r, b]: Rect4) {
        let (w, h) = self.canvas();
        let c = [even(l, w), even(t, h), even(r, w), even(b, h)];
        let all = c[0] <= 0.0 && c[1] <= 0.0 && c[2] >= w && c[3] >= h;
        self.edit.now.crop = (!all).then(|| turn_box([c[0] / w, c[1] / h, c[2] / w, c[3] / h], 360 - self.edit.now.rot));
        self.dirty = true;
    }

    fn ratio(&self) -> Option<f64> {
        let (w, h) = self.canvas();
        match RATIOS[self.crop.as_ref()?.ratio].1 {
            0.0 => None,
            q if q < 0.0 => Some(w / h),
            q => Some(q),
        }
    }

    /// Flaeche des ganzen Bildes und des Ausschnitts im Fenster.
    pub fn stage(&self) -> (Box4, Box4) {
        let k = self.dpi;
        let (w, h) = self.canvas();
        let c = if self.crop.is_some() { WHOLE } else { self.crop_seen() };
        let m = if self.crop.is_some() { 20.0 * k } else { 0.0 };
        let room = (m, m, self.size.0 - m, self.panel_y() - 8.0 * k - m);
        let (cw, ch) = ((c[2] - c[0]) * w, (c[3] - c[1]) * h);
        let v = draw::fitted(cw as f32, ch as f32, room);
        let z = (v.2 - v.0) / cw as f32;
        let (x, y) = (v.0 - (c[0] * w) as f32 * z, v.1 - (c[1] * h) as f32 * z);
        ((x, y, x + w as f32 * z, y + h as f32 * z), v)
    }

    fn crop_box(&self) -> Box4 {
        let (all, _) = self.stage();
        let c = self.crop_seen().map(|v| v as f32);
        let (w, h) = (all.2 - all.0, all.3 - all.1);
        (all.0 + c[0] * w, all.1 + c[1] * h, all.0 + c[2] * w, all.1 + c[3] * h)
    }

    pub fn start_crop(&mut self) {
        self.panel = None;
        self.crop = Some(Cropping { before: self.edit.now.clone(), ratio: 0 });
        self.dirty = true;
    }

    pub fn end_crop(&mut self, keep: bool) {
        let Some(c) = self.crop.take() else { return };
        if keep {
            self.edit.keep(c.before);
        } else {
            self.edit.now = c.before;
        }
        self.dirty = true;
    }

    pub fn set_ratio(&mut self, i: usize) {
        if let Some(c) = &mut self.crop {
            c.ratio = i;
        }
        if let Some(q) = self.ratio() {
            self.set_crop(ratio_box(self.crop_px(), q, self.canvas()));
        }
        self.dirty = true;
    }

    pub fn reset_crop(&mut self) {
        self.edit.now.crop = None;
        if let Some(c) = &mut self.crop {
            c.ratio = 0;
        }
        self.dirty = true;
    }

    /// Kante, Ecke oder Flaeche (0, 0) des Ausschnitts unter der Maus.
    pub fn crop_at(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        self.crop.as_ref()?;
        let (b, (x, y)) = (self.crop_box(), (x as f32, y as f32));
        let reach = 12.0 * self.dpi;
        // In sehr kleinen Ausschnitten bleibt die Mitte zum Verschieben frei.
        let (ix, iy) = (reach.min((b.2 - b.0) / 4.0), reach.min((b.3 - b.1) / 4.0));
        if x < b.0 - reach || x > b.2 + reach || y < b.1 - reach || y > b.3 + reach || y >= self.panel_y() {
            return None;
        }
        let side = |v: f32, lo: f32, hi: f32, inner: f32| if v < lo + inner { -1 } else if v > hi - inner { 1 } else { 0 };
        Some((side(x, b.0, b.2, ix), side(y, b.1, b.3, iy)))
    }

    pub fn grab_crop(&mut self, side: (i32, i32), x: i32, y: i32) -> Drag {
        self.held = self.crop_px();
        Drag::Crop(side.0, side.1, x, y)
    }

    pub fn pull_crop(&mut self, side: (i32, i32), dx: i32, dy: i32) {
        let (all, _) = self.stage();
        let (w, h) = self.canvas();
        let z = w / (all.2 - all.0).max(1.0) as f64;
        self.set_crop(drag_box(self.held, side, (dx as f64 * z, dy as f64 * z), self.ratio(), (w, h)));
    }

    /// Welcher Teil dieses Videos im Ausschnitt liegt, so gedreht wie zu sehen. Kleinere Clips haben einen Rand.
    pub fn part_of(&self, src: usize) -> Rect4 {
        let (w, h) = self.canvas();
        let i = &self.srcs[src].info;
        let (sw, sh) = if self.edit.now.rot % 180 == 0 { (i.w as f64, i.h as f64) } else { (i.h as f64, i.w as f64) };
        let z = (w / sw).min(h / sh);
        let (pw, ph) = (sw * z, sh * z);
        let (x, y) = ((w - pw) / 2.0, (h - ph) / 2.0);
        let c = self.crop_px();
        [((c[0] - x) / pw).clamp(0.0, 1.0), ((c[1] - y) / ph).clamp(0.0, 1.0), ((c[2] - x) / pw).clamp(0.0, 1.0), ((c[3] - y) / ph).clamp(0.0, 1.0)]
    }

    pub unsafe fn draw_crop(&self, d: &ID2D1DeviceContext) {
        let k = self.dpi;
        let ((l, t, r, b), c) = (self.stage().0, self.crop_box());
        let br = &self.gfx.brush;
        br.SetColor(&rgba(0.0, 0.0, 0.0, 0.62));
        for q in [(l, t, r, c.1), (l, c.3, r, b), (l, c.1, c.0, c.3), (c.2, c.1, r, c.3)] {
            d.FillRectangle(&rect(q), br);
        }
        let v = |x: f32, y: f32| windows_numerics::Vector2 { x, y };
        if matches!(self.drag, Drag::Crop(..)) {
            br.SetColor(&rgba(1.0, 1.0, 1.0, 0.35));
            for i in 1..3 {
                let (x, y) = (c.0 + (c.2 - c.0) * i as f32 / 3.0, c.1 + (c.3 - c.1) * i as f32 / 3.0);
                d.DrawLine(v(x, c.1), v(x, c.3), br, k, None);
                d.DrawLine(v(c.0, y), v(c.2, y), br, k, None);
            }
        }
        br.SetColor(&rgba(1.0, 1.0, 1.0, 0.9));
        d.DrawRectangle(&rect(c), br, 1.5 * k, None);
        // Griffe an Ecken und Kanten
        let n = (16.0 * k).min((c.2 - c.0) / 4.0).min((c.3 - c.1) / 4.0);
        let w = 4.0 * k;
        for (x, sx) in [(c.0, 1.0), (c.2, -1.0)] {
            for (y, sy) in [(c.1, 1.0), (c.3, -1.0)] {
                d.DrawLine(v(x - sx * w / 2.0, y), v(x + sx * n, y), br, w, None);
                d.DrawLine(v(x, y - sy * w / 2.0), v(x, y + sy * n), br, w, None);
            }
        }
        let (mx, my) = ((c.0 + c.2) / 2.0, (c.1 + c.3) / 2.0);
        for (a, e) in [(v(mx - n / 2.0, c.1), v(mx + n / 2.0, c.1)), (v(mx - n / 2.0, c.3), v(mx + n / 2.0, c.3)), (v(c.0, my - n / 2.0), v(c.0, my + n / 2.0)), (v(c.2, my - n / 2.0), v(c.2, my + n / 2.0))] {
            d.DrawLine(a, e, br, w, None);
        }
        let p = self.crop_px();
        self.label(d, &format!("{} × {}", (p[2] - p[0]).round(), (p[3] - p[1]).round()), (l + r) / 2.0, t + 20.0 * k, 13.0);
    }

    // ---------- Export-Optionen ----------

    fn first_info(&self) -> Option<&cut::Info> {
        self.edit.now.clips.first().map(|c| &self.srcs[c.src].info)
    }

    /// Ist diese Wahl gerade sinnvoll?
    fn can_pick(&self, p: Pick) -> bool {
        let c = self.crop_px();
        let small = (c[2] - c[0]).min(c[3] - c[1]);
        let fps = self.first_info().map_or(0.0, |i| i.fps);
        match p {
            Pick::Side(n) => !self.opts.sound && (n == 0 || (n as f64) < small),
            Pick::Fps(n) => !self.opts.sound && (n == 0 || (n as f64) < fps - 0.5),
            Pick::Boost(_) | Pick::Level | Pick::FadeIn(_) | Pick::FadeOut(_) | Pick::Track(_) => !self.edit.now.mute,
            Pick::Limit(_) | Pick::Custom => !self.opts.sound,
            _ => true,
        }
    }

    fn picked(&self, p: Pick) -> bool {
        let (o, now) = (&self.opts, &self.edit.now);
        match p {
            Pick::Sound(s) => o.sound == s && o.anim == 0,
            Pick::Anim(n) => o.anim == n,
            Pick::Split(s) => o.split == s,
            Pick::Mute(m) => now.mute == m,
            Pick::Boost(_) => false,
            Pick::Level => now.boost != 0,
            Pick::FadeIn(n) => now.fade.0 == n,
            Pick::FadeOut(n) => now.fade.1 == n,
            Pick::Track(t) => now.track == t,
            Pick::Limit(n) => o.limit == n && self.typing.is_none(),
            Pick::Custom => self.typing.is_some() || !LIMITS.contains(&o.limit),
            Pick::Side(n) => o.side == n,
            Pick::Fps(n) => o.fps == n,
            Pick::Copy => false,
        }
    }

    fn name_of(&self, p: Pick) -> String {
        match p {
            Pick::Sound(false) => tr("Video").into(),
            Pick::Sound(true) => tr("Nur Ton").into(),
            Pick::Limit(0) => tr("Egal").into(),
            Pick::Limit(n) => format!("{n} MB"),
            Pick::Custom => match &self.typing {
                Some(t) => format!("{t}| MB"),
                None if self.picked(p) => format!("{} MB", self.opts.limit),
                None => tr("Andere …").into(),
            },
            Pick::Side(0) | Pick::Fps(0) => tr("Original").into(),
            Pick::Side(n) => format!("{n}p"),
            Pick::Fps(n) => n.to_string(),
            Pick::Copy => tr("Kopieren").into(),
            Pick::Anim(n) => ["GIF", "WebP", "APNG"][n as usize - 1].into(),
            Pick::Split(false) => tr("Zusammen").into(),
            Pick::Split(true) => tr("Einzelne Dateien").into(),
            Pick::Mute(false) => tr("An").into(),
            Pick::Mute(true) | Pick::FadeIn(0) | Pick::FadeOut(0) => tr("Aus").into(),
            Pick::Boost(n) => if n < 0 { "−" } else { "+" }.into(),
            Pick::Level => format!("{} %", 100 + self.edit.now.boost),
            Pick::FadeIn(n) | Pick::FadeOut(n) => format!("{n} s"),
            Pick::Track(None) => tr("Alle").into(),
            Pick::Track(Some(i)) => self.first_info().and_then(|f| f.tracks.get(i)).cloned().unwrap_or_default(),
        }
    }

    fn rows(&self) -> Vec<(&'static str, Vec<Pick>)> {
        let mut v = vec![];
        if self.panel == Some(Panel::Sound) {
            v.push((tr("Ton"), vec![Pick::Mute(false), Pick::Mute(true)]));
            v.push((tr("Lautstärke"), vec![Pick::Boost(-10), Pick::Level, Pick::Boost(10)]));
            v.push((tr("Einblenden"), [0, 1, 2, 4].map(Pick::FadeIn).to_vec()));
            v.push((tr("Ausblenden"), [0, 1, 2, 4].map(Pick::FadeOut).to_vec()));
            let n = self.first_info().map_or(0, |i| i.tracks.len());
            if n > 1 {
                v.push((tr("Tonspur"), std::iter::once(None).chain((0..n).map(Some)).map(Pick::Track).collect()));
            }
            return v;
        }
        v.push((tr("Inhalt"), vec![Pick::Sound(false), Pick::Sound(true), Pick::Anim(1), Pick::Anim(2), Pick::Anim(3)]));
        if self.edit.now.clips.len() > 1 {
            v.push((tr("Stücke"), vec![Pick::Split(false), Pick::Split(true)]));
        }
        v.push((tr("Höchstens"), LIMITS.iter().map(|&n| Pick::Limit(n)).chain([Pick::Custom]).collect()));
        v.push((tr("Auflösung"), [0, 1440, 1080, 720, 480, 360].map(Pick::Side).to_vec()));
        v.push((tr("Bilder/s"), [0, 60, 30, 15, 10].map(Pick::Fps).to_vec()));
        v
    }

    /// Lage des Feldes, der Zeilennamen und aller Knoepfe. Lange Zeilen brechen um.
    fn panel_layout(&self) -> (Box4, Vec<(&'static str, f32)>, Vec<(Pick, Box4)>) {
        let k = self.dpi;
        let export = self.panel != Some(Panel::Sound);
        let (mut names, mut v, mut line) = (vec![], vec![], 0);
        let mut wide = 0f32;
        for (name, row) in self.rows() {
            names.push((name, (12.0 + (line as f32 + 0.5) * LINE) * k));
            let mut x = NAMES * k;
            for p in row {
                let w = self.width(&self.name_of(p), 14.0) + 20.0 * k;
                if x + w > (PANEL - 12.0) * k && x > NAMES * k {
                    (x, line) = (NAMES * k, line + 1);
                }
                let y = (12.0 + line as f32 * LINE) * k;
                v.push((p, (x, y + 4.0 * k, x + w, y + (LINE - 4.0) * k)));
                x += w + 2.0 * k;
                wide = wide.max(x);
            }
            line += 1;
        }
        let (w, h) = if export { (PANEL * k, line as f32 * LINE * k + 72.0 * k) } else { (wide.max(330.0 * k) + 14.0 * k, line as f32 * LINE * k + 52.0 * k) };
        if export {
            let c = self.width(&self.name_of(Pick::Copy), 14.0) + 28.0 * k;
            v.push((Pick::Copy, (w - 14.0 * k - c, h - 44.0 * k, w - 14.0 * k, h - 14.0 * k)));
        }
        let b = self.size.1 - 48.0 * k;
        let right = self.size.0 - draw::SIDE * k;
        let l = if export { right - w } else { (self.ctl_box(Btn::Sound).map_or(right, |c| (c.0 + c.2) / 2.0) - w / 2.0).clamp(draw::SIDE * k, (right - w).max(draw::SIDE * k)) };
        let t = b - h;
        for n in &mut names {
            n.1 += t;
        }
        for (_, r) in &mut v {
            *r = (r.0 + l, r.1 + t, r.2 + l, r.3 + t);
        }
        ((l, t, l + w, b), names, v)
    }

    fn panel_box(&self) -> Box4 {
        self.panel_layout().0
    }

    fn picks(&self) -> Vec<(Pick, Box4)> {
        self.panel_layout().2
    }

    pub fn pick_at(&self, x: i32, y: i32) -> Option<Pick> {
        self.picks().into_iter().find(|p| inside(p.1, x, y)).map(|p| p.0)
    }

    pub fn on_panel(&self, x: i32, y: i32) -> bool {
        self.panel.is_some() && inside(self.panel_box(), x, y)
    }

    pub fn pick(&mut self, p: Pick) {
        self.dirty = true;
        if !self.can_pick(p) {
            return;
        }
        self.typing = None;
        match p {
            Pick::Sound(s) => {
                self.opts.sound = s;
                self.set_anim(0);
            }
            Pick::Anim(n) => {
                self.opts.sound = false;
                self.set_anim(n);
            }
            Pick::Split(s) => self.opts.split = s,
            Pick::Mute(m) => self.sound(|s| s.mute = m),
            Pick::Boost(d) => self.sound(|s| s.boost = (s.boost + d).clamp(-100, 200)),
            Pick::Level => self.sound(|s| s.boost = 0),
            Pick::FadeIn(n) => self.sound(|s| s.fade.0 = n),
            Pick::FadeOut(n) => self.sound(|s| s.fade.1 = n),
            Pick::Track(t) => {
                self.sound(|s| s.track = t);
                for p in &self.players {
                    self.pick_track(p);
                }
            }
            Pick::Limit(n) => self.opts.limit = n,
            Pick::Custom => self.typing = Some(String::new()),
            Pick::Side(n) => self.opts.side = n,
            Pick::Fps(n) => self.opts.fps = n,
            Pick::Copy => {
                self.panel = None;
                self.make_plan(true);
            }
        }
    }

    /// Bewegte Bilder werden in voller Groesse riesig. Deshalb kleiner anfangen, aendern laesst es sich daneben.
    fn set_anim(&mut self, n: u32) {
        const SMALL: (u32, u32) = (480, 15);
        let was = std::mem::replace(&mut self.opts.anim, n);
        let now = (self.opts.side, self.opts.fps);
        if was == 0 && n > 0 && now == (0, 0) {
            (self.opts.side, self.opts.fps) = SMALL;
        } else if was > 0 && n == 0 && now == SMALL {
            (self.opts.side, self.opts.fps) = (0, 0);
        }
    }

    pub fn sound(&mut self, f: impl FnOnce(&mut State)) {
        self.edit.change(f);
        self.apply_audio();
        self.dirty = true;
    }

    pub fn pick_track(&self, p: &Player) {
        if self.srcs[p.src].info.tracks.len() > 1 && p.v.ready {
            self.track_fail.set(switch_track(p, self.edit.now.track.unwrap_or(0)).is_err());
        }
    }

    /// Tasten, solange die Optionen offen sind. true: verbraucht.
    pub fn panel_key(&mut self, k: VIRTUAL_KEY) -> bool {
        let Some(t) = &mut self.typing else {
            if k == VK_ESCAPE {
                (self.panel, self.dirty) = (None, true);
                return true;
            }
            return false;
        };
        self.dirty = true;
        match k.0 {
            c @ (0x30..=0x39 | 0x60..=0x69) => {
                if t.len() < 5 {
                    t.push((b'0' + (c & 0xf) as u8) as char);
                }
            }
            c if c == VK_BACK.0 => {
                t.pop();
            }
            _ => {
                self.typing = None;
                return true;
            }
        }
        if let Ok(n) = t.parse() {
            self.opts.limit = n;
        }
        true
    }

    /// Kurzfassung der Wuensche fuer den Knopf.
    pub fn wishes(&self) -> Option<String> {
        let o = &self.opts;
        if o.sound {
            return Some(tr("Ton").into());
        }
        let mut v: Vec<String> = vec![];
        if o.anim > 0 {
            v.push(self.name_of(Pick::Anim(o.anim)));
        }
        if o.split && self.edit.now.clips.len() > 1 {
            v.push(format!("{} {}", self.edit.now.clips.len(), tr("Dateien")));
        }
        if o.limit > 0 {
            v.push(format!("{} MB", o.limit));
        }
        if o.anim == 0 && o.side > 0 && self.can_pick(Pick::Side(o.side)) {
            v.push(format!("{}p", o.side));
        }
        if o.anim == 0 && o.fps > 0 && self.can_pick(Pick::Fps(o.fps)) {
            v.push(format!("{} {}", o.fps, tr("Bilder/s")));
        }
        (!v.is_empty()).then(|| v.join(", "))
    }

    fn outlook(&self) -> &'static str {
        let (o, s) = (&self.opts, &self.edit.now);
        let loud = s.boost != 0 || s.fade != (0, 0);
        if self.panel == Some(Panel::Sound) {
            return if self.first_info().is_some_and(|i| i.tracks.is_empty()) {
                tr("Das Video hat keinen Ton.")
            } else if !s.mute && s.track.is_some_and(|t| t > 0) && self.track_fail.get() {
                tr("Die Vorschau spielt weiter die erste Tonspur.")
            } else if loud && !s.mute {
                tr("Nur der Ton wird dafür neu kodiert.")
            } else {
                tr("Der Ton wird verlustfrei kopiert.")
            };
        }
        if o.anim > 0 {
            if s.total() > 30.0 { tr("Ohne Ton. Lange Stücke werden sehr groß.") } else { tr("Ohne Ton, läuft in Dauerschleife.") }
        } else if o.sound && loud {
            tr("Der Ton wird neu kodiert.")
        } else if o.sound {
            tr("Der Ton wird verlustfrei kopiert.")
        } else if self.edit.now.crop.is_some() || self.can_pick(Pick::Side(o.side)) && o.side > 0 || self.can_pick(Pick::Fps(o.fps)) && o.fps > 0 {
            tr("Das Video wird neu kodiert.")
        } else if o.limit > 0 {
            tr("Neu kodiert, falls es nicht schon passt.")
        } else {
            tr("Verlustfrei, wenn die Schnitte passen.")
        }
    }

    pub unsafe fn draw_panel(&self, d: &ID2D1DeviceContext) {
        let k = self.dpi;
        let (b, names, _) = self.panel_layout();
        self.round(d, b, 10.0 * k, rgba(0.13, 0.13, 0.13, 0.98));
        for (name, y) in names {
            self.text(d, name, b.0 + 18.0 * k, y, 13.0, rgba(1.0, 1.0, 1.0, 0.55), Side::Left);
        }
        for (p, r) in self.picks() {
            let (on, can) = (self.picked(p), self.can_pick(p));
            let hot = can && self.drag == Drag::None && inside(r, self.mouse.0, self.mouse.1);
            let copy = matches!(p, Pick::Copy | Pick::Boost(_));
            if on && can || hot || copy {
                self.round(d, r, 7.0 * k, rgba(1.0, 1.0, 1.0, if on && can { 0.26 } else if hot { 0.2 } else { 0.12 }));
            }
            let c = rgba(1.0, 1.0, 1.0, if !can { 0.25 } else if on || copy { 1.0 } else { 0.75 });
            self.text(d, &self.name_of(p), (r.0 + r.2) / 2.0, (r.1 + r.3) / 2.0, 14.0, c, Side::Center);
        }
        self.text(d, self.outlook(), b.0 + 18.0 * k, b.3 - if self.panel == Some(Panel::Sound) { 22.0 } else { 29.0 } * k, 12.5, rgba(1.0, 1.0, 1.0, 0.55), Side::Left);
        if self.drag == Drag::None && self.pick_at(self.mouse.0, self.mouse.1) == Some(Pick::Copy) {
            self.label(d, &format!("{}   {}", tr("Ergebnis als Datei in die Zwischenablage"), tr("Strg+C")), b.2 - 60.0 * k, b.3 - 62.0 * k, 13.0);
        }
    }
}
