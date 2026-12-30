//! HDR-Bilder (JPEG XR mit Gleitkommawerten): lesen, fuer SDR umrechnen und auf HDR-Monitoren unveraendert zeigen.
//!
//! Die Werte sind scRGB: linear, 1.0 entspricht 80 cd/m². So speichert Windows HDR-Bildschirmfotos.
use std::sync::OnceLock;
use windows::core::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows_numerics::Matrix3x2;

/// Helligkeit von scRGB 1.0.
pub const NITS: f32 = 80.0;
/// Uebliches Weiss in HDR-Inhalten (203 cd/m²). Alles darueber sind Glanzlichter.
const WHITE: f32 = 203.0 / NITS;
/// Bis hier bleibt die Umrechnung linear, darueber werden Glanzlichter gestaucht.
const KNEE: f32 = 0.75;
/// Mehr als 10000 cd/m² kennt kein Format.
const MAX: f32 = 125.0;
/// MAX als halbe Gleitkommazahl.
const TOP: u16 = 0x57d0;

/// Pixel als halbe Gleitkommazahlen, RGBA, Alpha immer 1.
pub struct Halves {
    pub px: Vec<u16>,
    /// Hellster Wert ohne einzelne Ausreisser, 1.0 = 80 cd/m².
    pub peak: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Half(usize),
    Float(usize),
}

impl Layout {
    pub fn of(f: &GUID) -> Option<Layout> {
        // Anzahl der Kanaele samt Fuellkanal
        Some(match *f {
            f if f == GUID_WICPixelFormat64bppRGBAHalf || f == GUID_WICPixelFormat64bppRGBHalf => Layout::Half(4),
            f if f == GUID_WICPixelFormat64bppPRGBAHalf => Layout::Half(4),
            f if f == GUID_WICPixelFormat48bppRGBHalf => Layout::Half(3),
            f if f == GUID_WICPixelFormat128bppRGBAFloat || f == GUID_WICPixelFormat128bppRGBFloat => Layout::Float(4),
            f if f == GUID_WICPixelFormat128bppPRGBAFloat => Layout::Float(4),
            f if f == GUID_WICPixelFormat96bppRGBFloat => Layout::Float(3),
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize {
        match self {
            Layout::Half(n) => n * 2,
            Layout::Float(n) => n * 4,
        }
    }

    fn get(self, src: &[u8], i: usize, t: &[f32]) -> [f32; 3] {
        let p = &src[i * self.bytes()..][..self.bytes()];
        std::array::from_fn(|c| match self {
            Layout::Half(_) => t[u16::from_le_bytes([p[c * 2], p[c * 2 + 1]]) as usize],
            Layout::Float(_) => sane(f32::from_le_bytes([p[c * 4], p[c * 4 + 1], p[c * 4 + 2], p[c * 4 + 3]])),
        })
    }
}

/// Negative Werte sind erlaubt, das sind Farben ausserhalb von sRGB.
fn sane(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-MAX, MAX) }
}

fn from_half(h: u16) -> f32 {
    let (e, m) = ((h >> 10 & 31) as i32, (h & 1023) as f32);
    let v = match e {
        0 => m * 2f32.powi(-24),
        31 if m > 0.0 => 0.0,
        31 => MAX,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    };
    if h >> 15 == 1 { -v } else { v }
}

/// Fuer Werte bis MAX, also ohne Ueberlauf.
fn to_half(v: f32) -> u16 {
    let s = if v < 0.0 { 0x8000 } else { 0 };
    let a = v.abs();
    if a < 2f32.powi(-14) {
        return s | (a * 2f32.powi(24)).round() as u16;
    }
    // Vom f32 bleiben 10 Bit Mantisse, gerundet. Ein Uebertrag landet richtig im Exponenten.
    s | (((a.to_bits() + (1 << 12)) >> 13) - ((127 - 15) << 10)) as u16
}

fn halves() -> &'static [f32] {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| (0..=u16::MAX).map(|h| sane(from_half(h))).collect())
}

