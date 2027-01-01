//! Anbindung an native/cut.c: Videos untersuchen, Export planen und ausfuehren. Laeuft nie im Hauptthread.
use crate::lang::tr;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct RawInfo {
    dur: f64,
    fps: f64,
    w: c_int,
    h: c_int,
    rot: c_int,
    tracks: c_int,
    hdr: c_int,
    vcodec: [u8; 24],
    acodec: [u8; 24],
}

#[repr(C)]
struct RawSeg {
    path: *const c_char,
    from: f64,
    to: f64,
}

#[repr(C)]
struct RawJob {
    segs: *const RawSeg,
    n: c_int,
    target: *const c_char,
    ext: *const c_char,
    rot: c_int,
    mute: c_int,
    exact: c_int,
    cancel: *const AtomicI32,
    progress: *const AtomicI32,
    err: [u8; 256],
    enc: [u8; 32],
    audio_new: c_int,
    sound: c_int,
    side: c_int,
    fps: f64,
    limit: i64,
    crop: [f64; 4],
    track: c_int,
    gain: f64,
    fade_in: f64,
    fade_out: f64,
    w: c_int,
    h: c_int,
    anim: c_int,
}

extern "C" {
    fn fv_open(path: *const c_char, out: *mut *mut c_void, cancel: *const AtomicI32) -> c_int;
    fn fv_close(s: *mut c_void);
    fn fv_info(s: *mut c_void, i: *mut RawInfo);
    fn fv_keys(s: *mut c_void, out: *mut f64, max: c_int) -> c_int;
    fn fv_key_before(s: *mut c_void, t: f64) -> f64;
    fn fv_end_after(s: *mut c_void, t: f64) -> f64;
    fn fv_frame_at(s: *mut c_void, t: f64) -> f64;
    fn fv_clean(s: *mut c_void, key: f64) -> c_int;
    fn fv_differ(a: *mut c_void, b: *mut c_void) -> c_int;
    fn fv_ext(s: *mut c_void, exact: c_int, rot: c_int, audio: c_int, share: c_int) -> *const c_char;
    fn fv_pick(s: *mut c_void, track: c_int);
    fn fv_track(s: *mut c_void, i: c_int, out: *mut u8, n: c_int) -> c_int;
    fn fv_ext_sound(s: *mut c_void, renew: c_int) -> *const c_char;
    fn fv_thumb(s: *mut c_void, t: f64, bw: c_int, bh: c_int, buf: *mut u8, w: *mut c_int, h: *mut c_int) -> c_int;
    fn fv_still(s: *mut c_void, t: f64, bw: c_int, bh: c_int, buf: *mut u8, w: *mut c_int, h: *mut c_int) -> c_int;
    fn fv_scrub(s: *mut c_void, t: f64, full: c_int, bw: c_int, bh: c_int, buf: *mut u8, w: *mut c_int, h: *mut c_int, at: *mut f64) -> c_int;
    fn fv_export(j: *mut RawJob) -> c_int;
}

static GO: AtomicI32 = AtomicI32::new(0);

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub dur: f64,
    pub fps: f64,
    pub w: u32,
    pub h: u32,
    /// Drehung, die der Player anwenden soll, schon in w und h beruecksichtigt.
    pub rot: u32,
    /// Name je Tonspur.
    pub tracks: Vec<String>,
    /// Nur fuers Protokoll.
    #[allow(dead_code)]
    pub codec: String,
}

impl Info {
    /// Dauer eines Bildes.
    pub fn frame(&self) -> f64 {
        if self.fps > 0.0 { 1.0 / self.fps } else { 0.04 }
    }
}

pub struct Src(*mut c_void);

fn cstr(p: &Path) -> Option<CString> {
    CString::new(p.to_string_lossy().as_bytes()).ok()
}

