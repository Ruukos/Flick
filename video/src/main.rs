#![windows_subsystem = "windows"]
//! Flick Video: kleiner Videoeditor zu Flick. Kuerzen, Teile herausschneiden, Clips aneinanderhaengen, exportieren.
mod backdrop;
mod crash;
mod cut;
mod decode;
mod draw;
mod edit;
mod extra;
mod gfx;
mod lang;
mod long;
mod photo;
mod shell;
mod video;

use backdrop::Backdrop;
use draw::Btn;
use edit::{Clip, Edit, State};
use gfx::{bitmap_from, text_format, Gfx};
use lang::tr;
use shell::{get_setting, set_setting, FLICK, OWN, WM_DROPPED, WM_HOVER};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use video::Video;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_MEDIA: u32 = WM_APP + 2;
const WM_SOURCE: u32 = WM_APP + 3;
const WM_THUMB: u32 = WM_APP + 4;
const WM_PLAN: u32 = WM_APP + 5;
const WM_EXPORTED: u32 = WM_APP + 6;
/// Dateidialoge laufen aus der Hauptschleife, weil dabei weiter Nachrichten eintreffen. wparam: bildgenau?
const WM_SAVE: u32 = WM_APP + 7;
const WM_PICK: u32 = WM_APP + 8;
const WM_PHOTO: u32 = WM_APP + 9;
const WM_STILL: u32 = WM_APP + 10;
/// Haelt alles am Laufen, waehrend Windows das Fenster verschiebt oder einen Dialog zeigt.
const TICK: usize = 1;
/// Mausrad und W/S springen um so viele Sekunden, wenn Flick nichts anderes vorgibt.
const STEP: u32 = 2;
/// So lange hat Windows nach einem Sprung Zeit fuer das Bild, danach holt es der eigene Decoder.
const PATIENCE: Duration = Duration::from_millis(700);
/// So lange muss die Stelle gleich bleiben, bevor Windows dorthin springt. Bis dahin zeigt der eigene Decoder die Bilder.
const REST: Duration = Duration::from_millis(120);
/// So viele Videos bleiben gleichzeitig geoeffnet.
const OPEN: usize = 3;

static START: OnceLock<Instant> = OnceLock::new();
static LOG: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();

/// Protokoll mit Zeitangaben, in der Datei aus der Umgebungsvariable FLICK_LOG oder neben crash.txt.
pub fn log(msg: impl FnOnce() -> String) {
    use std::io::Write;
    let f = LOG.get_or_init(|| {
        let f = match std::env::var_os("FLICK_LOG") {
            Some(p) => std::fs::File::create(p).ok(),
            None => crash::log_file(),
        };
        f.map(std::sync::Mutex::new)
    });
    let t = START.get().map(|s| s.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0);
    let line = format!("{t:9.1} ms  {}", msg());
    crash::note(&line);
    if let Some(Ok(mut f)) = f.as_ref().map(|f| f.lock()) {
        let _ = f.write_all((line + "\r\n").as_bytes());
    }
}

struct Thumb {
    px: Vec<u8>,
    w: u32,
    h: u32,
    bmp: Option<ID2D1Bitmap1>,
}

struct Source {
    path: PathBuf,
    info: cut::Info,
    keys: Vec<f64>,
    /// Gleichmaessig ueber die Datei verteilt.
    thumbs: Vec<Option<Thumb>>,
}

struct Picture {
    s: video::Surface,
    bmp: ID2D1Bitmap1,
}

/// Selbst dekodiertes Standbild, beim Scrubben und wenn Windows ein Video nicht abspielen kann.
struct Still {
    src: usize,
    px: Vec<u8>,
    w: u32,
    h: u32,
    bmp: Option<ID2D1Bitmap1>,
    /// Volle Groesse, also gut genug fuer ein Foto.
    full: bool,
}

/// Auftrag an den eigenen Decoder.
struct Job {
    path: PathBuf,
    src: usize,
    t: f64,
    full: bool,
    size: (u32, u32),
}

/// Quelle, Zeit, volle Groesse?
type Shot = (usize, f64, bool, Pixels);

type Pixels = (u32, u32, Vec<u8>);

struct Seek {
    to: f64,
    at: Instant,
    /// Inzwischen kam ein neues Ziel dazu.
    more: bool,
}

/// Ein geoeffnetes Video fuer die Vorschau.
struct Player {
    src: usize,
    gen: usize,
    v: Video,
    pic: Option<Picture>,
    /// Ziel, bevor das Video bereit ist.
    first: f64,
    seek: Option<Seek>,
    /// Das Bild stammt von nach dem letzten Sprung.
    fresh: bool,
    /// Waehrend des Sprungs kam schon ein Bild, und ob es zum Ziel passt.
    got: Option<bool>,
    /// Hierhin springen, sobald die Maus ruht.
    later: Option<(f64, Instant)>,
    /// So lange nach einem Sprung noch auf das Bild warten.
    look: Instant,
    used: Instant,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    None,
    /// Auf dem Video: Klick pausiert, Ziehen verschiebt das Fenster.
    Press(i32, i32),
    Window(usize),
    Ctl(Btn),
    Scrub,
    /// Kante eines Stuecks: welches, links?, Startpunkt, Ansicht dabei
    Trim(usize, bool, i32, f32),
    /// Ganzes Stueck: welches, Startpunkt, schon bewegt?
    Body(usize, i32, bool),
    Dialog(usize),
    Toast,
    /// Ausschnitt: Seite (-1, 0, 1) waagerecht und senkrecht, Startpunkt
    Crop(i32, i32, i32, i32),
    Pick(extra::Pick),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Copy,
    Exact,
    Cancel,
    Close,
}

