//! Schreibt das fertige Bild: erst in eine neue Datei daneben, dann an die richtige Stelle.
use crate::decode::{wide, Decoder};
use crate::edits::Edits;
use crate::lang::tr;
use crate::long::exact;
use crate::meta::Meta;
use crate::ops::{self, Img};
use std::io::Write;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::VARIANT;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Jpg,
    Png,
    WebP,
}

pub const FORMATS: [(Format, &str); 3] = [(Format::Jpg, "JPG"), (Format::Png, "PNG"), (Format::WebP, "WebP")];

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `quality` von 1 bis 100, PNG ist immer verlustfrei.
pub fn encode(mut img: Img, f: Format, quality: u32) -> std::result::Result<Vec<u8>, String> {
    match f {
        Format::WebP => webp(&img, quality),
        Format::Png => wic(&img, None).map_err(text),
        Format::Jpg if img.w > 65535 || img.h > 65535 => Err(tr("Das Bild ist für dieses Format zu groß.").into()),
        Format::Jpg => {
            ops::flatten(&mut img);
            wic(&img, Some(quality)).map_err(text)
        }
    }
}

/// JPG oder PNG ueber Windows.
fn wic(img: &Img, quality: Option<u32>) -> Result<Vec<u8>> {
    let jpg = quality.is_some();
    unsafe {
        let wic = Decoder::new()?.wic;
        let mem = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        let enc = wic.CreateEncoder(if jpg { &GUID_ContainerFormatJpeg } else { &GUID_ContainerFormatPng }, std::ptr::null())?;
        enc.Initialize(&mem, WICBitmapEncoderNoCache)?;
        let (mut f, mut opt) = (None, None);
        enc.CreateNewFrame(&mut f, &mut opt)?;
        let f = f.ok_or(Error::from(E_FAIL))?;
        if let Some(o) = opt.as_ref().filter(|_| jpg) {
            let put = |name: PCWSTR, v: VARIANT| {
                let b = PROPBAG2 { pstrName: PWSTR(name.0 as _), ..Default::default() };
                if let Err(e) = o.Write(1, &b, &v) {
                    crate::log(|| format!("JPG-Option: {e}"));
                }
            };
            put(w!("ImageQuality"), VARIANT::from(quality.unwrap_or(95) as f32 / 100.0));
            // Volle Farbaufloesung, sonst verlieren rote Kanten Schaerfe.
            put(w!("JpegYCrCbSubsampling"), VARIANT::from(WICJpegYCrCbSubsampling444.0 as u8));
        }
        f.Initialize(opt.as_ref())?;
        let (w, h) = (img.w as u32, img.h as u32);
        f.SetSize(w, h)?;
        let want = if img.opaque { GUID_WICPixelFormat24bppBGR } else { GUID_WICPixelFormat32bppBGRA };
        let mut got = want;
        f.SetPixelFormat(&mut got)?;
        if got != want {
            return Err(E_FAIL.into());
        }
        // In Streifen, damit grosse Bilder nicht noch einmal ganz im Speicher liegen.
        let bytes = if img.opaque { 3 } else { 4 };
        let stride = (img.w * bytes + 3) & !3;
        for part in img.px.chunks(img.w * 4 * 64) {
            let lines = part.len() / (img.w * 4);
            let mut buf = vec![0u8; stride * lines];
            for (d, s) in buf.chunks_mut(stride).zip(part.chunks(img.w * 4)) {
                for (d, s) in d.chunks_exact_mut(bytes).zip(s.chunks_exact(4)) {
                    d.copy_from_slice(&s[..bytes]);
                }
            }
            f.WritePixels(lines as u32, stride as u32, &buf)?;
        }
        f.Commit()?;
        enc.Commit()?;
        let mut n = 0u64;
        mem.Seek(0, STREAM_SEEK_END, Some(&mut n))?;
        mem.Seek(0, STREAM_SEEK_SET, None)?;
        let mut out = vec![0u8; n as usize];
        for part in out.chunks_mut(1 << 26) {
            let mut got = 0;
            mem.Read(part.as_mut_ptr() as _, part.len() as u32, Some(&mut got)).ok()?;
            if got as usize != part.len() {
                return Err(E_FAIL.into());
            }
        }
        Ok(out)
    }
}

