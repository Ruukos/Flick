//! Loescht Dateien in den Papierkorb, auf Wunsch mit Rueckfrage.
use crate::clip;
use crate::decode::wide;
use crate::long;
use crate::lang::tr;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    /// Darf geloescht werden. bin: gibt es einen Papierkorb? quiet: kuenftig nicht mehr fragen.
    Confirmed { bin: bool, quiet: bool },
    Gone,
    /// Bei einer Rueckfrage abgebrochen.
    Kept,
    Failed,
}

pub struct Done {
    pub path: PathBuf,
    pub outcome: Outcome,
}

/// Fragt nach, falls gewuenscht oder noetig, das Ergebnis meldet WM_DELETED. Flick laeuft dabei weiter.
pub fn ask(hwnd: usize, path: PathBuf, always: bool) {
    run(hwnd, path, move |hwnd, path| {
        let bin = has_bin(path);
        // Endgueltig geloescht wird nie ohne Rueckfrage.
        if bin && !always {
            return Outcome::Confirmed { bin, quiet: false };
        }
        match question(hwnd, path, bin) {
            (true, quiet) => Outcome::Confirmed { bin, quiet },
            _ => Outcome::Kept,
        }
    });
}

/// Loescht nach der Rueckfrage, das Ergebnis meldet WM_DELETED.
pub fn start(hwnd: usize, path: PathBuf, bin: bool) {
    run(hwnd, path, move |hwnd, path| remove(hwnd, path, bin));
}

fn run(hwnd: usize, path: PathBuf, work: impl FnOnce(HWND, &Path) -> Outcome + Send + 'static) {
    let busy = clip::Busy::new();
    std::thread::spawn(move || {
        let t = Instant::now();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let outcome = work(HWND(hwnd as _), &path);
        crate::log(|| format!("loeschen: {outcome:?} in {:?}: {}", t.elapsed(), path.display()));
        drop(busy);
        let p = Box::into_raw(Box::new(Done { path, outcome }));
        unsafe {
            if PostMessageW(Some(HWND(hwnd as _)), crate::WM_DELETED, WPARAM(0), LPARAM(p as isize)).is_err() {
                drop(Box::from_raw(p));
            }
        }
    });
}

fn remove(hwnd: HWND, path: &Path, bin: bool) -> Outcome {
    wait_free(path);
    let mut from = wide(&long::brief(path));
    // Die Liste der Dateien endet mit einer zweiten Null.
    from.push(0);
    let mut flags = FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT;
    if bin {
        // Ist der Papierkorb abgeschaltet oder die Datei zu gross dafuer, fragt Windows selbst nach.
        flags |= FOF_WANTNUKEWARNING;
    }
    let mut op = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    let r = unsafe { SHFileOperationW(&mut op) };
    // Entscheidend ist, ob die Datei wirklich weg ist.
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Outcome::Gone,
        _ if op.fAnyOperationsAborted.as_bool() => Outcome::Kept,
        _ => {
            crate::log(|| format!("SHFileOperation: {r:#x}"));
            Outcome::Failed
        }
    }
}

/// Netzlaufwerke und USB-Sticks haben keinen Papierkorb.
fn has_bin(path: &Path) -> bool {
    const FIXED: u32 = 3;
    let p = wide(&long::brief(path));
    let mut root = [0u16; 512];
    unsafe {
        GetVolumePathNameW(PCWSTR(p.as_ptr()), &mut root).is_ok() && GetDriveTypeW(PCWSTR(root.as_ptr())) == FIXED
    }
}

/// Loeschen? Und: Haken bei "nicht mehr nachfragen"? Den gibt es nur fuer den Papierkorb.
fn question(hwnd: HWND, path: &Path, bin: bool) -> (bool, bool) {
    const YES: i32 = 101;
    let name = HSTRING::from(path.file_name().unwrap_or_default());
    let head = if bin {
        tr("Datei in den Papierkorb verschieben?")
    } else {
        tr("Auf diesem Laufwerk gibt es keinen Papierkorb. Datei endgültig löschen?")
    };
    let (head, yes) = (HSTRING::from(head), HSTRING::from(tr("Löschen")));
    let quiet = HSTRING::from(tr("Nicht mehr nachfragen"));
    // Der eingebaute Knopf stuende immer in der Sprache von Windows da.
    let no = HSTRING::from(tr("Abbrechen"));
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: YES, pszButtonText: PCWSTR(yes.as_ptr()) },
        TASKDIALOG_BUTTON { nButtonID: IDCANCEL.0, pszButtonText: PCWSTR(no.as_ptr()) },
    ];
    let mut c = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: hwnd,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
        pszWindowTitle: w!("Flick"),
        pszMainInstruction: PCWSTR(head.as_ptr()),
        pszContent: PCWSTR(name.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: if bin { YES } else { IDCANCEL.0 },
        ..Default::default()
    };
    if bin {
        c.pszVerificationText = PCWSTR(quiet.as_ptr());
    }
    match crate::setup::show(&c) {
        Ok((hit, tick)) => (hit == YES, tick),
        Err(e) => {
            crate::log(|| format!("Rueckfrage: {e}"));
            let t = HSTRING::from(format!("{}\n\n{}", head.to_string_lossy(), name.to_string_lossy()));
            let style = MB_YESNO | MB_ICONWARNING | if bin { MB_DEFBUTTON1 } else { MB_DEFBUTTON2 };
            (unsafe { MessageBoxW(Some(hwnd), &t, w!("Flick"), style) } == IDYES, false)
        }
    }
}

/// Wartet kurz, bis ein gerade beendetes Video oder ein noch laufendes Dekodieren die Datei freigibt.
fn wait_free(path: &Path) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        let r = std::fs::OpenOptions::new().access_mode(DELETE.0).share_mode(7).open(path);
        if r.err().and_then(|e| e.raw_os_error()) != Some(ERROR_SHARING_VIOLATION.0 as i32) {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
