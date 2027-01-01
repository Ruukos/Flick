//! Zeichnet Vorschau, Zeitleiste, Knoepfe und Auswahl.
use super::*;
use crate::gfx::rgba;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::DXGI_PRESENT;
use windows_numerics::{Matrix3x2, Vector2};

/// Kleinstes Fenster.
pub const MIN: (f32, f32) = (850.0, 420.0);
/// Rand der Zeitleiste, Abstand der Stuecke, Greifbereich an den Kanten.
pub const SIDE: f32 = 16.0;
pub const GAP: f32 = 3.0;
pub const GRIP: f32 = 8.0;
/// Hoehe von Zeitskala, Stuecken und Knopfzeile.
const RULER: f32 = 22.0;
const CLIPS: f32 = 48.0;
const ROW: f32 = 50.0;
pub const BTN_W: f32 = 42.0;
pub const BTN_H: f32 = 30.0;
pub const BTN_M: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn {
    Play,
    Split,
    Remove,
    Rotate,
    Sound,
    Photo,
    Append,
    Export,
    Crop,
    /// Export-Optionen aufklappen.
    More,
    Ratio(usize),
    CropReset,
    CropDone,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Left,
    Center,
}

pub type Box4 = (f32, f32, f32, f32);

pub fn inside(b: Box4, x: i32, y: i32) -> bool {
    (b.0..b.2).contains(&(x as f32)) && (b.1..b.3).contains(&(y as f32))
}

pub fn rect(b: Box4) -> D2D_RECT_F {
    D2D_RECT_F { left: b.0, top: b.1, right: b.2, bottom: b.3 }
}

/// Bildflaeche, die bei diesem Seitenverhaeltnis in den Platz passt.
pub fn fitted(w: f32, h: f32, room: Box4) -> Box4 {
    let k = ((room.2 - room.0) / w).min((room.3 - room.1) / h).max(0.0);
    let (cx, cy) = ((room.0 + room.2) / 2.0, (room.1 + room.3) / 2.0);
    (cx - w * k / 2.0, cy - h * k / 2.0, cx + w * k / 2.0, cy + h * k / 2.0)
}

impl App {
    pub fn panel_y(&self) -> f32 {
        self.size.1 - (RULER + CLIPS + ROW) * self.dpi
    }

    pub fn clips_y(&self) -> (f32, f32) {
        let t = self.panel_y() + RULER * self.dpi;
        (t, t + CLIPS * self.dpi)
    }

    // ---------- Text ----------

    fn layout(&self, t: &str, width: f32, px: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        let u: Vec<u16> = t.encode_utf16().collect();
        unsafe {
            let l = self.gfx.dwrite.CreateTextLayout(&u, &self.gfx.text, width, 2000.0)?;
            l.SetFontSize(px * self.dpi, DWRITE_TEXT_RANGE { startPosition: 0, length: u.len() as u32 })?;
            l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok((l, m.widthIncludingTrailingWhitespace, m.height))
        }
    }

    pub fn width(&self, t: &str, px: f32) -> f32 {
        self.layout(t, 4000.0, px).map_or(0.0, |x| x.1)
    }

