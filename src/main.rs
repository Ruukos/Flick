#![windows_subsystem = "windows"]
//! Flick: Foto- und Video-Viewer. Mausrad blaettert, Mittelklick schliesst.
mod cache;
mod decode;
mod shell;
mod video;

use cache::{Cache, Slot};
use decode::{swapped, Picture};
use shell::Kind;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use video::Video;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

pub const WM_READY: u32 = WM_APP + 1;
pub const WM_MEDIA: u32 = WM_APP + 2;
const WM_LIST: u32 = WM_APP + 3;

/// Bei schnellem Scrollen startet die Wiedergabe erst nach kurzer Ruhe, das Standbild ist sofort da.
const SETTLE: Duration = Duration::from_millis(120);
const CURSOR_HIDE: Duration = Duration::from_millis(1200);

static START: OnceLock<Instant> = OnceLock::new();
static LOG: OnceLock<Option<std::sync::Mutex<std::fs::File>>> = OnceLock::new();

/// Zeitmessung, nur aktiv wenn die Umgebungsvariable FLICK_LOG einen Dateipfad enthaelt.
pub fn log(msg: impl FnOnce() -> String) {
    use std::io::Write;
    let f = LOG.get_or_init(|| {
        std::env::var_os("FLICK_LOG").and_then(|p| std::fs::File::create(p).ok()).map(std::sync::Mutex::new)
    });
    if let Some(f) = f {
        let t = START.get().map(|s| s.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0);
        let _ = writeln!(f.lock().unwrap(), "{t:9.1} ms  {}", msg());
    }
}

struct Gfx {
    #[allow(dead_code)] // haelt den Backbuffer fuer D2D am Leben
    target: ID2D1Bitmap1,
    ctx: ID3D11DeviceContext,
    d2d: ID2D1DeviceContext,
    swap: IDXGISwapChain1,
    brush: ID2D1SolidColorBrush,
    text: IDWriteTextFormat,
    dwrite: IDWriteFactory,
    /// Erst beim ersten Video angelegt, damit Fotos nicht darauf warten.
    mgr: Option<IMFDXGIDeviceManager>,
    dev: ID3D11Device,
}

/// Aktuell gezeichnetes Bild, bleibt stehen bis das naechste fertig ist.
struct Shown {
    path: PathBuf,
    pic: Arc<Picture>,
    bmp: ID2D1Bitmap1,
}

struct VideoSurface {
    tex: ID3D11Texture2D,
    bmp: ID2D1Bitmap1,
    w: u32,
    h: u32,
}

#[derive(PartialEq, Clone, Copy)]
enum Drag {
    None,
    Press(i32, i32),
    Pan(i32, i32),
    Seek,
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
    video: Option<Video>,
    vsurf: Option<VideoSurface>,
    gen: usize,
    open_video_at: Option<Instant>,
    last_nav: Option<Instant>,
    anim: (usize, Instant),
    zoom: f32,
    pan: (f32, f32),
    wheel: i32,
    drag: Drag,
    mouse: (i32, i32),
    mouse_at: Instant,
    cursor_hidden: bool,
    middle: bool,
    bar: bool,
    toast: Option<(String, Instant)>,
    volume: u32,
    muted: bool,
    repeat: bool,
    dirty: bool,
    first_present: bool,
    nav_logged: bool,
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
            log(|| "GPU bereit".into());

            let dxgi: IDXGIDevice1 = dev.cast()?;
            let fac: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let swap = fac.CreateSwapChainForHwnd(
                &dev,
                hwnd,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: w,
                    Height: h,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_NONE,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                    ..Default::default()
                },
                None,
                None,
            )?;
            let _ = dxgi.SetMaximumFrameLatency(1);
            let _ = fac.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

            let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let d2d = f.CreateDevice(&dxgi.cast::<IDXGIDevice>()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let target = d2d.CreateBitmapFromDxgiSurface(
                &swap.GetBuffer::<IDXGISurface>(0)?,
                Some(&D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                    ..Default::default()
                }),
            )?;
            d2d.SetTarget(&target);
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = d2d.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 1.0), None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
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

            Ok(Gfx { ctx, d2d, swap, target, brush, text, dwrite, mgr: None, dev })
        }
    }
}

