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
/// HDR-Bilder (JPEG XR) brauchen zum Entpacken ein Vielfaches anderer Bilder. Die naechstgelegenen bleiben deshalb
/// auch ausserhalb von ORDER im Speicher und werden im Voraus geladen.
///
/// Der Decoder von Windows sperrt sich gegen sich selbst: Auf einem Rechner mit 16 Kernen dauerte ein 4K-Bild allein
/// 0,5 s, sechs gleichzeitig je 3 bis 4 s, und das Zeichnen stockte. Darum wird immer nur eines ganz entpackt. Vorher
/// gibt es von jedem eine Schnellfassung in einem Viertel der Aufloesung (0,07 s).
const HDR_BUDGET: usize = 512 << 20;

/// So viele Standbilder von Nachbarvideos entstehen hoechstens gleichzeitig.
const VIDEOS: usize = 2;

#[derive(Clone)]
pub enum Slot {
    Loading,
    Ready(Arc<Picture>),
    /// Schnellfassung eines HDR-Bilds (falls es eine gibt), das ganze Bild fehlt noch.
    Quick(Option<Arc<Picture>>),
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
    /// Ein Ordner beginnt mit einem Video, das gerade startet. Nachbarn zu dekodieren naehme ihm jetzt nur Decoder und Festplatte weg.
    pub starting: bool,
    pub slots: HashMap<PathBuf, Slot>,
    full_loading: bool,
    /// Plaetze der moeglichen HDR-Bilder in der Liste.
    hdr: Vec<usize>,
    /// Ein HDR-Bild wird gerade ganz entpackt.
    hdr_busy: bool,
    /// So viele Standbilder von Videos sind gerade in Arbeit.
    video_busy: usize,
    /// So viele Schnellfassungen sind gerade in Arbeit.
    quick_busy: usize,
}

/// Was next_job ausgesucht hat.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Screen,
    Full,
    /// Schnellfassung eines HDR-Bilds.
    Quick,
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
                Some(Slot::Quick(_)) => {
                    keep.push(it.path.clone());
                    missing = missing.or(Some(i));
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
        let count = if self.only_current || self.starting { 1 } else { ORDER.len() };
        for (n, &o) in ORDER.iter().enumerate().take(count) {
            let Some(it) = self.at(o).cloned() else { continue };
            let hdr = it.kind == Kind::Image && crate::hdr::likely(&it.path);
            match self.slots.get(&it.path) {
                None if hdr => {
                    // Fuer das aktuelle Bild bleibt immer ein Platz frei.
                    if self.quick_busy < if n == 0 { 2 } else { 1 } {
                        self.quick_busy += 1;
                        self.slots.insert(it.path.clone(), Slot::Loading);
                        return Some((it, Job::Quick));
                    }
                }
                Some(Slot::Quick(_)) if n == 0 && !self.hdr_busy => {
                    self.hdr_busy = true;
                    return Some((it, Job::Screen));
                }
                // Auf einem Rechner mit 16 Kernen dauerte ein Standbild allein 0,2 s, acht zugleich je 0,8 s, und das
                // gezeigte Video kam kaum voran.
                None if it.kind == Kind::Video && n > 0 && self.video_busy >= VIDEOS => {}
                None if n < 4 || used < BUDGET => {
                    self.video_busy += (it.kind == Kind::Video) as usize;
                    self.slots.insert(it.path.clone(), Slot::Loading);
                    return Some((it, Job::Screen));
                }
                Some(Slot::Ready(p)) => {
                    used += p.bytes();
                    if n == 0 && !self.full_loading && !(hdr && self.hdr_busy) && self.want_full.as_ref() == Some(&it.path) {
                        self.want_full = None;
                        if !p.is_full() {
                            self.full_loading = true;
                            self.hdr_busy |= hdr;
                            return Some((it, Job::Full));
                        }
                    }
                }
                _ => {}
            }
        }
        if self.hdr_busy || self.only_current || self.starting || self.hdr.is_empty() {
            return None;
        }
        // Solange das aktuelle Bild nicht fertig ist, haette es sonst Konkurrenz.
        if self.at(0).is_some_and(|i| matches!(self.slots.get(&i.path), Some(Slot::Loading | Slot::Quick(_)))) {
            return None;
        }
        // Erst die Nachbarn in Scrollrichtung, dann der Vorrat.
        let near = ORDER.iter().filter_map(|&o| self.at(o)).find(|i| matches!(self.slots.get(&i.path), Some(Slot::Quick(_))));
        let it = near.cloned().or_else(|| self.stock().1)?;
        self.hdr_busy = true;
        self.slots.entry(it.path.clone()).or_insert(Slot::Quick(None));
        Some((it, Job::Screen))
    }
}

