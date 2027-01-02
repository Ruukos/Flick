//! Videowiedergabe mit der in Windows eingebauten, hardwarebeschleunigten Media Engine.
use crate::decode::{ensure_mf, wide};
use crate::lang::tr;
use crate::long;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[implement(IMFMediaEngineNotify)]
struct Notify {
    hwnd: usize,
    gen: usize,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, p1: usize, p2: u32) -> Result<()> {
        unsafe {
            let l = LPARAM(((p2 as isize) << 32) | ((p1 & 0xff) << 16) as isize | event as isize);
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), crate::WM_MEDIA, WPARAM(self.gen), l);
        }
        Ok(())
    }
}

static CLOSING: AtomicUsize = AtomicUsize::new(0);

/// Wird gerade noch ein altes Video beendet?
pub fn closing() -> bool {
    CLOSING.load(Ordering::SeqCst) > 0
}

pub struct Video {
    pub engine: IMFMediaEngine,
    /// Erstes Bild liegt vor, ab jetzt darf uebertragen werden.
    pub ready: bool,
    pub size: (u32, u32),
    /// Kennzahl fuer die gemerkte Stelle.
    pub key: Option<u64>,
    /// Hier soll es weitergehen. None, sobald das erste Bild von dort zu sehen ist.
    pub resume: Option<f64>,
}

struct SendEngine(IMFMediaEngine);
unsafe impl Send for SendEngine {}

/// Alles fuer das erste Video, angelegt neben Fenster und Oberflaeche statt danach.
pub struct Early {
    pub gpu: Gpu,
    pub video: Result<Video>,
}
unsafe impl Send for Early {}

impl Early {
    /// `hwnd` wartet, bis es das Fenster gibt.
    pub fn start(path: std::path::PathBuf, gen: usize, vol: f64, muted: bool, repeat: bool, hwnd: impl FnOnce() -> usize + Send + 'static) -> std::thread::JoinHandle<Result<Early>> {
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            ensure_mf();
            crate::log(|| "Media Foundation bereit".into());
            let gpu = Gpu::early()?;
            let video = Video::open(&gpu.mgr, HWND(hwnd() as _), &path, gen, vol, muted, repeat, false);
            crate::log(|| format!("Video vorab geoeffnet, Fehler: {:?}", video.as_ref().err()));
            Ok(Early { gpu, video })
        })
    }
}