struct Dialog {
    title: &'static str,
    lines: Vec<String>,
    buttons: Vec<(&'static str, Act)>,
}

struct Toast {
    text: String,
    at: Instant,
    /// Klick zeigt diese Datei im Explorer.
    file: Option<PathBuf>,
}

impl Toast {
    fn hold(&self) -> Duration {
        Duration::from_millis(if self.file.is_some() { 6000 } else { 1400 + 45 * self.text.chars().count() as u64 })
    }
}

struct Export {
    st: Arc<cut::Status>,
    thread: Option<std::thread::JoinHandle<()>>,
    shown: i32,
    /// Fuer die Zwischenablage.
    share: bool,
    /// Dateigroesse in der Meldung nennen.
    tell: bool,
}

struct App {
    hwnd: HWND,
    gfx: Gfx,
    size: (f32, f32),
    dpi: f32,
    srcs: Vec<Source>,
    edit: Edit,
    /// Stand beim Oeffnen oder nach dem letzten Export.
    saved: State,
    /// Dateien, die noch untersucht werden.
    loading: usize,
    /// Stelle im Ergebnis und das Stueck dort.
    pos: f64,
    cur: usize,
    playing: bool,
    players: Vec<Player>,
    /// Quelle, deren Bild gerade zu sehen ist.
    shown: Option<usize>,
    /// Dateien, die Windows nicht abspielen kann.
    broken: Vec<usize>,
    still: Option<Still>,
    /// Gewuenschtes Bild, seit wann, und ob es schon bestellt ist.
    want: (usize, f64, Instant, bool),
    /// Auftraege an den eigenen Decoder.
    stills: std::sync::mpsc::Sender<Job>,
    gen: usize,
    /// Zeitleiste: linker Rand und Pixel je Sekunde, gleitet zum passenden Ausschnitt.
    view: (f32, f64),
    view_at: Instant,
    drag: Drag,
    /// Stand vor dem Ziehen an einer Kante.
    before: Option<State>,
    /// Kante liegt auf einem Keyframe.
    on_key: bool,
    mouse: (i32, i32),
    tracking: bool,
    wheel: i32,
    hover_files: usize,
    dialog: Option<Dialog>,
    plan: Option<cut::Plan>,
    planning: bool,
    export: Option<Export>,
    toast: Option<Toast>,
    volume: u32,
    step: u32,
    lost: u32,
    buttons: f32,
    buttons_at: Instant,
    backdrop: Backdrop,
    acrylic: Option<backdrop::Layer>,
    dirty: bool,
    fade: Option<Instant>,
    opacity: f32,
    parked: bool,
    restore: RECT,
    opts: cut::Opts,
    /// Export-Optionen offen, und was dort gerade eingetippt wird.
    panel: Option<extra::Panel>,
    /// Die Vorschau konnte nicht auf die gewaehlte Tonspur wechseln.
    track_fail: std::cell::Cell<bool>,
    /// Zuletzt gesetzte Lautstaerke der Vorschau.
    loud: std::cell::Cell<f64>,
    typing: Option<String>,
    crop: Option<extra::Cropping>,
    /// Ausschnitt beim Anfassen.
    held: edit::Rect4,
}

fn post<T>(hwnd: usize, msg: u32, v: T) {
    let p = Box::into_raw(Box::new(v));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

type Exported = (std::result::Result<(Vec<PathBuf>, cut::Done), String>, State);
type Found = (PathBuf, std::result::Result<(cut::Info, Vec<f64>), i32>);

/// Zahl der Vorschaubilder: etwa alle zwei Sekunden eines.
fn thumb_count(dur: f64) -> usize {
    ((dur / 2.0).ceil() as usize).clamp(1, 40)
}

impl App {
    fn hw(&self) -> usize {
        self.hwnd.0 as usize
    }

    // ---------- Dateien ----------

    /// Untersucht Dateien im Hintergrund und haengt sie der Reihe nach an.
    fn add(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        self.loading += files.len();
        let (hwnd, have, size) = (self.hw(), self.srcs.len() + self.loading - files.len(), (48.0 * self.dpi) as u32);
        std::thread::spawn(move || {
            let mut open = vec![];
            let mut next = have;
            for p in files {
                let r = cut::Src::open(&p);
                let found = match &r {
                    Ok(s) => Ok((s.info(), s.keys())),
                    Err(e) => Err(*e),
                };
                if let (Ok(s), Ok((i, _))) = (r, &found) {
                    open.push((next, s, i.dur));
                    next += 1;
                }
                post::<Found>(hwnd, WM_SOURCE, (p, found));
            }
            unsafe {
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            for (i, s, dur) in open {
                let n = thumb_count(dur);
                // Erst grob ueber die ganze Laenge, dann dazwischen.
                let mut order: Vec<usize> = (0..n).collect();
                order.sort_by_key(|k| k.trailing_zeros().min(3) as i32 * -1);
                for k in order {
                    if let Some(t) = s.thumb((k as f64 + 0.5) * dur / n as f64, size * 3, size) {
                        post(hwnd, WM_THUMB, (i, k, t));
                    }
                }
            }
        });
    }

    fn found(&mut self, (path, r): Found) {
        self.loading = self.loading.saturating_sub(1);
        self.dirty = true;
        let (info, keys) = match r {
            Ok(x) if x.0.dur > 0.0 => x,
            r => {
                log(|| format!("nicht lesbar {:?}: {}", r.map(|x| x.0), path.display()));
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                return self.toast(format!("{} {name}", tr("Lässt sich nicht öffnen:")));
            }
        };
        log(|| format!("{}: {info:?}, {} Keyframes bekannt", path.display(), keys.len()));
        let first = self.srcs.is_empty();
        if first {
            let t = format!("{} - Flick Video", path.file_name().unwrap_or_default().to_string_lossy());
            unsafe {
                let _ = SetWindowTextW(self.hwnd, &HSTRING::from(t));
            }
        }
        let n = thumb_count(info.dur);
        let clip = Clip { src: self.srcs.len(), a: 0.0, b: info.dur };
        self.srcs.push(Source { path, info, keys, thumbs: (0..n).map(|_| None).collect() });
        self.edit.change(|s| s.clips.push(clip));
        if first {
            self.edit.fresh();
            self.saved = self.edit.now.clone();
            self.view = self.fit();
            self.go(0.0);
        }
    }

    // ---------- Vorschau ----------

    fn player(&mut self, src: usize, to: f64) -> Option<usize> {
        if let Some(i) = self.players.iter().position(|p| p.src == src) {
            self.players[i].used = Instant::now();
            return Some(i);
        }
        if self.broken.contains(&src) {
            return None;
        }
        // Die am laengsten nicht gebrauchten schliessen.
        while self.players.len() >= OPEN {
            let now = self.edit.now.clips.get(self.cur).map(|c| c.src);
            let old = (0..self.players.len())
                .filter(|&i| Some(self.players[i].src) != now && Some(self.players[i].src) != self.shown)
                .min_by_key(|&i| self.players[i].used)
                .unwrap_or(0);
            self.players.remove(old);
        }
        self.gen += 1;
        let mut open = || -> Result<Video> {
            if self.gfx.video.is_none() {
                self.gfx.video = Some(video::Gpu::new(&self.gfx.dev)?);
            }
            let mgr = self.gfx.video.as_ref().map(|g| g.mgr.clone()).ok_or(Error::from(E_FAIL))?;
            Video::open(&mgr, self.hwnd, &self.srcs[src].path, self.gen, self.gain(), self.edit.now.mute, false)
        };
        match open() {
            Ok(v) => {
                let now = Instant::now();
                self.players.push(Player { src, gen: self.gen, v, pic: None, first: to, seek: None, fresh: false, got: None, later: None, look: now, used: now });
                Some(self.players.len() - 1)
            }
            Err(e) => {
                log(|| format!("Vorschau: {e}"));
                self.broken.push(src);
                None
            }
        }
    }

    fn frame_len(&self, src: usize) -> f64 {
        self.srcs[src].info.frame()
    }

    /// Geht an eine Stelle im Ergebnis und zeigt das Bild dort.
    fn go(&mut self, pos: f64) {
        let Some((i, t)) = self.edit.now.at(pos) else { return };
        self.pos = pos.clamp(0.0, self.edit.now.total());
        if i != self.cur || self.players.iter().any(|p| p.src != self.edit.now.clips[i].src) {
            self.hush(self.edit.now.clips[i].src);
        }
        self.cur = i;
        self.show(i, t);
        self.dirty = true;
    }

    fn show(&mut self, i: usize, t: f64) {
        let c = self.edit.now.clips[i];
        let f = self.frame_len(c.src);
        // Etwas hinter den Anfang des Bildes zielen, sonst kommt durch Rundung das vorige.
        let to = (t + f * 0.3).min(c.b - f * 0.5).max(c.a);
        let play = self.playing;
        let same = self.want.0 == c.src && self.want.1 == to && self.still.as_ref().is_some_and(|s| s.src == c.src);
        if !play && same && (self.broken.contains(&c.src) || self.players.iter().any(|p| p.src == c.src)) {
            return;
        }
        self.want = (c.src, to, Instant::now(), false);
        if !play {
            self.order(false);
        }
        if let Some(p) = self.player(c.src, to) {
            if play {
                self.players[p].seek(to);
            } else {
                self.players[p].seek_later(to);
            }
            if play && self.players[p].v.ready {
                unsafe {
                    let _ = self.players[p].v.engine.Play();
                }
            }
        }
    }

    /// Bestellt das gewuenschte Bild beim eigenen Decoder, schnell und klein oder in voller Groesse.
    fn order(&self, full: bool) {
        let (src, t) = (self.want.0, self.want.1);
        let size = if full { (4096, 4096) } else { ((self.size.0 as u32).clamp(320, 1280), (self.size.1 as u32).clamp(180, 720)) };
        let _ = self.stills.send(Job { path: self.srcs[src].path.clone(), src, t, full, size });
    }

    /// Haelt alle anderen Videos an.
    fn hush(&self, except: usize) {
        for p in self.players.iter().filter(|p| p.src != except) {
            unsafe {
                let _ = p.v.engine.Pause();
            }
        }
    }

    fn active(&self) -> Option<&Player> {
        let src = self.edit.now.clips.get(self.cur)?.src;
        self.players.iter().find(|p| p.src == src)
    }

    fn play(&mut self, on: bool) {
        if self.edit.now.clips.is_empty() || on == self.playing {
            return;
        }
        if on && self.broken.contains(&self.edit.now.clips[self.cur].src) {
            return self.toast(tr("Windows kann dieses Video nicht abspielen. Schneiden und Exportieren geht trotzdem.").into());
        }
        self.playing = on;
        if on && self.pos >= self.edit.now.total() - 0.06 {
            self.go(0.0);
        }
        let cur = self.edit.now.clips.get(self.cur).map(|c| c.src);
        if let Some(p) = self.players.iter_mut().find(|p| Some(p.src) == cur) {
            p.hurry();
        }
        if let Some(p) = self.active() {
            unsafe {
                let _ = if on { p.v.engine.Play() } else { p.v.engine.Pause() };
            }
        }
        if !on {
            // Genau auf dem Bild stehen bleiben, das zu sehen ist.
            self.pos = self.grid(self.pos);
        }
        unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS }) };
        self.dirty = true;
    }

    /// Rundet eine Stelle auf den Anfang ihres Bildes.
    fn grid(&self, pos: f64) -> f64 {
        let Some((i, t)) = self.edit.now.at(pos) else { return pos };
        let c = self.edit.now.clips[i];
        let f = self.frame_len(c.src);
        self.edit.now.start(i) + (((t + f * 0.05) / f).floor() * f).clamp(c.a, c.b) - c.a
    }

    fn media_event(&mut self, gen: usize, ev: i32, p1: u32, p2: u32) {
        let Some(i) = self.players.iter().position(|p| p.gen == gen) else { return };
        let active = self.active().is_some_and(|p| p.gen == gen);
        let playing = self.playing;
        if ev == MF_MEDIA_ENGINE_EVENT_ERROR.0 {
            let src = self.players[i].src;
            log(|| format!("Vorschau-Fehler {p1}, {p2:#x}: {}", self.srcs[src].path.display()));
            self.players.remove(i);
            self.broken.push(src);
            if active {
                self.playing = false;
            }
            self.dirty = true;
            return;
        }
        let p = &mut self.players[i];
        if ev == MF_MEDIA_ENGINE_EVENT_LOADEDDATA.0 || ev == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 {
            p.v.size = p.v.native_size();
            let was = std::mem::replace(&mut p.v.ready, p.v.size.0 > 0);
            if !was && p.v.ready {
                log(|| format!("Vorschau bereit {:?}", p.v.size));
                if self.edit.now.track.is_some_and(|t| t > 0) && self.srcs[p.src].info.tracks.len() > 1 {
                    self.track_fail.set(extra::switch_track(p, self.edit.now.track.unwrap_or(0)).is_err());
                }
                let to = p.first;
                p.seek(to);
                if active && playing {
                    unsafe {
                        let _ = p.v.engine.Play();
                    }
                }
            }
        } else if ev == MF_MEDIA_ENGINE_EVENT_FORMATCHANGE.0 {
            p.v.size = p.v.native_size();
        } else if ev == MF_MEDIA_ENGINE_EVENT_SEEKED.0 {
            p.seek_done();
        } else if ev == MF_MEDIA_ENGINE_EVENT_ENDED.0 && active && playing {
            self.advance();
        }
        self.dirty = true;
    }

    /// Das laufende Stueck ist zu Ende: weiter mit dem naechsten oder anhalten.
    fn advance(&mut self) {
        let i = self.cur + 1;
        let old = self.edit.now.clips[self.cur];
        let Some(&c) = self.edit.now.clips.get(i) else {
            self.play(false);
            self.pos = self.edit.now.total();
            return;
        };
        self.cur = i;
        self.pos = self.edit.now.start(i);
        if c.src == old.src && (c.a - old.b).abs() < 0.002 {
            return;
        }
        self.hush(c.src);
        let f = self.frame_len(c.src);
        // Schon vorbereitet?
        if let Some(p) = self.players.iter().find(|p| p.src == c.src && p.v.ready && p.seek.is_none() && p.fresh) {
            if (unsafe { p.v.engine.GetCurrentTime() } - c.a - f * 0.3).abs() < f {
                unsafe {
                    let _ = p.v.engine.Play();
                }
                return;
            }
        }
        self.show(i, c.a);
    }