impl App {
    // ---------- Navigation ----------

    fn navigate(&mut self, step: i32) {
        {
            let mut st = self.cache.st.lock().unwrap();
            let max = st.list.len() as i64 - 1;
            let new = (st.cur as i64 + step as i64).clamp(0, max.max(0)) as usize;
            if new == st.cur {
                return;
            }
            st.dir = step.signum();
            st.cur = new;
            st.want_full = None;
            self.path = st.list[new].path.clone();
            self.kind = st.list[new].kind;
        }
        self.cache.wake();
        self.enter();
    }

    /// Wechselt zum Eintrag in self.path.
    fn enter(&mut self) {
        let now = Instant::now();
        let fast = self.last_nav.is_some_and(|t| now - t < Duration::from_millis(250));
        self.last_nav = Some(now);
        self.nav_logged = false;
        self.video = None;
        self.vsurf = None;
        self.failed = false;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.drag = Drag::None;
        self.toast = None;
        self.gen += 1;
        self.open_video_at = (self.kind == Kind::Video).then_some(if fast { now + SETTLE } else { now });
        // Bildschirm waehrend eines Videos nicht abschalten.
        let awake = if self.kind == Kind::Video { ES_CONTINUOUS | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS };
        unsafe { SetThreadExecutionState(awake) };
        self.update_bar();
        self.pull();
    }

