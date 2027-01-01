#![windows_subsystem = "windows"]
//! Flick Image: kleiner Bildeditor passend zu Flick. Aufruf mit dem Pfad eines Bilds.
mod backdrop;
mod clip;
mod crash;
mod dates;
mod decode;
mod edit;
mod edits;
mod geo;
mod hdr;
mod lang;
mod long;
mod meta;
mod ops;
mod panel;
mod save;
mod shell;

use backdrop::{Backdrop, BACKDROPS};
use decode::{Loaded, Source};
use edit::Edit;
use edits::{Edits, ANGLE, PIXELS};
use geo::Rect;
use lang::tr;
use meta::Meta;
use ops::Img;
use panel::Hit;
use save::{Format, Goal, FORMATS};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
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
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

const WM_LOADED: u32 = WM_APP + 1;
const WM_META: u32 = WM_APP + 2;
/// Die volle Aufloesung mit allen Farben ist gerechnet.
const WM_LOOK: u32 = WM_APP + 3;
const WM_SAVED: u32 = WM_APP + 4;
/// Die Dateigroesse ist geschaetzt.
const WM_GUESS: u32 = WM_APP + 5;
/// Ausblenden ist fertig, jetzt wirklich beenden.
const WM_DONE: u32 = WM_APP + 7;
/// Zeichnet weiter, waehrend Windows das Fenster verschiebt.
const TICK: usize = 1;
/// Beendet auch dann, wenn beim Ausblenden nicht mehr gezeichnet wird.
const QUIT: usize = 2;

const FADE_IN: f32 = 0.15;
const FADE_OUT: f32 = 0.11;
/// So lange bleibt das Fenster beim Start hoechstens unsichtbar, damit es zusammen mit dem Bild einblendet.
const WAIT: Duration = Duration::from_millis(400);
const TOAST: Duration = Duration::from_millis(2600);
/// So lange gilt der erste Klick auf "Ersetzen".
const ARMED: Duration = Duration::from_secs(4);
const MAX_TEX: usize = 16384;
const BTN_W: f32 = 42.0;
const BTN_H: f32 = 30.0;
const BTN_M: f32 = 6.0;
/// Kleinste Fenstergroesse.
const MIN_W: i32 = 560;
const MIN_H: i32 = 400;

static START: OnceLock<Instant> = OnceLock::new();
static LOG: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();

