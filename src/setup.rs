//! Kleines Fenster zum Einrichten und Abmelden (flick.exe --setup, gestartet ueber Setup.cmd).
use crate::decode::wide;
use crate::lang::tr;
use crate::shell;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::ApplicationInstallationAndServicing::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const SET: i32 = 101;
const REMOVE: i32 = 102;

/// Aufgabendialoge gibt es nur in Version 6 von comctl32, und die nur mit diesem Manifest.
const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0"><dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency></assembly>"#;

pub fn run() {
    // Nach dem Abmelden beendet sich das Fenster, sonst fuehrte es einen veralteten Stand vor.
    match ask().unwrap_or_else(|_| ask_plain()) {
        SET => shell::register(),
        REMOVE => shell::unregister(),
        _ => {}
    }
}

fn state() -> &'static str {
    match shell::registered() {
        Some(true) => tr("Flick ist zurzeit eingerichtet."),
        // Der Ordner wurde verschoben oder es ist eine andere Kopie.
        Some(false) => tr("Flick ist eingerichtet, aber an einem anderen Ort. Richte es neu ein, damit Windows diese Datei benutzt."),
        None => tr("Flick ist zurzeit nicht eingerichtet."),
    }
}

/// Zeigt einen Aufgabendialog. Liefert den Knopf und ob der Haken gesetzt ist.
pub fn show(c: &TASKDIALOGCONFIG) -> Result<(i32, bool)> {
    type Show = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;
    unsafe {
        let file = std::env::temp_dir().join(format!("flick-setup-{}.manifest", std::process::id()));
        let made = std::fs::write(&file, MANIFEST);
        let path = wide(&file);
        let ctx = CreateActCtxW(&ACTCTXW { cbSize: size_of::<ACTCTXW>() as u32, lpSource: PCWSTR(path.as_ptr()), ..Default::default() });
        if made.is_ok() {
            let _ = std::fs::remove_file(&file);
        }
        let mut cookie = 0;
        ActivateActCtx(Some(ctx?), &mut cookie)?;
        let r = (|| {
            let lib = LoadLibraryW(w!("comctl32.dll"))?;
            let show = GetProcAddress(lib, s!("TaskDialogIndirect")).ok_or(Error::from(E_NOTIMPL))?;
            let show: Show = std::mem::transmute(show);
            let (mut hit, mut tick) = (0, BOOL(0));
            show(c, &mut hit, std::ptr::null_mut(), &mut tick).ok()?;
            Ok((hit, tick.as_bool()))
        })();
        let _ = DeactivateActCtx(0, cookie);
        r
    }
}

fn ask() -> Result<i32> {
    let set = HSTRING::from(tr("Als Standard einrichten\nMeldet Flick bei Windows an und öffnet die Seite, auf der du Flick als Standard-App auswählst."));
    let del = HSTRING::from(tr("Abmelden\nEntfernt alle Einträge in Windows, die gespeicherten Einstellungen und den Vorschau-Cache."));
    let (head, text) = (HSTRING::from(tr("Was soll Flick tun?")), HSTRING::from(state()));
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: SET, pszButtonText: PCWSTR(set.as_ptr()) },
        TASKDIALOG_BUTTON { nButtonID: REMOVE, pszButtonText: PCWSTR(del.as_ptr()) },
    ];
    let c = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CLOSE_BUTTON,
        pszWindowTitle: w!("Flick"),
        pszMainInstruction: PCWSTR(head.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: SET,
        ..Default::default()
    };
    Ok(show(&c)?.0)
}

/// Ersatz, falls der schoenere Dialog nicht verfuegbar ist.
fn ask_plain() -> i32 {
    let t = tr("Ja: Flick als Standard einrichten\nNein: Flick abmelden und alle Einträge entfernen");
    let t = HSTRING::from(format!("{}\n\n{t}", state()));
    match unsafe { MessageBoxW(None, &t, w!("Flick"), MB_YESNOCANCEL | MB_ICONQUESTION) } {
        IDYES => SET,
        IDNO => REMOVE,
        _ => 0,
    }
}
