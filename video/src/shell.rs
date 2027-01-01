//! Einstellungen, Dateidialoge und Ablegen von Dateien.
use crate::decode::wide;
use crate::lang::tr;
use crate::long::{brief, written_out};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const VIDEOS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "asf", "mpg", "mpeg", "ts", "m2ts", "mts", "3gp", "3g2", "flv",
];

pub fn is_video(p: &Path) -> bool {
    p.extension().is_some_and(|e| VIDEOS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
}

/// Einstellungen von Flick, hier nur gelesen: Sprache und Hintergrund sollen in beiden Apps gleich sein.
pub const FLICK: PCWSTR = w!("Software\\Flick");
/// Liegt darunter, damit Flicks Abmelden auch diese Eintraege entfernt.
pub const OWN: PCWSTR = w!("Software\\Flick\\Video");

pub fn get_setting(key: PCWSTR, name: PCWSTR, default: u32) -> u32 {
    let (mut v, mut n) = (0u32, 4u32);
    let r = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n))
    };
    if r == ERROR_SUCCESS { v } else { default }
}

pub fn set_setting(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, OWN, name, REG_DWORD.0, Some(&v as *const _ as _), 4);
    }
}

unsafe fn path_of(i: &IShellItem) -> Option<PathBuf> {
    let n = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let p = PathBuf::from(n.to_hstring().to_os_string());
    CoTaskMemFree(Some(n.0 as _));
    Some(written_out(p))
}

pub fn pick_files(owner: Option<HWND>, many: bool) -> Vec<PathBuf> {
    let go = || unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let pat: Vec<String> = VIDEOS.iter().map(|e| format!("*.{e}")).collect();
        let (pat, name) = (HSTRING::from(pat.join(";")), HSTRING::from(tr("Videos")));
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(pat.as_ptr()) }]).ok()?;
        if many {
            d.SetOptions(d.GetOptions().ok()? | FOS_ALLOWMULTISELECT).ok()?;
        }
        d.Show(owner).ok()?;
        let r = d.GetResults().ok()?;
        Some((0..r.GetCount().ok()?).filter_map(|i| path_of(&r.GetItemAt(i).ok()?)).collect())
    };
    go().unwrap_or_default()
}

/// Fragt nach dem Speicherort. Err: Der Dialog liess sich nicht zeigen.
pub fn ask_save(owner: HWND, to: &Path, ext: &str) -> Result<Option<PathBuf>> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL)?;
        let (pat, name) = (HSTRING::from(format!("*.{ext}")), HSTRING::from(format!("{} (*.{ext})", if matches!(ext, "m4a" | "mp3" | "opus" | "ogg" | "flac" | "mka") { tr("Ton") } else if matches!(ext, "gif" | "webp" | "png") { tr("Animation") } else { tr("Video") })));
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(pat.as_ptr()) }])?;
        d.SetDefaultExtension(&HSTRING::from(ext))?;
        d.SetFileName(&HSTRING::from(to.file_name().unwrap_or_default()))?;
        d.SetOptions(d.GetOptions()? | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_STRICTFILETYPES)?;
        let dir = wide(&brief(to.parent().unwrap_or(to)));
        if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(dir.as_ptr()), None) {
            d.SetFolder(&i)?;
        }
        match d.Show(Some(owner)) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(e) => return Err(e),
        }
        let p = path_of(&d.GetResult()?).ok_or(Error::from(E_FAIL))?;
        // Die Endung legt das Format fest.
        let same = p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
        Ok(Some(if same { p } else { PathBuf::from(format!("{}.{ext}", p.display())) }))
    }
}

