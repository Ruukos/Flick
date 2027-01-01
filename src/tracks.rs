//! Tonspuren, die Windows nicht (oder nur in Stereo) abspielt, und Untertitel aus der Videodatei.
//!
//! Das Bild kommt weiter von der Media Engine. Sie gibt die Zeit vor, Ton und Untertitel richten sich danach.
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;

#[repr(C)]
struct RawStream {
    index: c_int,
    kind: c_int,
    channels: c_int,
    is_default: c_int,
    forced: c_int,
    sdh: c_int,
    codec: [c_char; 24],
    lang: [c_char; 16],
    title: [c_char; 128],
}

#[repr(C)]
struct Packet {
    data: *const f32,
    frames: c_int,
    pts: f64,
}

#[repr(C)]
struct RawImage {
    data: *const u8,
    x: c_int,
    y: c_int,
    w: c_int,
    h: c_int,
    cw: c_int,
    ch: c_int,
    bitmap: c_int,
}

extern "C" {
    fn fm_open(path: *const c_char, out: *mut *mut c_void) -> c_int;
    fn fm_stream(m: *mut c_void, i: c_int, s: *mut RawStream) -> c_int;
    fn fm_fonts(m: *mut c_void) -> c_int;
    fn fm_select(m: *mut c_void, audio: c_int, sub: c_int, rate: c_int, channels: c_int, mask: u64) -> c_int;
    fn fm_seek(m: *mut c_void, t: f64) -> c_int;
    fn fm_read(m: *mut c_void, out: *mut Packet) -> c_int;
    fn fm_render(m: *mut c_void, t: f64, w: c_int, h: c_int, out: *mut RawImage) -> c_int;
    fn fm_abort(m: *mut c_void);
    fn fm_close(m: *mut c_void);
}

struct Media(*mut c_void);
// Lesen darf nur der Lese-Thread, das Zeichnen ist in media.c abgesichert.
unsafe impl Send for Media {}
unsafe impl Sync for Media {}

