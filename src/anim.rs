//! Animierte Bilder: GIF, PNG (APNG) und WebP.
//!
//! Lange Animationen passen ausgepackt nicht in den Speicher (10 s in 1080p sind ueber 2 GB). Der Cache haelt daher nur
//! das erste Bild. Wird die Datei gezeigt, packt ein eigener Thread die weiteren Bilder kurz im Voraus aus. Kurze
//! Animationen merkt er sich ganz, dann kostet jede Wiederholung nichts mehr.
use std::collections::VecDeque;
use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::*;
use windows::Win32::System::Com::*;

/// Bis zu dieser Groesse bleibt eine Animation ganz im Speicher.
const KEEP: usize = 256 << 20;
/// So viel wird hoechstens im Voraus ausgepackt.
const AHEAD: usize = 96 << 20;
const MAX_FILE: u64 = 1 << 30;
const MAX_SIDE: usize = 16384;

/// Ein ganzes Bild (BGRA, vormultipliziert).
pub struct Frame {
    pub px: Vec<u8>,
    pub ms: u32,
    /// Danach beginnt die Animation von vorn.
    pub last: bool,
}

/// Browser behandeln 0 und 10 ms ebenfalls als 100 ms.
fn pace(ms: u32) -> u32 {
    if ms <= 10 { 100 } else { ms }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Gif,
    Png,
    Webp,
}

/// Erkennt am Anfang der Datei, ob sie eine Animation sein kann. Bei GIF steht das dort noch nicht fest.
pub fn probe(p: &Path) -> Option<Format> {
    let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
    if !["gif", "png", "apng", "webp"].contains(&ext.as_str()) {
        return None;
    }
    let mut f = File::open(p).ok()?;
    if f.metadata().ok()?.len() > MAX_FILE {
        return None;
    }
    format(&mut f)
}

fn format(f: &mut (impl Read + Seek)) -> Option<Format> {
    let mut h = [0u8; 21];
    f.read_exact(&mut h).ok()?;
    if h.starts_with(b"GIF8") {
        return Some(Format::Gif);
    }
    if &h[..4] == b"RIFF" && &h[8..16] == b"WEBPVP8X" {
        return (h[20] & 2 != 0).then_some(Format::Webp);
    }
    if h.starts_with(SIGNATURE) {
        f.seek(SeekFrom::Start(8)).ok()?;
        let mut c = [0u8; 8];
        for _ in 0..1000 {
            f.read_exact(&mut c).ok()?;
            match &c[4..] {
                b"acTL" => return Some(Format::Png),
                b"IDAT" | b"IEND" => return None,
                _ => f.seek(SeekFrom::Current(be(&c) as i64 + 4)).ok()?,
            };
        }
    }
    None
}

/// Liefert die Bilder einer Animation der Reihe nach.
pub struct Source {
    pub w: u32,
    pub h: u32,
    next: usize,
    of: Of,
}

enum Of {
    Gif(Gif),
    Png(Png),
    Webp(Webp),
}

impl Source {
    pub fn open(p: &Path, f: Format, wic: &IWICImagingFactory) -> Result<Source> {
        let d = std::fs::read(p).map_err(|_| Error::from(E_FAIL))?;
        Source::new(d, f, wic)
    }

    fn new(d: Vec<u8>, f: Format, wic: &IWICImagingFactory) -> Result<Source> {
        let (of, w, h) = match f {
            Format::Gif => Gif::open(d, wic).map(|(g, w, h)| (Of::Gif(g), w, h))?,
            Format::Png => Png::open(d, wic).map(|(g, w, h)| (Of::Png(g), w, h))?,
            Format::Webp => Webp::open(d).map(|(g, w, h)| (Of::Webp(g), w, h))?,
        };
        if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
            return Err(E_FAIL.into());
        }
        Ok(Source { w: w as u32, h: h as u32, next: 0, of })
    }

    pub fn frames(&self) -> usize {
        match &self.of {
            Of::Gif(g) => g.n as usize,
            Of::Png(p) => p.frames.len(),
            Of::Webp(w) => w.n,
        }
    }

    /// None nach dem letzten Bild oder wenn es nicht lesbar ist.
    pub fn next(&mut self) -> Option<Frame> {
        let i = self.next;
        if i >= self.frames() {
            return None;
        }
        let (px, ms) = match &mut self.of {
            Of::Gif(g) => g.frame(i as u32).ok()?,
            Of::Png(p) => p.frame(i).ok()?,
            Of::Webp(w) => w.frame()?,
        };
        self.next += 1;
        Some(Frame { px, ms: pace(ms), last: self.next == self.frames() })
    }

    fn rewind(&mut self) {
        self.next = 0;
        match &mut self.of {
            Of::Gif(g) => g.canvas.px.fill(0),
            Of::Png(p) => p.canvas.px.fill(0),
            Of::Webp(w) => w.rewind(),
        }
    }
}