impl Video {
    pub fn open(mgr: &IMFDXGIDeviceManager, hwnd: HWND, path: &Path, gen: usize, vol: f64, muted: bool, repeat: bool, stream: bool) -> Result<Self> {
        ensure_mf();
        unsafe {
            let mut a = None;
            MFCreateAttributes(&mut a, 3)?;
            let a: IMFAttributes = a.ok_or(Error::from(E_FAIL))?;
            let cb: IMFMediaEngineNotify = Notify { hwnd: hwnd.0 as usize, gen }.into();
            a.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &cb)?;
            a.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, mgr)?;
            a.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            let f: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_ALL)?;
            let engine = f.CreateInstance(0, &a)?;
            let v = Video { engine, ready: false, size: (0, 0), key: None, resume: None };
            v.engine.SetVolume(vol)?;
            v.engine.SetMuted(muted)?;
            v.engine.SetLoop(repeat)?;
            v.engine.SetAutoPlay(true)?;
            if stream || long::is_long(path) {
                // Windows bekommt nur die Endung zu sehen, mit Laenge und Sonderzeichen des Pfads hat es so nichts zu tun.
                let (s, name) = long::bytes(path)?;
                v.engine.cast::<IMFMediaEngineEx>()?.SetSourceFromByteStream(&s, &name)?;
            } else {
                let w = wide(path);
                v.engine.SetSource(&BSTR::from_wide(&w[..w.len() - 1]))?;
            }
            Ok(v)
        }
    }

    /// Liegt ein neues Bild zum Anzeigen bereit?
    pub fn tick(&self) -> bool {
        // Direkter Aufruf, weil S_FALSE ("kein neues Bild") sonst nicht von S_OK zu unterscheiden ist.
        let mut pts = 0i64;
        unsafe {
            (Interface::vtable(&self.engine).OnVideoStreamTick)(Interface::as_raw(&self.engine), &mut pts) == S_OK
        }
    }

    fn transfer(&self, tex: &ID3D11Texture2D, w: u32, h: u32) -> Result<()> {
        let r = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let black = MFARGB { rgbAlpha: 255, ..Default::default() };
        unsafe { self.engine.TransferVideoFrame(tex, None, &r, Some(&black)) }
    }

    pub fn native_size(&self) -> (u32, u32) {
        let (mut w, mut h) = (0, 0);
        unsafe {
            let _ = self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h));
        }
        (w, h)
    }

    /// Seitenverhaeltnis fuer nicht quadratische Pixel.
    pub fn aspect(&self) -> (u32, u32) {
        let (mut w, mut h) = (0, 0);
        unsafe {
            let _ = self.engine.GetVideoAspectRatio(Some(&mut w), Some(&mut h));
        }
        (w, h)
    }

    pub fn duration(&self) -> f64 {
        let d = unsafe { self.engine.GetDuration() };
        if d.is_finite() { d } else { 0.0 }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        // Jeder dieser Aufrufe kann blockieren, besonders kurz nach dem Spulen. Deshalb keiner davon hier.
        let e = SendEngine(self.engine.clone());
        CLOSING.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || unsafe {
            let e = e;
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = e.0.SetMuted(true);
            let _ = e.0.Pause();
            // Nicht mitten im Sprung abbrechen.
            let t = std::time::Instant::now();
            while e.0.IsSeeking().as_bool() && t.elapsed().as_millis() < 500 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let _ = e.0.Shutdown();
            drop(e);
            crate::log(|| format!("Video beendet in {:?}", t.elapsed()));
            CLOSING.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Grafikverbindung nur fuer Videos.
///
/// Media Foundation arbeitet mit eigenen Threads, auch noch beim Beenden eines Videos. Auf demselben Geraet kaeme es
/// dabei Direct2D in die Quere, das von diesen Threads nichts weiss. Getrennt teilen sich beide nur eine Textur.
pub struct Gpu {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    own: bool,
    pub mgr: IMFDXGIDeviceManager,
}
// Beide Geraete sind gegen gleichzeitige Zugriffe geschuetzt, der Manager ist dafuer gemacht.
unsafe impl Send for Gpu {}

impl Gpu {
    /// Ohne auf das Geraet der Oberflaeche zu warten. Vor der Benutzung muss `fits` zustimmen.
    fn early() -> Result<Gpu> {
        let (dev, ctx) = device(None)?;
        let g = Gpu::with(dev, ctx, true)?;
        crate::log(|| "Video-Geraet vorab bereit".into());
        Ok(g)
    }

    /// Kann die Oberflaeche Bilder dieses Geraets benutzen?
    pub fn fits(&self, main: &ID3D11Device) -> bool {
        shares(&self.dev, &self.ctx, main).is_ok()
    }

    pub fn new(main: &ID3D11Device) -> Result<Gpu> {
        let t = std::time::Instant::now();
        let (dev, ctx, own) = match separate(main) {
            Ok((dev, ctx)) => (dev, ctx, true),
            Err(e) => {
                crate::log(|| format!("Video ohne eigenes Geraet: {e}"));
                (main.clone(), unsafe { main.GetImmediateContext()? }, false)
            }
        };
        let g = Gpu::with(dev, ctx, own)?;
        crate::log(|| format!("Video-Geraet bereit in {:?}, eigenes: {own}", t.elapsed()));
        Ok(g)
    }

    fn with(dev: ID3D11Device, ctx: ID3D11DeviceContext, own: bool) -> Result<Gpu> {
        ensure_mf();
        let (mut token, mut mgr) = (0, None);
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut mgr)? };
        let mgr: IMFDXGIDeviceManager = mgr.ok_or(Error::from(E_FAIL))?;
        unsafe { mgr.ResetDevice(&dev, token)? };
        Ok(Gpu { dev, ctx, own, mgr })
    }

    /// Grund, falls das eigene Geraet nicht mehr zu gebrauchen ist.
    pub fn lost(&self) -> Option<Error> {
        unsafe { self.dev.GetDeviceRemovedReason() }.err().filter(|_| self.own)
    }

    pub fn surface(&self, main: &ID3D11Device, w: u32, h: u32) -> Result<Surface> {
        if self.own {
            return Surface::shared(&self.dev, &self.ctx, main, w, h);
        }
        let tex = texture(main, w, h, 0)?;
        Ok(Surface { video: tex.clone(), tex, locks: None, ctx: self.ctx.clone(), w, h })
    }
}

fn separate(main: &ID3D11Device) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (dev, ctx) = device(Some(unsafe { &main.cast::<IDXGIDevice>()?.GetAdapter()? }))?;
    shares(&dev, &ctx, main)?;
    Ok((dev, ctx))
}

/// Ohne Angabe die Grafikkarte, die auch die Oberflaeche zuerst versucht.
fn device(gpu: Option<&IDXGIAdapter>) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    unsafe {
        let (mut dev, mut ctx) = (None, None);
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let kind = if gpu.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
        D3D11CreateDevice(gpu, kind, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
        let (dev, ctx) = (dev.ok_or(Error::from(E_FAIL))?, ctx.ok_or(Error::from(E_FAIL))?);
        let _ = ctx.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        Ok((dev, ctx))
    }
}

/// Nur benutzen, wenn das Teilen hier wirklich klappt.
fn shares(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, main: &ID3D11Device) -> Result<()> {
    let s = Surface::shared(dev, ctx, main, 16, 16)?;
    for l in s.locks.iter().flat_map(|l| [&l.0, &l.1]) {
        drop(Lock::get(l).ok_or(Error::from(E_FAIL))?);
    }
    Ok(())
}

