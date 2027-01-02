#![windows_subsystem = "windows"]
//! Flick: Foto- und Video-Viewer. Mausrad blaettert, Mittelklick schliesst.
mod anim;
mod backdrop;
mod cache;
mod clip;
mod crash;
mod dates;
mod decode;
mod disk;
mod edit;
mod folders;
mod hdr;
mod info;
mod keys;
mod lang;
mod long;
mod panel;
mod place;
mod setup;
mod shell;
mod strip;
mod thumbs;
mod trash;
mod tracks;
mod update;
mod video;
mod watch;

use backdrop::{Backdrop, BACKDROPS};
use cache::{Cache, Slot};
use decode::{swapped, Picture};
use keys::Action;
use lang::tr;
use shell::{Item, Kind, SortKey, SORTS};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use strip::{Mode, Motion, Strip, BIG, MODES};
use thumbs::Thumbs;
use std::time::{Duration, Instant};
use video::Video;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Touch::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

pub const WM_READY: u32 = WM_APP + 1;
pub const WM_MEDIA: u32 = WM_APP + 2;
const WM_LIST: u32 = WM_APP + 3;
const WM_CHANGED: u32 = WM_APP + 40;
const WM_WHY: u32 = WM_APP + 41;
pub const WM_THUMB: u32 = WM_APP + 4;
const WM_FULLSCREEN: u32 = WM_APP + 5;
const WM_MENU: u32 = WM_APP + 6;
/// Ausblenden ist fertig, jetzt wirklich beenden.
const WM_DONE: u32 = WM_APP + 7;
/// Bild kopieren ist fertig, wparam = Erfolg.
pub const WM_COPIED: u32 = WM_APP + 8;
/// Ordner fuer die linke Leiste sind gelesen.
pub const WM_FOLDERS: u32 = WM_APP + 9;
/// Angaben zur Datei sind gelesen.
pub const WM_INFO: u32 = WM_APP + 10;
/// Loeschen ist fertig oder abgebrochen.
pub const WM_DELETED: u32 = WM_APP + 11;
pub const WM_UPDATE: u32 = WM_APP + 12;
/// Haelt Video und Animationen am Laufen, waehrend Windows das Fenster verschiebt oder ein Menue zeigt.
const TICK: usize = 1;
/// Beendet auch dann, wenn beim Ausblenden nicht mehr gezeichnet wird (z. B. minimiert).
const QUIT: usize = 2;

/// Bei schnellem Scrollen startet die Wiedergabe erst nach kurzer Ruhe, das Standbild ist sofort da.
const SETTLE: Duration = Duration::from_millis(120);
const FADE_IN: f32 = 0.15;
const FADE_OUT: f32 = 0.11;
/// So lange bleibt das Fenster beim Start hoechstens unsichtbar, damit es zusammen mit dem Inhalt einblendet.
/// Die Videowiedergabe braucht laenger zum Anlaufen als ein Foto zum Dekodieren.
const WAIT_IMAGE: Duration = Duration::from_millis(400);
const WAIT_VIDEO: Duration = Duration::from_millis(900);
/// Kennzahl der ersten gezeigten Datei, siehe App::gen.
const FIRST: usize = 1;
const CURSOR_HIDE: Duration = Duration::from_millis(1200);

/// Zaehlt Neustarts nach verlorener Grafikverbindung.
const AGAIN: &str = "FLICK_AGAIN";

static START: OnceLock<Instant> = OnceLock::new();
static LOG: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();