    /// Liefert, wann wieder nachgesehen werden muss.
    fn update_video(&mut self) -> Option<Duration> {
        let mut wait = None;
        if self.playing {
            let now = self.active().filter(|p| p.v.ready && p.seek.is_none()).map(|p| (p.src, unsafe { p.v.engine.GetCurrentTime() }));
            if let Some((_, t)) = now {
                let c = self.edit.now.clips[self.cur];
                let pos = self.edit.now.start(self.cur) + (t - c.a).clamp(0.0, c.len());
                self.dirty |= (pos - self.pos).abs() > 0.01;
                self.pos = pos;
                if self.edit.now.fade != (0, 0) && (self.gain() - self.loud.get()).abs() > 0.01 {
                    self.apply_audio();
                }
                // Das naechste Stueck rechtzeitig oeffnen, damit es ohne Pause weitergeht.
                let next = self.edit.now.clips.get(self.cur + 1).copied();
                if let Some(n) = next.filter(|n| n.src != c.src && c.b - t < 2.0) {
                    let to = n.a + self.frame_len(n.src) * 0.3;
                    let ready = self.players.iter().any(|p| p.src == n.src);
                    if let Some(p) = self.player(n.src, to) {
                        let p = &mut self.players[p];
                        if ready && p.v.ready && p.seek.is_none() && (unsafe { p.v.engine.GetCurrentTime() } - to).abs() > 0.2 {
                            p.seek(to);
                        }
                    }
                }
                if t >= c.b - self.frame_len(c.src) * 0.25 {
                    self.advance();
                }
            }
            wait = Some(Duration::from_millis(3));
        }
        let active = self.edit.now.clips.get(self.cur).map(|c| c.src);
        for i in 0..self.players.len() {
            let p = &mut self.players[i];
            // Falls Windows das Ende eines Sprungs nicht meldet.
            if p.seek.as_ref().is_some_and(|s| s.at.elapsed() > Duration::from_secs(1)) {
                p.seek_done();
            }
            if !p.v.ready {
                continue;
            }
            if let Some((_, at)) = p.later {
                let left = REST.saturating_sub(at.elapsed());
                if left.is_zero() {
                    p.hurry();
                } else {
                    wait = Some(wait.map_or(left, |w| w.min(left)));
                }
            }
            if p.got.is_some() && p.seek.is_none() && p.later.is_none() && p.look.elapsed() > Duration::from_millis(200) {
                // Es kommt kein weiteres Bild, also war das waehrend des Sprungs schon das richtige.
                p.got = None;
                self.dirty |= !std::mem::replace(&mut p.fresh, true);
            }
            if p.seek.is_some() || p.later.is_none() && !p.fresh && p.look.elapsed() < Duration::from_secs(2) {
                wait = Some(wait.map_or(Duration::from_millis(4), |w: Duration| w.min(Duration::from_millis(4))));
            }
            let Some(at) = p.v.tick() else { continue };
            let (w, h) = p.v.size;
            if p.pic.as_ref().is_none_or(|x| (x.s.w, x.s.h) != (w, h)) {
                let Some(gpu) = &self.gfx.video else { continue };
                let pic = gpu.surface(&self.gfx.dev, w, h).and_then(|s| Ok(Picture { bmp: bitmap_from(&self.gfx.d2d, &s.tex, true)?, s }));
                match pic {
                    // Erst uebernehmen, wenn wirklich ein Bild darin liegt, sonst blitzt es schwarz.
                    Ok(pic) if pic.s.update(&p.v).is_ok() => {
                        log(|| format!("erstes Bild {w}x{h}"));
                        p.pic = Some(pic);
                    }
                    Ok(_) => continue,
                    Err(e) => {
                        log(|| format!("Videotextur: {e}"));
                        continue;
                    }
                }
            } else if p.pic.as_ref().is_none_or(|x| x.s.update(&p.v).is_err()) {
                continue;
            }
            // Das Bild kann auch eintreffen, bevor Windows meldet, dass der Sprung fertig ist.
            match &p.seek {
                Some(s) => p.got = Some((at - s.to).abs() < 0.1),
                None => p.fresh |= p.later.is_none(),
            }
            self.dirty = true;
        }
        if let Some(p) = self.players.iter().find(|p| Some(p.src) == active && p.pic.is_some() && (p.fresh || self.shown == active || self.shown.is_none())) {
            self.shown = Some(p.src);
            if p.fresh {
                self.still = None;
            }
        }
        if !self.playing && active == Some(self.want.0) && !self.want.3 && self.players.iter().all(|p| Some(p.src) != active || !p.fresh) {
            let hold = if self.broken.contains(&self.want.0) { REST } else { PATIENCE };
            let left = hold.saturating_sub(self.want.2.elapsed());
            if left.is_zero() {
                self.want.3 = true;
                self.order(true);
            } else {
                wait = Some(wait.map_or(left, |w| w.min(left)));
            }
        }
        wait
    }

    fn got_still(&mut self, (src, t, full, (w, h, px)): Shot) {
        let fresh = self.active().is_some_and(|p| p.fresh && p.src == src);
        if self.playing || fresh || self.edit.now.clips.get(self.cur).is_none_or(|c| c.src != src) {
            return;
        }
        if full {
            log(|| format!("eigenes Standbild {w}x{h} bei {t:.3}"));
        }
        self.still = Some(Still { src, px, w, h, bmp: None, full });
        self.dirty = true;
    }

    /// Grafikkarte weg, etwa nach einem Treiberupdate: alles neu anlegen, der Schnitt bleibt.
    fn check_gpu(&mut self) -> Result<()> {
        if let Some(e) = self.gfx.video.as_ref().and_then(|g| g.lost()) {
            self.lost += 1;
            log(|| format!("Grafikverbindung fuer Videos verloren: {e}"));
            if self.lost > 5 {
                return Err(e);
            }
            self.players.clear();
            self.gfx.video = None;
            self.go(self.pos);
        }
        Ok(())
    }

    fn rebuild(&mut self, e: Error) -> Result<()> {
        self.lost += 1;
        log(|| format!("Zeichnen: {e}"));
        if self.lost > 5 {
            return Err(e);
        }
        self.players.clear();
        self.shown = None;
        for t in self.srcs.iter_mut().flat_map(|s| s.thumbs.iter_mut()).flatten() {
            t.bmp = None;
        }
        if let Some(s) = &mut self.still {
            s.bmp = None;
        }
        self.gfx.release();
        self.gfx = Gfx::new(self.hwnd, self.size.0 as u32, self.size.1 as u32, self.dpi)?;
        self.go(self.pos);
        Ok(())
    }

    fn gain(&self) -> f64 {
        ((self.volume as f64 / 100.0).powi(2) * self.edit.now.loudness(self.pos)).min(1.0)
    }

    fn apply_audio(&self) {
        self.loud.set(self.gain());
        for p in &self.players {
            unsafe {
                let _ = p.v.engine.SetVolume(self.gain());
                let _ = p.v.engine.SetMuted(self.edit.now.mute);
            }
        }
    }

    // ---------- Zeitleiste ----------

    /// Ansicht, in der alles genau hineinpasst.
    fn fit(&self) -> (f32, f64) {
        let m = draw::SIDE * self.dpi;
        let gaps = self.edit.now.clips.len().saturating_sub(1) as f32 * draw::GAP * self.dpi;
        (m, ((self.size.0 - 2.0 * m - gaps).max(10.0) as f64 / self.edit.now.total().max(0.01)))
    }

    /// Linke und rechte Kante eines Stuecks in Pixeln.
    fn clip_x(&self, i: usize) -> (f32, f32) {
        let s = &self.edit.now;
        let l = self.view.0 + (s.start(i) * self.view.1) as f32 + i as f32 * draw::GAP * self.dpi;
        (l, l + (s.clips[i].len() * self.view.1) as f32)
    }

    fn pos_x(&self, pos: f64) -> f32 {
        let Some((i, t)) = self.edit.now.at(pos) else { return 0.0 };
        self.clip_x(i).0 + ((t - self.edit.now.clips[i].a) * self.view.1) as f32
    }

    fn x_pos(&self, x: i32) -> f64 {
        let s = &self.edit.now;
        for i in 0..s.clips.len() {
            let (l, r) = self.clip_x(i);
            if (x as f32) < r || i + 1 == s.clips.len() {
                return s.start(i) + ((x as f32 - l) as f64 / self.view.1).clamp(0.0, s.clips[i].len());
            }
        }
        0.0
    }

    /// Kante unter der Maus: Stueck und ob es seine linke ist.
    fn edge_at(&self, x: i32, y: i32) -> Option<(usize, bool)> {
        let (top, bottom) = self.clips_y();
        if (y as f32) < top || y as f32 > bottom {
            return None;
        }
        let reach = draw::GRIP * self.dpi;
        let x = x as f32;
        (0..self.edit.now.clips.len())
            .flat_map(|i| {
                let (l, r) = self.clip_x(i);
                // In sehr kurzen Stuecken muss die Mitte frei bleiben.
                let inner = reach.min((r - l) / 3.0);
                let (dl, dr) = (x - l, r - x);
                [((i, true), dl, (-reach..=inner).contains(&dl)), ((i, false), dr, (-reach..=inner).contains(&dr))]
            })
            .filter(|h| h.2)
            // Zwischen zwei Stuecken gilt das, auf dessen Seite die Maus steht.
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .map(|h| h.0)
    }

    fn clip_at(&self, x: i32, y: i32) -> Option<usize> {
        let (top, bottom) = self.clips_y();
        let hit = |i: &usize| {
            let (l, r) = self.clip_x(*i);
            (l..r).contains(&(x as f32))
        };
        (top..=bottom).contains(&(y as f32)).then(|| (0..self.edit.now.clips.len()).find(hit)).flatten()
    }

    fn trim(&mut self, x: i32) {
        let Drag::Trim(i, left, x0, view0) = self.drag else { return };
        let Some(old) = self.before.as_ref().map(|s| s.clips[i]) else { return };
        let src = &self.srcs[old.src];
        let f = src.info.frame();
        let free = (if left { old.a } else { old.b }) + (x - x0) as f64 / self.view.1;
        let mut t = (free / f).round() * f;
        self.on_key = false;
        if left {
            // Auf einem Keyframe laesst sich verlustfrei schneiden. Dort rastet der Anfang leicht ein, ausser mit Alt.
            let near = 7.0 * self.dpi as f64 / self.view.1;
            let j = src.keys.partition_point(|k| *k < free);
            let best = src.keys[j.saturating_sub(1)..(j + 1).min(src.keys.len())].iter().copied().min_by(|a, b| (a - free).abs().total_cmp(&(b - free).abs()));
            let wide = src.keys.len() < 2 || src.info.dur / src.keys.len() as f64 * self.view.1 > 16.0 * self.dpi as f64;
            if let Some(k) = best.filter(|k| wide && (k - free).abs() < near && !down(VK_MENU)) {
                t = k;
                self.on_key = true;
            }
        }
        // Wer wieder ganz an den Rand zieht, bekommt auch das letzte Bild.
        let c = if left { Clip { a: t.clamp(0.0, old.b - f), ..old } } else { Clip { b: if t > src.info.dur - f { src.info.dur } else { t.max(old.a + f) }, ..old } };
        if self.edit.now.clips[i] == c {
            return;
        }
        self.edit.now.clips[i] = c;
        // Nur die gezogene Kante soll sich bewegen, nicht alles andere.
        self.view.0 = view0 + if left { ((c.a - old.a) * self.view.1) as f32 } else { 0.0 };
        let start = self.edit.now.start(i);
        self.pos = if left { start } else { start + c.len() - f };
        self.cur = i;
        self.show(i, if left { c.a } else { c.b - f });
        self.dirty = true;
    }

