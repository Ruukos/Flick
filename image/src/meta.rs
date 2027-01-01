//! Aufnahmedatum, Kamera, Ort: uebernimmt die Angaben der alten Datei in die neue, ohne dass daraus noch das alte Bild
//! hervorgeht (eingebettete Vorschaubilder fallen weg).

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Meta {
    /// TIFF-Block mit den EXIF-Angaben.
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    /// IPTC als Photoshop-Block.
    pub iptc: Option<Vec<u8>>,
    /// Textbloecke eines PNG, ganz mit Laenge und Pruefsumme.
    pub text: Vec<u8>,
    /// Mehrere Bilder in einer Datei, die beim Ersetzen verloren gingen.
    pub animated: bool,
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const PS: &[u8] = b"Photoshop 3.0\0";

/// Bloecke eines JPEG bis zu den Bilddaten: Kennung und Inhalt.
fn jpeg(d: &[u8]) -> Vec<(u8, &[u8])> {
    let mut v = vec![];
    let mut i = 2;
    while i + 4 <= d.len() && d[i] == 0xff {
        let m = d[i + 1];
        if m == 0xff {
            i += 1;
            continue;
        }
        let n = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
        if m == 0xda || n < 2 || i + 2 + n > d.len() {
            break;
        }
        v.push((m, &d[i + 4..i + 2 + n]));
        i += 2 + n;
    }
    v
}

/// Bloecke eines PNG: Kennung, Inhalt und alles zusammen.
fn png(d: &[u8]) -> Vec<(&[u8], &[u8], &[u8])> {
    let mut v = vec![];
    let mut i = 8;
    while i + 12 <= d.len() {
        let n = u32::from_be_bytes(d[i..i + 4].try_into().unwrap()) as usize;
        let Some(end) = i.checked_add(12 + n).filter(|e| *e <= d.len()) else { break };
        v.push((&d[i + 4..i + 8], &d[i + 8..i + 8 + n], &d[i..end]));
        i = end;
    }
    v
}

fn riff(d: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut v = vec![];
    let mut i = 12;
    while i + 8 <= d.len() {
        let n = u32::from_le_bytes(d[i + 4..i + 8].try_into().unwrap()) as usize;
        let Some(end) = (i + 8).checked_add(n).filter(|e| *e <= d.len()) else { break };
        v.push((&d[i..i + 4], &d[i + 8..end]));
        i = end + (n & 1);
    }
    v
}

/// Nur der IPTC-Teil eines Photoshop-Blocks, daneben kann dort ein Vorschaubild liegen.
fn iptc(mut d: &[u8]) -> Option<Vec<u8>> {
    while d.len() >= 12 && &d[..4] == b"8BIM" {
        let name = (d[6] as usize + 2) & !1;
        let n = u32::from_be_bytes(d.get(6 + name..10 + name)?.try_into().ok()?) as usize;
        let end = (10 + name).checked_add(n)?;
        if d[4..6] == [4, 4] {
            let mut v = d.get(..end)?.to_vec();
            v.resize((v.len() + 1) & !1, 0);
            return Some(v);
        }
        d = d.get(end + (n & 1)..)?;
    }
    None
}

pub fn read(d: &[u8]) -> Meta {
    let mut m = Meta::default();
    let tiff = |s: &[u8]| (s.starts_with(b"II*\0") || s.starts_with(b"MM\0*")).then(|| s.to_vec());
    if d.starts_with(&[0xff, 0xd8]) {
        for (k, s) in jpeg(d) {
            match k {
                0xe1 if s.starts_with(b"Exif\0\0") && m.exif.is_none() => m.exif = tiff(&s[6..]),
                0xe1 if s.starts_with(XMP) && m.xmp.is_none() => m.xmp = Some(s[XMP.len()..].to_vec()),
                0xed if s.starts_with(PS) && m.iptc.is_none() => m.iptc = iptc(&s[PS.len()..]),
                _ => {}
            }
        }
    } else if d.starts_with(PNG) {
        for (k, s, all) in png(d) {
            match k {
                b"eXIf" => m.exif = tiff(s),
                b"acTL" => m.animated = true,
                b"iTXt" if s.starts_with(b"XML:com.adobe.xmp\0\0\0\0\0") => m.xmp = Some(s[22..].to_vec()),
                b"tEXt" | b"zTXt" | b"iTXt" => m.text.extend(all),
                _ => {}
            }
        }
    } else if d.starts_with(b"RIFF") && d.get(8..12) == Some(b"WEBP") {
        for (k, s) in riff(d) {
            match k {
                b"EXIF" => m.exif = tiff(s.strip_prefix(b"Exif\0\0").unwrap_or(s)),
                b"XMP " => m.xmp = Some(s.to_vec()),
                b"ANIM" => m.animated = true,
                _ => {}
            }
        }
    }
    m
}

/// EXIF nur mit dem Aufnahmedatum "2024:03:17 14:05:09", fuer Formate, deren Angaben nicht uebernommen werden.
pub fn dated(at: &str) -> Vec<u8> {
    let mut v = b"II*\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
    v.extend(b"\x01\0\x03\x90\x02\0\x14\0\0\0\x2c\0\0\0\0\0\0\0");
    v.extend(at.bytes().take(19));
    v.resize(64, 0);
    v
}

struct Tiff<'a> {
    d: &'a mut [u8],
    le: bool,
}

