//! Ordnerleiste am linken oder rechten Rand: Nachbarordner auflisten, zeichnen und bedienen.
use super::*;
use crate::strip::{Strip, CELL};
use std::path::Path;
use windows::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS};

/// Ab diesem Abstand vom Rand erscheint die Leiste, bis zum zweiten bleibt sie bedienbar.
const EDGE: f32 = 100.0;
/// So weit darf die Maus neben dem Fenster stehen, ohne dass die Leiste verschwindet.
const BESIDE: f32 = 24.0;
/// Streifen am Fensterrand, in dem Windows die Groesse aendert und keine Bewegung meldet.
const BORDER: f32 = 7.0;
const WIDE: f32 = 320.0;
/// Mitte der Vorschaubilder und Beginn der Namen.
const MID: f32 = 66.0;
const TEXT: f32 = 124.0;
/// Platz oben fuer den Weg nach oben.
const TOP: f32 = 58.0;
/// Rechts liegen oben die Fensterknoepfe, dort beginnt die Leiste darunter.
const BELOW: f32 = 36.0;
/// Beim schnellen Durchblaettern mit der Tastatur erst nach dieser Ruhe oeffnen.
const REST: Duration = Duration::from_millis(160);

#[derive(Clone)]
pub struct Folder {
    pub path: PathBuf,
    /// Dateien und Unterordner, None = noch nicht gezaehlt.
    pub count: Option<(usize, usize)>,
    pub cover: Option<Item>,
}

/// Antwort des Lese-Threads.
pub struct Found {
    gen: usize,
    dir: Option<PathBuf>,
    list: Vec<Folder>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Side {
    Off,
    Left,
    Right,
}

pub const SIDES: [(Side, &str); 3] = [(Side::Left, "Links"), (Side::Right, "Rechts"), (Side::Off, "Aus")];

impl Side {
    pub fn from(n: u32) -> Self {
        [Side::Off, Side::Left, Side::Right].get(n as usize).copied().unwrap_or(Side::Left)
    }
}

pub struct Rail {
    pub side: Side,
    pub strip: Strip,
    /// Ordner, dessen Unterordner gezeigt werden. None = oberste Ebene.
    dir: Option<PathBuf>,
    list: Vec<Folder>,
    sel: usize,
    /// Darauf richtet sich die naechste Liste aus. None = erster Eintrag.
    focus: Option<PathBuf>,
    gen: usize,
    loading: bool,
    /// Schritte, die vor der ersten Liste kamen.
    queued: i32,
    /// Kamen sie von der Tastatur und oeffnen den Ordner auch?
    queued_open: bool,
    /// Ebene der zuletzt angeforderten Liste.
    target: Option<PathBuf>,
    /// Gerade erst hineingegangen, noch ist kein Ordner gewaehlt.
    fresh: bool,
    /// Zuletzt angeklickter Ordner. Er rollt sofort in die Mitte, der Doppelklick meint aber noch ihn.
    clicked: Option<PathBuf>,
    open_at: Option<Instant>,
    last_step: Instant,
    seen: Option<std::ops::Range<usize>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Up,
    Into,
    Folder(usize),
}

impl Rail {
    pub fn new(side: Side) -> Self {
        Rail {
            side,
            strip: Strip::new(strip::Mode::Scroll),
            dir: None,
            list: vec![],
            sel: 0,
            focus: None,
            gen: 0,
            loading: false,
            queued: 0,
            queued_open: false,
            target: None,
            fresh: false,
            clicked: None,
            open_at: None,
            last_step: Instant::now(),
            seen: None,
        }
    }