/// Bereich eines Teilbilds.
#[derive(Clone, Copy, Default)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

/// Was nach dem Zeigen mit dem Bereich geschieht.
#[derive(Clone, Copy, PartialEq)]
enum After {
    Keep,
    Clear,
    Undo,
}

/// Flaeche, auf der sich die Teilbilder ansammeln.
struct Canvas {
    px: Vec<u8>,
    w: usize,
    h: usize,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Result<Canvas> {
        if w > MAX_SIDE || h > MAX_SIDE {
            return Err(E_OUTOFMEMORY.into());
        }
        Ok(Canvas { px: vec![0; w * h * 4], w, h })
    }

    fn rows(&self, a: Area) -> impl Iterator<Item = (usize, std::ops::Range<usize>)> {
        let n = a.w.min(self.w.saturating_sub(a.x)) * 4;
        let row = self.w * 4;
        (0..a.h.min(self.h.saturating_sub(a.y))).map(move |y| (y, (a.y + y) * row + a.x * 4..(a.y + y) * row + a.x * 4 + n))
    }

    /// Legt ein Teilbild auf und liefert das fertige Bild.
    fn add(&mut self, a: Area, part: &[u8], over: bool, after: After) -> Vec<u8> {
        let undo = (after == After::Undo).then(|| self.px.clone());
        for (y, r) in self.rows(a) {
            let s = &part[y * a.w * 4..][..r.len()];
            let d = &mut self.px[r];
            if !over {
                d.copy_from_slice(s);
                continue;
            }
            for (d, s) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                match s[3] {
                    0 => {}
                    255 => d.copy_from_slice(s),
                    k => {
                        for i in 0..4 {
                            d[i] = s[i].saturating_add(((d[i] as u32 * (255 - k as u32) + 127) / 255) as u8);
                        }
                    }
                }
            }
        }
        match undo {
            Some(u) => std::mem::replace(&mut self.px, u),
            None => {
                let done = self.px.clone();
                if after == After::Clear {
                    for (_, r) in self.rows(a) {
                        self.px[r].fill(0);
                    }
                }
                done
            }
        }
    }
}