impl Tiff<'_> {
    fn u16(&self, o: usize) -> Option<usize> {
        let b: [u8; 2] = self.d.get(o..o.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) } as usize)
    }
    fn u32(&self, o: usize) -> Option<usize> {
        let b: [u8; 4] = self.d.get(o..o.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) } as usize)
    }
    fn put(&mut self, o: usize, v: u32) {
        let b = if self.le { v.to_le_bytes() } else { v.to_be_bytes() };
        if let Some(d) = self.d.get_mut(o..o + 4) {
            d.copy_from_slice(&b);
        }
    }
    /// Setzt eine einzelne Zahl, kurz oder lang.
    fn set(&mut self, e: usize, v: u32) {
        if self.u16(e + 2) == Some(3) {
            let b = if self.le { (v as u16).to_le_bytes() } else { (v as u16).to_be_bytes() };
            self.put(e + 8, 0);
            if let Some(d) = self.d.get_mut(e + 8..e + 10) {
                d.copy_from_slice(&b);
            }
        } else {
            self.put(e + 8, v);
        }
    }
    fn wipe(&mut self, from: usize, n: usize) {
        let end = from.saturating_add(n).min(self.d.len());
        if from < end {
            self.d[from..end].fill(0);
        }
    }
    /// Stellen der Eintraege eines Verzeichnisses und Stelle des Verweises auf das naechste.
    fn dir(&self, at: usize) -> Option<(Vec<usize>, usize)> {
        let n = self.u16(at)?;
        let end = at + 2 + n * 12;
        (end + 4 <= self.d.len()).then(|| ((0..n).map(|i| at + 2 + i * 12).collect(), end))
    }
    fn find(&self, e: &[usize], tag: usize) -> Option<usize> {
        e.iter().copied().find(|&e| self.u16(e) == Some(tag))
    }

    fn clean(&mut self, size: (u32, u32), private: bool) -> Option<()> {
        let (main, next) = self.dir(self.u32(4)?)?;
        // Vorschaubild samt Verzeichnis ausradieren.
        let small = self.u32(next)?;
        self.put(next, 0);
        if small > 0 {
            if let Some((e, end)) = self.dir(small) {
                for (at, len) in [(0x201, 0x202), (0x111, 0x117)] {
                    if let (Some(a), Some(n)) = (self.find(&e, at), self.find(&e, len)) {
                        self.wipe(self.u32(a + 8)?, self.u32(n + 8)?);
                    }
                }
                self.wipe(small, end + 4 - small);
            }
        }
        if let Some(e) = self.find(&main, 0x112) {
            self.set(e, 1);
        }
        for (tag, v) in [(0x100, size.0), (0x101, size.1)] {
            if let Some(e) = self.find(&main, tag) {
                self.set(e, v);
            }
        }
        if let Some(e) = self.find(&main, 0x8769) {
            let (sub, _) = self.dir(self.u32(e + 8)?)?;
            for (tag, v) in [(0xa001, 1), (0xa002, size.0), (0xa003, size.1)] {
                if let Some(e) = self.find(&sub, tag) {
                    self.set(e, v);
                }
            }
            // Manche Kameras legen im Herstellerteil ein weiteres Vorschaubild ab.
            if let Some(e) = self.find(&sub, 0x927c).filter(|_| private) {
                let n = self.u32(e + 4)?;
                if n > 4 {
                    self.wipe(self.u32(e + 8)?, n);
                }
            }
        }
        Some(())
    }
}

