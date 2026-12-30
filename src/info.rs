//! Angaben zur gezeigten Datei fuer das Feld unter dem Dateinamen.
use crate::decode::{ensure_mf, wide};
use crate::lang::{german, tr};
use crate::shell::{Item, Kind};
use crate::{clock, dates};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows::core::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;

pub type Line = (&'static str, String);

pub struct Info {
    pub path: PathBuf,
    /// Die Aufloesung fehlt hier, die kennt das Hauptprogramm schon.
    pub lines: Vec<Line>,
}

/// Liest alles in einem eigenen Thread, `done` bekommt das Ergebnis.
pub fn load(path: PathBuf, done: impl FnOnce(Info) + Send + 'static) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        done(Info { lines: read(&path), path });
    });
}

fn read(path: &Path) -> Vec<Line> {
    let mut v = vec![];
    let Some(it) = crate::shell::item_now(path.to_path_buf()) else { return v };
    if it.kind == Kind::Video {
        video(path, it.size, &mut v);
    }
    v.push((tr("Dateigröße"), size(it.size)));
    times(&it, &mut v);
    if it.kind == Kind::Image {
        if let Some(e) = dates::head(path, 256 << 10).and_then(|d| Exif::read(&d)) {
            e.lines(&mut v);
        }
    }
    v
}

fn times(it: &Item, v: &mut Vec<Line>) {
    let changed = dates::moment(it.mtime);
    let first = match dates::read(&it.path) {
        Some(t) => (tr("Aufgenommen"), dates::moment(t)),
        None => {
            let t = std::fs::metadata(&it.path).map_or(0, |m| m.creation_time());
            (tr("Erstellt"), if t > 0 { dates::moment(t) } else { String::new() })
        }
    };
    let same = first.1 == changed;
    for (l, t) in [first, (tr("Geändert"), if same { String::new() } else { changed })] {
        if !t.is_empty() {
            v.push((l, t));
        }
    }
}

/// Zahl mit hoechstens so vielen Nachkommastellen und dem Komma der Sprache.
fn num(v: f64, digits: usize) -> String {
    let mut s = format!("{v:.digits$}");
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if german() { s.replace('.', ",") } else { s }
}

fn size(b: u64) -> String {
    let b = b as f64;
    match b {
        _ if b < 1024.0 => format!("{b} B"),
        _ if b < 1_048_576.0 => format!("{} KB", num(b / 1024.0, 0)),
        _ if b < 1_073_741_824.0 => format!("{} MB", num(b / 1_048_576.0, 1)),
        _ => format!("{} GB", num(b / 1_073_741_824.0, 2)),
    }
}

/// "6000 × 4000", bei Fotos mit Megapixeln.
pub fn pixels(w: f32, h: f32, video: bool) -> Line {
    let mp = (w * h) as f64 / 1e6;
    let more = if video || mp < 0.1 { String::new() } else { format!("  ({} MP)", num(mp, 1)) };
    (tr("Auflösung"), format!("{} × {}{more}", w.round(), h.round()))
}

/// "bis 1000 cd/m²" und ob der Monitor das gerade zeigt.
pub fn brightness(peak: f32, shown: bool) -> Line {
    let how = if shown { tr("in HDR gezeigt") } else { tr("für SDR umgerechnet") };
    ("HDR", format!("{} {} cd/m²  ({how})", tr("bis"), num((peak * crate::hdr::NITS) as f64, 0)))
}

fn video(path: &Path, bytes: u64, v: &mut Vec<Line>) {
    ensure_mf();
    let w = wide(path);
    unsafe {
        let Ok(r) = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None) else { return };
        let source = MF_SOURCE_READER_MEDIASOURCE.0 as u32;
        let len = r.GetPresentationAttribute(source, &MF_PD_DURATION).ok().and_then(|p| u64::try_from(&p).ok());
        let secs = len.unwrap_or(0) as f64 / 1e7;
        if secs > 0.0 {
            v.push((tr("Länge"), clock(secs)));
        }
        let first = |s: MF_SOURCE_READER_CONSTANTS| r.GetNativeMediaType(s.0 as u32, 0).ok();
        let pic = first(MF_SOURCE_READER_FIRST_VIDEO_STREAM);
        let rate = pic.as_ref().and_then(|t| t.GetUINT64(&MF_MT_FRAME_RATE).ok()).map(|r| ((r >> 32) as f64, r as u32 as f64));
        if let Some((n, d)) = rate.filter(|r| r.0 > 0.0 && r.1 > 0.0) {
            v.push((tr("Bildrate"), format!("{} fps", num(n / d, 2))));
        }
        let kind = |t: Option<IMFMediaType>| t.and_then(|t| t.GetGUID(&MF_MT_SUBTYPE).ok());
        let names = [kind(pic).and_then(|g| codec(g.data1)), kind(first(MF_SOURCE_READER_FIRST_AUDIO_STREAM)).and_then(|g| sound(g.data1))];
        let names: Vec<String> = names.into_iter().flatten().collect();
        if !names.is_empty() {
            v.push((tr("Codec"), names.join(", ")));
        }
        if secs > 0.0 {
            v.push((tr("Bitrate"), format!("{} Mbit/s", num(bytes as f64 * 8.0 / secs / 1e6, 1))));
        }
    }
}