/// Verteilt Zeilenbloecke auf mehrere Threads.
fn rows<T: Send>(out: &mut [T], row: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 6);
    let block = (out.len() / row).div_ceil(n).max(1);
    std::thread::scope(|s| {
        for (b, part) in out.chunks_mut(block * row).enumerate() {
            let f = &f;
            s.spawn(move || part.chunks_mut(row).enumerate().for_each(|(y, r)| f(b * block + y, r)));
        }
    });
}

/// Liest die Pixel und verkleinert sie dabei auf `to`, gemittelt in linearem Licht.
pub fn read(src: &[u8], l: Layout, from: (u32, u32), to: (u32, u32)) -> Halves {
    let t = halves();
    let (w, h, tw, th) = (from.0 as usize, from.1 as usize, to.0 as usize, to.1 as usize);
    let mut px = vec![0u16; tw * th * 4];
    let put = |d: &mut [u16], c: [f32; 3]| {
        for i in 0..3 {
            d[i] = to_half(c[i]);
        }
        d[3] = 0x3c00;
    };
    rows(&mut px, tw * 4, |y, out| {
        if (w, h) == (tw, th) {
            if l == Layout::Half(4) {
                // Haeufigster Fall (Bildschirmfotos in Bildschirmgroesse): nur kopieren, Unbrauchbares ersetzen.
                for (d, s) in out.chunks_exact_mut(4).zip(src[y * w * 8..].chunks_exact(8)) {
                    for i in 0..3 {
                        let h = u16::from_le_bytes([s[i * 2], s[i * 2 + 1]]);
                        d[i] = if h & 0x7fff <= TOP { h } else { to_half(t[h as usize]) };
                    }
                    d[3] = 0x3c00;
                }
                return;
            }
            for (x, d) in out.chunks_exact_mut(4).enumerate() {
                put(d, l.get(src, y * w + x, t));
            }
            return;
        }
        let (kx, ky) = (w as f32 / tw as f32, h as f32 / th as f32);
        let mut sum = vec![[0f32; 4]; tw];
        for (sy, wy) in cover(y, ky, h) {
            for (x, s) in sum.iter_mut().enumerate() {
                for (sx, wx) in cover(x, kx, w) {
                    let (c, k) = (l.get(src, sy * w + sx, t), wx * wy);
                    for i in 0..3 {
                        s[i] += c[i] * k;
                    }
                    s[3] += k;
                }
            }
        }
        for (d, s) in out.chunks_exact_mut(4).zip(&sum) {
            put(d, [s[0] / s[3], s[1] / s[3], s[2] / s[3]]);
        }
    });
    let peak = peak(&px, t);
    Halves { px, peak }
}

/// Quellpixel unter dem Zielpixel i samt Anteil.
fn cover(i: usize, k: f32, len: usize) -> impl Iterator<Item = (usize, f32)> {
    let (a, b) = (i as f32 * k, (i + 1) as f32 * k);
    let first = (a as usize).min(len - 1);
    let last = (b.ceil() as usize).clamp(first + 1, len);
    (first..last).map(move |s| (s, ((s + 1) as f32).min(b) - (s as f32).max(a))).map(|(s, w)| (s, w.max(1e-4)))
}

fn brightest(p: &[u16], t: &[f32]) -> f32 {
    t[p[0] as usize].max(t[p[1] as usize]).max(t[p[2] as usize])
}

/// Nur jedes tausendste Pixel darf heller sein.
fn peak(px: &[u16], t: &[f32]) -> f32 {
    let step = (px.len() / 4 / 100_000).max(1);
    let mut v: Vec<f32> = px.chunks_exact(4).step_by(step).map(|p| brightest(p, t)).collect();
    if v.is_empty() {
        return 0.0;
    }
    let i = v.len() - 1 - v.len() / 1000;
    *v.select_nth_unstable_by(i, f32::total_cmp).1
}