impl Meta {
    /// Fuer das fertige Bild: aufrecht, neue Groesse, sRGB. `private`: Teile des Originals sollen nicht mehr zu sehen sein.
    pub fn fitted(&self, size: (u32, u32), private: bool) -> Meta {
        let mut m = self.clone();
        if let Some(e) = &mut m.exif {
            let le = e[0] == b'I';
            if (Tiff { d: e, le }).clean(size, private).is_none() {
                m.exif = None;
            }
        }
        // Verweise auf weitere Bilder in der Datei (HDR-Zusatz, Tiefenkarte, Bewegtbild) gelten nicht mehr.
        const DROP: [&[u8]; 7] = [b"humbnail", b"xapGImg", b"xmpGImg", b"GDepth", b"GImage", b"GCamera", b"hdrgm"];
        m.xmp = m.xmp.filter(|x| !DROP.iter().any(|k| x.windows(k.len()).any(|w| w == *k))).map(|mut x| {
            for k in [&b"tiff:Orientation=\""[..], b"tiff:Orientation='", b"<tiff:Orientation>"] {
                while let Some(i) = x.windows(k.len() + 1).position(|w| w.starts_with(k) && (b'2'..=b'8').contains(&w[k.len()])) {
                    x[i + k.len()] = b'1';
                }
            }
            x
        });
        m
    }

    /// Setzt die Angaben in eine frisch geschriebene Datei ein.
    pub fn insert(&self, file: Vec<u8>, size: (u32, u32), opaque: bool) -> Vec<u8> {
        if file.starts_with(&[0xff, 0xd8]) {
            self.into_jpeg(&file)
        } else if file.starts_with(PNG) {
            self.into_png(&file)
        } else if file.starts_with(b"RIFF") {
            self.into_webp(file, size, opaque)
        } else {
            file
        }
    }

    fn into_jpeg(&self, f: &[u8]) -> Vec<u8> {
        // Hinter JFIF, falls vorhanden.
        let at = if f.get(2..4) == Some(&[0xff, 0xe0]) { 4 + u16::from_be_bytes([f[4], f[5]]) as usize } else { 2 };
        let mut out = f[..at].to_vec();
        for (mark, head, body) in [(0xe1, &b"Exif\0\0"[..], &self.exif), (0xe1, XMP, &self.xmp), (0xed, PS, &self.iptc)] {
            let Some(b) = body else { continue };
            let n = 2 + head.len() + b.len();
            if n <= 65535 {
                out.extend([0xff, mark]);
                out.extend((n as u16).to_be_bytes());
                out.extend(head);
                out.extend(b);
            }
        }
        out.extend(&f[at..]);
        out
    }

    fn into_png(&self, f: &[u8]) -> Vec<u8> {
        let mut out = f[..33].to_vec();
        let mut put = |kind: &[u8], body: &[u8]| {
            out.extend((body.len() as u32).to_be_bytes());
            let from = out.len();
            out.extend(kind);
            out.extend(body);
            let c = crc(&out[from..]);
            out.extend(c.to_be_bytes());
        };
        if let Some(e) = &self.exif {
            put(b"eXIf", e);
        }
        if let Some(x) = &self.xmp {
            put(b"iTXt", &[b"XML:com.adobe.xmp\0\0\0\0\0", &x[..]].concat());
        }
        out.extend(&self.text);
        out.extend(&f[33..]);
        out
    }

    fn into_webp(&self, f: Vec<u8>, size: (u32, u32), opaque: bool) -> Vec<u8> {
        if self.exif.is_none() && self.xmp.is_none() {
            return f;
        }
        let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
        let mut put = |kind: &[u8], body: &[u8]| {
            out.extend(kind);
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(body);
            out.resize((out.len() + 1) & !1, 0);
        };
        let flags = (!opaque as u8) << 4 | (self.exif.is_some() as u8) << 3 | (self.xmp.is_some() as u8) << 2;
        let (w, h) = ((size.0 - 1).to_le_bytes(), (size.1 - 1).to_le_bytes());
        put(b"VP8X", &[flags, 0, 0, 0, w[0], w[1], w[2], h[0], h[1], h[2]]);
        for (k, s) in riff(&f).into_iter().filter(|x| x.0 != b"VP8X") {
            put(k, s);
        }
        if let Some(e) = &self.exif {
            put(b"EXIF", e);
        }
        if let Some(x) = &self.xmp {
            put(b"XMP ", x);
        }
        let n = out.len() as u32 - 8;
        out[4..8].copy_from_slice(&n.to_le_bytes());
        out
    }
}

