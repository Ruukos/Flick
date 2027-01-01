#![allow(non_upper_case_globals)]
//! Bild-Dekodierung (WIC), Video-Standbild (Media Foundation), Upload auf die GPU.
use crate::anim;
use crate::hdr;
use crate::shell::{is_raw, Kind};
use std::path::Path;
use std::sync::OnceLock;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;

/// Groesste Texturkante, die D3D11-Hardware garantiert.
const MAX_TEX: u32 = 16384;

/// Ein fertig dekodiertes, auf der GPU liegendes Bild.
pub struct Picture {
    pub tex: ID3D11Texture2D,
    /// Groesse der Textur.
    pub w: u32,
    pub h: u32,
    /// Originalgroesse in derselben (ungedrehten) Ausrichtung.
    pub full_w: u32,
    pub full_h: u32,
    /// EXIF-Orientierung 1..8, wird erst beim Zeichnen per Matrix angewendet.
    pub orient: u8,
    /// Bei Animationen das erste Bild, denn die Textur zeigt spaeter andere.
    pub moving: Option<(anim::Format, anim::Frame)>,
    /// Dasselbe Bild mit vollem Helligkeitsumfang und dessen hellster Wert.
    pub hdr: Option<(ID3D11Texture2D, f32)>,
}

/// Dekodierte Pixel (BGRA, vormultipliziert) vor dem Upload.
pub struct Raw {
    pub px: Vec<u8>,
    pub w: u32,
    pub h: u32,
    pub full_w: u32,
    pub full_h: u32,
    pub orient: u8,
    /// px ist das erste Bild einer Animation und so viele ms zu sehen.
    pub moving: Option<(anim::Format, u32)>,
    pub hdr: Option<hdr::Halves>,
}

impl Picture {
    pub fn is_full(&self) -> bool {
        self.w >= self.full_w.min(MAX_TEX) || self.h >= self.full_h.min(MAX_TEX)
    }
    pub fn bytes(&self) -> usize {
        self.w as usize * self.h as usize * 4 * (1 + self.moving.is_some() as usize + if self.hdr.is_some() { 2 } else { 0 })
    }
}

pub fn swapped(orient: u8) -> bool {
    orient >= 5
}

pub fn ensure_mf() {
    static MF: OnceLock<()> = OnceLock::new();
    MF.get_or_init(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    });
}