    /// Setzt Anfang oder Ende des Stuecks auf die aktuelle Stelle.
    fn mark(&mut self, left: bool) {
        let Some((i, t)) = self.edit.now.at(self.pos) else { return };
        let f = self.frame_len(self.edit.now.clips[i].src);
        self.edit.change(|s| {
            let c = &mut s.clips[i];
            // Das gezeigte Bild gehoert in beiden Faellen noch dazu.
            if left { c.a = t.min(c.b - f) } else { c.b = (t + f).min(c.b) }
        });
        let start = self.edit.now.start(i);
        self.go(if left { start } else { start + self.edit.now.clips[i].len() - f });
    }

    /// Platz, an dem das gezogene Stueck landen wuerde, gezaehlt ohne das Stueck selbst.
    fn drop_at(&self, i: usize, x: i32) -> usize {
        (0..self.edit.now.clips.len()).filter(|&k| k != i && { let (l, r) = self.clip_x(k); (l + r) / 2.0 < x as f32 }).count()
    }

    /// Nach jeder Aenderung am Schnitt.
    fn changed(&mut self) {
        self.cur = self.cur.min(self.edit.now.clips.len().saturating_sub(1));
        self.apply_audio();
        self.go(self.pos.min(self.edit.now.total()));
    }

    // ---------- Befehle ----------

    fn press(&mut self, b: Btn) {
        if !self.enabled(b) {
            return;
        }
        match b {
            Btn::Play => self.play(!self.playing),
            Btn::Split => {
                let f = self.edit.now.clips.get(self.cur).map_or(0.04, |c| self.frame_len(c.src));
                let at = self.grid(self.pos);
                if self.edit.split(at, f) {
                    self.pos = at;
                    self.changed();
                }
            }
            Btn::Remove => {
                let i = self.cur;
                let at = self.edit.now.start(i);
                if self.edit.remove(i) {
                    self.pos = at;
                    self.changed();
                }
            }
            Btn::Rotate => {
                self.edit.change(|s| s.rot = (s.rot + 90) % 360);
                self.dirty = true;
            }
            Btn::Sound => self.open_panel(extra::Panel::Sound),
            Btn::Photo => self.photo(),
            Btn::Append => simple(self.hwnd, WM_PICK),
            Btn::Export => match &self.export {
                Some(e) => e.st.cancel.store(1, Ordering::Relaxed),
                None => self.make_plan(false),
            },
            Btn::More => {
                self.open_panel(extra::Panel::Export);
            }
            Btn::Crop => self.start_crop(),
            Btn::Ratio(i) => self.set_ratio(i),
            Btn::CropReset => self.reset_crop(),
            Btn::CropDone => self.end_crop(true),
        }
    }

    fn open_panel(&mut self, p: extra::Panel) {
        self.panel = (self.panel != Some(p)).then_some(p);
        (self.typing, self.toast, self.dirty) = (None, None, true);
    }

    fn toggle_sound(&mut self) {
        if !self.edit.now.clips.is_empty() {
            self.sound(|s| s.mute = !s.mute);
        }
    }

    fn enabled(&self, b: Btn) -> bool {
        match b {
            Btn::Append => true,
            Btn::Remove => self.edit.now.clips.len() > 1,
            Btn::Photo => self.shown.is_some() || self.still.is_some(),
            _ => !self.edit.now.clips.is_empty(),
        }
    }

    /// Sucht im Hintergrund die Keyframes zu allen Schnitten und prueft, ob die Clips zusammenpassen.
    fn make_plan(&mut self, share: bool) {
        if self.planning || self.dialog.is_some() || self.export.is_some() || self.edit.now.clips.is_empty() {
            return;
        }
        self.play(false);
        self.planning = true;
        let s = self.edit.now.clone();
        let segs: Vec<cut::Seg> = s.clips.iter().map(|c| cut::Seg { path: self.srcs[c.src].path.clone(), from: c.a, to: c.b }).collect();
        let hwnd = self.hw();
        (self.panel, self.typing) = (None, None);
        let want = cut::Want { rot: s.rot, mute: s.mute, crop: s.crop, opts: self.opts, share, track: s.track, gain: (100 + s.boost) as f64 / 100.0, fade: (s.fade.0 as f64, s.fade.1 as f64) };
        std::thread::spawn(move || post(hwnd, WM_PLAN, cut::plan(&segs, want)));
    }