impl Drop for Media {
    fn drop(&mut self) {
        unsafe { fm_close(self.0) }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Stream {
    pub index: i32,
    pub audio: bool,
    pub channels: i32,
    pub default: bool,
    pub forced: bool,
    pub codec: String,
    pub lang: String,
    pub title: String,
}

impl Stream {
    /// Text fuers Menue, zum Beispiel "Deutsch, Dolby Digital Plus 5.1".
    pub fn label(&self, n: usize) -> String {
        let lang = language(&self.lang, crate::lang::german());
        let mut t = if lang.is_empty() { format!("{n}") } else { lang };
        if !self.title.is_empty() && self.title != t {
            t = format!("{t}, {}", self.title);
        }
        if self.audio {
            let codec = match self.codec.as_str() {
                "ac3" => "Dolby Digital".into(),
                "eac3" => "Dolby Digital Plus".into(),
                "truehd" => "Dolby TrueHD".into(),
                c => c.to_uppercase(),
            };
            let ch = match self.channels {
                1 => "Mono".into(),
                2 => "Stereo".into(),
                6 => "5.1".into(),
                7 => "6.1".into(),
                8 => "7.1".into(),
                n => format!("{n}.0"),
            };
            t = format!("{t} ({codec} {ch})");
        }
        // Ein & waere im Menue eine Tastenmarke, ein Tabulator eine Spalte.
        t.replace('&', "&&").replace('\t', " ")
    }
}

/// Kuerzel, wie sie in Videodateien stehen, mit englischem und deutschem Namen. Windows kennt die dreistelligen nicht
/// und nennt Namen nur in seiner eigenen Sprache.
#[rustfmt::skip]
const LANGUAGES: &[(&str, &str, &str)] = &[
    ("en eng", "English", "Englisch"),
    ("de deu ger", "German", "Deutsch"),
    ("fr fra fre", "French", "Französisch"),
    ("es spa", "Spanish", "Spanisch"),
    ("it ita", "Italian", "Italienisch"),
    ("pt por", "Portuguese", "Portugiesisch"),
    ("nl nld dut", "Dutch", "Niederländisch"),
    ("ja jpn", "Japanese", "Japanisch"),
    ("zh zho chi cmn", "Chinese", "Chinesisch"),
    ("yue", "Cantonese", "Kantonesisch"),
    ("ko kor", "Korean", "Koreanisch"),
    ("ru rus", "Russian", "Russisch"),
    ("uk ukr", "Ukrainian", "Ukrainisch"),
    ("be bel", "Belarusian", "Belarussisch"),
    ("pl pol", "Polish", "Polnisch"),
    ("cs ces cze", "Czech", "Tschechisch"),
    ("sk slk slo", "Slovak", "Slowakisch"),
    ("sl slv", "Slovenian", "Slowenisch"),
    ("hr hrv", "Croatian", "Kroatisch"),
    ("sr srp", "Serbian", "Serbisch"),
    ("bs bos", "Bosnian", "Bosnisch"),
    ("mk mkd mac", "Macedonian", "Mazedonisch"),
    ("bg bul", "Bulgarian", "Bulgarisch"),
    ("ro ron rum", "Romanian", "Rumänisch"),
    ("hu hun", "Hungarian", "Ungarisch"),
    ("el ell gre", "Greek", "Griechisch"),
    ("tr tur", "Turkish", "Türkisch"),
    ("ar ara", "Arabic", "Arabisch"),
    ("he heb", "Hebrew", "Hebräisch"),
    ("fa fas per", "Persian", "Persisch"),
    ("ur urd", "Urdu", "Urdu"),
    ("hi hin", "Hindi", "Hindi"),
    ("bn ben", "Bengali", "Bengalisch"),
    ("pa pan", "Punjabi", "Punjabi"),
    ("ta tam", "Tamil", "Tamil"),
    ("te tel", "Telugu", "Telugu"),
    ("kn kan", "Kannada", "Kannada"),
    ("ml mal", "Malayalam", "Malayalam"),
    ("mr mar", "Marathi", "Marathi"),
    ("gu guj", "Gujarati", "Gujarati"),
    ("th tha", "Thai", "Thailändisch"),
    ("vi vie", "Vietnamese", "Vietnamesisch"),
    ("id ind", "Indonesian", "Indonesisch"),
    ("ms msa may", "Malay", "Malaiisch"),
    ("fil tgl", "Filipino", "Filipino"),
    ("sv swe", "Swedish", "Schwedisch"),
    ("no nor", "Norwegian", "Norwegisch"),
    ("nb nob", "Norwegian (Bokmål)", "Norwegisch (Bokmål)"),
    ("nn nno", "Norwegian (Nynorsk)", "Norwegisch (Nynorsk)"),
    ("da dan", "Danish", "Dänisch"),
    ("fi fin", "Finnish", "Finnisch"),
    ("is isl ice", "Icelandic", "Isländisch"),
    ("et est", "Estonian", "Estnisch"),
    ("lv lav", "Latvian", "Lettisch"),
    ("lt lit", "Lithuanian", "Litauisch"),
    ("ca cat", "Catalan", "Katalanisch"),
    ("eu eus baq", "Basque", "Baskisch"),
    ("gl glg", "Galician", "Galicisch"),
    ("ga gle", "Irish", "Irisch"),
    ("cy cym wel", "Welsh", "Walisisch"),
    ("sq sqi alb", "Albanian", "Albanisch"),
    ("hy hye arm", "Armenian", "Armenisch"),
    ("ka kat geo", "Georgian", "Georgisch"),
    ("az aze", "Azerbaijani", "Aserbaidschanisch"),
    ("kk kaz", "Kazakh", "Kasachisch"),
    ("uz uzb", "Uzbek", "Usbekisch"),
    ("mn mon", "Mongolian", "Mongolisch"),
    ("af afr", "Afrikaans", "Afrikaans"),
    ("sw swa", "Swahili", "Suaheli"),
    ("ne nep", "Nepali", "Nepalesisch"),
    ("si sin", "Sinhala", "Singhalesisch"),
    ("my mya bur", "Burmese", "Birmanisch"),
    ("km khm", "Khmer", "Khmer"),
    ("lo lao", "Lao", "Laotisch"),
    ("bo bod tib", "Tibetan", "Tibetisch"),
    ("la lat", "Latin", "Latein"),
];

/// Sprachname in der Sprache von Flick. Unbekanntes bleibt als Kuerzel stehen, "pt-BR" behaelt sein Land.
fn language(code: &str, german: bool) -> String {
    let (base, region) = code.split_once(['-', '_']).unwrap_or((code, ""));
    let base = base.to_ascii_lowercase();
    // Nicht angegeben, mehrere, keine Sprache.
    if ["", "und", "mul", "zxx", "mis"].contains(&base.as_str()) {
        return String::new();
    }
    let Some(l) = LANGUAGES.iter().find(|l| l.0.split(' ').any(|c| c == base)) else { return code.into() };
    let name = if german { l.2 } else { l.1 };
    if region.is_empty() { name.into() } else { format!("{name} ({region})") }
}

/// Fertig gezeichneter Untertitel. Liegt in einer gedachten Flaeche von `canvas`, die auf dem Videobild liegt.
pub struct Image {
    pub px: Vec<u8>,
    pub rect: (i32, i32, i32, i32),
    pub canvas: (i32, i32),
    /// Fertige Bilder von Blu-ray oder DVD. Deren Flaeche kann hoeher sein als das beschnittene Video.
    pub bitmap: bool,
}

/// Zeit der Media Engine, zwischen den Abfragen weitergerechnet.
struct Clock {
    base: f64,
    at: Instant,
    playing: bool,
}

impl Clock {
    fn now(&self) -> f64 {
        if self.playing { self.base + self.at.elapsed().as_secs_f64() } else { self.base }
    }

    fn feed(&mut self, t: f64, playing: bool) {
        let p = self.now();
        let err = t - p;
        // Die Media Engine meldet die Zeit etwas unruhig, deshalb nur sanft nachfuehren.
        self.base = if playing && self.playing && err.abs() < 0.12 { p + err * 0.03 } else { t };
        self.at = Instant::now();
        self.playing = playing;
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Format {
    rate: u32,
    channels: u16,
    mask: u32,
}

#[derive(Default)]
struct Queue {
    /// Zeitpunkt des ersten Werts in `data`.
    pts: f64,
    data: VecDeque<f32>,
}

/// Was abgespielt werden soll. -1 heisst nichts.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Choice {
    audio: i32,
    sub: i32,
}

struct Shared {
    quit: AtomicBool,
    clock: Mutex<Clock>,
    choice: Mutex<Choice>,
    streams: Mutex<Vec<Stream>>,
    queue: Mutex<Queue>,
    gain: AtomicU32,
    /// Der Ton kommt von hier, die Media Engine soll schweigen.
    own: AtomicBool,
    /// Ausgabe ist weg oder hat gewechselt.
    lost: AtomicBool,
    size: AtomicU64,
    image: Mutex<Option<Arc<Image>>>,
    image_gen: AtomicU32,
}

fn get<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Untertitel: von selbst nur, wenn die Datei sie vorsieht, sonst nach der letzten Wahl.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Subs {
    Auto,
    Off,
    On,
}

/// Vorlieben aus den Einstellungen: Begriffe, durch Semikolon getrennt. Der erste, der passt, gewinnt.
#[derive(Clone, Default)]
pub struct Rules {
    pub audio: String,
    pub subs: String,
}

pub struct Tracks {
    s: Arc<Shared>,
    pub seen: u32,
    pub own: bool,
}

impl Tracks {
    /// `silent`: Windows findet in der Datei keinen Ton, den es abspielen kann.
    pub fn open(path: &Path, silent: bool, subs: Subs, rules: Rules, gain: f64) -> Tracks {
        let s = Arc::new(Shared {
            quit: AtomicBool::new(false),
            clock: Mutex::new(Clock { base: 0.0, at: Instant::now(), playing: false }),
            choice: Mutex::new(Choice { audio: -1, sub: -1 }),
            streams: Mutex::new(vec![]),
            queue: Mutex::default(),
            gain: AtomicU32::new((gain as f32).to_bits()),
            own: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            size: AtomicU64::new(0),
            image: Mutex::new(None),
            image_gen: AtomicU32::new(0),
        });
        let (t, path) = (s.clone(), path.to_path_buf());
        std::thread::spawn(move || read(t, path, silent, subs, rules));
        Tracks { s, seen: 0, own: false }
    }

    pub fn feed(&self, t: f64, playing: bool) {
        if t.is_finite() {
            get(&self.s.clock).feed(t, playing);
        }
    }

    pub fn set_gain(&self, g: f64) {
        self.s.gain.store((g as f32).to_bits(), SeqCst);
    }

    /// Groesse des Videobilds auf dem Bildschirm.
    pub fn set_size(&self, w: u32, h: u32) {
        self.s.size.store((w as u64) << 32 | h as u64, SeqCst);
    }

    /// Hat gerade der eigene Ton uebernommen oder aufgehoert?
    pub fn own_changed(&mut self) -> bool {
        let o = self.s.own.load(SeqCst);
        std::mem::replace(&mut self.own, o) != o
    }

    /// Neuer Untertitel seit dem letzten Aufruf. Some(None) heisst: nichts mehr zeigen.
    pub fn image(&mut self) -> Option<Option<Arc<Image>>> {
        let g = self.s.image_gen.load(SeqCst);
        if std::mem::replace(&mut self.seen, g) == g {
            return None;
        }
        Some(get(&self.s.image).clone())
    }

    pub fn streams(&self) -> Vec<Stream> {
        get(&self.s.streams).clone()
    }

    pub fn chosen(&self) -> (i32, i32) {
        let c = *get(&self.s.choice);
        (c.audio, c.sub)
    }

    /// Wendet eine gerade geaenderte Vorliebe auf das laufende Video an. Ohne Treffer bleibt alles, wie es ist.
    pub fn prefer(&self, audio: bool, rule: &str) {
        let hit = wanted(&get(&self.s.streams), audio, rule).map(|s| s.index);
        if let Some(i) = hit {
            let mut c = get(&self.s.choice);
            *(if audio { &mut c.audio } else { &mut c.sub }) = i;
        }
    }

    pub fn choose_audio(&self, i: i32) {
        get(&self.s.choice).audio = i;
    }

    pub fn choose_sub(&self, i: i32) {
        get(&self.s.choice).sub = i;
    }
}

impl Drop for Tracks {
    fn drop(&mut self) {
        self.s.quit.store(true, SeqCst);
    }
}

fn text(s: &[c_char]) -> String {
    unsafe { CStr::from_ptr(s.as_ptr()) }.to_string_lossy().trim().into()
}

/// Was Windows ohne Zusatzpakete nicht zuverlaessig abspielt. Mehr als zwei Kanaele gehen immer ueber den eigenen Weg.
fn needs_own(s: &Stream) -> bool {
    s.channels > 2 || matches!(s.codec.as_str(), "ac3" | "eac3" | "dts" | "truehd" | "mlp")
}

fn words(t: &str) -> Vec<String> {
    t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(Into::into).collect()
}

/// Passt jedes Wort des Begriffs zur Spur? Gesucht wird im Sprachkuerzel, im Namen der Sprache und im Titel,
/// immer nach ganzen Woertern, damit "eng" nicht "Bengali" findet.
fn fits(s: &Stream, term: &[String]) -> bool {
    let row = |w: &str| LANGUAGES.iter().find(|l| l.0.split(' ').any(|c| c == w));
    let code = words(&s.lang);
    let own = code.first().and_then(|c| row(c));
    let title = words(&s.title);
    term.iter().all(|w| {
        if code.contains(w) {
            return true;
        }
        // Ein Sprachkuerzel meint die Sprache der Spur, egal in welcher Schreibweise. Im Titel zaehlt es nur, wenn die
        // Datei keine Sprache nennt.
        if let (Some(r), Some(o)) = (row(w), own) {
            return r.0 == o.0;
        }
        own.is_some_and(|l| words(l.1).contains(w) || words(l.2).contains(w))
            || title.iter().any(|t| t == w || !w.is_ascii() && t.contains(w.as_str()))
    })
}

/// Die Spur, die zum ersten passenden Begriff gehoert.
fn wanted<'a>(all: &'a [Stream], audio: bool, rule: &str) -> Option<&'a Stream> {
    rule.split(';').map(words).filter(|t| !t.is_empty()).find_map(|term| {
        // Spuren nur fuer Schilder und Lieder erst nehmen, wenn es nichts anderes gibt oder danach gefragt ist.
        let partial = |s: &Stream| {
            let part = |w: &String| ["signs", "songs", "forced"].contains(&w.as_str());
            !term.iter().any(part) && (s.forced || words(&s.title).iter().any(part))
        };
        all.iter().filter(|s| s.audio == audio && fits(s, &term)).min_by_key(|s| (partial(s), !s.default))
    })
}

fn pick(all: &[Stream], silent: bool, subs: Subs, rules: &Rules) -> Choice {
    let first = |audio: bool| {
        all.iter().find(|s| s.audio == audio && s.default).or_else(|| all.iter().find(|s| s.audio == audio))
    };
    // Bei mehreren Tonspuren entscheidet sonst Windows, welche es spielt. Die gewuenschte kommt dann immer von hier.
    let many = all.iter().filter(|s| s.audio).count() > 1;
    let audio = match wanted(all, true, &rules.audio).filter(|_| many) {
        Some(s) => s.index,
        None => first(true).filter(|s| silent || needs_own(s)).map_or(-1, |s| s.index),
    };
    let rule = wanted(all, false, &rules.subs);
    let sub = match subs {
        Subs::Off => None,
        Subs::Auto => rule.or_else(|| all.iter().find(|s| !s.audio && (s.default || s.forced))),
        Subs::On => rule.or_else(|| first(false)),
    };
    Choice { audio, sub: sub.map_or(-1, |s| s.index) }
}

/// Codec des Videobilds, zum Beispiel "hevc". Err: Der Aufbau der Datei ist nicht lesbar.
pub fn video_codec(path: &Path) -> std::result::Result<Option<String>, i32> {
    let name = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| 0)?;
    let mut p = std::ptr::null_mut();
    let r = unsafe { fm_open(name.as_ptr(), &mut p) };
    if r < 0 {
        return Err(r);
    }
    let m = Media(p);
    let mut raw: RawStream = unsafe { std::mem::zeroed() };
    let mut i = 0;
    while unsafe { fm_stream(m.0, i, &mut raw) } == 0 {
        if raw.kind == 4 {
            return Ok(Some(text(&raw.codec)));
        }
        i += 1;
    }
    Ok(None)
}

