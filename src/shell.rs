//! Dateiliste, Explorer-Reihenfolge, Einstellungen und Registrierung fuer "Oeffnen mit".
use crate::decode::wide;
use crate::lang::tr;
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
    /// Aenderungszeit als FILETIME.
    pub mtime: u64,
    pub size: u64,
    /// Aufnahmezeit, None = noch nicht gelesen, Some(0) = keine vorhanden.
    pub taken: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Taken,
    Modified,
    Name,
    Size,
    Type,
    Explorer,
}

pub const SORTS: [(SortKey, &str); 6] = [
    (SortKey::Taken, "Aufnahmedatum"),
    (SortKey::Modified, "Änderungsdatum"),
    (SortKey::Name, "Name"),
    (SortKey::Size, "Größe"),
    (SortKey::Type, "Typ"),
    (SortKey::Explorer, "Wie im Explorer"),
];

const IMAGES: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "gif", "bmp", "dib", "webp", "tif", "tiff", "ico", "heic", "heif", "hif",
    "avif", "jxl", "jxr", "wdp", "hdp", "dds",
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
    Some(Item { path: p, kind, mtime: 0, size: 0, taken: None })
}

/// Wie item, aber mit Zeit und Groesse von der Festplatte.
pub fn item_now(p: PathBuf) -> Option<Item> {
    use std::os::windows::fs::MetadataExt;
    let m = std::fs::metadata(&p).ok()?;
    Some(Item { mtime: m.last_write_time(), size: m.file_size(), ..item(p)? })
}

/// Alle Medien im Ordner, noch unsortiert. Zeit und Groesse liefert Windows beim Auflisten gratis mit.
pub fn folder_items(dir: &Path) -> Vec<Item> {
    use std::os::windows::fs::MetadataExt;
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let mut i = item(e.path())?;
            if let Ok(m) = e.metadata() {
                i.mtime = m.last_write_time();
                i.size = m.file_size();
            }
            Some(i)
        })
        .collect()
}

/// Bei gleichem Wert entscheidet immer der Name (Bild2 vor Bild10).
pub fn sort(items: &mut Vec<Item>, key: SortKey, desc: bool) {
    let mut v: Vec<(Vec<u16>, Item)> =
        items.drain(..).map(|i| (wide(Path::new(i.path.file_name().unwrap_or_default())), i)).collect();
    v.sort_by(|(an, a), (bn, b)| {
        let o = match key {
            SortKey::Taken => {
                let t = |i: &Item| i.taken.filter(|&t| t > 0).unwrap_or(i.mtime);
                t(a).cmp(&t(b))
            }
            SortKey::Modified => a.mtime.cmp(&b.mtime),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Type => ext(&a.path).cmp(&ext(&b.path)),
            SortKey::Name | SortKey::Explorer => std::cmp::Ordering::Equal,
        };
        let n = unsafe { StrCmpLogicalW(PCWSTR(an.as_ptr()), PCWSTR(bn.as_ptr())) }.cmp(&0);
        let o = o.then(n);
        if desc { o.reverse() } else { o }
    });
    items.extend(v.into_iter().map(|x| x.1));
}

/// Wie im Explorer: Bild2 vor Bild10.
pub fn sort_paths(v: &mut [PathBuf]) {
    v.sort_by_cached_key(|p| Natural(wide(Path::new(p.file_name().unwrap_or(p.as_os_str())))));
}

#[derive(PartialEq, Eq)]
struct Natural(Vec<u16>);

impl Ord for Natural {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        unsafe { StrCmpLogicalW(PCWSTR(self.0.as_ptr()), PCWSTR(o.0.as_ptr())) }.cmp(&0)
    }
}