pub fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Skalierung, mit der w x h in den Bildschirm passt (nie groesser als 1).
fn fit_down(w: u32, h: u32, orient: u8, screen: (u32, u32)) -> (u32, u32) {
    let (sw, sh) = if swapped(orient) { (screen.1, screen.0) } else { screen };
    let s = (sw as f64 / w as f64).min(sh as f64 / h as f64).min(1.0);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

pub struct Decoder {
    wic: IWICImagingFactory,
    dev: &'static OnceLock<ID3D11Device>,
}

impl Decoder {
    pub fn new(dev: &'static OnceLock<ID3D11Device>) -> Result<Self> {
        unsafe {
            Ok(Self { wic: CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?, dev })
        }
    }

    pub fn load(&self, path: &Path, kind: Kind, screen: (u32, u32), full: bool) -> Result<Picture> {
        self.picture(self.pixels(path, kind, screen, full)?)
    }

    fn picture(&self, r: Raw) -> Result<Picture> {
        let tex = self.upload(&r.px, r.w, r.h)?;
        let hdr = match &r.hdr {
            Some(h) => {
                let px = unsafe { std::slice::from_raw_parts(h.px.as_ptr() as *const u8, h.px.len() * 2) };
                Some((self.texture(px, r.w, r.h, DXGI_FORMAT_R16G16B16A16_FLOAT, 8)?, h.peak))
            }
            None => None,
        };
        let moving = r.moving.map(|(f, ms)| (f, anim::Frame { px: r.px, ms, last: false }));
        Ok(Picture { tex, w: r.w, h: r.h, full_w: r.full_w, full_h: r.full_h, orient: r.orient, moving, hdr })
    }

    pub fn pixels(&self, path: &Path, kind: Kind, screen: (u32, u32), full: bool) -> Result<Raw> {
        match kind {
            Kind::Video => self.poster(path, screen),
            Kind::Image => self.image(path, screen, full),
        }
    }

    pub fn upload(&self, px: &[u8], w: u32, h: u32) -> Result<ID3D11Texture2D> {
        self.texture(px, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, 4)
    }

    fn texture(&self, px: &[u8], w: u32, h: u32, format: DXGI_FORMAT, bytes: u32) -> Result<ID3D11Texture2D> {
        // Das Dekodieren laeuft schon, waehrend der Hauptthread noch die GPU initialisiert.
        let dev = self.dev.wait();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as _, SysMemPitch: w * bytes, SysMemSlicePitch: 0 };
        let mut t = None;
        unsafe { dev.CreateTexture2D(&desc, Some(&init), Some(&mut t))? };
        t.ok_or_else(|| E_FAIL.into())
    }

    /// Kleines quadratisches Bild fuer den Vorschau-Cache packen: JPEG, mit Transparenz PNG.
    pub fn pack(&self, px: &[u8], size: u32) -> Result<Vec<u8>> {
        let opaque = px.chunks_exact(4).all(|p| p[3] == 255);
        unsafe {
            let mem = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
            let kind = if opaque { GUID_ContainerFormatJpeg } else { GUID_ContainerFormatPng };
            let enc = self.wic.CreateEncoder(&kind, std::ptr::null())?;
            enc.Initialize(&mem, WICBitmapEncoderNoCache)?;
            let (mut f, mut opt) = (None, None);
            enc.CreateNewFrame(&mut f, &mut opt)?;
            let f = f.ok_or(Error::from(E_FAIL))?;
            f.Initialize(opt.as_ref())?;
            f.SetSize(size, size)?;
            let want = if opaque { GUID_WICPixelFormat24bppBGR } else { GUID_WICPixelFormat32bppBGRA };
            let mut fmt = want;
            f.SetPixelFormat(&mut fmt)?;
            if fmt != want {
                return Err(E_FAIL.into());
            }
            if opaque {
                let rgb: Vec<u8> = px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
                f.WritePixels(size, size * 3, &rgb)?;
            } else {
                f.WritePixels(size, size * 4, px)?;
            }
            f.Commit()?;
            enc.Commit()?;
            let mut n = 0u64;
            mem.Seek(0, STREAM_SEEK_END, Some(&mut n))?;
            mem.Seek(0, STREAM_SEEK_SET, None)?;
            let mut out = vec![0u8; n as usize];
            let mut got = 0;
            mem.Read(out.as_mut_ptr() as _, n as u32, Some(&mut got)).ok()?;
            if got as u64 != n || n == 0 {
                return Err(E_FAIL.into());
            }
            Ok(out)
        }
    }

    /// Gegenstueck zu pack. Liefert nur Bilder der erwarteten Groesse.
    pub fn unpack(&self, img: &[u8], size: u32) -> Result<Vec<u8>> {
        unsafe {
            let s = self.wic.CreateStream()?;
            s.InitializeFromMemory(img)?;
            let f = self.wic.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            f.GetSize(&mut w, &mut h)?;
            if (w, h) != (size, size) {
                return Err(E_FAIL.into());
            }
            let conv = self.wic.CreateFormatConverter()?;
            let to = &GUID_WICPixelFormat32bppBGRA;
            conv.Initialize(&f, to, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let mut px = vec![0u8; size as usize * size as usize * 4];
            conv.CopyPixels(std::ptr::null(), size * 4, &mut px)?;
            Ok(px)
        }
    }

    /// Erstes Bild einer Animation.
    fn first(&self, path: &Path, f: anim::Format) -> Result<Raw> {
        let mut s = anim::Source::open(path, f, &self.wic)?;
        let (w, h) = (s.w, s.h);
        let a = s.next().ok_or(Error::from(E_FAIL))?;
        Ok(Raw { px: a.px, w, h, full_w: w, full_h: h, orient: 1, moving: (!a.last).then_some((f, a.ms)), hdr: None })
    }

    fn file(&self, path: &Path) -> Result<IWICBitmapDecoder> {
        unsafe {
            if crate::long::is_long(path) {
                return self.wic.CreateDecoderFromStream(&crate::long::stream(path)?, std::ptr::null(), WICDecodeMetadataCacheOnDemand);
            }
            let p = wide(path);
            self.wic.CreateDecoderFromFilename(PCWSTR(p.as_ptr()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
        }
    }

    fn image(&self, path: &Path, screen: (u32, u32), full: bool) -> Result<Raw> {
        unsafe {
            if let Some(r) = anim::probe(path).and_then(|f| self.first(path, f).ok()) {
                return Ok(r);
            }
            let dec = match self.file(path) {
                // Flick kann WebP auch selbst lesen, falls Windows die Erweiterung dafuer fehlt.
                Err(e) if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("webp")) => {
                    return self.first(path, anim::Format::Webp).map_err(|_| e);
                }
                d => d?,
            };
            let container = dec.GetContainerFormat()?;
            let frame = dec.GetFrame(0)?;
            let mut src: IWICBitmapSource = frame.cast()?;
            // Kamera-RAW: die eingebettete Vorschau ist um Groessenordnungen schneller.
            if is_raw(path) && !full {
                if let Ok(p) = dec.GetPreview() {
                    let (mut w, mut h) = (0, 0);
                    p.GetSize(&mut w, &mut h)?;
                    if w >= 1000 {
                        src = p;
                    }
                }
            }
            let (mut w, mut h) = (0, 0);
            src.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 {
                return Err(E_FAIL.into());
            }
            let (mut full_w, mut full_h) = (w, h);
            frame.GetSize(&mut full_w, &mut full_h)?;
            // HEIF/AVIF: laut Standard dreht der Decoder, EXIF ist dort nur informativ.
            let orient = if container == GUID_ContainerFormatHeif { 1 } else { orientation(&frame) };

            let target = if full {
                let s = (MAX_TEX as f64 / w.max(h) as f64).min(1.0);
                (((w as f64 * s) as u32).max(1), ((h as f64 * s) as u32).max(1))
            } else {
                fit_down(w, h, orient, screen)
            };

            // HDR: Windows wuerde alles ueber Weiss abschneiden.
            if container == GUID_ContainerFormatWmp {
                if let Some(l) = hdr::Layout::of(&frame.GetPixelFormat()?) {
                    let t = std::time::Instant::now();
                    // Kleiner als die Haelfte entpackt der Decoder um ein Vielfaches schneller.
                    let small = if target.0 * 2 < w && target.1 * 2 < h { self.jxr_scaled(&frame, l, target) } else { None };
                    let (buf, w, h) = match small {
                        Some(s) => s,
                        None => {
                            let stride = w * l.bytes() as u32;
                            let mut buf = vec![0u8; stride as usize * h as usize];
                            src.CopyPixels(std::ptr::null(), stride, &mut buf)?;
                            (buf, w, h)
                        }
                    };
                    let t1 = t.elapsed();
                    let hdr = hdr::read(&buf, l, (w, h), target);
                    drop(buf);
                    let (w, h) = target;
                    let t2 = t.elapsed();
                    let px = hdr::to_sdr(&hdr, w);
                    crate::log(|| format!("JXR: entpackt {t1:?}, gelesen {:?}, umgerechnet {:?}", t2 - t1, t.elapsed() - t2));
                    return Ok(Raw { px, w, h, full_w, full_h, orient, moving: None, hdr: Some(hdr) });
                }
            }

            // JPEG kann beim Entpacken direkt auf 1/2, 1/4, 1/8 verkleinern (DCT).
            if container == GUID_ContainerFormatJpeg && target.0 * 2 <= w {
                if let Some(s) = self.jpeg_scaled(&frame, target) {
                    src = s;
                    src.GetSize(&mut w, &mut h)?;
                }
            }
            if (w, h) != target {
                let sc = self.wic.CreateBitmapScaler()?;
                sc.Initialize(&src, target.0, target.1, WICBitmapInterpolationModeFant)?;
                src = sc.cast()?;
            }
            let src = self.color_managed(&frame, src);
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(
                &src,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let (w, h) = target;
            let mut px = vec![0u8; w as usize * h as usize * 4];
            conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
            Ok(Raw { px, w, h, full_w, full_h, orient, moving: None, hdr: None })
        }
    }

    /// Entpackt ein HDR-Bild verkleinert, mindestens so gross wie `want`. Es kommt wie das ganze Bild in linearen Werten.
    unsafe fn jxr_scaled(&self, frame: &IWICBitmapFrameDecode, l: hdr::Layout, want: (u32, u32)) -> Option<(Vec<u8>, u32, u32)> {
        let tr: IWICBitmapSourceTransform = frame.cast().ok()?;
        let (mut full_w, mut full_h) = (0, 0);
        frame.GetSize(&mut full_w, &mut full_h).ok()?;
        let (mut w, mut h) = want;
        tr.GetClosestSize(&mut w, &mut h).ok()?;
        if w < want.0 || h < want.1 || w >= full_w || h >= full_h {
            return None;
        }
        let mut fmt = frame.GetPixelFormat().ok()?;
        tr.GetClosestPixelFormat(&mut fmt).ok()?;
        if hdr::Layout::of(&fmt) != Some(l) {
            return None;
        }
        let stride = w * l.bytes() as u32;
        let mut buf = vec![0u8; stride as usize * h as usize];
        tr.CopyPixels(std::ptr::null(), w, h, &fmt, WICBitmapTransformRotate0, stride, &mut buf).ok()?;
        Some((buf, w, h))
    }

    /// Schnelle, unscharfe Fassung eines grossen HDR-Bilds, bis das richtige entpackt ist.
    pub fn quick(&self, path: &Path) -> Option<Picture> {
        let t = std::time::Instant::now();
        let raw = unsafe {
            let dec = self.file(path).ok()?;
            let frame = dec.GetFrame(0).ok()?;
            let l = hdr::Layout::of(&frame.GetPixelFormat().ok()?)?;
            let (mut full_w, mut full_h) = (0, 0);
            frame.GetSize(&mut full_w, &mut full_h).ok()?;
            if full_w < 1600 || full_h < 800 {
                return None;
            }
            let (buf, w, h) = self.jxr_scaled(&frame, l, (full_w / 4, full_h / 4))?;
            let hdr = hdr::read(&buf, l, (w, h), (w, h));
            Raw { px: hdr::to_sdr(&hdr, w), w, h, full_w, full_h, orient: orientation(&frame), moving: None, hdr: Some(hdr) }
        };
        let p = self.picture(raw).ok()?;
        crate::log(|| format!("JXR: Schnellfassung {}x{} in {:?}", p.w, p.h, t.elapsed()));
        Some(p)
    }

    unsafe fn jpeg_scaled(&self, frame: &IWICBitmapFrameDecode, target: (u32, u32)) -> Option<IWICBitmapSource> {
        let tr: IWICBitmapSourceTransform = frame.cast().ok()?;
        let (mut w, mut h) = target;
        tr.GetClosestSize(&mut w, &mut h).ok()?;
        if w < target.0 || h < target.1 {
            return None;
        }
        let mut fmt = frame.GetPixelFormat().ok()?;
        tr.GetClosestPixelFormat(&mut fmt).ok()?;
        let bpp = if fmt == GUID_WICPixelFormat24bppBGR {
            3
        } else if fmt == GUID_WICPixelFormat8bppGray {
            1
        } else {
            return None;
        };
        let stride = (w * bpp + 3) & !3;
        let mut buf = vec![0u8; stride as usize * h as usize];
        tr.CopyPixels(std::ptr::null(), w, h, &fmt, WICBitmapTransformRotate0, stride, &mut buf).ok()?;
        self.wic.CreateBitmapFromMemory(w, h, &fmt, stride, &buf).ok()?.cast().ok()
    }

    /// Wandelt z. B. Display-P3-Fotos nach sRGB. Ohne oder mit sRGB-Profil passiert nichts.
    unsafe fn color_managed(&self, frame: &IWICBitmapFrameDecode, src: IWICBitmapSource) -> IWICBitmapSource {
        let go = || -> Result<Option<IWICBitmapSource>> {
            let mut n = 0u32;
            (Interface::vtable(frame).GetColorContexts)(Interface::as_raw(frame), 0, std::ptr::null_mut(), &mut n).ok()?;
            if n == 0 {
                return Ok(None);
            }
            let ctx: Vec<Option<IWICColorContext>> =
                (0..n).map(|_| self.wic.CreateColorContext().ok()).collect();
            let mut ctx = ctx;
            let mut got = 0;
            frame.GetColorContexts(&mut ctx, &mut got)?;
            for c in ctx.into_iter().flatten() {
                match c.GetType()? {
                    WICColorContextProfile => {
                        let mut len = 0;
                        let _ = (Interface::vtable(&c).GetProfileBytes)(Interface::as_raw(&c), 0, std::ptr::null_mut(), &mut len);
                        if len == 0 {
                            continue;
                        }
                        let mut prof = vec![0u8; len as usize];
                        c.GetProfileBytes(&mut prof, &mut len)?;
                        // Nur RGB-Profile, die nicht ohnehin sRGB sind.
                        let is_rgb = prof.get(16..20) == Some(b"RGB ");
                        let ascii = prof.windows(4).any(|w| w.eq_ignore_ascii_case(b"sRGB"));
                        let utf16 = prof.windows(8).any(|w| w == b"\0s\0R\0G\0B");
                        if !is_rgb || ascii || utf16 {
                            return Ok(None);
                        }
                    }
                    WICColorContextExifColorSpace => {
                        if c.GetExifColorSpace()? != 2 {
                            continue;
                        }
                    }
                    _ => continue,
                }
                let dst = self.wic.CreateColorContext()?;
                dst.InitializeFromExifColorSpace(1)?;
                let t = self.wic.CreateColorTransformer()?;
                t.Initialize(&src, &c, &dst, &GUID_WICPixelFormat32bppBGRA)?;
                return Ok(Some(t.cast()?));
            }
            Ok(None)
        };
        go().ok().flatten().unwrap_or(src)
    }

    /// Setzt alle Einzelbilder eines GIFs zu vollstaendigen Bildern zusammen.
    /// Erstes Bild eines Videos, damit beim Scrollen sofort etwas zu sehen ist.
    fn poster(&self, path: &Path, screen: (u32, u32)) -> Result<Raw> {
        ensure_mf();
        unsafe {
            let mut a = None;
            MFCreateAttributes(&mut a, 1)?;
            let a: IMFAttributes = a.ok_or(Error::from(E_FAIL))?;
            a.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let rd = crate::long::reader(path, Some(&a))?;
            let vs = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            rd.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            rd.SetStreamSelection(vs, true)?;
            let native = rd.GetNativeMediaType(vs, 0)?;
            // MF zaehlt gegen den Uhrzeigersinn: 90 heisst, wir muessen 90 Grad im Uhrzeigersinn drehen.
            let orient = match native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) {
                90 => 6,
                180 => 3,
                270 => 8,
                _ => 1,
            };
            let mt = MFCreateMediaType()?;
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            rd.SetCurrentMediaType(vs, None, &mt)?;
            let mut sample = None;
            for _ in 0..64 {
                let mut flags = 0u32;
                rd.ReadSample(vs, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if sample.is_some() || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            let sample: IMFSample = sample.ok_or(Error::from(E_FAIL))?;
            let cur = rd.GetCurrentMediaType(vs)?;
            let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (cw, ch) = ((size >> 32) as u32, size as u32);
            // Dekodierte Bilder sind oft auf 16 Zeilen aufgefuellt (1088 statt 1080).
            let mut ap = MFVideoArea::default();
            let blob = std::slice::from_raw_parts_mut(&mut ap as *mut _ as *mut u8, size_of::<MFVideoArea>());
            let (mut ox, mut oy, mut w, mut h) = (0u32, 0u32, cw, ch);
            if cur.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, blob, None).is_ok()
                && ap.Area.cx > 0
                && ap.Area.cy > 0
                && ap.OffsetX.value as i32 + ap.Area.cx <= cw as i32
                && ap.OffsetY.value as i32 + ap.Area.cy <= ch as i32
            {
                ox = ap.OffsetX.value as u32;
                oy = ap.OffsetY.value as u32;
                w = ap.Area.cx as u32;
                h = ap.Area.cy as u32;
            }
            let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).unwrap_or(cw as i32 * 4);
            let buf = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize);
            let pitch = stride.unsigned_abs() as usize;
            let mut px = vec![255u8; w as usize * h as usize * 4];
            let ok = data.len() >= pitch * ch as usize && pitch >= cw as usize * 4;
            if ok {
                for y in 0..h as usize {
                    let sy = if stride < 0 { ch as usize - 1 - (y + oy as usize) } else { y + oy as usize };
                    let s = &data[sy * pitch + ox as usize * 4..][..w as usize * 4];
                    let d = &mut px[y * w as usize * 4..][..w as usize * 4];
                    for (d, s) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                        d[..3].copy_from_slice(&s[..3]);
                    }
                }
            }
            buf.Unlock()?;
            if !ok {
                return Err(E_FAIL.into());
            }
            // Nicht quadratische Pixel ueber die logische Groesse beruecksichtigen.
            let (mut fw, fh) = (w, h);
            if let Ok(par) = native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO) {
                let (n, d) = ((par >> 32) as u32, par as u32);
                if n > 0 && d > 0 && n != d {
                    fw = (w as u64 * n as u64 / d as u64) as u32;
                }
            }
            let (tw, th) = fit_down(w, h, orient, screen);
            if (tw, th) != (w, h) {
                let bmp = self.wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGR, w * 4, &px)?;
                let sc = self.wic.CreateBitmapScaler()?;
                sc.Initialize(&bmp, tw, th, WICBitmapInterpolationModeLinear)?;
                px = vec![0u8; tw as usize * th as usize * 4];
                sc.CopyPixels(std::ptr::null(), tw * 4, &mut px)?;
                px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
            }
            Ok(Raw { px, w: tw, h: th, full_w: fw, full_h: fh, orient, moving: None, hdr: None })
        }
    }
}

unsafe fn meta_u32(r: &IWICMetadataQueryReader, name: PCWSTR) -> Option<u32> {
    let mut v = PROPVARIANT::default();
    r.GetMetadataByName(name, &mut v).ok()?;
    PropVariantToUInt32(&v).ok()
}

unsafe fn orientation(frame: &IWICBitmapFrameDecode) -> u8 {
    frame
        .GetMetadataQueryReader()
        .ok()
        .and_then(|r| {
            [w!("System.Photo.Orientation"), w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")]
                .into_iter()
                .find_map(|k| meta_u32(&r, k))
        })
        .filter(|o| (1..=8).contains(o))
        .unwrap_or(1) as u8
}