fn text(b: &[u8]) -> String {
    CStr::from_bytes_until_nul(b).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Src {
    pub fn open(p: &Path) -> Result<Src, i32> {
        let name = cstr(p).ok_or(-1)?;
        let mut s = std::ptr::null_mut();
        let r = unsafe { fv_open(name.as_ptr(), &mut s, &GO) };
        if r < 0 { Err(r) } else { Ok(Src(s)) }
    }

    pub fn info(&self) -> Info {
        let mut i = RawInfo::default();
        unsafe { fv_info(self.0, &mut i) };
        Info { dur: i.dur, fps: i.fps, w: i.w.max(1) as u32, h: i.h.max(1) as u32, rot: i.rot as u32, tracks: (0..i.tracks).map(|n| self.track(n)).collect(), codec: text(&i.vcodec) }
    }

    /// Zum Beispiel "1 Deutsch" oder "2 Kommentar".
    fn track(&self, i: c_int) -> String {
        let mut b = [0u8; 200];
        unsafe { fv_track(self.0, i, b.as_mut_ptr(), 199) };
        let t = text(&b);
        let mut p = t.split('|');
        let (lang, title) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
        let lang = crate::lang::language(lang);
        let name = if title.is_empty() { lang } else { title.chars().take(18).collect() };
        format!("{} {name}", i + 1).trim().into()
    }

    pub fn keys(&self) -> Vec<f64> {
        let mut v = vec![0.0; 20000];
        let n = unsafe { fv_keys(self.0, v.as_mut_ptr(), v.len() as c_int) };
        v.truncate(n.max(0) as usize);
        v
    }

    /// Vorschaubild als BGRA.
    pub fn thumb(&self, t: f64, w: u32, h: u32) -> Option<(u32, u32, Vec<u8>)> {
        self.pixels(t, w, h, false)
    }

    /// Genau das Bild zur Zeit t, hoechstens w x h gross.
    pub fn still(&self, t: f64, w: u32, h: u32) -> Option<(u32, u32, Vec<u8>)> {
        self.pixels(t, w, h, true)
    }

    /// Ein Schritt auf dem Weg zum Bild bei t. Der Puffer gehoert dem Aufrufer und wird wiederverwendet.
    pub fn scrub(&self, t: f64, full: bool, (w, h): (u32, u32), buf: &mut Vec<u8>) -> Step {
        let need = (w * h * 4) as usize;
        if buf.len() < need {
            buf.resize(need, 0);
        }
        let (mut ow, mut oh, mut at) = (0, 0, 0.0);
        let r = unsafe { fv_scrub(self.0, t, full as c_int, w as c_int, h as c_int, buf.as_mut_ptr(), &mut ow, &mut oh, &mut at) };
        let px = || (ow as u32, oh as u32, buf[..(ow * oh * 4) as usize].to_vec());
        match r {
            0 => Step::Working,
            1 => Step::Exact(px()),
            2 => Step::Near(px()),
            _ => Step::Failed,
        }
    }

    fn pixels(&self, t: f64, w: u32, h: u32, exact: bool) -> Option<(u32, u32, Vec<u8>)> {
        let mut b = vec![0u8; (w * h * 4) as usize];
        let (mut ow, mut oh) = (0, 0);
        let f = if exact { fv_still } else { fv_thumb };
        let r = unsafe { f(self.0, t, w as c_int, h as c_int, b.as_mut_ptr(), &mut ow, &mut oh) };
        (r >= 0 && ow > 0 && oh > 0).then(|| {
            b.truncate((ow * oh * 4) as usize);
            (ow as u32, oh as u32, b)
        })
    }
}

pub enum Step {
    Working,
    /// Ein Bild in der Naehe, das genaue kommt noch.
    Near((u32, u32, Vec<u8>)),
    Exact((u32, u32, Vec<u8>)),
    Failed,
}

impl Drop for Src {
    fn drop(&mut self) {
        unsafe { fv_close(self.0) }
    }
}

/// Ein Stueck aus einer Datei, Zeiten in Sekunden.
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub path: PathBuf,
    pub from: f64,
    pub to: f64,
}