    /// Uebernimmt das fertige Bild aus dem Cache.
    fn pull(&mut self) {
        let slot = self.cache.st.lock().unwrap().slots.get(&self.path).cloned();
        match slot {
            Some(Slot::Ready(pic)) => {
                if self.shown.as_ref().is_some_and(|s| s.path == self.path && Arc::ptr_eq(&s.pic, &pic)) {
                    return;
                }
                // Eine schon einmal gezeigte Animation wieder beim ersten Bild beginnen.
                if let Some(f) = pic.frames.first() {
                    let px = f.pixels.as_ptr() as _;
                    unsafe { self.gfx.ctx.UpdateSubresource(&pic.tex, 0, None, px, pic.w * 4, 0) };
                }
                match bitmap_from(&self.gfx.d2d, &pic.tex, self.kind == Kind::Video) {
                    Ok(bmp) => {
                        self.shown = Some(Shown { path: self.path.clone(), pic, bmp });
                        self.anim = (0, Instant::now());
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

    fn video_manager(&mut self) -> Result<IMFDXGIDeviceManager> {
        if let Some(m) = &self.gfx.mgr {
            return Ok(m.clone());
        }
        decode::ensure_mf();
        let (mut token, mut mgr) = (0, None);
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut mgr)? };
        let mgr: IMFDXGIDeviceManager = mgr.ok_or(Error::from(E_FAIL))?;
        unsafe { mgr.ResetDevice(&self.gfx.dev, token)? };
        self.gfx.mgr = Some(mgr.clone());
        Ok(mgr)
    }

    fn start_video(&mut self) {
        self.open_video_at = None;
        let mgr = self.video_manager();
        match mgr.and_then(|mgr| Video::open(
            &mgr, self.hwnd, &self.path, self.gen, self.volume as f64 / 100.0, self.muted, self.repeat,
        )) {
            Ok(v) => self.video = Some(v),
            Err(e) => {
                log(|| format!("Media Engine: {e}"));
                self.video_failed();
            }
        }
    }

    fn video_failed(&mut self) {
        self.video = None;
        self.vsurf = None;
        self.failed = true;
        if self.shown.as_ref().is_some_and(|s| s.path != self.path) {
            self.shown = None;
        }
        self.dirty = true;
    }

    fn media_event(&mut self, gen: usize, ev: i32, p2: u32) {
        if gen != self.gen {
            return;
        }
        if ev == MF_MEDIA_ENGINE_EVENT_ERROR.0 {
            log(|| format!("Video-Fehler {p2:#x}"));
            return self.video_failed();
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
            log(|| format!("Video bereit {:?}", v.size));
        } else if ev == MF_MEDIA_ENGINE_EVENT_FORMATCHANGE.0 {
            v.size = v.native_size();
            self.vsurf = None;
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

    /// Fotos werden nie ueber 100 % vergroessert, Videos fuellen den Bildschirm.
    fn fit(&self, w: f32, h: f32, video: bool) -> f32 {
        let s = (self.size.0 / w).min(self.size.1 / h);
        if video { s } else { s.min(1.0) }
    }

    fn zoom_at(&mut self, factor: f32, x: f32, y: f32) {
        let Some((w, h, _, video)) = self.content() else { return };
        let fit = self.fit(w, h, video);
        let new = (self.zoom * factor).clamp(1.0, (8.0 / fit).max(1.0));
        let k = new / self.zoom;
        let (cx, cy) = (x - self.size.0 / 2.0, y - self.size.1 / 2.0);
        self.pan = (cx - (cx - self.pan.0) * k, cy - (cy - self.pan.1) * k);
        self.zoom = new;
        self.clamp_pan();
        if new > 1.0 && self.kind == Kind::Image {
            self.cache.st.lock().unwrap().want_full = Some(self.path.clone());
            self.cache.wake();
        }
        self.dirty = true;
    }

    fn clamp_pan(&mut self) {
        let Some((w, h, _, video)) = self.content() else { return };
        let s = self.fit(w, h, video) * self.zoom;
        let mx = ((w * s - self.size.0) / 2.0).max(0.0);
        let my = ((h * s - self.size.1) / 2.0).max(0.0);
        self.pan = (self.pan.0.clamp(-mx, mx), self.pan.1.clamp(-my, my));
    }

    // ---------- Zeichnen ----------

    fn update_video(&mut self) {
        let Some(v) = &self.video else { return };
        if !v.ready || !v.tick() {
            return;
        }
        // Zielgroesse: nur so viele Pixel, wie wirklich zu sehen sind.
        let (nw, nh) = v.size;
        let s = if self.zoom > 1.0 { 1.0 } else { (self.size.0.max(self.size.1) / nw.max(nh) as f32).min(1.0) };
        let (w, h) = (((nw as f32 * s) as u32).max(2), ((nh as f32 * s) as u32).max(2));
        if self.vsurf.as_ref().is_none_or(|x| (x.w, x.h) != (w, h)) {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                ..Default::default()
            };
            let mut t = None;
            let made = unsafe { self.gfx.dev.CreateTexture2D(&desc, None, Some(&mut t)) };
            let surf = made.ok().and(t).and_then(|tex| {
                bitmap_from(&self.gfx.d2d, &tex, true).ok().map(|bmp| VideoSurface { tex, bmp, w, h })
            });
            let Some(surf) = surf else { return };
            // Erst uebernehmen, wenn wirklich ein Bild darin liegt, sonst blitzt es schwarz.
            let r = v.transfer(&surf.tex, w, h);
            log(|| format!("erstes Videobild {w}x{h}: {r:?}"));
            if r.is_ok() {
                self.vsurf = Some(surf);
                self.dirty = true;
            }
        } else if let Some(x) = &self.vsurf {
            if v.transfer(&x.tex, w, h).is_ok() {
                self.dirty = true;
            }
        }
    }

    fn update_anim(&mut self) {
        let Some(s) = &self.shown else { return };
        let n = s.pic.frames.len();
        if n < 2 || self.anim.1.elapsed() < Duration::from_millis(s.pic.frames[self.anim.0].delay_ms as u64) {
            return;
        }
        if self.anim.0 + 1 == n && !self.repeat {
            return;
        }
        let i = (self.anim.0 + 1) % n;
        self.anim = (i, Instant::now());
        unsafe {
            self.gfx.ctx.UpdateSubresource(&s.pic.tex, 0, None, s.pic.frames[i].pixels.as_ptr() as _, s.pic.w * 4, 0);
        }
        self.dirty = true;
    }

    fn render(&mut self) -> Result<()> {
        self.dirty = false;
        let d = self.gfx.d2d.clone();
        unsafe {
            d.BeginDraw();
            d.SetTransform(&Matrix3x2::identity());
            d.Clear(Some(&rgba(0.0, 0.0, 0.0, 1.0)));
            let bmp = match (&self.vsurf, &self.shown) {
                (Some(v), _) => Some((v.bmp.clone(), v.w as f32, v.h as f32)),
                (None, Some(s)) => Some((s.bmp.clone(), s.pic.w as f32, s.pic.h as f32)),
                _ => None,
            };
            if let (Some((bmp, bw, bh)), Some((w, h, orient, video))) = (bmp, self.content()) {
                let s = self.fit(w, h, video) * self.zoom;
                let (dw, dh) = ((w * s).round(), (h * s).round());
                // Auf ganze Pixel legen, damit 1:1 dekodierte Bilder scharf bleiben.
                let x = ((self.size.0 - dw) / 2.0 + self.pan.0).round() + dw / 2.0;
                let y = ((self.size.1 - dh) / 2.0 + self.pan.1).round() + dh / 2.0;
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
                d.SetTransform(&Matrix3x2 {
                    m11: m11 * sx,
                    m12: m12 * sx,
                    m21: m21 * sy,
                    m22: m22 * sy,
                    m31: x,
                    m32: y,
                });
                let exact = (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3;
                let mode = if exact || sx >= 3.0 {
                    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
                } else if self.vsurf.is_some() {
                    D2D1_INTERPOLATION_MODE_LINEAR
                } else {
                    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
                };
                let r = D2D_RECT_F { left: -bw / 2.0, top: -bh / 2.0, right: bw / 2.0, bottom: bh / 2.0 };
                d.DrawBitmap(&bmp, Some(&r), 1.0, mode, None, None);
                d.SetTransform(&Matrix3x2::identity());
            }
            if self.failed {
                let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let hint = if self.kind == Kind::Video {
                    "Windows hat für dieses Video keinen passenden Decoder."
                } else {
                    "Windows kann dieses Bild nicht lesen."
                };
                self.label(&d, &format!("{name}\n{hint}"), self.size.1 / 2.0)?;
            } else if let Some((t, _)) = &self.toast {
                self.label(&d, t, self.size.1 - 70.0 * self.dpi)?;
            }
            if self.bar {
                self.draw_bar(&d);
            }
            d.EndDraw(None, None)?;
            self.gfx.swap.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        if !self.first_present {
            self.first_present = true;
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
        let f = (v.engine.GetCurrentTime() / dur).clamp(0.0, 1.0) as f32;
        let h = 5.0 * self.dpi;
        let (w, y) = self.size;
        let b = &self.gfx.brush;
        b.SetColor(&rgba(0.5, 0.5, 0.5, 0.5));
        d.FillRectangle(&D2D_RECT_F { left: 0.0, top: y - h, right: w, bottom: y }, b);
        b.SetColor(&rgba(1.0, 1.0, 1.0, 0.95));
        d.FillRectangle(&D2D_RECT_F { left: 0.0, top: y - h, right: w * f, bottom: y }, b);
    }

    // ---------- Bedienung ----------

    fn toast(&mut self, t: String) {
        self.toast = Some((t, Instant::now()));
        self.dirty = true;
    }

    fn change_volume(&mut self, step: i32) {
        self.volume = (self.volume as i32 + step).clamp(0, 100) as u32;
        self.muted = false;
        self.apply_audio();
        self.toast(format!("Lautstärke {} %", self.volume));
    }

    fn apply_audio(&self) {
        if let Some(v) = &self.video {
            unsafe {
                let _ = v.engine.SetVolume(self.volume as f64 / 100.0);
                let _ = v.engine.SetMuted(self.muted);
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
            unsafe {
                let _ = v.engine.SetCurrentTime(d * (x as f64 / self.size.0 as f64).clamp(0.0, 1.0));
            }
            self.dirty = true;
        }
    }

    fn update_bar(&mut self) {
        let near = self.mouse.1 as f32 > self.size.1 - 60.0 * self.dpi && !self.cursor_hidden;
        let on = self.kind == Kind::Video && (near || self.drag == Drag::Seek);
        if on != self.bar {
            self.bar = on;
            self.dirty = true;
        }
    }

    fn wheel(&mut self, delta: i32, keys: u32, x: i32, y: i32) {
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
        if keys & 0x0008 != 0 {
            self.zoom_at(1.25f32.powi(n), x as f32, y as f32);
        } else if keys & 0x0004 != 0 {
            self.change_volume(n * 5);
        } else {
            self.navigate(-n);
        }
    }

    fn key(&mut self, vk: u16) {
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => close(self.hwnd),
            VK_RIGHT | VK_NEXT => self.navigate(1),
            VK_LEFT | VK_PRIOR => self.navigate(-1),
            VK_HOME => self.navigate(-1_000_000_000),
            VK_END => self.navigate(1_000_000_000),
            VK_UP => self.change_volume(5),
            VK_DOWN => self.change_volume(-5),
            VK_SPACE => self.toggle_pause(),
            VK_M => {
                self.muted = !self.muted;
                self.apply_audio();
                self.toast(if self.muted { "Ton aus".into() } else { "Ton an".into() });
            }
            VK_R => {
                self.repeat = !self.repeat;
                if let Some(v) = &self.video {
                    unsafe {
                        let _ = v.engine.SetLoop(self.repeat);
                    }
                }
                self.toast(if self.repeat { "Wiederholung an".into() } else { "Wiederholung aus".into() });
            }
            _ => {}
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        if (x, y) == self.mouse {
            return;
        }
        self.mouse = (x, y);
        self.mouse_at = Instant::now();
        if self.cursor_hidden {
            self.cursor_hidden = false;
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
        }
        match self.drag {
            Drag::Press(px, py) if self.zoom > 1.0 && ((x - px).abs() > 3 || (y - py).abs() > 3) => {
                self.drag = Drag::Pan(px, py);
                self.mouse_move_pan(x, y);
            }
            Drag::Pan(..) => self.mouse_move_pan(x, y),
            Drag::Seek => self.seek_to(x),
            _ => {}
        }
        self.update_bar();
    }

    fn mouse_move_pan(&mut self, x: i32, y: i32) {
        if let Drag::Pan(px, py) = self.drag {
            self.pan = (self.pan.0 + (x - px) as f32, self.pan.1 + (y - py) as f32);
            self.drag = Drag::Pan(x, y);
            self.clamp_pan();
            self.dirty = true;
        }
    }

    fn left_down(&mut self, x: i32, y: i32, double: bool) {
        unsafe { SetCapture(self.hwnd) };
        if self.kind == Kind::Video && y as f32 > self.size.1 - 24.0 * self.dpi {
            self.drag = Drag::Seek;
            self.seek_to(x);
        } else if double && self.kind == Kind::Image {
            // Doppelklick: Originalgroesse und zurueck.
            if self.zoom > 1.0 {
                self.zoom = 1.0;
                self.pan = (0.0, 0.0);
                self.dirty = true;
            } else if let Some((w, h, _, v)) = self.content() {
                self.zoom_at(1.0 / self.fit(w, h, v), x as f32, y as f32);
            }
        } else {
            self.drag = Drag::Press(x, y);
        }
    }

    fn left_up(&mut self) {
        let was = std::mem::replace(&mut self.drag, Drag::None);
        unsafe {
            let _ = ReleaseCapture();
        }
        if matches!(was, Drag::Press(..)) && self.kind == Kind::Video {
            self.toggle_pause();
        }
        self.update_bar();
    }

    /// Erledigt Zeitgesteuertes und liefert, wann es weitergeht.
    fn pump(&mut self) -> Option<Duration> {
        let now = Instant::now();
        let mut wait: Option<Duration> = None;
        let mut need = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));

        if let Some(t) = self.open_video_at {
            if now >= t {
                self.start_video();
            } else {
                need(t - now);
            }
        }
        self.update_video();
        self.update_anim();
        if let Some(v) = &self.video {
            let paused = unsafe { v.engine.IsPaused().as_bool() } && self.vsurf.is_some();
            need(Duration::from_millis(if paused { 15 } else { 3 }));
            if self.bar && !paused {
                self.dirty = true;
            }
        }
        if let Some(s) = self.shown.as_ref().filter(|s| s.pic.frames.len() > 1) {
            let d = Duration::from_millis(s.pic.frames[self.anim.0].delay_ms as u64);
            if self.repeat || self.anim.0 + 1 < s.pic.frames.len() {
                need(d.saturating_sub(self.anim.1.elapsed()).max(Duration::from_millis(1)));
            }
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
        if !self.cursor_hidden && self.drag == Drag::None {
            let left = CURSOR_HIDE.saturating_sub(self.mouse_at.elapsed());
            if left.is_zero() {
                self.cursor_hidden = true;
                unsafe { SetCursor(None) };
                self.update_bar();
            } else {
                need(left);
            }
        }
        wait
    }
}

fn close(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

fn xy(l: LPARAM) -> (i32, i32) {
    (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let app = &mut *p;
    match msg {
        WM_MOUSEWHEEL => {
            let (x, y) = xy(l);
            let mut pt = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut pt);
            app.wheel((w.0 >> 16) as i16 as i32, w.0 as u32 & 0xffff, pt.x, pt.y);
        }
        // Erst beim Loslassen schliessen, sonst landet der Klick im Fenster darunter.
        WM_MBUTTONDOWN => {
            app.middle = true;
            SetCapture(hwnd);
        }
        WM_MBUTTONUP => {
            if app.middle {
                close(hwnd);
            }
        }
        WM_LBUTTONDOWN => app.left_down(xy(l).0, xy(l).1, false),
        WM_LBUTTONDBLCLK => app.left_down(xy(l).0, xy(l).1, true),
        WM_LBUTTONUP => app.left_up(),
        WM_MOUSEMOVE => app.mouse_move(xy(l).0, xy(l).1),
        WM_KEYDOWN => app.key(w.0 as u16),
        WM_SETCURSOR => {
            SetCursor(if app.cursor_hidden { None } else { LoadCursorW(None, IDC_ARROW).ok() });
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            app.dirty = true;
        }
        WM_READY => app.pull(),
        WM_MEDIA => app.media_event(w.0, l.0 as i32, (l.0 >> 32) as u32),
        WM_LIST => {
            let list = Box::from_raw(l.0 as *mut Vec<shell::Item>);
            let mut st = app.cache.st.lock().unwrap();
            // Seit dem Anfordern kann schon gescrollt worden sein: an der aktuellen Datei ausrichten.
            if let Some(i) = list.iter().position(|i| i.path == app.path) {
                st.list = *list;
                st.cur = i;
                log(|| format!("Liste: {} Dateien, Position {}", st.list.len(), i + 1));
            }
            drop(st);
            app.cache.wake();
        }
        WM_CLOSE => {
            // Sofort verschwinden, danach aufraeumen.
            let _ = ShowWindow(hwnd, SW_HIDE);
            app.video = None;
            shell::set_setting(w!("Volume"), app.volume);
            shell::set_setting(w!("Muted"), app.muted as u32);
            shell::set_setting(w!("Repeat"), app.repeat as u32);
            ExitProcess(0);
        }
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    LRESULT(0)
}

fn post_list(hwnd: usize, v: Vec<shell::Item>) {
    let p = Box::into_raw(Box::new(v));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as _)), WM_LIST, WPARAM(0), LPARAM(p as isize)).is_err() {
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
            Some("--register") => return Ok(shell::register()),
            Some("--unregister") => return Ok(shell::unregister()),
            _ => {}
        }
        let Some(path) = arg.map(PathBuf::from).or_else(shell::pick_file) else { return Ok(()) };
        let path = std::path::absolute(&path).unwrap_or(path);
        let first = if path.is_dir() { shell::folder_items(&path).into_iter().next() } else { shell::item(path) };
        let Some(first) = first else {
            MessageBoxW(None, w!("Keine unterst\u{fc}tzten Fotos oder Videos gefunden."), w!("Flick"), MB_ICONINFORMATION);
            return Ok(());
        };

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let (w, h) = (r.right - r.left, r.bottom - r.top);

        // Ab hier wird dekodiert, parallel zur Fenster- und GPU-Initialisierung.
        let cache = Cache::start(first.clone(), (w as u32, h as u32));

        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("FlickViewer"),
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let title = HSTRING::from("Flick");
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW, w!("FlickViewer"), &title, WS_POPUP, r.left, r.top, w, h, None, None, Some(inst), None,
        )?;
        let _ = cache.hwnd.set(hwnd.0 as usize);
        let hw = hwnd.0 as usize;
        let file = first.path.clone();
        std::thread::spawn(move || {
            if let Some(d) = file.parent() {
                post_list(hw, shell::folder_items(d));
            }
            if let Some(v) = shell::explorer_items(origin, &file) {
                log(|| "Reihenfolge aus dem Explorer uebernommen".into());
                post_list(hw, v);
            }
        });

        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let dpi = dx as f32 / 96.0;
        let gfx = Gfx::new(cache, hwnd, w as u32, h as u32, dpi)?;
        let now = Instant::now();
        let app = Box::leak(Box::new(App {
            hwnd,
            cache,
            gfx,
            size: (w as f32, h as f32),
            dpi,
            path: first.path,
            kind: first.kind,
            shown: None,
            failed: false,
            video: None,
            vsurf: None,
            gen: 0,
            open_video_at: None,
            last_nav: None,
            anim: (0, now),
            zoom: 1.0,
            pan: (0.0, 0.0),
            wheel: 0,
            drag: Drag::None,
            mouse: (pt.x - r.left, pt.y - r.top),
            mouse_at: now,
            cursor_hidden: true,
            middle: false,
            bar: false,
            toast: None,
            volume: shell::get_setting(w!("Volume"), 100).min(100),
            muted: shell::get_setting(w!("Muted"), 0) != 0,
            repeat: shell::get_setting(w!("Repeat"), 1) != 0,
            dirty: true,
            first_present: false,
            nav_logged: true,
        }));
        let app: *mut App = app;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        (*app).enter();
        (*app).last_nav = None;

        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))?;
        let mut visible = false;
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Auf das erste Bild kurz warten, damit kein leeres schwarzes Fenster aufblitzt.
            let a = &mut *app;
            let mut wait = a.pump();
            let have = a.shown.is_some() || a.vsurf.is_some() || a.failed;
            let late = START.get().is_some_and(|s| s.elapsed() > Duration::from_millis(400));
            if !visible && !have && !late {
                wait = Some(Duration::from_millis(5));
            } else {
                if a.dirty {
                    a.render()?;
                }
                if !visible {
                    visible = true;
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                    a.dirty = true;
                    continue;
                }
            }
            if let Some(d) = wait {
                let due = -((d.as_micros() as i64 * 10).max(1));
                let _ = SetWaitableTimer(timer, &due, 0, None, None, false);
            }
            let handles = [timer];
            let hs: &[HANDLE] = if wait.is_some() { &handles } else { &[] };
            MsgWaitForMultipleObjectsEx(Some(hs), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

fn main() {
    let _ = START.set(Instant::now());
    std::panic::set_hook(Box::new(|i| log(|| format!("PANIC {i}"))));
    if let Err(e) = run() {
        log(|| format!("Abbruch: {e}"));
        let t = HSTRING::from(format!("Flick konnte nicht starten:\n{}", e.message()));
        unsafe { MessageBoxW(None, &t, w!("Flick"), MB_ICONERROR) };
    }
}
