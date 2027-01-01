//! Aufnahmedatum moeglichst ohne Umweg ueber Windows direkt aus den Dateikoepfen lesen.
use crate::decode::wide;
use std::fs::File;
use std::io::{Read};
use std::path::{Path};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_Photo_DateTaken;
use windows::Win32::System::Time::*;
use windows::Win32::UI::Shell::*;

pub fn read(p: &Path) -> Option<u64> {
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => exif(&head(p, 128 << 10)?),
        "png" | "gif" | "bmp" | "dib" | "ico" | "dds" | "mkv" | "webm" | "avi" | "wmv" | "asf" | "mpg" | "mpeg"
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

pub fn local(t: u64) -> Option<SYSTEMTIME> {
    let ft = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    let (mut utc, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut l).ok()?;
    }
    Some(l)
}

fn from_windows(p: &Path) -> Option<u64> {
    unsafe {
        let w = wide(&crate::long::brief(p));
        let i: IShellItem2 = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        i.GetFileTime(&PKEY_Photo_DateTaken).ok().map(ticks).filter(|&t| t > 0)
    }
}