/// Liest die Datei der Wiedergabe voraus und verteilt Ton und Untertitel.
fn read(s: Arc<Shared>, path: PathBuf, silent: bool, subs: Subs, rules: Rules) {
    let t = Instant::now();
    let Ok(name) = CString::new(path.to_string_lossy().as_bytes()) else { return };
    let mut p = std::ptr::null_mut();
    let r = unsafe { fm_open(name.as_ptr(), &mut p) };
    if r < 0 {
        return crate::log(|| format!("Spuren nicht lesbar: {r}"));
    }
    let m = Arc::new(Media(p));
    let mut all = vec![];
    let mut raw: RawStream = unsafe { std::mem::zeroed() };
    while unsafe { fm_stream(m.0, all.len() as c_int, &mut raw) } == 0 {
        let mut title = text(&raw.title);
        // Untertitel fuer Hoergeschaedigte sind oft nur markiert, der Name sagt nichts dazu.
        if raw.sdh != 0 && !words(&title).iter().any(|w| w == "sdh") {
            title = if title.is_empty() { "SDH".into() } else { format!("{title}, SDH") };
        }
        all.push((raw.kind, Stream {
            index: raw.index,
            audio: raw.kind == 0,
            channels: raw.channels,
            default: raw.is_default != 0,
            forced: raw.forced != 0,
            codec: text(&raw.codec),
            lang: text(&raw.lang),
            title,
        }));
    }
    let other: Vec<_> = all.iter().filter(|x| x.0 == 3).map(|x| x.1.codec.clone()).collect();
    let all: Vec<_> = all.into_iter().filter(|x| x.0 < 2).map(|x| x.1).collect();
    let start = pick(&all, silent, subs, &rules);
    crate::log(|| {
        let l: Vec<_> = all.iter().map(|s| format!("{} {} {}ch", s.index, s.codec, s.channels)).collect();
        format!("Spuren in {:?}: {l:?}, unbekannt {other:?}, Schriften {}, Windows ohne Ton: {silent}, {start:?}", t.elapsed(), unsafe { fm_fonts(m.0) })
    });
    if all.is_empty() {
        return;
    }
    *get(&s.choice) = start;
    *get(&s.streams) = all;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let mut now = Choice { audio: -1, sub: -1 };
    let mut fmt = Format { rate: 48000, channels: 2, mask: 3 };
    let mut drawing = false;
    let (mut from, mut to, mut end, mut sought) = (0.0, 0.0, false, Instant::now());
    // Laeuft der Ausgabe-Thread noch?
    let mut player: Option<(std::thread::JoinHandle<()>, Arc<AtomicBool>)> = None;
    while !s.quit.load(SeqCst) {
        let want = *get(&s.choice);
        let lost = s.lost.swap(false, SeqCst);
        let mut jump = false;
        if want != now || lost {
            if let Some((t, stop)) = player.take() {
                stop.store(true, SeqCst);
                let _ = t.join();
            }
            if want.audio >= 0 {
                match format() {
                    Ok(f) => fmt = f,
                    Err(e) => crate::log(|| format!("Tonausgabe: {e}")),
                }
            }
            let bad = unsafe { fm_select(m.0, want.audio, want.sub, fmt.rate as i32, fmt.channels as i32, fmt.mask as u64) };
            crate::log(|| format!("Auswahl {want:?}, Ausgabe {fmt:?}, Fehler {bad}"));
            now = want;
            get(&s.queue).data.clear();
            if want.audio < 0 || bad & 1 != 0 {
                s.own.store(false, SeqCst);
            } else {
                let stop = Arc::new(AtomicBool::new(false));
                let (a, b) = (s.clone(), stop.clone());
                player = Some((std::thread::spawn(move || play(a, b, fmt)), stop));
            }
            if want.sub >= 0 && !drawing {
                drawing = true;
                let (a, b) = (s.clone(), m.clone());
                std::thread::spawn(move || draw(a, b));
            }
            jump = true;
        }
        if now.audio < 0 && now.sub < 0 {
            sleep(Duration::from_millis(30));
            continue;
        }
        let pos = get(&s.clock).now();
        if player.is_some() {
            let q = get(&s.queue);
            from = if q.data.is_empty() { to } else { q.pts };
        }
        jump |= (pos < from - 0.5 || pos > to + 0.5 && !end) && sought.elapsed() > Duration::from_millis(200);
        if jump {
            unsafe { fm_seek(m.0, pos) };
            get(&s.queue).data.clear();
            (from, to, end, sought) = (pos, pos, false, Instant::now());
        }
        if end || to > pos + 3.0 {
            sleep(Duration::from_millis(10));
            continue;
        }
        let mut k = Packet { data: std::ptr::null(), frames: 0, pts: -1.0 };
        match unsafe { fm_read(m.0, &mut k) } {
            1 => {
                let n = k.frames as usize * fmt.channels as usize;
                let px = unsafe { std::slice::from_raw_parts(k.data, n) };
                let mut q = get(&s.queue);
                let have = q.data.len() as f64 / fmt.channels as f64 / fmt.rate as f64;
                // Kleine Rundungsfehler in den Zeitangaben nicht als Luecke behandeln.
                if q.data.is_empty() || (q.pts + have - k.pts).abs() > 0.05 {
                    if !q.data.is_empty() && k.pts > q.pts + have && k.pts < q.pts + have + 2.0 {
                        let gap = ((k.pts - q.pts - have) * fmt.rate as f64) as usize * fmt.channels as usize;
                        q.data.extend(std::iter::repeat_n(0.0, gap));
                    } else {
                        q.data.clear();
                        q.pts = k.pts;
                    }
                }
                q.data.extend(px);
                to = q.pts + q.data.len() as f64 / fmt.channels as f64 / fmt.rate as f64;
                drop(q);
                if !s.own.swap(true, SeqCst) {
                    crate::log(|| format!("eigener Ton ab {:.2} s", k.pts));
                }
            }
            2 if player.is_none() || k.pts > to => to = to.max(k.pts),
            -1 => end = true,
            -2 => {
                crate::log(|| format!("Lesefehler bei {to:.2} s"));
                end = true;
            }
            _ => {}
        }
    }
    unsafe { fm_abort(m.0) };
    if let Some((t, stop)) = player {
        stop.store(true, SeqCst);
        let _ = t.join();
    }
}