impl PartialOrd for Natural {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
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

/// Neuer Stand eines Ordners in der Reihenfolge von `base`. Was es vorher noch nicht gab, kommt ans Ende.
pub fn merge(base: Vec<Item>, mut now: Vec<Item>, old: &[Item], dir: &Path) -> Vec<Item> {
    sort(&mut now, SortKey::Name, false);
    let mut left: std::collections::HashMap<PathBuf, Item> = now.iter().map(|i| (i.path.clone(), i.clone())).collect();
    // Suchergebnisse im Explorer koennen auch Dateien aus anderen Ordnern enthalten.
    let keep = |i: Item| left.remove(&i.path).or_else(|| (i.path.parent() != Some(dir)).then_some(i));
    let mut out: Vec<Item> = base.into_iter().filter_map(keep).collect();
    let known: std::collections::HashSet<&PathBuf> = old.iter().map(|i| &i.path).collect();
    out.extend(now.into_iter().filter(|i| left.contains_key(&i.path) && !known.contains(&i.path)));
    out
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
        let name = HSTRING::from(tr("Fotos und Videos"));
        let spec = [Common::COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(pat.as_ptr()) }];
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

/// Text aus den Einstellungen, leer wenn es ihn nicht gibt.
pub fn get_text(name: PCWSTR) -> String {
    let mut buf = [0u16; 1024];
    let mut n = size_of_val(&buf) as u32;
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, name, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut n)) };
    let len = if r == ERROR_SUCCESS { (n as usize / 2).saturating_sub(1) } else { 0 };
    String::from_utf16_lossy(&buf[..len])
}

pub fn set_text(name: PCWSTR, t: &str) {
    let v: Vec<u16> = t.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, KEY, name, REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2);
    }
}

fn set_str(key: &str, name: &str, val: &str) -> bool {
    let (k, n, v) = (HSTRING::from(key), HSTRING::from(name), wide(Path::new(val)));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &k, &n, REG_SZ.0, Some(v.as_ptr() as _), v.len() as u32 * 2) == ERROR_SUCCESS
    }
}

/// Ist Flick angemeldet, und zwar mit dieser Datei? None = gar nicht.
pub fn registered() -> Option<bool> {
    let mut buf = [0u16; 1024];
    let mut n = size_of_val(&buf) as u32;
    let k = w!("Software\\Classes\\Flick.Media\\shell\\open\\command");
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, k, None, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut n)) };
    let exe = std::env::current_exe().unwrap_or_default().display().to_string().to_lowercase();
    (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..n as usize / 2]).to_lowercase().starts_with(&format!("\"{exe}\"")))
}

/// Traegt Flick nur fuer den aktuellen Benutzer als moegliche Standard-App ein.
pub fn register() {
    let exe = std::env::current_exe().unwrap_or_default().display().to_string();
    let cmd = format!("\"{exe}\" \"%1\"");
    let mut ok = set_str("Software\\Classes\\Flick.Media", "", tr("Foto/Video"))
        & set_str("Software\\Classes\\Flick.Media\\shell\\open\\command", "", &cmd)
        & set_str("Software\\Classes\\Applications\\flick.exe\\shell\\open\\command", "", &cmd)
        & set_str("Software\\Flick\\Capabilities", "ApplicationName", "Flick")
        & set_str("Software\\Flick\\Capabilities", "ApplicationDescription", tr("Schneller Foto- und Video-Viewer"))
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
            MessageBoxW(None, &HSTRING::from(tr("Die Registrierung ist fehlgeschlagen.")), w!("Flick"), MB_ICONERROR);
        }
    }
}

/// Die Editoren gehoeren zu Flick, sind aber eigene Programme und liegen neben flick.exe.
pub const EDITORS: [&str; 2] = ["flick-image.exe", "flick-video.exe"];

/// Der Editor fuer diese Art von Datei, falls es ihn hier gibt.
pub fn editor(kind: Kind) -> Option<PathBuf> {
    let name = EDITORS[if kind == Kind::Video { 1 } else { 0 }];
    Some(std::env::current_exe().ok()?.with_file_name(name)).filter(|p| p.is_file())
}

