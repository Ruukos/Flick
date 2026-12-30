//! Fenster im Fenster: Tastenbelegung ansehen und aendern.
use super::*;
use crate::keys::{is_modifier, is_wheel, text, Bindings, Input, ACTIONS};

const W: f32 = 580.0;
const HEAD: f32 = 52.0;
const ROW: f32 = 30.0;
const FOOT: f32 = 52.0;
const H: f32 = HEAD + ROW * ACTIONS.len() as f32 + FOOT;
const SLOT_X: [f32; 2] = [196.0, 380.0];
const SLOT_W: f32 = 176.0;

#[derive(Default)]
pub struct Panel {
    /// Zeile und Platz, fuer die gerade eine neue Eingabe erwartet wird.
    pub wait: Option<(usize, usize)>,
    note: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Slot(usize, usize),
    Reset,
    Done,
    Inside,
    Outside,
}

impl App {
    /// Linke obere Ecke und Skalierung. In kleinen Fenstern schrumpft das Menue mit.
    fn panel_origin(&self) -> (f32, f32, f32) {
        let m = 16.0 * self.dpi;
        let k = self.dpi.min((self.size.0 - m) / W).min((self.size.1 - m) / H).max(0.2);
        (((self.size.0 - W * k) / 2.0).round(), ((self.size.1 - H * k) / 2.0).round(), k)
    }

    fn panel_hit(&self, x: i32, y: i32) -> Hit {
        let (ox, oy, k) = self.panel_origin();
        let (x, y) = ((x as f32 - ox) / k, (y as f32 - oy) / k);
        if !(0.0..W).contains(&x) || !(0.0..H).contains(&y) {
            return Hit::Outside;
        }
        let row = ((y - HEAD) / ROW).floor();
        if row >= 0.0 && (row as usize) < ACTIONS.len() {
            let s = SLOT_X.iter().position(|&l| x >= l && x < l + SLOT_W);
            return s.map_or(Hit::Inside, |s| Hit::Slot(row as usize, s));
        }
        if y > H - FOOT {
            if x > W - 116.0 {
                return Hit::Done;
            }
            if x > W - 240.0 {
                return Hit::Reset;
            }
        }
        Hit::Inside
    }

    pub fn open_panel(&mut self) {
        self.stop_strip();
        self.panel = Some(Panel::default());
        self.dirty = true;
    }

    pub fn panel_click(&mut self, x: i32, y: i32) {
        let hit = self.panel_hit(x, y);
        let Some(p) = &mut self.panel else { return };
        let waiting = p.wait.take().is_some();
        match hit {
            Hit::Slot(r, s) => {
                p.wait = Some((r, s));
                p.note.clear();
            }
            Hit::Reset => {
                self.keys = Bindings::default();
                self.keys.save();
                p.note = tr("Alles auf Standard zurückgesetzt").into();
            }
            Hit::Done => self.panel = None,
            // Ein Klick daneben bricht zuerst nur die Eingabe ab.
            Hit::Outside if !waiting => self.panel = None,
            _ => {}
        }
        self.dirty = true;
    }

    /// Rechtsklick leert einen Platz.
    pub fn panel_clear(&mut self, x: i32, y: i32) {
        let hit = self.panel_hit(x, y);
        if let (Some(p), Hit::Slot(r, s)) = (&mut self.panel, hit) {
            p.wait = None;
            p.note.clear();
            self.keys.assign(r, s, 0);
            self.keys.save();
            self.dirty = true;
        }
    }

    /// Taste, Maustaste oder Mausrad, waehrend das Menue offen ist.
    pub fn panel_input(&mut self, input: Input) {
        let esc = VK_ESCAPE.0 as Input;
        let Some(p) = &mut self.panel else { return };
        self.dirty = true;
        let Some((r, s)) = p.wait else {
            if input == esc {
                self.panel = None;
            }
            return;
        };
        let a = ACTIONS[r].action;
        // Esc bricht ab, nur fuer "Schliessen" laesst es sich auch zuweisen.
        if input == esc && a != keys::Action::Close {
            p.wait = None;
            return;
        }
        let code = input & 0xffff;
        if is_wheel(a) != (code == keys::WHEEL) || (code < 0x100 && is_modifier(code as u16)) {
            return;
        }
        p.wait = None;
        let old = self.keys.assign(r, s, input);
        p.note = old.map(|o| format!("{} {} „{}“", text(input), tr("war bisher"), tr(o))).unwrap_or_default();
        self.keys.save();
    }