/// Helligkeit fuer SDR: `x` ist auf Weiss = 1 bezogen, `peak` wird genau zu 1.
fn squeeze(x: f32, peak: f32) -> f32 {
    if peak <= 1.0 || x <= KNEE {
        return x.min(1.0);
    }
    let (u, top) = ((x - KNEE) / (1.0 - KNEE), (peak - KNEE) / (1.0 - KNEE));
    (KNEE + (1.0 - KNEE) * u * (1.0 + u / (top * top)) / (1.0 + u)).min(1.0)
}

/// sRGB-Kurve als Tabelle ueber die Wurzel, damit dunkle Toene genau genug bleiben.
fn curve() -> &'static [u8] {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| {
        let f = |i: usize| {
            let x = (i as f32 / 4095.0).powi(2);
            let y = if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
            (y * 255.0).round() as u8
        };
        (0..4096).map(f).collect()
    })
}

/// Rechnet fuer SDR um (BGRA). Weiss bleibt weiss, Glanzlichter behalten Zeichnung und Farbton.
pub fn to_sdr(h: &Halves, w: u32) -> Vec<u8> {
    let (t, curve) = (halves(), curve());
    // Bilder ohne echte Glanzlichter nicht abdunkeln.
    let white = h.peak.clamp(1.0, WHITE);
    let peak = h.peak / white;
    let row = w as usize * 4;
    let mut out = vec![0u8; h.px.len()];
    rows(&mut out, row, |y, line| {
        for (d, s) in line.chunks_exact_mut(4).zip(h.px[y * row..].chunks_exact(4)) {
            let m = brightest(s, t) / white;
            let k = if m > 0.0 { squeeze(m, peak) / m / white } else { 0.0 };
            for i in 0..3 {
                let v = (t[s[i] as usize] * k).clamp(0.0, 1.0);
                d[2 - i] = curve[(v.sqrt() * 4095.0 + 0.5) as usize];
            }
            d[3] = 255;
        }
    });
    out
}

/// Koennte die Datei HDR enthalten?
pub fn likely(p: &std::path::Path) -> bool {
    p.extension().is_some_and(|e| ["jxr", "wdp", "hdp"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Ist das JPEG-XR-Bild in Kacheln gespeichert, laesst es sich also auf mehrere Threads verteilen?
pub fn tiled(p: &std::path::Path) -> bool {
    use std::io::Read;
    let mut d = vec![];
    let ok = std::fs::File::open(p).and_then(|f| f.take(64 << 10).read_to_end(&mut d)).is_ok();
    ok && tiling_flag(&d)
}

/// Kopf des Bilddatenstroms: Kennung, Version, dann Merkmale mit "gekachelt" im obersten Bit.
fn tiling_flag(d: &[u8]) -> bool {
    let sig = b"WMPHOTO\0";
    d.windows(sig.len()).position(|w| w == sig).and_then(|i| d.get(i + 9)).is_some_and(|b| b & 0x80 != 0)
}

/// Laeuft der Monitor gerade im HDR-Modus?
pub fn monitor_on(m: HMONITOR) -> bool {
    let find = || unsafe {
        // Eine neue Factory, die alte kennt spaetere Aenderungen an den Bildschirmen nicht.
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
            for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                if let Ok(d) = o.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) {
                    if d.Monitor == m {
                        crate::log(|| format!("Monitor: {:?}, bis {} cd/m2", d.ColorSpace, d.MaxLuminance));
                        return Some(d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                    }
                }
            }
        }
        None
    };
    find().unwrap_or(false)
}

/// Alles, was das Aussehen der Ebene bestimmt. Gleich geblieben heisst: nichts neu zeichnen.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub at: Matrix3x2,
    pub opacity: f32,
    pub mode: D2D1_INTERPOLATION_MODE,
}