/// Oeffnet die Datei im passenden Editor. Er bekommt den vollstaendigen Pfad und in FLICK_WINDOW den
/// Platz fuer sein Fenster: x,y,Breite,Hoehe in Bildschirmpixeln und normal, max oder full.
pub fn edit(kind: Kind, path: &Path, window: &str) -> Result<()> {
    let exe = editor(kind).ok_or(Error::from(ERROR_FILE_NOT_FOUND.to_hresult()))?;
    std::process::Command::new(exe).arg(path).env("FLICK_WINDOW", window).spawn()?;
    Ok(())
}

/// Oeffnet den Ordner im Explorer und markiert die Datei.
pub fn reveal(p: &Path) {
    let p = wide(&crate::long::brief(p));
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let pidl = ILCreateFromPathW(PCWSTR(p.as_ptr()));
        if !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
        }
    });
}

pub fn unregister() {
    // Die gewaehlte Sprache merken, bevor die Einstellungen weg sind.
    crate::lang::choice();
    unsafe {
        for e in IMAGES.iter().chain(RAWS).chain(VIDEOS) {
            let k = HSTRING::from(format!("Software\\Classes\\.{e}\\OpenWithProgids"));
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &k, w!("Flick.Media"));
        }
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, w!("Software\\RegisteredApplications"), w!("Flick"));
        for k in [w!("Software\\Classes\\Flick.Media"), w!("Software\\Classes\\Applications\\flick.exe"), KEY] {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, k);
        }
        crate::disk::remove();
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        MessageBoxW(None, &HSTRING::from(tr("Flick wurde abgemeldet. Die Datei flick.exe kann jetzt gelöscht werden.")), w!("Flick"), MB_ICONINFORMATION);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(key: SortKey, desc: bool) -> String {
        let mk = |n: &str, mtime, size, taken| Item { mtime, size, taken, ..item(PathBuf::from(n)).unwrap() };
        let mut v = vec![
            mk("Bild10.jpg", 10, 5, Some(50)),
            mk("Bild2.png", 30, 9, Some(0)),
            mk("Bild1.mp4", 20, 5, Some(40)),
        ];
        sort(&mut v, key, desc);
        let n: Vec<_> = v.iter().map(|i| i.path.file_stem().unwrap().to_string_lossy()[4..].to_string()).collect();
        n.join(" ")
    }

    #[test]
    fn sortierungen() {
        assert_eq!(order(SortKey::Name, false), "1 2 10");
        assert_eq!(order(SortKey::Name, true), "10 2 1");
        assert_eq!(order(SortKey::Modified, true), "2 1 10");
        // Ohne Aufnahmedatum (Bild2) zaehlt das Aenderungsdatum.
        assert_eq!(order(SortKey::Taken, true), "10 1 2");
        assert_eq!(order(SortKey::Size, false), "1 10 2");
        assert_eq!(order(SortKey::Type, false), "10 1 2");
    }

    #[test]
    fn neue_dateien_hinter_der_reihenfolge_des_explorers() {
        let it = |n: &str, t| Item { mtime: t, ..item(Path::new("d").join(n)).unwrap() };
        let base = vec![it("c.jpg", 0), it("a.jpg", 0), it("weg.jpg", 0), item("e/fremd.jpg".into()).unwrap()];
        let old = [it("a.jpg", 1), it("c.jpg", 1), it("gefiltert.jpg", 1)];
        let now = vec![it("neu10.jpg", 5), it("a.jpg", 2), it("c.jpg", 1), it("gefiltert.jpg", 1), it("neu2.jpg", 5)];
        let v = merge(base, now, &old, Path::new("d"));
        let names: Vec<_> = v.iter().map(|i| i.path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["c.jpg", "a.jpg", "fremd.jpg", "neu2.jpg", "neu10.jpg"]);
        assert_eq!(v[1].mtime, 2);
    }
}