/// Zeichnet die Untertitel, sobald sich etwas daran aendert.
fn draw(s: Arc<Shared>, m: Arc<Media>) {
    let mut last = Instant::now();
    let mut first = true;
    while !s.quit.load(SeqCst) {
        let size = s.size.load(SeqCst);
        let (w, h) = ((size >> 32) as i32, size as u32 as i32);
        if w < 16 || h < 16 {
            sleep(Duration::from_millis(5));
            continue;
        }
        let t = get(&s.clock).now();
        let mut i: RawImage = unsafe { std::mem::zeroed() };
        if unsafe { fm_render(m.0, t, w, h, &mut i) } != 0 {
            let img = (i.w > 0 && i.h > 0 && !i.data.is_null()).then(|| {
                let px = unsafe { std::slice::from_raw_parts(i.data, i.w as usize * i.h as usize * 4) }.to_vec();
                Arc::new(Image { px, rect: (i.x, i.y, i.w, i.h), canvas: (i.cw, i.ch), bitmap: i.bitmap != 0 })
            });
            if img.is_some() && std::mem::take(&mut first) {
                crate::log(|| format!("erster Untertitel bei {t:.2} s, {}x{} in {:?}", i.w, i.h, last.elapsed()));
            }
            *get(&s.image) = img;
            s.image_gen.fetch_add(1, SeqCst);
        }
        // Bewegte Untertitel mit hoechstens rund 60 Bildern pro Sekunde.
        sleep(Duration::from_millis(15).saturating_sub(last.elapsed()).max(Duration::from_millis(3)));
        last = Instant::now();
    }
}

