//! Aufnahmedatum moeglichst ohne Umweg ueber Windows direkt aus den Dateikoepfen lesen.
use crate::decode::wide;
use crate::shell::Item;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_Photo_DateTaken;
use windows::Win32::System::Com::*;
use windows::Win32::System::Time::*;
use windows::Win32::UI::Shell::*;

static CACHE: Mutex<Option<HashMap<(PathBuf, u64), u64>>> = Mutex::new(None);

/// Ergaenzt `taken` bei allen Eintraegen. 0 heisst unbekannt, dann gilt das Aenderungsdatum.
pub fn fill(items: &mut [Item]) {
    let known = CACHE.lock().unwrap().take().unwrap_or_default();
    for it in items.iter_mut() {
        it.taken = known.get(&(it.path.clone(), it.mtime)).copied();
    }
    let open: Vec<usize> = (0..items.len()).filter(|&i| items[i].taken.is_none()).collect();
    let next = AtomicUsize::new(0);
    let shared: &[Item] = items;
    let found: Vec<(usize, u64)> = std::thread::scope(|s| {
        let work = || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut out = vec![];
            while let Some(&i) = open.get(next.fetch_add(1, Ordering::Relaxed)) {
                out.push((i, read(&shared[i].path).unwrap_or(0)));
            }
            out
        };
        let n = 4.min(open.len());
        let hs: Vec<_> = (0..n).map(|_| s.spawn(work)).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    for (i, t) in found {
        items[i].taken = Some(t);
    }
    let mut known = known;
    known.extend(items.iter().map(|i| ((i.path.clone(), i.mtime), i.taken.unwrap_or(0))));
    *CACHE.lock().unwrap() = Some(known);
}

pub fn read(p: &Path) -> Option<u64> {
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" | "mov" | "3gp" | "3g2" => mp4(p),
        "jpg" | "jpeg" | "jpe" | "jfif" => exif(&head(p, 128 << 10)?),
        "png" | "apng" | "gif" | "bmp" | "dib" | "ico" | "dds" | "mkv" | "webm" | "avi" | "wmv" | "asf" | "mpg" | "mpeg"
        | "ts" | "m2ts" | "mts" => None,
        _ => exif(&head(p, 256 << 10)?).or_else(|| from_windows(p)),
    }
}

pub fn head(p: &Path, n: u64) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    File::open(p).ok()?.take(n).read_to_end(&mut v).ok()?;
    Some(v)
}

/// Sucht den TIFF-Block mit den EXIF-Angaben.
pub fn tiff(d: &[u8]) -> Option<&[u8]> {
    let tiff = |s: &[u8]| s.starts_with(b"II*\0") || s.starts_with(b"MM\0*");
    if tiff(d) {
        return Some(d);
    }
    let i = d.windows(10).position(|w| &w[..6] == b"Exif\0\0" && tiff(&w[6..]))?;
    Some(&d[i + 6..])
}

/// Sucht die EXIF-Angaben und liest DateTimeOriginal.
pub fn exif(d: &[u8]) -> Option<u64> {
    let t = tiff(d)?;
    let le = t[0] == b'I';
    let u16_ = |o: usize| {
        let b: [u8; 2] = t.get(o..o + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_ = |o: usize| {
        let b: [u8; 4] = t.get(o..o + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
    };
    let find = |ifd: usize, tag: u16| {
        (0..u16_(ifd)? as usize).map(|i| ifd + 2 + i * 12).find(|&e| u16_(e) == Some(tag)).and_then(|e| u32_(e + 8))
    };
    let sub = find(u32_(4)?, 0x8769)?;
    let s = find(sub, 0x9003).or_else(|| find(sub, 0x9004))?;
    let s = std::str::from_utf8(t.get(s..s + 19)?).ok()?;
    let mut n = s.split([':', ' ']).map(|x| x.trim().parse::<u16>().ok());
    let mut g = || n.next().flatten();
    let local = SYSTEMTIME {
        wYear: g()?,
        wMonth: g()?,
        wDay: g()?,
        wHour: g()?,
        wMinute: g()?,
        wSecond: g()?,
        ..Default::default()
    };
    unsafe {
        let (mut utc, mut ft) = (SYSTEMTIME::default(), FILETIME::default());
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut ft).ok()?;
        Some(ticks(ft)).filter(|&t| t > 0)
    }
}

pub fn ticks(f: FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

fn local(t: u64) -> Option<SYSTEMTIME> {
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut utc, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut l).ok()?;
    }
    Some(l)
}

/// Datum und Uhrzeit: "17. März 2024, 14:05".
pub fn moment(t: u64) -> String {
    local(t).map_or(String::new(), |l| format!("{}, {}:{:02}", text(t), l.wHour, l.wMinute))
}

/// "17. März 2024" oder "17 March 2024" in Ortszeit.
pub fn text(t: u64) -> String {
    const M: [&str; 12] = [
        "Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November",
        "Dezember",
    ];
    const E: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
        "December",
    ];
    let Some(l) = local(t) else { return String::new() };
    let de = crate::lang::german();
    let m = (if de { M } else { E })[(l.wMonth as usize).clamp(1, 12) - 1];
    format!("{}{} {m} {}", l.wDay, if de { "." } else { "" }, l.wYear)
}