    /// Einzeiliger Text, senkrecht mittig auf cy. Liefert die Breite.
    pub unsafe fn text(&self, d: &ID2D1DeviceContext, t: &str, x: f32, cy: f32, px: f32, c: D2D1_COLOR_F, side: Side) -> f32 {
        let Ok((l, w, h)) = self.layout(t, 4000.0, px) else { return 0.0 };
        self.gfx.brush.SetColor(&c);
        let x = if side == Side::Center { x - w / 2.0 } else { x };
        d.DrawTextLayout(Vector2 { x: x.round(), y: (cy - h / 2.0).round() }, &l, &self.gfx.brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        w
    }

    pub unsafe fn round(&self, d: &ID2D1DeviceContext, b: Box4, r: f32, c: D2D1_COLOR_F) {
        self.gfx.brush.SetColor(&c);
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(b), radiusX: r, radiusY: r }, &self.gfx.brush);
    }

    /// Schild mit der Mitte bei x, y. Bleibt immer ganz im Fenster. Liefert seine Lage.
    pub unsafe fn label(&self, d: &ID2D1DeviceContext, t: &str, x: f32, y: f32, px: f32) -> Box4 {
        let b = self.label_box(t, x, y, px);
        let k = self.dpi;
        self.round(d, b, 7.0 * k, rgba(0.08, 0.08, 0.08, 0.9));
        let lines: Vec<&str> = t.lines().collect();
        let h = (b.3 - b.1 - 10.0 * k) / lines.len().max(1) as f32;
        for (i, s) in lines.iter().enumerate() {
            let c = rgba(1.0, 1.0, 1.0, if i == 0 { 1.0 } else { 0.65 });
            self.text(d, s, (b.0 + b.2) / 2.0, b.1 + 5.0 * k + h * (i as f32 + 0.5), px, c, Side::Center);
        }
        b
    }

    fn label_box(&self, t: &str, x: f32, y: f32, px: f32) -> Box4 {
        let k = self.dpi;
        let w = t.lines().map(|s| self.width(s, px)).fold(0.0, f32::max) / 2.0 + 11.0 * k;
        let h = t.lines().count().max(1) as f32 * px * 1.4 * k / 2.0 + 5.0 * k;
        let x = x.min(self.size.0 - w - 6.0 * k).max(w + 6.0 * k);
        (x - w, y - h, x + w, y + h)
    }

    // ---------- Knopfzeile ----------

    fn caption(&self, b: Btn) -> String {
        match b {
            Btn::Play => String::new(),
            Btn::Split => tr("Teilen").into(),
            Btn::Remove => tr("Entfernen").into(),
            Btn::Rotate => tr("Drehen").into(),
            Btn::Sound => if self.edit.now.mute { tr("Ohne Ton") } else { tr("Ton") }.into(),
            Btn::Photo => tr("Foto").into(),
            Btn::Append => tr("Anhängen").into(),
            Btn::Export => match &self.export {
                Some(e) => format!("{} %   {}", e.shown / 10, tr("Abbrechen")),
                None => match self.wishes() {
                    Some(_) if self.size.0 < 1040.0 * self.dpi => format!("{} •", tr("Exportieren")),
                    Some(w) => format!("{} ({w})", tr("Exportieren")),
                    None => tr("Exportieren").into(),
                },
            },
            Btn::Crop => tr("Zuschneiden").into(),
            Btn::More => String::new(),
            Btn::Ratio(0) => tr("Frei").into(),
            Btn::Ratio(1) => tr("Original").into(),
            Btn::Ratio(i) => crate::extra::RATIOS[i].0.into(),
            Btn::CropReset => tr("Zurücksetzen").into(),
            Btn::CropDone => tr("Fertig").into(),
        }
    }

    fn hint(&self, b: Btn) -> Option<(&'static str, &'static str)> {
        Some(match b {
            Btn::Play => return None,
            Btn::More | Btn::Sound if self.panel.is_some() => return None,
            Btn::More => (tr("Nur Ton, GIF, Dateigröße, Auflösung, Bildrate, Kopieren"), "E"),
            Btn::Crop => (tr("Wählt einen Ausschnitt des Bildes"), "C"),
            Btn::Ratio(_) => return None,
            Btn::CropReset => (tr("Zeigt wieder das ganze Bild"), ""),
            Btn::CropDone => (tr("Übernimmt den Ausschnitt"), tr("Eingabe")),
            Btn::Split => (tr("Teilt das Video an dieser Stelle"), "T"),
            Btn::Remove => (tr("Entfernt den Teil an dieser Stelle"), tr("Entf")),
            Btn::Rotate => (tr("Dreht das ganze Video um 90°"), "R"),
            Btn::Sound => (tr("Lautstärke, Blenden und Tonspur. Ton an oder aus:"), "M"),
            Btn::Photo => (tr("Speichert dieses Bild als Foto"), "P"),
            Btn::Append => (tr("Hängt weitere Videos an, auch per Ziehen ins Fenster"), tr("Strg+O")),
            Btn::Export if self.export.is_some() => return None,
            Btn::Export => (tr("Speichert das Ergebnis als neue Datei"), tr("Strg+S")),
        })
    }

    fn ctls(&self) -> Vec<(Btn, Box4)> {
        let k = self.dpi;
        let (t, b) = (self.size.1 - 40.0 * k, self.size.1 - 10.0 * k);
        let mut v = vec![(Btn::Play, (SIDE * k, t, (SIDE + 34.0) * k, b))];
        let crop = self.crop.is_some();
        let main = if crop { Btn::CropDone } else { Btn::Export };
        let w = self.width(&self.caption(main), 14.0) + 30.0 * k;
        let mut right = self.size.0 - SIDE * k;
        if !crop && self.export.is_none() {
            v.push((Btn::More, (right - 30.0 * k, t, right, b)));
            right -= 31.0 * k;
        }
        v.push((main, (right - w, t, right, b)));
        let mut mid = vec![Btn::Split, Btn::Remove, Btn::Crop, Btn::Rotate, Btn::Sound, Btn::Photo, Btn::Append];
        if crop {
            mid = (0..crate::extra::RATIOS.len()).map(Btn::Ratio).collect();
            mid.push(Btn::CropReset);
        }
        let wide: Vec<f32> = mid.iter().map(|b| self.width(&self.caption(*b), 14.0) + 20.0 * k).collect();
        let all: f32 = wide.iter().sum();
        // Mittig, aber nie in die Zeitangabe oder den Export hinein.
        let (lo, hi) = ((SIDE + 34.0 + 128.0) * k, right - w - 8.0 * k);
        let mut x = ((self.size.0 - all) / 2.0).min(hi - all).max(lo);
        for (b0, w) in mid.into_iter().zip(wide) {
            v.push((b0, (x, t, x + w, b)));
            x += w;
        }
        v
    }

    pub fn ctl_box(&self, b: Btn) -> Option<Box4> {
        self.ctls().into_iter().find(|c| c.0 == b).map(|c| c.1)
    }

    pub fn ctl_at(&self, x: i32, y: i32) -> Option<Btn> {
        self.ctls().into_iter().find(|c| inside(c.1, x, y)).map(|c| c.0)
    }

    unsafe fn draw_row(&self, d: &ID2D1DeviceContext) {
        let k = self.dpi;
        let hover = if self.dialog.is_none() && matches!(self.drag, Drag::None | Drag::Ctl(_)) && !self.on_panel(self.mouse.0, self.mouse.1) { self.ctl_at(self.mouse.0, self.mouse.1) } else { None };
        for (b, r) in self.ctls() {
            let on = self.enabled(b);
            let (cx, cy) = ((r.0 + r.2) / 2.0, (r.1 + r.3) / 2.0);
            let hot = hover == Some(b) && on;
            if matches!(b, Btn::Export | Btn::CropDone | Btn::More) {
                self.round(d, r, 7.0 * k, rgba(1.0, 1.0, 1.0, if !on { 0.08 } else if self.export.is_some() { 0.18 } else if hot { 1.0 } else { 0.88 }));
                if let Some(e) = &self.export {
                    d.PushAxisAlignedClip(&rect((r.0, r.1, r.0 + (r.2 - r.0) * e.shown as f32 / 1000.0, r.3)), D2D1_ANTIALIAS_MODE_ALIASED);
                    self.round(d, r, 7.0 * k, rgba(0.18, 0.62, 0.55, 0.95));
                    d.PopAxisAlignedClip();
                }
            } else if hot {
                self.round(d, r, 7.0 * k, rgba(1.0, 1.0, 1.0, 0.14));
            }
            if b == Btn::More {
                // Kleiner Pfeil: Dort klappt etwas auf.
                self.gfx.brush.SetColor(&rgba(0.08, 0.08, 0.08, if on { 1.0 } else { 0.4 }));
                let s = if self.panel == Some(crate::extra::Panel::Export) { -1.0 } else { 1.0 };
                let (q, h) = (4.5 * k, 2.5 * k * s);
                d.DrawLine(Vector2 { x: cx - q, y: cy + h }, Vector2 { x: cx, y: cy - h }, &self.gfx.brush, 1.6 * k, None);
                d.DrawLine(Vector2 { x: cx, y: cy - h }, Vector2 { x: cx + q, y: cy + h }, &self.gfx.brush, 1.6 * k, None);
                continue;
            }
            if b == Btn::Play {
                let c = rgba(1.0, 1.0, 1.0, if on { 1.0 } else { 0.3 });
                if self.playing {
                    self.round(d, (cx - 5.5 * k, cy - 6.5 * k, cx - 1.5 * k, cy + 6.5 * k), k, c);
                    self.round(d, (cx + 1.5 * k, cy - 6.5 * k, cx + 5.5 * k, cy + 6.5 * k), k, c);
                } else {
                    self.triangle(d, cx - 4.5 * k, cy, 7.0 * k, 11.5 * k, c);
                }
                continue;
            }
            let c = match b {
                Btn::Export if on && self.export.is_none() => rgba(0.08, 0.08, 0.08, 1.0),
                Btn::CropDone => rgba(0.08, 0.08, 0.08, 1.0),
                Btn::Crop if self.edit.now.crop.is_some() => rgba(1.0, 0.72, 0.35, 1.0),
                Btn::Ratio(i) if self.crop.as_ref().is_some_and(|c| c.ratio == i) => rgba(1.0, 0.72, 0.35, 1.0),
                Btn::Sound if self.edit.now.mute || self.edit.now.boost != 0 || self.edit.now.fade != (0, 0) || self.edit.now.track.is_some() => rgba(1.0, 0.72, 0.35, 1.0),
                _ => rgba(1.0, 1.0, 1.0, if on { 0.92 } else { 0.3 }),
            };
            self.text(d, &self.caption(b), cx, cy, 14.0, c, Side::Center);
        }
        if !self.edit.now.clips.is_empty() {
            let cy = self.size.1 - 25.0 * k;
            let w = self.text(d, &clock(self.pos, true), (SIDE + 42.0) * k, cy, 14.0, rgba(1.0, 1.0, 1.0, 0.95), Side::Left);
            self.text(d, &format!(" / {}", clock(self.edit.now.total(), true)), (SIDE + 42.0) * k + w, cy, 14.0, rgba(1.0, 1.0, 1.0, 0.55), Side::Left);
        }
        if let Some((b, (t, key))) = hover.and_then(|b| Some((b, self.hint(b)?))) {
            if let Some((_, r)) = self.ctls().into_iter().find(|c| c.0 == b) {
                self.label(d, &format!("{t}   {key}"), (r.0 + r.2) / 2.0, r.1 - 18.0 * k, 13.0);
            }
        }
    }

    unsafe fn triangle(&self, d: &ID2D1DeviceContext, x: f32, cy: f32, h: f32, w: f32, c: D2D1_COLOR_F) {
        let Ok(f) = d.GetFactory() else { return };
        let Ok(g) = f.CreatePathGeometry() else { return };
        if let Ok(s) = g.Open() {
            s.BeginFigure(Vector2 { x, y: cy - h }, D2D1_FIGURE_BEGIN_FILLED);
            s.AddLine(Vector2 { x: x + w, y: cy });
            s.AddLine(Vector2 { x, y: cy + h });
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = s.Close();
        }
        self.gfx.brush.SetColor(&c);
        d.FillGeometry(&g, &self.gfx.brush, None);
    }

    // ---------- Zeitleiste ----------

    /// Abstand der Zeitmarken in Sekunden, so dass die Zahlen Platz haben.
    fn marks(&self) -> f64 {
        let min = 74.0 * self.dpi as f64 / self.view.1;
        *[0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0].iter().find(|s| **s >= min).unwrap_or(&7200.0)
    }

    fn make_thumbs(&mut self) {
        let p = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        for t in self.srcs.iter_mut().flat_map(|s| s.thumbs.iter_mut()).flatten().filter(|t| t.bmp.is_none()) {
            let size = D2D_SIZE_U { width: t.w, height: t.h };
            t.bmp = unsafe { self.gfx.d2d.CreateBitmap(size, Some(t.px.as_ptr() as _), t.w * 4, &p) }.ok();
        }
        if let Some(s) = self.still.as_mut().filter(|s| s.bmp.is_none()) {
            let size = D2D_SIZE_U { width: s.w, height: s.h };
            s.bmp = unsafe { self.gfx.d2d.CreateBitmap(size, Some(s.px.as_ptr() as _), s.w * 4, &p) }.ok();
        }
    }

    unsafe fn draw_clip(&self, d: &ID2D1DeviceContext, i: usize, dx: f32, alpha: f32) {
        let k = self.dpi;
        let c = self.edit.now.clips[i];
        let s = &self.srcs[c.src];
        let (l, r) = self.clip_x(i);
        let (l, r) = (l + dx, r + dx);
        let (t, b) = self.clips_y();
        let (vl, vr) = (l.max(0.0), r.min(self.size.0));
        if vr <= vl {
            return;
        }
        let h = b - t;
        self.round(d, (l, t, r, b), 5.0 * k, rgba(0.22, 0.24, 0.26, alpha));
        d.PushAxisAlignedClip(&rect((vl, t + k, vr, b - k)), D2D1_ANTIALIAS_MODE_ALIASED);
        let tw = (h * s.info.w as f32 / s.info.h as f32).clamp(h * 0.4, h * 3.0);
        let n = s.thumbs.len();
        let mut x = l;
        while x < vr && tw > 1.0 {
            if x + tw > vl {
                let at = c.a + ((x + tw / 2.0 - l) as f64 / self.view.1).min(c.len());
                let want = ((at / s.info.dur * n as f64) as usize).min(n - 1);
                // Solange noch welche fehlen, das naechstgelegene nehmen.
                let near = (0..n).filter(|&j| s.thumbs[j].is_some()).min_by_key(|&j| j.abs_diff(want));
                if let Some(bmp) = near.and_then(|j| s.thumbs[j].as_ref()).and_then(|t| t.bmp.as_ref()) {
                    d.DrawBitmap(bmp, Some(&rect((x, t, x + tw, b))), alpha * 0.85, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                }
            }
            x += tw;
        }
        d.PopAxisAlignedClip();
        // Keyframes, solange sie nicht zu dicht stehen: Dort schneidet es sich verlustfrei.
        if s.keys.len() > 1 && s.info.dur / s.keys.len() as f64 * self.view.1 > 9.0 * k as f64 && matches!(self.drag, Drag::Trim(j, true, ..) if j == i) {
            self.gfx.brush.SetColor(&rgba(1.0, 0.78, 0.4, 0.9 * alpha));
            for key in s.keys.iter().filter(|q| **q > c.a - 1e-3 && **q < c.b) {
                let x = l + ((key - c.a) * self.view.1) as f32;
                if (vl..vr).contains(&x) {
                    d.FillRectangle(&rect((x - 0.75 * k, b - 9.0 * k, x + 0.75 * k, b - k)), &self.gfx.brush);
                }
            }
        }
        let now = i == self.cur && self.edit.now.clips.len() > 1;
        self.gfx.brush.SetColor(&rgba(1.0, 1.0, 1.0, if now { 0.9 } else { 0.25 } * alpha));
        let w = if now { 1.6 * k } else { k };
        d.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect((l + w / 2.0, t + w / 2.0, r - w / 2.0, b - w / 2.0)), radiusX: 5.0 * k, radiusY: 5.0 * k }, &self.gfx.brush, w, None);
    }

    unsafe fn draw_timeline(&self, d: &ID2D1DeviceContext) {
        let k = self.dpi;
        let s = &self.edit.now;
        let (top, (t, b)) = (self.panel_y(), self.clips_y());
        // Zeitskala
        let step = self.marks();
        let total = s.total();
        let mut i = 0;
        loop {
            let at = i as f64 * step;
            i += 1;
            if at > total - 0.3 * step && at > 0.0 || i > 400 {
                break;
            }
            let x = self.pos_x(at);
            if x < 0.0 || x > self.size.0 {
                continue;
            }
            self.gfx.brush.SetColor(&rgba(1.0, 1.0, 1.0, 0.3));
            d.FillRectangle(&rect((x.round(), t - 6.0 * k, x.round() + k.round().max(1.0), t - 2.0 * k)), &self.gfx.brush);
            let text = if step < 1.0 { clock(at, true) } else { clock(at, false) };
            self.text(d, &text, x + 4.0 * k, top + 10.0 * k, 11.0, rgba(1.0, 1.0, 1.0, 0.5), Side::Left);
        }
        let moving = match self.drag {
            Drag::Body(i, x0, true) => Some((i, x0)),
            _ => None,
        };
        for i in 0..s.clips.len() {
            self.draw_clip(d, i, 0.0, if moving.is_some_and(|m| m.0 == i) { 0.25 } else { 1.0 });
        }
        // Griffe an der Kante unter der Maus.
        let grip = match self.drag {
            Drag::Trim(i, left, ..) => Some((i, left)),
            Drag::None if self.dialog.is_none() && !self.on_panel(self.mouse.0, self.mouse.1) => self.edge_at(self.mouse.0, self.mouse.1),
            _ => None,
        };
        for i in 0..s.clips.len() {
            for left in [true, false] {
                let (l, r) = self.clip_x(i);
                let hot = grip == Some((i, left));
                if !hot && (r - l < 30.0 * k || moving.is_some()) {
                    continue;
                }
                let w = if hot { 5.0 } else { 3.0 } * k;
                let bx = if left { (l, t, l + w, b) } else { (r - w, t, r, b) };
                let c = if hot { rgba(1.0, 0.68, 0.3, 1.0) } else { rgba(1.0, 1.0, 1.0, 0.75) };
                self.round(d, bx, 2.0 * k, c);
            }
        }
        if let Some((i, x0)) = moving {
            self.draw_clip(d, i, (self.mouse.0 - x0) as f32, 0.9);
            // Einfuegemarke
            let to = self.drop_at(i, self.mouse.0);
            let rest: Vec<usize> = (0..s.clips.len()).filter(|&j| j != i).collect();
            let x = rest.get(to).map(|&j| self.clip_x(j).0 - GAP * k / 2.0).or(rest.last().map(|&j| self.clip_x(j).1 + GAP * k / 2.0)).unwrap_or(0.0);
            self.round(d, (x - 1.5 * k, t - 5.0 * k, x + 1.5 * k, b + 5.0 * k), 1.5 * k, rgba(1.0, 0.68, 0.3, 1.0));
        } else {
            let end = matches!(self.drag, Drag::Trim(_, false, ..));
            let x = if end { self.pos_x(self.pos) + (self.frame_len(s.clips[self.cur].src) * self.view.1) as f32 } else { self.pos_x(self.pos) };
            self.round(d, (x - 1.0 * k, t - 5.0 * k, x + 1.0 * k, b + 4.0 * k), k, rgba(1.0, 1.0, 1.0, 1.0));
            self.round(d, (x - 4.5 * k, t - 9.0 * k, x + 4.5 * k, t - 2.0 * k), 3.0 * k, rgba(1.0, 1.0, 1.0, 1.0));
        }
        // Zeit an der Maus
        if let Drag::Trim(i, left, ..) = self.drag {
            let c = s.clips[i];
            let (l, r) = self.clip_x(i);
            let mut text = format!("{}   ({})", clock(if left { c.a } else { c.b }, true), clock(c.len(), true));
            if self.on_key {
                text = format!("{text}   {}", tr("Keyframe"));
            }
            self.label(d, &text, if left { l } else { r }, top - 16.0 * k, 13.0);
        } else if matches!(self.drag, Drag::None | Drag::Scrub) && self.dialog.is_none() && !self.on_panel(self.mouse.0, self.mouse.1) {
            let (x, y) = self.mouse;
            if self.drag == Drag::Scrub || (top..b).contains(&(y as f32)) && grip.is_none() && y >= 0 {
                let x = (x as f32).clamp(self.clip_x(0).0, self.clip_x(s.clips.len() - 1).1);
                self.label(d, &clock(self.x_pos(x as i32), true), x, top - 16.0 * k, 13.0);
            }
        }
    }

    // ---------- Auswahl und Meldungen ----------

    /// Lage der Auswahl und ihrer Knoepfe.
    fn dialog_boxes(&self, g: &Dialog) -> (Box4, f32, Vec<Box4>) {
        let k = self.dpi;
        let w = (480.0 * k).min(self.size.0 - 32.0 * k);
        let text: f32 = g.lines.iter().map(|l| self.layout(l, w - 48.0 * k, 14.0).map_or(0.0, |x| x.2) + 7.0 * k).sum();
        let h = 62.0 * k + text + 64.0 * k;
        let (l, t) = (((self.size.0 - w) / 2.0).round(), ((self.size.1 - h) / 2.0).round().max(4.0 * k));
        let mut x = l + w - 24.0 * k;
        let mut v: Vec<Box4> = g.buttons.iter().rev().map(|b| {
            let bw = self.width(b.0, 14.0) + 32.0 * k;
            x -= bw + 8.0 * k;
            (x + 8.0 * k, t + h - 52.0 * k, x + 8.0 * k + bw, t + h - 20.0 * k)
        }).collect();
        v.reverse();
        ((l, t, l + w, t + h), w, v)
    }

    pub fn dialog_at(&self, x: i32, y: i32) -> Option<usize> {
        self.dialog_boxes(self.dialog.as_ref()?).2.iter().position(|b| inside(*b, x, y))
    }

    unsafe fn draw_dialog(&self, d: &ID2D1DeviceContext, g: &Dialog) -> Result<()> {
        let k = self.dpi;
        self.gfx.brush.SetColor(&rgba(0.0, 0.0, 0.0, 0.45));
        d.FillRectangle(&rect((0.0, 0.0, self.size.0, self.size.1)), &self.gfx.brush);
        let (b, w, btns) = self.dialog_boxes(g);
        self.round(d, b, 10.0 * k, rgba(0.13, 0.13, 0.13, 0.98));
        self.text(d, g.title, b.0 + 24.0 * k, b.1 + 33.0 * k, 18.0, rgba(1.0, 1.0, 1.0, 1.0), Side::Left);
        let mut y = b.1 + 58.0 * k;
        for l in &g.lines {
            let (t, _, h) = self.layout(l, w - 48.0 * k, 14.0)?;
            self.gfx.brush.SetColor(&rgba(1.0, 1.0, 1.0, 0.82));
            d.DrawTextLayout(Vector2 { x: b.0 + 24.0 * k, y }, &t, &self.gfx.brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            y += h + 7.0 * k;
        }
        for (i, (r, x)) in btns.iter().zip(&g.buttons).enumerate() {
            let hot = inside(*r, self.mouse.0, self.mouse.1);
            let main = i == 0;
            self.round(d, *r, 7.0 * k, if main { rgba(1.0, 1.0, 1.0, if hot { 1.0 } else { 0.88 }) } else { rgba(1.0, 1.0, 1.0, if hot { 0.24 } else { 0.12 }) });
            let c = if main { rgba(0.08, 0.08, 0.08, 1.0) } else { rgba(1.0, 1.0, 1.0, 0.95) };
            self.text(d, x.0, (r.0 + r.2) / 2.0, (r.1 + r.3) / 2.0, 14.0, c, Side::Center);
        }
        Ok(())
    }

    fn toast_at(&self) -> (f32, f32) {
        (self.size.0 / 2.0, self.panel_y() - 48.0 * self.dpi)
    }

    pub fn on_toast(&self, x: i32, y: i32) -> bool {
        let c = self.toast_at();
        self.toast.as_ref().is_some_and(|t| inside(self.label_box(&t.text, c.0, c.1, 14.0), x, y))
    }

    unsafe fn draw_buttons(&self, d: &ID2D1DeviceContext) {
        let (k, a, b) = (self.dpi, self.buttons, &self.gfx.brush);
        let (l, t) = (self.size.0 - (3.0 * BTN_W + BTN_M) * k, BTN_M * k);
        let bx = |l: f32, w: f32| (l, t, l + w * k, t + BTN_H * k);
        self.round(d, bx(l, 3.0 * BTN_W), 8.0 * k, rgba(0.08, 0.08, 0.08, 0.6 * a));
        if let Some(i) = self.button_at(self.mouse.0, self.mouse.1) {
            let c = if i == 2 { rgba(0.77, 0.17, 0.11, a) } else { rgba(1.0, 1.0, 1.0, 0.18 * a) };
            self.round(d, bx(l + i as f32 * BTN_W * k, BTN_W), 8.0 * k, c);
        }
        b.SetColor(&rgba(1.0, 1.0, 1.0, a));
        let (w, r) = (1.2 * k, 5.0 * k);
        let cy = (t + BTN_H * k / 2.0).round() + 0.5;
        let cx = |i: f32| (l + (i + 0.5) * BTN_W * k).round() + 0.5;
        let v = |x: f32, y: f32| Vector2 { x, y };
        let x = cx(0.0);
        d.DrawLine(v(x - r, cy), v(x + r, cy), b, w, None);
        let x = cx(1.0);
        if IsZoomed(self.hwnd).as_bool() {
            // Zwei versetzte Rechtecke: wiederherstellen.
            let o = 2.0 * k;
            d.DrawRectangle(&rect((x - r, cy - r + o, x + r - o, cy + r)), b, w, None);
            d.DrawLine(v(x - r + o, cy - r), v(x + r, cy - r), b, w, None);
            d.DrawLine(v(x + r, cy - r), v(x + r, cy + r - o), b, w, None);
        } else {
            d.DrawRectangle(&rect((x - r, cy - r, x + r, cy + r)), b, w, None);
        }
        let x = cx(2.0);
        d.DrawLine(v(x - r, cy - r), v(x + r, cy + r), b, w, None);
        d.DrawLine(v(x - r, cy + r), v(x + r, cy - r), b, w, None);
    }

    // ---------- Bild ----------

    unsafe fn draw_video(&self, d: &ID2D1DeviceContext) {
        let (room, seen) = self.stage();
        d.PushAxisAlignedClip(&rect(seen), D2D1_ANTIALIAS_MODE_ALIASED);
        self.draw_picture(d, room);
        d.PopAxisAlignedClip();
        if self.crop.is_some() {
            self.draw_crop(d);
        }
    }

    unsafe fn draw_picture(&self, d: &ID2D1DeviceContext, room: Box4) {
        if let Some(s) = &self.still {
            let Some(bmp) = &s.bmp else { return };
            let i = &self.srcs[s.src].info;
            return self.draw_turned(d, bmp, (i.w as f32, i.h as f32), 0, room);
        }
        let Some(src) = self.shown else { return };
        let Some(pic) = self.players.iter().find(|p| p.src == src).and_then(|p| p.pic.as_ref()) else { return };
        let i = &self.srcs[src].info;
        let _lock = pic.s.lock();
        self.draw_turned(d, &pic.bmp, (i.w as f32, i.h as f32), self.fix(src), room);
        let _ = d.Flush(None, None);
    }

    /// w und h: Groesse des aufrechten Originals, fix: Drehung, die dem Bild dahin noch fehlt
    unsafe fn draw_turned(&self, d: &ID2D1DeviceContext, bmp: &ID2D1Bitmap1, (w, h): (f32, f32), fix: u32, room: Box4) {
        let turn = self.edit.now.rot;
        let b = fitted(if turn % 180 == 0 { w } else { h }, if turn % 180 == 0 { h } else { w }, room);
        let all = (turn + fix) % 360;
        let (cx, cy) = ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0);
        let (bw, bh) = ((b.2 - b.0) / 2.0, (b.3 - b.1) / 2.0);
        let (hw, hh) = if all % 180 == 0 { (bw, bh) } else { (bh, bw) };
        let (c, s) = match all {
            90 => (0.0, 1.0),
            180 => (-1.0, 0.0),
            270 => (0.0, -1.0),
            _ => (1.0, 0.0),
        };
        d.SetTransform(&Matrix3x2 { m11: c, m12: s, m21: -s, m22: c, m31: cx, m32: cy });
        d.DrawBitmap(bmp, Some(&rect((-hw, -hh, hw, hh))), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
        d.SetTransform(&Matrix3x2::identity());
    }

    pub fn render(&mut self) -> Result<()> {
        self.dirty = false;
        self.make_thumbs();
        let d = self.gfx.d2d.clone();
        let k = self.dpi;
        unsafe {
            d.BeginDraw();
            d.SetTransform(&Matrix3x2::identity());
            let fading = self.opacity < 1.0;
            if fading {
                d.Clear(Some(&rgba(0.0, 0.0, 0.0, if self.gfx.alpha { 0.0 } else { 1.0 })));
                let layer = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: rect((0.0, 0.0, self.size.0, self.size.1)),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                    maskTransform: Matrix3x2::identity(),
                    opacity: self.opacity,
                    ..Default::default()
                };
                d.PushLayer(&layer, None);
            }
            let [r, g, b, a] = if self.gfx.alpha || self.backdrop.solid() { self.backdrop.tint() } else { Backdrop::Black.tint() };
            if fading {
                self.gfx.brush.SetColor(&rgba(r, g, b, a));
                d.FillRectangle(&rect((0.0, 0.0, self.size.0, self.size.1)), &self.gfx.brush);
            } else {
                d.Clear(Some(&rgba(r * a, g * a, b * a, a)));
            }
            if !self.edit.now.clips.is_empty() {
                self.draw_video(&d);
            }
            let mid = (self.size.0 / 2.0, self.panel_y() / 2.0);
            // Hinter der Zeitleiste etwas dunkler, damit sie auf jedem Hintergrund lesbar bleibt.
            self.gfx.brush.SetColor(&rgba(0.05, 0.05, 0.05, 0.45));
            d.FillRectangle(&rect((0.0, self.panel_y() - 4.0 * k, self.size.0, self.size.1)), &self.gfx.brush);
            if self.edit.now.clips.is_empty() {
                if self.loading == 0 {
                    self.text(&d, tr("Video hierher ziehen oder klicken"), mid.0, mid.1, 18.0, rgba(1.0, 1.0, 1.0, 0.8), Side::Center);
                }
            } else {
                self.draw_timeline(&d);
            }
            if self.panel.is_some() {
                self.draw_panel(&d);
            }
            self.draw_row(&d);
            if let Some(t) = &self.toast {
                let (x, y) = self.toast_at();
                self.label(&d, &t.text, x, y, 14.0);
            }
            if let Some(g) = &self.dialog {
                self.draw_dialog(&d, g)?;
            }
            if self.hover_files > 0 {
                let m = 10.0 * k;
                self.gfx.brush.SetColor(&rgba(0.0, 0.0, 0.0, 0.5));
                d.FillRectangle(&rect((0.0, 0.0, self.size.0, self.size.1)), &self.gfx.brush);
                self.gfx.brush.SetColor(&rgba(1.0, 0.68, 0.3, 1.0));
                d.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect((m, m, self.size.0 - m, self.size.1 - m)), radiusX: m, radiusY: m }, &self.gfx.brush, 2.0 * k, None);
                self.text(&d, tr("Loslassen, um anzuhängen"), self.size.0 / 2.0, self.size.1 / 2.0, 20.0, rgba(1.0, 1.0, 1.0, 1.0), Side::Center);
            }
            if self.buttons > 0.0 {
                self.draw_buttons(&d);
            }
            if fading {
                d.PopLayer();
            }
            d.EndDraw(None, None)?;
            self.gfx.swap.Present(1, DXGI_PRESENT(0)).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn einpassen() {
        assert_eq!(fitted(200.0, 100.0, (0.0, 0.0, 100.0, 100.0)), (0.0, 25.0, 100.0, 75.0));
        assert_eq!(fitted(1.0, 2.0, (0.0, 0.0, 100.0, 100.0)), (25.0, 0.0, 75.0, 100.0));
    }
}
