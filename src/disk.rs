//! Eigener Vorschau-Cache auf der Festplatte: %LOCALAPPDATA%\Flick\thumbs.
//!
//! Alle Vorschaubilder liegen hintereinander in einer Datei, eine zweite nennt nur Schluessel und Stelle.
//! So kostet ein Treffer einen kurzen Lesezugriff statt eines Umwegs ueber Explorer und Originaldatei.
//! Ist eine Datei voll, wird sie zur alten Generation. Was daraus noch gebraucht wird, wandert in die neue.
use crate::shell::Item;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Seek, Write};
use std::os::windows::fs::FileExt;
use std::path::{Path, PathBuf};

pub type Key = u128;

/// Bei geaendertem Format hochzaehlen, dann passt kein alter Schluessel mehr.
const VERSION: u32 = 1;
/// Groesse einer Generation, zusammen also hoechstens das Doppelte.
const FULL: u64 = 128 << 20;
/// Indexeintrag: Schluessel 16, Stelle 8, Laenge 4 Bytes.
const ENTRY: usize = 28;
const MAX_LEN: u32 = 4 << 20;

struct Gen {
    data: File,
    index: File,
    map: HashMap<Key, (u64, u32)>,
}

pub struct Disk {
    new: Gen,
    old: Option<Gen>,
}

pub fn folder() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(base).join("Flick").join("thumbs"))
}

/// Loescht nur die eigenen Dateien und danach die Ordner, falls sie leer sind.
pub fn remove() {
    crate::crash::remove();
    let Some(dir) = folder() else { return };
    for f in ["new.dat", "new.idx", "old.dat", "old.idx"] {
        let _ = fs::remove_file(dir.join(f));
    }
    let _ = fs::remove_dir(&dir);
    let _ = dir.parent().map(fs::remove_dir);
}

/// Aendert sich die Datei oder die Anzeigegroesse, aendert sich auch der Schluessel.
pub fn key(it: &Item, size: u32) -> Key {
    let half = |salt: u32| {
        let mut h = DefaultHasher::new();
        (salt, VERSION, size, it.mtime, it.size, &it.path).hash(&mut h);
        h.finish() as u128
    };
    half(1) << 64 | half(2)
}

impl Gen {
    fn open(dir: &Path, name: &str) -> io::Result<Self> {
        let file = |ext: &str| {
            OpenOptions::new().read(true).append(true).create(true).open(dir.join(format!("{name}.{ext}")))
        };
        let (data, index) = (file("dat")?, file("idx")?);
        let len = data.metadata()?.len();
        let raw = fs::read(dir.join(format!("{name}.idx")))?;
        let mut map = HashMap::with_capacity(raw.len() / ENTRY);
        for e in raw.chunks_exact(ENTRY) {
            let key = Key::from_le_bytes(e[..16].try_into().unwrap());
            let at = u64::from_le_bytes(e[16..24].try_into().unwrap());
            let n = u32::from_le_bytes(e[24..].try_into().unwrap());
            if n <= MAX_LEN && at.checked_add(n as u64).is_some_and(|end| end <= len) {
                map.insert(key, (at, n));
            }
        }
        Ok(Gen { data, index, map })
    }

    /// Vor jedem Bild steht sein Schluessel. Passt er nicht, ist der Index beschaedigt.
    fn read(&self, key: Key) -> Option<Vec<u8>> {
        let &(at, n) = self.map.get(&key)?;
        let mut b = vec![0u8; n as usize];
        let mut got = 0;
        while got < b.len() {
            match self.data.seek_read(&mut b[got..], at + got as u64) {
                Ok(k) if k > 0 => got += k,
                _ => return None,
            }
        }
        (b.get(..16)? == key.to_le_bytes()).then(|| b.split_off(16))
    }

    fn write(&mut self, key: Key, img: &[u8]) -> io::Result<()> {
        let mut b = Vec::with_capacity(16 + img.len());
        b.extend(key.to_le_bytes());
        b.extend(img);
        // Angehaengt wird immer in einem Stueck, auch wenn mehrere Flick-Fenster offen sind.
        let n = self.data.write(&b)?;
        if n != b.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        let at = self.data.stream_position()?.saturating_sub(n as u64);
        let mut e = Vec::with_capacity(ENTRY);
        e.extend(key.to_le_bytes());
        e.extend(at.to_le_bytes());
        e.extend((n as u32).to_le_bytes());
        self.index.write_all(&e)?;
        self.map.insert(key, (at, n as u32));
        Ok(())
    }
}