    fn planned(&mut self, r: std::result::Result<cut::Plan, String>) {
        self.planning = false;
        self.dirty = true;
        let p = match r {
            Ok(p) => p,
            Err(e) => return self.toast(e),
        };
        log(|| format!("Plan: {p:?}"));
        if p.issues.is_empty() {
            let exact = p.force;
            self.plan = Some(p);
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_SAVE, WPARAM(exact as usize), LPARAM(0));
            }
            return;
        }
        let mut lines = p.issues.clone();
        let (title, buttons) = match (p.no_copy, p.no_exact) {
            (true, true) => (tr("Export nicht möglich"), vec![(tr("Verstanden"), Act::Cancel)]),
            (true, false) => {
                lines.push(tr("Neu kodieren passt alle Clips an den ersten an.").into());
                (tr("Wie exportieren?"), vec![(tr("Neu kodieren"), Act::Exact), (tr("Abbrechen"), Act::Cancel)])
            }
            _ => {
                lines.push(tr("Bildgenau kodiert neu. Das dauert länger, schneidet dafür genau wie gezeigt.").into());
                (tr("Wie exportieren?"), vec![(tr("Verlustfrei"), Act::Copy), (tr("Bildgenau"), Act::Exact), (tr("Abbrechen"), Act::Cancel)])
            }
        };
        self.plan = Some(p);
        self.dialog = Some(Dialog { title, lines, buttons });
    }

    fn act(&mut self, a: Act) {
        self.dialog = None;
        self.dirty = true;
        match a {
            Act::Copy | Act::Exact => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_SAVE, WPARAM((a == Act::Exact) as usize), LPARAM(0));
            },
            Act::Cancel => self.plan = None,
            Act::Close => self.quit(),
        }
    }

    /// Vorschlag fuer den Dateinamen: neben dem Original, mit Zusatz.
    fn suggestion(&self, ext: &str) -> PathBuf {
        let p = self.edit.now.clips.first().map(|c| self.srcs[c.src].path.clone()).unwrap_or_default();
        let stem = format!("{} ({})", p.file_stem().unwrap_or_default().to_string_lossy(), tr("bearbeitet"));
        photo::free_name(p.parent().unwrap_or(Path::new(".")), &stem, ext)
    }

    fn start_export(&mut self, to: PathBuf, exact: bool) {
        let Some(p) = self.plan.take() else { return };
        // Flick oder dieses Programm haben das Original noch offen. Es soll ohnehin nie veraendert werden.
        if self.srcs.iter().any(|s| same_file(&s.path, &to)) {
            return self.toast(tr("Das Original lässt sich nicht überschreiben. Bitte einen anderen Namen wählen.").into());
        }
        let (share, tell) = (p.want.share, p.want.opts.limit > 0 || p.force);
        let st = Arc::new(cut::Status::default());
        let (hwnd, s, state) = (self.hw(), st.clone(), self.edit.now.clone());
        log(|| format!("Export nach {}, bildgenau: {exact}", to.display()));
        let thread = std::thread::spawn(move || {
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            let t = Instant::now();
            let all: Vec<(&cut::Plan, PathBuf)> = if p.parts.is_empty() {
                vec![(&p, to.clone())]
            } else {
                // "Name.mp4" wird zu "Name 1.mp4", "Name 2.mp4" und so weiter, ohne Vorhandenes zu ersetzen.
                let (dir, stem) = (to.parent().unwrap_or(Path::new(".")).to_path_buf(), to.file_stem().unwrap_or_default().to_string_lossy().into_owned());
                let ext = |q: &cut::Plan| if exact || q.force { q.ext_exact.clone() } else { q.ext_copy.clone() };
                p.parts.iter().enumerate().map(|(i, q)| (q, photo::free_name(&dir, &format!("{stem} {}", i + 1), &ext(q)))).collect()
            };
            s.files.store(all.len() as i32, Ordering::Relaxed);
            let mut done: Vec<PathBuf> = vec![];
            let mut r = Ok(cut::Done::default());
            for (q, to) in all {
                s.progress.store(0, Ordering::Relaxed);
                // Unter fremder Endung schreiben: So zeigt Flick keine halbfertige Datei, und bei einem Fehler bleibt nichts zurueck.
                let mut name = to.file_name().unwrap_or_default().to_os_string();
                name.push(".part");
                let part = long::exact(&to.with_file_name(name));
                r = cut::run(q, exact || q.force, &part, &s)
                    .and_then(|d| std::fs::rename(&part, long::exact(&to)).map(|_| d).map_err(|e| e.to_string()));
                if r.is_err() {
                    let _ = std::fs::remove_file(&part);
                    break;
                }
                done.push(to);
                s.done.fetch_add(1, Ordering::Relaxed);
            }
            let r = r.map(|d| {
                log(|| format!("exportiert in {:?} {}, {} Dateien", t.elapsed(), d.enc, done.len()));
                (done, d)
            });
            post::<Exported>(hwnd, WM_EXPORTED, (r, state));
        });
        self.export = Some(Export { st, thread: Some(thread), shown: 0, share, tell });
        self.dirty = true;
    }

    fn exported(&mut self, (r, state): Exported) {
        let (share, tell) = self.export.take().map_or((false, false), |e| (e.share, e.tell));
        self.dirty = true;
        match r {
            Ok((files, d)) => {
                let enc = d.enc;
                let Some(p) = files.first().cloned() else { return };
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                let mut text = if share {
                    if let Err(e) = shell::copy_files(self.hwnd, &files) {
                        log(|| format!("Zwischenablage: {e}"));
                        return self.toast(tr("Die Zwischenablage ist gerade belegt. Bitte noch einmal versuchen.").into());
                    }
                    format!("{}\n{}", tr("Kopiert"), tr("Mit Strg+V in einen Chat oder Ordner einfügen"))
                } else {
                    self.saved = state;
                    let what = if files.len() > 1 { format!("{} {}", files.len(), tr("Dateien")) } else { name.into_owned() };
                    format!("{} {what}\n{}", tr("Gespeichert:"), tr("Klick zeigt die Datei im Explorer"))
                };
                if tell && files.len() == 1 {
                    let mb = d.size as f64 / 1e6;
                    let mut t = format!("{} MB", cut::comma(mb, if mb < 10.0 { 2 } else { 1 }));
                    if d.dim.0 > 0 {
                        t = format!("{t}, {} × {}", d.dim.0, d.dim.1);
                    }
                    text = format!("{text}\n{t}");
                }
                // Der Notnagel ist deutlich aelter und braucht mehr Platz, das soll nicht unbemerkt bleiben.
                let text = if enc == "mpeg4" { format!("{text}\n{}", tr("Kein Encoder für H.264 oder HEVC gefunden, deshalb in MPEG-4.")) } else { text };
                self.toast = Some(Toast { text, at: Instant::now(), file: Some(p) });
            }
            Err(e) if e.is_empty() => self.toast(tr("Export abgebrochen").into()),
            Err(e) => self.toast(format!("{}\n{e}", tr("Export fehlgeschlagen"))),
        }
    }

    fn photo(&mut self) {
        let go = |a: &Self| -> Result<(photo::Pixels, usize)> {
            if let Some(s) = &a.still {
                if s.full {
                    return Ok((photo::from_bgra(s.w, s.h, &s.px), s.src));
                }
                // Zu sehen ist gerade nur ein kleines Bild, fuers Foto das richtige holen.
                let px = cut::Src::open(&a.srcs[s.src].path).ok().and_then(|o| o.still(a.want.1, 4096, 4096));
                let (w, h, px) = px.ok_or(Error::from(E_FAIL))?;
                return Ok((photo::from_bgra(w, h, &px), s.src));
            }
            let src = a.shown.ok_or(Error::from(E_FAIL))?;
            let p = a.players.iter().find(|p| p.src == src).and_then(|p| p.pic.as_ref()).ok_or(Error::from(E_FAIL))?;
            let _lock = p.s.lock();
            Ok((photo::read(&a.gfx.dev, &a.gfx.ctx, &p.s.tex)?, src))
        };
        let part = |src| self.part_of(src);
        let (px, src) = match go(self) {
            Ok(x) => x,
            Err(e) => {
                log(|| format!("Foto: {e}"));
                return self.toast(tr("Speichern fehlgeschlagen").into());
            }
        };
        let t = self.edit.now.at(self.pos).map_or(0.0, |x| x.1);
        let p = &self.srcs[src].path;
        let stem = format!("{} {}", p.file_stem().unwrap_or_default().to_string_lossy(), clock(t, true).replace([':', ','], "-").replace('.', "-"));
        let (dir, rot, hwnd) = (p.parent().unwrap_or(Path::new(".")).to_path_buf(), (self.edit.now.rot + if self.still.is_some() { 0 } else { self.fix(src) }) % 360, self.hw());
        let part = part(src);
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let to = photo::free_name(&dir, &stem, "png");
            let r = photo::save(&photo::cropped(photo::turned(px, rot), part), &to);
            post(hwnd, WM_PHOTO, r.map(|_| to).map_err(|e| e.message().to_string()));
        });
    }

    /// Drehung, die schon im Original steht, von Windows aber nicht angewendet wurde.
    fn fix(&self, src: usize) -> u32 {
        let i = &self.srcs[src].info;
        let Some(p) = self.players.iter().find(|p| p.src == src) else { return 0 };
        let (w, h) = p.v.size;
        if i.rot % 180 != 0 && w != h && (w > h) != (i.w > i.h) { i.rot } else { 0 }
    }

    fn toast(&mut self, text: String) {
        self.toast = Some(Toast { text, at: Instant::now(), file: None });
        self.dirty = true;
    }

    fn step_by(&mut self, d: f64) {
        self.play(false);
        let p = self.grid(self.pos + d);
        self.go(p);
    }

    fn frame_step(&mut self, n: f64) {
        let f = self.edit.now.clips.get(self.cur).map_or(0.04, |c| self.frame_len(c.src));
        self.play(false);
        // Mitten ins naechste Bild zielen, damit Rundung keines ueberspringt.
        let p = self.grid((self.grid(self.pos) + (n + 0.3) * f).min(self.edit.now.total() - 0.3 * f));
        self.go(p);
    }

    fn key(&mut self, vk: u16) -> bool {
        let (ctrl, shift) = (down(VK_CONTROL), down(VK_SHIFT));
        let k = VIRTUAL_KEY(vk);
        if let Some(d) = &self.dialog {
            match k {
                VK_ESCAPE => self.act(Act::Cancel),
                VK_RETURN => {
                    let a = d.buttons[0].1;
                    self.act(a);
                }
                _ => {}
            }
            return true;
        }
        if self.drag != Drag::None {
            return true;
        }
        if self.panel.is_some() && self.panel_key(k) {
            return true;
        }
        if self.crop.is_some() {
            match k {
                VK_ESCAPE => self.end_crop(false),
                VK_RETURN | VK_C => self.end_crop(true),
                // Spulen geht weiter, am Schnitt aendert sich hier nichts.
                VK_SPACE | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_A | VK_D | VK_W | VK_S | VK_HOME | VK_END if !ctrl => return self.move_key(k, shift),
                _ => {}
            }
            return true;
        }
        if !ctrl && self.move_key(k, shift) {
            return true;
        }
        match k {
            VK_SPACE => self.press(Btn::Play),
            VK_C if ctrl => self.make_plan(true),
            VK_C => self.press(Btn::Crop),
            VK_E if !ctrl => self.press(Btn::More),
            VK_S if ctrl && self.export.is_none() => self.press(Btn::Export),
            VK_S if ctrl => {}
            VK_Z if ctrl && shift => self.history(false),
            VK_Z if ctrl => self.history(true),
            VK_Y if ctrl => self.history(false),
            VK_O if ctrl => self.press(Btn::Append),
            VK_T if !ctrl => self.press(Btn::Split),
            VK_DELETE | VK_BACK => self.press(Btn::Remove),
            VK_R if !ctrl => self.press(Btn::Rotate),
            VK_M if !ctrl => self.toggle_sound(),
            VK_P if !ctrl => self.press(Btn::Photo),
            VK_I if !ctrl => self.mark(true),
            VK_O => self.mark(false),
            VK_ESCAPE => close(self.hwnd),
            _ => return false,
        }
        true
    }

    /// Abspielen, Spulen und Lautstaerke.
    fn move_key(&mut self, k: VIRTUAL_KEY, shift: bool) -> bool {
        let step = self.step as f64;
        match k {
            VK_SPACE => self.press(Btn::Play),
            VK_LEFT | VK_A => self.frame_step(-1.0),
            VK_RIGHT | VK_D => self.frame_step(1.0),
            VK_UP | VK_DOWN if shift => self.change_volume(if k == VK_UP { 5 } else { -5 }),
            VK_UP | VK_W => self.step_by(step),
            VK_DOWN | VK_S => self.step_by(-step),
            VK_HOME => self.step_by(f64::MIN),
            VK_END => self.step_by(f64::MAX),
            _ => return false,
        }
        true
    }

    fn history(&mut self, back: bool) {
        if if back { self.edit.undo() } else { self.edit.redo() } {
            self.changed();
        }
    }

    fn change_volume(&mut self, d: i32) {
        self.volume = (self.volume as i32 + d).clamp(0, 100) as u32;
        self.apply_audio();
        self.toast(format!("{} {} %", tr("Lautstärke"), self.volume));
    }

    fn wheel(&mut self, delta: i32) {
        self.wheel += delta;
        let n = self.wheel / 120;
        self.wheel -= n * 120;
        if n == 0 || self.dialog.is_some() || self.drag != Drag::None || self.edit.now.clips.is_empty() {
            return;
        }
        if self.panel == Some(extra::Panel::Sound) && self.on_panel(self.mouse.0, self.mouse.1) {
            self.pick(extra::Pick::Boost(n * 10));
        } else if down(VK_SHIFT) {
            self.change_volume(n * 5);
        } else if down(VK_CONTROL) {
            self.frame_step(-n as f64);
        } else {
            // Wie auf Flicks Zeitleiste: hoch spult vor.
            self.step_by(n as f64 * self.step as f64);
        }
    }

    // ---------- Maus ----------

    fn left_down(&mut self, x: i32, y: i32, double: bool) {
        unsafe { SetCapture(self.hwnd) };
        self.mouse = (x, y);
        self.dirty = true;
        self.drag = if let Some(i) = self.button_at(x, y) {
            Drag::Window(i)
        } else if self.dialog.is_some() {
            self.dialog_at(x, y).map_or(Drag::None, Drag::Dialog)
        } else if self.toast.as_ref().is_some_and(|t| t.file.is_some()) && self.on_toast(x, y) {
            Drag::Toast
        } else if self.on_panel(x, y) {
            self.pick_at(x, y).map_or(Drag::None, Drag::Pick)
        } else if let Some(b) = self.ctl_at(x, y) {
            Drag::Ctl(b)
        } else if self.panel.is_some() {
            // Ein Klick daneben schliesst nur die Optionen.
            (self.panel, self.typing) = (None, None);
            Drag::None
        } else if let Some(s) = self.crop_at(x, y) {
            self.grab_crop(s, x, y)
        } else if self.crop.is_some() && y as f32 >= self.panel_y() {
            self.play(false);
            self.go(self.grid(self.x_pos(x)));
            Drag::Scrub
        } else if let Some((i, left)) = self.edge_at(x, y) {
            self.play(false);
            self.before = Some(self.edit.now.clone());
            self.view = self.fit();
            Drag::Trim(i, left, x, self.view.0)
        } else if y as f32 >= self.panel_y() {
            if self.edit.now.clips.is_empty() {
                Drag::None
            } else {
                // Ein Klick springt immer hin. Mit mehreren Stuecken verschiebt Ziehen das Stueck, darueber wird gespult.
                let body = self.clip_at(x, y).filter(|_| self.edit.now.clips.len() > 1);
                if y as f32 <= self.clips_y().1 + 6.0 * self.dpi {
                    if body.is_none() {
                        self.play(false);
                    }
                    self.go(self.grid(self.x_pos(x)));
                    body.map_or(Drag::Scrub, |i| Drag::Body(i, x, false))
                } else {
                    Drag::None
                }
            }
        } else if double {
            self.press_button(1);
            Drag::None
        } else {
            Drag::Press(x, y)
        };
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if (x, y) == self.mouse {
            return;
        }
        self.mouse = (x, y);
        if !self.tracking {
            let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
            self.tracking = unsafe { TrackMouseEvent(&mut t) }.is_ok();
        }
        self.dirty = true;
        match self.drag {
            Drag::Press(px, py) if (x - px).abs() > 4 || (y - py).abs() > 4 => {
                self.drag = Drag::None;
                unsafe {
                    let _ = ReleaseCapture();
                    let mut p = POINT { x: px, y: py };
                    let _ = ClientToScreen(self.hwnd, &mut p);
                    let l = LPARAM(((p.y as isize & 0xffff) << 16) | (p.x as isize & 0xffff));
                    let _ = PostMessageW(Some(self.hwnd), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), l);
                }
            }
            Drag::Scrub => self.go(self.grid(self.x_pos(x))),
            Drag::Trim(..) => self.trim(x),
            Drag::Crop(sx, sy, x0, y0) => self.pull_crop((sx, sy), x - x0, y - y0),
            Drag::Body(i, x0, moved) => self.drag = Drag::Body(i, x0, moved || (x - x0).abs() > (6.0 * self.dpi) as i32),
            _ => {}
        }
    }

    fn left_up(&mut self, cancelled: bool) {
        let was = std::mem::replace(&mut self.drag, Drag::None);
        unsafe {
            let _ = ReleaseCapture();
        }
        let (x, y) = self.mouse;
        self.dirty = true;
        self.view_at = Instant::now();
        match was {
            Drag::Trim(i, left, ..) => {
                if let Some(old) = self.before.take() {
                    self.edit.keep(old);
                }
                self.on_key = false;
                let f = self.frame_len(self.edit.now.clips[i].src);
                let start = self.edit.now.start(i);
                self.go(if left { start } else { start + self.edit.now.clips[i].len() - f });
            }
            _ if cancelled => {}
            Drag::Press(..) if self.edit.now.clips.is_empty() => self.press(Btn::Append),
            Drag::Press(..) => self.press(Btn::Play),
            Drag::Window(i) if self.button_at(x, y) == Some(i) => self.press_button(i),
            Drag::Ctl(b) if self.ctl_at(x, y) == Some(b) => self.press(b),
            Drag::Pick(p) if self.pick_at(x, y) == Some(p) => self.pick(p),
            Drag::Dialog(i) if self.dialog_at(x, y) == Some(i) => {
                if let Some(a) = self.dialog.as_ref().and_then(|d| d.buttons.get(i)).map(|b| b.1) {
                    self.act(a);
                }
            }
            Drag::Toast => {
                if let Some(p) = self.toast.take().and_then(|t| t.file) {
                    shell::reveal(&p);
                }
            }
            Drag::Body(i, _, true) => {
                let to = self.drop_at(i, x);
                if self.edit.shift(i, to) {
                    self.pos = self.edit.now.start(to);
                    self.changed();
                }
            }
            _ => {}
        }
    }

    // ---------- Fenster ----------

    /// 0 = Minimieren, 1 = Maximieren, 2 = Schliessen. Die Flaeche reicht bis in die Fensterecke.
    fn button_at(&self, x: i32, y: i32) -> Option<usize> {
        let k = self.dpi;
        let left = self.size.0 - (3.0 * draw::BTN_W + draw::BTN_M) * k;
        if !self.near_buttons() || x < left as i32 || y < 0 || y as f32 > (draw::BTN_H + draw::BTN_M + 3.0) * k {
            return None;
        }
        Some((((x as f32 - left) / (draw::BTN_W * k)) as usize).min(2))
    }

    fn near_buttons(&self) -> bool {
        let (x, y) = (self.mouse.0 as f32, self.mouse.1 as f32);
        matches!(self.drag, Drag::None | Drag::Window(_)) && x >= self.size.0 - 260.0 * self.dpi && y >= 0.0 && y <= 110.0 * self.dpi
    }

    fn press_button(&mut self, i: usize) {
        let sys = |c: u32| unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0));
        };
        match i {
            0 => sys(SC_MINIMIZE),
            1 if unsafe { IsZoomed(self.hwnd).as_bool() } => sys(SC_RESTORE),
            1 => sys(SC_MAXIMIZE),
            _ => close(self.hwnd),
        }
    }

    fn resized(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w as f32, h as f32) == self.size {
            return;
        }
        if let Err(e) = self.gfx.resize(w, h) {
            log(|| format!("Groesse aendern: {e}"));
            return;
        }
        self.size = (w as f32, h as f32);
        self.view = self.fit();
        self.frame();
    }

    /// Ein Durchlauf ausserhalb der Hauptschleife.
    fn frame(&mut self) {
        self.pump();
        if self.dirty {
            let _ = self.render();
        }
    }

    fn minimized(&mut self, on: bool) {
        if on && self.playing {
            self.play(false);
            self.parked = true;
        } else if !on && std::mem::take(&mut self.parked) {
            self.play(true);
        }
    }

    /// Schliessen, notfalls mit Rueckfrage. true: Das Fenster darf zu.
    fn may_close(&mut self) -> bool {
        let busy = self.export.is_some();
        if !busy && (self.edit.now == self.saved || self.srcs.is_empty()) {
            return true;
        }
        self.play(false);
        let text = if busy { tr("Der Export läuft noch und wird abgebrochen.") } else { tr("Die Änderungen gehen dabei verloren. Das Original bleibt unverändert.") };
        let title = if busy { tr("Schließen") } else { tr("Ohne Export schließen?") };
        self.dialog = Some(Dialog { title, lines: vec![text.into()], buttons: vec![(tr("Schließen"), Act::Close), (tr("Zurück"), Act::Cancel)] });
        self.dirty = true;
        false
    }

    fn save(&self) {
        unsafe {
            let max = IsZoomed(self.hwnd).as_bool();
            set_setting(w!("Maximized"), max as u32);
            let mut r = self.restore;
            if !max && !IsIconic(self.hwnd).as_bool() {
                let _ = GetWindowRect(self.hwnd, &mut r);
            }
            for (k, v) in [(w!("X"), r.left), (w!("Y"), r.top), (w!("W"), r.right - r.left), (w!("H"), r.bottom - r.top)] {
                set_setting(k, v as u32);
            }
            set_setting(w!("Volume"), self.volume);
        }
    }

    fn quit(&mut self) -> ! {
        self.save();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        // Der Export raeumt seine angefangene Datei selbst weg.
        if let Some(mut e) = self.export.take() {
            e.st.cancel.store(1, Ordering::Relaxed);
            let t = Instant::now();
            if let Some(h) = e.thread.take() {
                while !h.is_finished() && t.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        log(|| "Ende".into());
        unsafe { ExitProcess(0) }
    }

    /// Erledigt Zeitgesteuertes und liefert, wann es weitergeht.
    fn pump(&mut self) -> Option<Duration> {
        crash::alive();
        let mut wait = self.update_video();
        let mut need = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));
        if let Some(t) = self.fade {
            let k = (t.elapsed().as_secs_f32() / 0.15).min(1.0);
            self.opacity = 1.0 - (1.0 - k).powi(3);
            if let Some(l) = &self.acrylic {
                l.set_opacity(self.opacity);
            }
            if k >= 1.0 {
                self.fade = None;
            }
            self.dirty = true;
            need(Duration::ZERO);
        }
        // Fensterknoepfe weich ein- und ausblenden.
        let goal = if self.near_buttons() { 1.0 } else { 0.0 };
        let dt = self.buttons_at.elapsed().as_secs_f32().min(0.034);
        self.buttons_at = Instant::now();
        if self.buttons != goal {
            self.buttons += (goal - self.buttons) * (1.0 - (-dt * 16.0).exp());
            if (goal - self.buttons).abs() < 0.01 {
                self.buttons = goal;
            }
            self.dirty = true;
            need(Duration::ZERO);
        }
        // Die Zeitleiste gleitet in die passende Groesse, aber nie unter der ziehenden Hand.
        let fit = self.fit();
        if self.view != fit && !matches!(self.drag, Drag::Trim(..)) {
            let k = 1.0 - (-self.view_at.elapsed().as_secs_f32().min(0.034) * 18.0).exp();
            self.view.0 += (fit.0 - self.view.0) * k;
            self.view.1 += (fit.1 - self.view.1) * k as f64;
            if (fit.0 - self.view.0).abs() < 0.3 && ((fit.1 - self.view.1) * self.edit.now.total()).abs() < 0.5 {
                self.view = fit;
            }
            self.dirty = true;
            need(Duration::ZERO);
        }
        self.view_at = Instant::now();
        if let Some(e) = &mut self.export {
            let p = e.st.shown();
            self.dirty |= p != e.shown;
            e.shown = p;
            need(Duration::from_millis(100));
        }
        if let Some(t) = &self.toast {
            let left = t.hold().saturating_sub(t.at.elapsed());
            if left.is_zero() {
                self.toast = None;
                self.dirty = true;
            } else {
                need(left);
            }
        }
        wait
    }
}