    /// Uebernimmt eine Liste und haelt die Auswahl fest.
    fn take(&mut self, f: Found) {
        let same = self.dir == f.dir && !self.list.is_empty();
        let at = self.focus.as_ref().and_then(|p| f.list.iter().position(|x| x.path == *p)).unwrap_or(0);
        // Fallen leere Ordner davor weg, soll sich sichtbar nichts bewegen.
        let off = if same { self.strip.pos - self.sel as f32 } else { 0.0 };
        self.dir = f.dir;
        self.list = f.list;
        self.sel = at;
        self.strip.pos = (at as f32 + off).clamp(0.0, self.list.len().saturating_sub(1) as f32);
        self.focus = self.list.get(at).map(|x| x.path.clone());
        self.loading = false;
        self.seen = None;
    }
}

fn hidden(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Versteckt oder System
    m.file_attributes() & 6 != 0
}

fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
    all.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && !e.metadata().is_ok_and(|m| hidden(&m)))
        .map(|e| e.path())
        .collect()
}

/// Ueber einem Laufwerk stehen die anderen Laufwerke.
fn drives() -> Vec<PathBuf> {
    // Ein leeres CD-Laufwerk soll keine Windows-Meldung ausloesen.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    let bits = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    (0..26u8).filter(|i| bits >> i & 1 == 1).map(|i| PathBuf::from(format!("{}:\\", (b'A' + i) as char))).collect()
}

/// Das neueste Foto vertritt den Ordner, ohne Fotos das neueste Video.
fn cover(items: &[Item]) -> Option<Item> {
    items.iter().max_by_key(|i| (i.kind == Kind::Image, i.mtime)).cloned()
}

fn look_into(path: PathBuf) -> Folder {
    let items = shell::folder_items(&path);
    let subs = subfolders(&path);
    let cover = cover(&items).or_else(|| subs.iter().take(8).find_map(|s| cover(&shell::folder_items(s))));
    Folder { count: Some((items.len(), subs.len())), cover, path }
}

/// Zaehlt mehrere Ordner gleichzeitig, die Reihenfolge bleibt.
fn count_all(paths: &[PathBuf]) -> Vec<Folder> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<std::sync::Mutex<Option<Folder>>> = paths.iter().map(|_| Default::default()).collect();
    std::thread::scope(|s| {
        for _ in 0..4.min(paths.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(p) = paths.get(i) else { break };
                *out[i].lock().unwrap() = Some(look_into(p.clone()));
            });
        }
    });
    out.into_iter().filter_map(|m| m.into_inner().unwrap()).collect()
}

/// Liest die Ordner einer Ebene. Dauert das Zaehlen laenger, kommen zuerst nur die Namen.
fn load(hwnd: usize, gen: usize, dir: Option<PathBuf>, focus: Option<PathBuf>) {
    std::thread::spawn(move || {
        let t = Instant::now();
        let mut paths = dir.as_deref().map_or_else(drives, subfolders);
        if let Some(f) = focus.as_ref().filter(|f| !paths.contains(f)) {
            paths.push(f.clone());
        }
        shell::sort_paths(&mut paths);
        let (tx, rx) = std::sync::mpsc::channel();
        let all = paths.clone();
        std::thread::spawn(move || {
            let _ = tx.send(count_all(&all));
        });
        let full = rx.recv_timeout(Duration::from_millis(40)).or_else(|_| {
            let list = paths.into_iter().map(|path| Folder { path, count: None, cover: None }).collect();
            send(hwnd, Found { gen, dir: dir.clone(), list });
            rx.recv()
        });
        let Ok(mut list) = full else { return };
        list.retain(|f| f.count != Some((0, 0)) || Some(&f.path) == focus.as_ref());
        log(|| format!("Ordner: {} in {:?}", list.len(), t.elapsed()));
        send(hwnd, Found { gen, dir, list });
    });
}

fn send(hwnd: usize, f: Found) {
    let p = Box::into_raw(Box::new(f));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as _)), WM_FOLDERS, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

fn name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { one.to_string() } else { format!("{n} {many}") }
}

impl App {
    fn folder(&self) -> Option<PathBuf> {
        self.path.parent().map(Path::to_path_buf)
    }

    fn rail_load(&mut self, dir: Option<PathBuf>, focus: Option<PathBuf>) {
        let r = &mut self.rail;
        r.gen += 1;
        r.loading = true;
        r.focus = focus.clone();
        r.open_at = None;
        r.fresh = focus.is_none();
        r.target = dir.clone();
        load(self.hwnd.0 as usize, r.gen, dir, focus);
    }