fn codec(fourcc: u32) -> Option<String> {
    let c = fourcc.to_le_bytes();
    let known = match &c {
        b"H264" | b"avc1" | b"AVC1" => "H.264",
        b"HEVC" | b"HEVS" | b"hvc1" | b"hev1" | b"H265" => "H.265",
        b"AV01" | b"av01" => "AV1",
        b"VP80" => "VP8",
        b"VP90" => "VP9",
        b"mp4v" | b"MP4V" | b"MP4S" | b"M4S2" => "MPEG-4",
        _ if c.iter().all(|b| b.is_ascii_alphanumeric()) => return Some(String::from_utf8_lossy(&c).to_uppercase()),
        _ => return None,
    };
    Some(known.into())
}

fn sound(tag: u32) -> Option<String> {
    let s = match tag {
        0x1610 | 0xff => "AAC",
        0x55 => "MP3",
        0x704f => "Opus",
        0xf1ac => "FLAC",
        0x6c61 => "ALAC",
        0x161..=0x163 => "WMA",
        1 | 3 => "PCM",
        _ => return None,
    };
    Some(s.into())
}

#[derive(Debug, Default, PartialEq)]
struct Exif {
    make: String,
    model: String,
    lens: String,
    /// Sekunden, Blende, ISO, Brennweite. 0 = fehlt.
    time: f64,
    stop: f64,
    iso: f64,
    focal: f64,
}

impl Exif {
    fn read(d: &[u8]) -> Option<Self> {
        let t = Tiff::find(d)?;
        let main = t.u32(4)? as usize;
        let mut e = Exif { make: t.text(main, 0x10f), model: t.text(main, 0x110), ..Default::default() };
        if let Some(sub) = t.entry(main, 0x8769).and_then(|e| t.u32(e + 8)) {
            let sub = sub as usize;
            e.lens = t.text(sub, 0xa434);
            e.time = t.number(sub, 0x829a);
            e.stop = t.number(sub, 0x829d);
            e.iso = t.number(sub, 0x8827);
            e.focal = t.number(sub, 0x920a);
        }
        Some(e)
    }

    fn lines(&self, v: &mut Vec<Line>) {
        // Viele Kameras wiederholen den Hersteller im Modellnamen.
        let brand = self.make.split(' ').next().unwrap_or_default();
        let twice = self.model.to_lowercase().starts_with(&brand.to_lowercase());
        let camera = if twice { self.model.clone() } else { format!("{brand} {}", self.model).trim().to_string() };
        let mut shot = vec![];
        if self.time > 0.0 {
            shot.push(if self.time < 0.3 { format!("1/{} s", num(1.0 / self.time, 0)) } else { format!("{} s", num(self.time, 1)) });
        }
        if self.stop > 0.0 {
            shot.push(format!("f/{}", num(self.stop, 1)));
        }
        if self.iso > 0.0 {
            shot.push(format!("ISO {}", num(self.iso, 0)));
        }
        if self.focal > 0.0 {
            shot.push(format!("{} mm", num(self.focal, 1)));
        }
        let all = [(tr("Kamera"), camera), (tr("Objektiv"), self.lens.clone()), (tr("Belichtung"), shot.join("  ·  "))];
        v.extend(all.into_iter().filter(|l| !l.1.is_empty()));
    }
}

/// Der TIFF-Block, in dem die EXIF-Angaben stehen. Jeder Zugriff ist geprueft, die Daten koennen kaputt sein.
struct Tiff<'a> {
    d: &'a [u8],
    le: bool,
}

impl<'a> Tiff<'a> {
    fn find(d: &'a [u8]) -> Option<Self> {
        let d = dates::tiff(d)?;
        Some(Tiff { d, le: d[0] == b'I' })
    }

