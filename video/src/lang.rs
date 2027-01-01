//! Sprache der Oberflaeche: dieselbe wie in Flick, sonst nach der Windows-Anzeigesprache.
use crate::shell::{get_setting, FLICK};
use std::sync::OnceLock;
use windows::core::w;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

pub fn german() -> bool {
    static G: OnceLock<bool> = OnceLock::new();
    *G.get_or_init(|| match get_setting(FLICK, w!("Language"), 0) {
        1 => true,
        2 => false,
        // Die unteren 10 Bit sind die Hauptsprache, 7 steht fuer Deutsch (auch at, ch, li, lu).
        _ => unsafe { GetUserDefaultUILanguage() & 0x3ff == 7 },
    })
}

/// Uebersetzt einen Oberflaechentext. Der deutsche Text ist zugleich der Schluessel.
pub fn tr(de: &'static str) -> &'static str {
    if german() { de } else { english(de).unwrap_or(de) }
}

fn english(de: &str) -> Option<&'static str> {
    TABLE.iter().find(|x| x.0 == de).map(|x| x.1)
}

const TABLE: &[(&str, &str)] = &[
    // Knoepfe
    ("Teilen", "Split"),
    ("Teilt das Video an dieser Stelle", "Splits the video at this point"),
    ("Entfernen", "Remove"),
    ("Entfernt den Teil an dieser Stelle", "Removes the part at this point"),
    ("Drehen", "Rotate"),
    ("Dreht das ganze Video um 90°", "Rotates the whole video by 90°"),
    ("Ton", "Sound"),
    ("Ohne Ton", "No sound"),
    ("Lautstärke, Blenden und Tonspur. Ton an oder aus:", "Volume, fades and audio track. Sound on or off:"),
    ("Foto", "Photo"),
    ("Speichert dieses Bild als Foto", "Saves this frame as a photo"),
    ("Anhängen", "Append"),
    ("Hängt weitere Videos an, auch per Ziehen ins Fenster", "Appends more videos, or just drop them on the window"),
    ("Exportieren", "Export"),
    ("Speichert das Ergebnis als neue Datei", "Saves the result as a new file"),
    ("Abbrechen", "Cancel"),
    ("Entf", "Del"),
    ("Strg+O", "Ctrl+O"),
    ("Strg+S", "Ctrl+S"),
    // Ausschnitt und Export-Optionen
    ("Zuschneiden", "Crop"),
    ("Wählt einen Ausschnitt des Bildes", "Selects a part of the picture"),
    ("Frei", "Free"),
    ("Original", "Original"),
    ("Zurücksetzen", "Reset"),
    ("Zeigt wieder das ganze Bild", "Shows the whole picture again"),
    ("Fertig", "Done"),
    ("Übernimmt den Ausschnitt", "Keeps this selection"),
    ("Eingabe", "Enter"),
    ("Nur Ton, GIF, Dateigröße, Auflösung, Bildrate, Kopieren", "Sound only, GIF, file size, resolution, frame rate, copy"),
    ("Nur Ton", "Sound only"),
    ("Egal", "Any"),
    ("Andere …", "Other …"),
    ("Kopieren", "Copy"),
    ("Inhalt", "Content"),
    ("Höchstens", "At most"),
    ("Auflösung", "Resolution"),
    ("Bilder/s", "Frames/s"),
    ("Der Ton wird verlustfrei kopiert.", "The sound is copied losslessly."),
    ("Das Video wird neu kodiert.", "The video will be re-encoded."),
    ("Neu kodiert, falls es nicht schon passt.", "Re-encoded unless it already fits."),
    ("Verlustfrei, wenn die Schnitte passen.", "Lossless if the cuts allow it."),
    ("Ergebnis als Datei in die Zwischenablage", "Puts the result on the clipboard as a file"),
    ("Strg+C", "Ctrl+C"),
    ("Kopiert", "Copied"),
    ("Mit Strg+V in einen Chat oder Ordner einfügen", "Paste it into a chat or folder with Ctrl+V"),
    ("Die Zwischenablage ist gerade belegt. Bitte noch einmal versuchen.", "The clipboard is busy. Please try again."),
    ("So klein geht es bei dieser Länge nicht.", "At this length it cannot get that small."),
    ("Das Video hat keinen Ton.", "The video has no sound."),
    ("Zusammen", "Joined"),
    ("Einzelne Dateien", "Separate files"),
    ("Stücke", "Parts"),
    ("An", "On"),
    ("Aus", "Off"),
    ("Alle", "All"),
    ("Einblenden", "Fade in"),
    ("Ausblenden", "Fade out"),
    ("Tonspur", "Audio track"),
    ("Dateien", "files"),
    ("Animation", "Animation"),
    ("Die Vorschau spielt weiter die erste Tonspur.", "The preview keeps playing the first audio track."),
    ("Nur der Ton wird dafür neu kodiert.", "Only the sound is re-encoded for this."),
    ("Der Ton wird neu kodiert.", "The sound will be re-encoded."),
    ("Ohne Ton. Lange Stücke werden sehr groß.", "No sound. Long clips get very large."),
    ("Ohne Ton, läuft in Dauerschleife.", "No sound, plays in a loop."),
    // Auswahl beim Export
    ("Wie exportieren?", "How to export?"),
    ("Verlustfrei", "Lossless"),
    ("Bildgenau", "Frame-accurate"),
    ("Bildgenau kodiert neu. Das dauert länger, schneidet dafür genau wie gezeigt.", "Frame-accurate re-encodes the video. It takes longer but cuts exactly as shown."),
    ("Neu kodieren passt alle Clips an den ersten an.", "Re-encoding matches all clips to the first one."),
    ("Neu kodieren", "Re-encode"),
    ("Export nicht möglich", "Cannot export"),
    ("Verstanden", "OK"),
    ("Ohne Export schließen?", "Close without exporting?"),
    ("Die Änderungen gehen dabei verloren. Das Original bleibt unverändert.", "Your changes will be lost. The original stays as it is."),
    ("Der Export läuft noch und wird abgebrochen.", "An export is still running and will be cancelled."),
    ("Schließen", "Close"),
    ("Zurück", "Back"),
    ("Verlustfrei geht nur ab einem Keyframe:", "Lossless cuts only work at a keyframe:"),
    ("Teil {}", "Part {}"),
    ("Das Video", "The video"),
    ("beginnt {} s früher", "starts {} s earlier"),
    ("endet {} s später", "ends {} s later"),
    (" und ", " and "),
    ("und {} weitere Abweichungen", "and {} more differences"),
    ("Vor Teil {} sind kurze Bildfehler möglich.", "There may be brief glitches before part {}."),
    ("Der Schnitt vor Teil {} ist zu kurz: Verlustfrei bliebe die Stelle im Video.", "The cut before part {} is too short: lossless would keep that section."),
    ("Die Clips haben unterschiedliche Formate oder Auflösungen. Verlustfrei lassen sie sich nicht zusammenfügen.", "The clips have different formats or resolutions and cannot be joined losslessly."),
    ("Die Tonspuren passen nicht zusammen, der Ton wird neu kodiert.", "The audio tracks do not match, so the sound will be re-encoded."),
    ("HDR- und SDR-Videos lassen sich nicht zusammenfügen.", "HDR and SDR videos cannot be joined."),
    // Meldungen
    ("Gespeichert:", "Saved:"),
    ("Klick zeigt die Datei im Explorer", "Click to show the file in Explorer"),
    ("Kein Encoder für H.264 oder HEVC gefunden, deshalb in MPEG-4.", "No H.264 or HEVC encoder was found, so it was saved as MPEG-4."),
    ("Foto gespeichert:", "Photo saved:"),
    ("Speichern fehlgeschlagen", "Saving failed"),
    ("Export fehlgeschlagen", "Export failed"),
    ("Export abgebrochen", "Export cancelled"),
    ("Das Original lässt sich nicht überschreiben. Bitte einen anderen Namen wählen.", "The original cannot be overwritten. Please choose another name."),
    ("Eine der Dateien lässt sich nicht mehr öffnen.", "One of the files can no longer be opened."),
    ("Auf diesem PC wurde kein passender Video-Encoder gefunden.", "No suitable video encoder was found on this PC."),
    ("Dieses Format lässt sich nicht neu kodieren.", "This format cannot be re-encoded."),
    ("In einem der Teile wurde kein Bild gefunden.", "One of the parts contains no frames."),
    ("Auf dem Laufwerk ist nicht genug Platz.", "There is not enough space on the drive."),
    ("Der Dateiname ist ungültig.", "The file name is not valid."),
    ("Lässt sich nicht öffnen:", "Cannot open:"),
    ("Nur Videos lassen sich anhängen", "Only videos can be appended"),
    ("Loslassen, um anzuhängen", "Drop to append"),
    ("Windows kann dieses Video nicht abspielen. Schneiden und Exportieren geht trotzdem.", "Windows cannot play this video. Cutting and exporting still works."),
    ("Video hierher ziehen oder klicken", "Drop a video here or click"),
    ("Flick Video konnte nicht starten:", "Flick Video could not start:"),
    ("bearbeitet", "edited"),
    ("Lautstärke", "Volume"),
    ("Keyframe", "Keyframe"),
    ("Videos", "Videos"),
    ("Video", "Video"),
];

