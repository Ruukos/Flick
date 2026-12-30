//! Vorschaubilder fuer die Galerieleiste. Quelle ist der Vorschau-Cache von Windows.
use crate::decode::{wide, Decoder, Raw};
use crate::shell::{Item, Kind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Instant;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Mehr Vorschaubilder bleiben nicht im Grafikspeicher.
const MAX: usize = 600;

pub enum Thumb {
    Loading,
    Ready(ID3D11Texture2D, Instant),
    Failed,
}

#[derive(Default)]
struct State {
    /// Was die Leiste gerade braucht, das Wichtigste zuerst.
    want: Vec<Item>,
    map: HashMap<PathBuf, Thumb>,
}

pub struct Thumbs {
    st: Mutex<State>,
    cv: Condvar,
    hwnd: usize,
    /// Kantenlaenge in Pixeln.
    size: u32,
}

impl Thumbs {
    pub fn start(cache: &'static crate::cache::Cache, hwnd: usize, size: u32) -> &'static Thumbs {
        let t: &'static Thumbs =
            Box::leak(Box::new(Thumbs { st: Mutex::default(), cv: Condvar::new(), hwnd, size }));
        for _ in 0..3 {
            std::thread::spawn(move || t.worker(&cache.dev));
        }
        t
    }

    pub fn want(&self, items: Vec<Item>) {
        let mut st = self.st.lock().unwrap();
        if st.map.len() > MAX {
            let keep: std::collections::HashSet<&Path> = items.iter().map(|i| i.path.as_path()).collect();
            st.map.retain(|p, t| matches!(t, Thumb::Loading) || keep.contains(p.as_path()));
        }
        st.want = items;
        drop(st);
        self.cv.notify_all();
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
            let Some(it) = st.want.iter().find(|i| !st.map.contains_key(&i.path)).cloned() else {
                st = self.cv.wait(st).unwrap();
                continue;
            };
            st.map.insert(it.path.clone(), Thumb::Loading);
            drop(st);
            let raw = unsafe { from_shell(&it.path, self.size) }.or_else(|_| {
                let s = self.size * 3;
                dec.pixels(&it.path, it.kind, (s, s), false)
            });
            let tex = raw.and_then(|r| {
                let mut px = square(&r, self.size);
                finish(&mut px, self.size, it.kind == Kind::Video);
                dec.upload(&px, self.size, self.size)
            });
            if let Err(e) = &tex {
                crate::log(|| format!("Vorschau {}: {e}", it.path.display()));
            }
            st = self.st.lock().unwrap();
            st.map.insert(it.path, tex.map_or(Thumb::Failed, |t| Thumb::Ready(t, Instant::now())));
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), crate::WM_THUMB, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe fn from_shell(path: &Path, size: u32) -> Result<Raw> {
    let p = wide(path);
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
    Ok(Raw { px, w, h, full_w: w, full_h: h, orient: 1, frames: vec![] })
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