fn device() -> Result<(IMMDevice, String)> {
    unsafe {
        let e: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let d = e.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let id = d.GetId()?;
        let name = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0 as _));
        Ok((d, name))
    }
}

/// Kanaele und Abtastrate, mit denen Windows die Standardausgabe gerade betreibt.
fn format() -> Result<Format> {
    unsafe {
        let c: IAudioClient = device()?.0.Activate(CLSCTX_ALL, None)?;
        let p = c.GetMixFormat()?;
        let f = *p;
        let mut mask = if f.nChannels == 1 { 4 } else { 3 };
        if f.wFormatTag == 0xFFFE && f.cbSize >= 22 {
            mask = (*(p as *const WAVEFORMATEXTENSIBLE)).dwChannelMask;
        }
        CoTaskMemFree(Some(p as _));
        Ok(Format { rate: f.nSamplesPerSec, channels: f.nChannels.clamp(1, 8), mask })
    }
}

fn play(s: Arc<Shared>, stop: Arc<AtomicBool>, f: Format) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
    if let Err(e) = output(&s, &stop, f) {
        crate::log(|| format!("Tonausgabe beendet: {e}"));
        // Kopfhoerer abgezogen oder Geraet umgestellt: gleich mit dem neuen Geraet weiter.
        for _ in 0..50 {
            if stop.load(SeqCst) || s.quit.load(SeqCst) {
                return;
            }
            sleep(Duration::from_millis(10));
        }
        s.lost.store(true, SeqCst);
    }
}