/// Eigene Ebene hinter der Oberflaeche, nur sie arbeitet mit HDR-Werten. Alles andere bleibt, wie es ist.
pub struct Layer {
    dc: IDCompositionDevice,
    window: IDCompositionTarget,
    ui: IDCompositionVisual,
    root: IDCompositionVisual,
    back: IDCompositionVisual,
    swap: IDXGISwapChain1,
    d2d: ID2D1DeviceContext,
    size: (u32, u32),
    /// Gezeichnetes Bild, an seiner Textur erkannt.
    bmp: Option<(ID3D11Texture2D, ID2D1Bitmap1)>,
    last: Option<Look>,
    attached: bool,
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.root.RemoveAllVisuals();
            let _ = self.window.SetRoot(&self.ui);
            let _ = self.dc.Commit();
        }
    }
}

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

pub fn bitmap(d: &ID2D1DeviceContext, s: &IDXGISurface, target: bool) -> Result<ID2D1Bitmap1> {
    let p = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: FORMAT, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: if target { D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW } else { D2D1_BITMAP_OPTIONS_NONE },
        ..Default::default()
    };
    unsafe { d.CreateBitmapFromDxgiSurface(s, Some(&p)) }
}

pub fn paint(d: &ID2D1DeviceContext, bmp: &ID2D1Bitmap1, look: &Look) -> Result<()> {
    unsafe {
        let s = bmp.GetSize();
        let r = D2D_RECT_F { left: -s.width / 2.0, top: -s.height / 2.0, right: s.width / 2.0, bottom: s.height / 2.0 };
        d.BeginDraw();
        d.Clear(Some(&D2D1_COLOR_F::default()));
        d.SetTransform(&look.at);
        d.DrawBitmap(bmp, Some(&r), look.opacity, look.mode, None, None);
        d.SetTransform(&Matrix3x2::identity());
        d.EndDraw(None, None)
    }
}

