//! Vorausladen: Worker dekodieren immer das naechstliegende fehlende Bild in Scrollrichtung.
use crate::decode::{Decoder, Picture};
use crate::shell::Item;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::System::Com::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Reihenfolge, in der geladen wird (positiv = Scrollrichtung).
const ORDER: [i32; 11] = [0, 1, 2, -1, 3, 4, -2, 5, 6, 7, 8];
/// Grenze fuer vorausgeladene Bilder. Aktuelles Bild und direkte Nachbarn sind ausgenommen.
const BUDGET: usize = 640 << 20;

#[derive(Clone)]
pub enum Slot {
    Loading,
    Ready(Arc<Picture>),
    Failed,
}

#[derive(Default)]
pub struct State {
    pub list: Vec<Item>,
    pub cur: usize,
    pub dir: i32,
    pub want_full: Option<PathBuf>,
    /// Beim schnellen Durchfahren lohnt Vorausladen nicht, dann zaehlt nur das aktuelle Bild.
    pub only_current: bool,
    pub slots: HashMap<PathBuf, Slot>,
    full_loading: bool,
}

pub struct Cache {
    pub st: Mutex<State>,
    cv: Condvar,
    pub dev: OnceLock<ID3D11Device>,
    pub hwnd: OnceLock<usize>,
    pub screen: (u32, u32),
}

impl State {
    fn at(&self, off: i32) -> Option<&Item> {
        let i = self.cur as i64 + (off * if self.dir < 0 { -1 } else { 1 }) as i64;
        usize::try_from(i).ok().and_then(|i| self.list.get(i))
    }

    fn evict(&mut self) {
        let keep: Vec<PathBuf> = ORDER.iter().filter_map(|&o| self.at(o)).map(|i| i.path.clone()).collect();
        self.slots.retain(|p, s| matches!(s, Slot::Loading) || keep.contains(p));
    }

    fn next_job(&mut self) -> Option<(Item, bool)> {
        self.evict();
        let mut used: usize = 0;
        let count = if self.only_current { 1 } else { ORDER.len() };
        for (n, &o) in ORDER.iter().enumerate().take(count) {
            let Some(it) = self.at(o).cloned() else { continue };
            match self.slots.get(&it.path) {
                None if n < 4 || used < BUDGET => {
                    self.slots.insert(it.path.clone(), Slot::Loading);
                    return Some((it, false));
                }
                Some(Slot::Ready(p)) => {
                    used += p.bytes();
                    if n == 0 && !self.full_loading && self.want_full.as_ref() == Some(&it.path) {
                        self.want_full = None;
                        if !p.is_full() {
                            self.full_loading = true;
                            return Some((it, true));
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }
}

impl Cache {
    pub fn start(first: Item, screen: (u32, u32)) -> &'static Cache {
        let c: &'static Cache = Box::leak(Box::new(Cache {
            st: Mutex::new(State { list: vec![first], dir: 1, ..Default::default() }),
            cv: Condvar::new(),
            dev: OnceLock::new(),
            hwnd: OnceLock::new(),
            screen,
        }));
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        for _ in 0..(n * 3 / 4).clamp(3, 8) {
            std::thread::spawn(move || c.worker());
        }
        c
    }

    pub fn wake(&self) {
        self.cv.notify_all();
    }

    fn worker(&self) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        // 'static ist sicher: Cache wird absichtlich geleakt.
        let me: &'static Cache = unsafe { &*(self as *const Cache) };
        let Ok(dec) = Decoder::new(&me.dev) else { return };
        let mut st = self.st.lock().unwrap();
        loop {
            let Some((item, full)) = st.next_job() else {
                st = self.cv.wait(st).unwrap();
                continue;
            };
            drop(st);
            let t = std::time::Instant::now();
            let r = dec.load(&item.path, item.kind, self.screen, full);
            crate::log(|| {
                let name = item.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match &r {
                    Ok(p) => format!("dekodiert {name} {}x{} ({}x{}) in {:?}", p.w, p.h, p.full_w, p.full_h, t.elapsed()),
                    Err(e) => format!("FEHLER {name}: {e}"),
                }
            });
            st = self.st.lock().unwrap();
            if full {
                st.full_loading = false;
            }
            match r {
                Ok(p) => {
                    st.slots.insert(item.path.clone(), Slot::Ready(Arc::new(p)));
                }
                Err(_) if !full => {
                    st.slots.insert(item.path.clone(), Slot::Failed);
                }
                Err(_) => {}
            }
            if st.list.get(st.cur).is_some_and(|c| c.path == item.path) {
                if let Some(&h) = self.hwnd.get() {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(h as _)), crate::WM_READY, WPARAM(0), LPARAM(0));
                    }
                }
            }
        }
    }
}