fn webp(img: &Img, quality: u32) -> std::result::Result<Vec<u8>, String> {
    if img.w > 16383 || img.h > 16383 {
        return Err(tr("WebP erlaubt höchstens 16383 Pixel je Seite.").into());
    }
    let mut p = std::ptr::null_mut();
    unsafe {
        let n = libwebp_sys::WebPEncodeBGRA(img.px.as_ptr(), img.w as i32, img.h as i32, img.w as i32 * 4, quality as f32, &mut p);
        if n == 0 || p.is_null() {
            return Err("WebP".into());
        }
        let v = std::slice::from_raw_parts(p, n).to_vec();
        libwebp_sys::WebPFree(p as _);
        Ok(v)
    }
}

/// "Foto (bearbeitet).jpg", bei Bedarf mit Nummer.
fn free_name(old: &Path, f: Format) -> PathBuf {
    let stem = old.file_stem().unwrap_or_default().to_string_lossy();
    let ext = match (f, old.extension()) {
        // Schreibweise des Originals behalten.
        (Format::Jpg, Some(e)) if ["jpg", "jpeg", "jpe", "jfif"].iter().any(|x| e.eq_ignore_ascii_case(x)) => e.to_string_lossy().into_owned(),
        (Format::Jpg, _) => "jpg".into(),
        (Format::Png, _) => "png".into(),
        (Format::WebP, _) => "webp".into(),
    };
    // Windows erlaubt 255 Zeichen je Name. Eine bearbeitete Kopie bekommt keinen zweiten Zusatz.
    let word = tr("bearbeitet");
    let stem = match stem.rfind(&format!(" ({word}")) {
        Some(i) if stem.ends_with(')') => stem[..i].to_string(),
        _ => stem.into_owned(),
    };
    let mut keep = String::new();
    for c in stem.chars() {
        if keep.encode_utf16().count() + c.len_utf16() > 225 {
            break;
        }
        keep.push(c);
    }
    (1..)
        .map(|n| old.with_file_name(if n == 1 { format!("{keep} ({word}).{ext}") } else { format!("{keep} ({word} {n}).{ext}") }))
        .find(|p| std::fs::symlink_metadata(exact(p)).is_err())
        .unwrap()
}

/// Wohin mit dem fertigen Bild?
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Goal {
    Copy,
    Replace,
    Clipboard,
}

pub struct Job {
    pub file: PathBuf,
    pub edits: Edits,
    pub meta: Meta,
    pub format: Format,
    pub quality: u32,
    pub goal: Goal,
}

/// Liefert die geschriebene Datei, bei der Zwischenablage die geoeffnete.
pub fn run(j: &Job, base: &Img) -> std::result::Result<PathBuf, String> {
    let t = std::time::Instant::now();
    let img = j.edits.render(base);
    let t1 = t.elapsed();
    if j.goal == Goal::Clipboard {
        let (w, h) = (img.w, img.h);
        crate::clip::copy(img)?;
        crate::log(|| format!("kopiert {w}x{h}, gerechnet {t1:?}, gesamt {:?}", t.elapsed()));
        return Ok(j.file.clone());
    }
    let replace = j.goal == Goal::Replace;
    let (size, opaque) = ((img.w as u32, img.h as u32), img.opaque);
    let private = j.edits.cropped() || !j.edits.areas.is_empty();
    let bytes = encode(img, j.format, j.quality)?;
    let bytes = j.meta.fitted(size, private).insert(bytes, size, opaque);
    let to = if replace { j.file.clone() } else { free_name(&j.file, j.format) };
    write(&to, &bytes, replace).map_err(text)?;
    crate::log(|| format!("gespeichert {}x{}, {} KB, gerechnet {t1:?}, gesamt {:?}", size.0, size.1, bytes.len() / 1024, t.elapsed()));
    Ok(to)
}