impl Player {
    /// Solange ein Sprung laeuft, zaehlt nur das neueste Ziel, sonst staut es sich.
    fn seek(&mut self, to: f64) {
        self.first = to;
        self.later = None;
        if !self.v.ready {
            return;
        }
        let more = self.seek.is_some();
        let at = self.seek.as_ref().map_or_else(Instant::now, |s| s.at);
        if !more {
            if let Err(e) = unsafe { self.v.engine.SetCurrentTime(to) } {
                log(|| format!("springen: {e}"));
                return;
            }
        }
        self.fresh = false;
        self.got = None;
        self.look = Instant::now();
        self.seek = Some(Seek { to, at, more });
    }

    /// Springt erst, wenn die Stelle eine Weile gleich bleibt.
    fn seek_later(&mut self, to: f64) {
        self.first = to;
        self.fresh = false;
        if self.v.ready {
            self.later = Some((to, Instant::now()));
        }
    }

    fn hurry(&mut self) {
        if let Some((to, _)) = self.later {
            self.seek(to);
        }
    }

    fn seek_done(&mut self) {
        self.look = Instant::now();
        let Some(s) = self.seek.take() else { return };
        log(|| format!("Sprung nach {:.3} in {:?}, Bild schon da: {:?}", s.to, s.at.elapsed(), self.got));
        if self.later.is_some() {
            return;
        }
        if s.more {
            self.seek(s.to);
        } else if self.got == Some(true) {
            self.got = None;
            self.fresh = true;
        }
    }
}

/// Dekodiert einzelne Bilder. Es zaehlt immer nur der neueste Auftrag.
fn still_thread(hwnd: usize) -> std::sync::mpsc::Sender<Job> {
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    std::thread::spawn(move || {
        // Beim Ziehen ueber mehrere Stuecke soll nicht jedes Mal neu geoeffnet werden.
        let mut open: Vec<(PathBuf, cut::Src)> = Vec::new();
        let (mut small, mut large) = (Vec::new(), Vec::new());
        let mut next = None;
        while let Some(mut job) = next.take().or_else(|| rx.recv().ok()) {
            while let Ok(j) = rx.try_recv() {
                job = j;
            }
            if let Some(i) = open.iter().position(|o| o.0 == job.path) {
                let o = open.remove(i);
                open.push(o);
            } else {
                if open.len() >= 2 {
                    open.remove(0);
                }
                let Ok(s) = cut::Src::open(&job.path) else { continue };
                open.push((job.path.clone(), s));
            }
            let Some((_, src)) = open.last() else { continue };
            let began = Instant::now();
            while next.is_none() {
                match src.scrub(job.t, job.full, job.size, if job.full { &mut large } else { &mut small }) {
                    cut::Step::Near(px) => post::<Shot>(hwnd, WM_STILL, (job.src, job.t, false, px)),
                    cut::Step::Exact(px) => {
                        if began.elapsed() > Duration::from_millis(150) {
                            log(|| format!("Bild bei {:.3} nach {:?}", job.t, began.elapsed()));
                        }
                        post::<Shot>(hwnd, WM_STILL, (job.src, job.t, job.full, px));
                        break;
                    }
                    cut::Step::Failed => {
                        log(|| format!("kein Bild bei {:.3}", job.t));
                        break;
                    }
                    cut::Step::Working => {}
                }
                next = rx.try_recv().ok();
            }
            large = Vec::new();
        }
    });
    tx
}

