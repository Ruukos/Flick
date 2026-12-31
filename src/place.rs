//! Merkt sich, wie weit ein Video lief: %LOCALAPPDATA%\Flick\places.txt.
//!
//! Je Zeile eine Kennzahl aus Name und Groesse der Datei und die Stelle in Millisekunden, die neuesten zuletzt. So
//! verraet die Datei keine Namen, und ein Video wird auch nach dem Verschieben in einen anderen Ordner erkannt.
use std::path::Path;

const FILE: &str = "places.txt";
const MAX: usize = 1000;
/// So dicht am Anfang oder Ende lohnt sich das Fortsetzen nicht.
const EDGE: f64 = 5.0;

/// FNV-1a, weil die Kennzahl auch in spaeteren Versionen gleich bleiben muss.
pub fn key(path: &Path) -> Option<u64> {
    let size = std::fs::metadata(path).ok()?.len();
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    Some(name.bytes().chain(size.to_le_bytes()).fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)))
}

/// Stelle, die sich zu merken lohnt. Beim Abspann gilt ein Video als gesehen.
fn worth(at: f64, length: f64) -> Option<f64> {
    (at >= EDGE && length - at >= EDGE.max(length * 0.02)).then_some(at)
}

fn parse(text: &str) -> Vec<(u64, u64)> {
    let line = |l: &str| {
        let (k, ms) = l.split_once(' ')?;
        Some((u64::from_str_radix(k, 16).ok()?, ms.trim().parse().ok()?))
    };
    text.lines().filter_map(line).collect()
}

fn changed(text: &str, key: u64, at: Option<f64>) -> String {
    let mut all = parse(text);
    all.retain(|x| x.0 != key);
    all.extend(at.map(|t| (key, (t * 1000.0) as u64)));
    let skip = all.len().saturating_sub(MAX);
    all[skip..].iter().map(|(k, ms)| format!("{k:016x} {ms}\n")).collect()
}

fn read() -> String {
    crate::crash::file(FILE).and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default()
}

pub fn get(key: u64) -> Option<f64> {
    parse(&read()).iter().find(|x| x.0 == key).map(|x| x.1 as f64 / 1000.0)
}

pub fn set(key: u64, at: f64, length: f64) {
    let Some(file) = crate::crash::file(FILE) else { return };
    let old = read();
    let new = changed(&old, key, worth(at, length));
    if new == old {
        return;
    }
    // Erst daneben schreiben, damit nie eine halbe Datei liegen bleibt.
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let r = std::fs::create_dir_all(file.parent().unwrap_or(&file))
        .and_then(|_| std::fs::write(&tmp, new))
        .and_then(|_| std::fs::rename(&tmp, &file));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        crate::log(|| format!("Stelle im Video nicht gemerkt: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_only_the_middle() {
        assert_eq!(worth(3.0, 100.0), None);
        assert_eq!(worth(50.0, 100.0), Some(50.0));
        assert_eq!(worth(96.0, 100.0), None);
        assert_eq!(worth(7100.0, 7200.0), None);
        assert_eq!(worth(6000.0, 7200.0), Some(6000.0));
        assert_eq!(worth(50.0, 0.0), None);
    }

    #[test]
    fn newest_last_and_not_too_many() {
        let t = changed("kaputt\n", 1, Some(10.5));
        let t = changed(&t, 2, Some(20.0));
        let t = changed(&t, 1, Some(11.0));
        assert_eq!(parse(&t), [(2, 20000), (1, 11000)]);
        assert_eq!(parse(&changed(&t, 2, None)), [(1, 11000)]);
        let t = (0..MAX as u64 + 5).fold(String::new(), |t, k| changed(&t, k, Some(9.0)));
        assert_eq!((parse(&t).len(), parse(&t)[0].0), (MAX, 5));
    }

    #[test]
    fn key_ignores_folder_and_case() {
        let d = std::env::temp_dir().join(format!("flick-place-{}", std::process::id()));
        std::fs::create_dir_all(d.join("x")).unwrap();
        let (a, b) = (d.join("Film.mkv"), d.join("x").join("film.MKV"));
        std::fs::write(&a, "abc").unwrap();
        std::fs::write(&b, "abc").unwrap();
        assert_eq!(key(&a), key(&b));
        std::fs::write(&b, "abcd").unwrap();
        assert_ne!(key(&a), key(&b));
        let _ = std::fs::remove_dir_all(&d);
    }
}