    /// Beim Erscheinen immer am Ordner der gezeigten Datei beginnen.
    fn rail_begin(&mut self) {
        let Some(here) = self.folder() else { return };
        if self.rail.strip.alpha > 0.0 || (self.rail.loading && self.rail.focus.as_ref() == Some(&here)) {
            return;
        }
        // Was von vorhin bekannt ist, sofort zeigen und nebenbei auffrischen.
        let up = here.parent().map(Path::to_path_buf);
        match self.rail.list.iter().position(|f| f.path == here).filter(|_| self.rail.dir == up) {
            Some(i) => {
                self.rail.sel = i;
                self.rail.strip.jump(i);
            }
            None => self.rail.list.clear(),
        }
        self.rail_load(up, Some(here));
    }

    /// Schaltet die Seite um und zeigt die Leiste dort kurz.
    pub fn set_rail_side(&mut self, side: Side) {
        self.rail.side = side;
        self.rail.strip.set_hover(false);
        self.save();
        if side != Side::Off {
            self.rail_begin();
            self.rail.strip.poke();
        }
        self.dirty = true;
    }

    pub fn swap_rail_side(&mut self) {
        self.set_rail_side(if self.rail.side == Side::Left { Side::Right } else { Side::Left });
    }

    fn rail_right(&self) -> bool {
        self.rail.side == Side::Right
    }

    /// Rechnet zwischen Fenster und Abstand vom Rand der Leiste um, in beide Richtungen.
    fn rail_x(&self, x: f32) -> f32 {
        if self.rail_right() { self.size.0 - x } else { x }
    }

    fn rail_top(&self) -> f32 {
        if self.rail_right() { TOP + BELOW } else { TOP }
    }

    /// Liest die Ordner schon, bevor die Maus den Rand erreicht.
    fn rail_prepare(&mut self) {
        let known = |r: &Rail, here: &PathBuf| r.focus.as_ref() == Some(here) || r.list.iter().any(|f| f.path == *here);
        if self.rail.strip.alpha == 0.0 && self.folder().is_some_and(|h| !known(&self.rail, &h)) {
            self.rail_begin();
        }
    }

    /// Steht die Maus neben dem Fenster oder auf dessen Rand, hoechstens so weit entfernt?
    fn rail_beside(&self, far: f32) -> bool {
        let mut p = POINT::default();
        unsafe {
            if GetCursorPos(&mut p).is_err() || !ScreenToClient(self.hwnd, &mut p).as_bool() {
                return false;
            }
        }
        let x = self.rail_x(p.x as f32);
        x < BORDER * self.dpi && x > -far * self.dpi && self.rail_free(p.y as f32)
    }

    /// Hoehe, in der die Leiste bedient wird.
    fn rail_free(&self, y: f32) -> bool {
        let caption = self.rail_right() && y < (BTN_H + 2.0 * BTN_M) * self.dpi;
        y >= 0.0 && y <= self.size.1 - self.strip_h() && !caption
    }

    fn rail_ready(&self) -> bool {
        self.rail.side != Side::Off && self.panel.is_none() && matches!(self.drag, Drag::None) && self.auto.is_none()
    }

    /// Die Maus hat das Fenster verlassen. War sie zu schnell fuer die Leiste, kommt diese trotzdem.
    pub fn rail_leave(&mut self) {
        if self.rail_ready() && !self.modal && self.rail_beside(f32::MAX) {
            self.rail_begin();
            self.rail.strip.poke();
            let (was, near) = (self.rail.strip.hover, self.rail_beside(BESIDE));
            self.rail.strip.set_hover(near);
            if was && !near {
                self.rail_back();
            }
            self.dirty = true;
        }
    }