fn write(to: &Path, bytes: &[u8], replace: bool) -> std::io::Result<()> {
    let to = exact(to);
    if replace && std::fs::metadata(&to).is_ok_and(|m| m.permissions().readonly()) {
        return Err(std::io::Error::from_raw_os_error(ERROR_ACCESS_DENIED.0 as i32));
    }
    // Die Endung kennt Flick nicht, darum taucht die halbe Datei dort nicht auf.
    let tmp = exact(&to.with_file_name(format!("~flick-{}.tmp", std::process::id())));
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        let (a, b) = (wide(&to), wide(&tmp));
        let (a, b) = (PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()));
        unsafe {
            // ReplaceFile behaelt Erstellungsdatum und Rechte. Manche Netzlaufwerke koennen das nicht.
            if replace && ReplaceFileW(a, b, None, REPLACEFILE_IGNORE_MERGE_ERRORS, None, None).is_ok() {
                return Ok(());
            }
            let f = if replace { MOVEFILE_REPLACE_EXISTING } else { MOVE_FILE_FLAGS(0) };
            MoveFileExW(b, a, f).map_err(|_| std::io::Error::last_os_error())
        }
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::{Mat, Rect};

    fn photo(w: usize, h: usize) -> Img {
        let px = (0..w * h).flat_map(|i| [(i % w * 200 / w) as u8, (i / w * 200 / h) as u8, 120, 255]).collect();
        Img::new(px, w, h)
    }

    #[test]
    fn speichern_und_wieder_lesen() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        // Auch mit einem Pfad jenseits der 260 Zeichen.
        let top = std::env::temp_dir().join(format!("flick-image-{}", std::process::id()));
        let dir = top.join("x".repeat(150)).join("y".repeat(150));
        std::fs::create_dir_all(exact(&dir)).unwrap();
        let file = dir.join("Foto.JPG");
        let base = photo(300, 200);
        let meta = Meta { exif: Some(crate::meta::dated("2024:03:17 14:05:09")), ..Default::default() };
        let bytes = meta.insert(encode(base.clone(), Format::Jpg, 95).unwrap(), (300, 200), true);
        std::fs::write(exact(&file), &bytes).unwrap();
        let d = Decoder::new().unwrap();
        let l = d.load(&file, (100, 100), false).unwrap();
        assert_eq!((l.full, l.is_full(), l.img.w), ((300, 200), false, 100));
        let l = d.load(&file, (100, 100), true).unwrap();
        assert!(l.is_full());
        let mut edits = Edits::new(l.full, Mat::exif(1));
        edits.want = Rect::new(10.0, 10.0, 200.0, 100.0);
        let mut j = Job { file: file.clone(), edits, meta, format: Format::Jpg, quality: 95, goal: Goal::Copy };
        let a = run(&j, &l.img).unwrap();
        let b = run(&j, &l.img).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.extension().unwrap(), "JPG");
        // Kopie einer Kopie: kein doppelter Zusatz.
        let n = free_name(&a, Format::Png);
        assert!(!n.to_string_lossy().matches('(').nth(1).is_some(), "{n:?}");
        for f in [Format::Jpg, Format::Png] {
            j.format = f;
            let p = run(&j, &l.img).unwrap();
            let r = d.load(&p, (9999, 9999), true).unwrap();
            assert_eq!(r.full, (200, 100));
            let (x, y) = (&r.img.px[(50 * 200 + 100) * 4..][..3], &l.img.px[(60 * 300 + 110) * 4..][..3]);
            assert!(x.iter().zip(y).all(|(a, b)| a.abs_diff(*b) < 6), "{f:?} {x:?} {y:?}");
            let m = crate::meta::read(&std::fs::read(exact(&p)).unwrap());
            assert_eq!(crate::dates::exif(&m.exif.unwrap()), crate::dates::exif(&bytes));
        }
        j.format = Format::WebP;
        let p = run(&j, &l.img).unwrap();
        let w = std::fs::read(exact(&p)).unwrap();
        assert!(crate::meta::read(&w).exif.is_some());
        let (mut ww, mut wh) = (0, 0);
        let px = unsafe { libwebp_sys::WebPDecodeBGRA(w.as_ptr(), w.len(), &mut ww, &mut wh) };
        assert!(!px.is_null());
        assert_eq!((ww, wh), (200, 100));
        j.format = Format::Jpg;
        j.goal = Goal::Replace;
        assert_eq!(run(&j, &l.img).unwrap(), file);
        assert_eq!(d.load(&file, (9999, 9999), true).unwrap().full, (200, 100));
        let left = std::fs::read_dir(exact(&dir)).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).count();
        assert_eq!(left, 0);
        let _ = std::fs::remove_dir_all(exact(&top));
    }

    #[test]
    fn durchsichtiges_png() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let i = Img::new([10, 20, 30, 77].repeat(64), 8, 8);
        let v = encode(i, Format::Png, 0).unwrap();
        let p = std::env::temp_dir().join(format!("flick-a-{}.png", std::process::id()));
        std::fs::write(&p, v).unwrap();
        let l = Decoder::new().unwrap().load(&p, (99, 99), true).unwrap();
        assert_eq!(&l.img.px[..4], &[10, 20, 30, 77]);
        let _ = std::fs::remove_file(p);
    }
}
