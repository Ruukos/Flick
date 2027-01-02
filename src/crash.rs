//! Haelt bei einem Absturz fest, wo er passiert ist: %LOCALAPPDATA%\Flick\crash.txt, nur auf diesem Rechner.
use std::collections::VecDeque;
use std::fmt::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HMODULE};
use windows::Win32::System::Diagnostics::Debug::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::*;

static LAST: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Merkt sich die letzten Meldungen, sie zeigen den Weg zum Absturz.
pub fn note(line: &str) {
    if let Ok(mut l) = LAST.lock() {
        if l.len() >= 150 {
            l.pop_front();
        }
        l.push_back(line.to_string());
    }
}

pub fn install() {
    unsafe { SetUnhandledExceptionFilter(Some(filter)) };
}

unsafe extern "system" fn filter(p: *const EXCEPTION_POINTERS) -> i32 {
    if let Some(r) = p.as_ref().and_then(|p| p.ExceptionRecord.as_ref()) {
        let mut s = format!("{:#x} in {}\r\n", r.ExceptionCode.0, place(r.ExceptionAddress as usize));
        let mut stack = [std::ptr::null_mut(); 48];
        let n = RtlCaptureStackBackTrace(0, &mut stack, None) as usize;
        for a in &stack[..n] {
            let _ = write!(s, "  {}\r\n", place(*a as usize));
        }
        write(&s);
    }
    // Danach macht Windows weiter wie sonst auch.
    0
}

/// Letztes Lebenszeichen des Hauptthreads in Millisekunden, 0 = er wartet gerade planmaessig.
static BEAT: AtomicU64 = AtomicU64::new(0);

pub fn alive() {
    BEAT.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
}

pub fn resting() {
    BEAT.store(0, Ordering::Relaxed);
}

/// Haengt der Hauptthread laenger als 5 Sekunden, wird einmal festgehalten, wo alle Threads stehen.
pub fn watch() {
    let main = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let b = BEAT.load(Ordering::Relaxed);
        if b > 0 && unsafe { GetTickCount64() }.saturating_sub(b) > 5000 {
            let mut s = String::from("haengt\r\n");
            unsafe { threads(main, &mut s) };
            write(&s);
            return;
        }
    });
}

unsafe fn threads(main: u32, s: &mut String) {
    let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return };
    let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
    let mut e = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
    let mut ids = vec![main];
    let mut more = Thread32First(snap, &mut e).is_ok();
    while more {
        if e.th32OwnerProcessID == pid && ![main, me].contains(&e.th32ThreadID) {
            ids.push(e.th32ThreadID);
        }
        more = Thread32Next(snap, &mut e).is_ok();
    }
    let _ = CloseHandle(snap);
    for id in ids.into_iter().take(80) {
        let mut at = [0usize; 32];
        let n = stack(id, &mut at);
        let _ = write!(s, "Thread {id}{}:", if id == main { " (Hauptthread)" } else { "" });
        for a in &at[..n] {
            let _ = write!(s, " {}", place(*a));
        }
        s.push_str("\r\n");
    }
}

#[repr(align(16))]
#[derive(Default)]
struct Context(CONTEXT);

/// Ruecksprungadressen eines anderen Threads. Solange er angehalten ist, darf hier nichts Speicher anfordern:
/// er koennte die Sperre dafuer halten.
unsafe fn stack(id: u32, out: &mut [usize]) -> usize {
    let Ok(t) = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, false, id) else { return 0 };
    let mut c = Context::default();
    c.0.ContextFlags = CONTEXT_FULL_AMD64;
    let mut n = 0;
    if SuspendThread(t) != u32::MAX {
        if GetThreadContext(t, &mut c.0).is_ok() {
            while n < out.len() && c.0.Rip != 0 {
                out[n] = c.0.Rip as usize;
                n += 1;
                let mut base = 0;
                let f = RtlLookupFunctionEntry(c.0.Rip, &mut base, None);
                if f.is_null() {
                    // Nur Funktionen ohne eigenen Stapel haben keinen Eintrag.
                    if n > 1 {
                        break;
                    }
                    c.0.Rip = *(c.0.Rsp as *const u64);
                    c.0.Rsp += 8;
                } else {
                    let (mut data, mut frame) = (std::ptr::null_mut(), 0);
                    let _ = RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, c.0.Rip, f, &mut c.0, &mut data, &mut frame, None);
                }
            }
        }
        ResumeThread(t);
    }
    let _ = CloseHandle(t);
    n
}

pub fn file(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Flick").join(name))
}

pub fn remove() {
    for f in ["crash.txt", "log.txt", "places.txt", "image-log.txt", "image-crash.txt", "video-log.txt", "video-crash.txt"].into_iter().filter_map(file) {
        let _ = std::fs::remove_file(f);
    }
}

/// Millisekunden seit dem Anlegen des Prozesses. Der Anfang, in dem Windows die Exe laedt und prueft, fehlt sonst im Protokoll.
pub fn age() -> Option<f64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    let mut t = [FILETIME::default(); 4];
    let [born, a, b, c] = &mut t;
    let now = unsafe {
        GetProcessTimes(GetCurrentProcess(), born, a, b, c).ok()?;
        GetSystemTimePreciseAsFileTime()
    };
    let n = |t: &FILETIME| (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64;
    Some((n(&now) - n(&t[0])) as f64 / 10_000.0)
}

/// Protokoll der letzten Starts, faengt ab 1 MB von vorn an.
pub fn log_file() -> Option<std::fs::File> {
    use std::io::Write;
    let path = file("log.txt")?;
    let _ = path.parent().map(std::fs::create_dir_all);
    let big = std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20);
    let mut f = std::fs::OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(path).ok()?;
    let _ = write!(f, "\r\n--- Flick {} ---\r\n", env!("CARGO_PKG_VERSION"));
    Some(f)
}

/// "flick.exe+0x1234"
unsafe fn place(at: usize) -> String {
    let mut m = HMODULE::default();
    let f = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    if GetModuleHandleExW(f, PCWSTR(at as _), &mut m).is_err() {
        return format!("{at:#x}");
    }
    let mut b = [0u16; 260];
    let n = GetModuleFileNameW(Some(m), &mut b) as usize;
    let name = String::from_utf16_lossy(&b[..n]);
    format!("{}+{:#x}", name.rsplit('\\').next().unwrap_or_default(), at - m.0 as usize)
}

/// Schreibt den Bericht, nur den ersten: was danach kommt, ist meist eine Folge davon.
pub fn write(what: &str) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(file) = file("crash.txt") else { return };
    let _ = file.parent().map(std::fs::create_dir_all);
    let mut s = format!("Flick {}\r\n{what}\r\n", env!("CARGO_PKG_VERSION"));
    // Der abgestuerzte Thread kann die Sperre selbst halten.
    if let Ok(l) = LAST.try_lock() {
        for x in l.iter() {
            s += x;
            s += "\r\n";
        }
    }
    let _ = std::fs::write(file, s);
}