/// Protokoll mit Zeitangaben, in der Datei aus der Umgebungsvariable FLICK_IMAGE_LOG oder neben crash.txt. Jede Zeile geht
/// sofort hinaus: Manche Abstuerze lassen keine Zeit mehr fuer einen Bericht.
pub fn log(msg: impl FnOnce() -> String) {
    use std::io::Write;
    let f = LOG.get_or_init(|| {
        let f = match std::env::var_os("FLICK_IMAGE_LOG") {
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
    d2d: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    text: IDWriteTextFormat,
    dwrite: IDWriteFactory,
    dev: ID3D11Device,
}

impl Gfx {
    fn new(hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<Gfx> {
        unsafe {
            let mut dev = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let tries = [
                (D3D_DRIVER_TYPE_HARDWARE, flags),
                (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT),
            ];
            let mut last = Ok(());
            for (ty, fl) in tries {
                last = D3D11CreateDevice(
                    None, ty, HMODULE::default(), fl, None, D3D11_SDK_VERSION, Some(&mut dev), None, None,
                );
                if last.is_ok() {
                    break;
                }
            }
            last?;
            let dev: ID3D11Device = dev.ok_or(Error::from(E_FAIL))?;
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
            let mut g = Gfx { target: None, dcomp, alpha, d2d, swap, brush, text, dwrite, dev };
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

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// Auf der Grafikkarte, mit vormultiplizierter Deckkraft.
fn bitmap(d: &ID2D1DeviceContext, img: &Img) -> Result<ID2D1Bitmap1> {
    let p = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    unsafe { d.CreateBitmap(D2D_SIZE_U { width: img.w as u32, height: img.h as u32 }, Some(img.px.as_ptr() as _), img.w as u32 * 4, &p) }
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Drag {
    None,
    /// Kante oder Ecke des Zuschnitts, von wo aus und welcher Zuschnitt.
    Pull(i32, i32, (f64, f64), Rect),
    Shift((f64, f64), Rect),
    Pan(i32, i32),
    /// Rechte Taste: Startpunkt, letzter Punkt, schon bewegt?
    Right((i32, i32), (i32, i32), bool),
    Slider(usize),
    /// Neuer verpixelter Bereich ab diesem Punkt der Quelle.
    Cover((f64, f64)),
    /// Vorhandener Bereich: Nummer, Griffpunkt, vorherige Lage.
    Carry(usize, (f64, f64), Rect),
    /// Knopf im Bedienfeld, zaehlt erst beim Loslassen darauf.
    Press(Hit),
    Button(usize),
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Tab {
    Crop,
    Adjust,
    Pixelate,
}

/// Das geoeffnete Bild und was damit geschehen ist.
struct Doc {
    small: Arc<Img>,
    full: Option<Arc<Img>>,
    source: Source,
    frames: u32,
    start: Edits,
    now: Edits,
    undo: Vec<Edits>,
    redo: Vec<Edits>,
    saved: Edits,
    /// Stand vor der laufenden Bewegung.
    before: Option<Edits>,
    /// Unveraenderte Vorschau.
    plain: ID2D1Bitmap1,
    /// Vorschau mit Farben und wozu sie gehoert.
    look: Option<(Edits, ID2D1Bitmap1)>,
    sharp: Option<(Edits, ID2D1Bitmap1)>,
}

/// Wovon die Dateigroesse abhaengt.
type Kind = (Edits, Format, u32);

struct App {
    hwnd: HWND,
    gfx: Gfx,
    size: (f32, f32),
    dpi: f32,
    file: PathBuf,
    doc: Option<Doc>,
    meta: Option<Meta>,
    failed: bool,
    format: Format,
    /// Qualitaet fuer JPG und WebP.
    quality: [u32; 2],
    /// Geschaetzte Dateigroesse und wozu sie gehoert.
    guess: Option<(Kind, u64)>,
    guessing: bool,
    guess_at: Option<(Kind, Instant)>,
    tab: Tab,
    anchor: (f64, f64),
    field: Option<(usize, Edit)>,
    /// Ausgewaehlter verpixelter Bereich.
    picked: Option<usize>,
    hold: bool,
    zoom: f64,
    pan: (f64, f64),
    drag: Drag,
    mouse: (i32, i32),
    tracking: bool,
    wheel: i32,
    /// Letzter Schritt mit dem Mausrad an einem Regler, mehrere zaehlen als eine Aenderung.
    turned: Option<(usize, Instant)>,
    /// Beim Verschieben des Zuschnitts: Tempo der Maus in Bildschirmpunkten je Sekunde und wann sie sich zuletzt bewegte.
    pace: (f64, Instant),
    /// Die Maus steht beim Verschieben am Fensterrand: seit wann, und letzter Schritt.
    running: Option<(Instant, Instant)>,
    /// Wo der Dateiname gerade steht. Daran laesst sich das Fenster immer verschieben.
    title: std::cell::Cell<D2D_RECT_F>,
    /// Noch nicht gegangener Bruchteil eines Bildpunkts.
    rest: (f64, f64),
    /// Volle Aufloesung: laeuft gerade eine Berechnung, und seit wann ist sie ueberfaellig?
    working: bool,
    due: Option<Instant>,
    toast: Option<(String, Instant)>,
    saving: bool,
    /// Gespeichert wird, sobald die volle Aufloesung da ist.
    wanted: Option<Goal>,
    leave: bool,
    asking: bool,
    armed: Option<Instant>,
    dirty: bool,
    first_present: bool,
    backdrop: Backdrop,
    acrylic: Option<backdrop::Layer>,
    buttons: f32,
    buttons_at: Instant,
    fade: Option<(Instant, bool)>,
    opacity: f32,
    restore: RECT,
    /// So oft wurde die Grafik schon neu angelegt.
    revived: u32,
}

/// Wo das Bild im Fenster liegt: Bildschirmpunkte je Bildpunkt und die Mitte.
#[derive(Clone, Copy)]
struct View {
    s: f64,
    /// Zusaetzlicher Faktor fuer die Hoehe, wenn das Bild gestreckt gespeichert wird.
    q: f64,
    x: f64,
    y: f64,
}

fn down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

impl App {
    // ---------- Laden ----------

    fn loaded(&mut self, r: std::result::Result<Loaded, String>) {
        self.dirty = true;
        let l = match r {
            Ok(l) => l,
            Err(e) => {
                log(|| format!("Laden: {e}"));
                if self.doc.is_none() {
                    self.failed = true;
                } else {
                    self.toast(format!("{} {e}", tr("Dieses Bild lässt sich nicht öffnen.")));
                    self.wanted = None;
                    self.saving = false;
                }
                return;
            }
        };
        let full = l.is_full();
        let img = Arc::new(l.img);
        if let Some(d) = &mut self.doc {
            d.full = Some(img);
            log(|| "volle Aufloesung bereit".into());
            if let Some(goal) = self.wanted.take() {
                self.saving = false;
                self.save(goal);
            }
            return;
        }
        let mut show = (*img).clone();
        // Passt das Original ganz in den Speicher, aber nicht in eine Textur, genuegt fuer die Vorschau eine kleinere Fassung.
        ops::premultiply(&mut show);
        let plain = match bitmap(&self.gfx.d2d, &show) {
            Ok(b) => b,
            Err(e) => {
                log(|| format!("Vorschau: {e}"));
                self.failed = true;
                return;
            }
        };
        let e = Edits::new(l.full, l.orient);
        self.format = match l.source {
            Source::Jpg => Format::Jpg,
            Source::Png | Source::Graphic => Format::Png,
            Source::WebP => Format::WebP,
            Source::Photo if img.opaque => Format::Jpg,
            Source::Photo => Format::Png,
        };
        self.doc = Some(Doc {
            full: full.then(|| img.clone()),
            small: img,
            source: l.source,
            frames: l.frames,
            start: e.clone(),
            now: e.clone(),
            undo: vec![],
            redo: vec![],
            saved: e,
            before: None,
            plain,
            look: None,
            sharp: None,
        });
        if l.hdr {
            self.toast(tr("HDR-Bild: gespeichert wird eine normale Fassung.").into());
        }
    }

    // ---------- Aenderungen ----------

    /// Eine Aenderung, die sich mit einem Schritt zuruecknehmen laesst.
    fn change(&mut self, f: impl FnOnce(&mut Edits)) {
        let crop = |s: &Self| s.doc.as_ref().map(|d| d.now.crop());
        self.begin();
        let was = crop(self);
        if let Some(d) = &mut self.doc {
            f(&mut d.now);
        }
        self.commit();
        if was != crop(self) {
            self.show_crop();
        }
    }

    fn begin(&mut self) {
        if let Some(d) = &mut self.doc {
            d.before.get_or_insert_with(|| d.now.clone());
        }
    }

    fn commit(&mut self) {
        self.turned = None;
        self.dirty = true;
        let Some(d) = &mut self.doc else { return };
        if let Some(b) = d.before.take().filter(|b| *b != d.now) {
            d.undo.push(b);
            d.redo.clear();
            self.armed = None;
        }
        if self.picked.is_some_and(|i| i >= d.now.areas.len()) {
            self.picked = None;
        }
    }

    fn step(&mut self, back: bool) {
        if self.drag != Drag::None {
            return;
        }
        self.commit();
        let Some(d) = &mut self.doc else { return };
        let mut moved = false;
        let (from, to) = if back { (&mut d.undo, &mut d.redo) } else { (&mut d.redo, &mut d.undo) };
        if let Some(e) = from.pop() {
            to.push(std::mem::replace(&mut d.now, e));
            moved = to.last().is_some_and(|o| o.crop() != d.now.crop());
        }
        self.field = None;
        self.picked = None;
        self.armed = None;
        self.dirty = true;
        if moved {
            self.show_crop();
        }
    }

    fn unsaved(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.now != d.saved)
    }

    /// Ersetzen geht nur, wenn dabei nichts verloren geht, was nicht zum Bild gehoert.
    fn can_replace(&self) -> bool {
        let Some(d) = &self.doc else { return false };
        let same = matches!((d.source, self.format), (Source::Jpg, Format::Jpg) | (Source::Png, Format::Png) | (Source::WebP, Format::WebP));
        same && d.frames <= 1 && self.meta.as_ref().is_some_and(|m| !m.animated)
    }

    fn save(&mut self, goal: Goal) {
        if self.saving || goal == Goal::Replace && !self.can_replace() {
            return;
        }
        self.field_done();
        let Some(d) = &self.doc else { return };
        self.saving = true;
        self.armed = None;
        self.dirty = true;
        let (Some(base), Some(meta)) = (d.full.clone(), self.meta.clone()) else {
            self.wanted = Some(goal);
            return;
        };
        let job = save::Job { file: self.file.clone(), edits: d.now.clone(), meta, format: self.format, quality: self.quality_now(), goal };
        let hwnd = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let r = save::run(&job, &base);
            send(hwnd, WM_SAVED, (job.edits, job.goal, r));
        });
    }

    fn done_saving(&mut self, edits: Edits, goal: Goal, r: std::result::Result<PathBuf, String>) {
        self.saving = false;
        self.dirty = true;
        match r {
            Ok(p) => {
                if goal == Goal::Clipboard {
                    // Die Zwischenablage ist schnell ueberschrieben, die Aenderungen gelten deshalb weiter als ungespeichert.
                    self.toast(tr("In die Zwischenablage kopiert").into());
                } else {
                    if let Some(d) = &mut self.doc {
                        d.saved = edits;
                    }
                    self.toast(format!("{} {}", tr("Gespeichert:"), p.file_name().unwrap_or_default().to_string_lossy()));
                }
                if std::mem::take(&mut self.leave) {
                    self.asking = false;
                    close(self.hwnd);
                }
            }
            Err(e) => {
                log(|| format!("Speichern: {e}"));
                self.leave = false;
                self.asking = false;
                let t = if goal == Goal::Clipboard { tr("Kopieren fehlgeschlagen:") } else { tr("Speichern fehlgeschlagen:") };
                self.toast(format!("{t} {e}"));
            }
        }
    }

    fn toast(&mut self, t: String) {
        self.toast = Some((t, Instant::now()));
        self.dirty = true;
    }

    // ---------- Ansicht ----------

    fn view(&self) -> View {
        let Some(d) = &self.doc else { return View { s: 1.0, q: 1.0, x: 0.0, y: 0.0 } };
        let a = d.now.area();
        // Beim Ziehen am Zuschnitt bleibt die Ansicht ruhig und streckt sich erst danach neu.
        let e = d.before.as_ref().filter(|_| matches!(self.drag, Drag::Pull(..))).unwrap_or(&d.now);
        self.view_of(a.w, a.h, e.pull())
    }

    fn view_of(&self, w: f64, h: f64, q: f64) -> View {
        let h = h * q;
        let (vw, vh) = (self.panel_left() as f64, self.size.1 as f64);
        let m = 28.0 * self.dpi as f64;
        // Kleine Bilder etwas groesser zeigen, sonst sind die Kanten schlecht zu greifen.
        let s = ((vw - 2.0 * m) / w).min((vh - 2.0 * m) / h).min(1f64.max(260.0 * self.dpi as f64 / w.max(h))).max(1e-4);
        View { s: s * self.zoom, q, x: vw / 2.0 + self.pan.0, y: vh / 2.0 + self.pan.1 }
    }

    /// Fensterpunkt nach Bildpunkt (begradigt, vor dem Zuschnitt).
    fn to_image(&self, x: i32, y: i32) -> (f64, f64) {
        let (v, a) = (self.view(), self.doc.as_ref().map(|d| d.now.area()));
        let (w, h) = a.map_or((0.0, 0.0), |a| (a.w, a.h));
        ((x as f64 - v.x) / v.s + w / 2.0, (y as f64 - v.y) / (v.s * v.q) + h / 2.0)
    }

    /// Fensterpunkt nach Bildpunkt der Quelle.
    fn to_source(&self, x: i32, y: i32) -> (f64, f64) {
        let p = self.to_image(x, y);
        let Some(d) = &self.doc else { return p };
        let a = d.now.area();
        let (x, y) = a.level(p.0, p.1);
        let (x, y) = d.now.turn.undo(x - a.w / 2.0, y - a.h / 2.0);
        (x + d.now.src.0 / 2.0, y + d.now.src.1 / 2.0)
    }

    fn zoom_at(&mut self, f: f64, x: i32, y: i32) {
        if self.doc.is_none() {
            return;
        }
        let old = self.view();
        let one = old.s / self.zoom;
        // Mindestens achtfach vergroessert, je Bildpunkt hoechstens 16.
        self.zoom = (self.zoom * f).clamp(1.0, (16.0 / one).max(8.0));
        let k = one * self.zoom / old.s;
        let c = (self.panel_left() as f64 / 2.0, self.size.1 as f64 / 2.0);
        let (px, py) = (x as f64, y as f64);
        self.pan = (px + (old.x - px) * k - c.0, py + (old.y - py) * k - c.1);
        self.clamp_pan();
    }

    /// Zoomt ins Bild und schneidet dabei zu: Der Rahmen bleibt auf dem Schirm stehen, das Bild darin wird groesser.
    fn zoom_crop(&mut self, f: f64, x: i32, y: i32) {
        // Mehrere Rasten kurz hintereinander lassen sich zusammen zuruecknehmen.
        const WHEEL: usize = 101;
        let Some(r) = self.crop_rect() else { return };
        // Neben dem Rahmen zaehlt sein naechster Punkt.
        let (x, y) = ((x as f32).clamp(r.left, r.right.max(r.left)) as i32, (y as f32).clamp(r.top, r.bottom.max(r.top)) as i32);
        let p = self.to_image(x, y);
        let Some(d) = &self.doc else { return };
        let was = d.now.want;
        let (c, k) = d.now.area().zoom(&was, 1.0 / f, p);
        if [c.l - was.l, c.t - was.t, c.r - was.r, c.b - was.b].iter().any(|v| v.abs() > 1e-3) {
            self.field = None;
            if !self.turned.is_some_and(|t| t.0 == WHEEL && t.1.elapsed() < Duration::from_secs(1)) {
                self.commit();
                self.begin();
            }
            if let Some(d) = &mut self.doc {
                d.now.want = c;
            }
            self.turned = Some((WHEEL, Instant::now()));
            self.dirty = true;
        }
        self.zoom_at(1.0 / k, x, y);
    }

    /// Schiebt die Ansicht mit, wenn der Rahmen von a nach b ueber den Fensterrand hinaus gezogen wird.
    fn follow(&mut self, a: D2D_RECT_F, b: D2D_RECT_F) -> (f64, f64) {
        if self.zoom <= 1.0 {
            return (0.0, 0.0);
        }
        let old = self.pan;
        let m = 20.0 * self.dpi;
        // Nie weiter als der Rahmen selbst, so springt nichts, auch wenn er schon vorher hinausragte.
        let by = |from: f32, lo: f32, hi: f32, room: f32| {
            let step = lo - from;
            if step > 0.0 { -(hi - room + m).clamp(0.0, step) } else { (m - lo).clamp(0.0, -step) }
        };
        self.pan.0 += by(a.left, b.left, b.right, self.panel_left()) as f64;
        self.pan.1 += by(a.top, b.top, b.bottom, self.size.1) as f64;
        self.clamp_pan();
        (self.pan.0 - old.0, self.pan.1 - old.1)
    }

    /// Wie viel Weg das Bild am Rand je Mausweg macht: langsam genau gleich viel, schnell so viel wie ohne Zoom.
    fn gain(&mut self, dx: f64, dy: f64) -> f64 {
        const SMOOTH: f64 = 0.04;
        let dt = self.pace.1.elapsed().as_secs_f64();
        self.pace = (self.pace.0 * (-dt / SMOOTH).exp() + dx.hypot(dy) / self.dpi as f64 / SMOOTH, Instant::now());
        let k = ((self.pace.0 - 250.0) / 950.0).clamp(0.0, 1.0);
        1.0 + (self.zoom - 1.0) * k * k * (3.0 - 2.0 * k)
    }

    /// Schiebt den Zuschnitt um Bildschirmpunkte weiter und das Bild darunter durch. Der Rahmen bleibt stehen.
    /// Liefert den Weg im Bild, am Bildrand ist er kuerzer.
    fn run(&mut self, dx: f64, dy: f64) -> (f64, f64) {
        let v = self.view();
        let Some(d) = self.doc.as_mut().filter(|_| dx != 0.0 || dy != 0.0) else { return (0.0, 0.0) };
        let c = d.now.crop();
        // Der Zuschnitt liegt auf ganzen Bildpunkten, der Rest zaehlt beim naechsten Schritt.
        let (x, y) = (dx / v.s + self.rest.0, dy / (v.s * v.q) + self.rest.1);
        let n = d.now.area().shift(&c, x, y);
        let by = (n.l - c.l, n.t - c.t);
        let rest = |v: f64| if v.abs() <= 0.5 { v } else { 0.0 };
        self.rest = (rest(x - by.0), rest(y - by.1));
        if by == (0.0, 0.0) {
            return by;
        }
        d.now.want = n;
        self.pan = (self.pan.0 - by.0 * v.s, self.pan.1 - by.1 * v.s * v.q);
        self.clamp_pan();
        self.dirty = true;
        by
    }

    /// Steht die Maus beim Verschieben am Fensterrand oder dahinter, laeuft das Bild von selbst weiter.
    fn step_run(&mut self) -> Option<Duration> {
        let (x, y) = (self.mouse.0 as f64, self.mouse.1 as f64);
        let (w, h) = (self.size.0 as f64, self.size.1 as f64);
        // Am Bildschirmrand kommt die Maus nur bis zum letzten Punkt des Fensters.
        let out = |p: f64, len: f64| if p <= 1.0 { p - 2.0 } else if p >= len - 2.0 { p - len + 3.0 } else { 0.0 };
        let (ox, oy) = (out(x, w), out(y, h));
        let Drag::Shift(from, c) = self.drag else {
            self.running = None;
            return None;
        };
        if self.zoom <= 1.0 || (ox == 0.0 && oy == 0.0) {
            self.running = None;
            return None;
        }
        let now = Instant::now();
        let (since, last) = self.running.unwrap_or((now, now));
        self.running = Some((since, now));
        // Faengt gemaechlich an und wird schneller: mit der Zeit, mit dem Zoom und je weiter die Maus draussen ist.
        let dt = (now - last).as_secs_f64().min(0.05);
        let pace = self.panel_left() as f64 * (0.6 + 0.3 * self.zoom * (now - since).as_secs_f64().min(1.5));
        let step = |o: f64| if o == 0.0 { 0.0 } else { o.signum() * pace * (1.0 + o.abs() / (200.0 * self.dpi as f64)).min(4.0) * dt };
        let (dx, dy) = (step(ox), step(oy));
        let was = self.to_image(self.mouse.0, self.mouse.1);
        let by = self.run(dx, dy);
        let at = self.to_image(self.mouse.0, self.mouse.1);
        self.drag = Drag::Shift((from.0 + at.0 - was.0 - by.0, from.1 + at.1 - was.1 - by.1), c);
        // Ohne neues Bild haelt auch die Grafikkarte nicht auf, dann kurz warten.
        Some(if by == (0.0, 0.0) { Duration::from_millis(8) } else { Duration::ZERO })
    }

    /// Holt den Rahmen ins Fenster. Passt er nicht hinein, wird wieder das ganze Bild gezeigt.
    fn show_crop(&mut self) {
        let Some(r) = self.crop_rect().filter(|_| self.zoom > 1.0) else { return };
        let m = 20.0 * self.dpi;
        let (w, h) = (self.panel_left(), self.size.1);
        if r.right - r.left > w - 2.0 * m || r.bottom - r.top > h - 2.0 * m {
            (self.zoom, self.pan) = (1.0, (0.0, 0.0));
        } else {
            let by = |a: f32, b: f32, room: f32| ((m - a).max(0.0) - (b - room + m).max(0.0)) as f64;
            self.pan = (self.pan.0 + by(r.left, r.right, w), self.pan.1 + by(r.top, r.bottom, h));
            self.clamp_pan();
        }
        self.dirty = true;
    }

    fn clamp_pan(&mut self) {
        let Some(d) = &self.doc else { return };
        let (a, v) = (d.now.area(), self.view());
        let lim = |len: f64, room: f64| if self.zoom <= 1.0 { 0.0 } else { ((len - room) / 2.0 + 60.0).max((len - len / self.zoom) / 2.0) };
        let (x, y) = (lim(a.w * v.s, self.panel_left() as f64), lim(a.h * v.s * v.q, self.size.1 as f64));
        self.pan = (self.pan.0.clamp(-x, x), self.pan.1.clamp(-y, y));
        self.dirty = true;
    }

    /// Der Zuschnitt im Fenster.
    fn crop_rect(&self) -> Option<D2D_RECT_F> {
        let d = self.doc.as_ref()?;
        let (v, a, c) = (self.view(), d.now.area(), d.now.crop());
        let x = |p: f64| ((p - a.w / 2.0) * v.s + v.x) as f32;
        let y = |p: f64| ((p - a.h / 2.0) * v.s * v.q + v.y) as f32;
        Some(D2D_RECT_F { left: x(c.l), top: y(c.t), right: x(c.r), bottom: y(c.b) })
    }

    /// Kante oder Ecke unter der Maus.
    fn edge_at(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let r = self.crop_rect().filter(|_| self.tab != Tab::Pixelate && !self.title_at(x, y))?;
        let (x, y) = (x as f32, y as f32);
        if x >= self.panel_left() {
            return None;
        }
        // In kleinen Zuschnitten bleibt innen Platz zum Verschieben.
        let out = 12.0 * self.dpi;
        let near = |p: f32, lo: f32, hi: f32| {
            let inside = out.min((hi - lo) / 4.0);
            match (p >= lo - out && p <= lo + inside, p <= hi + out && p >= hi - inside) {
                (true, _) => Some(-1),
                (_, true) => Some(1),
                _ if p > lo && p < hi => Some(0),
                _ => None,
            }
        };
        let e = (near(x, r.left, r.right)?, near(y, r.top, r.bottom)?);
        (e != (0, 0)).then_some(e)
    }

    fn in_crop(&self, x: i32, y: i32) -> bool {
        if self.title_at(x, y) {
            return false;
        }
        let (x, y) = (x as f32, y as f32);
        self.crop_rect().is_some_and(|r| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) && x < self.panel_left()
    }

    fn area_at(&self, x: i32, y: i32) -> Option<usize> {
        let d = self.doc.as_ref().filter(|_| self.tab == Tab::Pixelate && (x as f32) < self.panel_left() && !self.title_at(x, y))?;
        let p = self.to_source(x, y);
        d.now.areas.iter().rposition(|r| p.0 >= r.l && p.0 <= r.r && p.1 >= r.t && p.1 <= r.b)
    }

    fn in_image(&self, x: i32, y: i32) -> bool {
        let Some(d) = &self.doc else { return false };
        let p = self.to_source(x, y);
        (x as f32) < self.panel_left() && p.0 >= 0.0 && p.1 >= 0.0 && p.0 <= d.now.src.0 && p.1 <= d.now.src.1
    }

    // ---------- Zeichnen ----------

    /// Haelt die Vorschaubilder auf dem Stand der Regler. Liefert, wann es weitergeht.
    fn update_look(&mut self) -> Option<Duration> {
        let v = self.view();
        let d = self.doc.as_mut()?;
        if d.now.plain_look() {
            d.look = None;
        } else if !d.look.as_ref().is_some_and(|l| l.0.same_look(&d.now) && l.0.size() == d.now.size()) {
            // Die Bildgroesse zaehlt nur beim Schaerfen mit.
            let stale = d.look.as_ref().is_none_or(|l| !l.0.same_look(&d.now) || d.now.tone().sharpen > 0.0);
            if stale {
                match bitmap(&self.gfx.d2d, &d.now.look(&d.small)) {
                    Ok(b) => d.look = Some((d.now.clone(), b)),
                    Err(e) => log(|| format!("Vorschau: {e}")),
                }
                self.dirty = true;
            }
        }
        // Vergroessert reicht die Vorschau in Bildschirmgroesse nicht mehr.
        let need = v.s * v.q.max(1.0) * d.now.src.0 > d.small.w as f64 * 1.05 && (d.small.w as f64) < d.now.src.0;
        if !need {
            d.sharp = None;
            self.due = None;
            return None;
        }
        if self.working || d.full.is_none() || d.sharp.as_ref().is_some_and(|s| s.0.same_look(&d.now)) {
            self.due = None;
            return None;
        }
        let due = *self.due.get_or_insert_with(|| Instant::now() + Duration::from_millis(80));
        let now = Instant::now();
        if now < due || matches!(self.drag, Drag::Slider(i) if i != ANGLE) {
            return Some(due.saturating_duration_since(now).max(Duration::from_millis(10)));
        }
        self.due = None;
        self.working = true;
        let (base, e, hwnd) = (d.full.clone().unwrap(), d.now.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            let mut img = e.look(&base);
            let long = img.w.max(img.h);
            if long > MAX_TEX {
                let f = |v: usize| (v * MAX_TEX / long).max(1);
                // Schon vormultipliziert, deshalb hier als deckend behandeln.
                img = ops::resize(&img, f(img.w), f(img.h));
            }
            send(hwnd, WM_LOOK, (e, img));
        });
        None
    }

    fn quality_now(&self) -> u32 {
        self.quality[(self.format == Format::WebP) as usize]
    }

    /// Schaetzt die Dateigroesse neu, sobald sich kurz nichts mehr aendert. Liefert, wann es weitergeht.
    fn update_guess(&mut self) -> Option<Duration> {
        let d = self.doc.as_ref()?;
        let base = d.full.as_ref()?;
        let same = |k: &Kind| k.0 == d.now && k.1 == self.format && (k.1 == Format::Png || k.2 == self.quality_now());
        if self.guessing || self.guess.as_ref().is_some_and(|g| same(&g.0)) {
            return None;
        }
        let after = Duration::from_millis(300);
        let started = self.guess_at.as_ref().filter(|g| same(&g.0)).map(|g| g.1);
        let Some(at) = started else {
            self.guess_at = Some(((d.now.clone(), self.format, self.quality_now()), Instant::now()));
            return Some(after);
        };
        if at.elapsed() < after || self.drag != Drag::None {
            return Some(after.saturating_sub(at.elapsed()).max(Duration::from_millis(20)));
        }
        self.guessing = true;
        let (kind, _) = self.guess_at.take()?;
        let (base, hwnd) = (base.clone(), self.hwnd.0 as usize);
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let (img, k) = kind.0.sample(&base);
            let n = save::encode(img, kind.1, kind.2).map_or(0, |v| (v.len() as f64 * k) as u64);
            log(|| format!("geschaetzt: {} KB", n / 1024));
            send(hwnd, WM_GUESS, (kind, n));
        });
        None
    }

    fn look_ready(&mut self, e: Edits, img: Img) {
        self.working = false;
        self.dirty = true;
        let Some(d) = &mut self.doc else { return };
        if e.same_look(&d.now) {
            match bitmap(&self.gfx.d2d, &img) {
                Ok(b) => d.sharp = Some((e, b)),
                // Ohne volle Aufloesung geht es unscharf weiter.
                Err(e) => log(|| format!("volle Aufloesung: {e}")),
            }
        }
    }

    unsafe fn draw_image(&self, d: &ID2D1DeviceContext, bmp: &ID2D1Bitmap1, e: &Edits, v: View, opacity: f32) {
        let b = bmp.GetPixelSize();
        let (bw, bh) = (b.width as f64, b.height as f64);
        let (sx, sy) = (e.src.0 * v.s / bw, e.src.1 * v.s / bh);
        let (sin, cos) = e.sliders[ANGLE].to_radians().sin_cos();
        let turn = |x: f64, y: f64| {
            let (x, y) = e.turn.apply(x, y);
            (x * cos - y * sin, (x * sin + y * cos) * v.q)
        };
        let ((a, b), (c, f)) = (turn(sx, 0.0), turn(0.0, sy));
        d.SetTransform(&Matrix3x2 { m11: a as f32, m12: b as f32, m21: c as f32, m22: f as f32, m31: v.x as f32, m32: v.y as f32 });
        let mode = if sx >= 3.0 {
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
        } else if sx < 1.0 {
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
        } else {
            D2D1_INTERPOLATION_MODE_LINEAR
        };
        let (w, h) = (bw as f32 / 2.0, bh as f32 / 2.0);
        d.DrawBitmap(bmp, Some(&D2D_RECT_F { left: -w, top: -h, right: w, bottom: h }), opacity, mode, None, None);
        d.SetTransform(&Matrix3x2::identity());
    }

    fn render(&mut self) -> Result<()> {
        self.dirty = false;
        let d = self.gfx.d2d.clone();
        unsafe {
            d.BeginDraw();
            d.SetTransform(&Matrix3x2::identity());
            let [cr, cg, cb, ca] = if self.gfx.alpha || self.backdrop.solid() { self.backdrop.tint() } else { Backdrop::Black.tint() };
            let fading = self.opacity < 1.0;
            if fading {
                d.Clear(Some(&rgba(0.0, 0.0, 0.0, if self.gfx.alpha { 0.0 } else { 1.0 })));
                let layer = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: D2D_RECT_F { left: 0.0, top: 0.0, right: self.size.0, bottom: self.size.1 },
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_ALIASED,
                    maskTransform: Matrix3x2::identity(),
                    opacity: self.opacity,
                    ..Default::default()
                };
                d.PushLayer(&layer, None);
            }
            d.Clear(Some(&rgba(cr, cg, cb, ca)));
            if let Some(doc) = &self.doc {
                if self.hold {
                    let a = doc.start.area();
                    self.draw_image(&d, &doc.plain, &doc.start, self.view_of(a.w, a.h, 1.0), 1.0);
                } else {
                    let v = self.view();
                    let bmp = match (&doc.sharp, &doc.look) {
                        (Some(s), _) if s.0.same_look(&doc.now) => &s.1,
                        (_, Some(l)) => &l.1,
                        _ => &doc.plain,
                    };
                    let r = self.crop_rect().unwrap_or_default();
                    if doc.now.cropped() {
                        self.draw_image(&d, bmp, &doc.now, v, 0.25);
                        d.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
                        self.draw_image(&d, bmp, &doc.now, v, 1.0);
                        d.PopAxisAlignedClip();
                    } else {
                        self.draw_image(&d, bmp, &doc.now, v, 1.0);
                    }
                    if self.tab == Tab::Pixelate {
                        self.draw_areas(&d, doc, v);
                    } else {
                        self.draw_crop(&d, r);
                    }
                }
            } else if self.failed {
                self.pill(&d, tr("Dieses Bild lässt sich nicht öffnen."), self.size.1 / 2.0, 1.0, false)?;
            }
            self.draw_title(&d)?;
            self.draw_panel(&d)?;
            if let Some((t, at)) = &self.toast {
                let left = TOAST.saturating_sub(at.elapsed()).as_secs_f32();
                self.pill(&d, t, self.size.1 - 46.0 * self.dpi, (left / 0.25).min(1.0), false)?;
            } else if self.saving {
                self.pill(&d, tr("Speichert …"), self.size.1 - 46.0 * self.dpi, 1.0, false)?;
            }
            if self.buttons > 0.0 {
                self.draw_buttons(&d);
            }
            if fading {
                d.PopLayer();
            }
            d.EndDraw(None, None)?;
            self.gfx.swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        if !self.first_present {
            self.first_present = true;
            log(|| "erstes Bild auf dem Schirm".into());
        }
        Ok(())
    }

    /// Rahmen des Zuschnitts mit Griffen, beim Ziehen mit Hilfslinien.
    unsafe fn draw_crop(&self, d: &ID2D1DeviceContext, r: D2D_RECT_F) {
        let (k, b) = (self.dpi, &self.gfx.brush);
        let p = |x: f32, y: f32| Vector2 { x, y };
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let tilt = matches!(self.drag, Drag::Slider(ANGLE));
        if tilt || matches!(self.drag, Drag::Pull(..) | Drag::Shift(..)) {
            let n = if tilt { 9 } else { 3 };
            b.SetColor(&rgba(1.0, 1.0, 1.0, if tilt { 0.3 } else { 0.45 }));
            for i in 1..n {
                let (x, y) = (r.left + w * i as f32 / n as f32, r.top + h * i as f32 / n as f32);
                d.DrawLine(p(x, r.top), p(x, r.bottom), b, k, None);
                d.DrawLine(p(r.left, y), p(r.right, y), b, k, None);
            }
        }
        b.SetColor(&rgba(0.0, 0.0, 0.0, 0.35));
        d.DrawRectangle(&r, b, 3.0 * k, None);
        b.SetColor(&rgba(1.0, 1.0, 1.0, 0.85));
        d.DrawRectangle(&r, b, 1.0 * k, None);
        let hot = match self.drag {
            Drag::Pull(x, y, ..) => Some((x, y)),
            Drag::None => self.edge_at(self.mouse.0, self.mouse.1),
            _ => None,
        };
        let t = 3.0 * k;
        for (sx, sy) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
            let on = hot == Some((sx, sy));
            b.SetColor(&if on { rgba(0.30, 0.68, 1.0, 1.0) } else { rgba(1.0, 1.0, 1.0, 1.0) });
            let (x, y) = (r.left + w * (sx + 1) as f32 / 2.0, r.top + h * (sy + 1) as f32 / 2.0);
            let (lx, ly) = ((18.0 * k).min(w / 4.0), (18.0 * k).min(h / 4.0));
            let bar = |l: f32, t: f32, r: f32, bo: f32| d.FillRectangle(&D2D_RECT_F { left: l, top: t, right: r, bottom: bo }, b);
            match (sx, sy) {
                (0, _) => bar(x - lx / 2.0, y - t / 2.0, x + lx / 2.0, y + t / 2.0),
                (_, 0) => bar(x - t / 2.0, y - ly / 2.0, x + t / 2.0, y + ly / 2.0),
                _ => {
                    let (ix, iy) = (-sx as f32, -sy as f32);
                    let (x0, y0) = (x - ix * t / 2.0, y - iy * t / 2.0);
                    bar(x0.min(x + ix * lx), y - t / 2.0, x0.max(x + ix * lx), y + t / 2.0);
                    bar(x - t / 2.0, y0.min(y + iy * ly), x + t / 2.0, y0.max(y + iy * ly));
                }
            }
        }
    }

    /// Umrisse der verpixelten Bereiche, sie drehen sich mit dem Bild.
    unsafe fn draw_areas(&self, d: &ID2D1DeviceContext, doc: &Doc, v: View) {
        let (k, b, e) = (self.dpi, &self.gfx.brush, &doc.now);
        let (sin, cos) = e.sliders[ANGLE].to_radians().sin_cos();
        let to = |x: f64, y: f64| {
            let (x, y) = e.turn.apply(x - e.src.0 / 2.0, y - e.src.1 / 2.0);
            Vector2 { x: ((x * cos - y * sin) * v.s + v.x) as f32, y: ((x * sin + y * cos) * v.s * v.q + v.y) as f32 }
        };
        let hot = if self.drag == Drag::None { self.area_at(self.mouse.0, self.mouse.1) } else { None };
        for (i, r) in e.areas.iter().enumerate() {
            let c = if self.picked == Some(i) { rgba(0.30, 0.68, 1.0, 1.0) } else { rgba(1.0, 1.0, 1.0, if hot == Some(i) { 1.0 } else { 0.6 }) };
            let p = [to(r.l, r.t), to(r.r, r.t), to(r.r, r.b), to(r.l, r.b)];
            for (c, w) in [(rgba(0.0, 0.0, 0.0, 0.4), 3.0), (c, 1.5)] {
                b.SetColor(&c);
                for j in 0..4 {
                    d.DrawLine(p[j], p[(j + 1) % 4], b, w * k, None);
                }
            }
        }
    }

    /// Dunkles Feld mit einer Zeile Text, mittig ueber dem Bild.
    unsafe fn pill(&self, d: &ID2D1DeviceContext, t: &str, cy: f32, a: f32, hot: bool) -> Result<D2D_RECT_F> {
        let k = self.dpi;
        let t: Vec<u16> = t.encode_utf16().collect();
        let (w, h) = ((self.panel_left() - 60.0 * k).max(60.0), BTN_H * k);
        let l = self.gfx.dwrite.CreateTextLayout(&t, &self.gfx.text, w, h)?;
        l.SetFontSize(14.0 * k, DWRITE_TEXT_RANGE { startPosition: 0, length: t.len() as u32 })?;
        l.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let dots = self.gfx.dwrite.CreateEllipsisTrimmingSign(&self.gfx.text)?;
        l.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &dots)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        l.GetMetrics(&mut m)?;
        let (cx, pw) = (self.panel_left() / 2.0, m.width.min(w) / 2.0 + 14.0 * k);
        let rect = D2D_RECT_F { left: cx - pw, top: cy - h / 2.0, right: cx + pw, bottom: cy + h / 2.0 };
        let b = &self.gfx.brush;
        let g = if hot { 0.22 } else { 0.08 };
        b.SetColor(&rgba(g, g, g, if hot { 0.95 } else { 0.8 } * a));
        d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 8.0 * k, radiusY: 8.0 * k }, b);
        b.SetColor(&rgba(1.0, 1.0, 1.0, a));
        d.DrawTextLayout(Vector2 { x: cx - w / 2.0, y: cy - h / 2.0 }, &l, b, D2D1_DRAW_TEXT_OPTIONS_CLIP);
        Ok(rect)
    }

    unsafe fn draw_title(&self, d: &ID2D1DeviceContext) -> Result<()> {
        let name = self.file.file_name().unwrap_or_default().to_string_lossy();
        let t = match &self.doc {
            Some(doc) => {
                let (w, h) = if self.hold { Edits::size(&doc.start) } else { doc.now.size() };
                format!("{name}{}   {w} × {h}", if self.unsaved() { " *" } else { "" })
            }
            None => name.into_owned(),
        };
        // Ueber dem Bild nur, solange es nicht stoert: in der Randzone ueber dem Zuschnitt.
        let hot = self.drag == Drag::None && self.title_at(self.mouse.0, self.mouse.1);
        self.title.set(self.pill(d, &t, 15.0 * self.dpi + BTN_M * self.dpi, 1.0, hot)?);
        Ok(())
    }

    fn resized(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 || (w as f32, h as f32) == self.size {
            return;
        }
        self.size = (w as f32, h as f32);
        if let Err(e) = self.gfx.resize(w, h) {
            log(|| format!("Groesse: {e}"));
        }
        self.clamp_pan();
        let _ = self.render();
    }

    /// Nach einem Grafikfehler (Treiber neu gestartet, Karte weg) alles neu anlegen, damit keine Aenderung verloren geht.
    fn revive(&mut self, e: &Error) -> Result<()> {
        log(|| format!("Grafik neu: {e} ({:?})", e.code()));
        self.revived += 1;
        if self.revived > 5 {
            return Err(e.clone());
        }
        // Ein Fenster kann nur ein Ziel von DirectComposition haben, das alte muss zuerst weg.
        self.gfx.target = None;
        self.gfx.dcomp = None;
        unsafe { self.gfx.d2d.SetTarget(None) };
        self.gfx = Gfx::new(self.hwnd, self.size.0 as u32, self.size.1 as u32, self.dpi)?;
        if let Some(d) = &mut self.doc {
            let mut show = (*d.small).clone();
            ops::premultiply(&mut show);
            d.plain = bitmap(&self.gfx.d2d, &show)?;
            (d.look, d.sharp) = (None, None);
        }
        self.dirty = true;
        Ok(())
    }

    fn frame(&mut self) {
        self.pump();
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
        matches!(self.drag, Drag::None | Drag::Button(_))
            && x >= self.size.0 - 260.0 * self.dpi
            && y >= 0.0
            && y <= 110.0 * self.dpi
    }

    /// 0 = Minimieren, 1 = Maximieren, 2 = Schliessen. Die Flaeche reicht bis in die Fensterecke.
    /// Liegt die Maus auf dem Dateinamen? Der schmale Streifen darueber zaehlt mit.
    fn title_at(&self, x: i32, y: i32) -> bool {
        let (r, x, y) = (self.title.get(), x as f32, y as f32);
        !self.asking && x >= r.left && x < r.right && y >= 0.0 && y < r.bottom
    }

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
        if IsZoomed(self.hwnd).as_bool() {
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

    // ---------- Bedienung ----------

    fn cursor(&self) -> PCWSTR {
        let (x, y) = self.mouse;
        let edge = match self.drag {
            Drag::Pull(x, y, ..) => Some((x, y)),
            Drag::Shift(..) | Drag::Carry(..) | Drag::Pan(..) | Drag::Right(_, _, true) => return IDC_SIZEALL,
            Drag::Cover(_) => return IDC_CROSS,
            Drag::None => match self.panel_hit(x, y) {
                Some(Hit::Field(_) | Hit::Value(_)) => return IDC_IBEAM,
                Some(_) => return IDC_ARROW,
                None if self.asking || self.hold || self.button_at(x, y).is_some() || self.title_at(x, y) => None,
                None => match self.edge_at(x, y) {
                    Some(e) => Some(e),
                    None if self.tab == Tab::Pixelate => {
                        return if self.area_at(x, y).is_some() {
                            IDC_SIZEALL
                        } else if self.in_image(x, y) {
                            IDC_CROSS
                        } else {
                            IDC_ARROW
                        }
                    }
                    None if self.in_crop(x, y) && self.doc.as_ref().is_some_and(|d| d.now.cropped()) => return IDC_SIZEALL,
                    None => None,
                },
            },
            _ => None,
        };
        match edge {
            Some((0, _)) => IDC_SIZENS,
            Some((_, 0)) => IDC_SIZEWE,
            Some((a, b)) if a == b => IDC_SIZENWSE,
            Some(_) => IDC_SIZENESW,
            None => IDC_ARROW,
        }
    }

    /// Zieht den Zuschnitt zur Maus. Die Umschalttaste haelt dabei das Seitenverhaeltnis.
    fn pull_crop(&mut self) {
        let Drag::Pull(sx, sy, from, c) = self.drag else { return };
        let at = self.to_image(self.mouse.0, self.mouse.1);
        if let Some(d) = &mut self.doc {
            let ratio = d.now.fixed().or(down(VK_SHIFT).then(|| c.w() / c.h()));
            d.now.want = d.now.area().pull(&c, sx, sy, at.0 - from.0, at.1 - from.1, ratio);
            self.dirty = true;
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if (x, y) == self.mouse {
            return;
        }
        let was = (self.panel_hit(self.mouse.0, self.mouse.1), self.edge_at(self.mouse.0, self.mouse.1), self.area_at(self.mouse.0, self.mouse.1), self.in_crop(self.mouse.0, self.mouse.1), self.title_at(self.mouse.0, self.mouse.1));
        let btn = self.button_at(self.mouse.0, self.mouse.1);
        let last = std::mem::replace(&mut self.mouse, (x, y));
        self.dirty |= was != (self.panel_hit(x, y), self.edge_at(x, y), self.area_at(x, y), self.in_crop(x, y), self.title_at(x, y)) || btn != self.button_at(x, y);
        if !self.tracking {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            self.tracking = unsafe { TrackMouseEvent(&mut t) }.is_ok();
        }
        let (at, src) = (self.to_image(x, y), self.to_source(x, y));
        match self.drag {
            Drag::Pull(..) => self.pull_crop(),
            Drag::Shift(from, c) => {
                let gain = self.gain((x - last.0) as f64, (y - last.1) as f64);
                let was = self.crop_rect();
                if let Some(d) = &mut self.doc {
                    d.now.want = d.now.area().shift(&c, at.0 - from.0, at.1 - from.1);
                    self.dirty = true;
                }
                if let (Some(a), Some(b)) = (was, self.crop_rect()) {
                    let by = self.follow(a, b);
                    let more = self.run(-by.0 * (gain - 1.0), -by.1 * (gain - 1.0));
                    // Der Griffpunkt wandert mit der Ansicht mit, sonst liefe der Rahmen der Maus davon.
                    let now = self.to_image(x, y);
                    self.drag = Drag::Shift((from.0 + now.0 - at.0 - more.0, from.1 + now.1 - at.1 - more.1), c);
                }
            }
            Drag::Pan(lx, ly) => {
                self.drag = Drag::Pan(x, y);
                self.pan = (self.pan.0 + (x - lx) as f64, self.pan.1 + (y - ly) as f64);
                self.clamp_pan();
            }
            Drag::Right(from, last, moved) => {
                let moved = moved || (x - from.0).abs().max((y - from.1).abs()) > 4;
                self.drag = Drag::Right(from, if moved { (x, y) } else { last }, moved);
                if moved {
                    self.pan = (self.pan.0 + (x - last.0) as f64, self.pan.1 + (y - last.1) as f64);
                    self.clamp_pan();
                }
            }
            Drag::Slider(i) => self.slide_to(i, x),
            Drag::Cover(from) => {
                if let Some(d) = &mut self.doc {
                    let (w, h) = d.now.src;
                    let (a, b) = ((from.0.clamp(0.0, w), from.1.clamp(0.0, h)), (src.0.clamp(0.0, w), src.1.clamp(0.0, h)));
                    let r = Rect { l: a.0.min(b.0).round(), t: a.1.min(b.1).round(), r: a.0.max(b.0).round(), b: a.1.max(b.1).round() };
                    d.now.areas = d.before.as_ref().map_or(vec![], |e| e.areas.clone());
                    // Ein Klick ohne Ziehen legt nichts an.
                    if r.w().min(r.h()) * self.zoom >= 3.0 {
                        d.now.areas.push(r);
                        self.picked = Some(d.now.areas.len() - 1);
                    }
                    self.dirty = true;
                }
            }
            Drag::Carry(i, from, r) => {
                if let Some(d) = &mut self.doc {
                    let (w, h) = d.now.src;
                    let l = (r.l + src.0 - from.0).clamp(0.0, w - r.w()).round();
                    let t = (r.t + src.1 - from.1).clamp(0.0, h - r.h()).round();
                    d.now.areas[i] = Rect::new(l, t, r.w(), r.h());
                    self.dirty = true;
                }
            }
            _ => {}
        }
        unsafe { SetCursor(LoadCursorW(None, self.cursor()).ok()) };
    }

    fn left_down(&mut self, x: i32, y: i32, double: bool) {
        self.mouse = (x, y);
        if self.drag != Drag::None {
            return;
        }
        self.dirty = true;
        unsafe { SetCapture(self.hwnd) };
        if let Some(i) = self.button_at(x, y) {
            self.drag = Drag::Button(i);
            return;
        }
        let hit = self.panel_hit(x, y);
        if !matches!(hit, Some(Hit::Field(_) | Hit::Value(_))) {
            self.field_done();
        }
        if hit.is_some() || self.asking {
            return self.panel_down(hit.unwrap_or(Hit::Inside), x, double);
        }
        self.armed = None;
        if self.title_at(x, y) {
            return if double { self.press_button(1) } else { self.move_window() };
        }
        let (at, src) = (self.to_image(x, y), self.to_source(x, y));
        let Some(d) = self.doc.as_ref() else { return self.move_window() };
        let (c, cropped) = (d.now.crop(), d.now.cropped());
        if let Some((sx, sy)) = self.edge_at(x, y) {
            self.begin();
            self.drag = Drag::Pull(sx, sy, at, c);
        } else if self.tab == Tab::Pixelate && self.in_image(x, y) {
            self.picked = self.area_at(x, y);
            self.begin();
            self.drag = match self.picked {
                Some(i) => Drag::Carry(i, src, self.doc.as_ref().unwrap().now.areas[i]),
                None => Drag::Cover(src),
            };
        } else if double && self.in_image(x, y) {
            self.toggle_zoom(x, y);
        } else if double {
            self.press_button(1);
        } else if self.in_crop(x, y) && cropped {
            self.begin();
            self.drag = Drag::Shift(at, c);
            (self.pace, self.rest) = ((0.0, Instant::now()), (0.0, 0.0));
        } else if self.zoom > 1.0 {
            self.drag = Drag::Pan(x, y);
        } else {
            self.move_window();
        }
    }

    /// Doppelklick: ein Bildpunkt je Bildschirmpunkt und zurueck.
    fn toggle_zoom(&mut self, x: i32, y: i32) {
        if self.zoom > 1.0 {
            (self.zoom, self.pan) = (1.0, (0.0, 0.0));
            self.dirty = true;
        } else {
            let one = self.view().s;
            self.zoom_at(if one < 0.95 { 1.0 / one } else { 2.0 }, x, y);
        }
    }

    fn move_window(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
            let _ = PostMessageW(Some(self.hwnd), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
        }
    }

    fn left_up(&mut self) {
        let was = std::mem::replace(&mut self.drag, Drag::None);
        unsafe {
            let _ = ReleaseCapture();
        }
        self.dirty = true;
        match was {
            Drag::Button(i) if self.button_at(self.mouse.0, self.mouse.1) == Some(i) => self.press_button(i),
            Drag::Press(Hit::Hold) => self.hold = false,
            Drag::Press(h) if self.panel_hit(self.mouse.0, self.mouse.1) == Some(h) => self.press(h),
            Drag::Pull(..) | Drag::Shift(..) | Drag::Slider(_) | Drag::Cover(_) | Drag::Carry(..) => self.commit(),
            _ => {}
        }
    }

    fn right_up(&mut self) {
        if let Drag::Right(from, _, moved) = self.drag {
            self.drag = Drag::None;
            unsafe {
                let _ = ReleaseCapture();
            }
            if let Some(i) = self.area_at(from.0, from.1).filter(|_| !moved) {
                self.change(|e| {
                    e.areas.remove(i);
                });
                self.picked = None;
            }
        }
    }

    /// Bricht eine laufende Bewegung ab.
    fn cancel(&mut self) -> bool {
        let Some(d) = self.doc.as_mut().filter(|_| !matches!(self.drag, Drag::None)) else { return false };
        if let Some(b) = d.before.take() {
            d.now = b;
        }
        self.picked = None;
        self.hold = false;
        self.drag = Drag::None;
        self.dirty = true;
        unsafe {
            let _ = ReleaseCapture();
        }
        true
    }

    fn mouse_wheel(&mut self, delta: i32, x: i32, y: i32) {
        if self.asking || !matches!(self.drag, Drag::None) {
            return;
        }
        match self.panel_hit(x, y) {
            Some(Hit::Slider(i) | Hit::Value(i)) => {
                self.wheel += delta;
                let n = self.wheel / 120;
                self.wheel -= n * 120;
                if n == 0 {
                    return;
                }
                self.field = None;
                if !self.turned.is_some_and(|t| t.0 == i && t.1.elapsed() < Duration::from_secs(1)) {
                    self.commit();
                    self.begin();
                }
                let v = self.slider(i);
                self.set_slider(i, v + n as f64 * if i == ANGLE { 0.1 } else { 1.0 });
                self.turned = Some((i, Instant::now()));
            }
            Some(_) => {}
            // Mit Strg aendert sich auch beim Zuschneiden nur die Ansicht.
            None if self.tab == Tab::Crop && !down(VK_CONTROL) => self.zoom_crop(1.2f64.powf(delta as f64 / 120.0), x, y),
            None => self.zoom_at(1.2f64.powf(delta as f64 / 120.0), x, y),
        }
    }

    fn key(&mut self, vk: u16, again: bool) {
        let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
        let vk = VIRTUAL_KEY(vk);
        if vk == VK_SHIFT {
            return self.pull_crop();
        }
        if self.asking {
            match vk {
                VK_ESCAPE => self.press(Hit::Stay),
                VK_RETURN if !again => self.press(Hit::CopyLeave),
                _ => {}
            }
            return;
        }
        if vk == VK_ESCAPE {
            if self.field.take().is_some() {
                self.dirty = true;
            } else if !self.cancel() && !again {
                close(self.hwnd);
            }
            return;
        }
        if self.field.is_some() && self.field_key(vk, ctrl, shift) {
            self.dirty = true;
            return;
        }
        if alt || self.drag != Drag::None {
            return;
        }
        match (vk, ctrl) {
            (VK_Z, true) => self.step(!shift),
            (VK_Y, true) => self.step(false),
            (VK_S, true) if !again => self.press(Hit::Copy),
            (VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN, false) => {
                let n = if shift { 10.0 } else { 1.0 };
                self.nudge(match vk {
                    VK_LEFT => (-n, 0.0),
                    VK_RIGHT => (n, 0.0),
                    VK_UP => (0.0, -n),
                    _ => (0.0, n),
                });
            }
            (VK_C, true) if !again => self.press(Hit::Clipboard),
            (VK_0 | VK_NUMPAD0, true) => {
                (self.zoom, self.pan) = (1.0, (0.0, 0.0));
                self.dirty = true;
            }
            (VK_1, false) => self.press(Hit::Tab(Tab::Crop)),
            (VK_2, false) => self.press(Hit::Tab(Tab::Adjust)),
            (VK_3, false) => self.press(Hit::Tab(Tab::Pixelate)),
            (VK_R, false) if !again => self.press(Hit::Turn(if shift { 0 } else { 1 })),
            (VK_H, false) if !again => self.press(Hit::Turn(2)),
            (VK_V, false) if !again => self.press(Hit::Turn(3)),
            (VK_L, false) if !again => self.press(Hit::Lock),
            (VK_X, false) if !again => self.press(Hit::Swap),
            (VK_SPACE, false) => {
                self.dirty |= !self.hold;
                self.hold = self.doc.is_some();
            }
            (VK_DELETE, false) => {
                if let Some(i) = self.picked.take() {
                    self.change(|e| {
                        e.areas.remove(i);
                    });
                }
            }
            _ => {}
        }
    }

    /// Liegt die Maus auf einem Zuschnitt, der sich verschieben laesst?
    fn can_nudge(&self) -> bool {
        self.tab != Tab::Pixelate && self.in_crop(self.mouse.0, self.mouse.1) && self.doc.as_ref().is_some_and(|d| d.now.cropped())
    }

    /// Verschiebt den Zuschnitt oder den gewaehlten verpixelten Bereich um ganze Pixel.
    fn nudge(&mut self, by: (f64, f64)) {
        // Mehrere Schritte kurz hintereinander lassen sich zusammen zuruecknehmen.
        const KEYS: usize = 100;
        if !self.turned.is_some_and(|t| t.0 == KEYS && t.1.elapsed() < Duration::from_secs(1)) {
            self.commit();
            self.begin();
        }
        let (tab, picked) = (self.tab, self.picked);
        let Some(d) = &mut self.doc else { return };
        if tab != Tab::Pixelate {
            d.now.want = d.now.area().shift(&d.now.crop(), by.0, by.1);
        } else if let Some(i) = picked {
            let (r, (w, h)) = (d.now.areas[i], d.now.src);
            let (x, y) = d.now.turn.undo(by.0, by.1);
            d.now.areas[i] = Rect::new((r.l + x).clamp(0.0, w - r.w()), (r.t + y).clamp(0.0, h - r.h()), r.w(), r.h());
        }
        self.turned = Some((KEYS, Instant::now()));
        self.dirty = true;
    }

    /// Erledigt Zeitgesteuertes und liefert, wann es weitergeht.
    fn pump(&mut self) -> Option<Duration> {
        let mut wait = self.update_look();
        let mut soon = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));
        if let Some(d) = self.update_guess() {
            soon(d);
        }
        if let Some(d) = self.step_run() {
            soon(d);
        }
        if self.step_fade() | self.step_buttons() {
            soon(Duration::ZERO);
        }
        if let Some((_, at)) = &self.toast {
            let left = TOAST.saturating_sub(at.elapsed());
            if left.is_zero() {
                self.toast = None;
                self.dirty = true;
            } else if left < Duration::from_millis(250) {
                self.dirty = true;
                soon(Duration::ZERO);
            } else {
                soon(left - Duration::from_millis(250));
            }
        }
        if let Some(at) = self.armed {
            let left = ARMED.saturating_sub(at.elapsed());
            if left.is_zero() {
                self.armed = None;
                self.dirty = true;
            } else {
                soon(left);
            }
        }
        wait
    }

    fn save_place(&self) {
        use shell::set_setting as set;
        let mut r = self.restore;
        unsafe {
            let mut pl = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            let _ = GetWindowPlacement(self.hwnd, &mut pl);
            let zoomed = IsZoomed(self.hwnd).as_bool()
                || (IsIconic(self.hwnd).as_bool() && pl.flags.contains(WPF_RESTORETOMAXIMIZED));
            if zoomed || IsIconic(self.hwnd).as_bool() {
                r = pl.rcNormalPosition;
            } else {
                let _ = GetWindowRect(self.hwnd, &mut r);
            }
            set(w!("ImageMaximized"), zoomed as u32);
        }
        set(w!("ImageQualityJpg"), self.quality[0]);
        set(w!("ImageQualityWebP"), self.quality[1]);
        for (k, v) in
            [(w!("ImageX"), r.left), (w!("ImageY"), r.top), (w!("ImageW"), r.right - r.left), (w!("ImageH"), r.bottom - r.top)]
        {
            set(k, v as u32);
        }
    }
}

