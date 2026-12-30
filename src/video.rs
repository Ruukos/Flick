//! Videowiedergabe mit der in Windows eingebauten, hardwarebeschleunigten Media Engine.
use crate::decode::{ensure_mf, wide};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[implement(IMFMediaEngineNotify)]
struct Notify {
    hwnd: usize,
    gen: usize,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _p1: usize, p2: u32) -> Result<()> {
        unsafe {
            let l = LPARAM(((p2 as isize) << 32) | event as isize);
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
}

struct SendEngine(IMFMediaEngine);
unsafe impl Send for SendEngine {}

impl Video {
    pub fn open(mgr: &IMFDXGIDeviceManager, hwnd: HWND, path: &Path, gen: usize, vol: f64, muted: bool, repeat: bool) -> Result<Self> {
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
            let v = Video { engine, ready: false, size: (0, 0) };
            v.engine.SetVolume(vol)?;
            v.engine.SetMuted(muted)?;
            v.engine.SetLoop(repeat)?;
            v.engine.SetAutoPlay(true)?;
            let w = wide(path);
            v.engine.SetSource(&BSTR::from_wide(&w[..w.len() - 1]))?;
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

    pub fn transfer(&self, tex: &ID3D11Texture2D, w: u32, h: u32) -> Result<()> {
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