impl Disk {
    pub fn open(dir: &Path, full: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let size = |n: &str| fs::metadata(dir.join(n)).map_or(0, |m| m.len());
        if size("new.dat") > full {
            // Haelt ein zweites Fenster die Dateien fest, klappt es beim naechsten Start.
            let _ = fs::remove_file(dir.join("old.idx"));
            if fs::rename(dir.join("new.dat"), dir.join("old.dat")).is_ok() {
                let _ = fs::rename(dir.join("new.idx"), dir.join("old.idx"));
            }
        }
        let old = if size("old.dat") > 0 { Gen::open(dir, "old").ok() } else { None };
        Ok(Disk { new: Gen::open(dir, "new")?, old })
    }

    pub fn start() -> Option<Self> {
        let d = Self::open(&folder()?, FULL);
        crate::log(|| match &d {
            Ok(d) => format!("Vorschau-Cache: {} + {}", d.new.map.len(), d.old.as_ref().map_or(0, |o| o.map.len())),
            Err(e) => format!("Vorschau-Cache nicht nutzbar: {e}"),
        });
        d.ok()
    }

    pub fn get(&mut self, key: Key) -> Option<Vec<u8>> {
        if let Some(b) = self.new.read(key) {
            return Some(b);
        }
        let b = self.old.as_ref()?.read(key)?;
        let _ = self.new.write(key, &b);
        Some(b)
    }

    pub fn put(&mut self, key: Key, img: &[u8]) {
        if img.len() < MAX_LEN as usize - 16 {
            if let Err(e) = self.new.write(key, img) {
                crate::log(|| format!("Vorschau-Cache: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("flick-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn ueberlebt_neustart_und_wechsel_der_generation() {
        let d = dir("gen");
        let mut a = Disk::open(&d, 1000).unwrap();
        for k in 0..20u128 {
            a.put(k, &[k as u8; 100]);
        }
        assert_eq!(a.get(7), Some(vec![7; 100]));
        assert_eq!(a.get(99), None);
        drop(a);
        // Voll: alles liegt jetzt in der alten Generation, Benutztes wandert zurueck.
        let mut b = Disk::open(&d, 1000).unwrap();
        assert_eq!((b.new.map.len(), b.old.as_ref().unwrap().map.len()), (0, 20));
        assert_eq!(b.get(3), Some(vec![3; 100]));
        assert_eq!(b.new.map.len(), 1);
        drop(b);
        let mut c = Disk::open(&d, 1000).unwrap();
        assert_eq!(c.new.read(3), Some(vec![3; 100]));
        assert_eq!(c.get(19), Some(vec![19; 100]));
        drop(c);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn zwei_fenster_und_beschaedigte_dateien() {
        let d = dir("kaputt");
        let (mut a, mut b) = (Disk::open(&d, 1 << 20).unwrap(), Disk::open(&d, 1 << 20).unwrap());
        for k in 0..10u128 {
            a.put(k, &[1; 50]);
            b.put(100 + k, &[2; 70]);
        }
        drop((a, b));
        let mut c = Disk::open(&d, 1 << 20).unwrap();
        assert!((0..10).all(|k| c.get(k) == Some(vec![1; 50]) && c.get(100 + k) == Some(vec![2; 70])));
        drop(c);
        // Daten abgeschnitten, Index mit halbem Eintrag und Unsinn am Ende
        let f = OpenOptions::new().write(true).open(d.join("new.dat")).unwrap();
        f.set_len(100).unwrap();
        drop(f);
        let mut f = OpenOptions::new().append(true).open(d.join("new.idx")).unwrap();
        f.write_all(&[255; ENTRY + 5]).unwrap();
        drop(f);
        let mut c = Disk::open(&d, 1 << 20).unwrap();
        assert_eq!(c.get(0), Some(vec![1; 50]));
        assert_eq!(c.get(9), None);
        drop(c);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn schluessel_haengt_an_datei_und_groesse() {
        let it = crate::shell::item(PathBuf::from("a.jpg")).unwrap();
        let k = key(&it, 84);
        assert_eq!(k, key(&it, 84));
        assert_ne!(k, key(&it, 126));
        assert_ne!(k, key(&Item { mtime: it.mtime + 1, ..it.clone() }, 84));
        assert_ne!(k, key(&Item { size: it.size + 1, ..it.clone() }, 84));
        assert_ne!(k, key(&Item { path: PathBuf::from("b.jpg"), ..it }, 84));
    }
}