/// Protokoll mit Zeitangaben, in der Datei aus der Umgebungsvariable FLICK_LOG oder neben crash.txt. Jede Zeile geht
/// sofort hinaus: Manche Abstuerze lassen keine Zeit mehr fuer einen Bericht.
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
    if let Some(f) = f {
        // In einem Stueck, sonst waeren es mehrere Schreibzugriffe.
        let line = line + "\r\n";
        if let Ok(mut f) = f.lock() {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

struct Gfx {
    #[allow(dead_code)] // haelt den Backbuffer fuer D2D am Leben
    target: Option<ID2D1Bitmap1>,
    #[allow(dead_code)] // haelt die Verbindung zum Fenster
    dcomp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
    /// Kann der Hintergrund durchscheinen?
    alpha: bool,
    ctx: ID3D11DeviceContext,
    d2d: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    text: IDWriteTextFormat,
    dwrite: IDWriteFactory,
    /// Erst beim ersten Video angelegt, damit Fotos nicht darauf warten.
    video: Option<video::Gpu>,
    video_soon: Option<std::thread::JoinHandle<Result<video::Gpu>>>,
    /// Das erste Video beim Programmstart, es oeffnet sich neben dem Fenster.
    early: Option<std::thread::JoinHandle<Result<video::Early>>>,
    dev: ID3D11Device,
}

/// Aktuell gezeichnetes Bild, bleibt stehen bis das naechste fertig ist.
struct Anim {
    player: anim::Player,
    /// Das gezeigte Bild, None solange es noch das erste ist.
    now: Option<Arc<anim::Frame>>,
    ms: u32,
    last: bool,
    since: Instant,
}

struct Shown {
    path: PathBuf,
    pic: Arc<Picture>,
    bmp: ID2D1Bitmap1,
}

struct VideoSurface {
    s: video::Surface,
    bmp: ID2D1Bitmap1,
    w: u32,
    h: u32,
}

#[derive(PartialEq, Clone, Copy)]
enum Drag {
    None,
    Press(i32, i32),
    /// Klick hat nur die Galerie versteckt.
    Dismiss(i32, i32),
    /// Galerie an der Maus: Startpunkt, schon bewegt?
    Strip(i32, bool),
    Pan(i32, i32),
    /// Zweiter Klick eines Doppelklicks: Stelle, letzte Hoehe, schon gezogen? Ziehen zoomt stufenlos.
    Zoom(i32, i32, i32, bool),
    Seek,
    Volume,
    /// Fensterknopf gedrueckt, zaehlt erst beim Loslassen darauf.
    Button(usize),
}

struct SubBitmap {
    bmp: ID2D1Bitmap1,
    img: std::sync::Arc<tracks::Image>,
}

struct App {
    hwnd: HWND,
    cache: &'static Cache,
    gfx: Gfx,
    size: (f32, f32),
    dpi: f32,
    path: PathBuf,
    kind: Kind,
    shown: Option<Shown>,
    failed: bool,
    /// Die letzte Datei des Ordners wurde geloescht, path zeigt noch auf sie.
    empty: bool,
    /// Wird gerade geloescht oder wartet auf die Antwort.
    deleting: Option<PathBuf>,
    ask_delete: bool,
    /// Schon geloescht, koennte aber noch in einer vorher gelesenen Liste stehen.
    gone: Vec<PathBuf>,
    video: Option<Video>,
    /// Eigene Tonspuren und Untertitel zum laufenden Video.
    tracks: Option<tracks::Tracks>,
    subs: tracks::Subs,
    rules: tracks::Rules,
    /// Videos dort fortsetzen, wo sie zuletzt verlassen wurden.
    resume: bool,
    /// Mitte und Abstand der Finger beim Zoomen auf dem Touchscreen.
    pinch: Option<((f32, f32), f32)>,
    sub: Option<SubBitmap>,
    /// Stand eines laufenden Updates.
    updating: Option<String>,
    /// Die Suche hat nichts Neueres gefunden.
    updated: bool,
    vsurf: Option<VideoSurface>,
    /// So oft ging die Grafikverbindung fuer Videos schon verloren.
    video_lost: u32,
    gen: usize,
    open_video_at: Option<Instant>,
    /// So oft ist das Oeffnen dieses Videos schon gescheitert.
    tries: usize,
    /// Grund, warum das Video nicht laeuft.
    why: String,
    last_nav: Option<Instant>,
    /// Letzter Ordnerwechsel, solange seitdem nicht geblaettert wurde.
    entered: Option<Instant>,
    /// Laufende Animation.
    anim: Option<Anim>,
    zoom: f32,
    /// Ziel von Zoom und Verschiebung. zoom und pan gleiten in step_zoom dorthin.
    aim: (f32, (f32, f32)),
    aim_at: Instant,
    pan: (f32, f32),
    wheel: i32,
    drag: Drag,
    mouse: (i32, i32),
    mouse_at: Instant,
    cursor_hidden: bool,
    /// Menue, Dialog oder Fensterziehen: Windows behaelt die Mausbewegungen dann fuer sich.
    modal: bool,
    /// Gedrueckte Maustaste, wirkt erst beim Loslassen.
    pressed: keys::Input,
    bar: bool,
    toast: Option<(String, Instant)>,
    /// Laufender Sprung im Video.
    seek: Option<Seek>,
    /// Sekunden je Tastendruck oder Raste.
    seek_step: u32,
    /// Letzter Schritt mit dem Mausrad auf der Zeitleiste.
    wheel_seek: Option<Instant>,
    last_step: Instant,
    /// Zeitleiste zusammen mit der Meldung zeigen, solange gespult wird.
    timeline: bool,
    volume: u32,
    muted: bool,
    repeat: bool,
    dirty: bool,
    first_present: bool,
    nav_logged: bool,
    strip: Strip,
    thumbs: &'static Thumbs,
    thumb_bmps: HashMap<PathBuf, ID2D1Bitmap1>,
    thumb_range: std::ops::Range<usize>,
    /// Kopie der Liste, damit das Zeichnen keine Sperre braucht.
    list: Arc<Vec<Item>>,
    /// Gezeigte Datei, als zuletzt ein anderes Programm in den Vordergrund kam.
    left: Option<Item>,
    cur: usize,
    list_gen: usize,
    /// Beobachtet den gezeigten Ordner.
    watch: Option<watch::Watch>,
    watch_id: usize,
    /// Im Ordner hat sich etwas geaendert, die Liste ist noch nicht neu angefordert.
    stale: bool,
    /// Diese Liste kommt von einer solchen Aenderung und nicht von einer Eingabe.
    quiet: Option<usize>,
    /// Diese Liste gehoert zu einem anderen Ordner und wird von vorn gezeigt.
    opening: Option<usize>,
    rail: folders::Rail,
    title: Title,
    info: Option<info::Info>,
    info_busy: bool,
    origin: usize,
    sort: SortKey,
    desc: bool,
    backdrop: Backdrop,
    acrylic: Option<backdrop::Layer>,
    hdr: Option<hdr::Layer>,
    /// Zuletzt geprueft: Monitor und ob er HDR zeigt.
    hdr_monitor: Option<(HMONITOR, bool)>,
    /// Die HDR-Ebene liess sich nicht anlegen, dann bleibt es bei der Umrechnung.
    hdr_broken: bool,
    /// Beim Start laeuft die Abfrage des Monitors neben dem Dekodieren her.
    hdr_check: Option<std::thread::JoinHandle<(isize, bool)>>,
    /// Im Ordner liegen Bilder, die HDR sein koennten.
    hdr_folder: bool,
    full: bool,
    restore: RECT,
    tracking: bool,
    click_paused: bool,
    /// Letzter Mauspunkt, Zeitpunkt und geglaettetes Tempo beim Ziehen der Galerie.
    fling: (i32, Instant, f32),
    /// Klickpunkt des Mittelklick-Scrollens.
    auto: Option<(i32, i32)>,
    /// Einblendung der Fensterknoepfe 0..1.
    buttons: f32,
    buttons_at: Instant,
    /// Beim Minimieren angehalten, laeuft beim Wiederherstellen weiter.
    parked: bool,
    /// Laufende Blende: Beginn, schliessend? Bewegt sich erst, wenn das Fenster sichtbar ist.
    fade: Option<(Instant, bool)>,
    opacity: f32,
    /// Das Fenster war ohne Inhalt zu sehen. Was dann kommt, blendet ab diesem Zeitpunkt ein.
    blank: bool,
    appear: Option<Instant>,
    keys: keys::Bindings,
    panel: Option<panel::Panel>,
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn bitmap_from(d2d: &ID2D1DeviceContext, tex: &ID3D11Texture2D, opaque: bool) -> Result<ID2D1Bitmap1> {
    let p = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: if opaque { D2D1_ALPHA_MODE_IGNORE } else { D2D1_ALPHA_MODE_PREMULTIPLIED },
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    unsafe { d2d.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&p)) }
}

impl Gfx {
    fn new(cache: &Cache, hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<Gfx> {
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
            let tries = [
                (D3D_DRIVER_TYPE_HARDWARE, flags),
                (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
                (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
            ];
            let mut last = Ok(());
            for (ty, fl) in tries {
                last = D3D11CreateDevice(
                    None, ty, HMODULE::default(), fl, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx),
                );
                if last.is_ok() {
                    break;
                }
            }
            last?;
            let dev: ID3D11Device = dev.ok_or(Error::from(E_FAIL))?;
            let ctx: ID3D11DeviceContext = ctx.ok_or(Error::from(E_FAIL))?;
            // Video-Decoder benutzen dasselbe Geraet aus anderen Threads.
            let _ = ctx.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let _ = cache.dev.set(dev.clone());
            let dxgi: IDXGIDevice1 = dev.cast()?;
            log(|| {
                let name = dxgi.GetAdapter().and_then(|a| a.GetDesc()).map(|d| String::from_utf16_lossy(&d.Description));
                format!("GPU bereit: {}", name.unwrap_or_default().split('\0').next().unwrap_or_default())
            });
            let fac: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let mut desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            // DirectComposition erlaubt durchscheinende Pixel. Sonst deckend direkt ins Fenster.
            let comp = || -> Result<(IDXGISwapChain1, (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual))> {
                let dc: IDCompositionDevice = DCompositionCreateDevice(&dxgi.cast::<IDXGIDevice>()?)?;
                let sw = fac.CreateSwapChainForComposition(&dev, &desc, None)?;
                let t = dc.CreateTargetForHwnd(hwnd, true)?;
                let v = dc.CreateVisual()?;
                v.SetContent(&sw)?;
                t.SetRoot(&v)?;
                dc.Commit()?;
                Ok((sw, (dc, t, v)))
            };
            let (swap, dcomp) = match comp() {
                Ok((s, d)) => (s, Some(d)),
                Err(e) => {
                    log(|| format!("ohne DirectComposition: {e}"));
                    desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
                    desc.Scaling = DXGI_SCALING_NONE;
                    (fac.CreateSwapChainForHwnd(&dev, hwnd, &desc, None, None)?, None)
                }
            };
            let alpha = dcomp.is_some();
            let _ = dxgi.SetMaximumFrameLatency(1);
            let _ = fac.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

            let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let d2d = f.CreateDevice(&dxgi.cast::<IDXGIDevice>()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = d2d.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 1.0), None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let text = text_format(&dwrite, dpi)?;
            let mut g = Gfx { target: None, dcomp, alpha, ctx, d2d, swap, brush, text, dwrite, video: None, video_soon: None, early: None, dev };
            g.make_target()?;
            Ok(g)
        }
    }

    fn make_target(&mut self) -> Result<()> {
        let mode = if self.alpha { D2D1_ALPHA_MODE_PREMULTIPLIED } else { D2D1_ALPHA_MODE_IGNORE };
        unsafe {
            let target = self.d2d.CreateBitmapFromDxgiSurface(
                &self.swap.GetBuffer::<IDXGISurface>(0)?,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: mode },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            self.d2d.SetTarget(&target);
            self.target = Some(target);
        }
        Ok(())
    }

    fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        unsafe {
            self.d2d.SetTarget(None);
            self.target = None;
            self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.make_target()
    }
}

fn text_format(dwrite: &IDWriteFactory, dpi: f32) -> Result<IDWriteTextFormat> {
    unsafe {
        let text = dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            15.0 * dpi,
            w!("de-de"),
        )?;
        text.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        text.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        Ok(text)
    }
}

fn sub_bitmap(d: &ID2D1DeviceContext, i: &tracks::Image) -> Result<ID2D1Bitmap1> {
    let p = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let size = D2D_SIZE_U { width: i.rect.2 as u32, height: i.rect.3 as u32 };
    unsafe { d.CreateBitmap(size, Some(i.px.as_ptr() as _), i.rect.2 as u32 * 4, &p) }
}

impl App {
    // ---------- Navigation ----------

    fn navigate(&mut self, step: i32) {
        self.stop_strip();
        let max = self.list.len() as i64 - 1;
        self.go((self.cur as i64 + step as i64).clamp(0, max.max(0)) as usize);
        self.strip.poke();
    }

    fn go(&mut self, new: usize) {
        if new == self.cur || new >= self.list.len() {
            return;
        }
        {
            let mut st = self.cache.st.lock().unwrap();
            st.dir = if new > self.cur { 1 } else { -1 };
            st.cur = new;
            st.want_full = None;
        }
        self.cur = new;
        self.path = self.list[new].path.clone();
        self.kind = self.list[new].kind;
        self.cache.wake();
        self.enter();
    }

    /// Oeffnet einen anderen Ordner. Das alte Bild bleibt stehen, bis die Liste da ist.
    fn open_folder(&mut self, dir: PathBuf) {
        log(|| format!("oeffne Ordner {}", dir.display()));
        self.list_gen += 1;
        self.opening = Some(self.list_gen);
        load_list(self.hwnd.0 as usize, self.list_gen, dir, None, self.sort, self.desc, self.origin);
    }

    fn set_folder(&mut self, list: Vec<Item>) {
        let Some(first) = list.first() else { return };
        self.stop_strip();
        self.path = first.path.clone();
        self.kind = first.kind;
        let mut st = self.cache.st.lock().unwrap();
        st.dir = 1;
        st.want_full = None;
        st.starting = first.kind == Kind::Video;
        drop(st);
        self.set_list(list);
        self.enter();
        self.entered = Some(Instant::now());
    }

    fn set_list(&mut self, list: Vec<Item>) {
        // Seit dem Anfordern kann schon gescrollt worden sein: an der aktuellen Datei ausrichten.
        let Some(i) = list.iter().position(|i| i.path == self.path) else { return };
        self.watch_folder();
        {
            let mut st = self.cache.st.lock().unwrap();
            st.set_list(list.clone(), i);
        }
        log(|| format!("Liste: {} Dateien, Position {}", list.len(), i + 1));
        // In einem anderen Programm bearbeitete Dateien neu laden.
        let old: HashMap<&PathBuf, (u64, u64)> = self.list.iter().map(|i| (&i.path, (i.mtime, i.size))).collect();
        let changed: Vec<PathBuf> = (list.iter())
            .filter(|i| i.path != self.path && old.get(&i.path).is_some_and(|&o| o.0 != 0 && o != (i.mtime, i.size)))
            .map(|i| i.path.clone())
            .collect();
        drop(old);
        self.info = None;
        self.forget(&changed);
        if list.iter().any(|i| i.kind == Kind::Video) {
            self.prepare_video();
        }
        self.hdr_folder = list.iter().any(|i| hdr::likely(&i.path));
        self.list = Arc::new(list);
        self.cur = i;
        self.strip.jump(i);
        self.thumb_range = 0..0;
        self.cache.wake();
        self.dirty = true;
    }

    /// Beobachtet den Ordner der gezeigten Datei.
    fn watch_folder(&mut self) {
        let Some(dir) = self.path.parent().filter(|d| self.watch.as_ref().is_none_or(|w| w.dir != *d)) else { return };
        self.watch_id += 1;
        self.stale = false;
        self.watch = watch::Watch::new(dir, self.hwnd.0 as usize, WM_CHANGED, self.watch_id).ok();
    }

    /// Laedt die Liste nach, wenn sich im Ordner etwas geaendert hat. Nie, waehrend die Galerie gerade bewegt wird.
    fn refresh(&mut self) {
        if !self.stale || self.deleting.is_some() || self.opening.is_some() || self.quiet.is_some() || self.moving_strip() {
            return;
        }
        self.stale = false;
        self.list_gen += 1;
        self.quiet = Some(self.list_gen);
        let Some(dir) = self.path.parent().map(|p| p.to_path_buf()) else { return };
        let (hwnd, gen, key, desc) = (self.hwnd.0 as usize, self.list_gen, self.sort, self.desc);
        let (old, file, origin) = (self.list.clone(), self.path.clone(), self.origin);
        std::thread::spawn(move || {
            let mut v = shell::folder_items(&dir);
            if key == SortKey::Explorer {
                // Neue Dateien stehen dort hinten, bis man im Explorer neu sortiert.
                let base = shell::explorer_items(origin, &file).unwrap_or_else(|| old.to_vec());
                v = shell::merge(base, v, &old, &dir);
            } else {
                if key == SortKey::Taken {
                    dates::fill(&mut v);
                }
                shell::sort(&mut v, key, desc);
            }
            post_list(hwnd, gen, v);
        });
    }

    fn moving_strip(&self) -> bool {
        self.strip.free() || matches!(self.drag, Drag::Strip(..))
    }

    /// Neue Liste nach einer Aenderung im Ordner.
    fn refreshed(&mut self, list: Vec<Item>) {
        if self.moving_strip() {
            self.stale = true;
            return;
        }
        // Leer ist ein Ordner auch, wenn das Laufwerk gerade weg ist. Dann lieber alles stehen lassen.
        if list.is_empty() {
            return;
        }
        if self.empty {
            return self.set_folder(list);
        }
        let stat = |i: &Item| (i.mtime, i.size);
        if list.len() == self.list.len() && list.iter().zip(self.list.iter()).all(|(a, b)| a.path == b.path && stat(a) == stat(b)) {
            return;
        }
        let before = self.list.iter().find(|i| i.path == self.path).map(stat);
        let Some(now) = list.iter().find(|i| i.path == self.path).map(stat) else {
            if !self.path.exists() {
                self.replaced(list, before);
            }
            return;
        };
        // Ein laufendes Video nicht stoeren, ausser es liess sich vorher nicht oeffnen, etwa beim Kopieren.
        let edited = (self.kind == Kind::Image || self.failed) && now.1 > 0 && before.is_some_and(|b| b.0 != 0 && b != now);
        self.set_list(list);
        if edited {
            self.left = None;
            self.forget(&[self.path.clone()]);
            self.enter();
            self.cache.wake();
        }
    }

    /// Die gezeigte Datei gibt es nicht mehr. Wurde sie umbenannt, geht es mit ihr weiter, sonst rueckt die naechste nach.
    fn replaced(&mut self, list: Vec<Item>, before: Option<(u64, u64)>) {
        let Some(next) = successor(&self.list, self.cur, &list, before) else { return };
        log(|| format!("nicht mehr da: {}", self.path.display()));
        self.forget(&[self.path.clone()]);
        (self.path, self.kind) = (next.path.clone(), next.kind);
        self.set_list(list);
        self.enter();
    }

    /// Verwirft alles, was von diesen Dateien im Speicher liegt.
    fn forget(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        log(|| format!("geaendert: {paths:?}"));
        self.thumbs.forget(paths);
        let mut st = self.cache.st.lock().unwrap();
        for p in paths {
            st.slots.remove(p);
            self.thumb_bmps.remove(p);
        }
    }

    /// Loescht die gezeigte Datei in den Papierkorb.
    fn delete(&mut self) {
        // Nur was wirklich zu sehen ist: Beim schnellen Blaettern steht sonst noch das vorige Bild da.
        let seen = self.failed || self.vsurf.is_some() || self.shown.as_ref().is_some_and(|s| s.path == self.path);
        if self.deleting.is_some() || self.opening.is_some() || self.empty || self.strip.free() || !seen {
            return;
        }
        self.deleting = Some(self.path.clone());
        trash::ask(self.hwnd.0 as usize, self.path.clone(), self.ask_delete);
    }

    fn update_step(&mut self, s: update::Step) {
        self.dirty = true;
        self.updating = match s {
            update::Step::Loading(p) => Some(format!("{p} %")),
            update::Step::Current => {
                self.updated = true;
                None
            }
            update::Step::Cancelled | update::Step::Failed => None,
            update::Step::Installed => {
                self.save();
                self.keep_place();
                let exe = std::env::current_exe().unwrap_or_default();
                if let Err(e) = std::process::Command::new(exe).arg(&self.path).spawn() {
                    log(|| format!("Neustart: {e}"));
                }
                close(self.hwnd);
                None
            }
        };
    }

    fn deleted(&mut self, d: trash::Done) {
        let here = d.path == self.path;
        if let trash::Outcome::Confirmed { bin, quiet } = d.outcome {
            self.ask_delete &= !quiet;
            if here && self.kind == Kind::Video {
                // Die Wiedergabe haelt die Datei offen. Das letzte Bild bleibt solange stehen.
                self.keep_place();
                self.video = None;
                self.tracks = None;
                self.open_video_at = None;
                self.seek = None;
                self.dirty = true;
            }
            return trash::start(self.hwnd.0 as usize, d.path, bin);
        }
        self.deleting = None;
        if d.outcome != trash::Outcome::Gone {
            // Bei einer Rueckfrage von Windows ist das Video schon beendet.
            if here && self.kind == Kind::Video && self.video.is_none() {
                self.enter();
            }
            if d.outcome == trash::Outcome::Failed {
                self.toast(tr("Löschen fehlgeschlagen").into());
            }
            return;
        }
        self.gone.push(d.path.clone());
        self.forget(std::slice::from_ref(&d.path));
        let mut list = self.list.to_vec();
        list.retain(|i| i.path != d.path);
        if here {
            self.stop_strip();
            // Es rueckt die naechste Datei nach, am Ende die vorige.
            match list.get(self.cur.min(list.len().saturating_sub(1))) {
                Some(next) => (self.path, self.kind) = (next.path.clone(), next.kind),
                None => return self.show_empty(),
            }
        }
        if list.len() != self.list.len() {
            self.set_list(list);
        }
        if here {
            self.enter();
        }
        let name = d.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.toast(format!("{} {name}", tr("Gelöscht:")));
    }

    fn show_empty(&mut self) {
        self.kind = Kind::Image;
        self.enter();
        self.cache.st.lock().unwrap().set_list(vec![], 0);
        self.list = Arc::new(vec![]);
        self.cur = 0;
        self.strip.jump(0);
        self.thumb_range = 0..0;
        self.info = None;
        self.shown = None;
        (self.failed, self.empty, self.dirty) = (true, true, true);
    }

    /// Beim Wechsel in ein anderes Programm den Stand der Datei merken, bei der Rueckkehr vergleichen.
    fn check_file(&mut self, back: bool) {
        let now = shell::item_now(self.path.clone());
        if !back {
            self.left = now;
            return;
        }
        let (Some(a), Some(b)) = (self.left.take(), now) else { return };
        if a.path == b.path && b.size > 0 && (a.mtime, a.size) != (b.mtime, b.size) {
            self.forget(&[b.path]);
            self.reload_list();
            self.enter();
            self.cache.wake();
        }
    }

    fn reload_list(&mut self) {
        self.list_gen += 1;
        let Some(dir) = self.path.parent().map(|p| p.to_path_buf()) else { return };
        load_list(self.hwnd.0 as usize, self.list_gen, dir, Some(self.path.clone()), self.sort, self.desc, self.origin);
    }

    /// Wechselt zum Eintrag in self.path.
    fn enter(&mut self) {
        let now = Instant::now();
        let fast = self.last_nav.is_some_and(|t| now - t < Duration::from_millis(250));
        self.last_nav = Some(now);
        self.entered = None;
        self.nav_logged = false;
        self.keep_place();
        self.video = None;
        self.tracks = None;
        self.seek = None;
        self.vsurf = None;
        self.failed = false;
        self.tries = 0;
        self.anim = None;
        self.empty = false;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.aim = (1.0, (0.0, 0.0));
        let scrub = self.strip.free();
        if !matches!(self.drag, Drag::Strip(..)) {
            self.drag = Drag::None;
        }
        self.toast = None;
        self.title.show();
        self.gen += 1;
        self.open_video_at = (self.kind == Kind::Video).then_some(if fast || scrub { now + SETTLE } else { now });
        // Bildschirm waehrend eines Videos nicht abschalten.
        let awake = if self.kind == Kind::Video { ES_CONTINUOUS | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS };
        unsafe { SetThreadExecutionState(awake) };
        self.update_bar();
        self.pull();
    }

    /// Uebernimmt das fertige Bild aus dem Cache.
    fn pull(&mut self) {
        if self.empty {
            return;
        }
        let slot = self.cache.st.lock().unwrap().slots.get(&self.path).cloned();
        match slot {
            Some(Slot::Ready(pic) | Slot::Quick(Some(pic))) => {
                if self.shown.as_ref().is_some_and(|s| s.path == self.path && Arc::ptr_eq(&s.pic, &pic)) && (pic.moving.is_none() || self.anim.is_some()) {
                    return;
                }
                // Eine schon einmal gezeigte Animation wieder beim ersten Bild beginnen.
                self.anim = None;
                if let Some((f, first)) = &pic.moving {
                    unsafe { self.gfx.ctx.UpdateSubresource(&pic.tex, 0, None, first.px.as_ptr() as _, pic.w * 4, 0) };
                    let player = anim::Player::start(self.path.clone(), *f);
                    self.anim = Some(Anim { player, now: None, ms: first.ms, last: false, since: Instant::now() });
                }
                match bitmap_from(&self.gfx.d2d, &pic.tex, self.kind == Kind::Video) {
                    Ok(bmp) => {
                        self.shown = Some(Shown { path: self.path.clone(), pic, bmp });
                        self.failed = false;
                    }
                    Err(_) => self.failed = true,
                }
                self.dirty = true;
            }
            // Bei Videos entscheidet die Wiedergabe selbst, ob die Datei lesbar ist.
            Some(Slot::Failed) if self.kind == Kind::Image => {
                self.shown = None;
                self.failed = true;
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// Legt das Grafikgeraet fuer Videos nebenbei an, bevor das erste gebraucht wird.
    fn prepare_video(&mut self) {
        if self.gfx.video.is_none() && self.gfx.video_soon.is_none() && self.gfx.early.is_none() {
            let dev = self.gfx.dev.clone();
            self.gfx.video_soon = Some(std::thread::spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                video::Gpu::new(&dev)
            }));
        }
    }

    fn video_manager(&mut self) -> Result<IMFDXGIDeviceManager> {
        if self.gfx.video.is_none() {
            self.prepare_video();
            let made = self.gfx.video_soon.take().and_then(|t| t.join().ok());
            self.gfx.video = Some(made.ok_or(Error::from(E_FAIL))??);
        }
        self.gfx.video.as_ref().map(|v| v.mgr.clone()).ok_or(Error::from(E_FAIL))
    }

    /// Uebernimmt das beim Programmstart geoeffnete Video, falls es noch das richtige ist.
    fn take_early(&mut self) -> Option<Video> {
        let t = self.gfx.early.take()?;
        let wanted = self.gen == FIRST && self.tries == 0;
        // Gilt auch fuer seine Meldungen, falls es gleich verworfen wird.
        self.gen += 1;
        let early = t.join().ok()?;
        let early = early.map_err(|e| log(|| format!("Video vorab: {e}"))).ok()?;
        if !early.gpu.fits(&self.gfx.dev) {
            log(|| "Video vorab: andere Grafikkarte als die Oberflaeche".into());
            return None;
        }
        self.gfx.video = Some(early.gpu);
        let v = early.video.ok().filter(|_| wanted)?;
        self.gen = FIRST;
        Some(v)
    }

    /// Meldungen koennen schon gekommen sein, bevor jemand zugehoert hat.
    fn catch_up(&mut self) {
        let Some(v) = &self.video else { return };
        let (error, state) = unsafe { (v.engine.GetError(), v.engine.GetReadyState()) };
        if let Ok(e) = error {
            let (kind, code) = unsafe { (e.GetErrorCode() as u32, e.GetExtendedErrorCode().err().map_or(0, |e| e.code().0 as u32)) };
            self.media_event(self.gen, MF_MEDIA_ENGINE_EVENT_ERROR.0, kind, code);
        } else if state >= MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16 {
            self.media_event(self.gen, MF_MEDIA_ENGINE_EVENT_LOADEDDATA.0, 0, 0);
        }
    }

    fn start_video(&mut self) {
        self.open_video_at = None;
        if let Some(mut v) = self.take_early() {
            v.key = place::key(&self.path);
            v.resume = v.key.filter(|_| self.resume).and_then(place::get);
            self.video = Some(v);
            return self.catch_up();
        }
        let mgr = self.video_manager();
        match mgr.and_then(|mgr| Video::open(
            &mgr, self.hwnd, &self.path, self.gen, self.gain(), self.muted, self.repeat, self.tries % 2 == 1,
        )) {
            Ok(mut v) => {
                // Immer bestimmen: Die Option laesst sich auch waehrend des Videos einschalten.
                v.key = place::key(&self.path);
                v.resume = v.key.filter(|_| self.resume).and_then(place::get);
                self.video = Some(v);
            }
            Err(e) => {
                log(|| format!("Media Engine: {e}"));
                self.video_trouble(e.code().0 as u32);
            }
        }
    }

    /// Merkt sich die Stelle, bevor das Video verlassen wird.
    fn keep_place(&self) {
        let Some(v) = self.video.as_ref().filter(|v| self.resume && v.ready) else { return };
        let Some(key) = v.key else { return };
        let at = self.seek.as_ref().map_or_else(|| unsafe { v.engine.GetCurrentTime() }, |s| s.to);
        place::set(key, at, v.duration());
    }

    /// Ein Video laesst sich nicht oeffnen. Das kann voruebergehen: Die Datei wird noch kopiert oder geladen, oder
    /// direkt nach einem Ordnerwechsel sind Decoder belegt. Deshalb folgen weitere Versuche, ab dem zweiten mit Meldung.
    fn video_trouble(&mut self, code: u32) {
        let started = self.vsurf.is_some();
        self.tries += 1;
        if started || self.tries == 2 {
            self.video_failed();
            self.explain(code);
        }
        (self.video, self.tracks, self.seek) = (None, None, None);
        let wait = RETRY.get(self.tries - 1).filter(|_| !started);
        let Some(&ms) = wait else { return };
        if self.tries == 3 {
            // Vielleicht liegt es am Grafikgeraet fuer Videos, dann hilft ein neues.
            self.gfx.video = None;
        }
        // Spaete Meldungen dieses Versuchs sollen den naechsten nicht stoeren.
        self.gen += 1;
        self.open_video_at = Some(Instant::now() + Duration::from_millis(ms));
    }

    /// Ergaenzt die Meldung um den Grund, sobald er bekannt ist.
    fn explain(&mut self, code: u32) {
        self.why = format!("{} 0x{code:08X}", tr("Fehler"));
        let (hwnd, path, error) = (self.hwnd.0 as usize, self.path.clone(), self.why.clone());
        std::thread::spawn(move || {
            let Some(t) = video::diagnose(&path, code) else { return };
            log(|| format!("{}: {t}", path.display()));
            let p = Box::into_raw(Box::new((path, format!("{t}\n{error}"))));
            unsafe {
                if PostMessageW(Some(HWND(hwnd as _)), WM_WHY, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            }
        });
    }

    fn video_failed(&mut self) {
        self.why.clear();
        self.video = None;
        self.tracks = None;
        self.seek = None;
        self.vsurf = None;
        self.failed = true;
        if self.shown.as_ref().is_some_and(|s| s.path != self.path) {
            self.shown = None;
        }
        self.dirty = true;
    }

    fn media_event(&mut self, gen: usize, ev: i32, p1: u32, p2: u32) {
        if gen != self.gen {
            return;
        }
        if ev == MF_MEDIA_ENGINE_EVENT_ERROR.0 {
            log(|| format!("Video-Fehler {p1}, {p2:#x}: {}", self.path.display()));
            return self.video_trouble(p2);
        }
        let Some(v) = &mut self.video else { return };
        if ev == MF_MEDIA_ENGINE_EVENT_LOADEDDATA.0 || ev == MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY.0 {
            v.size = v.native_size();
            if !v.ready {
                unsafe {
                    let _ = v.engine.Play();
                }
            }
            v.ready = v.size.0 > 0;
            if v.ready && self.tracks.is_none() {
                let silent = unsafe { !v.engine.HasAudio().as_bool() };
                let gain = if self.muted { 0.0 } else { (self.volume as f64 / 100.0).powi(2) };
                self.tracks = Some(tracks::Tracks::open(&self.path, silent, self.subs, self.rules.clone(), gain));
            }
            log(|| format!("Video bereit {:?}", v.size));
            // Erst springen, dann das erste Bild zeigen.
            if let Some(to) = v.resume.filter(|_| v.ready && self.seek.is_none() && self.vsurf.is_none()) {
                if to < v.duration() {
                    self.seek(to);
                } else {
                    v.resume = None;
                }
            }
        } else if ev == MF_MEDIA_ENGINE_EVENT_FORMATCHANGE.0 {
            v.size = v.native_size();
            self.vsurf = None;
        } else if ev == MF_MEDIA_ENGINE_EVENT_SEEKED.0 {
            self.seek_done();
        } else if ev == MF_MEDIA_ENGINE_EVENT_ENDED.0 && self.repeat {
            // Kommt nur, falls die eingebaute Schleife bei einem Format nicht greift.
            log(|| "Wiederholung von vorn".into());
            unsafe {
                let _ = v.engine.SetCurrentTime(0.0);
                let _ = v.engine.Play();
            }
        }
    }

    // ---------- Geometrie ----------

    /// Gedrehte Originalgroesse des aktuell sichtbaren Inhalts und seine Orientierung.
    fn content(&self) -> Option<(f32, f32, u8, bool)> {
        if let (Some(v), Some(_)) = (&self.video, &self.vsurf) {
            // Normalerweise dreht die Media Engine Hochkant-Videos selbst. Falls nicht, holen wir es nach.
            let mut orient = 1;
            if let Some(s) = self.shown.as_ref().filter(|s| s.path == self.path) {
                let coded = (s.pic.full_w > s.pic.full_h, v.size.0 > v.size.1);
                if swapped(s.pic.orient) && coded.0 == coded.1 {
                    orient = s.pic.orient;
                }
            }
            let (mut w, h) = (v.size.0 as f32, v.size.1 as f32);
            let (ax, ay) = v.aspect();
            if ax > 0 && ay > 0 {
                w = h * ax as f32 / ay as f32;
            }
            return Some(if swapped(orient) { (h, w, orient, true) } else { (w, h, orient, true) });
        }
        let s = self.shown.as_ref()?;
        let (w, h) = (s.pic.full_w as f32, s.pic.full_h as f32);
        let o = s.pic.orient;
        let video = shell::item(s.path.clone()).is_some_and(|i| i.kind == Kind::Video);
        Some(if swapped(o) { (h, w, o, video) } else { (w, h, o, video) })
    }

    /// Hoehe fuer das Bild. Nur eine dauerhaft sichtbare Galerie bekommt eigenen Platz.
    fn view_h(&self) -> f32 {
        let strip = if self.strip.mode == Mode::Always { self.strip_h() } else { 0.0 };
        (self.size.1 - strip).max(50.0)
    }

    fn strip_h(&self) -> f32 {
        (BIG + 40.0) * self.dpi
    }

    /// Fotos werden nie ueber 100 % vergroessert, Videos fuellen den Bildschirm.
    fn fit(&self, w: f32, h: f32, video: bool) -> f32 {
        let s = (self.size.0 / w).min(self.view_h() / h);
        if video { s } else { s.min(1.0) }
    }

    fn zoom_at(&mut self, factor: f32, x: f32, y: f32) {
        let Some((w, h, _, video)) = self.content() else { return };
        let fit = self.fit(w, h, video);
        let (zoom, pan) = self.aim;
        let c = (x - self.size.0 / 2.0, y - self.view_h() / 2.0);
        let (new, pan) = anchored(zoom, pan, factor, (8.0 / fit).max(1.0), c, c);
        self.zoom_to(new, pan);
        self.load_full();
    }

    /// Zoomt ohne Nachgleiten. Was unter `from` lag, liegt danach unter `to`.
    fn zoom_now(&mut self, factor: f32, from: (f32, f32), to: (f32, f32)) {
        let Some((w, h, _, video)) = self.content() else { return };
        let fit = self.fit(w, h, video);
        let mid = (self.size.0 / 2.0, self.view_h() / 2.0);
        let c = |p: (f32, f32)| (p.0 - mid.0, p.1 - mid.1);
        self.aim = anchored(self.zoom, self.pan, factor, (8.0 / fit).max(1.0), c(from), c(to));
        (self.zoom, self.pan) = self.aim;
        self.clamp_pan();
        self.load_full();
    }

    /// Zwei Finger auf dem Touchscreen. None: Geste zu Ende.
    fn pinch(&mut self, now: Option<((f32, f32), f32)>) {
        let old = std::mem::replace(&mut self.pinch, now.filter(|p| p.1 > 0.0 && self.panel.is_none()));
        if let (Some(a), Some(b)) = (old, self.pinch) {
            self.zoom_now(b.1 / a.1, a.0, b.0);
        }
    }

    /// Doppelklick: hinein bis zur Originalgroesse, mindestens aber doppelt so gross, und wieder zurueck.
    fn zoom_toggle(&mut self, x: i32, y: i32) {
        if self.aim.0 > 1.0 {
            self.zoom_to(1.0, (0.0, 0.0));
        } else if let Some((w, h, _, v)) = self.content() {
            self.zoom_at((1.0 / self.fit(w, h, v)).max(2.0), x as f32, y as f32);
        }
    }

    /// Vergroessert reicht das verkleinerte Foto nicht mehr.
    fn load_full(&mut self) {
        if self.aim.0 > 1.0 && self.kind == Kind::Image {
            self.cache.st.lock().unwrap().want_full = Some(self.path.clone());
            self.cache.wake();
        }
        self.dirty = true;
    }

    fn zooming(&self) -> bool {
        self.aim != (self.zoom, self.pan)
    }

    fn zoom_to(&mut self, zoom: f32, pan: (f32, f32)) {
        if !self.zooming() {
            self.aim_at = Instant::now();
        }
        self.aim = (zoom, pan);
        if !animations() {
            (self.zoom, self.pan) = self.aim;
        }
        self.clamp_pan();
        self.dirty = true;
    }

    /// Naehert Zoom und Verschiebung dem Ziel an, der Punkt unter der Maus bleibt dabei stehen.
    fn step_zoom(&mut self) -> bool {
        if !self.zooming() {
            return false;
        }
        let dt = self.aim_at.elapsed().as_secs_f32().min(0.034);
        self.aim_at = Instant::now();
        (self.zoom, self.pan) = glide(self.zoom, self.pan, self.aim, dt);
        self.dirty = true;
        self.zooming()
    }

    fn clamp_pan(&mut self) {
        let Some((w, h, _, video)) = self.content() else { return };
        let still = !self.zooming();
        let s = self.fit(w, h, video) * self.aim.0;
        let mx = ((w * s - self.size.0) / 2.0).max(0.0);
        let my = ((h * s - self.view_h()) / 2.0).max(0.0);
        let p = self.aim.1;
        self.aim.1 = (p.0.clamp(-mx, mx), p.1.clamp(-my, my));
        if still {
            self.pan = self.aim.1;
        }
    }

    // ---------- Zeichnen ----------

    fn update_video(&mut self) {
        let Some(v) = &self.video else { return };
        // Vor dem Sprung an die gemerkte Stelle soll nicht kurz der Anfang zu sehen sein.
        if !v.ready || v.resume.is_some() && self.seek.is_some() || !v.tick() {
            return;
        }
        // Zielgroesse: nur so viele Pixel, wie wirklich zu sehen sind.
        let (nw, nh) = v.size;
        let s = if self.zoom > 1.0 || self.aim.0 > 1.0 { 1.0 } else { (self.size.0.max(self.size.1) / nw.max(nh) as f32).min(1.0) };
        let (w, h) = (((nw as f32 * s) as u32).max(2), ((nh as f32 * s) as u32).max(2));
        if self.vsurf.as_ref().is_none_or(|x| (x.w, x.h) != (w, h)) {
            let Some(gpu) = &self.gfx.video else { return };
            let surf = gpu.surface(&self.gfx.dev, w, h).and_then(|s| Ok(VideoSurface { bmp: bitmap_from(&self.gfx.d2d, &s.tex, true)?, s, w, h }));
            if let Err(e) = &surf {
                log(|| format!("Videotextur: {e}"));
            }
            let surf = surf.ok();
            let Some(surf) = surf else { return };
            // Erst uebernehmen, wenn wirklich ein Bild darin liegt, sonst blitzt es schwarz.
            let r = surf.s.update(v);
            log(|| format!("erstes Videobild {w}x{h}: {r:?}"));
            if r.is_ok() {
                self.failed = false;
                if self.tries > 0 {
                    log(|| format!("Video laeuft im Versuch {}", self.tries + 1));
                }
                if let Some(to) = self.video.as_mut().and_then(|v| v.resume.take()) {
                    self.toast(format!("{} {}", tr("Weiter bei"), clock(to)));
                }
                self.vsurf = Some(surf);
                self.dirty = true;
            }
        } else if let Some(x) = &self.vsurf {
            if x.s.update(v).is_ok() {
                self.dirty = true;
            }
        }
    }

    /// Gibt Ton und Untertiteln die Zeit vor und holt fertige Untertitel ab.
    fn update_tracks(&mut self) {
        let Some(v) = &self.video else {
            self.tracks = None;
            self.sub = None;
            return;
        };
        let Some(t) = &mut self.tracks else { return };
        unsafe {
            match &self.seek {
                Some(s) => t.feed(s.to, false),
                None => t.feed(v.engine.GetCurrentTime(), !v.engine.IsPaused().as_bool() && !v.engine.IsEnded().as_bool()),
            }
        }
        let own = t.own_changed();
        if let Some(i) = t.image() {
            self.sub = i.and_then(|img| {
                let bmp = sub_bitmap(&self.gfx.d2d, &img).map_err(|e| log(|| format!("Untertitelbild: {e}"))).ok()?;
                Some(SubBitmap { bmp, img })
            });
            self.dirty = true;
        }
        if own {
            self.apply_audio();
        }
        if let Some((w, h, _, true)) = self.content() {
            // Bei starkem Zoom reicht die Groesse des Fensters, sonst wuerden die Bilder riesig.
            let s = self.fit(w, h, true) * self.aim.0.min(2.0);
            if let Some(t) = &self.tracks {
                t.set_size((w * s).round() as u32, (h * s).round() as u32);
            }
        }
    }

    fn draw_sub(&self, d: &ID2D1DeviceContext, x: f32, y: f32, dw: f32, dh: f32) {
        let Some(s) = &self.sub else { return };
        let (l, t, w, h) = s.img.rect;
        let (cw, ch) = s.img.canvas;
        let kx = dw / cw as f32;
        // Bei beschnittenen Filmen passt die Hoehe der Vorlage nicht zum Video: gleichmaessig skalieren, mittig legen.
        let ky = if s.img.bitmap { kx } else { dh / ch as f32 };
        let top = y - ch as f32 * ky / 2.0;
        let bottom = (top + (t + h) as f32 * ky).min(self.size.1);
        let left = x - dw / 2.0 + l as f32 * kx;
        let r = D2D_RECT_F { left, top: bottom - h as f32 * ky, right: left + w as f32 * kx, bottom };
        let mode = if s.img.bitmap { D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC } else { D2D1_INTERPOLATION_MODE_LINEAR };
        unsafe { d.DrawBitmap(&s.bmp, Some(&r), self.opacity, mode, None, None) };
    }

    /// Zeigt das naechste Bild einer Animation, wenn es Zeit ist. Liefert, wann wieder nachzusehen ist.
    fn update_anim(&mut self) -> Option<Duration> {
        let (s, a) = (self.shown.as_ref()?, self.anim.as_mut()?);
        if a.last && !self.repeat || a.player.over() {
            return None;
        }
        let d = Duration::from_millis(a.ms as u64);
        if let Some(left) = d.checked_sub(a.since.elapsed()).filter(|l| !l.is_zero()) {
            return Some(left);
        }
        // Kommt das Auspacken nicht nach, laeuft die Animation langsamer.
        let Some(f) = a.player.next() else { return Some(Duration::from_millis(3)) };
        // Im Takt bleiben, aber nach einer Pause nichts aufholen.
        let now = Instant::now();
        a.since = if now - a.since < d + Duration::from_millis(40) { a.since + d } else { now };
        (a.ms, a.last) = (f.ms, f.last);
        if f.px.len() == s.pic.w as usize * s.pic.h as usize * 4 {
            unsafe { self.gfx.ctx.UpdateSubresource(&s.pic.tex, 0, None, f.px.as_ptr() as _, s.pic.w * 4, 0) };
            self.dirty = true;
        }
        a.now = Some(f);
        Some(Duration::from_millis(a.ms as u64).saturating_sub(a.since.elapsed()).max(Duration::from_millis(1)))
    }

    /// Kann die Ebene mit vollem Helligkeitsumfang benutzt werden?
    fn hdr_ready(&mut self) -> bool {
        if self.gfx.dcomp.is_none() || self.hdr_broken {
            return false;
        }
        if let Some((m, on)) = self.hdr_check.take().and_then(|t| t.join().ok()) {
            self.hdr_monitor = Some((HMONITOR(m as _), on));
        }
        let m = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        match self.hdr_monitor {
            Some((known, on)) if known == m => on,
            _ => {
                let on = hdr::monitor_on(m);
                self.hdr_monitor = Some((m, on));
                on
            }
        }
    }

    fn hdr_layer(&mut self) -> Result<&mut hdr::Layer> {
        if self.hdr.is_none() {
            let dcomp = self.gfx.dcomp.as_ref().ok_or(Error::from(E_FAIL))?;
            let size = (self.size.0 as u32, self.size.1 as u32);
            let t = Instant::now();
            self.hdr = Some(hdr::Layer::new(&self.gfx.dev, &self.gfx.d2d, dcomp, size)?);
            log(|| format!("HDR-Ebene angelegt in {:?}", t.elapsed()));
        }
        self.hdr.as_mut().ok_or(Error::from(E_FAIL))
    }

    fn hdr_failed(&mut self, e: Error) {
        log(|| format!("HDR-Ebene: {e}"));
        self.hdr = None;
        self.hdr_broken = true;
    }

    /// Gerade ist nichts in HDR zu sehen: Ebene leer bereithalten, solange der Ordner HDR-Bilder haben kann.
    fn rest_hdr(&mut self) {
        if !self.hdr_folder || !self.hdr_ready() {
            self.hdr = None;
        } else if let Err(e) = self.hdr_layer().and_then(|l| l.clear()) {
            self.hdr_failed(e);
        }
    }

    /// Zeichnet das Bild in die HDR-Ebene. Liefert false, wenn die normale Darstellung einspringen muss.
    fn show_hdr(&mut self, tex: &ID3D11Texture2D, look: hdr::Look) -> bool {
        let size = (self.size.0 as u32, self.size.1 as u32);
        if let Err(e) = self.hdr_layer().and_then(|l| l.show(tex, size, look)) {
            self.hdr_failed(e);
        }
        self.hdr.is_some()
    }

    fn render(&mut self) -> Result<()> {
        self.dirty = false;
        let bright = self.shown.as_ref().filter(|_| self.vsurf.is_none()).and_then(|s| s.pic.hdr.as_ref()).map(|h| h.0.clone());
        let bright = bright.filter(|_| self.hdr_ready());
        let mut in_hdr = false;
        let mut glow = None;
        let d = self.gfx.d2d.clone();
        let lock = self.vsurf.as_ref().and_then(|v| v.s.lock());
        unsafe {
            d.BeginDraw();
            d.SetTransform(&Matrix3x2::identity());
            let [cr, cg, cb, ca] = if (self.gfx.alpha || self.backdrop.solid()) && !(self.full && self.kind == Kind::Video) {
                self.backdrop.tint()
            } else {
                Backdrop::Black.tint()
            };
            // Blende: alles in eine Ebene zeichnen und diese mit Deckkraft auftragen. Ausserhalb der Blende
            // laeuft hier nichts Zusaetzliches.
            let fading = self.opacity < 1.0;
            if fading {
                d.Clear(Some(&rgba(0.0, 0.0, 0.0, if self.gfx.alpha { 0.0 } else { 1.0 })));
                let all = D2D_RECT_F { left: 0.0, top: 0.0, right: self.size.0, bottom: self.size.1 };
                let layer = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: all,
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                    maskTransform: Matrix3x2::identity(),
                    opacity: self.opacity,
                    ..Default::default()
                };
                d.PushLayer(&layer, None);
            }
            d.Clear(Some(&rgba(cr, cg, cb, ca)));
            let bmp = match (&self.vsurf, &self.shown) {
                (Some(v), _) => Some((v.bmp.clone(), v.w as f32, v.h as f32)),
                (None, Some(s)) => Some((s.bmp.clone(), s.pic.w as f32, s.pic.h as f32)),
                _ => None,
            };
            if let (Some((bmp, bw, bh)), Some((w, h, orient, video))) = (bmp, self.content()) {
                let s = self.fit(w, h, video) * self.zoom;
                // Auf ganze Pixel legen, damit 1:1 dekodierte Bilder scharf bleiben. Waehrend des Zooms wuerde
                // das Runden ruckeln.
                let moving = self.zooming();
                let px = |v: f32| if moving { v } else { v.round() };
                let (dw, dh) = (px(w * s), px(h * s));
                let x = px((self.size.0 - dw) / 2.0 + self.pan.0) + dw / 2.0;
                let y = px((self.view_h() - dh) / 2.0 + self.pan.1) + dh / 2.0;
                let (sx, sy) = if swapped(orient) { (dh / bw, dw / bh) } else { (dw / bw, dh / bh) };
                let (m11, m12, m21, m22) = match orient {
                    2 => (-1.0, 0.0, 0.0, 1.0),
                    3 => (-1.0, 0.0, 0.0, -1.0),
                    4 => (1.0, 0.0, 0.0, -1.0),
                    5 => (0.0, 1.0, 1.0, 0.0),
                    6 => (0.0, 1.0, -1.0, 0.0),
                    7 => (0.0, -1.0, -1.0, 0.0),
                    8 => (0.0, -1.0, 1.0, 0.0),
                    _ => (1.0, 0.0, 0.0, 1.0),
                };
                let at = Matrix3x2 {
                    m11: m11 * sx,
                    m12: m12 * sx,
                    m21: m21 * sy,
                    m22: m22 * sy,
                    m31: x,
                    m32: y,
                };
                d.SetTransform(&at);
                let exact = !moving && (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3;
                let mode = if exact || sx >= 3.0 {
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                } else if self.vsurf.is_some() {
                    D2D1_INTERPOLATION_MODE_LINEAR
                } else {
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
                };
                let r = D2D_RECT_F { left: -bw / 2.0, top: -bh / 2.0, right: bw / 2.0, bottom: bh / 2.0 };
                if std::mem::take(&mut self.blank) && animations() {
                    self.appear = Some(Instant::now());
                }
                let k = self.appear.map_or(1.0, |t| (t.elapsed().as_secs_f32() / FADE_IN).min(1.0));
                if k < 1.0 {
                    self.dirty = true;
                } else {
                    self.appear = None;
                }
                let o = 1.0 - (1.0 - k).powi(3);
                glow = bright.map(|t| (t, hdr::Look { at, opacity: o * self.opacity, mode }));
                in_hdr = glow.is_some();
                if in_hdr {
                    // Loch in der Oberflaeche, dahinter liegt das Bild.
                    let b = &self.gfx.brush;
                    b.SetColor(&rgba(0.0, 0.0, 0.0, 0.0));
                    d.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
                    d.FillRectangle(&r, b);
                    d.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
                } else {
                    d.DrawBitmap(&bmp, Some(&r), o, mode, None, None);
                }
                d.SetTransform(&Matrix3x2::identity());
                if self.vsurf.is_some() {
                    self.draw_sub(&d, x, y, dw, dh);
                }
            } else {
                self.blank = true;
            }
            if self.failed {
                let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let hint = if self.kind == Kind::Video {
                    tr("Windows kann dieses Video nicht abspielen.")
                } else {
                    tr("Windows kann dieses Bild nicht lesen.")
                };
                let text = if self.empty {
                    tr("In diesem Ordner sind keine Fotos oder Videos mehr.").into()
                } else {
                    format!("{name}\n{hint}{}{}", if self.why.is_empty() { "" } else { "\n" }, self.why)
                };
                self.label(&d, &text, self.size.1 / 2.0)?;
            } else if let Some((t, _)) = &self.toast {
                let above = if self.strip.alpha > 0.0 { self.strip_h() } else { 30.0 * self.dpi };
                self.label(&d, t, self.size.1 - above - 24.0 * self.dpi)?;
            }
            self.draw_rail(&d)?;
            if self.strip.alpha > 0.0 {
                self.draw_strip(&d);
            }
            if let Some((x, y)) = self.auto {
                self.draw_anchor(&d, x as f32, y as f32);
            }
            if self.title.alpha > 0.0 && !self.failed {
                self.draw_title(&d)?;
            }
            if self.strip.free() {
                self.label(&d, &self.scrub_text(), self.size.1 - self.strip_h() - 24.0 * self.dpi)?;
            }
            self.draw_panel(&d)?;
            if self.buttons > 0.0 {
                self.draw_buttons(&d);
            }
            if self.bar {
                self.draw_volume(&d)?;
                self.draw_bar(&d);
            } else if self.timeline && self.toast.is_some() {
                self.draw_bar(&d);
            }
            if fading {
                d.PopLayer();
            }
            d.EndDraw(None, None)?;
            drop(lock);
            // Erst nach dem Zeichnen der Oberflaeche, damit sich beide nicht verschraenken.
            if let Some((t, look)) = glow {
                if !self.show_hdr(&t, look) {
                    // Noch einmal ohne HDR, statt ein Loch zu zeigen.
                    self.dirty = true;
                    return Ok(());
                }
            }
            self.gfx.swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        if !in_hdr {
            // Erst jetzt deckt die Oberflaeche wieder alles ab.
            self.rest_hdr();
        }
        if !self.first_present {
            self.first_present = true;
            self.title.show();
            log(|| "erstes Bild auf dem Schirm".into());
        }
        if !self.nav_logged && self.shown.as_ref().is_some_and(|s| s.path == self.path) {
            self.nav_logged = true;
            if let Some(t) = self.last_nav {
                log(|| format!("Wechsel sichtbar nach {:.1} ms", t.elapsed().as_secs_f64() * 1000.0));
            }
        }
        Ok(())
    }

    /// Dateiname oben in der Mitte, zwischen den Fensterknoepfen und ihrem Gegenueber.
    unsafe fn draw_title(&mut self, d: &ID2D1DeviceContext) -> Result<()> {
        let (k, a) = (self.dpi, self.title.alpha);
        let name: Vec<u16> = self.path.file_name().unwrap_or_default().to_string_lossy().encode_utf16().collect();
        let w = (self.size.0 - 2.0 * (3.0 * BTN_W + BTN_M + 34.0) * k).max(60.0 * k);
        let (t, h) = (BTN_M * k, BTN_H * k);
        let l = self.gfx.dwrite.CreateTextLayout(&name, &self.gfx.text, w, h)?;
        l.SetFontSize(14.0 * k, DWRITE_TEXT_RANGE { startPosition: 0, length: name.len() as u32 })?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let dots = self.gfx.dwrite.CreateEllipsisTrimmingSign(&self.gfx.text)?;
        l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &dots)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let (cx, pw) = (self.size.0 / 2.0, m.width.min(w) / 2.0 + 14.0 * k);
        self.title.half = pw;
        let rect = D2D_RECT_F { left: cx - pw, top: t, right: cx + pw, bottom: t + h };
        let b = &self.gfx.brush;
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.7 * a));
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 8.0 * k, radiusY: 8.0 * k }, b);
        b.SetColor(&rgba(1.0, 1.0, 1.0, a));
        d.DrawTextLayout(Vector2 { x: cx - w / 2.0, y: t }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        if self.title.open > 0.0 {
            self.draw_info(d, a * self.title.open)?;
        }
        Ok(())
    }

    /// Lage des Feldes mit den Angaben: halbe Breite, oben, Zeilenhoehe.
    fn info_box(&self) -> (f32, f32, f32) {
        let k = self.dpi;
        ((190.0 * k).min(self.size.0 / 2.0 - 8.0 * k), (BTN_M + BTN_H + 6.0) * k, 24.0 * k)
    }

    /// Alle Zeilen zur gezeigten Datei. Was zu einer anderen Datei gehoert, bleibt weg.
    fn info_lines(&self) -> Vec<info::Line> {
        let mut v = vec![];
        let ours = self.vsurf.is_some() || self.shown.as_ref().is_some_and(|s| s.path == self.path);
        if let Some((w, h, _, video)) = self.content().filter(|_| ours) {
            v.push(info::pixels(w, h, video));
        }
        if let Some((_, peak)) = self.shown.as_ref().filter(|s| s.path == self.path).and_then(|s| s.pic.hdr.as_ref()) {
            v.push(info::brightness(*peak, self.hdr.is_some()));
        }
        if let Some(i) = self.info.as_ref().filter(|i| i.path == self.path) {
            v.extend(i.lines.iter().cloned());
        }
        v
    }

    unsafe fn draw_info(&self, d: &ID2D1DeviceContext, a: f32) -> Result<()> {
        let k = self.dpi;
        let lines = self.info_lines();
        if lines.is_empty() {
            return Ok(());
        }
        let ((half, top, row), cx) = (self.info_box(), self.size.0 / 2.0);
        let pad = 10.0 * k;
        let rect = D2D_RECT_F { left: cx - half, top, right: cx + half, bottom: top + 2.0 * pad + lines.len() as f32 * row };
        let b = &self.gfx.brush;
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.82 * a));
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 10.0 * k, radiusY: 10.0 * k }, b);
        let dots = self.gfx.dwrite.CreateEllipsisTrimmingSign(&self.gfx.text)?;
        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
        for (i, (label, value)) in lines.iter().enumerate() {
            let y = top + pad + i as f32 * row;
            let x = cx - half + 18.0 * k;
            let split = 110.0 * k;
            for (t, x, w, o) in [(*label, x, split, 0.6), (value.as_str(), x + split, 2.0 * half - 36.0 * k - split, 1.0)] {
                let u: Vec<u16> = t.encode_utf16().collect();
                let l = self.gfx.dwrite.CreateTextLayout(&u, &self.gfx.text, w.max(1.0), row)?;
                l.SetFontSize(13.0 * k, DWRITE_TEXT_RANGE { startPosition: 0, length: u.len() as u32 })?;
                l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                l.SetTrimming(&trim, &dots)?;
                b.SetColor(&rgba(1.0, 1.0, 1.0, o * a));
                d.DrawTextLayout(Vector2 { x, y }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
        }
        Ok(())
    }

    /// Steht die Maus oben in der Mitte, bleibt der Name stehen und die Angaben klappen auf.
    fn title_hover(&mut self) {
        let k = self.dpi;
        let (x, y) = ((self.mouse.0 as f32 - self.size.0 / 2.0).abs(), self.mouse.1 as f32);
        let busy = self.panel.is_some() || self.drag != Drag::None || self.auto.is_some() || self.rail.strip.hover;
        let (half, top, row) = self.info_box();
        // Der Weg von den Zeilen zurueck zum Namen darf nicht dazwischen abreissen.
        let on_info = self.title.open > 0.5 && x < half && y < top + 20.0 * k + self.info_lines().len() as f32 * row;
        let on_name = x < self.title.half.max(100.0 * k) && y < (BTN_M + BTN_H + 4.0) * k;
        let inside = self.mouse.0 >= 0 && y >= 0.0 && !self.near_buttons() && (on_name || on_info);
        self.title.hover = self.title.on && inside && !busy && !self.cursor_hidden && !self.failed;
    }

    /// Fordert die Angaben an, sobald sie gebraucht werden. Es laeuft hoechstens eine Anfrage.
    fn update_info(&mut self) {
        if self.title.hover && !self.info_busy && self.info.as_ref().is_none_or(|i| i.path != self.path) {
            self.info_busy = true;
            let hwnd = self.hwnd.0 as usize;
            info::load(self.path.clone(), move |i| unsafe {
                let p = Box::into_raw(Box::new(i));
                if PostMessageW(Some(HWND(hwnd as _)), WM_INFO, WPARAM(0), LPARAM(p as isize)).is_err() {
                    drop(Box::from_raw(p));
                }
            });
        }
    }

    fn info_found(&mut self, i: info::Info) {
        self.info_busy = false;
        self.info = Some(i);
        self.dirty = true;
    }

    unsafe fn label(&self, d: &ID2D1DeviceContext, text: &str, cy: f32) -> Result<()> {
        let u: Vec<u16> = text.encode_utf16().collect();
        let l = self.gfx.dwrite.CreateTextLayout(&u, &self.gfx.text, self.size.0 * 0.9, 200.0 * self.dpi)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let (pw, ph) = (m.width / 2.0 + 14.0 * self.dpi, m.height / 2.0 + 7.0 * self.dpi);
        let cx = self.size.0 / 2.0;
        let r = D2D_RECT_F { left: cx - pw, top: cy - ph, right: cx + pw, bottom: cy + ph };
        let b = &self.gfx.brush;
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.75));
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 8.0 * self.dpi, radiusY: 8.0 * self.dpi }, b);
        b.SetColor(&rgba(1.0, 1.0, 1.0, 1.0));
        let o = Vector2 { x: self.size.0 * 0.05, y: cy - 100.0 * self.dpi };
        d.DrawTextLayout(o, &l, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        Ok(())
    }

    unsafe fn draw_bar(&self, d: &ID2D1DeviceContext) {
        let Some(v) = &self.video else { return };
        let dur = v.duration();
        if dur <= 0.0 {
            return;
        }
        let f = (self.seek.as_ref().map_or_else(|| v.engine.GetCurrentTime(), |s| s.to) / dur).clamp(0.0, 1.0) as f32;
        let (l, r, y) = self.bar_rect();
        let h = 2.5 * self.dpi;
        let b = &self.gfx.brush;
        let line = |x: f32, c: D2D1_COLOR_F| {
            b.SetColor(&c);
            let rect = D2D_RECT_F { left: l, top: y - h, right: x, bottom: y + h };
            d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: h, radiusY: h }, b);
        };
        line(r, rgba(0.6, 0.6, 0.6, 0.55));
        line(l + (r - l) * f, rgba(1.0, 1.0, 1.0, 0.95));
        // Beim Spulen mit dem Rad steht die Zeit ueber dem Balkenende, sonst an der Maus.
        let turning = self.wheel_seek.is_some_and(|t| t.elapsed() < WHEEL_SEEK_HOLD);
        let at = if self.drag != Drag::Seek && turning {
            l + (r - l) * f
        } else if self.drag == Drag::Seek || self.on_bar(self.mouse.0, self.mouse.1) {
            (self.mouse.0 as f32).clamp(l, r)
        } else {
            return;
        };
        let t = clock(dur * ((at - l) / (r - l)) as f64);
        let _ = self.bubble(d, &format!("{t} / {}", clock(dur)), at, y - 27.0 * self.dpi);
    }

    /// Kleines Schild mit der Mitte bei x, y. Bleibt immer ganz im Fenster.
    unsafe fn bubble(&self, d: &ID2D1DeviceContext, text: &str, x: f32, y: f32) -> Result<()> {
        let k = self.dpi;
        let u: Vec<u16> = text.encode_utf16().collect();
        let l = self.gfx.dwrite.CreateTextLayout(&u, &self.gfx.text, 400.0 * k, 40.0 * k)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let (pw, ph) = (m.width / 2.0 + 10.0 * k, m.height / 2.0 + 4.0 * k);
        let x = x.min(self.size.0 - pw - 6.0 * k).max(pw + 6.0 * k);
        let rect = D2D_RECT_F { left: x - pw, top: y - ph, right: x + pw, bottom: y + ph };
        let b = &self.gfx.brush;
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.85));
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 7.0 * k, radiusY: 7.0 * k }, b);
        b.SetColor(&rgba(1.0, 1.0, 1.0, 1.0));
        d.DrawTextLayout(Vector2 { x: x - 200.0 * k, y: y - 20.0 * k }, &l, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        Ok(())
    }

    /// Wo ein Klick die Zeitleiste trifft.
    fn on_bar(&self, x: i32, y: i32) -> bool {
        let (l, r, cy) = self.bar_rect();
        let k = self.dpi;
        self.bar && (y as f32 - cy).abs() <= 16.0 * k && (l - 12.0 * k..=r + 12.0 * k).contains(&(x as f32))
    }

    /// Wo das Mausrad spult statt die Datei zu wechseln. Bewusst viel hoeher als die Zeitleiste selbst, und nach dem
    /// ersten Schritt gilt der ganze untere Bereich, damit ein Verrutschen nicht die Datei wechselt.
    fn wheel_seeks(&self, y: i32) -> bool {
        let up = self.size.1 - y as f32;
        let held = self.wheel_seek.is_some_and(|t| t.elapsed() < WHEEL_SEEK_HOLD);
        // Wer gerade durch Dateien blaettert, soll nicht an einem Video haengenbleiben.
        let browsing = self.last_nav.is_some_and(|t| t.elapsed() < Duration::from_millis(600));
        self.bar && !browsing && keys::mods() == 0 && self.panel.is_none()
            && (up <= WHEEL_SEEK_ZONE * self.dpi || held && up <= self.strip_h() + 40.0 * self.dpi)
    }

    /// Linkes und rechtes Ende sowie Mitte der Zeitleiste.
    fn bar_rect(&self) -> (f32, f32, f32) {
        (24.0 * self.dpi, self.volume_rect().0 - 48.0 * self.dpi, self.size.1 - 16.0 * self.dpi)
    }

    /// Lautstaerkeregler unten rechts, links davon sitzt der Lautsprecher.
    fn volume_rect(&self) -> (f32, f32, f32) {
        let r = self.size.0 - 26.0 * self.dpi;
        (r - (100.0 * self.dpi).min(self.size.0 * 0.2), r, self.size.1 - 16.0 * self.dpi)
    }

    unsafe fn draw_volume(&self, d: &ID2D1DeviceContext) -> Result<()> {
        let (l, r, y) = self.volume_rect();
        let k = self.dpi;
        let b = &self.gfx.brush;
        let vol = if self.muted { 0 } else { self.volume };
        // Dunkle Unterlage, damit der Regler auch auf hellen Videos zu sehen ist.
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.55));
        let rect = D2D_RECT_F { left: l - 34.0 * k, top: y - 12.0 * k, right: r + 12.0 * k, bottom: y + 12.0 * k };
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 12.0 * k, radiusY: 12.0 * k }, b);

        let x = l + (r - l) * vol as f32 / 100.0;
        let h = 2.0 * k;
        for (right, c) in [(r, rgba(0.7, 0.7, 0.7, 0.55)), (x, rgba(1.0, 1.0, 1.0, 0.95))] {
            b.SetColor(&c);
            let rect = D2D_RECT_F { left: l, top: y - h, right, bottom: y + h };
            d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: h, radiusY: h }, b);
        }
        b.SetColor(&rgba(1.0, 1.0, 1.0, 1.0));
        d.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { x, y }, radiusX: 6.0 * k, radiusY: 6.0 * k }, b);

        // Lautsprecher
        let o = l - 26.0 * k;
        let p = |px: f32, py: f32| Vector2 { x: o + px * k, y: y + py * k };
        let g = d.GetFactory()?.CreatePathGeometry()?;
        let sink = g.Open()?;
        sink.BeginFigure(p(0.0, -2.5), D2D1_FIGURE_BEGIN_FILLED);
        for q in [p(3.0, -2.5), p(7.0, -6.0), p(7.0, 6.0), p(3.0, 2.5), p(0.0, 2.5)] {
            sink.AddLine(q);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        d.FillGeometry(&g, b, None);
        let w = 1.4 * k;
        if vol == 0 {
            d.DrawLine(p(9.5, -3.0), p(15.5, 3.0), b, w, None);
            d.DrawLine(p(9.5, 3.0), p(15.5, -3.0), b, w, None);
        } else {
            let waves: &[(f32, f32)] = if vol < 50 { &[(9.5, 2.5)] } else { &[(9.5, 2.5), (12.0, 5.0)] };
            for &(wx, wy) in waves {
                let g = d.GetFactory()?.CreatePathGeometry()?;
                let sink = g.Open()?;
                sink.BeginFigure(p(wx, -wy), D2D1_FIGURE_BEGIN_HOLLOW);
                for i in -3..=4 {
                    let t = i as f32 / 4.0;
                    sink.AddLine(p(wx + (1.0 - t * t) * wy * 0.45, t * wy));
                }
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()?;
                d.DrawGeometry(&g, b, w, None);
            }
        }
        Ok(())
    }

    /// Mittellinie der Galerie.
    fn strip_y(&self) -> f32 {
        self.size.1 - (28.0 + BIG / 2.0) * self.dpi
    }

    fn update_strip(&mut self) -> bool {
        let was_free = self.strip.free();
        let moving = self.strip.step(self.cur, self.list.len());
        if was_free {
            self.go(self.strip.nearest());
            if !self.strip.free() {
                self.strip_done();
            }
        }
        if self.strip.alpha > 0.0 {
            let r = self.strip.range(self.size.0 / 2.0 / self.dpi, self.list.len());
            if r != self.thumb_range {
                // Sichtbares zuerst, von der Mitte nach aussen, dazu etwas Vorrat.
                let (a, b) = (r.start.saturating_sub(12), (r.end + 12).min(self.list.len()));
                let mut idx: Vec<usize> = (a..b).collect();
                idx.sort_by_key(|&i| i.abs_diff(self.cur));
                self.thumbs.want(idx.iter().map(|&i| self.list[i].clone()).collect(), &self.list, self.cur);
                if self.thumb_bmps.len() > 400 {
                    // Die Umgebung behalten, sonst muessten beim Zurueckscrollen alle auf einmal neu entstehen.
                    let (a, b) = (r.start.saturating_sub(120), (r.end + 120).min(self.list.len()));
                    let keep: std::collections::HashSet<_> = self.list[a..b].iter().map(|i| &i.path).collect();
                    self.thumb_bmps.retain(|p, _| keep.contains(p));
                }
                self.thumb_range = r;
            }
        }
        if moving {
            self.dirty = true;
        }
        moving
    }

    unsafe fn draw_strip(&mut self, d: &ID2D1DeviceContext) {
        let a = self.strip.alpha;
        let b = self.gfx.brush.clone();
        let (cx, cy) = (self.size.0 / 2.0, self.strip_y() + (1.0 - a) * 24.0 * self.dpi);
        let list = self.list.clone();
        for i in self.thumb_range.clone() {
            let Some(it) = list.get(i) else { break };
            let (x, w) = self.strip.cell(i);
            let (x, h) = (cx + x * self.dpi, w * self.dpi / 2.0);
            // Zum Rand hin weich auslaufen.
            let edge = ((self.size.0 / 2.0 - (x - cx).abs()) / (70.0 * self.dpi)).clamp(0.0, 1.0);
            let rect = D2D_RECT_F { left: x - h, top: cy - h, right: x + h, bottom: cy + h };
            let thumb = self.thumbs.get(&it.path);
            let fresh = thumb.as_ref().map_or(0.0, |t| (t.1.elapsed().as_secs_f32() / 0.15).min(1.0));
            let grow = (w - strip::CELL) / (BIG - strip::CELL);
            let o = a * edge * (0.72 + 0.28 * grow);
            if fresh < 1.0 {
                b.SetColor(&rgba(0.35, 0.35, 0.35, 0.45 * o * (1.0 - fresh)));
                let r = h * 0.24;
                d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: r, radiusY: r }, &b);
            }
            if let Some((tex, _)) = thumb {
                if !self.thumb_bmps.contains_key(&it.path) {
                    if let Ok(bmp) = bitmap_from(d, &tex, false) {
                        self.thumb_bmps.insert(it.path.clone(), bmp);
                    }
                }
                if let Some(bmp) = self.thumb_bmps.get(&it.path) {
                    d.DrawBitmap(bmp, Some(&rect), o * fresh, D2D1_INTERPOLATION_MODE_MULTI_SAMPLE_LINEAR, None, None);
                }
                if fresh < 1.0 {
                    self.dirty = true;
                }
            }
            if grow > 0.0 {
                b.SetColor(&rgba(1.0, 1.0, 1.0, a * grow));
                let g = 2.0 * self.dpi;
                let rect = D2D_RECT_F { left: rect.left - g, top: rect.top - g, right: rect.right + g, bottom: rect.bottom + g };
                let r = h * 0.24 + g;
                d.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: r, radiusY: r }, &b, 2.0 * self.dpi, None);
            }
        }
    }

    /// Orientierung beim Durchfahren: Position und je nach Sortierung Datum oder Name.
    fn scrub_text(&self) -> String {
        let Some(it) = self.list.get(self.cur) else { return String::new() };
        let what = match self.sort {
            SortKey::Taken => dates::text(it.taken.filter(|&t| t > 0).unwrap_or(it.mtime)),
            SortKey::Modified => dates::text(it.mtime),
            _ => it.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        };
        format!("{what}   {} / {}", self.cur + 1, self.list.len())
    }

    /// Beginnt schnelles Bewegen der Leiste, egal ob per Ziehen oder Mittelklick.
    fn free_strip(&mut self, m: Motion) {
        self.strip.motion = m;
        self.cache.st.lock().unwrap().only_current = true;
        self.dirty = true;
    }

    /// Haelt die Leiste an. Liefert false, wenn sie sich nicht frei bewegt hat.
    fn stop_strip(&mut self) -> bool {
        if !self.strip.free() {
            return false;
        }
        self.strip.motion = Motion::Follow;
        self.strip_done();
        true
    }

    fn stop_and_dismiss(&mut self) -> bool {
        self.stop_strip();
        self.strip.dismiss()
    }

    fn strip_done(&mut self) {
        self.auto = None;
        self.cache.st.lock().unwrap().only_current = false;
        self.cache.wake();
        self.strip.poke();
        self.dirty = true;
    }

    fn drag_strip(&mut self, x: i32) {
        let Drag::Strip(x0, moved) = self.drag else { return };
        if !moved {
            if ((x - x0) as f32).abs() < 4.0 * self.dpi {
                return;
            }
            self.drag = Drag::Strip(x, true);
            self.free_strip(Motion::Drag);
            self.fling = (x, Instant::now(), 0.0);
            return;
        }
        let (px, at, v) = self.fling;
        let dt = at.elapsed().as_secs_f32();
        // Mausereignisse kommen teils im Millisekundenabstand, erst sammeln.
        if dt < 0.004 {
            return;
        }
        // Nach links ziehen bringt die naechsten Bilder, wie auf dem Handy.
        let now = (px - x) as f32 / self.dpi / dt;
        let v = v + (now - v) * (1.0 - (-dt / 0.03).exp());
        self.fling = (x, Instant::now(), v);
        let speed = strip::drag_speed(now.abs().min(v.abs() * 1.5), self.list.len());
        self.strip.shift(now.signum() * speed * dt, self.list.len());
        self.dirty = true;
    }

    fn drop_strip(&mut self) {
        let (_, at, v) = self.fling;
        let v = strip::drag_speed(v, self.list.len());
        // Vor dem Loslassen angehalten heisst: genau hier bleiben.
        if at.elapsed() < Duration::from_millis(60) && v.abs() > 6.0 {
            self.free_strip(Motion::Coast(v));
        } else {
            self.stop_strip();
        }
    }

    fn auto_move(&mut self, x: i32) {
        if let Some((x0, _)) = self.auto {
            let v = strip::auto_speed((x - x0) as f32 / self.dpi, self.list.len());
            self.strip.motion = Motion::Auto(v);
            self.dirty = true;
        }
    }

    /// Mittlere Taste. Liefert true, wenn sie der Galerie galt und das Fenster offen bleiben soll.
    fn middle_down(&mut self, x: i32, y: i32) -> bool {
        if self.auto.is_some() {
            self.stop_strip();
            return true;
        }
        if !self.in_strip(x, y) {
            return false;
        }
        self.auto = Some((x, y));
        self.free_strip(Motion::Auto(0.0));
        true
    }

    fn middle_up(&mut self) {
        // Gehalten und gezogen: beim Loslassen Schluss. Nur geklickt: laeuft weiter bis zum naechsten Klick.
        if matches!(self.strip.motion, Motion::Auto(v) if v != 0.0) {
            self.stop_strip();
        }
    }

    unsafe fn draw_anchor(&self, d: &ID2D1DeviceContext, x: f32, y: f32) {
        let b = &self.gfx.brush;
        let k = self.dpi;
        let e = |r: f32| D2D1_ELLIPSE { point: Vector2 { x, y }, radiusX: r * k, radiusY: r * k };
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.75));
        d.FillEllipse(&e(15.0), b);
        b.SetColor(&rgba(1.0, 1.0, 1.0, 0.95));
        d.DrawEllipse(&e(15.0), b, 1.5 * k, None);
        d.FillEllipse(&e(2.5), b);
        for s in [-1.0, 1.0] {
            let tip = Vector2 { x: x + s * 11.0 * k, y };
            for dy in [-4.0, 4.0] {
                d.DrawLine(tip, Vector2 { x: x + s * 7.0 * k, y: y + dy * k }, b, 1.5 * k, None);
            }
        }
    }

    /// Irgendwo auf der sichtbaren Bilderreihe, auch in den Luecken?
    fn in_strip(&self, x: i32, y: i32) -> bool {
        let r = &self.thumb_range;
        if self.strip.alpha < 0.3 || r.is_empty() || (y as f32 - self.strip_y()).abs() > BIG / 2.0 * self.dpi {
            return false;
        }
        let (a, wa) = self.strip.cell(r.start);
        let (b, wb) = self.strip.cell(r.end - 1);
        let x = (x as f32 - self.size.0 / 2.0) / self.dpi;
        x >= a - wa / 2.0 && x <= b + wb / 2.0
    }

    fn strip_hit(&self, x: i32, y: i32) -> Option<usize> {
        if self.strip.alpha < 0.3 || (y as f32 - self.strip_y()).abs() > BIG / 2.0 * self.dpi {
            return None;
        }
        self.thumb_range.clone().find(|&i| {
            let (cx, w) = self.strip.cell(i);
            (x as f32 - self.size.0 / 2.0 - cx * self.dpi).abs() <= (w / 2.0 + 3.0) * self.dpi
        })
    }

    fn resized(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w as f32, h as f32) == self.size {
            return;
        }
        if let Err(e) = self.gfx.resize(w, h) {
            log(|| format!("Groesse aendern: {e}"));
            return;
        }
        log(|| format!("Fenster {w}x{h}"));
        self.size = (w as f32, h as f32);
        self.clamp_pan();
        self.frame();
    }

    /// Ein Durchlauf ausserhalb der Hauptschleife (waehrend Verschieben, Menue, Groessenaenderung).
    fn frame(&mut self) {
        self.pump();
        self.dirty = true;
        if self.first_present {
            let _ = self.render();
        }
    }

    // ---------- Ein- und Ausblenden ----------

    fn start_fade(&mut self, closing: bool) {
        self.fade = Some((Instant::now(), closing));
        self.set_opacity(if closing { self.opacity } else { 0.0 });
    }

    fn set_opacity(&mut self, o: f32) {
        if let Some(l) = &self.acrylic {
            l.set_opacity(o);
        }
        self.opacity = o;
        self.dirty = true;
    }

    /// Liefert true, solange die Blende laeuft.
    fn step_fade(&mut self) -> bool {
        let Some((t, closing)) = self.fade else { return false };
        let k = (t.elapsed().as_secs_f32() / if closing { FADE_OUT } else { FADE_IN }).min(1.0);
        if closing {
            self.set_opacity(1.0 - k * k);
            if let Some(v) = &self.video {
                unsafe {
                    let _ = v.engine.SetVolume(self.gain() * (1.0 - k) as f64);
                }
            }
            if k >= 1.0 {
                post(self.hwnd, WM_DONE);
            }
            // Der Inhalt bleibt unsichtbar, bis WM_DONE das Programm beendet.
            return k < 1.0;
        }
        self.set_opacity(1.0 - (1.0 - k).powi(3));
        if k >= 1.0 {
            self.fade = None;
            log(|| "eingeblendet".into());
        }
        true
    }

    // ---------- Fensterknoepfe ----------

    /// Ist die Maus in der Naehe der oberen rechten Ecke?
    fn near_buttons(&self) -> bool {
        let (x, y) = (self.mouse.0 as f32, self.mouse.1 as f32);
        !self.cursor_hidden
            && matches!(self.drag, Drag::None | Drag::Button(_))
            && self.auto.is_none()
            && x >= self.size.0 - 260.0 * self.dpi
            && y >= 0.0
            && y <= 110.0 * self.dpi
    }

    /// 0 = Minimieren, 1 = Maximieren, 2 = Schliessen. Die Flaeche reicht bis in die Fensterecke.
    fn button_at(&self, x: i32, y: i32) -> Option<usize> {
        let k = self.dpi;
        let left = self.size.0 - (3.0 * BTN_W + BTN_M) * k;
        if !self.near_buttons() || x < left as i32 || y < 0 || y as f32 > (BTN_H + BTN_M + 3.0) * k {
            return None;
        }
        Some((((x as f32 - left) / (BTN_W * k)) as usize).min(2))
    }

    fn press_button(&mut self, i: usize) {
        let sys = |c: u32| unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_SYSCOMMAND, WPARAM(c as usize), LPARAM(0));
        };
        match i {
            0 => sys(SC_MINIMIZE),
            1 if self.full => post(self.hwnd, WM_FULLSCREEN),
            1 if unsafe { IsZoomed(self.hwnd).as_bool() } => sys(SC_RESTORE),
            1 => sys(SC_MAXIMIZE),
            _ => close(self.hwnd),
        }
    }

    /// Weiches Ein- und Ausblenden. Liefert true, solange sich etwas aendert.
    fn step_buttons(&mut self) -> bool {
        let goal = if self.near_buttons() { 1.0 } else { 0.0 };
        let dt = self.buttons_at.elapsed().as_secs_f32().min(0.034);
        self.buttons_at = Instant::now();
        if self.buttons == goal {
            return false;
        }
        self.buttons += (goal - self.buttons) * (1.0 - (-dt * 16.0).exp());
        if (goal - self.buttons).abs() < 0.01 {
            self.buttons = goal;
        }
        self.dirty = true;
        true
    }

    unsafe fn draw_buttons(&self, d: &ID2D1DeviceContext) {
        let (k, a, b) = (self.dpi, self.buttons, &self.gfx.brush);
        let (l, t) = (self.size.0 - (3.0 * BTN_W + BTN_M) * k, BTN_M * k);
        let round = |l: f32, w: f32| D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F { left: l, top: t, right: l + w * k, bottom: t + BTN_H * k },
            radiusX: 8.0 * k,
            radiusY: 8.0 * k,
        };
        b.SetColor(&rgba(0.08, 0.08, 0.08, 0.6 * a));
        d.FillRoundedRectangle(&round(l, 3.0 * BTN_W), b);
        if let Some(i) = self.button_at(self.mouse.0, self.mouse.1) {
            let c = if i == 2 { rgba(0.77, 0.17, 0.11, a) } else { rgba(1.0, 1.0, 1.0, 0.18 * a) };
            b.SetColor(&c);
            d.FillRoundedRectangle(&round(l + i as f32 * BTN_W * k, BTN_W), b);
        }
        b.SetColor(&rgba(1.0, 1.0, 1.0, a));
        let w = 1.2 * k;
        let r = 5.0 * k;
        let cy = (t + BTN_H * k / 2.0).round() + 0.5;
        let cx = |i: f32| (l + (i + 0.5) * BTN_W * k).round() + 0.5;
        let v = |x: f32, y: f32| Vector2 { x, y };
        let x = cx(0.0);
        d.DrawLine(v(x - r, cy), v(x + r, cy), b, w, None);
        let x = cx(1.0);
        if self.full || IsZoomed(self.hwnd).as_bool() {
            // Zwei versetzte Rechtecke: wiederherstellen.
            let o = 2.0 * k;
            let rect = D2D_RECT_F { left: x - r, top: cy - r + o, right: x + r - o, bottom: cy + r };
            d.DrawRectangle(&rect, b, w, None);
            for (p, q) in [
                (v(x - r + o, cy - r), v(x + r, cy - r)),
                (v(x + r, cy - r), v(x + r, cy + r - o)),
            ] {
                d.DrawLine(p, q, b, w, None);
            }
        } else {
            d.DrawRectangle(&D2D_RECT_F { left: x - r, top: cy - r, right: x + r, bottom: cy + r }, b, w, None);
        }
        let x = cx(2.0);
        d.DrawLine(v(x - r, cy - r), v(x + r, cy + r), b, w, None);
        d.DrawLine(v(x - r, cy + r), v(x + r, cy - r), b, w, None);
    }

    /// Minimiert soll ein Video nicht unsichtbar weiterspielen.
    fn minimized(&mut self, on: bool) {
        if on {
            self.mouse = (-1, -1);
            self.buttons = 0.0;
        }
        let Some(v) = &self.video else {
            self.parked = false;
            return;
        };
        unsafe {
            if on && !v.engine.IsPaused().as_bool() {
                let _ = v.engine.Pause();
                self.parked = true;
            } else if !on && std::mem::take(&mut self.parked) {
                let _ = v.engine.Play();
            }
        }
    }

    // ---------- Bedienung ----------

    fn toast(&mut self, t: String) {
        self.toast = Some((t, Instant::now()));
        self.timeline = false;
        self.dirty = true;
    }

    fn change_volume(&mut self, step: i32) {
        self.volume = (self.volume as i32 + step).clamp(0, 100) as u32;
        self.muted = false;
        self.apply_audio();
        self.toast(format!("{} {} %", tr("Lautstärke"), self.volume));
    }

    /// Das Ohr hoert logarithmisch: quadratisch umgerechnet verteilt sich der Regler gleichmaessig.
    fn gain(&self) -> f64 {
        loudness(self.volume, self.muted)
    }

    fn over_volume(&self, x: i32, y: i32) -> bool {
        let (l, r, cy) = self.volume_rect();
        let k = self.dpi;
        self.bar && (y as f32 - cy).abs() <= 12.0 * k && (l - 34.0 * k..=r + 12.0 * k).contains(&(x as f32))
    }

    fn volume_to(&mut self, x: i32) {
        let (l, r, _) = self.volume_rect();
        self.volume = ((x as f32 - l) / (r - l) * 100.0).round().clamp(0.0, 100.0) as u32;
        self.muted = false;
        self.apply_audio();
        self.dirty = true;
    }

    /// Klick in der untersten Zeile: Lautsprecher oder Regler getroffen?
    fn volume_down(&mut self, x: i32, y: i32) -> bool {
        if !self.over_volume(x, y) {
            return false;
        }
        if (x as f32) < self.volume_rect().0 - 8.0 * self.dpi {
            self.muted = !self.muted;
            self.apply_audio();
            self.save();
            self.dirty = true;
        } else {
            self.drag = Drag::Volume;
            self.volume_to(x);
        }
        true
    }

    fn apply_audio(&self) {
        if let Some(v) = &self.video {
            let own = self.tracks.as_ref().is_some_and(|t| t.own);
            unsafe {
                let _ = v.engine.SetVolume(if own { 0.0 } else { self.gain() });
                let _ = v.engine.SetMuted(self.muted || own);
            }
            if let Some(t) = &self.tracks {
                t.set_gain(self.gain());
            }
        }
    }

    fn toggle_pause(&mut self) {
        if let Some(v) = &self.video {
            unsafe {
                let _ = if v.engine.IsPaused().as_bool() || v.engine.IsEnded().as_bool() {
                    v.engine.Play()
                } else {
                    v.engine.Pause()
                };
            }
        }
    }

    fn seek_to(&mut self, x: i32) {
        if let Some(v) = &self.video {
            let d = v.duration();
            let (l, r, _) = self.bar_rect();
            self.seek(d * ((x as f32 - l) / (r - l)).clamp(0.0, 1.0) as f64);
        }
    }

    /// Springt an eine Stelle. Solange ein Sprung laeuft, zaehlt nur das neueste Ziel, sonst staut es sich.
    fn seek(&mut self, to: f64) {
        let Some(v) = &self.video else { return };
        let more = self.seek.is_some();
        let at = self.seek.as_ref().map_or_else(Instant::now, |s| s.at);
        if !more {
            log(|| format!("spulen nach {to:.2} s"));
            unsafe {
                let ended = v.engine.IsEnded().as_bool();
                let _ = v.engine.SetCurrentTime(to);
                if ended {
                    let _ = v.engine.Play();
                }
            }
        }
        self.seek = Some(Seek { to, at, more });
        self.dirty = true;
    }

    fn seek_done(&mut self) {
        if let Some(s) = self.seek.take().filter(|s| s.more) {
            self.seek(s.to);
        }
        self.dirty = true;
    }

    fn seek_by(&mut self, steps: i32) {
        let Some(v) = self.video.as_ref().filter(|v| v.ready) else { return };
        let d = v.duration();
        if d <= 0.0 {
            return;
        }
        let from = self.seek.as_ref().map_or_else(|| unsafe { v.engine.GetCurrentTime() }, |s| s.to);
        // Knapp vor dem Ende bleiben, damit das letzte Bild noch zu sehen ist.
        let to = (from + steps as f64 * self.seek_step as f64).clamp(0.0, (d - 0.1).max(0.0));
        self.last_step = Instant::now();
        self.seek(to);
        self.toast(format!("{} / {}", clock(to), clock(d)));
        self.timeline = true;
    }

    fn update_bar(&mut self) {
        let near = self.mouse.1 as f32 > self.size.1 - self.strip_h() && !self.cursor_hidden;
        self.strip.set_hover(near);
        self.rail_hover();
        self.title_hover();
        let on = self.kind == Kind::Video && (near || matches!(self.drag, Drag::Seek | Drag::Volume));
        if on != self.bar {
            self.bar = on;
            self.dirty = true;
        }
        // Die Zeit an der Maus laeuft mit.
        self.dirty |= on && self.mouse.1 as f32 > self.size.1 - WHEEL_SEEK_ZONE * self.dpi;
    }

    fn wheel(&mut self, delta: i32, x: i32, y: i32) {
        let seeks = !self.over_volume(x, y) && self.wheel_seeks(y);
        if self.rail.strip.hover && !seeks && self.panel.is_none() && keys::mods() == 0 {
            self.wheel = if self.wheel.signum() == delta.signum() { self.wheel + delta } else { delta };
            let n = self.wheel / 120;
            self.wheel -= n * 120;
            if n != 0 {
                self.rail_step(-n, false);
            }
            return;
        }
        // Der Zoom folgt auch Teilschritten direkt, alles andere braucht ganze Rasten.
        let input = keys::mods() | keys::WHEEL;
        if self.panel.is_none() && !seeks && !self.over_volume(x, y) && self.keys.find(input) == Some(Action::WheelZoom) {
            self.wheel = 0;
            return self.zoom_at(1.25f32.powf(delta as f32 / 120.0), x as f32, y as f32);
        }
        // Kleine Schritte (Touchpad, hochaufloesende Raeder) sammeln, bis eine Raste voll ist.
        if self.wheel.signum() != delta.signum() {
            self.wheel = 0;
        }
        self.wheel += delta;
        let n = self.wheel / 120;
        if n == 0 {
            return;
        }
        self.wheel -= n * 120;
        if self.panel.is_some() {
            return self.panel_input(input);
        }
        if seeks {
            self.wheel_seek = Some(Instant::now());
            self.seek_by(n);
            // Die Zeit steht schon an der Zeitleiste.
            self.toast = None;
            return;
        }
        let action = if self.over_volume(x, y) { Some(Action::WheelVolume) } else { self.keys.find(input) };
        match action {
            Some(Action::WheelBrowse) => self.navigate(-n),
            Some(Action::WheelVolume) => self.change_volume(n * 5),
            Some(Action::WheelSeek) => self.seek_by(n),
            _ => {}
        }
    }

    /// Liefert false, wenn die Taste nicht belegt ist und Windows sie bekommen soll.
    fn key(&mut self, vk: u16, held: bool) -> bool {
        if keys::is_modifier(vk) {
            return false;
        }
        let input = keys::mods() | vk as keys::Input;
        if self.panel_edit(vk) {
            return true;
        }
        if self.panel.is_some() {
            if !held {
                self.panel_input(input);
            }
            return true;
        }
        // Esc beendet immer zuerst das, was gerade laeuft.
        if vk == VK_ESCAPE.0 && self.auto.is_some() {
            self.stop_strip();
            return true;
        }
        if vk == VK_ESCAPE.0 && self.full {
            post(self.hwnd, WM_FULLSCREEN);
            return true;
        }
        let Some(a) = self.keys.find(input) else { return false };
        // Gedrueckt halten wiederholt nur, wo das sinnvoll ist.
        let repeats = matches!(
            a,
            Action::Next | Action::Prev | Action::NextFolder | Action::PrevFolder | Action::Louder | Action::Quieter | Action::ZoomIn | Action::ZoomOut
        );
        if !held || repeats {
            self.act(a);
        } else if matches!(a, Action::Forward | Action::Back) && self.last_step.elapsed() >= SEEK_REPEAT {
            self.act(a);
        }
        true
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Next => self.navigate(1),
            Action::Prev => self.navigate(-1),
            Action::First => self.navigate(-1_000_000_000),
            Action::Last => self.navigate(1_000_000_000),
            Action::NextFolder => self.rail_step(1, true),
            Action::PrevFolder => self.rail_step(-1, true),
            Action::FolderSide => self.swap_rail_side(),
            Action::Forward => self.seek_by(1),
            Action::Back => self.seek_by(-1),
            Action::Louder => self.change_volume(5),
            Action::Quieter => self.change_volume(-5),
            Action::Mute => self.command(CMD_MUTE),
            Action::Pause => self.toggle_pause(),
            Action::Repeat => self.command(CMD_REPEAT),
            Action::ZoomIn => self.zoom_at(1.25, self.size.0 / 2.0, self.view_h() / 2.0),
            Action::ZoomOut => self.zoom_at(0.8, self.size.0 / 2.0, self.view_h() / 2.0),
            Action::Fullscreen => post(self.hwnd, WM_FULLSCREEN),
            Action::Delete => self.delete(),
            Action::Close => close(self.hwnd),
            Action::WheelBrowse | Action::WheelVolume | Action::WheelZoom | Action::WheelSeek => {}
        }
    }

    fn mouse_button(&mut self, code: keys::Input, x: i32, y: i32) {
        self.pressed = 0;
        // In der Galerie startet nur der einfache Mittelklick das schnelle Scrollen.
        let plain = keys::mods() == 0 || self.auto.is_some();
        if self.panel.is_none() && code == keys::MIDDLE && plain && self.middle_down(x, y) {
            return;
        }
        self.pressed = keys::mods() | code;
    }

    fn mouse_button_up(&mut self, code: keys::Input) {
        let input = std::mem::take(&mut self.pressed);
        if input & 0xffff != code {
            if code == keys::MIDDLE {
                self.middle_up();
            }
        } else if self.panel.is_some() {
            self.panel_input(input);
        } else if let Some(a) = self.keys.find(input) {
            self.act(a);
        }
    }

    fn command(&mut self, cmd: usize) {
        match cmd {
            CMD_MUTE => {
                self.muted = !self.muted;
                self.apply_audio();
                self.toast(if self.muted { tr("Ton aus").into() } else { tr("Ton an").into() });
            }
            CMD_REPEAT => {
                self.repeat = !self.repeat;
                if let Some(v) = &self.video {
                    unsafe {
                        let _ = v.engine.SetLoop(self.repeat);
                    }
                }
                self.toast(if self.repeat { tr("Wiederholung an").into() } else { tr("Wiederholung aus").into() });
            }
            CMD_DESC | CMD_ASC => {
                self.desc = cmd == CMD_DESC;
                self.reload_list();
            }
            c if (CMD_FOLDERS..CMD_FOLDERS + folders::SIDES.len()).contains(&c) => {
                self.set_rail_side(folders::SIDES[c - CMD_FOLDERS].0);
            }
            CMD_COPY_FILE => {
                let ok = clip::copy_file(&self.path);
                log(|| format!("Datei kopiert: {ok:?}"));
                self.toast(if ok.is_ok() { tr("Datei kopiert").into() } else { tr("Kopieren fehlgeschlagen").into() });
            }
            CMD_COPY_IMAGE => {
                clip::copy_image(self.cache, self.path.clone(), self.anim.as_ref().and_then(|a| a.now.clone()), self.hwnd.0 as usize);
                return;
            }
            CMD_SETTINGS => {
                self.open_panel();
                return;
            }
            CMD_KEYS => {
                self.open_keys();
                return;
            }
            c if c == CMD_NAME || c == CMD_NAME + 1 => {
                self.title.on = c == CMD_NAME;
                self.title.show();
            }
            c if c == CMD_RESUME || c == CMD_RESUME + 1 => self.resume = c == CMD_RESUME + 1,
            c if c == CMD_ASK || c == CMD_ASK + 1 => self.ask_delete = c == CMD_ASK,
            c if (CMD_LANG..=CMD_LANG + lang::ENGLISH as usize).contains(&c) => {
                lang::choose((c - CMD_LANG) as u32);
                // Die Angaben zur Datei stehen noch in der alten Sprache da.
                self.info = None;
            }
            c if (CMD_STEP..CMD_STEP + STEPS.len()).contains(&c) => {
                self.seek_step = STEPS[c - CMD_STEP];
            }
            CMD_UPDATE => {
                if self.updating.is_none() {
                    self.updating = Some(tr("Suche …").into());
                    self.updated = false;
                    update::start(self.hwnd.0 as usize);
                    self.dirty = true;
                }
                return;
            }
            CMD_DELETE => {
                self.delete();
                return;
            }
            CMD_REVEAL => shell::reveal(&self.path),
            c if (CMD_AUDIO..CMD_SUBS + 100).contains(&c) => {
                let Some(t) = &self.tracks else { return };
                match c {
                    CMD_SUBS => {
                        t.choose_sub(-1);
                        self.subs = tracks::Subs::Off;
                    }
                    c if c > CMD_SUBS => {
                        t.choose_sub((c - CMD_SUBS - 1) as i32);
                        self.subs = tracks::Subs::On;
                    }
                    _ => t.choose_audio((c - CMD_AUDIO) as i32),
                }
                self.save();
                return;
            }
            CMD_FULL => post(self.hwnd, WM_FULLSCREEN),
            CMD_CLOSE => close(self.hwnd),
            c if (CMD_SORT..CMD_SORT + SORTS.len()).contains(&c) => {
                self.sort = SORTS[c - CMD_SORT].0;
                self.reload_list();
            }
            c if (CMD_BACK..CMD_BACK + BACKDROPS.len()).contains(&c) => {
                self.backdrop = BACKDROPS[c - CMD_BACK].0;
                backdrop::apply(self.hwnd, self.backdrop, &mut self.acrylic);
            }
            c if (CMD_STRIP..CMD_STRIP + MODES.len()).contains(&c) => {
                self.strip.mode = MODES[c - CMD_STRIP].0;
                self.clamp_pan();
            }
            _ => return,
        }
        // Die Galerie nur zeigen, wenn die Aenderung dort etwas bewirkt.
        if matches!(cmd, CMD_DESC | CMD_ASC) || (CMD_SORT..CMD_BACK).contains(&cmd) || cmd >= CMD_STRIP {
            self.strip.poke();
        }
        self.dirty = true;
        self.save();
    }

    /// Ist die Grafikverbindung verloren, bleibt alles Gezeichnete weg und nichts davon laesst sich retten.
    fn check_gpu(&mut self) {
        if let Err(e) = unsafe { self.gfx.dev.GetDeviceRemovedReason() } {
            self.restart(&e);
        }
        let Some(e) = self.gfx.video.as_ref().and_then(|v| v.lost()) else { return };
        log(|| format!("Grafikverbindung fuer Videos verloren: {e} ({:?})", e.code()));
        self.video_lost += 1;
        let playing = self.video.is_some();
        self.keep_place();
        self.video = None;
        self.tracks = None;
        self.vsurf = None;
        self.gfx.video = None;
        if playing && self.video_lost <= 3 {
            self.enter();
        } else if playing {
            self.video_failed();
        }
    }

    /// Faengt mit derselben Datei neu an. Nach mehreren Versuchen kurz hintereinander nicht mehr.
    fn restart(&mut self, e: &Error) -> ! {
        let text = format!("Grafikverbindung verloren: {e} ({:?})", e.code());
        log(|| text.clone());
        crash::write(&text);
        self.save();
        self.keep_place();
        let long = START.get().is_some_and(|s| s.elapsed() > Duration::from_secs(30));
        let n = if long { 0 } else { std::env::var(AGAIN).ok().and_then(|v| v.parse().ok()).unwrap_or(0) };
        unsafe {
            if n < 3 {
                let exe = std::env::current_exe().unwrap_or_default();
                if let Err(e) = std::process::Command::new(exe).arg(&self.path).env(AGAIN, (n + 1).to_string()).spawn() {
                    log(|| format!("Neustart: {e}"));
                }
            } else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let t = HSTRING::from(format!("{}\n{}", tr("Die Verbindung zur Grafikkarte ist abgebrochen."), e.message()));
                MessageBoxW(None, &t, w!("Flick"), MB_ICONERROR | MB_SETFOREGROUND);
            }
            clip::finish();
            ExitProcess(1);
        }
    }

    fn save(&self) {
        use shell::set_setting as set;
        set(w!("Volume"), self.volume);
        set(w!("Muted"), self.muted as u32);
        set(w!("Repeat"), self.repeat as u32);
        set(w!("Subtitles"), self.subs as u32);
        set(w!("ShowName"), self.title.on as u32);
        set(w!("FolderBar"), self.rail.side as u32);
        set(w!("Resume"), self.resume as u32);
        set(w!("SeekStep"), self.seek_step);
        set(w!("AskDelete"), self.ask_delete as u32);
        set(w!("Sort"), index(&SORTS, self.sort));
        set(w!("Descending"), self.desc as u32);
        set(w!("Background"), index(&BACKDROPS, self.backdrop));
        set(w!("Gallery"), index(&MODES, self.strip.mode));
        let (r, zoomed) = self.place();
        set(w!("Maximized"), zoomed as u32);
        for (k, v) in [(w!("X"), r.left), (w!("Y"), r.top), (w!("W"), r.right - r.left), (w!("H"), r.bottom - r.top)] {
            set(k, v as u32);
        }
    }

    /// Platz des Fensters auf dem Bildschirm, wenn es weder maximiert noch im Vollbild ist, und ob es maximiert ist.
    fn place(&self) -> (RECT, bool) {
        let mut r = self.restore;
        unsafe {
            let mut pl = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let _ = GetWindowPlacement(self.hwnd, &mut pl);
            let small = IsIconic(self.hwnd).as_bool();
            let zoomed = IsZoomed(self.hwnd).as_bool() || (small && pl.flags.contains(WPF_RESTORETOMAXIMIZED));
            if zoomed || small {
                // Diese Angabe zaehlt ab der Arbeitsflaeche, nicht ab der Bildschirmecke (Taskleiste oben oder links).
                r = pl.rcNormalPosition;
                let m = monitor(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST));
                let (x, y) = (m.rcWork.left - m.rcMonitor.left, m.rcWork.top - m.rcMonitor.top);
                r = RECT { left: r.left + x, top: r.top + y, right: r.right + x, bottom: r.bottom + y };
            } else if !self.full {
                let _ = GetWindowRect(self.hwnd, &mut r);
            }
            (r, zoomed)
        }
    }

    /// Solange Windows die Maus fuehrt, den Zeiger zeigen. Er kaeme sonst nicht zurueck, weil hier keine
    /// Bewegung ankommt.
    fn set_modal(&mut self, on: bool) {
        self.modal = on;
        self.mouse_at = Instant::now();
        if self.cursor_hidden {
            self.cursor_hidden = false;
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if (x, y) == self.mouse {
            return;
        }
        let before = self.button_at(self.mouse.0, self.mouse.1);
        self.mouse = (x, y);
        self.dirty |= before != self.button_at(x, y) || self.panel.is_some();
        self.mouse_at = Instant::now();
        if self.cursor_hidden {
            self.cursor_hidden = false;
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
        }
        if !self.tracking {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            self.tracking = unsafe { TrackMouseEvent(&mut t) }.is_ok();
        }
        match self.drag {
            Drag::Strip(..) => self.drag_strip(x),
            // Nicht gezoomt: am Bild laesst sich das ganze Fenster verschieben.
            Drag::Press(px, py) | Drag::Dismiss(px, py)
                if self.aim.0 <= 1.0 && !self.full && ((x - px).abs() > 4 || (y - py).abs() > 4) => {
                self.drag = Drag::None;
                unsafe {
                    let _ = ReleaseCapture();
                    let mut p = POINT { x: px, y: py };
                    let _ = ClientToScreen(self.hwnd, &mut p);
                    let l = LPARAM(((p.y as isize & 0xffff) << 16) | (p.x as isize & 0xffff));
                    let _ = PostMessageW(Some(self.hwnd), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), l);
                }
            }
            Drag::Press(px, py) | Drag::Dismiss(px, py) if self.aim.0 > 1.0 && ((x - px).abs() > 3 || (y - py).abs() > 3) => {
                self.drag = Drag::Pan(px, py);
                self.mouse_move_pan(x, y);
            }
            Drag::Pan(..) => self.mouse_move_pan(x, y),
            Drag::Zoom(px, py, last, moved) if moved || (y - py).abs() > 4 => {
                // Nach unten groesser, nach oben kleiner, wie in Karten-Apps.
                let at = (px as f32, py as f32);
                self.zoom_now(((y - last) as f32 / (150.0 * self.dpi)).exp(), at, at);
                self.drag = Drag::Zoom(px, py, y, true);
            }
            Drag::Seek => self.seek_to(x),
            Drag::Volume => self.volume_to(x),
            _ => {}
        }
        self.auto_move(x);
        self.update_bar();
    }

    fn mouse_move_pan(&mut self, x: i32, y: i32) {
        if let Drag::Pan(px, py) = self.drag {
            let (dx, dy) = ((x - px) as f32, (y - py) as f32);
            self.pan = (self.pan.0 + dx, self.pan.1 + dy);
            self.aim.1 = (self.aim.1 .0 + dx, self.aim.1 .1 + dy);
            self.drag = Drag::Pan(x, y);
            self.clamp_pan();
            self.dirty = true;
        }
    }

    fn left_down(&mut self, x: i32, y: i32, double: bool) {
        unsafe { SetCapture(self.hwnd) };
        if let Some(i) = self.button_at(x, y) {
            self.drag = Drag::Button(i);
        } else if self.panel.is_some() {
            self.panel_click(x, y);
        } else if self.rail_click(x, y, double) {
            // schon erledigt
        } else if self.volume_down(x, y) {
            // schon erledigt
        } else if self.kind == Kind::Video && self.bar && self.on_bar(x, y) {
            self.drag = Drag::Seek;
            self.seek_to(x);
        } else if self.auto.is_some() {
            self.stop_strip();
        } else if self.in_strip(x, y) {
            // Rollt die Leiste noch, haelt der Klick sie nur an.
            let rolling = self.stop_strip();
            self.drag = Drag::Strip(x, rolling);
            if rolling {
                self.fling = (x, Instant::now(), 0.0);
                self.free_strip(Motion::Drag);
            }
        } else if double {
            // Hat der erste Klick pausiert, das hier rueckgaengig machen.
            if std::mem::take(&mut self.click_paused) {
                self.toggle_pause();
            }
            // Erst beim Loslassen steht fest, ob gezogen wurde.
            self.drag = Drag::Zoom(x, y, y, false);
        } else if self.stop_and_dismiss() {
            self.click_paused = false;
            self.dirty = true;
            self.drag = Drag::Dismiss(x, y);
        } else {
            self.drag = Drag::Press(x, y);
        }
    }

    fn left_up(&mut self) {
        let was = std::mem::replace(&mut self.drag, Drag::None);
        unsafe {
            let _ = ReleaseCapture();
        }
        match was {
            Drag::Press(..) if self.kind == Kind::Video => {
                self.toggle_pause();
                self.click_paused = true;
            }
            // Ein vergroessertes Video zeigt der Doppelklick erst wieder ganz.
            Drag::Zoom(_, _, _, false) if self.kind == Kind::Video && self.aim.0 <= 1.0 => post(self.hwnd, WM_FULLSCREEN),
            Drag::Zoom(x, y, _, false) => self.zoom_toggle(x, y),
            Drag::Volume => self.save(),
            Drag::Button(i) if self.button_at(self.mouse.0, self.mouse.1) == Some(i) => self.press_button(i),
            Drag::Strip(_, true) => self.drop_strip(),
            // Kurzer Klick ohne Ziehen waehlt das Bild unter der Maus.
            Drag::Strip(x, false) => {
                if let Some(i) = self.strip_hit(x, self.strip_y() as i32) {
                    self.go(i);
                }
                self.strip.poke();
            }
            _ => {}
        }
        self.update_bar();
    }

    /// Erledigt Zeitgesteuertes und liefert, wann es weitergeht.
    fn pump(&mut self) -> Option<Duration> {
        crash::alive();
        let now = Instant::now();
        let mut wait: Option<Duration> = None;
        let mut need = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));

        // Schon weitergeblaettert: nicht im Verborgenen spielen lassen.
        if self.open_video_at.is_none() && self.gfx.early.as_ref().is_some_and(|e| e.is_finished()) {
            drop(self.take_early());
        }
        if let Some(t) = self.open_video_at {
            if now >= t && video::closing() && now - t < Duration::from_secs(2) {
                // Erst das alte Video ganz beenden: beide teilen sich die GPU.
                need(Duration::from_millis(4));
            } else if now >= t && self.gfx.early.as_ref().is_some_and(|e| !e.is_finished()) {
                // Nicht darauf warten, sonst bliebe auch das Standbild aus.
                need(Duration::from_millis(3));
            } else if now >= t {
                self.start_video();
            } else {
                need(t - now);
            }
        }
        // Falls Windows das Ende eines Sprungs nicht meldet.
        if self.seek.as_ref().is_some_and(|s| s.at.elapsed() > Duration::from_secs(1)) {
            self.seek_done();
        }
        self.refresh();
        self.update_video();
        // Ohne Bild, etwa bei reinem Ton, nach einer Weile trotzdem weiter vorausladen.
        let opening = self.entered.map_or(Duration::MAX, |t| t.elapsed());
        let starting = self.kind == Kind::Video && self.vsurf.is_none() && !self.failed && opening < STARTING;
        if starting {
            need(STARTING - opening);
        }
        if starting != std::mem::replace(&mut self.cache.st.lock().unwrap().starting, starting) && !starting {
            self.cache.wake();
        }
        self.update_tracks();
        let anim = self.update_anim();
        if self.step_fade() {
            need(Duration::ZERO);
        }
        if self.step_zoom() {
            need(Duration::ZERO);
        }
        if self.step_buttons() {
            need(Duration::ZERO);
        }
        let shown = (self.title.alpha, self.title.open);
        self.update_info();
        if let Some(d) = self.title.step() {
            need(d);
        }
        self.dirty |= shown != (self.title.alpha, self.title.open);
        if let Some(d) = self.update_rail() {
            need(d);
        }
        if self.update_strip() {
            need(Duration::ZERO);
        } else if let Some(d) = self.strip.wait() {
            need(d);
        }
        if let Some(v) = &self.video {
            let paused = unsafe { v.engine.IsPaused().as_bool() } && self.vsurf.is_some();
            need(Duration::from_millis(if paused { 15 } else { 3 }));
            if (self.bar || self.timeline && self.toast.is_some()) && !paused {
                self.dirty = true;
            }
        }
        if let Some(d) = anim {
            need(d);
        }
        if let Some((_, t)) = &self.toast {
            let left = Duration::from_millis(1100).saturating_sub(t.elapsed());
            if left.is_zero() {
                self.toast = None;
                self.dirty = true;
            } else {
                need(left);
            }
        }
        // Ruht die Maus auf Zeitleiste oder Regler, bleiben beide stehen.
        let on_controls = self.bar && self.mouse.1 as f32 > self.size.1 - WHEEL_SEEK_ZONE * self.dpi;
        let on_button = self.button_at(self.mouse.0, self.mouse.1).is_some();
        if !self.modal && !self.cursor_hidden && self.drag == Drag::None && self.auto.is_none() && !on_controls && !on_button && !self.rail.strip.hover && !self.title.hover && self.panel.is_none() {
            let left = CURSOR_HIDE.saturating_sub(self.mouse_at.elapsed());
            if left.is_zero() {
                self.cursor_hidden = true;
                unsafe {
                    let mut p = POINT::default();
                    if GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == self.hwnd {
                        SetCursor(None);
                    }
                }
                self.update_bar();
            } else {
                need(left);
            }
        }
        wait
    }
}

