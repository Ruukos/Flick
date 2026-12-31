//! Fenster im Fenster: Einstellungen und Tastenbelegung.
use super::*;
use crate::edit::Edit;
use crate::keys::{is_modifier, is_wheel, text, Bindings, Input, ACTIONS};

const W: f32 = 660.0;
const HEAD: f32 = 52.0;
const ROW: f32 = 28.0;
const FOOT: f32 = 52.0;
const H: f32 = HEAD + ROW * ACTIONS.len() as f32 + FOOT;
/// Zeilen der Einstellungen. Die Auswahl teilt sich die Breite rechts vom Namen.
const LINE: f32 = 44.0;
const LINES: usize = 12;
/// Zeilen mit Textfeld statt Auswahl: bevorzugter Ton und bevorzugte Untertitel.
const FIELD: usize = 8;
const PAD: f32 = 10.0;
/// Platz fuer den Text im Feld.
const FIELD_W: f32 = PICK_W - 4.0 - 2.0 * PAD;
const PICK_X: f32 = SLOT_X[0];
const PICK_W: f32 = W - 24.0 - PICK_X;
const SLOT_X: [f32; 2] = [196.0, 380.0];
const SLOT_W: f32 = 176.0;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Page {
    #[default]
    Settings,
    Keys,
}

/// Eine Einstellung: Name, Auswahl und der Befehl dazu.
struct Line {
    label: &'static str,
    picks: Vec<(String, usize, bool)>,
}

#[derive(Default)]
pub struct Panel {
    page: Page,
    /// Zeile und Platz, fuer die gerade eine neue Eingabe erwartet wird.
    pub wait: Option<(usize, usize)>,
    note: String,
    /// Textfeld (0 Ton, 1 Untertitel), in das gerade getippt wird.
    edit: Option<(usize, Edit)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Slot(usize, usize),
    Pick(usize, usize),
    Field(usize),
    Reset,
    Done,
    Inside,
    Outside,
}

/// Moegliche Plaetze der Schreibmarke: Stelle im Text und Abstand von links.
unsafe fn stops(l: &IDWriteTextLayout) -> Result<Vec<(usize, f32)>> {
    let mut n = 0;
    let _ = l.GetClusterMetrics(None, &mut n);
    let mut m = vec![DWRITE_CLUSTER_METRICS::default(); n as usize];
    if n > 0 {
        l.GetClusterMetrics(Some(&mut m), &mut n)?;
    }
    let (mut i, mut x) = (0, 0.0);
    let next = m.iter().map(|c| {
        i += c.length as usize;
        x += c.width;
        (i, x)
    });
    Ok([(0, 0.0)].into_iter().chain(next).collect())
}

/// Abstand von links fuer eine Stelle im Text.
fn at(stops: &[(usize, f32)], i: usize) -> f32 {
    stops.iter().rev().find(|s| s.0 <= i).map_or(0.0, |s| s.1)
}

impl App {
    /// Linke obere Ecke und Skalierung. In kleinen Fenstern schrumpft das Menue mit.
    fn panel_origin(&self) -> (f32, f32, f32) {
        let m = 16.0 * self.dpi;
        let h = self.panel_h();
        let k = self.dpi.min((self.size.0 - m) / W).min((self.size.1 - m) / h).max(0.2);
        (((self.size.0 - W * k) / 2.0).round(), ((self.size.1 - h * k) / 2.0).round(), k)
    }

    fn panel_page(&self) -> Page {
        self.panel.as_ref().map_or(Page::Settings, |p| p.page)
    }

    fn panel_h(&self) -> f32 {
        match self.panel_page() {
            Page::Settings => HEAD + LINE * LINES as f32 + FOOT,
            Page::Keys => H,
        }
    }