impl Layer {
    pub fn new(
        dev: &ID3D11Device,
        ui_d2d: &ID2D1DeviceContext,
        dcomp: &(IDCompositionDevice, IDCompositionTarget, IDCompositionVisual),
        size: (u32, u32),
    ) -> Result<Layer> {
        unsafe {
            let (dc, window, ui) = dcomp.clone();
            let fac: IDXGIFactory2 = dev.cast::<IDXGIDevice1>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = fac.CreateSwapChainForComposition(dev, &desc, None)?;
            swap.cast::<IDXGISwapChain3>()?.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)?;
            let d2d = ui_d2d.GetDevice()?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let (root, back) = (dc.CreateVisual()?, dc.CreateVisual()?);
            back.SetContent(&swap)?;
            let mut l = Layer { dc, window, ui, root, back, swap, d2d, size, bmp: None, last: None, attached: false };
            l.make_target()?;
            l.warm()?;
            Ok(l)
        }
    }

    /// Zeichnet einmal unsichtbar, damit die Grafikkarte beim ersten echten Bild nichts mehr vorbereiten muss.
    fn warm(&mut self) -> Result<()> {
        let p = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: FORMAT, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let px = [0u16; 16];
        let b = unsafe { self.d2d.CreateBitmap(D2D_SIZE_U { width: 2, height: 2 }, Some(px.as_ptr() as _), 16, &p)? };
        for mode in [D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR] {
            paint(&self.d2d, &b, &Look { at: Matrix3x2::identity(), opacity: 1.0, mode })?;
        }
        self.last = Some(Look { at: Matrix3x2::identity(), opacity: 0.0, mode: D2D1_INTERPOLATION_MODE_LINEAR });
        self.clear()
    }

    /// Leert die Ebene, laesst sie aber bereit. Der Monitor muss so zwischen zwei HDR-Bildern nicht umschalten.
    pub fn clear(&mut self) -> Result<()> {
        if self.last.is_none() && self.bmp.is_none() {
            return Ok(());
        }
        unsafe {
            self.d2d.BeginDraw();
            self.d2d.Clear(Some(&D2D1_COLOR_F::default()));
            self.d2d.EndDraw(None, None)?;
            self.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        (self.bmp, self.last) = (None, None);
        self.attach()
    }

    /// Haengt die Ebene hinter die Oberflaeche. Erst nach dem ersten Bild, sonst blitzt sie leer auf.
    fn attach(&mut self) -> Result<()> {
        if self.attached {
            return Ok(());
        }
        self.attached = true;
        crate::log(|| "HDR-Ebene bereit".into());
        unsafe {
            self.window.SetRoot(&self.root)?;
            self.root.AddVisual(&self.ui, false, None)?;
            self.root.AddVisual(&self.back, false, &self.ui)?;
            self.dc.Commit()
        }
    }

    fn make_target(&mut self) -> Result<()> {
        unsafe {
            let t = bitmap(&self.d2d, &self.swap.GetBuffer::<IDXGISurface>(0)?, true)?;
            self.d2d.SetTarget(&t);
        }
        Ok(())
    }

    pub fn show(&mut self, tex: &ID3D11Texture2D, size: (u32, u32), look: Look) -> Result<()> {
        if size != self.size {
            unsafe {
                self.d2d.SetTarget(None);
                self.swap.ResizeBuffers(0, size.0, size.1, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
            self.make_target()?;
            self.size = size;
            self.last = None;
        }
        if self.bmp.as_ref().is_none_or(|b| b.0 != *tex) {
            self.bmp = Some((tex.clone(), bitmap(&self.d2d, &tex.cast()?, false)?));
            self.last = None;
        }
        if self.last == Some(look) {
            return Ok(());
        }
        if let Some((_, b)) = &self.bmp {
            paint(&self.d2d, b, &look)?;
        }
        // Ohne Warten: den Takt gibt die Oberflaeche vor.
        unsafe { self.swap.Present(0, DXGI_PRESENT(0)).ok()? };
        self.last = Some(look);
        self.attach()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;

    #[test]
    fn kacheln_erkennen() {
        assert!(tiling_flag(b"II\xbc\x01..WMPHOTO\0\x11\xc5\xc0"));
        assert!(!tiling_flag(b"II\xbc\x01..WMPHOTO\0\x11\x45\xc0"));
        assert!(!tiling_flag(b"WMPHOTO\0\x11") && !tiling_flag(b""));
    }

    #[test]
    fn halbe_gleitkommazahlen() {
        for h in 0..=u16::MAX {
            let v = from_half(h);
            if v.abs() < MAX && h >> 10 & 31 != 31 {
                assert_eq!(to_half(v) & 0x7fff, h & 0x7fff, "{h:x} {v}");
            }
        }
        assert_eq!((to_half(1.0), to_half(0.5), to_half(-2.0)), (0x3c00, 0x3800, 0xc000));
        assert_eq!(sane(f32::NAN), 0.0);
        assert_eq!(to_half(MAX), TOP);
    }

    #[test]
    fn umrechnung_ist_stetig_und_erreicht_weiss() {
        for peak in [0.5, 1.0, 1.2, 4.0, 40.0] {
            let mut old = 0.0;
            for i in 0..=1000 {
                let y = squeeze(peak * i as f32 / 1000.0, peak);
                assert!(y >= old && y <= 1.0);
                old = y;
            }
            assert!((old - peak.min(1.0)).abs() < 1e-3, "{peak} {old}");
        }
    }

    fn image(l: Layout, px: &[[f32; 3]]) -> Vec<u8> {
        let mut v = vec![];
        for p in px {
            for c in 0..l.bytes() / if matches!(l, Layout::Half(_)) { 2 } else { 4 } {
                let x = p.get(c).copied().unwrap_or(1.0);
                match l {
                    Layout::Half(_) => v.extend(to_half(x).to_le_bytes()),
                    Layout::Float(_) => v.extend(x.to_le_bytes()),
                }
            }
        }
        v
    }

    #[test]
    fn sdr_inhalt_bleibt_wie_er_ist() {
        // Linear 0.2140 ist sRGB 127.
        for l in [Layout::Half(4), Layout::Half(3), Layout::Float(4), Layout::Float(3)] {
            let h = read(&image(l, &[[1.0, 1.0, 1.0], [0.2122, 0.0, 1.0]]), l, (2, 1), (2, 1));
            assert_eq!(to_sdr(&h, 2), [255, 255, 255, 255, 255, 0, 127, 255], "{l:?}");
        }
    }

    #[test]
    fn verkleinern_mittelt_und_haelt_die_farbe() {
        let l = Layout::Float(3);
        let src = image(l, &[[0.0; 3], [2.0; 3], [2.0; 3], [0.0; 3], [8.0, 4.0, 0.0], [8.0, 4.0, 0.0], [8.0, 4.0, 0.0], [8.0, 4.0, 0.0]]);
        let h = read(&src, l, (4, 2), (2, 1));
        assert_eq!(h.px, [to_half(4.5), to_half(2.5), to_half(0.5), 0x3c00].repeat(2));
        let h = read(&src, l, (4, 2), (3, 2));
        assert_eq!(h.px.len(), 24);
        let p = to_sdr(&h, 3);
        assert_eq!((p[14], p[12]), (255, 0));
        assert!(p[13] > 100 && p[13] < 255);
    }

    /// Zeichnet auf eine HDR-Flaeche und liest zurueck: Werte ueber 1 muessen erhalten bleiben.
    #[test]
    fn hdr_werte_ueberstehen_das_zeichnen() -> Result<()> {
        use windows::Win32::Graphics::Direct3D::*;
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            for ty in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                let fl = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
                if D3D11CreateDevice(None, ty, HMODULE::default(), fl, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).is_ok() {
                    break;
                }
            }
            let (Some(dev), Some(ctx)) = (dev, ctx) else {
                eprintln!("keine GPU, uebersprungen");
                return Ok(());
            };
            let tex = |bind: u32, usage, cpu: u32, init: Option<&[u16]>| -> Result<ID3D11Texture2D> {
                let d = D3D11_TEXTURE2D_DESC {
                    Width: 8, Height: 8, MipLevels: 1, ArraySize: 1, Format: FORMAT,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, ..Default::default()
                };
                let data = init.map(|p| D3D11_SUBRESOURCE_DATA { pSysMem: p.as_ptr() as _, SysMemPitch: 64, SysMemSlicePitch: 0 });
                let mut t = None;
                dev.CreateTexture2D(&d, data.as_ref().map(|d| d as *const _), Some(&mut t))?;
                Ok(t.unwrap())
            };
            let px = [to_half(12.5), to_half(3.0), to_half(-0.25), 0x3c00].repeat(64);
            let src = tex(D3D11_BIND_SHADER_RESOURCE.0 as u32, D3D11_USAGE_DEFAULT, 0, Some(&px))?;
            let dst = tex((D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, D3D11_USAGE_DEFAULT, 0, None)?;
            let back = tex(0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32, None)?;
            let f: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let d = f.CreateDevice(&dev.cast::<IDXGIDevice>()?)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d.SetTarget(&bitmap(&d, &dst.cast()?, true)?);
            let at = Matrix3x2 { m11: 0.5, m12: 0.0, m21: 0.0, m22: 0.5, m31: 4.0, m32: 4.0 };
            paint(&d, &bitmap(&d, &src.cast()?, false)?, &Look { at, opacity: 1.0, mode: D2D1_INTERPOLATION_MODE_LINEAR })?;
            ctx.CopyResource(&back, &dst);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&back, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let at = |x: usize, y: usize| std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize + x * 8) as *const u16, 4);
            assert_eq!(at(4, 4), &px[..4]);
            assert_eq!(at(0, 0), [0; 4]);
            Ok(())
        }
    }
}
