//! Startet Flick in verschiedenen Einstellungen vor einem Schachbrett und misst, was dahinter zu sehen ist.
use std::io::Write;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const Q: i32 = 80;

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if m == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(h, &mut ps);
        let mut r = RECT::default();
        let _ = GetClientRect(h, &mut r);
        let (a, b) = (CreateSolidBrush(COLORREF(0x0000C800)), CreateSolidBrush(COLORREF(0x00C800C8)));
        for y in 0..=r.bottom / Q {
            for x in 0..=r.right / Q {
                let q = RECT { left: x * Q, top: y * Q, right: x * Q + Q, bottom: y * Q + Q };
                FillRect(dc, &q, if (x + y) % 2 == 0 { a } else { b });
            }
        }
        let _ = EndPaint(h, &ps);
        return LRESULT(0);
    }
    DefWindowProcW(h, m, w, l)
}

unsafe fn pump(d: Duration) {
    let t = Instant::now();
    while t.elapsed() < d {
        let mut m = MSG::default();
        while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&m);
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

struct Shot { w: i32, h: i32, px: Vec<u8> }

unsafe fn grab(x: i32, y: i32, w: i32, h: i32) -> Shot {
    let s = GetDC(None);
    let m = CreateCompatibleDC(Some(s));
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
    let mut p = std::ptr::null_mut();
    let b = CreateDIBSection(Some(s), &bi, DIB_RGB_COLORS, &mut p, None, 0).unwrap();
    let o = SelectObject(m, b.into());
    let _ = BitBlt(m, 0, 0, w, h, Some(s), x, y, ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0));
    let _ = GdiFlush();
    let px = std::slice::from_raw_parts(p as *const u8, (w * h * 4) as usize).to_vec();
    SelectObject(m, o);
    let _ = DeleteObject(b.into());
    let _ = DeleteDC(m);
    ReleaseDC(None, s);
    Shot { w, h, px }
}

impl Shot {
    fn at(&self, x: i32, y: i32) -> [i32; 3] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i + 2] as i32, self.px[i + 1] as i32, self.px[i] as i32]
    }
    fn save(&self, name: &str) {
        // halbe Groesse, 24 Bit
        let (w, h) = (self.w / 2 / 4 * 4, self.h / 2);
        let n = (w * h * 3) as u32;
        let mut o = Vec::new();
        o.extend(b"BM"); o.extend((54 + n).to_le_bytes()); o.extend([0; 4]); o.extend(54u32.to_le_bytes());
        o.extend(40u32.to_le_bytes()); o.extend(w.to_le_bytes()); o.extend((-h).to_le_bytes());
        o.extend(1u16.to_le_bytes()); o.extend(24u16.to_le_bytes()); o.extend([0; 4]); o.extend(n.to_le_bytes()); o.extend([0; 16]);
        for y in 0..h { for x in 0..w { let c = self.at(x * 2, y * 2); o.extend([c[2] as u8, c[1] as u8, c[0] as u8]); } }
        let _ = std::fs::write(name, o);
    }
    /// Mittelwert und Spanne auf einer Linie links im Fenster.
    fn stat(&self, off: i32) -> String {
        let (mut lo, mut hi, mut sum, mut n) = ([255; 3], [0; 3], [0; 3], 0);
        for i in 0..Q * 2 / 4 {
            let c = self.at(off + 30, off + 60 + i * 4);
            for k in 0..3 { lo[k] = lo[k].min(c[k]); hi[k] = hi[k].max(c[k]); sum[k] += c[k]; }
            n += 1;
        }
        format!("min {lo:3?} max {hi:3?} mittel {:3?}", sum.map(|s| s / n))
    }
}

fn reg_get(n: PCWSTR) -> Option<u32> {
    let (mut v, mut s) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Flick"), n, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut s)) }.is_ok().then_some(v)
}
fn reg_set(n: PCWSTR, v: Option<u32>) {
    unsafe {
        match v {
            Some(v) => { let _ = RegSetKeyValueW(HKEY_CURRENT_USER, w!("Software\\Flick"), n, REG_DWORD.0, Some(&v as *const _ as _), 4); }
            None => { let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, w!("Software\\Flick"), n); }
        }
    }
}

