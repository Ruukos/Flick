//! Direct3D, Direct2D und das Fensterbild. Aus Flick uebernommen.
use crate::{log, video};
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

pub struct Gfx {
    #[allow(dead_code)] // haelt den Backbuffer fuer D2D am Leben
    target: Option<ID2D1Bitmap1>,
    #[allow(dead_code)] // haelt die Verbindung zum Fenster
    dcomp: Option<(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual)>,
    /// Kann der Hintergrund durchscheinen?
    pub alpha: bool,
    pub ctx: ID3D11DeviceContext,
    pub d2d: ID2D1DeviceContext,
    pub swap: IDXGISwapChain1,
    pub brush: ID2D1SolidColorBrush,
    pub text: IDWriteTextFormat,
    pub dwrite: IDWriteFactory,
    /// Erst beim ersten Video angelegt, damit Fotos nicht darauf warten.
    pub video: Option<video::Gpu>,
    pub dev: ID3D11Device,
}

pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

pub fn bitmap_from(d2d: &ID2D1DeviceContext, tex: &ID3D11Texture2D, opaque: bool) -> Result<ID2D1Bitmap1> {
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
    pub fn new(hwnd: HWND, w: u32, h: u32, dpi: f32) -> Result<Gfx> {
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
            let text = text_format(&dwrite, 14.0 * dpi)?;
            let mut g = Gfx { target: None, dcomp, alpha, ctx, d2d, swap, brush, text, dwrite, video: None, dev };
            g.make_target()?;
            Ok(g)
        }
    }

    /// Gibt das Fenster frei, damit ein Nachfolger es uebernehmen kann.
    pub fn release(&mut self) {
        unsafe { self.d2d.SetTarget(None) };
        self.target = None;
        self.dcomp = None;
        self.video = None;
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

    pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
        unsafe {
            self.d2d.SetTarget(None);
            self.target = None;
            self.swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
        }
        self.make_target()
    }
}

pub fn text_format(dwrite: &IDWriteFactory, px: f32) -> Result<IDWriteTextFormat> {
    unsafe {
        let text = dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            px,
            w!("de-de"),
        )?;
        text.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        text.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        Ok(text)
    }
}