/// Erstellungszeit aus moov/mvhd.
fn mp4(p: &Path) -> Option<u64> {
    let mut f = File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    let (mut pos, mut end) = (0u64, len);
    for _ in 0..200 {
        if pos + 8 > end {
            return None;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 32];
        let n = f.read(&mut h).ok()?;
        let mut size = u32::from_be_bytes(h[..4].try_into().ok()?) as u64;
        let mut hdr = 8;
        if size == 1 {
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            hdr = 16;
        } else if size == 0 {
            size = end - pos;
        }
        match &h[4..8] {
            b"moov" => {
                end = end.min(pos + size);
                pos += hdr;
                continue;
            }
            b"mvhd" if n >= 24 => {
                let secs = if h[8] == 1 {
                    u64::from_be_bytes(h[12..20].try_into().ok()?)
                } else {
                    u32::from_be_bytes(h[12..16].try_into().ok()?) as u64
                };
                // Sekunden seit 1904 nach FILETIME (seit 1601). Viele Programme schreiben 0.
                return (secs > 2_082_844_800).then(|| secs.checked_add(9_561_628_800)?.checked_mul(10_000_000)).flatten();
            }
            _ => {}
        }
        if size < 8 {
            return None;
        }
        pos = pos.checked_add(size)?;
    }
    None
}

fn from_windows(p: &Path) -> Option<u64> {
    unsafe {
        let w = wide(&crate::long::brief(p));
        let i: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        i.GetFileTime(&PKEY_Photo_DateTaken).ok().map(ticks).filter(|&t| t > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(be: bool) -> Vec<u8> {
        let u16_ = |v: u16| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        let u32_ = |v: u32| if be { v.to_be_bytes() } else { v.to_le_bytes() };
        let mut t = if be { b"MM\0*".to_vec() } else { b"II*\0".to_vec() };
        t.extend(u32_(8));
        for (tag, ty, n, v) in [(0x8769u16, 4u16, 1u32, 26u32), (0x9003, 2, 20, 44)] {
            t.extend(u16_(1));
            t.extend(u16_(tag));
            t.extend(u16_(ty));
            t.extend(u32_(n));
            t.extend(u32_(v));
            t.extend(u32_(0));
        }
        t.extend(b"2024:05:17 12:30:45\0");
        let mut d = b"\xff\xd8\xff\xe1..Exif\0\0".to_vec();
        d.extend(t);
        d
    }

    #[test]
    fn liest_exif_in_beiden_byte_reihenfolgen() {
        let t = exif(&sample(false)).unwrap();
        assert_eq!(Some(t), exif(&sample(true)));
        // 17.05.2024 12:30:45 UTC, je nach Zeitzone des Rechners bis 14 h verschoben.
        assert!(t.abs_diff(133_604_226_450_000_000) <= 14 * 36_000_000_000);
    }

    #[test]
    fn kaputte_daten_stuerzen_nicht_ab() {
        let s = sample(false);
        for n in 0..s.len() {
            exif(&s[..n]);
            let mut k = s.clone();
            k[n] ^= 0xff;
            exif(&k);
        }
    }
}
