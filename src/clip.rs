//! Zwischenablage und "Oeffnen mit".
use crate::decode::{swapped, wide, Decoder, Raw};
use crate::lang::tr;
use crate::shell::Kind;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

// ---------- Zwischenablage ----------

/// Laufende Kopien und Loeschvorgaenge. Beendet man Flick sofort danach, wird darauf noch kurz gewartet.
static BUSY: AtomicUsize = AtomicUsize::new(0);

/// Solange es lebt, wartet das Beenden darauf.
pub struct Busy;

impl Busy {
    pub fn new() -> Busy {
        BUSY.fetch_add(1, Ordering::SeqCst);
        Busy
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn finish() {
    let t = Instant::now();
    while BUSY.load(Ordering::SeqCst) > 0 && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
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

pub fn copy_text(t: &str) -> Result<()> {
    let b = t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    unsafe { put(&[(CF_UNICODETEXT, b)]) }
}

/// Text aus der Zwischenablage, bis zum ersten Nullzeichen.
pub fn get_text() -> Vec<u16> {
    let read = || unsafe {
        let h = HGLOBAL(GetClipboardData(CF_UNICODETEXT).ok()?.0);
        let p = GlobalLock(h) as *const u16;
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p, GlobalSize(h) / 2).iter().copied().take_while(|c| *c != 0).collect();
        let _ = GlobalUnlock(h);
        Some(v)
    };
    unsafe {
        if OpenClipboard(None).is_err() {
            return vec![];
        }
        let v = read();
        let _ = CloseClipboard();
        v.unwrap_or_default()
    }
}

/// Kopiert die Datei selbst, so wie Strg+C im Explorer.
pub fn copy_file(path: &Path) -> Result<()> {
    unsafe {
        let effect = RegisterClipboardFormatW(w!("Preferred DropEffect"));
        put(&[(CF_HDROP, drop_files(path)), (effect, 1u32.to_le_bytes().to_vec())])
    }
}

/// DROPFILES-Kopf (20 Bytes, Unicode), danach der Pfad mit doppelter Null am Ende.
fn drop_files(path: &Path) -> Vec<u8> {
    let mut b: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    b.extend(wide(path).iter().chain(&[0]).flat_map(|c| c.to_le_bytes()));
    b
}

/// Kopiert das Bild in voller Aufloesung. Das Dekodieren laeuft nebenher, das Ergebnis meldet WM_COPIED.
pub fn copy_image(cache: &'static crate::cache::Cache, path: PathBuf, frame: Option<std::sync::Arc<crate::anim::Frame>>, hwnd: usize) {
    let busy = Busy::new();
    std::thread::spawn(move || {
        let r = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            Decoder::new(&cache.dev)
                .and_then(|d| d.pixels(&path, Kind::Image, cache.screen, true))
                .and_then(|mut r| {
                    // Bei Animationen das gerade gezeigte Bild.
                    if let Some(f) = frame.filter(|f| f.px.len() == r.px.len()) {
                        r.px = f.px.clone();
                    }
                    put(&[(CF_DIB, dib(&r))])
                })
        };
        crate::log(|| format!("Bild kopiert: {r:?}"));
        drop(busy);
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as _)), crate::WM_COPIED, WPARAM(r.is_ok() as usize), LPARAM(0));
        }
    });
}

/// Aufrecht gedreht, 24 Bit, Zeilen von unten nach oben: das versteht jedes Programm. Transparenz wird weiss.
fn dib(r: &Raw) -> Vec<u8> {
    let (w, h) = (r.w as usize, r.h as usize);
    let (ow, oh) = if swapped(r.orient) { (h, w) } else { (w, h) };
    let stride = (ow * 3 + 3) & !3;
    let head = BITMAPINFOHEADER {
        biSize: 40,
        biWidth: ow as i32,
        biHeight: oh as i32,
        biPlanes: 1,
        biBitCount: 24,
        biCompression: BI_RGB.0,
        biSizeImage: (stride * oh) as u32,
        ..Default::default()
    };
    let mut out = vec![0u8; 40 + stride * oh];
    unsafe { std::ptr::copy_nonoverlapping(&head as *const _ as *const u8, out.as_mut_ptr(), 40) };
    for (row, line) in out[40..].chunks_exact_mut(stride).enumerate() {
        let y = oh - 1 - row;
        for (x, d) in line.chunks_exact_mut(3).take(ow).enumerate() {
            let (sx, sy) = match r.orient {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => (x, y),
            };
            let p = &r.px[(sy * w + sx) * 4..][..4];
            for c in 0..3 {
                d[c] = p[c].saturating_add(255 - p[3]);
            }
        }
    }
    out
}

// ---------- Oeffnen mit ----------