    /// Mausposition auswerten. Am unteren Rand haben Galerie und Lautstaerke Vorrang, oben rechts die Fensterknoepfe.
    pub fn rail_hover(&mut self) {
        let (x, y) = (self.rail_x(self.mouse.0 as f32), self.mouse.1 as f32);
        let was = self.rail.strip.hover;
        // Solange sie noch zu sehen ist, reicht der ganze Streifen.
        let open = was || self.rail.strip.alpha > 0.3;
        let zone = if open { WIDE * self.dpi } else { (EDGE * self.dpi).min(self.size.0 * 0.25) };
        let ready = self.rail_ready();
        let near = if self.mouse.0 < 0 {
            was && ready && self.rail_beside(BESIDE)
        } else {
            x >= 0.0 && x < zone && self.rail_free(y) && !self.cursor_hidden && ready
        };
        if ready && self.mouse.0 >= 0 {
            self.rail_prepare();
        }
        self.rail.strip.set_hover(near);
        if near && !was {
            self.rail_begin();
        } else if was && !near {
            self.rail_back();
        }
        self.dirty |= near;
    }

    /// Die Maus geht, ohne dass etwas angeklickt wurde: Die Auswahl gleitet zum geoeffneten Ordner zurueck.
    fn rail_back(&mut self) {
        if self.opening.is_some() || self.rail.open_at.is_some() {
            return;
        }
        let Some(here) = self.folder() else { return };
        if let Some(i) = self.rail.list.iter().position(|f| f.path == here) {
            self.rail.sel = i;
            self.rail.focus = Some(here);
            self.dirty = true;
        }
    }

    /// Bewegt die Auswahl. Das Mausrad waehlt nur aus, die Tasten oeffnen den Ordner auch.
    pub fn rail_step(&mut self, n: i32, open: bool) {
        self.rail_begin();
        self.rail.strip.poke();
        self.dirty = true;
        if self.rail.loading && self.rail.list.is_empty() {
            self.rail.queued += n;
            self.rail.queued_open = open;
            return;
        }
        let max = self.rail.list.len() as i64 - 1;
        // Nach dem Hineingehen waehlt die erste Raste den ersten Ordner.
        let n = if self.rail.fresh { 0 } else { n };
        let i = (self.rail.sel as i64 + n as i64).clamp(0, max.max(0)) as usize;
        if i != self.rail.sel || self.rail.fresh {
            let fast = self.rail.last_step.elapsed() < Duration::from_millis(300);
            self.rail.last_step = Instant::now();
            self.rail_select(i, open.then_some(if fast { REST } else { Duration::ZERO }));
        }
    }

    /// Oeffnet den Ordner nach der angegebenen Zeit, bei None gar nicht.
    fn rail_select(&mut self, i: usize, after: Option<Duration>) {
        let Some(f) = self.rail.list.get(i) else { return };
        self.rail.focus = Some(f.path.clone());
        self.rail.sel = i;
        self.rail.fresh = false;
        self.rail.open_at = after.map(|t| Instant::now() + t);
        self.dirty = true;
    }

    pub fn rail_found(&mut self, f: Found) {
        if f.gen != self.rail.gen {
            return;
        }
        self.rail.take(f);
        let n = std::mem::take(&mut self.rail.queued);
        if n != 0 {
            self.rail_step(n, self.rail.queued_open);
        }
        self.dirty = true;
    }