/// Was herauskommen soll, soweit es nicht zum Schnitt selbst gehoert.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Opts {
    /// Nur den Ton speichern.
    pub sound: bool,
    /// Hoechstens so viele MB, 0 = egal.
    pub limit: u32,
    /// Kuerzere Seite hoechstens so viele Pixel, 0 = wie das Original.
    pub side: u32,
    /// Hoechstens so viele Bilder je Sekunde, 0 = wie das Original.
    pub fps: u32,
    /// Bewegtes Bild statt Video: 1 GIF, 2 WebP, 3 PNG.
    pub anim: u32,
    /// Jedes Stueck als eigene Datei.
    pub split: bool,
}

impl Opts {
    pub fn bytes(&self) -> u64 {
        self.limit as u64 * 1_000_000
    }
}

/// Alles, was den Export ausser den Stuecken selbst bestimmt.
#[derive(Clone, Debug, Default)]
pub struct Want {
    pub rot: u32,
    pub mute: bool,
    pub crop: Option<[f64; 4]>,
    pub opts: Opts,
    /// Fuer die Zwischenablage: lieber ein Format, das ueberall laeuft.
    pub share: bool,
    pub track: Option<usize>,
    /// 1 = unveraendert.
    pub gain: f64,
    /// Ein- und Ausblenden in Sekunden.
    pub fade: (f64, f64),
}

impl Want {
    /// Muss der Ton dafuer neu kodiert werden?
    fn loud(&self) -> bool {
        self.gain != 1.0 || self.fade != (0.0, 0.0)
    }
}

/// Was beim Export passieren wuerde.
#[derive(Debug, Default)]
pub struct Plan {
    pub exact: Vec<Seg>,
    pub copy: Vec<Seg>,
    /// Was am verlustfreien Weg stoert, schon uebersetzt. Leer: Er liefert genau das Gewuenschte.
    pub issues: Vec<String>,
    /// Verlustfrei geht gar nicht.
    pub no_copy: bool,
    /// Auch neu kodieren geht nicht.
    pub no_exact: bool,
    pub ext_copy: String,
    pub ext_exact: String,
    pub want: Want,
    /// Es muss neu kodiert werden, weil etwas gewuenscht ist, das anders nicht geht.
    pub force: bool,
    /// Ein Plan je Stueck, wenn sie einzeln gespeichert werden.
    pub parts: Vec<Plan>,
}

/// Nahtlos aneinanderliegende Stuecke derselben Datei gehoeren zusammen.
pub fn joined(v: &[Seg]) -> Vec<Seg> {
    let mut out: Vec<Seg> = vec![];
    for s in v {
        match out.last_mut() {
            Some(l) if l.path == s.path && (l.to - s.from).abs() < 0.002 => l.to = s.to,
            _ => out.push(s.clone()),
        }
    }
    out
}

pub fn comma(s: f64, digits: usize) -> String {
    let t = format!("{s:.digits$}");
    if crate::lang::german() { t.replace('.', ",") } else { t }
}

pub fn plan(segs: &[Seg], want: Want) -> Result<Plan, String> {
    if !want.opts.split || segs.len() < 2 {
        return plan_one(segs, want, None);
    }
    let mut p = Plan { want: want.clone(), ..Default::default() };
    for (i, s) in segs.iter().enumerate() {
        let q = plan_one(std::slice::from_ref(s), want.clone(), Some(i + 1))?;
        for l in &q.issues {
            if !p.issues.contains(l) {
                p.issues.push(l.clone());
            }
        }
        p.no_copy |= q.no_copy;
        p.force |= q.force;
        p.parts.push(q);
    }
    if p.issues.len() > 6 {
        let more = p.issues.len() - 5;
        p.issues.truncate(5);
        p.issues.push(tr("und {} weitere Abweichungen").replace("{}", &more.to_string()));
    }
    (p.ext_copy, p.ext_exact) = (p.parts[0].ext_copy.clone(), p.parts[0].ext_exact.clone());
    Ok(p)
}

