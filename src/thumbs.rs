//! Vorschaubilder fuer die Galerieleiste. Quellen der Reihe nach: eigener Cache (disk.rs), Windows, Original.
use crate::decode::{wide, Decoder, Raw};
use crate::disk::{self, Disk};
use crate::shell::{Item, Kind};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// So viel Grafikspeicher duerfen die Vorschaubilder belegen. Das reicht je nach Bildschirmskalierung
/// fuer rund 1700 bis 7000 Stueck.
const BUDGET: usize = 192 << 20;
/// Erst wenn die Leiste so lange nichts Neues braucht, wird der Rest des Ordners vorbereitet.
const IDLE: Duration = Duration::from_millis(200);

pub enum Thumb {
    Loading,
    Ready(ID3D11Texture2D, Instant),
    Failed,
}

#[derive(Default)]
struct State {
    /// Was die Leiste gerade braucht, das Wichtigste zuerst.
    want: Vec<Item>,
    /// Vorschaubilder der Ordnerleiste, die gehen vor.
    covers: Vec<Item>,
    map: HashMap<PathBuf, Thumb>,
    asked: Option<Instant>,
    /// Ganzer Ordner und aktuelle Position, fuer die Vorbereitung im Hintergrund.
    list: Arc<Vec<Item>>,
    cur: usize,
    /// So viele Plaetze um cur herum sind schon geprueft.
    done: usize,
    /// Im Hintergrund arbeitet nur ein Thread, die anderen bleiben fuer Sichtbares frei.
    busy: bool,
}

pub struct Thumbs {
    st: Mutex<State>,
    cv: Condvar,
    hwnd: usize,
    /// Kantenlaenge in Pixeln.
    size: u32,
    max: usize,
    disk: OnceLock<Option<Mutex<Disk>>>,
}