fn post(hwnd: HWND, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
    }
}

/// Uebergibt dem Fenster ein Ergebnis aus einem anderen Thread.
fn send<T>(hwnd: usize, msg: u32, v: T) {
    let p = Box::into_raw(Box::new(v));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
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
            mi.ptMaxPosition = POINT { x: a.left - f.left, y: a.top - f.top };
            mi.ptMaxSize = POINT { x: a.right - a.left, y: a.bottom - a.top };
            mi.ptMinTrackSize = POINT { x: MIN_W, y: MIN_H };
            return LRESULT(0);
        }
        // Acryl auch dann behalten, wenn ein anderes Fenster aktiv ist.
        WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, WPARAM(1), LPARAM(-1)),
        _ if p.is_null() => return DefWindowProcW(hwnd, msg, w, l),
        // Taste schon wieder los: sonst klebt das Fenster bis zum naechsten Klick an der Maus.
        WM_NCLBUTTONDOWN if w.0 as u32 == HTCAPTION && GetAsyncKeyState(VK_LBUTTON.0 as i32) >= 0 => {
            return LRESULT(0);
        }
        WM_ENTERSIZEMOVE => {
            SetTimer(Some(hwnd), TICK, 10, None);
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            let _ = KillTimer(Some(hwnd), TICK);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let a = &mut *p;
            a.dpi = (w.0 & 0xffff) as f32 / 96.0;
            if let Ok(t) = text_format(&a.gfx.dwrite, a.dpi) {
                a.gfx.text = t;
            }
            a.dirty = true;
            let r = *(l.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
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
            app.mouse_wheel((w.0 >> 16) as i16 as i32, pt.x, pt.y);
        }
        // Erst beim Loslassen schliessen, sonst landet der Klick im Fenster darunter.
        WM_MBUTTONDOWN => {}
        WM_MBUTTONUP if app.drag == Drag::None => close(hwnd),
        WM_LBUTTONDOWN => app.left_down(xy(l).0, xy(l).1, false),
        WM_LBUTTONDBLCLK => app.left_down(xy(l).0, xy(l).1, true),
        WM_LBUTTONUP if !matches!(app.drag, Drag::Right(..)) => app.left_up(),
        WM_RBUTTONDOWN if app.drag == Drag::None && !app.asking && app.panel_hit(xy(l).0, xy(l).1).is_none() => {
            SetCapture(hwnd);
            app.drag = Drag::Right(xy(l), xy(l), false);
        }
        WM_RBUTTONUP => app.right_up(),
        // Ein anderes Fenster hat die Maus uebernommen.
        WM_CAPTURECHANGED if l.0 != hwnd.0 as isize && app.drag != Drag::None => {
            app.hold = false;
            app.drag = Drag::None;
            app.commit();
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
        WM_SIZE if w.0 as u32 == SIZE_MINIMIZED => {
            app.mouse = (-1, -1);
            app.buttons = 0.0;
        }
        WM_SIZE => {
            app.dirty = true;
            app.resized(l.0 as u32 & 0xffff, (l.0 >> 16) as u32 & 0xffff);
        }
        WM_TIMER if w.0 == TICK => app.frame(),
        WM_TIMER if w.0 == QUIT => post(hwnd, WM_DONE),
        WM_MOUSELEAVE => {
            app.tracking = false;
            // Beim Ziehen kommen die Bewegungen auch von ausserhalb des Fensters.
            if app.drag == Drag::None {
                app.mouse = (-1, -1);
            }
            app.dirty = true;
        }
        WM_MOUSEMOVE => app.mouse_move(xy(l).0, xy(l).1),
        WM_KEYDOWN => app.key(w.0 as u16, l.0 >> 30 & 1 != 0),
        WM_KEYUP if w.0 as u16 == VK_SHIFT.0 => app.pull_crop(),
        WM_KEYUP if w.0 as u16 == VK_SPACE.0 => {
            app.hold = false;
            app.dirty = true;
        }
        // Die Leertaste kann in einem anderen Fenster losgelassen werden.
        WM_KILLFOCUS => {
            app.hold = false;
            app.field_done();
            app.dirty = true;
        }
        WM_CHAR => app.field_char(w.0 as u16),
        // Alt allein soll kein (unsichtbares) Fenstermenue oeffnen.
        WM_SYSCOMMAND if w.0 as u32 & 0xfff0 == SC_KEYMENU => {}
        WM_SETCURSOR if l.0 as u32 & 0xffff == HTCLIENT => {
            SetCursor(LoadCursorW(None, app.cursor()).ok());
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
        WM_LOADED => app.loaded(*Box::from_raw(l.0 as *mut std::result::Result<Loaded, String>)),
        WM_META => {
            app.meta = Some(*Box::from_raw(l.0 as *mut Meta));
            app.dirty = true;
        }
        WM_LOOK => {
            let (e, img) = *Box::from_raw(l.0 as *mut (Edits, Img));
            app.look_ready(e, img);
        }
        WM_GUESS => {
            app.guess = Some(*Box::from_raw(l.0 as *mut (Kind, u64)));
            app.guessing = false;
            app.dirty = true;
        }
        WM_SAVED => {
            let (e, goal, r) = *Box::from_raw(l.0 as *mut (Edits, Goal, std::result::Result<PathBuf, String>));
            app.done_saving(e, goal, r);
        }
        WM_CLOSE if app.saving => app.leave = true,
        WM_CLOSE if !matches!(app.fade, Some((_, true))) && app.unsaved() => {
            app.cancel();
            app.field = None;
            app.asking = true;
            app.dirty = true;
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }
        WM_CLOSE if app.first_present && animations() && !IsIconic(hwnd).as_bool() => {
            if !matches!(app.fade, Some((_, true))) {
                app.save_place();
                app.start_fade(true);
                SetTimer(Some(hwnd), QUIT, 300, None);
            }
        }
        WM_CLOSE | WM_DONE => {
            log(|| "Ende".into());
            app.save_place();
            let _ = ShowWindow(hwnd, SW_HIDE);
            ExitProcess(0);
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    LRESULT(0)
}

/// Liest das Bild: zuerst passend fuer den Bildschirm, dann in voller Groesse, zuletzt die Angaben zur Aufnahme.
fn load(hwnd: usize, file: PathBuf, screen: (u32, u32)) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let read = |d: &decode::Decoder, full: bool| {
            let r = d.load(&file, screen, full).map_err(|e| e.message());
            log(|| match &r {
                Ok(l) => format!("gelesen: {}x{} von {:?}, {:?}", l.img.w, l.img.h, l.full, l.source),
                Err(e) => format!("nicht gelesen: {e}"),
            });
            r
        };
        let first = decode::Decoder::new().map_err(|e| e.message()).and_then(|d| Ok((read(&d, false)?, d)));
        let (source, more) = match first {
            Ok((l, d)) => {
                let (s, more) = (l.source, !l.is_full());
                send(hwnd, WM_LOADED, Ok::<Loaded, String>(l));
                (s, more.then_some(d))
            }
            Err(e) => return send(hwnd, WM_LOADED, Err::<Loaded, String>(e)),
        };
        let path = long::exact(&file);
        let mut m = match source {
            Source::Jpg | Source::Png | Source::WebP => std::fs::read(&path).map(|d| meta::read(&d)).unwrap_or_default(),
            _ => Meta::default(),
        };
        if m.exif.is_none() {
            m.exif = dates::read(&path).and_then(dates::local).map(|t| {
                let s = format!("{:04}:{:02}:{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
                meta::dated(&s)
            });
        }
        // Vor der vollen Aufloesung: ab dann darf gespeichert werden.
        send(hwnd, WM_META, m);
        if let Some(d) = more {
            send(hwnd, WM_LOADED, read(&d, true));
        }
    });
}

/// Fensterlage, die Flick beim Oeffnen in FLICK_WINDOW mitgibt: x,y,breite,hoehe,zustand. Der Zustand ist normal, max
/// oder full, auch bei den letzten beiden gilt die Lage des normalen Fensters. Liefert auch, ob maximiert werden soll.
fn from_flick(t: &str) -> Option<(RECT, bool)> {
    let p: Vec<&str> = t.trim().split(',').map(str::trim).collect();
    let [x, y, w, h, state] = p[..] else { return None };
    let n = |t: &str| t.parse::<i32>().ok().filter(|v| v.abs() < 100_000);
    let (x, y, w, h) = (n(x)?, n(y)?, n(w)?, n(h)?);
    let max = match state {
        "normal" => false,
        "max" | "full" => true,
        _ => return None,
    };
    // Kleiner laesst sich der Editor auch von Hand nicht ziehen.
    (w > 0 && h > 0).then(|| (RECT { left: x, top: y, right: x + w.max(MIN_W), bottom: y + h.max(MIN_H) }, max))
}

fn run() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let Some(file) = std::env::args_os().nth(1).map(PathBuf::from).or_else(shell::pick_file) else { return Ok(()) };
        let file = long::written_out(std::path::absolute(&file).unwrap_or(file));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Aus Flick geoeffnet: dessen Lage. Sonst die zuletzt benutzte, sonst mittig auf dem Monitor mit der Maus.
        let get = |k| shell::get_setting(k, 0) as i32;
        let (x, y, w, h) = (get(w!("ImageX")), get(w!("ImageY")), get(w!("ImageW")), get(w!("ImageH")));
        let mut r = RECT { left: x, top: y, right: x.saturating_add(w), bottom: y.saturating_add(h) };
        let mut max = shell::get_setting(w!("ImageMaximized"), 0) != 0;
        let flick = std::env::var("FLICK_WINDOW").ok().and_then(|t| from_flick(&t));
        let (mut w, mut h) = (w, h);
        if let Some((f, m)) = flick.filter(|f| !MonitorFromRect(&f.0, MONITOR_DEFAULTTONULL).is_invalid()) {
            (r, max) = (f, m);
            (w, h) = (r.right - r.left, r.bottom - r.top);
        }
        let mut mon = MonitorFromRect(&r, MONITOR_DEFAULTTONULL);
        if w < 400 || h < 300 || mon.is_invalid() {
            mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let a = monitor(mon).rcWork;
            let (aw, ah) = (a.right - a.left, a.bottom - a.top);
            r = RECT { left: a.left + aw / 10, top: a.top + ah / 12, right: a.right - aw / 10, bottom: a.bottom - ah / 12 };
        }
        let m = monitor(mon).rcMonitor;
        let screen = ((m.right - m.left) as u32, (m.bottom - m.top) as u32);
        let (w, h) = (r.right - r.left, r.bottom - r.top);

        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("FlickImage"),
            hIcon: icon(inst, SM_CXICON),
            hIconSm: icon(inst, SM_CXSMICON),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_NOREDIRECTIONBITMAP, w!("FlickImage"), w!("Flick Image"),
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX, r.left, r.top, w, h, None, None, Some(inst), None,
        )?;
        // Ab hier wird dekodiert, parallel zur Fenster- und GPU-Initialisierung. Was vorher fertig ist, wartet in der
        // Nachrichtenschlange, die erst ab der Schleife unten gelesen wird.
        load(hwnd.0 as usize, file.clone(), screen);
        backdrop::init(hwnd);
        backdrop::round_corners(hwnd, true);

        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx as f32 / 96.0;
        let gfx = Gfx::new(hwnd, w as u32, h as u32, dpi)?;
        let back = BACKDROPS.get(shell::get_setting(w!("Background"), 0) as usize).unwrap_or(&BACKDROPS[0]).0;
        let mut acrylic = None;
        backdrop::apply(hwnd, if back == Backdrop::Layered { Backdrop::Transparent } else { back }, &mut acrylic);
        let now = Instant::now();
        let app = Box::leak(Box::new(App {
            hwnd,
            gfx,
            size: (w as f32, h as f32),
            dpi,
            file,
            doc: None,
            meta: None,
            failed: false,
            format: Format::Jpg,
            quality: [(w!("ImageQualityJpg"), 95), (w!("ImageQualityWebP"), 92)].map(|(k, v)| shell::get_setting(k, v).clamp(10, 100)),
            guess: None,
            guessing: false,
            guess_at: None,
            tab: Tab::Crop,
            anchor: (0.5, 0.5),
            field: None,
            picked: None,
            hold: false,
            zoom: 1.0,
            pan: (0.0, 0.0),
            drag: Drag::None,
            mouse: (-1, -1),
            tracking: false,
            wheel: 0,
            turned: None,
            pace: (0.0, Instant::now()),
            running: None,
            rest: (0.0, 0.0),
            title: Default::default(),
            working: false,
            due: None,
            toast: None,
            saving: false,
            wanted: None,
            leave: false,
            asking: false,
            armed: None,
            dirty: true,
            first_present: false,
            backdrop: back,
            acrylic,
            buttons: 0.0,
            buttons_at: now,
            fade: None,
            opacity: 1.0,
            restore: r,
            revived: 0,
        }));
        let app: *mut App = app;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);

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
            crash::alive();
            if let Err(e) = a.gfx.dev.GetDeviceRemovedReason() {
                a.revive(&e)?;
            }
            let mut wait = a.pump();
            let late = START.get().is_some_and(|s| s.elapsed() > WAIT);
            if !visible && a.doc.is_none() && !a.failed && !late {
                // Auf das Bild kurz warten, damit kein leeres Fenster aufblitzt.
                wait = Some(Duration::from_millis(5));
            } else {
                if a.dirty {
                    if !visible && animations() {
                        a.set_opacity(0.0);
                    }
                    if let Err(e) = a.render() {
                        if !a.first_present {
                            return Err(e);
                        }
                        a.revive(&e)?;
                    }
                    if a.dirty {
                        wait = Some(Duration::ZERO);
                    }
                }
                if !visible {
                    visible = true;
                    let _ = ShowWindow(hwnd, if max { SW_SHOWMAXIMIZED } else { SW_SHOW });
                    let _ = SetForegroundWindow(hwnd);
                    if back == Backdrop::Layered {
                        // Das Fenster muss einmal ohne die Ebene sichtbar gewesen sein (hier noch bei Deckkraft 0),
                        // sonst bleibt der Hintergrund dunkel.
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
    if let Err(e) = run() {
        log(|| format!("Abbruch: {e}"));
        crash::write(&e.to_string());
        let t = HSTRING::from(format!("{}\n{}", tr("Flick Image konnte nicht starten:"), e.message()));
        unsafe { MessageBoxW(None, &t, w!("Flick Image"), MB_ICONERROR) };
    }
}

#[cfg(test)]
mod start {
    use super::*;

    #[test]
    fn lage_aus_flick() {
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        assert_eq!(from_flick("-1800,40,1200,800,normal"), Some((r(-1800, 40, -600, 840), false)));
        assert_eq!(from_flick("10,20,1200,800,full"), Some((r(10, 20, 1210, 820), true)));
        assert_eq!(from_flick("10,20,1200,800,max").unwrap().1, true);
        assert_eq!(from_flick("0,0,300,200,normal").unwrap().0, r(0, 0, MIN_W, MIN_H));
        for t in ["", "1,2,3,4", "1,2,0,4,normal", "a,2,3,4,normal", "1,2,3,4,klein", "1,2,2147483647,4,normal"] {
            assert_eq!(from_flick(t), None, "{t}");
        }
    }
}