/// Name einer Sprache nach ihrem Kuerzel (eng, ger, ja, pt-BR). Unbekannte bleiben, wie sie sind.
pub fn language(code: &str) -> String {
    let main = code.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    if matches!(main.as_str(), "" | "und" | "mis" | "zxx") {
        return String::new();
    }
    LANGUAGES.iter().find(|l| l.0.split(' ').any(|c| c == main)).map_or(code.into(), |l| if german() { l.2 } else { l.1 }.into())
}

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

#[cfg(test)]
mod tests {
    use super::*;

    /// Jeder in tr("...") oder who("...") benutzte Text braucht eine Uebersetzung.
    #[test]
    fn alles_uebersetzt() {
        let src = [include_str!("main.rs"), include_str!("shell.rs"), include_str!("cut.rs"), include_str!("draw.rs"), include_str!("extra.rs")];
        let mut n = 0;
        for s in src {
            for m in ["tr(\"", "who(\""] {
                for (i, _) in s.match_indices(m) {
                    let t = s[i + m.len()..].split('"').next().unwrap();
                    assert!(english(t).is_some(), "fehlt: {t}");
                    n += 1;
                }
            }
        }
        assert!(n > 40, "nur {n} gefunden");
    }

    #[test]
    fn keine_doppelten_schluessel() {
        let mut k: Vec<_> = TABLE.iter().map(|x| x.0).collect();
        k.sort();
        let n = k.len();
        k.dedup();
        assert_eq!(k.len(), n);
    }
}