fn texture(dev: &ID3D11Device, w: u32, h: u32, misc: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
        MiscFlags: misc,
        ..Default::default()
    };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.ok_or(Error::from(E_FAIL))
}

/// Textur, in die das Video schreibt und aus der die Oberflaeche liest.
pub struct Surface {
    video: ID3D11Texture2D,
    /// Dieselbe Textur aus Sicht der Oberflaeche.
    pub tex: ID3D11Texture2D,
    /// Zugriff fuer Video und Oberflaeche, immer nur einer zugleich.
    locks: Option<(IDXGIKeyedMutex, IDXGIKeyedMutex)>,
    ctx: ID3D11DeviceContext,
    pub w: u32,
    pub h: u32,
}

impl Surface {
    fn shared(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, main: &ID3D11Device, w: u32, h: u32) -> Result<Surface> {
        let video = texture(dev, w, h, D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0 as u32)?;
        unsafe {
            let handle = video.cast::<IDXGIResource>()?.GetSharedHandle()?;
            let mut t: Option<ID3D11Texture2D> = None;
            main.OpenSharedResource(handle, &mut t)?;
            let tex = t.ok_or(Error::from(E_FAIL))?;
            let locks = Some((video.cast()?, tex.cast()?));
            Ok(Surface { video, tex, locks, ctx: ctx.clone(), w, h })
        }
    }

    /// Holt das aktuelle Videobild.
    pub fn update(&self, v: &Video) -> Result<()> {
        let lock = match &self.locks {
            Some(l) => Some(Lock::get(&l.0).ok_or(Error::from(E_FAIL))?),
            None => None,
        };
        let r = v.transfer(&self.video, self.w, self.h);
        if lock.is_some() {
            drop(lock);
            unsafe { self.ctx.Flush() };
        }
        r
    }

    /// Waehrend des Zeichnens halten, bis Direct2D alles abgeschickt hat.
    pub fn lock(&self) -> Option<Lock> {
        Lock::get(&self.locks.as_ref()?.1)
    }
}

pub struct Lock(IDXGIKeyedMutex);

impl Lock {
    fn get(m: &IDXGIKeyedMutex) -> Option<Lock> {
        // Direkter Aufruf, weil ein Zeitablauf sonst wie ein Erfolg aussieht.
        let r = unsafe { (Interface::vtable(m).AcquireSync)(Interface::as_raw(m), 0, 100) };
        if r != S_OK {
            crate::log(|| format!("Videotextur gesperrt: {r:?}"));
        }
        (r == S_OK).then(|| Lock(m.clone()))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseSync(0);
        }
    }
}

/// Warum Windows ein Video nicht abspielt, soweit es sich herausfinden laesst.
pub fn diagnose(path: &Path, code: u32) -> Option<String> {
    match std::fs::File::open(path).and_then(|f| f.metadata()) {
        Err(e) => return Some(format!("{} {e}", tr("Die Datei lässt sich nicht öffnen:"))),
        Ok(m) if m.len() == 0 => return Some(tr("Die Datei ist leer.").into()),
        _ => {}
    }
    if blocked(code) {
        return Some(format!("{} {}", tr("Die Datei lässt sich nicht öffnen:"), HRESULT(code as i32).message()));
    }
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match crate::tracks::video_codec(path) {
        Ok(Some(c)) => Some(codec_hint(&c)),
        Ok(None) => Some(tr("Die Datei enthält kein Video.").into()),
        // Nur diese Formate kennt Flick selbst gut genug fuer so ein Urteil.
        Err(_) if ["mp4", "m4v", "mov", "3gp", "3g2", "mkv", "webm"].contains(&ext.as_str()) => {
            Some(tr("Die Datei ist beschädigt oder noch nicht vollständig.").into())
        }
        Err(_) => None,
    }
}

/// Windows kam gar nicht erst an die Datei, mit ihrem Format hat der Fehler also nichts zu tun.
fn blocked(code: u32) -> bool {
    // Datei oder Pfad nicht gefunden, kein Zugriff, in Benutzung, gesperrt, Netzwerkpfad, ungueltiger oder zu langer Name
    code >> 16 == 0x8007 && [2, 3, 5, 32, 33, 53, 67, 123, 161, 206].contains(&(code & 0xFFFF))
}

fn codec_hint(codec: &str) -> String {
    let (name, store) = match codec {
        "hevc" => ("HEVC (H.265)", "HEVC Video Extensions"),
        "av1" => ("AV1", "AV1 Video Extension"),
        "vp9" => ("VP9", "VP9 Video Extensions"),
        "vp8" => ("VP8", "VP9 Video Extensions"),
        "mpeg2video" => ("MPEG-2", "MPEG-2 Video Extension"),
        "h264" => ("H.264", ""),
        c => (c, ""),
    };
    let t = tr("Das Videoformat ist {}.").replace("{}", name);
    if store.is_empty() {
        return t;
    }
    format!("{t}\n{}", tr("Dafür fehlt meistens „{}“ aus dem Microsoft Store.").replace("{}", store))
}