/// Breite, Hoehe und Randabstand der Fensterknoepfe.
const BTN_W: f32 = 42.0;
const BTN_H: f32 = 30.0;
const BTN_M: f32 = 6.0;

/// Bevorzugte Spuren in den Einstellungen: Ton, Untertitel.
const PREFER: [PCWSTR; 2] = [w!("PreferAudio"), w!("PreferSubtitles")];

const CMD_MUTE: usize = 1;
const CMD_REPEAT: usize = 2;
const CMD_DESC: usize = 3;
const CMD_ASC: usize = 4;
const CMD_REVEAL: usize = 5;
const CMD_FULL: usize = 6;
const CMD_CLOSE: usize = 7;
const CMD_KEYS: usize = 8;
const CMD_COPY_FILE: usize = 9;
const CMD_COPY_IMAGE: usize = 10;
const CMD_OPEN_OTHER: usize = 11;
const CMD_SETTINGS: usize = 12;
const CMD_DELETE: usize = 13;
const CMD_UPDATE: usize = 14;
const CMD_EDIT: usize = 15;
const CMD_FOLDERS: usize = 20;
const CMD_NAME: usize = 30;
const CMD_RESUME: usize = 35;
const CMD_ASK: usize = 40;
const CMD_LANG: usize = 45;
const CMD_STEP: usize = 50;
const CMD_SORT: usize = 100;
const CMD_BACK: usize = 200;
const CMD_STRIP: usize = 300;
const CMD_AUDIO: usize = 400;
const CMD_SUBS: usize = 500;
const CMD_OPEN: usize = 1000;

