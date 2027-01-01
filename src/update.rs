//! Holt auf Knopfdruck die neueste Version von GitHub. Von allein passiert hier nichts.
use crate::decode::wide;
use crate::lang::tr;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const LATEST: &str = "https://api.github.com/repos/Ruukos/Flick/releases/latest";
const FILES: &str = "https://github.com/ruukos/flick/releases/download/";
pub const PAGE: &str = "https://github.com/Ruukos/Flick/releases/latest";
/// Groesser wird Flick nicht, alles darueber ist ein Fehler.
const MAX: usize = 100 << 20;

pub enum Step {
    /// Prozent der heruntergeladenen Datei.
    Loading(u32),
    /// Es gibt nichts Neueres.
    Current,
    Cancelled,
    /// Neue exe liegt am alten Platz.
    Installed,
    Failed,
}

extern "C" {
    fn fm_inflate(data: *const u8, n: u32, out: *mut u8, size: u32, crc: u32) -> i32;
}

fn send(hwnd: usize, s: Step) {
    let p = Box::into_raw(Box::new(s));
    unsafe {
        if PostMessageW(Some(HWND(hwnd as _)), crate::WM_UPDATE, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

pub fn start(hwnd: usize) {
    std::thread::spawn(move || {
        let r = run(hwnd);
        if let Err((text, e)) = &r {
            crate::log(|| format!("Update: {text} {e}"));
            failed(HWND(hwnd as _), text);
        }
        send(hwnd, r.unwrap_or(Step::Failed));
    });
}

type Fail = (&'static str, String);

fn run(hwnd: usize) -> std::result::Result<Step, Fail> {
    let offline = |e: Bad| (tr("GitHub ist nicht erreichbar."), e.0);
    let json = fetch(LATEST, |_| ()).map_err(offline)?;
    let json = String::from_utf8_lossy(&json);
    let Some(r) = parse(&json) else {
        return Err((tr("Das neueste Release enthält kein passendes Zip."), String::new()));
    };
    crate::log(|| format!("Update: neueste Version {}, hier {}", r.version, env!("CARGO_PKG_VERSION")));
    if !newer(&r.version, env!("CARGO_PKG_VERSION")) {
        return Ok(Step::Current);
    }
    if !question(HWND(hwnd as _), &r.version) {
        return Ok(Step::Cancelled);
    }
    send(hwnd, Step::Loading(0));
    let mut last = 0;
    let zip = fetch(&r.url, |p| {
        if p != last {
            last = p;
            send(hwnd, Step::Loading(p));
        }
    })
    .map_err(offline)?;
    let broken = |t: &str| (tr("Der Download ist beschädigt."), t.to_string());
    if let Some(want) = &r.sha256 {
        if sha256(&zip).as_ref() != Some(want) {
            return Err(broken("Pruefsumme"));
        }
    }
    let files = unzip(&zip).ok_or_else(|| broken("Zip"))?;
    let exe = std::env::current_exe().map_err(|e| broken(&e.to_string()))?;
    install(&exe, files).map_err(|e| (tr("Flick darf in seinem Ordner nichts ändern."), e))?;
    Ok(Step::Installed)
}

struct Release {
    version: String,
    url: String,
    sha256: Option<String>,
}

/// Holt aus der Antwort von GitHub nur, was gebraucht wird. Anfuehrungszeichen in Texten stehen dort mit \ davor und
/// koennen deshalb keinen Schluessel vortaeuschen.
fn parse(json: &str) -> Option<Release> {
    let field = |s: &str, key: &str| -> Option<String> {
        let s = &s[s.rfind(&format!("\"{key}\":"))? + key.len() + 3..];
        let s = s.trim_start().strip_prefix('"')?;
        Some(s[..s.find('"')?].to_string())
    };
    let version = field(json, "tag_name")?.trim_start_matches(['v', 'V']).to_string();
    let key = "\"browser_download_url\":";
    let mut from = 0;
    while let Some(i) = json[from..].find(key) {
        let at = from + i;
        let end = at + key.len() + json[at + key.len()..].find(['}', ','])?;
        let url = field(&json[at..end], "browser_download_url")?;
        let low = url.to_ascii_lowercase();
        if low.starts_with(FILES) && low.ends_with(".zip") {
            let sha256 = field(&json[from..at], "digest").and_then(|d| Some(d.strip_prefix("sha256:")?.to_ascii_lowercase()));
            return Some(Release { version, url, sha256 });
        }
        from = end;
    }
    None
}

/// Vergleicht Versionen wie 0.16.0. Eine Testversion (0.16.0-test1) ist aelter als die fertige.
fn newer(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        let (n, test) = s.split_once('-').map_or((s, false), |(n, _)| (n, true));
        let mut v: Vec<u32> = n.split('.').map(|x| x.parse().unwrap_or(0)).collect();
        v.resize(4, 0);
        (v, !test)
    };
    key(a) > key(b)
}

struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(h: *mut core::ffi::c_void) -> Result<Handle> {
        if h.is_null() { Err(Error::from_thread()) } else { Ok(Handle(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

struct Bad(String);

impl From<Error> for Bad {
    fn from(e: Error) -> Bad {
        Bad(e.to_string())
    }
}

/// Laedt eine Adresse ueber HTTPS. Windows prueft dabei das Zertifikat und folgt Weiterleitungen nur zu HTTPS.
fn fetch(url: &str, mut progress: impl FnMut(u32)) -> std::result::Result<Vec<u8>, Bad> {
    let bad = |c: u32| Bad(format!("HTTP {c}"));
    let rest = url.strip_prefix("https://").ok_or(bad(0))?;
    let (host, path) = rest.split_at(rest.find('/').ok_or(bad(0))?);
    unsafe {
        let s = Handle::new(WinHttpOpen(w!("Flick"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
        WinHttpSetTimeouts(s.0, 10_000, 10_000, 20_000, 20_000)?;
        let c = Handle::new(WinHttpConnect(s.0, &HSTRING::from(host), 443, 0))?;
        let r = Handle::new(WinHttpOpenRequest(c.0, w!("GET"), &HSTRING::from(path), None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(r.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(r.0, std::ptr::null_mut())?;
        let number = |what: u32| {
            let (mut v, mut n) = (0u32, 4u32);
            let q = WinHttpQueryHeaders(r.0, what | WINHTTP_QUERY_FLAG_NUMBER, None, Some(&mut v as *mut _ as _), &mut n, std::ptr::null_mut());
            q.is_ok().then_some(v)
        };
        let code = number(WINHTTP_QUERY_STATUS_CODE).unwrap_or(0);
        if code != 200 {
            return Err(bad(code));
        }
        let all = number(WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or(0) as usize;
        let mut out = Vec::with_capacity(all.min(MAX));
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = 0;
            WinHttpReadData(r.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut n)?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > MAX {
                return Err(bad(code));
            }
            if all > 0 {
                progress((out.len() * 100 / all).min(100) as u32);
            }
        }
        if all > 0 && out.len() != all {
            return Err(bad(code));
        }
        Ok(out)
    }
}

fn sha256(d: &[u8]) -> Option<String> {
    let mut h = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, d, &mut h) }.ok().ok()?;
    Some(h.iter().map(|b| format!("{b:02x}")).collect())
}

/// Alle Dateien eines Zips mit ihrem Namen ohne Ordner. None, wenn irgendetwas nicht stimmt.
fn unzip(z: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let u16 = |i: usize| Some(u16::from_le_bytes(z.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32 = |i: usize| Some(u32::from_le_bytes(z.get(i..i + 4)?.try_into().ok()?) as usize);
    let end = (0..=z.len().checked_sub(22)?).rev().take(66_000).find(|&i| z[i..].starts_with(b"PK\x05\x06"))?;
    let mut at = u32(end + 16)?;
    let mut out = vec![];
    for _ in 0..u16(end + 10)? {
        if !z.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (method, crc, packed, size) = (u16(at + 10)?, u32(at + 16)?, u32(at + 20)?, u32(at + 24)?);
        let (n, extra, note, local) = (u16(at + 28)?, u16(at + 30)?, u16(at + 32)?, u32(at + 42)?);
        let name = String::from_utf8_lossy(z.get(at + 46..at + 46 + n)?).into_owned();
        at += 46 + n + extra + note;
        if name.ends_with(['/', '\\']) {
            continue;
        }
        let from = local + 30 + u16(local + 26)? + u16(local + 28)?;
        let data = z.get(from..from + packed)?;
        if size > MAX {
            return None;
        }
        let data = match method {
            0 => data.to_vec(),
            8 => {
                let mut o = vec![0u8; size];
                if unsafe { fm_inflate(data.as_ptr(), packed as u32, o.as_mut_ptr(), size as u32, crc as u32) } != 0 {
                    return None;
                }
                o
            }
            _ => return None,
        };
        out.push((name.rsplit(['/', '\\']).next()?.to_string(), data));
    }
    // Ohne brauchbare exe ist es das falsche Zip.
    out.iter().any(|(n, d)| n.eq_ignore_ascii_case("flick.exe") && d.starts_with(b"MZ")).then_some(out)
}

fn old(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

/// Ersetzt die laufende exe und die Begleitdateien, die schon daneben liegen. Eine laufende exe laesst sich nicht
/// ueberschreiben, aber umbenennen. Geht etwas schief, bleibt alles beim Alten.
fn install(exe: &Path, files: Vec<(String, Vec<u8>)>) -> std::result::Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    let dir = exe.parent().ok_or("kein Ordner")?;
    let (main, rest): (Vec<_>, Vec<_>) = files.into_iter().partition(|(n, _)| n.eq_ignore_ascii_case("flick.exe"));
    let fresh = exe.with_extension("new.exe");
    std::fs::write(&fresh, &main.first().ok_or("keine exe")?.1).map_err(|e| {
        let _ = std::fs::remove_file(&fresh);
        text(e)
    })?;
    let old = old(exe);
    let _ = std::fs::remove_file(&old);
    let undo = |e: std::io::Error| {
        let _ = std::fs::remove_file(&fresh);
        text(e)
    };
    std::fs::rename(exe, &old).map_err(undo)?;
    if let Err(e) = std::fs::rename(&fresh, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(undo(e));
    }
    for (n, d) in rest {
        let p = dir.join(&n);
        // Die Editoren gehoeren dazu und kommen auch neu dazu.
        if crate::shell::EDITORS.contains(&n.to_ascii_lowercase().as_str()) && d.starts_with(b"MZ") {
            let old = self::old(&p);
            let _ = std::fs::remove_file(&old);
            let moved = std::fs::rename(&p, &old).is_ok();
            if let Err(e) = std::fs::write(&p, d) {
                crate::log(|| format!("Update: {n}: {e}"));
                if moved {
                    let _ = std::fs::remove_file(&p);
                    let _ = std::fs::rename(&old, &p);
                }
            }
            continue;
        }
        let known = [".md", ".txt", ".cmd"].iter().any(|e| n.to_ascii_lowercase().ends_with(e));
        if known && p.is_file() {
            if let Err(e) = std::fs::write(&p, d) {
                crate::log(|| format!("Update: {n}: {e}"));
            }
        }
    }
    Ok(())
}

/// Raeumt nach einem Update die alte exe weg, sobald sie nicht mehr laeuft.
pub fn clean() {
    std::thread::spawn(|| {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut left: Vec<PathBuf> = crate::shell::EDITORS.iter().map(|n| old(&exe.with_file_name(n))).collect();
        left.push(old(&exe));
        for _ in 0..20 {
            left.retain(|f| f.exists() && std::fs::remove_file(f).is_err());
            if left.is_empty() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

fn dialog(hwnd: HWND, head: &str, text: &str, yes: &str, no: &str) -> bool {
    const YES: i32 = 101;
    let [head, text, yes, no] = [head, text, yes, no].map(HSTRING::from);
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: YES, pszButtonText: PCWSTR(yes.as_ptr()) },
        TASKDIALOG_BUTTON { nButtonID: IDCANCEL.0, pszButtonText: PCWSTR(no.as_ptr()) },
    ];
    let c = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: hwnd,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
        pszWindowTitle: w!("Flick"),
        pszMainInstruction: PCWSTR(head.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        cButtons: 2,
        pButtons: buttons.as_ptr(),
        nDefaultButton: YES,
        ..Default::default()
    };
    match crate::setup::show(&c) {
        Ok((hit, _)) => hit == YES,
        Err(_) => {
            let t = HSTRING::from(format!("{}\n\n{}", head.to_string_lossy(), text.to_string_lossy()));
            unsafe { MessageBoxW(Some(hwnd), &t, w!("Flick"), MB_YESNO | MB_ICONQUESTION) == IDYES }
        }
    }
}

fn question(hwnd: HWND, version: &str) -> bool {
    let head = tr("Flick {} ist verfügbar").replace("{}", version);
    let text = tr("Installiert ist {}. Flick lädt die neue Version von GitHub und startet danach mit derselben Datei neu.")
        .replace("{}", env!("CARGO_PKG_VERSION"));
    dialog(hwnd, &head, &text, tr("Jetzt aktualisieren"), tr("Abbrechen"))
}

fn failed(hwnd: HWND, text: &str) {
    if dialog(hwnd, tr("Update fehlgeschlagen"), text, tr("Seite auf GitHub öffnen"), tr("Schließen")) {
        let p = wide(Path::new(PAGE));
        unsafe {
            windows::Win32::UI::Shell::ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), None, None, SW_SHOWNORMAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert!(newer("0.16.0", "0.15.0"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.99.1"));
        assert!(newer("0.16.0", "0.16.0-test1"));
        assert!(!newer("0.16.0-test1", "0.16.0"));
        assert!(!newer("0.16.0", "0.16.0"));
        assert!(!newer("0.15.0", "0.16.0-test1"));
        assert!(!newer("unsinn", "0.16.0"));
    }

    #[test]
    fn release_is_read() {
        let j = r#"{"tag_name":"v0.17.0","assets":[
            {"name":"a.txt","digest":"sha256:11","browser_download_url":"https://github.com/Ruukos/Flick/releases/download/v0.17.0/a.txt"},
            {"name":"Flick-0.17.0.zip","digest":"sha256:AB","size":5,"browser_download_url":"https://github.com/Ruukos/Flick/releases/download/v0.17.0/Flick-0.17.0.zip"}],
            "body":"see \"tag_name\":\"v9.9.9\""}"#;
        let r = parse(j).unwrap();
        assert_eq!((r.version.as_str(), r.sha256.as_deref()), ("0.17.0", Some("ab")));
        assert!(r.url.ends_with("Flick-0.17.0.zip"));
        // Fremde Adressen zaehlen nicht.
        assert!(parse(&j.replace("github.com/Ruukos", "example.com/Ruukos")).is_none());
        assert!(parse("{}").is_none());
    }

    #[test]
    fn hash_is_right() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn editors_come_along() {
        let d = std::env::temp_dir().join(format!("flick-up-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("flick.exe");
        std::fs::write(&exe, "MZ1").unwrap();
        std::fs::write(d.join("flick-image.exe"), "MZ1").unwrap();
        let new = ["flick.exe", "flick-image.exe", "flick-video.exe", "fremd.exe"];
        install(&exe, new.map(|n| (n.to_string(), b"MZ2".to_vec())).into()).unwrap();
        for n in &new[..3] {
            assert_eq!(std::fs::read(d.join(n)).unwrap(), b"MZ2", "{n}");
        }
        assert!(!d.join("fremd.exe").exists());
        assert!(d.join("flick-image.old.exe").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn broken_zips_are_refused() {
        assert!(unzip(b"").is_none());
        assert!(unzip(&[b'P'; 200]).is_none());
    }
}