/// Legt Dateien in die Zwischenablage, so wie Strg+C im Explorer.
pub fn copy_files(owner: HWND, files: &[PathBuf]) -> Result<()> {
    unsafe fn global(b: &[u8]) -> Result<HANDLE> {
        let g = GlobalAlloc(GMEM_MOVEABLE, b.len())?;
        let to = GlobalLock(g) as *mut u8;
        if to.is_null() {
            return Err(Error::from_thread());
        }
        std::ptr::copy_nonoverlapping(b.as_ptr(), to, b.len());
        let _ = GlobalUnlock(g);
        Ok(HANDLE(g.0))
    }
    // DROPFILES: Abstand zur Liste, Punkt, Bereich, UTF-16. Danach die Pfade mit doppelter Null am Ende.
    let mut b: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    b.extend(files.iter().flat_map(|p| wide(p)).chain([0]).flat_map(|c| c.to_le_bytes()));
    unsafe {
        // Ein anderes Programm kann die Zwischenablage gerade kurz belegen.
        let mut n = 0;
        while let Err(e) = OpenClipboard(Some(owner)) {
            n += 1;
            if n > 20 {
                return Err(e);
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let r = EmptyClipboard().and_then(|_| {
            SetClipboardData(CF_HDROP.0 as u32, Some(global(&b)?))?;
            let effect = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            SetClipboardData(effect, Some(global(&DROPEFFECT_COPY.0.to_le_bytes())?)).map(|_| ())
        });
        let _ = CloseClipboard();
        r
    }
}

/// Hier liegen Videos fuer die Zwischenablage. Sie muessen auch nach dem Schliessen noch da sein.
pub fn clip_dir() -> PathBuf {
    std::env::temp_dir().join("Flick Video")
}

/// Raeumt auf, was seit zwei Tagen in der Ablage liegt.
pub fn clean_clips() {
    std::thread::spawn(|| {
        for f in std::fs::read_dir(clip_dir()).into_iter().flatten().flatten() {
            let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if old.is_some_and(|d| d.as_secs() > 2 * 86400) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    });
}

/// Oeffnet den Ordner im Explorer und markiert die Datei.
pub fn reveal(p: &Path) {
    let p = wide(&brief(p));
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let pidl = ILCreateFromPathW(PCWSTR(p.as_ptr()));
        if !pidl.is_null() {
            let _ = SHOpenFolderAndSelectItems(pidl, None, 0);
            ILFree(Some(pidl));
        }
    });
}

/// Nimmt Dateien an, die auf das Fenster gezogen werden.
#[implement(IDropTarget)]
struct Target {
    hwnd: usize,
    /// Anzahl der Videos, die gerade ueber dem Fenster schweben.
    over: AtomicUsize,
}

/// Meldet dem Fenster: wparam = Anzahl schwebender Videos.
pub const WM_HOVER: u32 = WM_APP + 30;
/// lparam = Box<Vec<PathBuf>>
pub const WM_DROPPED: u32 = WM_APP + 31;

pub fn accept_files(hwnd: HWND) {
    unsafe {
        let t: IDropTarget = Target { hwnd: hwnd.0 as usize, over: AtomicUsize::new(0) }.into();
        if let Err(e) = OleInitialize(None).and_then(|_| RegisterDragDrop(hwnd, &t)) {
            crate::log(|| format!("Ablegen nicht moeglich: {e}"));
        }
    }
}

unsafe fn dropped(data: Ref<IDataObject>) -> Vec<PathBuf> {
    let f = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    let Some(mut m) = data.as_ref().and_then(|d| d.GetData(&f).ok()) else { return vec![] };
    let h = HDROP(m.u.hGlobal.0);
    let n = DragQueryFileW(h, u32::MAX, None);
    let v = (0..n).map(|i| {
        let mut b = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
        let n = DragQueryFileW(h, i, Some(&mut b)) as usize;
        written_out(PathBuf::from(HSTRING::from_wide(&b[..n]).to_os_string()))
    });
    let v = v.collect();
    ReleaseStgMedium(&mut m);
    v
}

impl Target_Impl {
    fn tell(&self, n: usize) -> DROPEFFECT {
        self.over.store(n, Relaxed);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_HOVER, WPARAM(n), LPARAM(0));
        }
        self.effect()
    }
    fn effect(&self) -> DROPEFFECT {
        if self.over.load(Relaxed) > 0 { DROPEFFECT_COPY } else { DROPEFFECT_NONE }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        let n = unsafe { dropped(data) }.iter().filter(|p| is_video(p)).count();
        let r = self.tell(n);
        unsafe { *e = r };
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        unsafe { *e = self.effect() };
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        self.tell(0);
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, e: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            *e = self.effect();
            let v: Vec<PathBuf> = dropped(data).into_iter().filter(|p| is_video(p)).collect();
            self.tell(0);
            if !v.is_empty() {
                let l = LPARAM(Box::into_raw(Box::new(v)) as isize);
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_DROPPED, WPARAM(0), l);
            }
        }
        Ok(())
    }
}
