//! Dateien mit sehr langem Pfad. Viele Teile von Windows kennen nur Pfade bis 260 Zeichen, und die Freigabe fuer
//! laengere ist ab Werk abgeschaltet. Darum oeffnet Flick solche Dateien selbst und reicht nur den Inhalt weiter.
use crate::decode::wide;
use std::fs::File;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;

/// Ab hier wird es fuer Ordner eng, Dateien duerften noch etwas laenger sein.
const LIMIT: usize = 240;

pub fn is_long(p: &Path) -> bool {
    p.as_os_str().encode_wide().count() >= LIMIT
}

/// Schreibweise ohne Laengengrenze. Dateifunktionen verstehen sie, die Shell nicht.
pub fn exact(p: &Path) -> PathBuf {
    let s = p.as_os_str();
    let w: Vec<u16> = s.encode_wide().collect();
    let starts = |t: &str| w.len() >= t.len() && t.bytes().zip(&w).all(|(a, &b)| a as u16 == b);
    if !is_long(p) || starts(r"\\?\") || starts(r"\\.\") {
        return p.into();
    }
    let (pre, rest) = if starts(r"\\") { (r"\\?\UNC\", &w[2..]) } else { (r"\\?\", &w[..]) };
    let mut out: Vec<u16> = pre.encode_utf16().collect();
    out.extend(rest);
    std::ffi::OsString::from_wide(&out).into()
}

/// Gegenstueck zu exact.
fn plain(w: &[u16]) -> PathBuf {
    let cut = |t: &str| w.len() >= t.len() && t.bytes().zip(w).all(|(a, &b)| a as u16 == b);
    if cut(r"\\?\UNC\") {
        let mut v: Vec<u16> = r"\\".encode_utf16().collect();
        v.extend(&w[8..]);
        return std::ffi::OsString::from_wide(&v).into();
    }
    std::ffi::OsString::from_wide(if cut(r"\\?\") { &w[4..] } else { w }).into()
}

fn convert(p: &Path, f: impl Fn(PCWSTR, &mut [u16]) -> u32) -> Option<PathBuf> {
    let w = wide(p);
    let mut buf = vec![0u16; 1 << 15];
    let n = f(PCWSTR(w.as_ptr()), &mut buf) as usize;
    (n > 0 && n < buf.len()).then(|| plain(&buf[..n]))
}

/// Fuer die Shell: bei langen Pfaden die kurzen 8.3-Namen, falls das Laufwerk welche hat.
pub fn brief(p: &Path) -> PathBuf {
    if !is_long(p) {
        return p.into();
    }
    convert(&exact(p), |a, b| unsafe { GetShortPathNameW(a, Some(b)) }).unwrap_or_else(|| p.into())
}

/// Der Explorer uebergibt lange Pfade manchen Programmen in 8.3-Namen. Hier wieder ausgeschrieben.
pub fn written_out(p: PathBuf) -> PathBuf {
    if !p.as_os_str().encode_wide().any(|c| c == b'~' as u16) {
        return p;
    }
    // Ausgeschrieben kann der Pfad lang sein, deshalb immer in der Schreibweise ohne Grenze fragen.
    let s = p.as_os_str().to_string_lossy();
    let ask = if s.starts_with(r"\\") { p.clone() } else { PathBuf::from(format!(r"\\?\{s}")) };
    convert(&ask, |a, b| unsafe { GetLongPathNameW(a, Some(b)) }).unwrap_or(p)
}

/// Selbst geoeffnete Datei zum Lesen fuer Windows.
#[implement(IStream)]
struct Stream {
    file: Arc<File>,
    len: u64,
    pos: Mutex<u64>,
}

pub fn stream(p: &Path) -> Result<IStream> {
    let file = File::open(p).map_err(|e| Error::from(WIN32_ERROR(e.raw_os_error().unwrap_or(1) as u32)))?;
    let len = file.metadata().map_or(0, |m| m.len());
    Ok(Stream { file: Arc::new(file), len, pos: Mutex::new(0) }.into())
}

/// Dasselbe fuer Media Foundation. Von dem Namen bekommt es nur die Endung zu sehen.
pub fn bytes(p: &Path) -> Result<(IMFByteStream, BSTR)> {
    let s = unsafe { MFCreateMFByteStreamOnStream(&stream(p)?)? };
    let name = HSTRING::from(format!("video.{}", p.extension().unwrap_or_default().to_string_lossy()));
    if let Ok(a) = s.cast::<IMFAttributes>() {
        unsafe {
            let _ = a.SetString(&MF_BYTESTREAM_ORIGIN_NAME, &name);
        }
    }
    Ok((s, BSTR::from_wide(&name)))
}

/// Liest ein Video, auch eines mit langem Pfad.
pub fn reader(p: &Path, a: Option<&IMFAttributes>) -> Result<IMFSourceReader> {
    unsafe {
        if is_long(p) {
            return MFCreateSourceReaderFromByteStream(&bytes(p)?.0, a);
        }
        let w = wide(p);
        MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), a)
    }
}

impl ISequentialStream_Impl for Stream_Impl {
    fn Read(&self, to: *mut std::ffi::c_void, n: u32, done: *mut u32) -> HRESULT {
        if to.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, n as usize) };
        let mut pos = self.pos.lock().unwrap();
        let mut got = 0;
        let mut r = S_OK;
        while got < out.len() {
            match self.file.seek_read(&mut out[got..], *pos) {
                Ok(0) => break,
                Ok(k) => {
                    got += k;
                    *pos += k as u64;
                }
                Err(e) => {
                    r = WIN32_ERROR(e.raw_os_error().unwrap_or(30) as u32).to_hresult();
                    break;
                }
            }
        }
        if !done.is_null() {
            unsafe { *done = got as u32 };
        }
        r
    }

    fn Write(&self, _: *const std::ffi::c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for Stream_Impl {
    fn Seek(&self, by: i64, from: STREAM_SEEK, now: *mut u64) -> Result<()> {
        let mut pos = self.pos.lock().unwrap();
        let base = match from {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *pos,
            STREAM_SEEK_END => self.len,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        *pos = base.checked_add_signed(by).ok_or(Error::from(STG_E_INVALIDFUNCTION))?;
        if !now.is_null() {
            unsafe { *now = *pos };
        }
        Ok(())
    }

    fn Stat(&self, to: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if to.is_null() {
            return Err(STG_E_INVALIDPOINTER.into());
        }
        unsafe { to.write(STATSTG { r#type: STGTY_STREAM.0 as u32, cbSize: self.len, ..Default::default() }) };
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        let pos = Mutex::new(*self.pos.lock().unwrap());
        Ok(Stream { file: self.file.clone(), len: self.len, pos }.into())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }
    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }
    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schreibweise() {
        let x = "x".repeat(250);
        assert_eq!(exact(Path::new(r"C:\kurz\a.jpg")), PathBuf::from(r"C:\kurz\a.jpg"));
        assert_eq!(exact(Path::new(&format!(r"C:\{x}\a.jpg"))), PathBuf::from(format!(r"\\?\C:\{x}\a.jpg")));
        let net = PathBuf::from(format!(r"\\nas\{x}\a.jpg"));
        let e = exact(&net);
        assert_eq!(e, PathBuf::from(format!(r"\\?\UNC\nas\{x}\a.jpg")));
        assert_eq!(exact(&e), e);
        assert_eq!(plain(&e.as_os_str().encode_wide().collect::<Vec<_>>()), net);
        assert_eq!(written_out(PathBuf::from(r"C:\gibt~es\nicht.jpg")), PathBuf::from(r"C:\gibt~es\nicht.jpg"));
    }

    #[test]
    fn liest_lange_pfade() {
        let d = std::env::temp_dir().join(format!("flick-lang-{}", std::process::id()));
        let sub = d.join("x".repeat(200));
        std::fs::create_dir_all(&sub).unwrap();
        let f = sub.join(format!("{}.bin", "y".repeat(100)));
        std::fs::write(&f, b"0123456789").unwrap();
        assert!(is_long(&f));
        let s = stream(&f).unwrap();
        let (mut b, mut n, mut at) = ([0u8; 8], 0, 0);
        unsafe {
            s.Seek(-4, STREAM_SEEK_END, Some(&mut at)).unwrap();
            assert_eq!(at, 6);
            s.Read(b.as_mut_ptr() as _, 8, Some(&mut n)).ok().unwrap();
            assert_eq!((n, &b[..4]), (4, &b"6789"[..]));
            s.Read(b.as_mut_ptr() as _, 8, Some(&mut n)).ok().unwrap();
            assert_eq!(n, 0);
        }
        assert!(stream(&sub.join("fehlt")).is_err());
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }
}