/// Waehlbare Spulschritte in Sekunden.
const STEPS: [u32; 8] = [1, 2, 3, 5, 10, 15, 30, 60];
/// So hoch ueber dem unteren Rand spult das Mausrad bei Videos.
const WHEEL_SEEK_ZONE: f32 = 56.0;
/// So lange nach einem Schritt gehoert das Mausrad weiter der Zeitleiste.
const WHEEL_SEEK_HOLD: Duration = Duration::from_millis(1500);
/// Bei gehaltener Taste hoechstens so oft weiterspringen.
const SEEK_REPEAT: Duration = Duration::from_millis(120);

/// Der eingeblendete Dateiname. Beim Durchscrollen bleibt er stehen und wechselt nur den Text.
struct Title {
    on: bool,
    alpha: f32,
    at: Option<Instant>,
    last: Instant,
    /// Maus auf dem Namen? `open` blendet dann die Angaben ein.
    hover: bool,
    open: f32,
    /// Halbe Breite des Namens beim letzten Zeichnen.
    half: f32,
}

impl Title {
    const STAY: Duration = Duration::from_millis(1800);

    fn new(on: bool) -> Self {
        Title { on, alpha: 0.0, at: None, last: Instant::now(), hover: false, open: 0.0, half: 0.0 }
    }