impl Thumbs {
    pub fn start(cache: &'static crate::cache::Cache, hwnd: usize, size: u32) -> &'static Thumbs {
        let t: &'static Thumbs =
            Box::leak(Box::new(Thumbs { st: Mutex::default(), cv: Condvar::new(), hwnd, size, max: limit(size), disk: OnceLock::new() }));
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        for _ in 0..(cores / 2).clamp(3, 6) {
            std::thread::spawn(move || t.worker(&cache.dev));
        }
        t
    }

    pub fn want(&self, items: Vec<Item>, list: &Arc<Vec<Item>>, cur: usize) {
        let mut st = self.st.lock().unwrap();
        if st.map.len() > self.max {
            // Nur weit Entferntes freigeben, die Umgebung bleibt beim Hin- und Herscrollen erhalten.
            let covers = st.covers.clone();
            let mut keep: HashSet<&Path> = near(list.len(), cur, self.max).map(|i| list[i].path.as_path()).collect();
            keep.extend(covers.iter().map(|i| i.path.as_path()));
            st.map.retain(|p, t| matches!(t, Thumb::Loading) || keep.contains(p.as_path()));
        }
        st.want = items;
        st.asked = Some(Instant::now());
        (st.list, st.cur, st.done) = (list.clone(), cur, 0);
        drop(st);
        self.cv.notify_all();
    }

    pub fn want_covers(&self, items: Vec<Item>) {
        self.st.lock().unwrap().covers = items;
        self.cv.notify_all();
    }

    /// Geaenderte Dateien brauchen eine neue Vorschau.
    pub fn forget(&self, paths: &[PathBuf]) {
        let mut st = self.st.lock().unwrap();
        for p in paths {
            st.map.remove(p);
        }
    }

    /// Textur und Zeitpunkt der Fertigstellung, falls vorhanden.
    pub fn get(&self, p: &Path) -> Option<(ID3D11Texture2D, Instant)> {
        match self.st.lock().unwrap().map.get(p) {
            Some(Thumb::Ready(t, at)) => Some((t.clone(), *at)),
            _ => None,
        }
    }

    fn worker(&self, dev: &'static OnceLock<windows::Win32::Graphics::Direct3D11::ID3D11Device>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            // Das grosse Bild hat immer Vorrang vor der Leiste.
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
        let Ok(dec) = Decoder::new(dev) else { return };
        let mut st = self.st.lock().unwrap();
        loop {
            let mut back = false;
            let mut next = st.covers.iter().chain(&st.want).find(|i| !st.map.contains_key(&i.path)).cloned();
            if next.is_none() && !st.busy && st.asked.is_some() {
                let idle = st.asked.map_or(IDLE, |t| t.elapsed());
                if idle < IDLE {
                    st = self.cv.wait_timeout(st, IDLE - idle).unwrap().0;
                    continue;
                }
                match st.prepare(self.max) {
                    Search::Found(it) => (next, back) = (Some(it), true),
                    // Zwischendurch freigeben, damit das Zeichnen nicht warten muss.
                    Search::More => {
                        drop(st);
                        std::thread::yield_now();
                        st = self.st.lock().unwrap();
                        continue;
                    }
                    Search::Done => {}
                }
            }
            let Some(it) = next else {
                st = self.cv.wait(st).unwrap();
                continue;
            };
            st.busy |= back;
            st.map.insert(it.path.clone(), Thumb::Loading);
            drop(st);
            let begin = Instant::now();
            let (px, from) = self.pixels(&dec, &it);
            let tex = px.and_then(|mut px| {
                finish(&mut px, self.size, it.kind == Kind::Video);
                dec.upload(&px, self.size, self.size)
            });
            if let Err(e) = &tex {
                crate::log(|| format!("Vorschau {}: {e}", it.path.display()));
            }
            crate::log(|| {
                let ms = begin.elapsed().as_secs_f64() * 1000.0;
                format!("Vorschau fertig{} aus {from} in {ms:.1} ms: {}", if back { " (Vorrat)" } else { "" }, it.path.display())
            });
            // Aus dem eigenen Cache geht es so schnell, dass Einblenden nur wie Nachladen aussaehe.
            let now = Instant::now();
            let at = if from == CACHE { now.checked_sub(Duration::from_secs(1)).unwrap_or(now) } else { now };
            st = self.st.lock().unwrap();
            if back {
                st.busy = false;
            }
            let shown = st.covers.iter().chain(&st.want).any(|i| i.path == it.path);
            st.map.insert(it.path, tex.map_or(Thumb::Failed, |t| Thumb::Ready(t, at)));
            if shown {
                unsafe {
                    let _ = PostMessageW(Some(HWND(self.hwnd as _)), crate::WM_THUMB, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

const CACHE: &str = "Cache";

impl Thumbs {
    /// Quadratische Vorschau ohne runde Ecken, dazu der Name der Quelle fuers Protokoll.
    fn pixels(&self, dec: &Decoder, it: &Item) -> (Result<Vec<u8>>, &'static str) {
        let disk = self.disk.get_or_init(|| Disk::start().map(Mutex::new)).as_ref();
        // Ohne Aenderungszeit (Liste noch nicht gelesen) waere der Schluessel falsch.
        let stamped = if it.mtime == 0 { crate::shell::item_now(it.path.clone()) } else { None };
        // Windows schneidet bei HDR-Bildern alles Helle ab, auch in seinen Vorschaubildern.
        let own = crate::hdr::likely(&it.path);
        let key = disk::key(stamped.as_ref().unwrap_or(it), self.size + if own { 10_000 } else { 0 });
        if let Some(d) = disk {
            let hit = d.lock().unwrap().get(key);
            if let Some(px) = hit.and_then(|b| dec.unpack(&b, self.size).ok()) {
                return (Ok(px), CACHE);
            }
        }
        // HDR-Bilder so klein wie moeglich: in 1/16 der Groesse sind sie sechzigmal so schnell entpackt. Quer reicht die Hoehe.
        let room = if own { (self.size * 8, self.size) } else { (self.size * 3, self.size * 3) };
        let (raw, from) = match (!own).then(|| unsafe { from_shell(&it.path, self.size) }) {
            Some(Ok(r)) => (Ok(r), "Windows"),
            _ => (dec.pixels(&it.path, it.kind, room, false), "Original"),
        };
        let px = raw.map(|r| square(&r, self.size));
        if let (Some(d), Ok(px)) = (disk, &px) {
            match dec.pack(px, self.size) {
                Ok(b) => d.lock().unwrap().put(key, &b),
                Err(e) => crate::log(|| format!("Vorschau packen: {e}")),
            }
        }
        (px, from)
    }
}

enum Search {
    Found(Item),
    More,
    Done,
}

impl State {
    /// Sucht vom aktuellen Bild nach aussen das naechste, das noch keine Vorschau hat.
    fn prepare(&mut self, max: usize) -> Search {
        let n = near(self.list.len(), self.cur, max).len();
        let end = (self.done + 64).min(n);
        for k in self.done..end {
            self.done = k + 1;
            let it = &self.list[outward(self.list.len(), self.cur, k)];
            if !self.map.contains_key(&it.path) {
                return Search::Found(it.clone());
            }
        }
        if end < n { Search::More } else { Search::Done }
    }
}

/// So viele Vorschaubilder dieser Kantenlaenge passen in den Speicherrahmen.
fn limit(size: u32) -> usize {
    (BUDGET / (size as usize * size as usize * 4).max(1)).clamp(400, 8000)
}

/// Bereich um cur, der im Speicher bleibt. Kleiner als max, damit nicht staendig aufgeraeumt wird.
fn near(len: usize, cur: usize, max: usize) -> std::ops::Range<usize> {
    let n = (max * 4 / 5).min(len);
    let a = cur.saturating_sub(n / 2).min(len - n);
    a..a + n
}

/// k-ter Platz vom aktuellen aus, abwechselnd davor und danach. Am Rand geht es einseitig weiter.
fn outward(len: usize, cur: usize, k: usize) -> usize {
    let cur = cur.min(len.saturating_sub(1));
    let (left, right) = (cur, len.saturating_sub(cur + 1));
    let both = left.min(right);
    if k <= 2 * both {
        if k % 2 == 1 { cur + k.div_ceil(2) } else { cur - k / 2 }
    } else if left > right {
        cur - (k - both)
    } else {
        cur + (k - both)
    }
}

unsafe fn from_shell(path: &Path, size: u32) -> Result<Raw> {
    let p = wide(&crate::long::brief(path));
    let f: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(p.as_ptr()), None)?;
    let s = (size * 3 / 2) as i32;
    let hb = f.GetImage(SIZE { cx: s, cy: s }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)?;
    let mut bm = BITMAP::default();
    GetObjectW(hb.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as _));
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    let mut px = vec![0u8; (w.max(0) * h * 4) as usize];
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    let dc = GetDC(None);
    let n = GetDIBits(dc, hb, 0, h as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(None, dc);
    let _ = DeleteObject(hb.into());
    if n == 0 || w <= 0 || h <= 0 {
        return Err(E_FAIL.into());
    }
    if px.iter().all(|&b| b == 0) {
        return Err(E_FAIL.into());
    }
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    let (w, h) = (w as u32, h as u32);
    Ok(Raw { px, w, h, full_w: w, full_h: h, orient: 1, frames: vec![], hdr: None })
}

/// Schneidet mittig ein Quadrat aus und verkleinert es per Flaechenmittelung.
fn square(r: &Raw, size: u32) -> Vec<u8> {
    let side = r.w.min(r.h) as f32;
    let (ox, oy) = ((r.w as f32 - side) / 2.0, (r.h as f32 - side) / 2.0);
    let k = side / size as f32;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let n = size as i32 - 1;
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            // Zielpixel zurueck in die ungedrehte Quelle abbilden.
            let (sx, sy) = match r.orient {
                2 => (n - x, y),
                3 => (n - x, n - y),
                4 => (x, n - y),
                5 => (y, x),
                6 => (y, n - x),
                7 => (n - y, n - x),
                8 => (n - y, x),
                _ => (x, y),
            };
            let x0 = (ox + sx as f32 * k) as u32;
            let y0 = (oy + sy as f32 * k) as u32;
            let x1 = ((ox + (sx + 1) as f32 * k).ceil() as u32).clamp(x0 + 1, r.w.max(x0 + 1));
            let y1 = ((oy + (sy + 1) as f32 * k).ceil() as u32).clamp(y0 + 1, r.h.max(y0 + 1));
            let (mut sum, mut cnt) = ([0u32; 4], 0u32);
            for yy in y0..y1.min(r.h) {
                for xx in x0..x1.min(r.w) {
                    let i = ((yy * r.w + xx) * 4) as usize;
                    for c in 0..4 {
                        sum[c] += r.px[i + c] as u32;
                    }
                    cnt += 1;
                }
            }
            let o = ((y as u32 * size + x as u32) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (sum[c] / cnt.max(1)) as u8;
            }
        }
    }
    out
}

/// Runde Ecken und Video-Symbol fest einrechnen, dann ist das Zeichnen nur noch ein Bitmap pro Bild.
fn finish(px: &mut [u8], size: u32, video: bool) {
    let s = size as f32;
    let rad = s * 0.12;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let p = &mut px[((y * size + x) * 4) as usize..][..4];
            if video {
                // Weisses Dreieck in dunklem Kreis unten links.
                let (cx, cy, r) = (s * 0.21, s * 0.79, s * 0.13);
                let (dx, dy) = ((fx - cx) / r, (fy - cy) / r);
                let a = ((1.0 - (dx * dx + dy * dy).sqrt()) * r + 0.5).clamp(0.0, 1.0) * 0.6;
                let t = ((0.55 - dx) * 0.5 - dy.abs()).min(dx + 0.38) * r + 0.5;
                let t = t.clamp(0.0, 1.0);
                for c in p.iter_mut().take(3) {
                    *c = (*c as f32 * (1.0 - a) * (1.0 - t) + 255.0 * t) as u8;
                }
                p[3] = p[3].max((a.max(t) * 255.0) as u8);
            }
            let qx = (fx - s / 2.0).abs() - (s / 2.0 - rad);
            let qy = (fy - s / 2.0).abs() - (s / 2.0 - rad);
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - rad;
            let a = (0.5 - d).clamp(0.0, 1.0);
            p.iter_mut().for_each(|c| *c = (*c as f32 * a) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vorrat_deckt_genau_die_umgebung_ab() {
        for (len, max) in [(1, 10), (7, 10), (50, 20), (5000, 2000)] {
            for cur in [0, 1, len / 3, len / 2, len - 1] {
                let cur = cur.min(len - 1);
                let r = near(len, cur, max);
                assert!(r.contains(&cur) && r.end <= len && r.len() <= max);
                assert_eq!(outward(len, cur, 0), cur);
                let mut all: Vec<_> = (0..r.len()).map(|k| outward(len, cur, k)).collect();
                // Gerade Anzahlen koennen am Rand um einen Platz verschoben sein.
                assert!(all.iter().all(|&i| i + 1 >= r.start && i <= r.end && i < len), "{len} {cur} {max}");
                all.sort();
                all.dedup();
                assert_eq!(all.len(), r.len());
            }
        }
        assert_eq!(near(0, 0, 100), 0..0);
    }

    #[test]
    fn speicherrahmen() {
        assert!(limit(84) > 6000 && limit(126) > 3000 && limit(168) > 1600);
    }
}