/// number: Nummer des Stuecks, wenn es eine eigene Datei wird.
fn plan_one(segs: &[Seg], want: Want, number: Option<usize>) -> Result<Plan, String> {
    let (rot, mute, o) = (want.rot, want.mute, want.opts);
    let mut exact = joined(segs);
    let mut src: Vec<(PathBuf, Src, Info)> = vec![];
    let mut at = vec![];
    for s in &exact {
        let i = match src.iter().position(|x| x.0 == s.path) {
            Some(i) => i,
            None => {
                let o = Src::open(&s.path).map_err(|_| tr("Eine der Dateien lässt sich nicht mehr öffnen.").to_string())?;
                let info = o.info();
                unsafe { fv_pick(o.0, want.track.map_or(-1, |t| t as c_int)) };
                src.push((s.path.clone(), o, info));
                src.len() - 1
            }
        };
        at.push(i);
    }
    // Genau an den Bildern schneiden, die beim Setzen der Schnitte zu sehen waren.
    for (s, &i) in exact.iter_mut().zip(&at) {
        let (x, dur) = (&src[i].1, src[i].2.dur);
        if s.from > 0.0 {
            s.from = unsafe { fv_frame_at(x.0, s.from) };
        }
        if s.to < dur - 0.002 {
            s.to = unsafe { fv_frame_at(x.0, s.to) }.max(s.from + 0.001);
        }
    }
    let many = exact.len() > 1;
    let mut p = Plan { want: want.clone(), ..Default::default() };
    let first = at[0];
    if o.sound {
        if src.iter().all(|s| s.2.tracks.is_empty()) {
            return Err(tr("Das Video hat keinen Ton.").into());
        }
        let renew = want.loud() || at.iter().any(|&i| unsafe { fv_differ(src[first].1 .0, src[i].1 .0) } & 2 != 0);
        p.want.mute = false;
        p.ext_copy = unsafe { CStr::from_ptr(fv_ext_sound(src[first].1 .0, renew as c_int)) }.to_string_lossy().into_owned();
        p.copy = exact;
        return Ok(p);
    }
    if o.anim > 0 {
        p.ext_exact = ["gif", "webp", "png"][o.anim as usize - 1].into();
        (p.exact, p.force, p.no_copy) = (exact, true, true);
        return Ok(p);
    }
    let differ = at.iter().fold(0, |d, &i| d | if i == first { 0 } else { unsafe { fv_differ(src[first].1 .0, src[i].1 .0) } });
    if differ & 4 != 0 {
        p.issues.push(tr("HDR- und SDR-Videos lassen sich nicht zusammenfügen.").into());
        (p.no_copy, p.no_exact) = (true, true);
        return Ok(p);
    }
    let sound_new = !mute && (differ & 2 != 0 || want.loud());
    if differ & 1 != 0 {
        p.no_copy = true;
        p.issues.push(tr("Die Clips haben unterschiedliche Formate oder Auflösungen. Verlustfrei lassen sie sich nicht zusammenfügen.").into());
    } else {
        let mut lines = vec![];
        for (n, (s, &i)) in exact.iter().zip(&at).enumerate() {
            let (x, info) = (&src[i].1, &src[i].2);
            let half = info.frame() * 0.6;
            let who = |de: &'static str| if many { tr(de).replace("{}", &(n + 1).to_string()) } else { String::new() };
            let key = unsafe { fv_key_before(x.0, s.from) };
            let end = unsafe { fv_end_after(x.0, s.to) };
            // Liegt das Herausgeschnittene zwischen zwei Keyframes, bleibt beim Kopieren alles drin.
            if let Some(l) = p.copy.last_mut().filter(|l| l.path == s.path && key < l.to && s.from > l.from) {
                l.to = end;
                lines.push(tr("Der Schnitt vor Teil {} ist zu kurz: Verlustfrei bliebe die Stelle im Video.").replace("{}", &(n + 1).to_string()));
                continue;
            }
            let (early, late) = (s.from - key, end.min(info.dur) - s.to);
            let mut t = vec![];
            if early > half {
                t.push(tr("beginnt {} s früher").replace("{}", &comma(early, if early < 0.95 { 2 } else { 1 })));
            }
            if late > half {
                t.push(tr("endet {} s später").replace("{}", &comma(late, if late < 0.95 { 2 } else { 1 })));
            }
            if !t.is_empty() {
                let t = t.join(tr(" und "));
                let name = match number {
                    Some(n) => tr("Teil {}").replace("{}", &n.to_string()),
                    None if many => who("Teil {}"),
                    None => tr("Das Video").into(),
                };
                lines.push(format!("{name} {t}"));
            }
            if n > 0 && unsafe { fv_clean(x.0, key) } == 0 {
                lines.push(tr("Vor Teil {} sind kurze Bildfehler möglich.").replace("{}", &(n + 1).to_string()));
            }
            p.copy.push(Seg { path: s.path.clone(), from: key, to: end });
        }
        if !lines.is_empty() {
            let more = lines.len().saturating_sub(4);
            lines.truncate(4);
            p.issues.push(tr("Verlustfrei geht nur ab einem Keyframe:").into());
            p.issues.extend(lines);
            if more > 0 {
                p.issues.push(tr("und {} weitere Abweichungen").replace("{}", &more.to_string()));
            }
        }
        if !mute && differ & 2 != 0 {
            p.issues.push(tr("Die Tonspuren passen nicht zusammen, der Ton wird neu kodiert.").into());
        }
    }
    let ext = |exact| unsafe {
        let audio = if mute { 0 } else if sound_new { 2 } else { 1 };
        CStr::from_ptr(fv_ext(src[first].1 .0, exact, rot as c_int, audio, want.share as c_int)).to_string_lossy().into_owned()
    };
    (p.ext_copy, p.ext_exact) = (ext(0), ext(1));
    let info = &src[first].2;
    p.force = want.crop.is_some() || o.side > 0 && o.side < info.w.min(info.h) || o.fps > 0 && (o.fps as f64) < info.fps - 0.01;
    if o.limit > 0 {
        // Passt es schon unveraendert, bleibt es verlustfrei. Genau zeigt sich das erst hinterher.
        let all: f64 = exact.iter().zip(&at).map(|(s, &i)| {
            let size = std::fs::metadata(crate::long::exact(&s.path)).map_or(f64::MAX, |m| m.len() as f64);
            size * ((s.to - s.from) / src[i].2.dur).min(1.0)
        }).sum();
        p.force |= all > o.bytes() as f64 * 0.98 || !p.issues.is_empty();
        p.ext_exact = "mp4".into();
    }
    if p.force {
        p.issues.clear();
    }
    p.exact = exact;
    Ok(p)
}