/// Entpackt ein Bild mit Windows.
unsafe fn unpack(wic: &IWICImagingFactory, f: &IWICBitmapFrameDecode) -> Result<(Vec<u8>, usize, usize)> {
    let (mut w, mut h) = (0, 0);
    f.GetSize(&mut w, &mut h)?;
    if w as usize > MAX_SIDE || h as usize > MAX_SIDE {
        return Err(E_OUTOFMEMORY.into());
    }
    let conv = wic.CreateFormatConverter()?;
    conv.Initialize(f, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
    let mut px = vec![0u8; w as usize * h as usize * 4];
    conv.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
    Ok((px, w as usize, h as usize))
}

// ---------- GIF ----------

struct Gif {
    // Vor den Daten, aus denen er liest, damit er auch vor ihnen verschwindet.
    dec: IWICBitmapDecoder,
    _data: Vec<u8>,
    wic: IWICImagingFactory,
    n: u32,
    canvas: Canvas,
}

/// Der Decoder liest waehrend der ganzen Lebenszeit aus d.
unsafe fn decoder(wic: &IWICImagingFactory, d: &[u8]) -> Result<IWICBitmapDecoder> {
    let s = wic.CreateStream()?;
    s.InitializeFromMemory(d)?;
    wic.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
}

impl Gif {
    fn open(data: Vec<u8>, wic: &IWICImagingFactory) -> Result<(Gif, usize, usize)> {
        unsafe {
            let dec = decoder(wic, &data)?;
            let n = dec.GetFrameCount()?;
            if n < 2 {
                return Err(E_FAIL.into());
            }
            let (mut fw, mut fh) = (0, 0);
            dec.GetFrame(0)?.GetSize(&mut fw, &mut fh)?;
            let g = dec.GetMetadataQueryReader().ok();
            let size = |k, or| g.as_ref().and_then(|g| number(g, k)).filter(|&v| v > 0).unwrap_or(or) as usize;
            let (w, h) = (size(w!("/logscrdesc/Width"), fw), size(w!("/logscrdesc/Height"), fh));
            Ok((Gif { dec, _data: data, wic: wic.clone(), n, canvas: Canvas::new(w, h)? }, w, h))
        }
    }

    fn frame(&mut self, i: u32) -> Result<(Vec<u8>, u32)> {
        unsafe {
            let f = self.dec.GetFrame(i)?;
            let m = f.GetMetadataQueryReader().ok();
            let get = |k| m.as_ref().and_then(|m| number(m, k)).unwrap_or(0);
            let (px, w, h) = unpack(&self.wic, &f)?;
            let a = Area { x: get(w!("/imgdesc/Left")) as usize, y: get(w!("/imgdesc/Top")) as usize, w, h };
            let after = match get(w!("/grctlext/Disposal")) {
                2 => After::Clear,
                3 => After::Undo,
                _ => After::Keep,
            };
            Ok((self.canvas.add(a, &px, true, after), get(w!("/grctlext/Delay")) * 10))
        }
    }
}

unsafe fn number(r: &IWICMetadataQueryReader, k: PCWSTR) -> Option<u32> {
    let mut v = PROPVARIANT::default();
    r.GetMetadataByName(k, &mut v).ok()?;
    u32::try_from(&v).ok()
}

// ---------- PNG ----------

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn be(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

struct Part {
    area: Area,
    ms: u32,
    over: bool,
    after: After,
    /// Stuecke der gepackten Pixel in der Datei.
    data: Vec<std::ops::Range<usize>>,
}

struct Png {
    d: Vec<u8>,
    head: [u8; 13],
    /// Palette und Transparenz gelten fuer alle Bilder.
    shared: Vec<u8>,
    frames: Vec<Part>,
    canvas: Canvas,
    wic: IWICImagingFactory,
}

impl Png {
    fn open(d: Vec<u8>, wic: &IWICImagingFactory) -> Result<(Png, usize, usize)> {
        let bad = || Error::from(E_FAIL);
        let (head, shared, mut frames) = Png::parse(&d).ok_or_else(bad)?;
        let (w, h) = (be(&head) as usize, be(&head[4..]) as usize);
        let fits = |p: &Part| p.area.w > 0 && p.area.h > 0 && p.area.x + p.area.w <= w && p.area.y + p.area.h <= h && !p.data.is_empty();
        // Was nach einer abgeschnittenen Stelle kommt, fehlt einfach.
        let good = frames.iter().take_while(|p| fits(p)).count();
        frames.truncate(good);
        if frames.len() < 2 {
            return Err(bad());
        }
        if frames[0].after == After::Undo {
            frames[0].after = After::Clear;
        }
        Ok((Png { canvas: Canvas::new(w, h)?, d, head, shared, frames, wic: wic.clone() }, w, h))
    }

    fn parse(d: &[u8]) -> Option<([u8; 13], Vec<u8>, Vec<Part>)> {
        let mut at = SIGNATURE.len();
        let (mut head, mut shared, mut frames) = (None, vec![], Vec::<Part>::new());
        while let Some(c) = d.get(at..at + 8) {
            let body = at + 8..at + 8 + be(c) as usize;
            let Some(b) = d.get(body.clone()) else { break };
            match &c[4..] {
                b"IHDR" => head = Some(b.try_into().ok()?),
                b"PLTE" | b"tRNS" if frames.iter().all(|f| f.data.is_empty()) => shared.extend(d.get(at..body.end + 4)?),
                b"fcTL" if b.len() >= 26 => {
                    let n = |i: usize| be(&b[i..]) as usize;
                    let half = |i: usize| u16::from_be_bytes([b[i], b[i + 1]]) as u32;
                    let per = if half(22) == 0 { 100 } else { half(22) };
                    frames.push(Part {
                        area: Area { w: n(4), h: n(8), x: n(12), y: n(16) },
                        ms: (half(20) * 1000 + per / 2) / per,
                        after: [After::Keep, After::Clear, After::Undo][b[24].min(2) as usize],
                        over: b[25] == 1,
                        data: vec![],
                    });
                }
                // Ein Bild vor dem ersten fcTL gehoert nicht zur Animation.
                b"IDAT" => frames.iter_mut().for_each(|f| f.data.push(body.clone())),
                b"fdAT" if b.len() >= 4 => frames.last_mut()?.data.push(body.start + 4..body.end),
                b"IEND" => break,
                _ => {}
            }
            at = body.end + 4;
        }
        Some((head?, shared, frames))
    }

    /// Macht aus einem Teilbild eine eigene kleine PNG-Datei, die Windows lesen kann.
    fn file(&self, p: &Part) -> Vec<u8> {
        let mut o = Vec::with_capacity(p.data.iter().map(|r| r.len() + 12).sum::<usize>() + self.shared.len() + 60);
        o.extend(SIGNATURE);
        let chunk = |o: &mut Vec<u8>, name: &[u8], b: &[u8]| {
            o.extend((b.len() as u32).to_be_bytes());
            let from = o.len();
            o.extend(name);
            o.extend(b);
            let c = crc(&o[from..]);
            o.extend(c.to_be_bytes());
        };
        let mut head = self.head;
        head[..4].copy_from_slice(&(p.area.w as u32).to_be_bytes());
        head[4..8].copy_from_slice(&(p.area.h as u32).to_be_bytes());
        chunk(&mut o, b"IHDR", &head);
        o.extend(&self.shared);
        for r in &p.data {
            chunk(&mut o, b"IDAT", &self.d[r.clone()]);
        }
        chunk(&mut o, b"IEND", b"");
        o
    }

    fn frame(&mut self, i: usize) -> Result<(Vec<u8>, u32)> {
        let p = &self.frames[i];
        let file = self.file(p);
        let (px, w, h) = unsafe { unpack(&self.wic, &decoder(&self.wic, &file)?.GetFrame(0)?)? };
        if (w, h) != (p.area.w, p.area.h) {
            return Err(E_FAIL.into());
        }
        Ok((self.canvas.add(p.area, &px, p.over, p.after), p.ms))
    }
}

fn crc(d: &[u8]) -> u32 {
    extern "C" {
        fn crc32(crc: std::ffi::c_ulong, d: *const u8, n: u32) -> std::ffi::c_ulong;
    }
    unsafe { crc32(0, d.as_ptr(), d.len() as u32) as u32 }
}

// ---------- WebP ----------

extern "C" {
    fn fm_webp_open(d: *const u8, n: usize, w: *mut i32, h: *mut i32, count: *mut i32) -> *mut c_void;
    fn fm_webp_next(a: *mut c_void, px: *mut *const u8, end: *mut i32) -> i32;
    fn fm_webp_rewind(a: *mut c_void);
    fn fm_webp_close(a: *mut c_void);
}

struct Webp {
    a: *mut c_void,
    _data: Vec<u8>,
    size: usize,
    n: usize,
    /// Zeitpunkt in ms, zu dem das letzte Bild endete.
    end: i32,
}

impl Webp {
    fn open(data: Vec<u8>) -> Result<(Webp, usize, usize)> {
        let (mut w, mut h, mut n) = (0, 0, 0);
        let a = unsafe { fm_webp_open(data.as_ptr(), data.len(), &mut w, &mut h, &mut n) };
        if a.is_null() {
            return Err(E_FAIL.into());
        }
        let (w, h) = (w as usize, h as usize);
        Ok((Webp { a, _data: data, size: w * h * 4, n: n as usize, end: 0 }, w, h))
    }

    fn frame(&mut self) -> Option<(Vec<u8>, u32)> {
        let (mut p, mut end) = (std::ptr::null(), 0);
        unsafe {
            if fm_webp_next(self.a, &mut p, &mut end) == 0 {
                return None;
            }
            let ms = (end - std::mem::replace(&mut self.end, end)).max(0) as u32;
            Some((std::slice::from_raw_parts(p, self.size).to_vec(), ms))
        }
    }

    fn rewind(&mut self) {
        self.end = 0;
        unsafe { fm_webp_rewind(self.a) };
    }
}

impl Drop for Webp {
    fn drop(&mut self) {
        unsafe { fm_webp_close(self.a) };
    }
}

// ---------- Abspielen ----------

#[derive(Default)]
struct Queue {
    ready: VecDeque<Arc<Frame>>,
    /// Alle Bilder, sobald feststeht, dass sie in den Speicher passen.
    all: Vec<Arc<Frame>>,
    at: usize,
    over: bool,
    stop: bool,
}

/// Packt die Bilder nach dem ersten nebenbei aus, solange es lebt.
pub struct Player(Arc<(Mutex<Queue>, Condvar)>);

impl Player {
    pub fn start(path: PathBuf, f: Format) -> Player {
        let q = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let me = q.clone();
        std::thread::spawn(move || {
            // Beim schnellen Blaettern lohnt es nicht.
            let st = me.0.lock().unwrap();
            if me.1.wait_timeout_while(st, Duration::from_millis(60), |q| !q.stop).unwrap().0.stop {
                return;
            }
            let r = unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).and_then(|w| Source::open(&path, f, &w))
            };
            match r {
                Ok(s) => run(s, &me),
                Err(e) => crate::log(|| format!("Animation: {e}")),
            }
            me.0.lock().unwrap().over = true;
        });
        Player(q)
    }

    /// Das naechste Bild, falls es schon fertig ist.
    pub fn next(&self) -> Option<Arc<Frame>> {
        let mut q = self.0 .0.lock().unwrap();
        let f = q.ready.pop_front();
        self.0 .1.notify_all();
        if f.is_some() || q.all.is_empty() {
            return f;
        }
        let i = q.at;
        q.at = (i + 1) % q.all.len();
        Some(q.all[i].clone())
    }

    /// Kommt kein weiteres Bild mehr?
    pub fn over(&self) -> bool {
        let q = self.0 .0.lock().unwrap();
        q.over && q.ready.is_empty() && q.all.is_empty()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap().stop = true;
        self.0 .1.notify_all();
    }
}