    fn show(&mut self) {
        self.at = Some(Instant::now());
    }

    /// Liefert, wann es weitergeht. None = nichts zu tun.
    fn step(&mut self) -> Option<Duration> {
        let dt = self.last.elapsed().as_secs_f32().min(0.034);
        self.last = Instant::now();
        let left = self.at.filter(|_| self.on).map_or(Duration::ZERO, |t| Self::STAY.saturating_sub(t.elapsed()));
        let slow = !animations();
        let open = if self.hover { 1.0 } else { 0.0 };
        let folding = self.open != open;
        if folding {
            let d = dt / 0.12;
            self.open = if slow { open } else { (self.open + (open - self.open).clamp(-d, d)).clamp(0.0, 1.0) };
        }
        let goal = if left.is_zero() && !self.hover { 0.0 } else { 1.0 };
        if self.alpha != goal {
            self.alpha = match goal > self.alpha {
                _ if slow => goal,
                true => (self.alpha + dt / 0.12).min(1.0),
                false => (self.alpha - dt / 0.35).max(0.0),
            };
            return Some(Duration::ZERO);
        }
        if folding { Some(Duration::ZERO) } else { (!left.is_zero()).then_some(left) }
    }
}

struct Seek {
    to: f64,
    at: Instant,
    /// Waehrend des Sprungs kam ein neues Ziel dazu.
    more: bool,
}