struct Find { pid: u32, h: HWND }
unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
    let f = &mut *(l.0 as *mut Find);
    let mut pid = 0;
    GetWindowThreadProcessId(h, Some(&mut pid));
    let mut c = [0u16; 32];
    let n = GetClassNameW(h, &mut c);
    if pid == f.pid && String::from_utf16_lossy(&c[..n as usize]) == "FlickViewer" { f.h = h; return BOOL(0); }
    BOOL(1)
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        std::env::set_current_dir(&dir).unwrap();
        let mut out = std::fs::File::create("ergebnis.txt").unwrap();
        let mut say = |s: String| { let _ = writeln!(out, "{s}"); let _ = out.flush(); };
        let inst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), lpszClassName: w!("FlickBrett"), ..Default::default() };
        RegisterClassW(&wc);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: 40, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        let _ = SetCursorPos(r.left + 5, r.bottom - 60);
        let brett = CreateWindowExW(WS_EX_TOOLWINDOW, w!("FlickBrett"), w!("Flick-Test"), WS_POPUP, GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN), None, None, Some(inst.into()), None).unwrap();
        let _ = ShowWindow(brett, SW_SHOW);
        let _ = SetForegroundWindow(brett);
        pump(Duration::from_millis(400));
        let keys = [w!("Backdrop"), w!("Background"), w!("Maximized"), w!("X"), w!("Y"), w!("W"), w!("H")];
        let old = keys.map(reg_get);
        say(format!("Monitor {r:?}, vorher {old:?}"));
        let plan = std::fs::read_to_string("plan.txt").unwrap();
        for line in plan.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
            // name exe backdrop flags
            let p: Vec<&str> = line.split_whitespace().collect();
            let bg: u32 = p[2].parse().unwrap();
            for (i, k) in keys.iter().enumerate() {
                reg_set(*k, if i < 2 { Some(bg) } else { Some(0) });
            }
            let log = format!("log_{}.txt", p[0]);
            let _ = std::fs::remove_file(&log);
            let c = Command::new(dir.join(p[1])).arg(dir.join("bilder").join(p.get(4).unwrap_or(&"b.jpg"))).env("FLICK_LOG", dir.join(&log)).env("FLICK_PROBE", p.get(3).unwrap_or(&"")).spawn();
            let Ok(mut c) = c else { say(format!("{}: Start fehlgeschlagen", p[0])); continue };
            let t = Instant::now();
            let mut f = Find { pid: c.id(), h: HWND::default() };
            while t.elapsed() < Duration::from_secs(4) {
                pump(Duration::from_millis(5));
                f.h = HWND::default();
                let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut _ as isize));
                if !f.h.is_invalid() && IsWindowVisible(f.h).as_bool() { break; }
            }
            let mut w = RECT::default();
            let _ = GetWindowRect(f.h, &mut w);
            let t0 = Instant::now();
            let mut track = Vec::new();
            while t0.elapsed() < Duration::from_millis(350) {
                let ms = t0.elapsed().as_millis();
                let s = grab(w.left + 30, w.top + 60, 1, 1);
                let m = grab((w.left + w.right) / 2, (w.top + w.bottom) / 2, 1, 1);
                let v = (s.at(0, 0), m.at(0, 0));
                if track.last().is_none_or(|l: &(u128, _)| l.1 != v) { track.push((ms, v)); }
                pump(Duration::from_millis(8));
            }
            pump(Duration::from_millis(900));
            let s = grab(w.left - 40, w.top - 40, w.right - w.left + 80, w.bottom - w.top + 80);
            s.save(&format!("bild_{}.bmp", p[0]));
            say(format!("{:22} {}  Vordergrund {}", p[0], s.stat(40), GetForegroundWindow() == f.h));
            say(format!("    Verlauf {}", track.iter().map(|(t, (a, b))| format!("{t}:{a:?}/{b:?}")).collect::<Vec<_>>().join(" ")));
            let _ = PostMessageW(Some(f.h), WM_CLOSE, WPARAM(0), LPARAM(0));
            let t1 = Instant::now();
            let mut track = Vec::new();
            while t1.elapsed() < Duration::from_millis(1500) && c.try_wait().ok().flatten().is_none() {
                let v = (grab(w.left + 30, w.top + 60, 1, 1).at(0, 0), grab((w.left + w.right) / 2, (w.top + w.bottom) / 2, 1, 1).at(0, 0));
                if track.last().is_none_or(|l: &(u128, _)| l.1 != v) { track.push((t1.elapsed().as_millis(), v)); }
                pump(Duration::from_millis(5));
            }
            say(format!("    Schliessen {}", track.iter().map(|(t, (a, b))| format!("{t}:{a:?}/{b:?}")).collect::<Vec<_>>().join(" ")));
            if c.try_wait().ok().flatten().is_none() { let _ = c.kill(); say("    musste beendet werden".into()); }
            let _ = SetForegroundWindow(brett);
            pump(Duration::from_millis(250));
        }
        for (k, v) in keys.iter().zip(old) {
            reg_set(*k, v);
        }
        let _ = SetCursorPos(pt.x, pt.y);
        say("fertig".into());
    }
}