fn crc(d: &[u8]) -> u32 {
    !d.iter().fold(!0u32, |mut c, b| {
        c ^= *b as u32;
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        c
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXIF mit Ausrichtung 6, Herstellerteil und Vorschaubild.
    fn sample(le: bool) -> Vec<u8> {
        let mut v = vec![];
        let w16 = |v: &mut Vec<u8>, x: u16| v.extend(if le { x.to_le_bytes() } else { x.to_be_bytes() });
        let w32 = |v: &mut Vec<u8>, x: u32| v.extend(if le { x.to_le_bytes() } else { x.to_be_bytes() });
        v.extend(if le { b"II*\0" } else { b"MM\0*" });
        w32(&mut v, 8);
        w16(&mut v, 2);
        for (t, k, n, x) in [(0x112u16, 3u16, 1u32, if le { 6 } else { 6 << 16 }), (0x8769, 4, 1, 38)] {
            w16(&mut v, t);
            w16(&mut v, k);
            w32(&mut v, n);
            w32(&mut v, x);
        }
        w32(&mut v, 100);
        assert_eq!(v.len(), 38);
        w16(&mut v, 2);
        for (t, k, n, x) in [(0xa002u16, 4u16, 1u32, 4000u32), (0x927c, 7, 8, 80)] {
            w16(&mut v, t);
            w16(&mut v, k);
            w32(&mut v, n);
            w32(&mut v, x);
        }
        w32(&mut v, 0);
        v.resize(80, 0);
        v.extend(b"GEHEIM01");
        v.resize(100, 0);
        w16(&mut v, 2);
        for (t, x) in [(0x201u16, 140u32), (0x202, 6)] {
            w16(&mut v, t);
            w16(&mut v, 4);
            w32(&mut v, 1);
            w32(&mut v, x);
        }
        w32(&mut v, 0);
        v.resize(140, 0);
        v.extend(b"THUMB!");
        v
    }

    fn has(d: &[u8], s: &[u8]) -> bool {
        d.windows(s.len()).any(|w| w == s)
    }

    #[test]
    fn exif_wird_bereinigt() {
        for le in [true, false] {
            let m = Meta { exif: Some(sample(le)), ..Default::default() };
            let keep = m.fitted((800, 600), false).exif.unwrap();
            let mut e = m.fitted((800, 600), true).exif.unwrap();
            assert!(has(&keep, b"GEHEIM01") && !has(&keep, b"THUMB!"));
            assert!(!has(&e, b"GEHEIM01") && !has(&e, b"THUMB!"));
            let t = Tiff { d: &mut e, le };
            assert_eq!((t.u16(10 + 8), t.u32(40 + 8), t.u32(34)), (Some(1), Some(800), Some(0)));
        }
        let m = Meta { exif: Some(b"II*\0\xff\xff\xff\xff".to_vec()), ..Default::default() };
        assert_eq!(m.fitted((1, 1), true).exif, None);
    }

    #[test]
    fn hin_und_zurueck() {
        let m = Meta {
            exif: Some(dated("2024:03:17 14:05:09")),
            xmp: Some(b"<x tiff:Orientation=\"6\"/>".to_vec()),
            iptc: Some(b"8BIM\x04\x04\0\0\0\0\0\x02ab".to_vec()),
            ..Default::default()
        };
        let m = m.fitted((3, 2), true);
        assert!(has(m.xmp.as_ref().unwrap(), b"=\"1\""));
        assert!(crate::dates::exif(m.exif.as_ref().unwrap()).is_some());
        let j = m.insert(b"\xff\xd8\xff\xe0\0\x04JF\xff\xda\0\x02".to_vec(), (3, 2), true);
        assert_eq!(read(&j), m);
        let mut p = PNG.to_vec();
        p.extend(b"\0\0\0\x0dIHDR0123456789abcCRC_\0\0\0\0IEND\xaeB`\x82");
        let no = Meta { iptc: None, ..m.clone() };
        assert_eq!(read(&m.insert(p, (3, 2), true)), no);
        let w = m.insert(b"RIFF\x10\0\0\0WEBPVP8 \x03\0\0\0abc\0".to_vec(), (3, 2), true);
        assert_eq!(read(&w), no);
        assert_eq!(w.len() as u32, u32::from_le_bytes(w[4..8].try_into().unwrap()) + 8);
        assert_eq!(crc(b"IEND"), 0xae42_6082);
    }

    #[test]
    fn photoshop_block() {
        let mut d = b"8BIM\x04\x0c\0\0\0\0\0\x03xyz\0".to_vec();
        d.extend(b"8BIM\x04\x04\0\0\0\0\0\x02ab");
        assert_eq!(iptc(&d).unwrap(), b"8BIM\x04\x04\0\0\0\0\0\x02ab");
        assert_eq!(iptc(b"8BIM\x04\x04\0\0\xff\xff\xff\xff"), None);
    }
}