type Pan = (f32, f32);

/// Neuer Zoom samt Verschiebung, bei dem der Punkt `from` nach `to` wandert. Beide gemessen von der Bildmitte.
fn anchored(zoom: f32, pan: Pan, factor: f32, max: f32, from: Pan, to: Pan) -> (f32, Pan) {
    let new = (zoom * factor).clamp(1.0, max);
    let new = if new < 1.001 { 1.0 } else { new };
    let k = new / zoom;
    (new, (to.0 - (from.0 - pan.0) * k, to.1 - (from.1 - pan.1) * k))
}

/// Ein Schritt des weichen Zooms. Der Zoom laeuft gleichmaessig in Prozent, die Verschiebung im selben
/// Verhaeltnis mit, sonst wandert der Punkt unter der Maus.
fn glide(zoom: f32, pan: Pan, aim: (f32, Pan), dt: f32) -> (f32, Pan) {
    let left = (aim.0 / zoom).ln();
    let off = (aim.1 .0 - pan.0, aim.1 .1 - pan.1);
    if left.abs() < 5e-4 && off.0.abs() < 0.5 && off.1.abs() < 0.5 {
        return aim;
    }
    let a = 1.0 - (-dt * 18.0).exp();
    let new = zoom * (left * a).exp();
    let f = if left.abs() < 5e-4 { a } else { (new - zoom) / (aim.0 - zoom) };
    (new, (pan.0 + off.0 * f, pan.1 + off.1 * f))
}