#[derive(Default)]
pub struct Status {
    pub cancel: AtomicI32,
    /// Promille
    pub progress: AtomicI32,
    /// Fertige und alle Dateien dieses Exports.
    pub done: AtomicI32,
    pub files: AtomicI32,
}

impl Status {
    pub fn shown(&self) -> i32 {
        let n = self.files.load(Ordering::Relaxed).max(1);
        (self.done.load(Ordering::Relaxed) * 1000 + self.progress.load(Ordering::Relaxed)) / n
    }
}

#[derive(Default)]
pub struct Done {
    pub enc: String,
    pub size: u64,
    /// Bildgroesse, falls neu kodiert wurde.
    pub dim: (u32, u32),
}

/// Fuehrt den Plan aus. Mit Zielgroesse notfalls mehrmals, bis es passt.
pub fn run(p: &Plan, exact: bool, target: &Path, st: &Arc<Status>) -> Result<Done, String> {
    let limit = p.want.opts.bytes();
    if !exact {
        let d = export(&p.copy, target, &p.ext_copy, &p.want, false, 0, st)?;
        if limit == 0 || p.want.opts.sound || d.size <= limit {
            return Ok(d);
        }
        st.progress.store(0, Ordering::Relaxed);
    }
    let (mut goal, mut want) = (limit, p.want.clone());
    for n in 0.. {
        let d = export(&p.exact, target, &p.ext_exact, &want, true, goal, st)?;
        if limit == 0 || d.size <= limit {
            return Ok(d);
        }
        crate::log(|| format!("zu gross: {} statt {limit}, Versuch {n}", d.size));
        if n == 4 {
            break;
        }
        if want.opts.anim > 0 {
            // Bewegte Bilder kennen keine Datenrate, da hilft nur weniger Flaeche.
            let small = d.dim.0.min(d.dim.1) as f64 * (limit as f64 / d.size as f64).sqrt() * 0.94;
            if small < 64.0 {
                break;
            }
            want.opts.side = small as u32;
        }
        goal = (goal as f64 * (limit as f64 / d.size as f64).min(0.98) * 0.97) as u64;
        st.progress.store(0, Ordering::Relaxed);
    }
    Err(tr("So klein geht es bei dieser Länge nicht.").into())
}