    /// Animation, faellige Ordnerwechsel und Vorschaubilder. Liefert, wann es weitergeht.
    pub fn update_rail(&mut self) -> Option<Duration> {
        let mut wait = None;
        if self.mouse.0 < 0 && self.rail.strip.hover {
            // Ausserhalb kommen keine Mausbewegungen an.
            self.rail_hover();
            wait = Some(Duration::from_millis(60));
        }
        if let Some(t) = self.rail.open_at {
            let left = t.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.rail.open_at = None;
                let f = self.rail.list.get(self.rail.sel).cloned();
                // Ordner ohne eigene Dateien lassen das Bild stehen, man kann aber hineingehen.
                if let Some(f) = f.filter(|f| f.count.is_none_or(|c| c.0 > 0) && Some(&f.path) != self.folder().as_ref()) {
                    self.open_folder(f.path);
                }
            } else {
                wait = Some(wait.map_or(left, |w: Duration| w.min(left)));
            }
        }
        let r = &mut self.rail;
        let moving = r.strip.step(r.sel, r.list.len());
        if r.strip.alpha > 0.0 {
            let half = (self.size.1 / 2.0 / self.dpi).max(1.0);
            let range = r.strip.range(half, r.list.len());
            if r.seen.as_ref() != Some(&range) {
                let mut idx: Vec<usize> = (range.start.saturating_sub(4)..(range.end + 4).min(r.list.len())).collect();
                idx.sort_by_key(|&i| i.abs_diff(r.sel));
                self.thumbs.want_covers(idx.iter().filter_map(|&i| r.list[i].cover.clone()).collect());
                r.seen = Some(range);
            }
        }
        if moving {
            self.dirty = true;
            return Some(Duration::ZERO);
        }
        [wait, self.rail.strip.wait()].into_iter().flatten().min()
    }

    fn rail_mid(&self) -> f32 {
        self.size.1 / 2.0
    }

    /// Kann es von hier aus noch hoeher gehen?
    fn rail_up(&self) -> Option<&Path> {
        self.rail.dir.as_deref()
    }

    fn rail_hit(&self, x: i32, y: i32) -> Option<Hit> {
        if self.rail.strip.alpha < 0.3 || !self.rail.strip.hover {
            return None;
        }
        let (x, y) = (self.rail_x(x as f32) / self.dpi, y as f32 / self.dpi);
        if !(0.0..WIDE).contains(&x) || y < 0.0 {
            return None;
        }
        if y < self.rail_top() {
            return (self.rail_up().is_some() && x < 220.0).then_some(Hit::Up);
        }
        let mid = self.rail_mid() / self.dpi;
        for i in self.rail.strip.range(mid, self.rail.list.len()) {
            let (c, w) = self.rail.strip.cell(i);
            if (y - mid - c).abs() <= w / 2.0 + 3.0 && x > 12.0 {
                let inside = i == self.rail.sel && x >= TEXT && y > mid + c && self.rail.list[i].count.is_some_and(|c| c.1 > 0);
                return Some(if inside { Hit::Into } else { Hit::Folder(i) });
            }
        }
        None
    }

    /// Eine Ebene hoeher. Mehrmals schnell hintereinander geht es entsprechend weiter hinauf.
    pub fn rail_go_up(&mut self) {
        if let Some(here) = self.rail.target.clone() {
            self.rail_load(here.parent().map(Path::to_path_buf), Some(here));
        }
    }

    /// Zeigt die Unterordner. Das Bild bleibt, bis einer davon gewaehlt wird.
    fn rail_into(&mut self, dir: PathBuf) {
        let subs = self.rail.list.iter().find(|f| f.path == dir).and_then(|f| f.count).map(|c| c.1);
        if subs == Some(0) {
            self.toast(tr("Keine Unterordner").into());
        } else {
            self.rail_load(Some(dir), None);
        }
    }

    /// Klick in der Leiste. Liefert false, wenn er nichts getroffen hat.
    pub fn rail_click(&mut self, x: i32, y: i32, double: bool) -> bool {
        let before = self.rail.clicked.take().filter(|_| double && self.rail.strip.hover);
        if let Some(dir) = before {
            self.rail_into(dir);
            return true;
        }
        match self.rail_hit(x, y) {
            Some(Hit::Up) => self.rail_go_up(),
            Some(Hit::Into) => self.rail_into(self.rail.list[self.rail.sel].path.clone()),
            Some(Hit::Folder(i)) => {
                self.rail_select(i, Some(Duration::ZERO));
                self.rail.clicked = self.rail.focus.clone();
            }
            None => return false,
        }
        true
    }

    /// `x` ist der Abstand vom Rand der Leiste.
    unsafe fn rail_text(&self, d: &ID2D1DeviceContext, t: &str, x: f32, cy: f32, size: f32, a: f32) -> Result<()> {
        let k = self.dpi;
        let u: Vec<u16> = t.encode_utf16().collect();
        let l = self.gfx.dwrite.CreateTextLayout(&u, &self.gfx.text, ((WIDE - 24.0) * k - x).max(1.0), 30.0 * k)?;
        l.SetFontSize(size * k, DWRITE_TEXT_RANGE { startPosition: 0, length: u.len() as u32 })?;
        // Rechts endet der Text am Vorschaubild, links beginnt er dort.
        let (align, x) = if self.rail_right() {
            (DWRITE_TEXT_ALIGNMENT_TRAILING, self.size.0 - (WIDE - 24.0) * k)
        } else {
            (DWRITE_TEXT_ALIGNMENT_LEADING, x)
        };
        l.SetTextAlignment(align)?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
        if let Ok(dots) = self.gfx.dwrite.CreateEllipsisTrimmingSign(&self.gfx.text) {
            let _ = l.SetTrimming(&trim, &dots);
        }
        // Schatten, damit der Name auch auf hellen Bildern zu lesen ist.
        for (o, c) in [(k.max(1.0), rgba(0.0, 0.0, 0.0, 0.8 * a)), (0.0, rgba(1.0, 1.0, 1.0, a))] {
            self.gfx.brush.SetColor(&c);
            let p = Vector2 { x: x + o, y: cy - 15.0 * k + o };
            d.DrawTextLayout(p, &l, &self.gfx.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        }
        Ok(())
    }

    pub unsafe fn draw_rail(&mut self, d: &ID2D1DeviceContext) -> Result<()> {
        let a = self.rail.strip.alpha;
        if a <= 0.0 {
            return Ok(());
        }
        let k = self.dpi;
        let stop = |position, o: f32| D2D1_GRADIENT_STOP { position, color: rgba(0.0, 0.0, 0.0, o * a) };
        let stops = d.cast::<ID2D1RenderTarget>()?.CreateGradientStopCollection(
            &[stop(0.0, 0.72), stop(0.5, 0.42), stop(1.0, 0.0)], D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP,
        )?;
        let wide = (WIDE + 20.0) * k;
        let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: Vector2 { x: self.rail_x(0.0), y: 0.0 },
            endPoint: Vector2 { x: self.rail_x(wide), y: 0.0 },
        };
        let shade = d.CreateLinearGradientBrush(&line, None, &stops)?;
        let left = if self.rail_right() { self.size.0 - wide } else { 0.0 };
        d.FillRectangle(&D2D_RECT_F { left, top: 0.0, right: left + wide, bottom: self.size.1 }, &shade);

        if self.rail.list.is_empty() && self.rail.loading {
            return Ok(());
        }
        let hit = self.rail_hit(self.mouse.0, self.mouse.1);
        let (cx, mid) = (self.rail_x((MID - (1.0 - a) * 24.0) * k), self.rail_mid());
        let (top, low) = (self.rail_top() * k, self.size.1 - self.strip_h() * self.strip.alpha);
        let b = self.gfx.brush.clone();
        for i in self.rail.strip.range(mid / k, self.rail.list.len()) {
            let f = self.rail.list[i].clone();
            let (c, w) = self.rail.strip.cell(i);
            let (y, h) = (mid + c * k, w * k / 2.0);
            // Oben am Weg nach oben und unten am Rand weich auslaufen.
            let edge = ((y - h - top).min(low - y - h * 0.5) / (60.0 * k) + 0.35).clamp(0.0, 1.0);
            if edge <= 0.0 {
                continue;
            }
            let grow = ((w - CELL) / (BIG - CELL)).clamp(0.0, 1.0);
            let hot = if hit == Some(Hit::Folder(i)) { 0.25 } else { 0.0 };
            let o = a * edge * (0.72 + 0.28 * grow + hot).min(1.0);
            let rect = D2D_RECT_F { left: cx - h, top: y - h, right: cx + h, bottom: y + h };
            let thumb = f.cover.as_ref().and_then(|c| self.thumbs.get(&c.path));
            let fresh = thumb.as_ref().map_or(0.0, |t| (t.1.elapsed().as_secs_f32() / 0.15).min(1.0));
            if fresh < 1.0 {
                b.SetColor(&rgba(0.45, 0.45, 0.45, 0.45 * o * (1.0 - fresh)));
                d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: h * 0.24, radiusY: h * 0.24 }, &b);
            }
            if let (Some((tex, _)), Some(c)) = (thumb, &f.cover) {
                if !self.thumb_bmps.contains_key(&c.path) {
                    if let Ok(bmp) = bitmap_from(d, &tex, false) {
                        self.thumb_bmps.insert(c.path.clone(), bmp);
                    }
                }
                if let Some(bmp) = self.thumb_bmps.get(&c.path) {
                    d.DrawBitmap(bmp, Some(&rect), o * fresh, D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR, None, None);
                }
                self.dirty |= fresh < 1.0;
            }
            if grow > 0.0 && !self.rail.fresh {
                b.SetColor(&rgba(1.0, 1.0, 1.0, a * grow));
                let g = 2.0 * k;
                let rect = D2D_RECT_F { left: rect.left - g, top: rect.top - g, right: rect.right + g, bottom: rect.bottom + g };
                let r = h * 0.24 + g;
                d.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: r, radiusY: r }, &b, 2.0 * k, None);
            }
            let x = (TEXT - (1.0 - a) * 24.0) * k;
            let up = if f.count.is_some() { 11.0 * grow * k } else { 0.0 };
            self.rail_text(d, &name(&f.path), x, y - up, 14.0 + 4.0 * grow, o)?;
            if let Some((files, subs)) = f.count.filter(|_| grow > 0.05) {
                let mut t = plural(files, tr("1 Datei"), tr("Dateien"));
                if subs > 0 {
                    t += &format!("  ·  {}  ›", plural(subs, tr("1 Ordner"), tr("Ordner")));
                }
                let bright = if hit == Some(Hit::Into) { 1.0 } else { 0.75 };
                self.rail_text(d, &t, x, y + 13.0 * k, 13.0, a * edge * grow * bright)?;
            }
        }
        if let Some(up) = self.rail_up().map(name) {
            let bright = if hit == Some(Hit::Up) { 1.0 } else { 0.75 };
            self.rail_text(d, &format!("↑   {up}"), 28.0 * k, top - 26.0 * k, 14.0, a * bright)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auflisten_und_zaehlen() {
        let d = std::env::temp_dir().join(format!("flick-ordner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["Bild 10", "Bild 2", "leer", "nur/unten"] {
            std::fs::create_dir_all(d.join(p)).unwrap();
        }
        for p in ["Bild 2/a.jpg", "Bild 2/b.mp4", "Bild 2/c.txt", "nur/unten/x.png"] {
            std::fs::write(d.join(p), b"x").unwrap();
        }
        let mut p = subfolders(&d);
        shell::sort_paths(&mut p);
        let f = count_all(&p);
        let got: Vec<_> = f.iter().map(|f| (name(&f.path), f.count.unwrap())).collect();
        let want = [("Bild 2", (2, 0)), ("Bild 10", (0, 0)), ("leer", (0, 0)), ("nur", (0, 1))];
        assert_eq!(got, want.map(|(n, c)| (n.to_string(), c)));
        // Das Foto vertritt den Ordner, nicht das Video. Sonst hilft der Unterordner aus.
        assert_eq!(name(&f[0].cover.as_ref().unwrap().path), "a.jpg");
        assert_eq!(name(&f[3].cover.as_ref().unwrap().path), "x.png");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn auswahl_bleibt_beim_nachladen() {
        let mk = |n: &str| Folder { path: PathBuf::from(n), count: None, cover: None };
        let mut r = Rail::new(Side::Left);
        r.focus = Some("c".into());
        r.take(Found { gen: 0, dir: Some("x".into()), list: ["a", "b", "c", "d"].map(mk).to_vec() });
        assert_eq!((r.sel, r.strip.pos), (2, 2.0));
        r.strip.pos = 1.5;
        r.take(Found { gen: 0, dir: Some("x".into()), list: ["a", "c", "d"].map(mk).to_vec() });
        assert_eq!((r.sel, r.strip.pos), (1, 0.5));
        r.focus = None;
        r.take(Found { gen: 0, dir: Some("y".into()), list: vec![] });
        assert_eq!((r.sel, r.strip.pos, r.focus), (0, 0.0, None));
    }
}