    fn settings(&self) -> [Line; LINES] {
        fn all<T: PartialEq + Copy>(v: &[(T, &'static str)], cmd: usize, now: T) -> Vec<(String, usize, bool)> {
            v.iter().enumerate().map(|(i, (x, t))| (tr(t).to_string(), cmd + i, *x == now)).collect()
        }
        let steps = STEPS.iter().enumerate().map(|(i, s)| (format!("{s} s"), CMD_STEP + i, *s == self.seek_step));
        [
            Line { label: tr("Hintergrund"), picks: all(&BACKDROPS, CMD_BACK, self.backdrop) },
            Line { label: tr("Galerie"), picks: all(&MODES, CMD_STRIP, self.strip.mode) },
            Line { label: tr("Ordnerleiste"), picks: all(&folders::SIDES, CMD_FOLDERS, self.rail.side) },
            Line {
                label: tr("Dateiname"),
                picks: vec![
                    (tr("Kurz einblenden").into(), CMD_NAME, self.title.on),
                    (tr("Aus").into(), CMD_NAME + 1, !self.title.on),
                ],
            },
            Line { label: tr("Spulschritt"), picks: steps.collect() },
            Line {
                label: tr("Videos starten"),
                picks: vec![
                    (tr("Von vorn").into(), CMD_RESUME, !self.resume),
                    (tr("An letzter Stelle").into(), CMD_RESUME + 1, self.resume),
                ],
            },
            Line {
                label: tr("Vor dem Löschen"),
                picks: vec![
                    (tr("Nachfragen").into(), CMD_ASK, self.ask_delete),
                    (tr("Nicht nachfragen").into(), CMD_ASK + 1, !self.ask_delete),
                ],
            },
            Line {
                label: tr("Sprache"),
                // Die Sprachen heissen in jeder Sprache gleich, damit man zurueckfindet.
                picks: [(lang::WINDOWS, tr("Wie Windows")), (lang::GERMAN, "Deutsch"), (lang::ENGLISH, "English")]
                    .map(|(c, t)| (t.into(), CMD_LANG + c as usize, c == lang::choice()))
                    .to_vec(),
            },
            Line { label: tr("Ton bevorzugt"), picks: vec![] },
            Line { label: tr("Untertitel bevorzugt"), picks: vec![] },
            Line { label: tr("Tastenbelegung"), picks: vec![(tr("Anpassen …").into(), CMD_KEYS, false)] },
            Line {
                label: concat!("Flick ", env!("CARGO_PKG_VERSION")),
                picks: vec![match &self.updating {
                    Some(t) => (t.clone(), CMD_UPDATE, false),
                    None if self.updated => (tr("Ist aktuell").into(), CMD_UPDATE, false),
                    None => (tr("Nach Update suchen").into(), CMD_UPDATE, false),
                }],
            },
        ]
    }

    /// Lage einer Auswahl: links und Breite.
    fn pick_at(i: usize, n: usize) -> (f32, f32) {
        // Ein einzelner Knopf soll nicht die ganze Zeile fuellen.
        let w = PICK_W / n.max(2) as f32;
        (PICK_X + i as f32 * w, w)
    }

    fn panel_hit(&self, x: i32, y: i32) -> Hit {
        let (ox, oy, k) = self.panel_origin();
        let (x, y) = ((x as f32 - ox) / k, (y as f32 - oy) / k);
        if !(0.0..W).contains(&x) || !(0.0..self.panel_h()).contains(&y) {
            return Hit::Outside;
        }
        if y > self.panel_h() - FOOT {
            return match self.panel_page() {
                _ if x > W - 116.0 => Hit::Done,
                Page::Keys if x > W - 240.0 => Hit::Reset,
                _ => Hit::Inside,
            };
        }
        if self.panel_page() == Page::Settings {
            let row = ((y - HEAD) / LINE).floor();
            if row < 0.0 || row as usize >= LINES {
                return Hit::Inside;
            }
            if (FIELD..FIELD + 2).contains(&(row as usize)) {
                return if (PICK_X..PICK_X + PICK_W).contains(&x) { Hit::Field(row as usize - FIELD) } else { Hit::Inside };
            }
            let n = self.settings()[row as usize].picks.len();
            let hit = (0..n).find(|&i| {
                let (l, w) = Self::pick_at(i, n);
                x >= l && x < l + w
            });
            return hit.map_or(Hit::Inside, |i| Hit::Pick(row as usize, i));
        }
        let row = ((y - HEAD) / ROW).floor();
        if row >= 0.0 && (row as usize) < ACTIONS.len() {
            let s = SLOT_X.iter().position(|&l| x >= l && x < l + SLOT_W);
            return s.map_or(Hit::Inside, |s| Hit::Slot(row as usize, s));
        }
        Hit::Inside
    }

    pub fn open_panel(&mut self) {
        self.stop_strip();
        self.panel = Some(Panel::default());
        self.dirty = true;
    }

    pub fn open_keys(&mut self) {
        self.panel = Some(Panel { page: Page::Keys, ..Default::default() });
        self.dirty = true;
    }

    /// Fertig und Esc: aus der Tastenbelegung zurueck zu den Einstellungen, von dort zum Bild.
    fn panel_back(&mut self) {
        self.panel = (self.panel_page() == Page::Keys).then(Panel::default);
        self.update_bar();
    }

    pub fn panel_click(&mut self, x: i32, y: i32) {
        let hit = self.panel_hit(x, y);
        let shift = if let Hit::Field(f) = hit { self.field_shift(f) } else { 0.0 };
        let editing = self.panel_edit_done();
        if let Hit::Field(f) = hit {
            self.panel_edit_at(f, x, shift);
            return;
        }
        if let Hit::Pick(r, i) = hit {
            let (_, cmd, on) = self.settings()[r].picks[i];
            if !on {
                self.command(cmd);
            }
            return;
        }
        let Some(p) = &mut self.panel else { return };
        let waiting = p.wait.take().is_some() || editing;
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
            Hit::Done => self.panel_back(),
            // Ein Klick daneben bricht zuerst nur die Eingabe ab.
            Hit::Outside if !waiting => self.panel = None,
            _ => {}
        }
        self.dirty = true;
    }

    fn rule(&mut self, f: usize) -> &mut String {
        if f == 0 { &mut self.rules.audio } else { &mut self.rules.subs }
    }

    /// Setzt die Schreibmarke dorthin, wo geklickt wurde. `shift`: so weit war der Text nach links gerutscht.
    fn panel_edit_at(&mut self, f: usize, x: i32, shift: f32) {
        let mut e = Edit::new(self.rule(f));
        let (ox, _, k) = self.panel_origin();
        let x = x as f32 - ox - (PICK_X + PAD) * k + shift;
        if let Ok(all) = unsafe { self.field_text(&e.text, k).and_then(|l| stops(&l)) } {
            let near = all.iter().min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()));
            e.move_to(near.map_or(0, |n| n.0), false);
        }
        if let Some(p) = &mut self.panel {
            p.edit = Some((f, e));
        }
        self.dirty = true;
    }

    /// So weit ist der Text im Feld nach links gerutscht, damit die Schreibmarke sichtbar bleibt.
    fn field_shift(&self, f: usize) -> f32 {
        let k = self.panel_origin().2;
        let Some((_, e)) = self.panel.as_ref().and_then(|p| p.edit.as_ref()).filter(|e| e.0 == f) else { return 0.0 };
        let all = unsafe { self.field_text(&e.text, k).and_then(|l| stops(&l)) }.unwrap_or_default();
        (at(&all, e.caret) - FIELD_W * k).max(0.0)
    }

    /// Beendet das Tippen und wendet die Regel auf das laufende Video an. Gespeichert ist sie da schon.
    fn panel_edit_done(&mut self) -> bool {
        let Some((f, _)) = self.panel.as_mut().and_then(|p| p.edit.take()) else { return false };
        self.dirty = true;
        let rule = self.rule(f).clone();
        if let Some(t) = &self.tracks {
            t.prefer(f == 0, &rule);
        }
        true
    }

    /// Uebernimmt den Text nach jeder Aenderung, damit er auch bei Alt+F4 erhalten bleibt.
    fn panel_edited(&mut self) {
        let Some((f, t)) = self.panel.as_ref().and_then(|p| p.edit.as_ref()).map(|(f, e)| (*f, e.string())) else { return };
        self.dirty = true;
        if *self.rule(f) == t {
            return;
        }
        shell::set_text(PREFER[f], &t);
        // Wer eine Regel fuer Untertitel schreibt, will sie sehen, auch wenn sie zuletzt im Menue aus waren.
        if f == 1 && !t.is_empty() && self.subs == tracks::Subs::Off {
            self.subs = tracks::Subs::Auto;
            self.save();
        }
        *self.rule(f) = t;
    }

    /// Taste fuers Textfeld. false, wenn gerade nicht getippt wird.
    pub fn panel_edit(&mut self, vk: u16) -> bool {
        let Some((f, e)) = self.panel.as_mut().and_then(|p| p.edit.as_mut()) else { return false };
        let mods = keys::mods();
        let shift = mods & keys::SHIFT != 0;
        // AltGr meldet sich als Strg+Alt und schreibt Zeichen wie [ und ].
        let ctrl = mods & keys::CTRL != 0 && mods & keys::ALT == 0;
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE | VK_RETURN => {
                self.panel_edit_done();
            }
            VK_TAB => {
                let other = 1 - *f;
                self.panel_edit_done();
                let mut e = Edit::new(self.rule(other));
                e.select_all();
                if let Some(p) = &mut self.panel {
                    p.edit = Some((other, e));
                }
            }
            VK_LEFT => e.left(shift),
            VK_RIGHT => e.right(shift),
            VK_HOME => e.move_to(0, shift),
            VK_END => e.move_to(usize::MAX, shift),
            VK_BACK => e.delete(true),
            VK_DELETE => e.delete(false),
            VK_A if ctrl => e.select_all(),
            VK_C | VK_X if ctrl && !e.selection().is_empty() => {
                if clip::copy_text(&e.selected()).is_ok() && vk == VK_X.0 {
                    e.insert(&[]);
                }
            }
            VK_V if ctrl => e.insert(&clip::get_text()),
            _ => {}
        }
        self.panel_edited();
        true
    }

    /// Getipptes Zeichen.
    pub fn panel_char(&mut self, c: u16) {
        if let Some((_, e)) = self.panel.as_mut().and_then(|p| p.edit.as_mut()).filter(|_| c >= 32 && c != 127) {
            e.insert(&[c]);
            self.panel_edited();
        }
    }

    pub fn over_field(&self) -> bool {
        self.panel.is_some() && matches!(self.panel_hit(self.mouse.0, self.mouse.1), Hit::Field(_))
    }

    unsafe fn field_text(&self, t: &[u16], k: f32) -> Result<IDWriteTextLayout> {
        let l = self.gfx.dwrite.CreateTextLayout(t, &self.gfx.text, 9999.0, (LINE - 14.0) * k)?;
        l.SetFontSize(13.0 * k, DWRITE_TEXT_RANGE { startPosition: 0, length: t.len() as u32 })?;
        l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(l)
    }

    /// Textfeld samt Auswahl und Schreibmarke. `r` ist der Rahmen.
    unsafe fn draw_field(&self, d: &ID2D1DeviceContext, f: usize, r: [f32; 4], k: f32) -> Result<()> {
        let b = &self.gfx.brush;
        let edit = self.panel.as_ref().and_then(|p| p.edit.as_ref()).filter(|e| e.0 == f).map(|e| &e.1);
        let rule = if f == 0 { &self.rules.audio } else { &self.rules.subs };
        let text = edit.map_or_else(|| rule.encode_utf16().collect(), |e| e.text.clone());
        if text.is_empty() && edit.is_none() {
            let t = if f == 0 { tr("zum Beispiel: jpn; Japanisch") } else { tr("zum Beispiel: SDH eng; eng") };
            b.SetColor(&rgba(1.0, 1.0, 1.0, 0.4));
            return self.panel_text(d, t, [r[0] + PAD * k, r[1], r[2] - 2.0 * PAD * k, r[3]], 13.0 * k, false);
        }
        let l = self.field_text(&text, k)?;
        let all = stops(&l)?;
        let (left, width) = (r[0] + PAD * k, FIELD_W * k);
        let caret = edit.map(|e| at(&all, e.caret));
        // Langer Text rutscht so weit nach links, dass die Schreibmarke sichtbar bleibt.
        let x = left - (caret.unwrap_or(0.0) - width).max(0.0);
        let clip = D2D_RECT_F { left: left - k, top: r[1], right: left + width + 2.0 * k, bottom: r[1] + r[3] };
        d.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
        if let (Some(e), Some(c)) = (edit, caret) {
            let s = e.selection();
            let (top, bottom) = (r[1] + 6.0 * k, r[1] + r[3] - 6.0 * k);
            if !s.is_empty() {
                let (from, to) = (at(&all, s.start), at(&all, s.end));
                b.SetColor(&rgba(0.0, 0.40, 0.75, 1.0));
                d.FillRectangle(&D2D_RECT_F { left: x + from, top, right: x + to, bottom }, b);
            }
            b.SetColor(&rgba(1.0, 1.0, 1.0, 1.0));
            d.FillRectangle(&D2D_RECT_F { left: x + c, top, right: x + c + (1.5 * k).max(1.0), bottom }, b);
        }
        b.SetColor(&rgba(1.0, 1.0, 1.0, 1.0));
        d.DrawTextLayout(Vector2 { x, y: r[1] }, &l, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        d.PopAxisAlignedClip();
        Ok(())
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
                self.panel_back();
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

        let keys = p.page == Page::Keys;
        let full = self.panel_h();
        fill(rect(0.0, 0.0, W, full), 12.0, rgba(0.10, 0.10, 0.11, 0.94));
        b.SetColor(&white);
        self.panel_text(d, if keys { tr("Tastenbelegung") } else { tr("Einstellungen") }, rect(24.0, 6.0, 300.0, HEAD - 8.0), 19.0 * k, false)?;

        for (row, line) in self.settings().iter().enumerate().filter(|_| !keys) {
            let y = HEAD + row as f32 * LINE;
            b.SetColor(&white);
            self.panel_text(d, line.label, rect(24.0, y, 170.0, LINE), 14.0 * k, false)?;
            if (FIELD..FIELD + 2).contains(&row) {
                let r = rect(PICK_X, y + 7.0, PICK_W - 4.0, LINE - 14.0);
                let f = row - FIELD;
                let on = p.edit.as_ref().is_some_and(|e| e.0 == f);
                if on {
                    fill([r[0] - 1.5 * k, r[1] - 1.5 * k, r[2] + 3.0 * k, r[3] + 3.0 * k], 6.0, rgba(0.0, 0.40, 0.75, 1.0));
                    fill(r, 5.0, rgba(0.10, 0.10, 0.11, 1.0));
                }
                fill(r, 5.0, rgba(1.0, 1.0, 1.0, if hover == Hit::Field(f) && !on { 0.14 } else { 0.08 }));
                // Ein Fehler beim Text darf Flick nicht neu starten lassen, wie es ein Grafikfehler taete.
                if let Err(e) = self.draw_field(d, f, r, k) {
                    log(|| format!("Textfeld: {e}"));
                }
                continue;
            }
            let n = line.picks.len();
            for (i, (t, _, on)) in line.picks.iter().enumerate() {
                let (x, w) = Self::pick_at(i, n);
                let r = rect(x, y + 7.0, w - 4.0, LINE - 14.0);
                let c = match (*on, hover == Hit::Pick(row, i)) {
                    (true, _) => rgba(0.0, 0.40, 0.75, 1.0),
                    (_, true) => rgba(1.0, 1.0, 1.0, 0.20),
                    _ => rgba(1.0, 1.0, 1.0, 0.08),
                };
                fill(r, 5.0, c);
                b.SetColor(&white);
                self.panel_text(d, t, r, 13.0 * k, true)?;
            }
        }
        for (i, a) in ACTIONS.iter().enumerate().filter(|_| keys) {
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

        let y = full - FOOT + 11.0;
        let hint = if !keys && p.edit.is_some() {
            tr("Begriffe mit ; trennen, der erste Treffer gilt")
        } else if !keys {
            ""
        } else if !p.note.is_empty() {
            p.note.as_str()
        } else if p.wait.is_some() {
            tr("Strg, Umschalt und Alt sind kombinierbar")
        } else {
            tr("Klick: ändern   Rechtsklick: entfernen")
        };
        b.SetColor(&grey);
        self.panel_text(d, hint, rect(24.0, y, W - 270.0, 30.0), 12.5 * k, false)?;
        let done = if keys { tr("Zurück") } else { tr("Fertig") };
        let foot = [(W - 116.0, 92.0, done, Hit::Done), (W - 236.0, 112.0, tr("Zurücksetzen"), Hit::Reset)];
        for (x, w, t, h) in foot.into_iter().take(1 + keys as usize) {
            let r = rect(x, y, w, 30.0);
            fill(r, 6.0, rgba(1.0, 1.0, 1.0, if hover == h { 0.28 } else { 0.14 }));
            b.SetColor(&white);
            self.panel_text(d, t, r, 13.5 * k, true)?;
        }
        Ok(())
    }
}