/// Err mit leerem Text: abgebrochen.
fn export(segs: &[Seg], target: &Path, ext: &str, want: &Want, exact: bool, limit: u64, st: &Arc<Status>) -> Result<Done, String> {
    let bad = || tr("Der Dateiname ist ungültig.").to_string();
    let names: Vec<CString> = segs.iter().map(|s| cstr(&s.path).ok_or_else(bad)).collect::<Result<_, _>>()?;
    let raw: Vec<RawSeg> = segs.iter().zip(&names).map(|(s, n)| RawSeg { path: n.as_ptr(), from: s.from, to: s.to }).collect();
    let o = want.opts;
    let (to, ext) = (cstr(target).ok_or_else(bad)?, CString::new(ext).unwrap_or_default());
    let mut j = RawJob {
        segs: raw.as_ptr(),
        n: raw.len() as c_int,
        target: to.as_ptr(),
        ext: ext.as_ptr(),
        rot: want.rot as c_int,
        mute: want.mute as c_int,
        exact: exact as c_int,
        cancel: &st.cancel,
        progress: &st.progress,
        err: [0; 256],
        enc: [0; 32],
        audio_new: 0,
        sound: o.sound as c_int,
        side: if exact { o.side as c_int } else { 0 },
        fps: if exact { o.fps as f64 } else { 0.0 },
        limit: limit as i64,
        crop: want.crop.filter(|_| exact).unwrap_or_default(),
        track: want.track.map_or(-1, |t| t as c_int),
        gain: want.gain,
        fade_in: want.fade.0,
        fade_out: want.fade.1,
        w: 0,
        h: 0,
        anim: o.anim as c_int,
    };
    let r = unsafe { fv_export(&mut j) };
    if r == 0 {
        let size = std::fs::metadata(target).map_or(0, |m| m.len());
        return Ok(Done { enc: text(&j.enc), size, dim: (j.w as u32, j.h as u32) });
    }
    if st.cancel.load(Ordering::Relaxed) != 0 {
        return Err(String::new());
    }
    let e = text(&j.err);
    crate::log(|| format!("Export gescheitert: {r} {e}"));
    Err(match e.as_str() {
        "encoder" => tr("Auf diesem PC wurde kein passender Video-Encoder gefunden.").into(),
        "decoder" => tr("Dieses Format lässt sich nicht neu kodieren.").into(),
        "hdr" => tr("HDR- und SDR-Videos lassen sich nicht zusammenfügen.").into(),
        "tight" => tr("So klein geht es bei dieser Länge nicht.").into(),
        "silent" => tr("Das Video hat keinen Ton.").into(),
        "empty" => tr("In einem der Teile wurde kein Bild gefunden.").into(),
        _ if e.contains("No space") => tr("Auf dem Laufwerk ist nicht genug Platz.").into(),
        _ => e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(p: &str, from: f64, to: f64) -> Seg {
        Seg { path: p.into(), from, to }
    }

    #[test]
    fn stuecke_verbinden() {
        let v = [s("a", 0.0, 2.0), s("a", 2.0, 5.0), s("a", 6.0, 7.0), s("b", 7.0, 8.0), s("a", 0.0, 1.0)];
        assert_eq!(joined(&v), [s("a", 0.0, 5.0), s("a", 6.0, 7.0), s("b", 7.0, 8.0), s("a", 0.0, 1.0)]);
    }
}