fn run(mut s: Source, q: &(Mutex<Queue>, Condvar)) {
    let size = s.w as usize * s.h as usize * 4;
    let ahead = (AHEAD / size.max(1)).clamp(2, 32);
    let mut keep = (s.frames() * size <= KEEP).then(Vec::new);
    let (mut first, t) = (true, std::time::Instant::now());
    loop {
        let mut n = 0;
        while let Some(f) = s.next() {
            n += 1;
            let f = Arc::new(f);
            if let Some(k) = &mut keep {
                k.push(f.clone());
            }
            // Das erste Bild ist schon zu sehen.
            if std::mem::take(&mut first) {
                continue;
            }
            let room = |q: &mut Queue| !q.stop && q.ready.len() >= ahead;
            let mut g = q.1.wait_while(q.0.lock().unwrap(), room).unwrap();
            if g.stop {
                return;
            }
            g.ready.push_back(f);
        }
        if n < 2 {
            return;
        }
        if let Some(k) = keep.take() {
            crate::log(|| format!("Animation: {n} Bilder im Speicher nach {:?}", t.elapsed()));
            q.0.lock().unwrap().all = k;
            return;
        }
        s.rewind();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [0, 0, 255, 255];
    const BLUE: [u8; 4] = [255, 0, 0, 255];

    fn wic() -> IWICImagingFactory {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap()
        }
    }

    #[test]
    fn teilbilder() {
        let mut c = Canvas::new(2, 1).unwrap();
        let one = |x| Area { x, y: 0, w: 1, h: 1 };
        assert_eq!(c.add(Area { w: 2, ..one(0) }, &[RED, RED].concat(), false, After::Keep), [RED, RED].concat());
        // Rueckgaengig: zu sehen, aber danach wieder weg.
        assert_eq!(c.add(one(1), &BLUE, true, After::Undo), [RED, BLUE].concat());
        assert_eq!(c.px, [RED, RED].concat());
        assert_eq!(c.add(one(0), &BLUE, true, After::Clear), [BLUE, RED].concat());
        assert_eq!(c.px, [[0; 4], RED].concat());
        // Halb durchsichtiges Blau auf Rot, einmal gemischt und einmal ersetzt.
        let half = [128, 0, 0, 128];
        assert_eq!(c.add(one(1), &half, true, After::Undo)[4..], [128, 0, 127, 255]);
        assert_eq!(c.add(one(1), &half, false, After::Keep)[4..], half);
        // Ragt das Teilbild hinaus, wird es abgeschnitten.
        c.add(Area { x: 1, y: 0, w: 3, h: 3 }, &BLUE.repeat(9), true, After::Keep);
        assert_eq!(c.px[4..], BLUE);
    }

    /// 2x1, erst rot, dann wird rechts blau. Palette, ungepackt gespeichert.
    fn apng() -> Vec<u8> {
        let mut o = SIGNATURE.to_vec();
        let mut add = |name: &[u8], b: &[u8]| {
            o.extend((b.len() as u32).to_be_bytes());
            let c = [name, b].concat();
            o.extend(&c);
            o.extend(crc(&c).to_be_bytes());
        };
        let z = |raw: &[u8]| {
            let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &v| (a + v as u32, b + a + v as u32));
            let n = raw.len() as u16;
            [&[0x78, 1, 1][..], &n.to_le_bytes(), &(!n).to_le_bytes(), raw, &(b << 16 | a).to_be_bytes()].concat()
        };
        let be = |v: &[u32]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        let control = |n, w, x, ms: u16| [be(&[n, w, 1, x, 0]), ms.to_be_bytes().into(), 1000u16.to_be_bytes().into(), vec![0, 0]].concat();
        add(b"IHDR", &[be(&[2, 1]), vec![8, 3, 0, 0, 0]].concat());
        add(b"PLTE", &[255, 0, 0, 0, 0, 255]);
        add(b"acTL", &be(&[2, 0]));
        add(b"fcTL", &control(0, 2, 0, 40));
        add(b"IDAT", &z(&[0, 0, 0]));
        add(b"fcTL", &control(1, 1, 1, 0));
        add(b"fdAT", &[be(&[2]), z(&[0, 1])].concat());
        add(b"IEND", b"");
        o
    }

    #[test]
    fn png_laeuft() {
        let d = apng();
        assert_eq!(format(&mut std::io::Cursor::new(&d)), Some(Format::Png));
        let mut s = Source::new(d.clone(), Format::Png, &wic()).unwrap();
        for _ in 0..2 {
            let (a, b) = (s.next().unwrap(), s.next().unwrap());
            assert_eq!((a.px, a.ms, a.last), ([RED, RED].concat(), 40, false));
            assert_eq!((b.px, b.ms, b.last), ([RED, BLUE].concat(), 100, true));
            assert!(s.next().is_none());
            s.rewind();
        }
        // Abgeschnitten bleibt nur ein Bild, also keine Animation. Und nichts davon darf abstuerzen.
        for n in 0..d.len() {
            let _ = Source::new(d[..n].to_vec(), Format::Png, &wic()).map(|mut s| while s.next().is_some() {});
        }
        assert!(Source::new(d[..d.len() - 40].to_vec(), Format::Png, &wic()).is_err());
    }

    #[test]
    fn unfug_wird_abgelehnt() {
        for f in [Format::Gif, Format::Png, Format::Webp] {
            assert!(Source::new(b"RIFF0000WEBPVP8X".to_vec(), f, &wic()).is_err());
            assert!(Source::new(vec![], f, &wic()).is_err());
        }
    }
}
