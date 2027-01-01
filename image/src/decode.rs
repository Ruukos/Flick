#![allow(non_upper_case_globals)]
//! Bild-Dekodierung ueber WIC. Uebernommen aus Flick, hier bleiben die Pixel im Arbeitsspeicher.
use crate::geo::Mat;
use crate::hdr;
use crate::ops::Img;
use std::path::Path;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;

const RAWS: &[&str] = &["dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "raf", "pef", "srw"];

/// Was in der Datei steckt, unabhaengig von der Endung.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    Jpg,
    Png,
    WebP,
    /// Verlustfrei oder Grafik: Kopien besser als PNG.
    Graphic,
    /// Foto: Kopien besser als JPG.
    Photo,
}

pub struct Loaded {
    pub img: Img,
    /// Originalgroesse in derselben (ungedrehten) Ausrichtung.
    pub full: (u32, u32),
    pub orient: Mat,
    pub source: Source,
    pub frames: u32,
    pub hdr: bool,
}

impl Loaded {
    pub fn is_full(&self) -> bool {
        (self.img.w as u32, self.img.h as u32) == self.full
    }
}

pub fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn is_raw(p: &Path) -> bool {
    p.extension().is_some_and(|e| RAWS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Groesse, mit der w x h in den Bildschirm passt (nie groesser als das Original).
fn fit_down(w: u32, h: u32, swap: bool, screen: (u32, u32)) -> (u32, u32) {
    let (sw, sh) = if swap { (screen.1, screen.0) } else { screen };
    let s = (sw as f64 / w as f64).min(sh as f64 / h as f64).min(1.0);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

pub struct Decoder {
    pub wic: IWICImagingFactory,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        unsafe { Ok(Self { wic: CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? }) }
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

    /// Mit `full` in voller Groesse, sonst passend fuer den Bildschirm.
    pub fn load(&self, path: &Path, screen: (u32, u32), full: bool) -> Result<Loaded> {
        unsafe {
            let dec = self.file(path)?;
            let container = dec.GetContainerFormat()?;
            let frames = dec.GetFrameCount().unwrap_or(1);
            let source = match container {
                GUID_ContainerFormatJpeg => Source::Jpg,
                GUID_ContainerFormatPng => Source::Png,
                GUID_ContainerFormatWebp => Source::WebP,
                GUID_ContainerFormatBmp | GUID_ContainerFormatGif | GUID_ContainerFormatIco | GUID_ContainerFormatTiff
                | GUID_ContainerFormatDds if !is_raw(path) => Source::Graphic,
                _ => Source::Photo,
            };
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

            let turn = Mat::exif(orient);
            let target = if full { (w, h) } else { fit_down(w, h, turn.swaps(), screen) };
            let done = |px: Vec<u8>, size: (u32, u32), hdr: bool| {
                let img = Img::new(px, size.0 as usize, size.1 as usize);
                Ok(Loaded { img, full: (full_w, full_h), orient: turn, source, frames, hdr })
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
                    return done(px, (w, h), true);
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
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let (w, h) = target;
            let mut px = vec![0u8; w as usize * h as usize * 4];
            conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
            done(px, (w, h), false)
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
