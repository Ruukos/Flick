//! Das fertige Bild in die Zwischenablage.
use crate::ops::{self, Img};
use crate::save::{encode, Format};
use std::time::Duration;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CF_DIB: u32 = 8;

/// Als Bitmap, das versteht jedes Programm. Durchsichtige Bilder zusaetzlich als PNG, sonst wuerde der Grund ueberall weiss.
pub fn copy(mut img: Img) -> std::result::Result<(), String> {
    let mut all = vec![];
    if !img.opaque {
        let png = encode(img.clone(), Format::Png, 0)?;
        all.push((unsafe { RegisterClipboardFormatW(w!("PNG")) }, png));
        ops::flatten(&mut img);
    }
    all.push((CF_DIB, dib(&img)));
    drop(img);
    unsafe { put(&all) }.map_err(|e| e.message())
}

/// 24 Bit, Zeilen von unten nach oben.
fn dib(i: &Img) -> Vec<u8> {
    let stride = (i.w * 3 + 3) & !3;
    let head = BITMAPINFOHEADER {
        biSize: 40,
        biWidth: i.w as i32,
        biHeight: i.h as i32,
        biPlanes: 1,
        biBitCount: 24,
        biCompression: BI_RGB.0,
        biSizeImage: (stride * i.h) as u32,
        ..Default::default()
    };
    let mut out = vec![0u8; 40 + stride * i.h];
    unsafe { std::ptr::copy_nonoverlapping(&head as *const _ as *const u8, out.as_mut_ptr(), 40) };
    ops::rows(&mut out[40..], stride, |row, line| {
        let s = &i.px[(i.h - 1 - row) * i.w * 4..][..i.w * 4];
        for (d, s) in line.chunks_exact_mut(3).zip(s.chunks_exact(4)) {
            d.copy_from_slice(&s[..3]);
        }
    });
    out
}

unsafe fn global(b: &[u8]) -> Result<HANDLE> {
    let h = GlobalAlloc(GMEM_MOVEABLE, b.len())?;
    let p = GlobalLock(h);
    if p.is_null() {
        return Err(Error::from_thread());
    }
    std::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len());
    let _ = GlobalUnlock(h);
    Ok(HANDLE(h.0))
}

/// Ersetzt den Inhalt der Zwischenablage. Ein eigenes unsichtbares Fenster ist der Besitzer, damit das
/// auch dann klappt, wenn das Hauptfenster gerade geschlossen wird.
unsafe fn put(formats: &[(u32, Vec<u8>)]) -> Result<()> {
    let h = CreateWindowExW(
        WINDOW_EX_STYLE(0), w!("STATIC"), None, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None,
    )?;
    let go = || -> Result<()> {
        // Andere Programme halten die Zwischenablage oft fuer ein paar Millisekunden fest.
        let mut n = 0;
        while let Err(e) = OpenClipboard(Some(h)) {
            n += 1;
            if n > 25 {
                return Err(e);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let r = EmptyClipboard().and_then(|_| {
            formats.iter().try_for_each(|(f, b)| SetClipboardData(*f, Some(global(b)?)).map(|_| ()))
        });
        let _ = CloseClipboard();
        r
    };
    let r = go();
    let _ = DestroyWindow(h);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_steht_auf_dem_kopf() {
        let b = dib(&Img::new(vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255], 2, 2));
        assert_eq!(b.len(), 40 + 16);
        assert_eq!(b[40..], [7, 8, 9, 10, 11, 12, 0, 0, 1, 2, 3, 4, 5, 6, 0, 0]);
    }

    #[test]
    fn landet_in_der_zwischenablage() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            copy(Img::new([10, 20, 30, 128].repeat(6), 3, 2)).unwrap();
            OpenClipboard(None).unwrap();
            let read = |f: u32| {
                let h = HGLOBAL(GetClipboardData(f).unwrap().0);
                let v = std::slice::from_raw_parts(GlobalLock(h) as *const u8, GlobalSize(h)).to_vec();
                let _ = GlobalUnlock(h);
                v
            };
            let (d, p) = (read(CF_DIB), read(RegisterClipboardFormatW(w!("PNG"))));
            let _ = CloseClipboard();
            // Halb durchsichtig auf Weiss.
            assert_eq!(d[40..43], [132, 137, 142]);
            assert!(p.starts_with(b"\x89PNG"));
        }
    }
}