fn output(s: &Shared, stop: &AtomicBool, f: Format) -> Result<()> {
    let ch = f.channels as usize;
    let rate = f.rate as f64;
    unsafe {
        let (dev, name) = device()?;
        let c: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let w = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: 0xFFFE,
                nChannels: f.channels,
                nSamplesPerSec: f.rate,
                nAvgBytesPerSec: f.rate * f.channels as u32 * 4,
                nBlockAlign: f.channels * 4,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: f.mask,
            // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
            SubFormat: GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71),
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        c.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &w.Format, None)?;
        let ev = Owned::new(CreateEventW(None, false, false, None)?);
        c.SetEventHandle(*ev)?;
        let size = c.GetBufferSize()?;
        let out: IAudioRenderClient = c.GetService()?;
        let late = c.GetStreamLatency().unwrap_or(0) as f64 / 1e7;
        let ahead = (f.rate / 25).min(size);
        crate::log(|| format!("Tonausgabe: {f:?}, Puffer {size}, Verzoegerung {:.1} ms", late * 1000.0));
        c.Start()?;
        let mut check = Instant::now();
        // Lautstaerke des letzten Werts, damit nichts knackt, und die Absenkung bei Uebersteuerung.
        let (mut level, mut limit) = (0f32, 1f32);
        let mut jumps = 0;
        let up = 1.0 / (0.005 * f.rate as f32);
        while !stop.load(SeqCst) && !s.quit.load(SeqCst) {
            WaitForSingleObject(*ev, 20);
            if check.elapsed() > Duration::from_secs(1) {
                check = Instant::now();
                if device()?.1 != name {
                    return Err(Error::new(AUDCLNT_E_DEVICE_INVALIDATED, "Standardausgabe gewechselt"));
                }
            }
            let queued = c.GetCurrentPadding()?;
            let n = ahead.saturating_sub(queued) as usize;
            if n == 0 {
                continue;
            }
            let buf = std::slice::from_raw_parts_mut(out.GetBuffer(n as u32)? as *mut f32, n * ch);
            buf.fill(0.0);
            let (t, playing) = {
                let c = get(&s.clock);
                (c.now() + queued as f64 / rate + late, c.playing)
            };
            let gain = f32::from_bits(s.gain.load(SeqCst));
            let mut q = get(&s.queue);
            let (mut skip, mut bend) = (0, 0isize);
            if playing && !q.data.is_empty() {
                let diff = q.pts - t;
                if diff.abs() > 0.05 {
                    level = 0.0;
                    jumps += 1;
                    if jumps < 40 {
                        crate::log(|| format!("Ton neu angelegt: {:.0} ms", diff * 1000.0));
                    }
                }
                if diff < -0.05 {
                    let k = (((-diff) * rate) as usize * ch).min(q.data.len());
                    q.data.drain(..k);
                    q.pts += (k / ch) as f64 / rate;
                } else if diff > 0.05 {
                    skip = ((diff * rate) as usize).min(n);
                } else {
                    // Unhoerbar nachfuehren: der Block wird um hoechstens zwei Werte gedehnt oder gestaucht.
                    bend = (-diff * rate * 0.02).round().clamp(-2.0, 2.0) as isize;
                }
            }
            // Beim Anhalten kurz ausblenden, dafuer duerfen ein paar Werte verbraucht werden.
            let run = playing || level > 0.0;
            let have = q.data.len() / ch;
            let m = if run { (n - skip).min(have) } else { 0 };
            if m < 32 || have < m + 4 {
                bend = 0;
            }
            let used = (m as isize + bend) as usize;
            let step = used as f64 / m.max(1) as f64;
            let src = q.data.make_contiguous();
            for (i, o) in buf[skip * ch..(skip + m) * ch].chunks_exact_mut(ch).enumerate() {
                let aim = if playing && (m == n - skip || m - i > (0.005 * rate) as usize) { gain } else { 0.0 };
                level += (aim - level).clamp(-up, up);
                let mut peak = 0f32;
                let at = i as f64 * step;
                let (a, k) = (at as usize, at.fract() as f32);
                for (c, x) in o.iter_mut().enumerate() {
                    let v = src[a * ch + c];
                    let next = if bend == 0 { v } else { src[(a + 1) * ch + c] };
                    *x = (v + (next - v) * k) * level;
                    peak = peak.max(x.abs());
                }
                // Beim Heruntermischen kann es lauter werden als erlaubt.
                limit = if peak * limit > 0.99 { 0.99 / peak } else { (limit + 0.5 / rate as f32).min(1.0) };
                o.iter_mut().for_each(|x| *x *= limit);
            }
            q.data.drain(..used * ch);
            q.pts += used as f64 / rate;
            if m == 0 {
                level = 0.0;
            }
            drop(q);
            out.ReleaseBuffer(n as u32, 0)?;
        }
        let _ = c.Stop();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: i32, audio: bool, codec: &str, channels: i32, default: bool) -> Stream {
        Stream { index, audio, channels, default, forced: false, codec: codec.into(), lang: String::new(), title: String::new() }
    }

    #[test]
    fn own_sound_only_where_needed() {
        let one = |c, n| pick(&[stream(1, true, c, n, true)], false, Subs::Auto, &Rules::default()).audio;
        assert_eq!(one("eac3", 6), 1);
        assert_eq!(one("ac3", 2), 1);
        assert_eq!(one("aac", 6), 1);
        assert_eq!(one("aac", 2), -1);
        assert_eq!(pick(&[stream(1, true, "opus", 2, true)], true, Subs::Auto, &Rules::default()).audio, 1);
    }

    #[test]
    fn subtitles_follow_the_file_or_the_choice() {
        let l = [stream(2, false, "ass", 0, false), stream(3, false, "subrip", 0, false)];
        assert_eq!(pick(&l, false, Subs::Auto, &Rules::default()).sub, -1);
        assert_eq!(pick(&l, false, Subs::On, &Rules::default()).sub, 2);
        let l = [stream(2, false, "ass", 0, false), stream(3, false, "subrip", 0, true)];
        assert_eq!(pick(&l, false, Subs::Auto, &Rules::default()).sub, 3);
        assert_eq!(pick(&l, false, Subs::Off, &Rules::default()).sub, -1);
    }

    #[test]
    fn preferred_streams_win() {
        let make = |index, audio, lang: &str, title: &str| Stream {
            lang: lang.into(),
            title: title.into(),
            ..stream(index, audio, if audio { "aac" } else { "ass" }, 2, false)
        };
        let mut l = vec![
            Stream { default: true, ..make(1, true, "eng", "") },
            make(2, true, "jpn", "Stereo"),
            Stream { default: true, ..make(3, false, "eng", "Signs & Songs") },
            make(4, false, "ben", "Bengali"),
            make(5, false, "en", "Full"),
            make(6, false, "eng", "English (SDH)"),
            make(7, false, "ger", "Sous-titres en Deutsch"),
        ];
        let get = |l: &[Stream], a: &str, s: &str, m| {
            let c = pick(l, false, m, &Rules { audio: a.into(), subs: s.into() });
            (c.audio, c.sub)
        };
        let (a, s) = ("japanese;jpn;[jpn]", "SDH [eng];SDH;[eng];eng;Eng");
        assert_eq!(get(&l, a, s, Subs::Auto), (2, 6));
        assert_eq!(get(&l, a, s, Subs::On), (2, 6));
        assert_eq!(get(&l, a, s, Subs::Off), (2, -1));
        // Vollstaendige Untertitel vor "Signs", ausser man fragt danach.
        assert_eq!(get(&l, "", "[eng]", Subs::Auto), (-1, 5));
        assert_eq!(get(&l, "", "eng signs; eng", Subs::Auto), (-1, 3));
        // Jede Schreibweise der Sprache, "en" im Titel zaehlt nicht.
        assert_eq!(get(&l, "Japanisch", "deu", Subs::Auto), (2, 7));
        assert_eq!(get(&l, "ja", "bengali", Subs::Auto), (2, 4));
        // Kein Treffer: wie ohne Regel.
        assert_eq!(get(&l, "kor", " ; ;fre", Subs::Auto), (-1, 3));
        assert_eq!(get(&l, "eng", "", Subs::Auto), (1, 3));
        // Ohne Sprachangabe zaehlt der Titel.
        l[1].lang = "und".into();
        l[1].title = "[JPN] 日本語音声".into();
        assert_eq!(get(&l, "jpn", "", Subs::Auto).0, 2);
        assert_eq!(get(&l, "日本語", "", Subs::Auto).0, 2);
        // Eine einzige Spur, die Windows kann, bleibt bei Windows.
        assert_eq!(get(&l[..1], "eng", "", Subs::Auto).0, -1);
    }

    #[test]
    fn languages_have_names() {
        assert_eq!(language("eng", false), "English");
        assert_eq!(language("eng", true), "Englisch");
        assert_eq!(language("ger", false), "German");
        assert_eq!(language("deu", true), "Deutsch");
        assert_eq!(language("pt-BR", false), "Portuguese (BR)");
        assert_eq!(language("qaa", true), "qaa");
        assert_eq!(language("und", true), "");
        let mut all: Vec<_> = LANGUAGES.iter().flat_map(|l| l.0.split(' ')).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn clock_follows_jumps_at_once() {
        let mut c = Clock { base: 0.0, at: Instant::now(), playing: false };
        c.feed(5.0, true);
        assert!((c.now() - 5.0).abs() < 0.05);
        c.feed(60.0, true);
        assert!((c.now() - 60.0).abs() < 0.05);
        c.feed(60.05, true);
        assert!((c.now() - 60.0).abs() < 0.03);
    }
}