    fn u16(&self, o: usize) -> Option<u16> {
        let b: [u8; 2] = self.d.get(o..o.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    }

    fn u32(&self, o: usize) -> Option<u32> {
        let b: [u8; 4] = self.d.get(o..o.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    }

    fn entry(&self, ifd: usize, tag: u16) -> Option<usize> {
        (0..self.u16(ifd)? as usize).map(|i| ifd + 2 + i * 12).find(|&e| self.u16(e) == Some(tag))
    }

    fn text(&self, ifd: usize, tag: u16) -> String {
        let read = || {
            let e = self.entry(ifd, tag).filter(|&e| self.u16(e + 2) == Some(2))?;
            let n = (self.u32(e + 4)? as usize).min(200);
            let at = if n <= 4 { e + 8 } else { self.u32(e + 8)? as usize };
            let s = self.d.get(at..at.checked_add(n)?)?;
            let s = String::from_utf8_lossy(s.split(|&b| b == 0).next()?);
            Some(s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string())
        };
        // Manche Handys tragen nur Striche als Objektiv ein.
        read().filter(|s| s.chars().any(char::is_alphanumeric)).unwrap_or_default()
    }

    fn number(&self, ifd: usize, tag: u16) -> f64 {
        let read = || {
            let e = self.entry(ifd, tag)?;
            Some(match self.u16(e + 2)? {
                3 => self.u16(e + 8)? as f64,
                4 => self.u32(e + 8)? as f64,
                5 => {
                    let at = self.u32(e + 8)? as usize;
                    self.u32(at)? as f64 / self.u32(at.checked_add(4)?)? as f64
                }
                _ => return None,
            })
        };
        read().filter(|v| v.is_finite()).unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        let mut data: Vec<u8> = vec![];
        // Zwei Verzeichnisse: 3 und 5 Eintraege, danach die Daten.
        let (sub, base) = (8 + 2 + 36 + 4, 8 + 2 + 36 + 4 + 2 + 60 + 4);
        let mut put = |b: &[u8]| {
            data.extend(b);
            (base + data.len() - b.len()) as u32
        };
        let ratio = |a: u32, b: u32| [a.to_le_bytes(), b.to_le_bytes()].concat();
        let main = [(0x10fu16, 2u16, 6u32, put(b"Canon\0")), (0x110, 2, 13, put(b"Canon EOS R6\0")), (0x8769, 4, 1, sub as u32)];
        let more = [
            (0x829a, 5, 1, put(&ratio(1, 250))),
            (0x829d, 5, 1, put(&ratio(28, 10))),
            (0x8827, 3, 1, 400),
            (0x920a, 5, 1, put(&ratio(50, 1))),
            (0xa434, 2, 12, put(b"RF50mm F1.8\0")),
        ];
        for ifd in [&main[..], &more[..]] {
            t.extend((ifd.len() as u16).to_le_bytes());
            for (tag, ty, n, v) in ifd {
                t.extend(tag.to_le_bytes());
                t.extend(ty.to_le_bytes());
                t.extend(n.to_le_bytes());
                t.extend(v.to_le_bytes());
            }
            t.extend([0; 4]);
        }
        t.extend(data);
        [b"\xff\xd8\xff\xe1..Exif\0\0".to_vec(), t].concat()
    }

    #[test]
    fn liest_kamera_und_belichtung() {
        let mut v = vec![];
        Exif::read(&sample()).unwrap().lines(&mut v);
        let f = if german() { "f/2,8" } else { "f/2.8" };
        let got: Vec<&str> = v.iter().map(|l| l.1.as_str()).collect();
        assert_eq!(got, ["Canon EOS R6", "RF50mm F1.8", &format!("1/250 s  ·  {f}  ·  ISO 400  ·  50 mm")]);
    }

    #[test]
    fn kaputte_daten_stuerzen_nicht_ab() {
        let s = sample();
        for n in 0..s.len() {
            let _ = Exif::read(&s[..n]);
            for x in [0xff, 0x80, 1] {
                let mut k = s.clone();
                k[n] ^= x;
                if let Some(e) = Exif::read(&k) {
                    e.lines(&mut vec![]);
                }
            }
        }
    }

    #[test]
    fn groessen() {
        let c = if german() { ',' } else { '.' };
        assert_eq!(size(500), "500 B");
        assert_eq!(size(20_480), "20 KB");
        assert_eq!(size(8_808_038), format!("8{c}4 MB"));
        assert_eq!(size(3 << 30), "3 GB");
        assert_eq!(pixels(6000.0, 4000.0, false).1, "6000 × 4000  (24 MP)");
    }
}
