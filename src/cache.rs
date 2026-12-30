//! Vorausladen: Worker dekodieren immer das naechstliegende fehlende Bild in Scrollrichtung.
use crate::decode::{Decoder, Picture};
use crate::shell::{Item, Kind};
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
/// HDR-Bilder brauchen zum Entpacken ein Vielfaches anderer Bilder. Die naechstgelegenen bleiben deshalb
/// auch ausserhalb von ORDER im Speicher und werden im Voraus geladen.
const HDR_BUDGET: usize = 512 << 20;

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
    /// Plaetze der moeglichen HDR-Bilder in der Liste.
    hdr: Vec<usize>,
    hdr_loading: bool,
}

/// Was next_job ausgesucht hat.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Screen,
    Full,
    /// HDR-Bild auf Vorrat, davon laeuft immer nur eines.
    Stock,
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

    pub fn set_list(&mut self, list: Vec<Item>, cur: usize) {
        self.hdr = (0..list.len()).filter(|&i| list[i].kind == Kind::Image && crate::hdr::likely(&list[i].path)).collect();
        (self.list, self.cur) = (list, cur);
    }

    /// HDR-Bilder, die im Speicher bleiben, die naechsten zuerst. Dazu das naechste, das noch fehlt und hineinpasst.
    fn stock(&self) -> (Vec<PathBuf>, Option<Item>) {
        let mut near = self.hdr.clone();
        near.sort_by_key(|&i| i.abs_diff(self.cur));
        let (mut keep, mut used, mut big) = (vec![], 0, 0);
        let mut missing = None;
        for i in near {
            let it = &self.list[i];
            match self.slots.get(&it.path) {
                Some(Slot::Ready(p)) => {
                    used += p.bytes();
                    big = big.max(p.bytes());
                    if used > HDR_BUDGET {
                        break;
                    }
                    keep.push(it.path.clone());
                }
                Some(_) => keep.push(it.path.clone()),
                None => missing = missing.or(Some(i)),
            }
        }
        // Nur laden, was danach auch bleiben darf, sonst verdraengten sich die Bilder endlos.
        let missing = missing.filter(|_| used + big <= HDR_BUDGET);
        (keep, missing.map(|i| self.list[i].clone()))
    }

    fn evict(&mut self) {
        let mut keep: Vec<PathBuf> = ORDER.iter().filter_map(|&o| self.at(o)).map(|i| i.path.clone()).collect();
        if !self.hdr.is_empty() {
            keep.extend(self.stock().0);
        }
        self.slots.retain(|p, s| matches!(s, Slot::Loading) || keep.contains(p));
    }

    fn next_job(&mut self) -> Option<(Item, Job)> {
        self.evict();
        let mut used: usize = 0;
        let count = if self.only_current { 1 } else { ORDER.len() };
        for (n, &o) in ORDER.iter().enumerate().take(count) {
            let Some(it) = self.at(o).cloned() else { continue };
            match self.slots.get(&it.path) {
                None if n < 4 || used < BUDGET => {
                    self.slots.insert(it.path.clone(), Slot::Loading);
                    return Some((it, Job::Screen));
                }
                Some(Slot::Ready(p)) => {
                    used += p.bytes();
                    if n == 0 && !self.full_loading && self.want_full.as_ref() == Some(&it.path) {
                        self.want_full = None;
                        if !p.is_full() {
                            self.full_loading = true;
                            return Some((it, Job::Full));
                        }
                    }
                }
                _ => {}
            }
        }
        if !self.only_current && !self.hdr_loading && !self.hdr.is_empty() {
            if let Some(it) = self.stock().1 {
                self.hdr_loading = true;
                self.slots.insert(it.path.clone(), Slot::Loading);
                return Some((it, Job::Stock));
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
            let Some((item, job)) = st.next_job() else {
                st = self.cv.wait(st).unwrap();
                continue;
            };
            let current = st.list.get(st.cur).is_some_and(|c| c.path == item.path);
            drop(st);
            let full = job == Job::Full;
            let t = std::time::Instant::now();
            if current && job == Job::Screen {
                if let Some(p) = dec.quick(&item.path) {
                    self.st.lock().unwrap().slots.insert(item.path.clone(), Slot::Ready(Arc::new(p)));
                    self.ready(&item.path);
                }
            }
            let r = dec.load(&item.path, item.kind, self.screen, full);
            crate::log(|| {
                let name = item.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match &r {
                    Ok(p) => format!("dekodiert {name} {}x{} ({}x{}) in {:?}", p.w, p.h, p.full_w, p.full_h, t.elapsed()),
                    Err(e) => format!("FEHLER {name}: {e}"),
                }
            });
            st = self.st.lock().unwrap();
            match job {
                Job::Full => st.full_loading = false,
                Job::Stock => st.hdr_loading = false,
                Job::Screen => {}
            }
            match r {
                // Hinter der Schnellfassung kann inzwischen schon die volle Aufloesung fertig geworden sein.
                Ok(p) if !full && matches!(st.slots.get(&item.path), Some(Slot::Ready(old)) if old.w > p.w) => {}
                Ok(p) => {
                    st.slots.insert(item.path.clone(), Slot::Ready(Arc::new(p)));
                }
                Err(_) if !full => {
                    st.slots.insert(item.path.clone(), Slot::Failed);
                }
                Err(_) => {}
            }
            drop(st);
            self.ready(&item.path);
            st = self.st.lock().unwrap();
        }
    }

    /// Meldet dem Fenster, dass das aktuelle Bild da ist.
    fn ready(&self, path: &std::path::Path) {
        let st = self.st.lock().unwrap();
        if st.list.get(st.cur).is_some_and(|c| c.path == path) {
            if let Some(&h) = self.hwnd.get() {
                unsafe {
                    let _ = PostMessageW(Some(HWND(h as _)), crate::WM_READY, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(n: usize, hdr: &[usize]) -> State {
        let name = |i| PathBuf::from(format!("{i}.{}", if hdr.contains(&i) { "jxr" } else { "jpg" }));
        let list = (0..n).map(|i| Item { path: name(i), kind: Kind::Image, mtime: 0, size: 0, taken: None }).collect();
        let mut st = State { dir: 1, ..Default::default() };
        st.set_list(list, 0);
        st
    }

    /// Arbeitet alles ab, ohne wirklich zu dekodieren.
    fn run(st: &mut State) -> Vec<(PathBuf, Job)> {
        let mut done = vec![];
        while let Some((it, job)) = st.next_job() {
            assert!(done.len() < 1000, "laedt endlos");
            st.hdr_loading = false;
            st.slots.insert(it.path.clone(), Slot::Failed);
            done.push((it.path, job));
        }
        done
    }

    #[test]
    fn hdr_bilder_bleiben_nach_schnellem_scrollen() {
        let mut st = state(300, &[3, 40, 290]);
        let stock: Vec<_> = run(&mut st).into_iter().filter(|j| j.1 == Job::Stock).map(|j| j.0).collect();
        assert_eq!(stock, [PathBuf::from("40.jxr"), PathBuf::from("290.jxr")]);
        st.cur = 200;
        run(&mut st);
        st.cur = 3;
        assert!(!run(&mut st).iter().any(|j| j.0.extension().is_some_and(|e| e == "jxr")));
        assert!(st.slots.len() <= ORDER.len() + 3);
    }

    #[test]
    fn beim_durchfahren_kein_vorrat() {
        let mut st = state(300, &[40]);
        st.only_current = true;
        assert_eq!(run(&mut st).len(), 1);
    }
}