/// Stumm heisst auch wirklich 0, statt sich nur auf SetMuted zu verlassen.
fn loudness(volume: u32, muted: bool) -> f64 {
    if muted { 0.0 } else { (volume as f64 / 100.0).powi(2) }
}

/// Zeit als 1:05 oder 1:02:05.
fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

fn index<T: PartialEq + Copy>(all: &[(T, &str)], v: T) -> u32 {
    all.iter().position(|x| x.0 == v).unwrap_or(0) as u32
}

fn setting<T: Copy>(all: &[(T, &str)], name: PCWSTR) -> T {
    all.get(shell::get_setting(name, 0) as usize).unwrap_or(&all[0]).0
}

fn post(hwnd: HWND, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
    }
}

/// Windows-Einstellung "Animationseffekte" (Barrierefreiheit) beachten.
fn animations() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let p = Some(&mut on as *mut _ as *mut core::ffi::c_void);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, p, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// Das Symbol aus der exe in einer der Groessen, die Windows gerade benutzt.
unsafe fn icon(inst: HINSTANCE, size: SYSTEM_METRICS_INDEX) -> HICON {
    let n = GetSystemMetrics(size);
    LoadImageW(Some(inst), PCWSTR(1 as *const u16), IMAGE_ICON, n, n, LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default()
}

fn close(hwnd: HWND) {
    post(hwnd, WM_CLOSE);
}

/// Windows-Menues folgen dem dunklen Modus erst nach diesem (undokumentierten, weit verbreiteten) Aufruf.
unsafe fn dark_menus() {
    use windows::Win32::System::LibraryLoader::*;
    if let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) {
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let f: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(1);
        }
    }
}

/// Zeigt das Kontextmenue. Laeuft ohne Referenz auf App, weil dabei weiter Nachrichten eintreffen.
unsafe fn show_menu(hwnd: HWND, p: *mut App) -> Result<()> {
    static DARK: std::sync::Once = std::sync::Once::new();
    DARK.call_once(|| dark_menus());
    let add = |m: HMENU, id: usize, text: &str, on: bool| {
        let f = if on { MF_STRING | MF_CHECKED } else { MF_STRING };
        AppendMenuW(m, f, id, &HSTRING::from(text))
    };
    let sub = |m: HMENU, s: HMENU, text: &str| AppendMenuW(m, MF_POPUP, s.0 as usize, &HSTRING::from(text));
    let line = |m: HMENU| AppendMenuW(m, MF_SEPARATOR, 0, None);

    let open = CreatePopupMenu()?;
    let (menu, sort) = (CreatePopupMenu()?, CreatePopupMenu()?);
    {
        let a = &*p;
        for (i, (k, t)) in SORTS.iter().enumerate() {
            add(sort, CMD_SORT + i, tr(t), *k == a.sort)?;
        }
        line(sort)?;
        let (down, up) = match a.sort {
            SortKey::Taken | SortKey::Modified => (tr("Neueste zuerst"), tr("Älteste zuerst")),
            SortKey::Size => (tr("Größte zuerst"), tr("Kleinste zuerst")),
            _ => (tr("Absteigend"), tr("Aufsteigend")),
        };
        if a.sort != SortKey::Explorer {
            add(sort, CMD_DESC, down, a.desc)?;
            add(sort, CMD_ASC, up, !a.desc)?;
        }
        // Platzhalter, sonst klappt das Untermenue nicht auf. Gefuellt wird es in WM_INITMENUPOPUP.
        add(open, CMD_OPEN_OTHER, tr("Andere App auswählen …"), false)?;
        let key = |t: &str, x: Action| format!("{t}\t{}", a.keys.hint(x));
        if a.empty {
            let _ = DestroyMenu(open);
        } else {
            clip::prepare(open, a.path.clone());
            if shell::editor(a.kind).is_some() {
                add(menu, CMD_EDIT, tr("Bearbeiten"), false)?;
            }
            sub(menu, open, tr("Öffnen mit"))?;
            add(menu, CMD_COPY_FILE, tr("Datei kopieren"), false)?;
            if a.kind == Kind::Image {
                add(menu, CMD_COPY_IMAGE, tr("Bild kopieren"), false)?;
            }
            add(menu, CMD_REVEAL, tr("Im Explorer anzeigen"), false)?;
            add(menu, CMD_DELETE, &key(tr("Löschen"), Action::Delete), false)?;
            line(menu)?;
        }
        if let Some(t) = &a.tracks {
            let all = t.streams();
            let (audio, text) = t.chosen();
            // Ohne eigene Wahl spielt Windows die Standardspur.
            let auto = all.iter().find(|s| s.audio && s.default).or(all.iter().find(|s| s.audio)).map_or(-1, |s| s.index);
            let audio = if audio < 0 { auto } else { audio };
            let short = |s: &&tracks::Stream| s.index < 99;
            if all.iter().filter(|s| s.audio).count() > 1 {
                let m = CreatePopupMenu()?;
                for (n, s) in all.iter().filter(|s| s.audio).filter(short).enumerate() {
                    add(m, CMD_AUDIO + s.index as usize, &s.label(n + 1), s.index == audio)?;
                }
                sub(menu, m, tr("Tonspur"))?;
            }
            if all.iter().any(|s| !s.audio) {
                let m = CreatePopupMenu()?;
                add(m, CMD_SUBS, tr("Aus"), text < 0)?;
                for (n, s) in all.iter().filter(|s| !s.audio).filter(short).enumerate() {
                    add(m, CMD_SUBS + 1 + s.index as usize, &s.label(n + 1), s.index == text)?;
                }
                sub(menu, m, tr("Untertitel"))?;
            }
        }
        sub(menu, sort, tr("Sortieren nach"))?;
        add(menu, CMD_REPEAT, &key(tr("Wiederholung"), Action::Repeat), a.repeat)?;
        add(menu, CMD_MUTE, &key(tr("Ton aus"), Action::Mute), a.muted)?;
        add(menu, CMD_FULL, &key(tr("Vollbild"), Action::Fullscreen), a.full)?;
        line(menu)?;
        add(menu, CMD_SETTINGS, tr("Einstellungen …"), false)?;
        add(menu, CMD_CLOSE, &key(tr("Schließen"), Action::Close), false)?;
    }
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    SetTimer(Some(hwnd), TICK, 10, None);
    let c = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, None, hwnd, None);
    let _ = DestroyMenu(menu);
    let c = c.0 as usize;
    if c == CMD_EDIT || c == CMD_OPEN_OTHER || c >= CMD_OPEN {
        let (r, zoomed) = (*p).place();
        let state = if (*p).full { "full" } else if zoomed { "max" } else { "normal" };
        let window = format!("{},{},{},{},{state}", r.left, r.top, r.right - r.left, r.bottom - r.top);
        // Im Vollbild laege das andere Programm hinter Flick, und ein Video soll nicht weiterlaufen.
        if (*p).full {
            toggle_fullscreen(hwnd, p);
        }
        if (*p).video.as_ref().is_some_and(|v| !v.engine.IsPaused().as_bool()) {
            (*p).toggle_pause();
        }
        let path = (*p).path.clone();
        let r = match c {
            CMD_EDIT => shell::edit((*p).kind, &path, &window),
            CMD_OPEN_OTHER => clip::open_dialog(hwnd, &path),
            _ => clip::open_with(c - CMD_OPEN),
        };
        log(|| format!("Oeffnen mit: {r:?}, Fenster {window}"));
        // Abgebrochen ist kein Fehler.
        if r.is_err_and(|e| e.code() != ERROR_CANCELLED.to_hresult()) {
            (*p).toast(tr("Öffnen fehlgeschlagen").into());
        }
    } else {
        (*p).command(c);
    }
    clip::done();
    let _ = KillTimer(Some(hwnd), TICK);
    Ok(())
}

/// Wechselt zwischen Fenster und Vollbild. SetWindowPos ruft wndproc auf, daher ebenfalls ohne Referenz.
unsafe fn toggle_fullscreen(hwnd: HWND, p: *mut App) {
    let full = !(*p).full;
    let r = if full {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        (*p).restore = r;
        monitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)).rcMonitor
    } else {
        (*p).restore
    };
    (*p).full = full;
    (*p).dirty = true;
    backdrop::round_corners(hwnd, !full);
    log(|| format!("Vollbild {full}"));
    let after = if full { HWND_TOPMOST } else { HWND_NOTOPMOST };
    let _ = SetWindowPos(hwnd, Some(after), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED);
}

unsafe fn monitor(m: HMONITOR) -> MONITORINFO {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = GetMonitorInfoW(m, &mut mi);
    mi
}

/// Rahmenloses Fenster, das sich trotzdem an allen Kanten ziehen laesst.
unsafe fn hit_test(hwnd: HWND, l: LPARAM, full: bool, dpi: f32) -> u32 {
    if full || IsZoomed(hwnd).as_bool() {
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
            if IsZoomed(hwnd).as_bool() && (p.is_null() || !(*p).full) {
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
            mi.ptMaxPosition = POINT { x: a.left - f.left, y: a.top - f.top };
            mi.ptMaxSize = POINT { x: a.right - a.left, y: a.bottom - a.top };
            mi.ptMinTrackSize = POINT { x: 320, y: 240 };
            return LRESULT(0);
        }
        // Acryl auch dann behalten, wenn ein anderes Fenster aktiv ist.
        WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1)),
        _ if p.is_null() => return DefWindowProcW(hwnd, msg, w, l),
        WM_FULLSCREEN => {
            toggle_fullscreen(hwnd, p);
            return LRESULT(0);
        }
        WM_INITMENUPOPUP => {
            clip::fill(HMENU(w.0 as _), CMD_OPEN, CMD_OPEN_OTHER);
            return LRESULT(0);
        }
        WM_MENU => {
            (*p).set_modal(true);
            if let Err(e) = show_menu(hwnd, p) {
                log(|| format!("Menue: {e}"));
            }
            (*p).set_modal(false);
            return LRESULT(0);
        }
        // Taste schon wieder los: sonst klebt das Fenster bis zum naechsten Klick an der Maus.
        WM_NCLBUTTONDOWN if w.0 as u32 == HTCAPTION && GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 => {
            return LRESULT(0);
        }
        WM_ENTERSIZEMOVE => {
            (*p).set_modal(true);
            SetTimer(Some(hwnd), TICK, 10, None);
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            (*p).set_modal(false);
            let _ = KillTimer(Some(hwnd), TICK);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let a = &mut *p;
            a.dpi = (w.0 & 0xffff) as f32 / 96.0;
            if let Ok(t) = text_format(&a.gfx.dwrite, a.dpi) {
                a.gfx.text = t;
            }
            a.thumb_range = 0..0;
            if !a.full {
                let r = *(l.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return LRESULT(0);
        }
        _ => {}
    }
    let app = &mut *p;
    match msg {
        WM_MOUSEWHEEL => {
            let (x, y) = xy(l);
            let mut pt = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut pt);
            app.wheel((w.0 >> 16) as i16 as i32, pt.x, pt.y);
        }
        // Erst beim Loslassen schliessen, sonst landet der Klick im Fenster darunter.
        WM_MBUTTONDOWN => {
            app.mouse_button(keys::MIDDLE, xy(l).0, xy(l).1);
            SetCapture(hwnd);
        }
        WM_MBUTTONUP => {
            let _ = ReleaseCapture();
            app.mouse_button_up(keys::MIDDLE);
        }
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let code = if w.0 >> 16 & 0xffff == 1 { keys::X1 } else { keys::X2 };
            if msg == WM_XBUTTONDOWN {
                app.mouse_button(code, xy(l).0, xy(l).1);
                SetCapture(hwnd);
            } else {
                let _ = ReleaseCapture();
                app.mouse_button_up(code);
            }
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => app.left_down(xy(l).0, xy(l).1, false),
        WM_LBUTTONDBLCLK => app.left_down(xy(l).0, xy(l).1, true),
        WM_LBUTTONUP => app.left_up(),
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize && matches!(app.drag, Drag::Strip(..)) => {
            app.drag = Drag::None;
            app.stop_strip();
        }
        WM_RBUTTONUP => {
            if app.panel.is_some() {
                app.panel_clear(xy(l).0, xy(l).1);
            } else if app.rail.strip.hover {
                app.rail_go_up();
            } else {
                app.stop_strip();
                post(hwnd, WM_MENU);
            }
        }
        WM_NCHITTEST => {
            let (x, y) = xy(l);
            let mut p = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut p);
            // Eingeblendete Knoepfe haben in der Ecke Vorrang vor dem Groessenziehen.
            if app.buttons > 0.5 && app.button_at(p.x, p.y).is_some() {
                return LRESULT(HTCLIENT as isize);
            }
            return LRESULT(hit_test(hwnd, l, app.full, app.dpi) as isize);
        }
        WM_SIZE if w.0 as u32 == SIZE_MINIMIZED => app.minimized(true),
        WM_SIZE => {
            app.minimized(false);
            app.dirty = true;
            app.resized(l.0 as u32 & 0xffff, (l.0 >> 16) as u32 & 0xffff);
        }
        WM_TIMER if w.0 == TICK => app.frame(),
        WM_TIMER if w.0 == QUIT => post(hwnd, WM_DONE),
        WM_MOUSELEAVE => {
            app.tracking = false;
            app.mouse = (-1, -1);
            app.rail_leave();
            app.update_bar();
        }
        WM_COPIED => app.toast(if w.0 != 0 { tr("Bild kopiert").into() } else { tr("Kopieren fehlgeschlagen").into() }),
        WM_CHANGED => app.stale |= w.0 == app.watch_id,
        WM_ACTIVATEAPP => app.check_file(w.0 != 0),
        WM_THUMB => app.dirty |= app.strip.alpha > 0.0 || app.rail.strip.alpha > 0.0,
        WM_UPDATE => app.update_step(*Box::from_raw(l.0 as *mut update::Step)),
        WM_DELETED => app.deleted(*Box::from_raw(l.0 as *mut trash::Done)),
        WM_INFO => app.info_found(*Box::from_raw(l.0 as *mut info::Info)),
        WM_FOLDERS => app.rail_found(*Box::from_raw(l.0 as *mut folders::Found)),
        WM_MOUSEMOVE => app.mouse_move(xy(l).0, xy(l).1),
        // Zwei Finger zoomen. Alles andere bleibt Mausbedienung, auch ein einzelner Finger.
        WM_GESTURENOTIFY => {
            let only = |id: GESTURECONFIG_ID, on: bool| GESTURECONFIG { dwID: id, dwWant: on as u32, dwBlock: !on as u32 };
            let all = [only(GID_ZOOM, true), only(GID_PAN, false), only(GID_ROTATE, false), only(GID_TWOFINGERTAP, false), only(GID_PRESSANDTAP, false)];
            let _ = SetGestureConfig(hwnd, 0, &all, size_of::<GESTURECONFIG>() as u32);
            return DefWindowProcW(hwnd, msg, w, l);
        }
        WM_GESTURE => {
            let h = HGESTUREINFO(l.0 as _);
            let mut g = GESTUREINFO { cbSize: size_of::<GESTUREINFO>() as u32, ..Default::default() };
            if GetGestureInfo(h, &mut g).is_err() || g.dwID != GID_ZOOM.0 {
                return DefWindowProcW(hwnd, msg, w, l);
            }
            let mut p = POINT { x: g.ptsLocation.x as i32, y: g.ptsLocation.y as i32 };
            let _ = ScreenToClient(hwnd, &mut p);
            if g.dwFlags & GF_BEGIN != 0 {
                app.pinch(None);
            }
            app.pinch(Some(((p.x as f32, p.y as f32), g.ullArguments as u32 as f32)));
            if g.dwFlags & GF_END != 0 {
                app.pinch(None);
            }
            let _ = CloseGestureInfoHandle(h);
        }
        WM_KEYDOWN => {
            app.key(w.0 as u16, l.0 >> 30 & 1 != 0);
        }
        WM_CHAR => app.panel_char(w.0 as u16),
        // Alt-Kombinationen. Alt+F4 gehoert immer Windows.
        WM_SYSKEYDOWN => {
            let vk = w.0 as u16;
            if vk == VK_F4.0 || !app.key(vk, l.0 >> 30 & 1 != 0) {
                return DefWindowProcW(hwnd, msg, w, l);
            }
        }
        // Alt allein soll kein (unsichtbares) Fenstermenue oeffnen.
        WM_SYSCOMMAND if w.0 as u32 & 0xfff0 == SC_KEYMENU => {}
        WM_SETCURSOR if l.0 as u32 & 0xffff == HTCLIENT => {
            let c = if app.over_field() { IDC_IBEAM } else { IDC_ARROW };
            SetCursor(if app.cursor_hidden { None } else { LoadCursorW(None, c).ok() });
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            app.dirty = true;
        }
        // Hier kommt eine neue Akzentfarbe von Windows an.
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            app.dirty |= backdrop::read_accent();
            return DefWindowProcW(hwnd, msg, w, l);
        }
        // Auch das Ein- und Ausschalten von HDR kommt hier an.
        WM_DISPLAYCHANGE => {
            app.hdr_monitor = None;
            app.dirty = true;
        }
        WM_READY => app.pull(),
        WM_MEDIA => app.media_event(w.0, l.0 as i32 & 0xffff, (l.0 >> 16) as u32 & 0xff, (l.0 >> 32) as u32),
        WM_WHY => {
            let (path, t) = *Box::from_raw(l.0 as *mut (PathBuf, String));
            if path == app.path && app.failed {
                app.why = t;
                app.dirty = true;
            }
        }
        WM_LIST => {
            let mut list = Box::from_raw(l.0 as *mut Vec<Item>);
            if !app.gone.is_empty() {
                // Aus dem Papierkorb zurueckgeholte Dateien gibt es wieder.
                list.retain(|i| !app.gone.contains(&i.path) || i.path.exists());
            }
            if app.quiet.take_if(|g| *g == w.0).is_some() {
                // Inzwischen kann eine Eingabe eine andere Liste angefordert haben.
                if w.0 == app.list_gen {
                    app.refreshed(*list);
                }
            } else if w.0 == app.list_gen {
                if app.opening.take_if(|g| *g == w.0).is_some() {
                    app.set_folder(*list);
                } else {
                    app.set_list(*list);
                }
            }
        }
        WM_CLOSE if app.first_present && animations() && !IsIconic(hwnd).as_bool() => {
            if !matches!(app.fade, Some((_, true))) {
                log(|| "ausblenden".into());
                app.save();
                app.keep_place();
                app.start_fade(true);
                SetTimer(Some(hwnd), QUIT, 300, None);
            }
        }
        WM_CLOSE | WM_DONE => {
            log(|| "Ende".into());
            app.save();
            app.keep_place();
            app.video = None;
            app.tracks = None;
            let _ = ShowWindow(hwnd, SW_HIDE);
            clip::finish();
            ExitProcess(0);
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    LRESULT(0)
}