    unsafe fn panel_text(&self, d: &ID2D1DeviceContext, t: &str, r: [f32; 4], size: f32, center: bool) -> Result<()> {
        let u: Vec<u16> = t.encode_utf16().collect();
        let l = self.gfx.dwrite.CreateTextLayout(&u, &self.gfx.text, r[2], r[3])?;
        l.SetFontSize(size, DWRITE_TEXT_RANGE { startPosition: 0, length: u.len() as u32 })?;
        l.SetTextAlignment(if center { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_LEADING })?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        d.DrawTextLayout(Vector2 { x: r[0], y: r[1] }, &l, &self.gfx.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        Ok(())
    }

    pub unsafe fn draw_panel(&self, d: &ID2D1DeviceContext) -> Result<()> {
        let Some(p) = &self.panel else { return Ok(()) };
        let (ox, oy, k) = self.panel_origin();
        let b = &self.gfx.brush;
        let hover = self.panel_hit(self.mouse.0, self.mouse.1);
        let rect = |x: f32, y: f32, w: f32, h: f32| [ox + x * k, oy + y * k, w * k, h * k];
        let fill = |r: [f32; 4], rad: f32, c: D2D1_COLOR_F| {
            b.SetColor(&c);
            let rect = D2D_RECT_F { left: r[0], top: r[1], right: r[0] + r[2], bottom: r[1] + r[3] };
            d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: rad * k, radiusY: rad * k }, b);
        };
        let white = rgba(1.0, 1.0, 1.0, 1.0);
        let grey = rgba(1.0, 1.0, 1.0, 0.6);

        fill(rect(0.0, 0.0, W, H), 12.0, rgba(0.10, 0.10, 0.11, 0.94));
        b.SetColor(&white);
        self.panel_text(d, tr("Tastenbelegung"), rect(24.0, 6.0, 300.0, HEAD - 8.0), 19.0 * k, false)?;

        for (i, a) in ACTIONS.iter().enumerate() {
            let y = HEAD + i as f32 * ROW;
            b.SetColor(&white);
            let label = if is_wheel(a.action) { format!("{} ({})", tr(a.label), tr("Mausrad")) } else { tr(a.label).to_string() };
            self.panel_text(d, &label, rect(24.0, y, 170.0, ROW), 14.0 * k, false)?;
            for s in 0..2 {
                let r = rect(SLOT_X[s], y + 2.0, SLOT_W, ROW - 4.0);
                let wait = p.wait == Some((i, s));
                let hot = hover == Hit::Slot(i, s);
                let c = match (wait, hot) {
                    (true, _) => rgba(0.0, 0.40, 0.75, 1.0),
                    (_, true) => rgba(1.0, 1.0, 1.0, 0.20),
                    _ => rgba(1.0, 1.0, 1.0, 0.08),
                };
                fill(r, 5.0, c);
                let v = self.keys.0[i][s];
                let t = match (wait, v) {
                    (true, _) if is_wheel(a.action) => tr("Mausrad drehen …").to_string(),
                    (true, _) => tr("Taste drücken …").to_string(),
                    (_, 0) => "–".to_string(),
                    _ => text(v),
                };
                b.SetColor(if v == 0 && !wait { &grey } else { &white });
                self.panel_text(d, &t, r, 13.0 * k, true)?;
            }
        }

        let y = H - FOOT + 11.0;
        let hint = if !p.note.is_empty() {
            p.note.as_str()
        } else if p.wait.is_some() {
            tr("Strg, Umschalt und Alt sind kombinierbar")
        } else {
            tr("Klick: ändern   Rechtsklick: entfernen")
        };
        b.SetColor(&grey);
        self.panel_text(d, hint, rect(24.0, y, W - 270.0, 30.0), 12.5 * k, false)?;
        for (x, w, t, h) in [(W - 236.0, 112.0, tr("Zurücksetzen"), Hit::Reset), (W - 116.0, 92.0, tr("Fertig"), Hit::Done)] {
            let r = rect(x, y, w, 30.0);
            fill(r, 6.0, rgba(1.0, 1.0, 1.0, if hover == h { 0.28 } else { 0.14 }));
            b.SetColor(&white);
            self.panel_text(d, t, r, 13.5 * k, true)?;
        }
        Ok(())
    }
}
