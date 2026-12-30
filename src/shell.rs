//! Dateiliste, Explorer-Reihenfolge, Einstellungen und Registrierung fuer "Oeffnen mit".
use crate::decode::wide;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Video,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    pub kind: Kind,
}

const IMAGES: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "dib", "webp", "tif", "tiff", "ico", "heic", "heif", "hif",
    "avif", "jxl", "jxr", "wdp", "dds",
];
const RAWS: &[&str] = &["dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "raf", "pef", "srw"];
const VIDEOS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "asf", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "3g2",
];

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_raw(p: &Path) -> bool {
    RAWS.contains(&ext(p).as_str())
}

pub fn item(p: PathBuf) -> Option<Item> {
    let e = ext(&p);
    let e = e.as_str();
    let kind = if IMAGES.contains(&e) || RAWS.contains(&e) {
        Kind::Image
    } else if VIDEOS.contains(&e) {
        Kind::Video
    } else {
        return None;
    };
    Some(Item { path: p, kind })
}

/// Alle Medien im Ordner, sortiert wie im Explorer nach Name (Bild2 vor Bild10).
pub fn folder_items(dir: &Path) -> Vec<Item> {
    let mut v: Vec<(Vec<u16>, Item)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| item(e.path()))
        .map(|i| (wide(Path::new(i.path.file_name().unwrap_or_default())), i))
        .collect();
    v.sort_by(|a, b| unsafe { StrCmpLogicalW(PCWSTR(a.0.as_ptr()), PCWSTR(b.0.as_ptr())) }.cmp(&0));
    v.into_iter().map(|x| x.1).collect()
}

/// Liest die sichtbare Reihenfolge aus dem Explorer-Fenster, aus dem geoeffnet wurde.
/// So gelten auch dort Sortierung nach Datum, Filter und Suchergebnisse.
pub fn explorer_items(origin: usize, file: &Path) -> Option<Vec<Item>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wins: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        for i in 0..wins.Count().ok()? {
            // Einzelne Plaetze koennen leer sein, dann einfach weiter.
            let Ok(disp) = wins.Item(&VARIANT::from(i)) else { continue };
            let Ok(app) = disp.cast::<IWebBrowserApp>() else { continue };
            if app.HWND().map(|h| h.0 as usize).unwrap_or(0) != origin {
                continue;
            }
            if let Some(v) = view_items(&disp) {
                if v.iter().any(|i| i.path == file) {
                    return Some(v);
                }
            }
        }
        None
    }
}

unsafe fn view_items(disp: &IDispatch) -> Option<Vec<Item>> {
    let sp: windows::Win32::System::Com::IServiceProvider = disp.cast().ok()?;
    let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser).ok()?;
    let view: IFolderView = browser.QueryActiveShellView().ok()?.cast().ok()?;
    let arr: IShellItemArray = view.Items(_SVGIO(SVGIO_ALLVIEW.0 | SVGIO_FLAG_VIEWORDER.0)).ok()?;
    let n = arr.GetCount().ok()?;
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let Ok(si) = arr.GetItemAt(i) else { continue };
        let Ok(name) = si.GetDisplayName(SIGDN_FILESYSPATH) else { continue };
        let s = name.to_string();
        CoTaskMemFree(Some(name.0 as _));
        if let Some(it) = s.ok().and_then(|s| item(PathBuf::from(s))) {
            out.push(it);
        }
    }
    Some(out)
}

pub fn pick_file() -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let pat: Vec<String> = IMAGES.iter().chain(RAWS).chain(VIDEOS).map(|e| format!("*.{e}")).collect();
        let pat = HSTRING::from(pat.join(";"));
        let spec = [Common::COMDLG_FILTERSPEC { pszName: w!("Fotos und Videos"), pszSpec: PCWSTR(pat.as_ptr()) }];
        d.SetFileTypes(&spec).ok()?;
        d.Show(None).ok()?;
        let n = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = n.to_string().ok();
        CoTaskMemFree(Some(n.0 as _));
        s.map(PathBuf::from)
    }
}

const KEY: PCWSTR = w!("Software\\Flick");

pub fn get_setting(name: PCWSTR, default: u32) -> u32 {
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, KEY, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n))
    };
    if r == ERROR_SUCCESS { v } else { default }
}

pub fn set_setting(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_DWORD.0, Some(&v as *const _ as _), 4);
    }
}

fn set_str(key: &str, name: &str, val: &str) -> bool {
    let (k, n, v) = (HSTRING::from(key), HSTRING::from(name), wide(Path::new(val)));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2) == ERROR_SUCCESS
    }
}

/// Traegt Flick nur fuer den aktuellen Benutzer als moegliche Standard-App ein.
pub fn register() {
    let exe = std::env::current_exe().unwrap_or_default().display().to_string();
    let cmd = format!("\"{exe}\" \"%1\"");
    let mut ok = set_str("Software\\Classes\\Flick.Media", "", "Foto/Video")
        & set_str("Software\\Classes\\Flick.Media\\shell\\open\\command", "", &cmd)
        & set_str("Software\\Classes\\Applications\\flick.exe\\shell\\open\\command", "", &cmd)
        & set_str("Software\\Flick\\Capabilities", "ApplicationName", "Flick")
        & set_str("Software\\Flick\\Capabilities", "ApplicationDescription", "Schneller Foto- und Video-Viewer")
        & set_str("Software\\RegisteredApplications", "Flick", "Software\\Flick\\Capabilities");
    for e in IMAGES.iter().chain(RAWS).chain(VIDEOS) {
        ok &= set_str("Software\\Flick\\Capabilities\\FileAssociations", &format!(".{e}"), "Flick.Media");
        ok &= set_str(&format!("Software\\Classes\\.{e}\\OpenWithProgids"), "Flick.Media", "");
    }
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        if ok {
            ShellExecuteW(None, w!("open"), w!("ms-settings:defaultapps?registeredAppUser=Flick"), None, None, SW_SHOWNORMAL);
        } else {
            MessageBoxW(None, w!("Die Registrierung ist fehlgeschlagen."), w!("Flick"), MB_ICONERROR);
        }
    }
}

pub fn unregister() {
    unsafe {
        for e in IMAGES.iter().chain(RAWS).chain(VIDEOS) {
            let k = HSTRING::from(format!("Software\\Classes\\.{e}\\OpenWithProgids"));
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &k, w!("Flick.Media"));
        }
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, w!("Software\\RegisteredApplications"), w!("Flick"));
        for k in [w!("Software\\Classes\\Flick.Media"), w!("Software\\Classes\\Applications\\flick.exe"), KEY] {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, k);
        }
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        MessageBoxW(None, w!("Flick wurde abgemeldet. Die Datei flick.exe kann jetzt gel\u{f6}scht werden."), w!("Flick"), MB_ICONINFORMATION);
    }
}