/// Liest und sortiert den Ordner im Hintergrund.
fn load_list(hwnd: usize, gen: usize, dir: PathBuf, file: Option<PathBuf>, key: SortKey, desc: bool, origin: usize) {
    std::thread::spawn(move || {
        let mut v = shell::folder_items(&dir);
        match key {
            SortKey::Taken => {
                // Aufnahmedaten stehen in den Dateien selbst. Dauert das laenger, zuerst nach Aenderungsdatum zeigen.
                let mut quick = v.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    dates::fill(&mut v);
                    let _ = tx.send(v);
                });
                let done = rx.recv_timeout(Duration::from_millis(150)).or_else(|_| {
                    shell::sort(&mut quick, key, desc);
                    post_list(hwnd, gen, quick);
                    rx.recv()
                });
                if let Ok(mut v) = done {
                    log(|| format!("{} Aufnahmedaten gelesen", v.len()));
                    shell::sort(&mut v, key, desc);
                    post_list(hwnd, gen, v);
                }
            }
            SortKey::Explorer => {
                shell::sort(&mut v, key, false);
                post_list(hwnd, gen, v);
                if let Some(v) = file.and_then(|f| shell::explorer_items(origin, &f)) {
                    log(|| "Reihenfolge aus dem Explorer uebernommen".into());
                    post_list(hwnd, gen, v);
                }
            }
            _ => {
                shell::sort(&mut v, key, desc);
                post_list(hwnd, gen, v);
            }
        }
    });
}

/// Nachfolger einer verschwundenen Datei: dieselbe unter neuem Namen, sonst die naechste, am Ende die vorige.
fn successor<'a>(old: &[Item], cur: usize, new: &'a [Item], stat: Option<(u64, u64)>) -> Option<&'a Item> {
    let was: std::collections::HashSet<&PathBuf> = old.iter().map(|i| &i.path).collect();
    let at: HashMap<&PathBuf, &Item> = new.iter().map(|i| (&i.path, i)).collect();
    let renamed = stat.filter(|s| s.0 != 0).and_then(|s| new.iter().find(|i| (i.mtime, i.size) == s && !was.contains(&i.path)));
    let near = || old.iter().skip(cur + 1).chain(old.iter().take(cur).rev()).find_map(|i| at.get(&i.path).copied());
    renamed.or_else(near).or(new.first())
}

/// Pausen vor den weiteren Versuchen, ein Video zu oeffnen, in Millisekunden.
const RETRY: [u64; 4] = [300, 700, 2000, 4000];
/// So lange hat das erste Video eines neuen Ordners hoechstens Vorrang vor dem Vorausladen.
const STARTING: Duration = Duration::from_millis(1500);

fn post_list(hwnd: usize, gen: usize, v: Vec<Item>) {
    let p = Box::into_raw(Box::new(v));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as _)), WM_LIST, WPARAM(gen), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

fn run() -> Result<()> {
    unsafe {
        // Vor allem anderen merken, aus welchem Explorer-Fenster geoeffnet wurde.
        let origin = GetForegroundWindow().0 as usize;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let arg = std::env::args_os().nth(1);
        match arg.as_ref().and_then(|a| a.to_str()) {
            Some("--setup") => return Ok(setup::run()),
            Some("--register") => return Ok(shell::register()),
            Some("--unregister") => return Ok(shell::unregister()),
            _ => {}
        }
        let Some(path) = arg.map(PathBuf::from).or_else(shell::pick_file) else { return Ok(()) };
        let path = long::written_out(std::path::absolute(&path).unwrap_or(path));
        let sort = setting(&SORTS, w!("Sort"));
        let desc = shell::get_setting(w!("Descending"), 1) != 0;
        let first = if path.is_dir() {
            let mut v = shell::folder_items(&path);
            if sort == SortKey::Taken {
                dates::fill(&mut v);
            }
            shell::sort(&mut v, sort, desc && sort != SortKey::Explorer);
            v.into_iter().next()
        } else {
            shell::item(path)
        };
        let Some(first) = first else {
            MessageBoxW(None, &HSTRING::from(tr("Keine unterstützten Fotos oder Videos gefunden.")), w!("Flick"), MB_ICONINFORMATION);
            return Ok(());
        };

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Zuletzt benutzte Lage, sonst mittig auf dem Monitor mit der Maus.
        let get = |k| shell::get_setting(k, 0) as i32;
        let (x, y, w, h) = (get(w!("X")), get(w!("Y")), get(w!("W")), get(w!("H")));
        let mut r = RECT { left: x, top: y, right: x.saturating_add(w), bottom: y.saturating_add(h) };
        let mut mon = MonitorFromRect(&r, MONITOR_DEFAULTTONULL);
        if w < 200 || h < 150 || mon.is_invalid() {
            mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let a = monitor(mon).rcWork;
            let (aw, ah) = (a.right - a.left, a.bottom - a.top);
            r = RECT { left: a.left + aw / 10, top: a.top + ah / 12, right: a.right - aw / 10, bottom: a.bottom - ah / 12 };
        }
        let m = monitor(mon).rcMonitor;
        let screen = ((m.right - m.left) as u32, (m.bottom - m.top) as u32);
        let (w, h) = (r.right - r.left, r.bottom - r.top);

        // Ab hier wird dekodiert, parallel zur Fenster- und GPU-Initialisierung.
        let cache = Cache::start(first.clone(), screen);
        let volume = shell::get_setting(w!("Volume"), 100).min(100);
        let muted = shell::get_setting(w!("Muted"), 0) != 0;
        let repeat = shell::get_setting(w!("Repeat"), 1) != 0;
        let early = (first.kind == Kind::Video)
            .then(|| video::Early::start(first.path.clone(), FIRST, loudness(volume, muted), muted, repeat, || *cache.hwnd.wait()));

        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("FlickViewer"),
            hIcon: icon(inst, SM_CXICON),
            hIconSm: icon(inst, SM_CXSMICON),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let title = HSTRING::from("Flick");
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP, w!("FlickViewer"), &title,
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX, r.left, r.top, w, h, None, None, Some(inst), None,
        )?;
        let _ = cache.hwnd.set(hwnd.0 as usize);
        let hw = hwnd.0 as usize;
        let dir = first.path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        load_list(hw, 0, dir, Some(first.path.clone()), sort, desc, origin);
        backdrop::init(hwnd);
        backdrop::round_corners(hwnd, true);

        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx as f32 / 96.0;
        let at = mon.0 as isize;
        let hdr_folder = hdr::likely(&first.path);
        let hdr_check = hdr_folder.then(|| std::thread::spawn(move || (at, hdr::monitor_on(HMONITOR(at as _)))));
        let mut gfx = Gfx::new(cache, hwnd, w as u32, h as u32, dpi)?;
        gfx.early = early;
        let list = Arc::new(vec![first.clone()]);
        let back = setting(&BACKDROPS, w!("Background"));
        let mut acrylic = None;
        backdrop::apply(hwnd, if back == Backdrop::Layered { Backdrop::Transparent } else { back }, &mut acrylic);
        let now = Instant::now();
        let app = Box::leak(Box::new(App {
            hwnd,
            cache,
            gfx,
            size: (w as f32, h as f32),
            dpi,
            kind: first.kind,
            path: first.path,
            shown: None,
            failed: false,
            empty: false,
            deleting: None,
            ask_delete: shell::get_setting(w!("AskDelete"), 1) != 0,
            gone: vec![],
            video: None,
            tracks: None,
            subs: match shell::get_setting(w!("Subtitles"), 0) {
                1 => tracks::Subs::Off,
                2 => tracks::Subs::On,
                _ => tracks::Subs::Auto,
            },
            rules: tracks::Rules { audio: shell::get_text(PREFER[0]), subs: shell::get_text(PREFER[1]) },
            pinch: None,
            resume: shell::get_setting(w!("Resume"), 0) != 0,
            sub: None,
            updating: None,
            updated: false,
            vsurf: None,
            video_lost: 0,
            gen: 0,
            open_video_at: None,
            tries: 0,
            why: String::new(),
            last_nav: None,
            entered: None,
            anim: None,
            zoom: 1.0,
            aim: (1.0, (0.0, 0.0)),
            aim_at: Instant::now(),
            pan: (0.0, 0.0),
            wheel: 0,
            drag: Drag::None,
            mouse: (pt.x - r.left, pt.y - r.top),
            mouse_at: now,
            cursor_hidden: true,
            modal: false,
            pressed: 0,
            bar: false,
            toast: None,
            seek: None,
            seek_step: shell::get_setting(w!("SeekStep"), 2).clamp(1, 60),
            last_step: Instant::now(),
            wheel_seek: None,
            timeline: false,
            volume,
            muted,
            repeat,
            dirty: true,
            first_present: false,
            nav_logged: true,
            strip: Strip::new(setting(&MODES, w!("Gallery"))),
            thumbs: Thumbs::start(cache, hw, (BIG * dpi).round() as u32),
            thumb_bmps: HashMap::new(),
            thumb_range: 0..0,
            left: None,
            opening: None,
            hdr: None,
            hdr_monitor: None,
            hdr_broken: false,
            hdr_check,
            hdr_folder,
            info: None,
            info_busy: false,
            title: Title::new(shell::get_setting(w!("ShowName"), 1) != 0),
            rail: folders::Rail::new(folders::Side::from(shell::get_setting(w!("FolderBar"), 1))),
            list,
            cur: 0,
            list_gen: 0,
            watch: None,
            watch_id: 0,
            stale: false,
            quiet: None,
            origin,
            sort,
            desc,
            backdrop: back,
            acrylic,
            full: false,
            restore: r,
            tracking: false,
            click_paused: false,
            fling: (0, now, 0.0),
            auto: None,
            buttons: 0.0,
            buttons_at: now,
            parked: false,
            fade: None,
            opacity: 1.0,
            blank: false,
            appear: None,
            keys: keys::Bindings::load(),
            panel: None,
        }));
        let app: *mut App = app;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        (*app).enter();
        (*app).last_nav = None;
        // Wie nach einem Ordnerwechsel: Nachbarn erst laden, wenn das Video laeuft.
        (*app).entered = Some(Instant::now());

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
            // Auf das erste Bild kurz warten, damit kein leeres schwarzes Fenster aufblitzt.
            if IsIconic(hwnd).as_bool() {
                crash::resting();
                MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                continue;
            }
            let a = &mut *app;
            crash::alive();
            a.check_gpu();
            let mut wait = a.pump();
            let resumes = a.video.as_ref().is_some_and(|v| v.resume.is_some());
            let have = a.shown.is_some() && !resumes || a.vsurf.is_some() || a.failed;
            let late = START.get().is_some_and(|s| s.elapsed() > if a.kind == Kind::Video { WAIT_VIDEO } else { WAIT_IMAGE });
            if !visible && !have && !late {
                // Die Zeit bis zum ersten Bild nutzen, damit es sofort in HDR kommt.
                if a.hdr_folder && a.hdr.is_none() && a.hdr_check.as_ref().is_none_or(|t| t.is_finished()) {
                    a.rest_hdr();
                }
                wait = Some(Duration::from_millis(5));
            } else {
                if a.dirty {
                    if !visible && animations() {
                        a.set_opacity(0.0);
                    }
                    if let Err(e) = a.render() {
                        log(|| format!("Zeichnen: {e}"));
                        if !a.first_present {
                            return Err(e);
                        }
                        a.restart(&e);
                    }
                    // Einblendende Vorschaubilder verlangen sofort das naechste Bild.
                    if a.dirty {
                        wait = Some(Duration::ZERO);
                    }
                }
                if !visible {
                    visible = true;
                    let max = shell::get_setting(w!("Maximized"), 0) != 0;
                    let _ = ShowWindow(hwnd, if max { SW_SHOWMAXIMIZED } else { SW_SHOW });
                    let _ = SetForegroundWindow(hwnd);
                    if back == Backdrop::Layered {
                        // Das Fenster muss einmal ohne die Ebene sichtbar gewesen sein (hier noch bei Deckkraft 0),
                        // sonst bleibt der Hintergrund nach einem Wechsel im Menue dunkel.
                        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                        backdrop::apply(hwnd, back, &mut (*app).acrylic);
                    }
                    if (*app).opacity < 1.0 {
                        (*app).start_fade(false);
                    }
                    (*app).dirty = true;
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
    if let Some(d) = crash::age() {
        log(|| format!("Windows brauchte {d:.0} ms bis hierher"));
    }
    update::clean();
    let r = run();
    clip::finish();
    if let Err(e) = r {
        log(|| format!("Abbruch: {e}"));
        let t = HSTRING::from(format!("{}\n{}", tr("Flick konnte nicht starten:"), e.message()));
        unsafe { MessageBoxW(None, &t, w!("Flick"), MB_ICONERROR) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dateiname_kommt_und_geht() {
        let mut t = super::Title::new(true);
        assert_eq!(t.step(), None);
        t.show();
        while t.alpha < 1.0 {
            assert!(t.step().is_some());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(t.step().is_some_and(|d| !d.is_zero()));
        t.on = false;
        while t.step().is_some() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(t.alpha, 0.0);
    }

    #[test]
    fn zoom_haelt_den_punkt_unter_der_maus() {
        // Anker 300/-200, von 1 auf 3: pan = c - (c - pan) * k
        let c = (300.0f32, -200.0f32);
        let aim = (3.0, (c.0 - c.0 * 3.0, c.1 - c.1 * 3.0));
        let (mut z, mut p, mut n) = (1.0, (0.0, 0.0), 0);
        while (z, p) != aim {
            let old = z;
            (z, p) = super::glide(z, p, aim, 1.0 / 60.0);
            assert!(z > old || (z, p) == aim);
            assert!(((c.0 - p.0) / z - c.0).abs() < 0.5 && ((c.1 - p.1) / z - c.1).abs() < 0.5, "{z} {p:?}");
            n += 1;
            assert!(n < 60);
        }
        assert!(n > 5);
    }

    #[test]
    fn zwei_finger_halten_das_bild_fest() {
        // Finger gehen auseinander und wandern dabei: der Punkt unter ihrer Mitte wandert mit.
        let (z, p) = super::anchored(1.5, (20.0, -10.0), 2.0, 8.0, (100.0, 50.0), (130.0, 40.0));
        assert_eq!(z, 3.0);
        let (a, b) = (((100.0 - 20.0) / 1.5, (50.0 + 10.0) / 1.5), ((130.0 - p.0) / z, (40.0 - p.1) / z));
        assert!((a.0 - b.0 as f64).abs() < 1e-3 && (a.1 - b.1 as f64).abs() < 1e-3, "{a:?} {b:?}");
        assert_eq!(super::anchored(2.0, (0.0, 0.0), 0.1, 8.0, (0.0, 0.0), (0.0, 0.0)).0, 1.0);
        assert_eq!(super::anchored(2.0, (0.0, 0.0), 9.0, 8.0, (0.0, 0.0), (0.0, 0.0)).0, 8.0);
    }

    #[test]
    fn nachfolger_einer_verschwundenen_datei() {
        let it = |n: &str, t| super::Item { mtime: t, size: 9, ..super::shell::item(n.into()).unwrap() };
        let old = [it("a.jpg", 1), it("b.jpg", 2), it("c.jpg", 3)];
        let name = |cur, new: &[super::Item], t| super::successor(&old, cur, new, Some((t, 9))).unwrap().path.display().to_string();
        assert_eq!(name(1, &[it("a.jpg", 1), it("c.jpg", 3), it("neu.jpg", 7)], 2), "c.jpg");
        assert_eq!(name(1, &[it("a.jpg", 1), it("c.jpg", 3), it("x.jpg", 2)], 2), "x.jpg");
        assert_eq!(name(2, &[it("a.jpg", 1), it("b.jpg", 2)], 3), "b.jpg");
        assert_eq!(name(0, &[it("neu.jpg", 7)], 1), "neu.jpg");
    }

    #[test]
    fn zeitangabe() {
        assert_eq!(super::clock(-1.0), "0:00");
        assert_eq!(super::clock(65.9), "1:05");
        assert_eq!(super::clock(3725.0), "1:02:05");
    }
}