/// Zeitangabe, auf Wunsch mit Hundertsteln.
fn clock(s: f64, fine: bool) -> String {
    let c = if fine { (s * 100.0 + 0.001).floor() as u64 } else { s as u64 * 100 };
    let (h, m, sec, c) = (c / 360000, c / 6000 % 60, c / 100 % 60, c % 100);
    let t = if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") };
    match (fine, lang::german()) {
        (false, _) => t,
        (_, true) => format!("{t},{c:02}"),
        _ => format!("{t}.{c:02}"),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let low = |p: &Path| std::fs::canonicalize(long::exact(p)).unwrap_or(p.into()).to_string_lossy().to_lowercase();
    low(a) == low(b)
}

fn down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

fn simple(hwnd: HWND, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
    }
}

fn close(hwnd: HWND) {
    simple(hwnd, WM_CLOSE);
}

/// Das Symbol aus der exe in einer der Groessen, die Windows gerade benutzt.
unsafe fn icon(inst: HINSTANCE, size: SYSTEM_METRICS_INDEX) -> HICON {
    let n = GetSystemMetrics(size);
    LoadImageW(Some(inst), PCWSTR(1 as *const u16), IMAGE_ICON, n, n, LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default()
}

unsafe fn monitor(m: HMONITOR) -> MONITORINFO {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(m, &mut mi);
    mi
}

/// Rahmenloses Fenster, das sich trotzdem an allen Kanten ziehen laesst.
unsafe fn hit_test(hwnd: HWND, l: LPARAM, dpi: f32) -> u32 {
    if IsZoomed(hwnd).as_bool() {
        return HTCLIENT;
    }
    let (x, y) = xy(l);
    let mut r = RECT::default();
    let _ = GetWindowRect(hwnd, &mut r);
    let e = (6.0 * dpi) as i32;
    let (le, ri, to, bo) = (x < r.left + e, x >= r.right - e, y < r.top + e, y >= r.bottom - e);
    match (le, ri, to, bo) {
        (true, _, true, _) => HTTOPLEFT,
        (_, true, true, _) => HTTOPRIGHT,
        (true, _, _, true) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (true, ..) => HTLEFT,
        (_, true, ..) => HTRIGHT,
        (_, _, true, _) => HTTOP,
        (_, _, _, true) => HTBOTTOM,
        _ => HTCLIENT,
    }
}

fn xy(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    match msg {
        // Die ganze Fensterflaeche gehoert uns, es gibt keinen Rahmen.
        WM_NCCALCSIZE if w.0 != 0 => {
            if IsZoomed(hwnd).as_bool() {
                let rc = &mut *(l.0 as *mut RECT);
                *rc = monitor(MonitorFromRect(rc, MONITOR_DEFAULTTONEAREST)).rcWork;
            }
            return LRESULT(0);
        }
        // Ohne Titelleiste wuerde Windows beim Maximieren die Taskleiste verdecken.
        WM_GETMINMAXINFO => {
            let mi = &mut *(l.0 as *mut MINMAXINFO);
            let m = monitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
            let (a, f) = (m.rcWork, m.rcMonitor);
            let k = if p.is_null() { 1.0 } else { (*p).dpi };
            mi.ptMaxPosition = POINT { x: a.left - f.left, y: a.top - f.top };
            mi.ptMaxSize = POINT { x: a.right - a.left, y: a.bottom - a.top };
            mi.ptMinTrackSize = POINT { x: (draw::MIN.0 * k) as i32, y: (draw::MIN.1 * k) as i32 };
            return LRESULT(0);
        }
        // Acryl auch dann behalten, wenn ein anderes Fenster aktiv ist.
        WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1)),
        _ if p.is_null() => return DefWindowProcW(hwnd, msg, w, l),
        WM_ENTERSIZEMOVE => {
            SetTimer(Some(hwnd), TICK, 10, None);
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            let _ = KillTimer(Some(hwnd), TICK);
            return LRESULT(0);
        }
        // Dialoge lassen weiter Nachrichten durch. Deshalb hier keine Referenz auf App behalten.
        WM_SAVE => {
            let exact = w.0 != 0;
            let Some(ext) = (*p).plan.as_ref().map(|p| if exact { p.ext_exact.clone() } else { p.ext_copy.clone() }) else { return LRESULT(0) };
            let to = (*p).suggestion(&ext);
            if (*p).plan.as_ref().is_some_and(|p| p.want.share) {
                let dir = shell::clip_dir();
                let _ = std::fs::create_dir_all(&dir);
                let stem = to.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                (*p).start_export(photo::free_name(&dir, &stem, &ext), exact);
                return LRESULT(0);
            }
            SetTimer(Some(hwnd), TICK, 15, None);
            let r = shell::ask_save(hwnd, &to, &ext);
            let _ = KillTimer(Some(hwnd), TICK);
            match r {
                Ok(Some(to)) => (*p).start_export(to, exact),
                Ok(None) => (*p).plan = None,
                // Der Dialog kommt mit manchen Ordnern nicht zurecht, etwa mit sehr langen Pfaden.
                Err(e) => {
                    log(|| format!("Speichern-Dialog: {e}"));
                    (*p).start_export(to, exact);
                }
            }
            return LRESULT(0);
        }
        WM_PICK => {
            SetTimer(Some(hwnd), TICK, 15, None);
            let v = shell::pick_files(Some(hwnd), true);
            let _ = KillTimer(Some(hwnd), TICK);
            (*p).add(v);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let a = &mut *p;
            a.dpi = (w.0 & 0xffff) as f32 / 96.0;
            if let Ok(t) = text_format(&a.gfx.dwrite, 14.0 * a.dpi) {
                a.gfx.text = t;
            }
            let r = *(l.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            return LRESULT(0);
        }
        _ => {}
    }
    let app = &mut *p;
    match msg {
        WM_MOUSEWHEEL => app.wheel((w.0 >> 16) as i16 as i32),
        // Erst beim Loslassen schliessen, sonst landet der Klick im Fenster darunter.
        WM_MBUTTONDOWN => {
            SetCapture(hwnd);
        }
        WM_MBUTTONUP => {
            let _ = ReleaseCapture();
            if down(VK_SHIFT) {
                app.toggle_sound();
            } else {
                close(hwnd);
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => app.left_down(xy(l).0, xy(l).1, msg == WM_LBUTTONDBLCLK),
        WM_LBUTTONUP => app.left_up(false),
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize && app.drag != Drag::None => app.left_up(true),
        WM_MOUSEMOVE => app.mouse_move(xy(l).0, xy(l).1),
        WM_MOUSELEAVE => {
            app.tracking = false;
            app.mouse = (-1, -1);
            app.dirty = true;
        }
        WM_NCHITTEST => {
            let (x, y) = xy(l);
            let mut p = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut p);
            // Eingeblendete Knoepfe haben in der Ecke Vorrang vor dem Groessenziehen.
            if app.buttons > 0.5 && app.button_at(p.x, p.y).is_some() {
                return LRESULT(HTCLIENT as isize);
            }
            return LRESULT(hit_test(hwnd, l, app.dpi) as isize);
        }
        WM_SETCURSOR if l.0 as u32 & 0xffff == HTCLIENT => {
            let edge = app.dialog.is_none() && (matches!(app.drag, Drag::Trim(..)) || app.drag == Drag::None && app.edge_at(app.mouse.0, app.mouse.1).is_some()) && app.panel.is_none() && app.crop.is_none();
            let side = match app.drag {
                Drag::Crop(x, y, ..) => Some((x, y)),
                Drag::None if app.dialog.is_none() => app.crop_at(app.mouse.0, app.mouse.1),
                _ => None,
            };
            let c = match side {
                Some((0, 0)) => IDC_SIZEALL,
                Some((_, 0)) => IDC_SIZEWE,
                Some((0, _)) => IDC_SIZENS,
                Some((x, y)) => if x == y { IDC_SIZENWSE } else { IDC_SIZENESW },
                None if edge => IDC_SIZEWE,
                None => IDC_ARROW,
            };
            SetCursor(LoadCursorW(None, c).ok());
            return LRESULT(1);
        }
        WM_SIZE if w.0 as u32 == SIZE_MINIMIZED => app.minimized(true),
        WM_SIZE => {
            app.minimized(false);
            app.dirty = true;
            app.resized(l.0 as u32 & 0xffff, (l.0 >> 16) as u32 & 0xffff);
        }
        WM_MOVE if !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool() => {
            let _ = GetWindowRect(hwnd, &mut app.restore);
        }
        WM_TIMER if w.0 == TICK => app.frame(),
        WM_KEYDOWN => {
            app.key(w.0 as u16);
        }
        // Alt allein soll kein (unsichtbares) Fenstermenue oeffnen.
        WM_SYSCOMMAND if w.0 as u32 & 0xfff0 == SC_KEYMENU => {}
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            app.dirty = true;
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            app.dirty |= backdrop::read_accent();
            return DefWindowProcW(hwnd, msg, w, l);
        }
        WM_MEDIA => app.media_event(w.0, l.0 as i32 & 0xffff, (l.0 >> 16) as u32 & 0xff, (l.0 >> 32) as u32),
        WM_SOURCE => app.found(*Box::from_raw(l.0 as *mut Found)),
        WM_THUMB => {
            let (i, k, (w, h, px)) = *Box::from_raw(l.0 as *mut (usize, usize, (u32, u32, Vec<u8>)));
            if let Some(t) = app.srcs.get_mut(i).and_then(|s| s.thumbs.get_mut(k)) {
                *t = Some(Thumb { px, w, h, bmp: None });
                app.dirty = true;
            }
        }
        WM_STILL => app.got_still(*Box::from_raw(l.0 as *mut Shot)),
        WM_PLAN => app.planned(*Box::from_raw(l.0 as *mut std::result::Result<cut::Plan, String>)),
        WM_EXPORTED => app.exported(*Box::from_raw(l.0 as *mut Exported)),
        WM_PHOTO => {
            let t = match *Box::from_raw(l.0 as *mut std::result::Result<PathBuf, String>) {
                Ok(p) => {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let text = format!("{} {name}\n{}", tr("Foto gespeichert:"), tr("Klick zeigt die Datei im Explorer"));
                    Toast { text, at: Instant::now(), file: Some(p) }
                }
                Err(e) => Toast { text: format!("{}\n{e}", tr("Speichern fehlgeschlagen")), at: Instant::now(), file: None },
            };
            app.toast = Some(t);
            app.dirty = true;
        }
        WM_HOVER => {
            app.hover_files = w.0;
            app.dirty = true;
        }
        WM_DROPPED => {
            let _ = SetForegroundWindow(hwnd);
            app.add(*Box::from_raw(l.0 as *mut Vec<PathBuf>));
        }
        WM_CLOSE => {
            if app.dialog.is_some() && app.export.is_none() && app.plan.is_none() || app.may_close() {
                app.quit();
            }
        }
        WM_ENDSESSION if w.0 != 0 => app.quit(),
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    LRESULT(0)
}

/// "x,y,breite,hoehe,zustand" aus FLICK_WINDOW. Vollbild gibt es hier nicht, dafuer wird das Fenster maximiert.
fn flick_window(s: &str) -> Option<(RECT, bool)> {
    let p: Vec<&str> = s.split(',').map(str::trim).collect();
    let [x, y, w, h, state] = p[..] else { return None };
    let (x, y, w, h): (i32, i32, i32, i32) = (x.parse().ok()?, y.parse().ok()?, w.parse().ok()?, h.parse().ok()?);
    let big = match state {
        "normal" => false,
        "max" | "full" => true,
        _ => return None,
    };
    (w > 0 && h > 0).then_some(())?;
    Some((RECT { left: x, top: y, right: x.checked_add(w)?, bottom: y.checked_add(h)? }, big))
}

/// Flicks Fenster darf kleiner sein als dieses. Dann waechst es um seine Mitte und bleibt auf dem Monitor.
fn at_least(r: RECT, min: (i32, i32), area: RECT) -> RECT {
    let side = |a: i32, b: i32, min: i32, lo: i32, hi: i32| {
        if b - a >= min {
            return (a, b);
        }
        let a = (a - (min - (b - a)) / 2).min(hi - min).max(lo);
        (a, a + min)
    };
    let (left, right) = side(r.left, r.right, min.0, area.left, area.right);
    let (top, bottom) = side(r.top, r.bottom, min.1, area.top, area.bottom);
    RECT { left, top, right, bottom }
}

fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // Flick uebergibt genau eine Datei. Weitere werden angehaengt.
        let files: Vec<PathBuf> = std::env::args_os().skip(1).map(|a| {
            let p = PathBuf::from(a);
            long::written_out(std::path::absolute(&p).unwrap_or(p))
        }).collect();

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Zuletzt benutzte Lage, sonst mittig auf dem Monitor mit der Maus.
        let get = |k| get_setting(OWN, k, 0) as i32;
        let (x, y, w, h) = (get(w!("X")), get(w!("Y")), get(w!("W")), get(w!("H")));
        let mut r = RECT { left: x, top: y, right: x.saturating_add(w), bottom: y.saturating_add(h) };
        let mut maximized = get_setting(OWN, w!("Maximized"), 0) != 0;
        // Aus Flick geoeffnet: gleiche Stelle, gleiche Groesse.
        let given = std::env::var("FLICK_WINDOW").ok().and_then(|s| flick_window(&s));
        if let Some((g, big)) = given {
            let m = MonitorFromRect(&g, MONITOR_DEFAULTTONULL);
            if !m.is_invalid() {
                let (mut dx, mut dy) = (96, 96);
                let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
                let k = dx as f32 / 96.0;
                r = at_least(g, ((draw::MIN.0 * k) as i32, (draw::MIN.1 * k) as i32), monitor(m).rcWork);
                maximized = big;
            }
            log(|| format!("Fenster von Flick: {g:?}, gross: {big}"));
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut mon = MonitorFromRect(&r, MONITOR_DEFAULTTONULL);
        if w < 200 || h < 150 || mon.is_invalid() {
            mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let a = monitor(mon).rcWork;
            let (aw, ah) = (a.right - a.left, a.bottom - a.top);
            r = RECT { left: a.left + aw / 10, top: a.top + ah / 12, right: a.right - aw / 10, bottom: a.bottom - ah / 12 };
        }
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("FlickVideo"),
            hIcon: icon(inst, SM_CXICON),
            hIconSm: icon(inst, SM_CXSMICON),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP, w!("FlickVideo"), w!("Flick Video"),
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(inst), None,
        )?;
        // Beim Anlegen rechnet Windows noch einen Rahmen ab. Jetzt gehoert die ganze Flaeche uns.
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        backdrop::init(hwnd);
        backdrop::round_corners(hwnd, true);
        let mut c = RECT::default();
        let _ = GetClientRect(hwnd, &mut c);
        let (w, h) = (c.right.max(1), c.bottom.max(1));
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx as f32 / 96.0;
        let gfx = Gfx::new(hwnd, w as u32, h as u32, dpi)?;
        // Derselbe Hintergrund wie in Flick.
        let back = backdrop::BACKDROPS.get(get_setting(FLICK, w!("Background"), 0) as usize).unwrap_or(&backdrop::BACKDROPS[0]).0;
        let mut acrylic = None;
        backdrop::apply(hwnd, if back == Backdrop::Layered { Backdrop::Transparent } else { back }, &mut acrylic);
        let now = Instant::now();
        let app: *mut App = Box::leak(Box::new(App {
            hwnd,
            gfx,
            size: (w as f32, h as f32),
            dpi,
            srcs: vec![],
            edit: Edit::default(),
            saved: State::default(),
            loading: 0,
            pos: 0.0,
            cur: 0,
            playing: false,
            players: vec![],
            shown: None,
            broken: vec![],
            still: None,
            want: (0, 0.0, now, true),
            stills: still_thread(hwnd.0 as usize),
            gen: 0,
            view: (0.0, 1.0),
            view_at: now,
            drag: Drag::None,
            before: None,
            on_key: false,
            mouse: (-1, -1),
            tracking: false,
            wheel: 0,
            hover_files: 0,
            dialog: None,
            plan: None,
            planning: false,
            export: None,
            toast: None,
            volume: get_setting(OWN, w!("Volume"), get_setting(FLICK, w!("Volume"), 100)).min(100),
            step: get_setting(FLICK, w!("SeekStep"), STEP).clamp(1, 60),
            lost: 0,
            buttons: 0.0,
            buttons_at: now,
            backdrop: back,
            acrylic,
            dirty: true,
            fade: None,
            opacity: 1.0,
            parked: false,
            restore: r,
            opts: cut::Opts::default(),
            panel: None,
            track_fail: std::cell::Cell::new(false),
            loud: std::cell::Cell::new(-1.0),
            typing: None,
            crop: None,
            held: edit::WHOLE,
        }));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        (*app).view = (*app).fit();
        shell::accept_files(hwnd);
        (*app).add(files);
        shell::clean_clips();
        log(|| "Fenster angelegt".into());

        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))?;
        crash::watch();
        let mut visible = false;
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                crash::alive();
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if IsIconic(hwnd).as_bool() {
                crash::resting();
                MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                continue;
            }
            let a = &mut *app;
            a.check_gpu()?;
            let mut wait = a.pump();
            // Kurz auf das erste Bild warten, damit Fenster und Inhalt zusammen erscheinen.
            let have = a.shown.is_some() || a.still.is_some() || a.loading == 0 && (a.srcs.is_empty() || !a.broken.is_empty());
            if !visible && !have && START.get().is_some_and(|s| s.elapsed() < Duration::from_millis(700)) {
                wait = Some(Duration::from_millis(5));
            } else {
                if a.dirty {
                    if !visible {
                        a.opacity = 0.0;
                    }
                    if let Err(e) = a.render() {
                        a.rebuild(e)?;
                    }
                }
                if !visible {
                    visible = true;
                    let _ = ShowWindow(hwnd, if maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
                    let _ = SetForegroundWindow(hwnd);
                    if back == Backdrop::Layered {
                        // Das Fenster muss einmal ohne die Ebene sichtbar gewesen sein, sonst bleibt der Hintergrund dunkel.
                        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                        backdrop::apply(hwnd, back, &mut (*app).acrylic);
                    }
                    (*app).fade = Some(Instant::now());
                    (*app).dirty = true;
                    log(|| "sichtbar".into());
                    continue;
                }
            }
            if let Some(d) = wait {
                let due = -((d.as_micros() as i64 * 10).max(1));
                let _ = SetWaitableTimer(timer, &due, 0, None, None, false);
            }
            let handles = [timer];
            let hs: &[HANDLE] = if wait.is_some() { &handles } else { &[] };
            crash::resting();
            MsgWaitForMultipleObjectsEx(Some(hs), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

fn main() {
    let _ = START.set(Instant::now());
    std::panic::set_hook(Box::new(|i| {
        log(|| format!("PANIC {i}"));
        crash::write(&i.to_string());
    }));
    crash::install();
    if let Err(e) = run() {
        log(|| format!("Abbruch: {e}"));
        let t = HSTRING::from(format!("{}\n{}", tr("Flick Video konnte nicht starten:"), e.message()));
        unsafe { MessageBoxW(None, &t, w!("Flick Video"), MB_ICONERROR) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenster_von_flick() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        assert_eq!(flick_window("-1900,40,1200,800,normal"), Some((r(-1900, 40, -700, 840), false)));
        assert_eq!(flick_window("0,0,900,700,full"), Some((r(0, 0, 900, 700), true)));
        for bad in ["", "1,2,3,4", "a,0,900,700,max", "0,0,-5,700,max", "0,0,900,700,x", "2147483647,0,900,700,max"] {
            assert_eq!(flick_window(bad), None, "{bad}");
        }
        let area = r(0, 0, 1920, 1040);
        assert_eq!(at_least(r(-50, 10, 1000, 900), (850, 420), area), r(-50, 10, 1000, 900));
        assert_eq!(at_least(r(500, 100, 900, 800), (850, 420), area), r(275, 100, 1125, 800));
        assert_eq!(at_least(r(1700, 900, 1900, 1030), (850, 420), area), r(1070, 620, 1920, 1040));
    }

    #[test]
    fn zeitangabe() {
        assert_eq!(clock(61.0, false), "1:01");
        assert!(["1:02:05,50", "1:02:05.50"].contains(&clock(3725.5, true).as_str()));
    }
}