impl Cache {
    pub fn start(first: Item, screen: (u32, u32)) -> &'static Cache {
        let starting = first.kind == Kind::Video;
        let c: &'static Cache = Box::leak(Box::new(Cache {
            st: Mutex::new(State { list: vec![first], dir: 1, starting, ..Default::default() }),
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
            drop(st);
            let hdr = item.kind == Kind::Image && crate::hdr::likely(&item.path);
            if job == Job::Quick {
                let p = dec.quick(&item.path).map(Arc::new);
                st = self.st.lock().unwrap();
                st.quick_busy -= 1;
                st.slots.insert(item.path.clone(), Slot::Quick(p));
                drop(st);
                self.ready(&item.path);
                self.cv.notify_all();
                st = self.st.lock().unwrap();
                continue;
            }
            let full = job == Job::Full;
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
            if hdr {
                st.hdr_busy = false;
                self.cv.notify_all();
            }
            if item.kind == Kind::Video && job == Job::Screen {
                st.video_busy -= 1;
                self.cv.notify_all();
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

    /// Beendet einen Auftrag, ohne wirklich zu dekodieren.
    fn finish(st: &mut State, path: PathBuf, job: Job) {
        if job == Job::Quick {
            st.quick_busy -= 1;
            st.slots.insert(path, Slot::Quick(None));
        } else {
            st.hdr_busy &= !crate::hdr::likely(&path);
            st.video_busy -= (path.extension().is_some_and(|e| e == "mp4")) as usize;
            st.slots.insert(path, Slot::Failed);
        }
    }

    fn run(st: &mut State) -> Vec<(String, Job)> {
        let mut done = vec![];
        while let Some((it, job)) = st.next_job() {
            assert!(done.len() < 1000, "laedt endlos");
            done.push((it.path.display().to_string(), job));
            finish(st, it.path, job);
        }
        done
    }

    fn jxr(v: Vec<(String, Job)>, job: Job) -> Vec<String> {
        v.into_iter().filter(|j| j.1 == job && j.0.ends_with("jxr")).map(|j| j.0).collect()
    }

    #[test]
    fn hdr_bilder_bleiben_nach_schnellem_scrollen() {
        let mut st = state(300, &[3, 40, 290]);
        assert_eq!(jxr(run(&mut st), Job::Screen), ["3.jxr", "40.jxr", "290.jxr"]);
        st.cur = 200;
        run(&mut st);
        st.cur = 3;
        let v = run(&mut st);
        assert!(!v.iter().any(|j| j.0.ends_with("jxr")), "{v:?}");
        assert!(st.slots.len() <= ORDER.len() + 3);
    }

    #[test]
    fn immer_nur_ein_hdr_bild_ganz_und_das_aktuelle_zuerst() {
        let all: Vec<usize> = (0..30).collect();
        let mut st = state(30, &all);
        let quick: Vec<_> = std::iter::from_fn(|| st.next_job()).collect();
        // Nur das aktuelle, fuer Nachbarn ist erst danach Platz.
        assert_eq!(quick.iter().map(|q| (q.0.path.display().to_string(), q.1)).collect::<Vec<_>>(), [("0.jxr".into(), Job::Quick)]);
        finish(&mut st, "0.jxr".into(), Job::Quick);
        let next: Vec<_> = std::iter::from_fn(|| st.next_job()).map(|q| (q.0.path.display().to_string(), q.1)).collect();
        assert_eq!(next, [("0.jxr".into(), Job::Screen), ("1.jxr".into(), Job::Quick)]);
        // Weitergeblaettert, waehrend 0 noch laeuft: die Schnellfassung wartet nicht darauf.
        st.cur = 5;
        assert!(st.next_job().is_some_and(|j| j.0.path == PathBuf::from("5.jxr") && j.1 == Job::Quick));
        finish(&mut st, "5.jxr".into(), Job::Quick);
        finish(&mut st, "0.jxr".into(), Job::Screen);
        assert!(st.next_job().is_some_and(|j| j.0.path == PathBuf::from("5.jxr") && j.1 == Job::Screen));
        assert!(st.next_job().is_none());
    }

    #[test]
    fn standbilder_von_nachbarvideos_nacheinander() {
        let mut st = state(30, &[]);
        for (i, it) in st.list.iter_mut().enumerate() {
            *it = Item { path: format!("{i}.mp4").into(), kind: Kind::Video, ..it.clone() };
        }
        let first: Vec<_> = std::iter::from_fn(|| st.next_job()).map(|j| j.0.path.display().to_string()).collect();
        assert_eq!(first, ["0.mp4", "1.mp4"]);
        // Das gezeigte Video wartet auf keinen Platz.
        finish(&mut st, "0.mp4".into(), Job::Screen);
        st.next_job().unwrap();
        st.cur = 20;
        assert!(st.next_job().is_some_and(|j| j.0.path == PathBuf::from("20.mp4")));
        assert!(st.next_job().is_none());
    }

    #[test]
    fn startendes_video_hat_vorrang() {
        let mut st = state(300, &[40]);
        st.starting = true;
        assert_eq!(run(&mut st).len(), 1);
        st.starting = false;
        assert!(run(&mut st).len() > 1);
    }

    #[test]
    fn beim_durchfahren_kein_vorrat() {
        let mut st = state(300, &[40]);
        st.only_current = true;
        assert_eq!(run(&mut st).len(), 1);
    }
}