struct Open {
    menu: HMENU,
    path: PathBuf,
    apps: Option<Vec<IAssocHandler>>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

/// Merkt sich das Untermenue. Gefuellt wird es erst beim Aufklappen, damit das Kontextmenue sofort da ist.
pub fn prepare(menu: HMENU, path: PathBuf) {
    OPEN.with(|o| *o.borrow_mut() = Some(Open { menu, path, apps: None }));
}

/// Aus WM_INITMENUPOPUP. Fragt Windows nach den Programmen fuer diesen Dateityp.
pub unsafe fn fill(menu: HMENU, first: usize, other: usize) {
    // Nicht ausgeliehen bleiben, waehrend Windows antwortet: dabei koennen weitere Nachrichten eintreffen.
    let path = OPEN.with(|o| o.borrow().as_ref().filter(|o| o.menu == menu && o.apps.is_none()).map(|o| o.path.clone()));
    let Some(path) = path else { return };
    let t = Instant::now();
    let apps = handlers(&path);
    let _ = DeleteMenu(menu, 0, MF_BYPOSITION);
    for (i, (name, _)) in apps.iter().enumerate() {
        // & waere in Menues ein Tastenkuerzel.
        let _ = AppendMenuW(menu, MF_STRING, first + i, &HSTRING::from(name.replace('&', "&&")));
    }
    if !apps.is_empty() {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    }
    let _ = AppendMenuW(menu, MF_STRING, other, &HSTRING::from(tr("Andere App auswählen …")));
    crate::log(|| format!("Oeffnen mit: {:?} in {:?}", apps.iter().map(|a| &a.0).collect::<Vec<_>>(), t.elapsed()));
    OPEN.with(|o| {
        if let Some(o) = o.borrow_mut().as_mut() {
            o.apps = Some(apps.into_iter().map(|a| a.1).collect());
        }
    });
}

unsafe fn text(p: PWSTR) -> String {
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as _));
    s
}

unsafe fn handlers(path: &Path) -> Vec<(String, IAssocHandler)> {
    let mut v: Vec<(String, IAssocHandler)> = Vec::new();
    let ext = HSTRING::from(format!(".{}", path.extension().unwrap_or_default().to_string_lossy()));
    let Ok(all) = SHAssocEnumHandlers(&ext, ASSOC_FILTER_RECOMMENDED) else { return v };
    while v.len() < 30 {
        let (mut h, mut n) = ([None], 0);
        if all.Next(&mut h, Some(&mut n)).is_err() || n == 0 {
            break;
        }
        let Some(h) = h[0].take() else { break };
        let exe = h.GetName().map(|p| text(p)).unwrap_or_default().to_lowercase();
        let name = h.GetUIName().map(|p| text(p)).unwrap_or_default();
        // Flick selbst hat hier nichts verloren.
        if name.is_empty() || exe.ends_with("\\flick.exe") || v.iter().any(|x| x.0 == name) {
            continue;
        }
        v.push((name, h));
    }
    v
}

/// Startet das i-te Programm aus dem Untermenue.
pub unsafe fn open_with(i: usize) -> Result<()> {
    let found = OPEN.with(|o| {
        let o = o.borrow();
        let o = o.as_ref()?;
        Some((o.path.clone(), o.apps.as_ref()?.get(i)?.clone()))
    });
    let (path, app) = found.ok_or(Error::from(E_FAIL))?;
    let p = wide(&crate::long::brief(&path));
    let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None)?;
    let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
    app.Invoke(&data)
}

/// Der Windows-Dialog mit allen Programmen.
pub unsafe fn open_dialog(hwnd: HWND, path: &Path) -> Result<()> {
    let p = wide(&crate::long::brief(path));
    let info = OPENASINFO { pcszFile: PCWSTR(p.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC };
    SHOpenWithDialog(Some(hwnd), &info)
}

pub fn done() {
    OPEN.with(|o| *o.borrow_mut() = None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_ist_aufrecht_und_deckend() {
        // 2x1: links rot, rechts halb durchsichtiges Schwarz (vormultipliziert)
        let px = vec![0, 0, 255, 255, 0, 0, 0, 128];
        let raw = |orient| Raw { px: px.clone(), w: 2, h: 1, full_w: 2, full_h: 1, orient, moving: None, hdr: None };
        let b = dib(&raw(1));
        assert_eq!(b.len(), 40 + 8);
        assert_eq!(&b[40..46], [0, 0, 255, 127, 127, 127]);
        // Orientierung 6: im Uhrzeigersinn gedreht, links wird oben. Unterste Zeile kommt zuerst.
        let b = dib(&raw(6));
        assert_eq!(i32::from_le_bytes(b[4..8].try_into().unwrap()), 1);
        assert_eq!(i32::from_le_bytes(b[8..12].try_into().unwrap()), 2);
        assert_eq!((&b[40..43], &b[44..47]), (&[127, 127, 127][..], &[0, 0, 255][..]));
        // Orientierung 8: gegen den Uhrzeigersinn, links wird unten.
        assert_eq!(&dib(&raw(8))[40..43], [0, 0, 255]);
        assert_eq!(&dib(&raw(3))[40..46], [127, 127, 127, 0, 0, 255]);
    }

    #[test]
    fn dateiliste() {
        let b = drop_files(Path::new("C:\\ä.jpg"));
        assert_eq!(b[0], 20);
        assert_eq!(b.len(), 20 + (8 + 2) * 2);
        assert!(b.ends_with(&[0, 0, 0, 0]));
    }
}
