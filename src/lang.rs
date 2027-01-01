//! Sprache der Oberflaeche: Deutsch oder Englisch, ohne eigene Auswahl nach der Windows-Anzeigesprache.
use crate::shell::{get_setting, set_setting};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::core::w;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// Auswahl in den Einstellungen, die Nummern stehen in der Registry.
pub const WINDOWS: u32 = 0;
pub const GERMAN: u32 = 1;
pub const ENGLISH: u32 = 2;

const UNKNOWN: u32 = u32::MAX;
static CHOICE: AtomicU32 = AtomicU32::new(UNKNOWN);
/// Die Sprache, die sich daraus ergibt.
static NOW: AtomicU32 = AtomicU32::new(UNKNOWN);

pub fn choice() -> u32 {
    if CHOICE.load(Relaxed) == UNKNOWN {
        apply(get_setting(w!("Language"), WINDOWS));
    }
    CHOICE.load(Relaxed)
}

/// Gilt sofort und bleibt gespeichert.
pub fn choose(c: u32) {
    apply(c);
    set_setting(w!("Language"), c);
}

fn apply(c: u32) {
    let (c, now) = match c {
        GERMAN | ENGLISH => (c, c),
        // Die unteren 10 Bit sind die Hauptsprache, 7 steht fuer Deutsch (auch at, ch, li, lu).
        _ if unsafe { GetUserDefaultUILanguage() } & 0x3ff == 7 => (WINDOWS, GERMAN),
        _ => (WINDOWS, ENGLISH),
    };
    NOW.store(now, Relaxed);
    CHOICE.store(c, Relaxed);
}

pub fn german() -> bool {
    if NOW.load(Relaxed) == UNKNOWN {
        choice();
    }
    NOW.load(Relaxed) == GERMAN
}

/// Uebersetzt einen Oberflaechentext. Der deutsche Text ist zugleich der Schluessel.
pub fn tr(de: &'static str) -> &'static str {
    if german() { de } else { english(de).unwrap_or(de) }
}

fn english(de: &str) -> Option<&'static str> {
    TABLE.iter().find(|x| x.0 == de).map(|x| x.1)
}

const TABLE: &[(&str, &str)] = &[
    // Einrichten
    ("Was soll Flick tun?", "What should Flick do?"),
    ("Flick ist zurzeit eingerichtet.", "Flick is currently set up."),
    ("Flick ist zurzeit nicht eingerichtet.", "Flick is currently not set up."),
    ("Flick ist eingerichtet, aber an einem anderen Ort. Richte es neu ein, damit Windows diese Datei benutzt.", "Flick is set up, but in a different location. Set it up again to make Windows use this copy."),
    ("Als Standard einrichten\nMeldet Flick bei Windows an und öffnet die Seite, auf der du Flick als Standard-App auswählst.", "Set as default\nRegisters Flick with Windows and opens the page where you choose Flick as the default app."),
    ("Abmelden\nEntfernt alle Einträge in Windows, die gespeicherten Einstellungen und den Vorschau-Cache.", "Unregister\nRemoves all Windows entries, your saved settings and the thumbnail cache."),
    ("Ja: Flick als Standard einrichten\nNein: Flick abmelden und alle Einträge entfernen", "Yes: set Flick as default\nNo: unregister Flick and remove all entries"),
    // Menue
    ("Sortieren nach", "Sort by"),
    ("Aufnahmedatum", "Date taken"),
    ("Änderungsdatum", "Date modified"),
    ("Name", "Name"),
    ("Größe", "Size"),
    ("Typ", "Type"),
    ("Wie im Explorer", "Same as Explorer"),
    ("Neueste zuerst", "Newest first"),
    ("Älteste zuerst", "Oldest first"),
    ("Größte zuerst", "Largest first"),
    ("Kleinste zuerst", "Smallest first"),
    ("Absteigend", "Descending"),
    ("Aufsteigend", "Ascending"),
    ("Galerie", "Gallery"),
    ("Beim Scrollen", "While scrolling"),
    ("Immer", "Always"),
    ("Aus", "Off"),
    ("Hintergrund", "Background"),
    ("Acryl", "Acrylic"),
    ("Transparent", "Transparent"),
    ("Schwarz", "Black"),
    ("Akzent", "Accent"),
    ("Nach Update suchen", "Check for updates"),
    ("Suche …", "Checking …"),
    ("Ist aktuell", "Up to date"),
    ("GitHub ist nicht erreichbar.", "GitHub cannot be reached."),
    ("Das neueste Release enthält kein passendes Zip.", "The latest release has no matching zip file."),
    ("Der Download ist beschädigt.", "The download is damaged."),
    ("Flick darf in seinem Ordner nichts ändern.", "Flick is not allowed to change files in its folder."),
    ("Flick {} ist verfügbar", "Flick {} is available"),
    ("Installiert ist {}. Flick lädt die neue Version von GitHub und startet danach mit derselben Datei neu.", "You have {}. Flick downloads the new version from GitHub and then restarts with the same file."),
    ("Jetzt aktualisieren", "Update now"),
    ("Update fehlgeschlagen", "Update failed"),
    ("Seite auf GitHub öffnen", "Open the page on GitHub"),
    ("Tonspur", "Audio track"),
    ("Untertitel", "Subtitles"),
    ("Acryl stark", "Strong acrylic"),
    ("Die Verbindung zur Grafikkarte ist abgebrochen.", "The connection to the graphics card was lost."),
    ("Einstellungen …", "Settings …"),
    ("Einstellungen", "Settings"),
    ("Dateiname", "File name"),
    ("Kurz einblenden", "Show briefly"),
    ("Anpassen …", "Customize …"),
    ("Zurück", "Back"),
    ("Im Explorer anzeigen", "Show in Explorer"),
    ("Bearbeiten", "Edit"),
    ("Öffnen mit", "Open with"),
    ("Andere App auswählen …", "Choose another app …"),
    ("Datei kopieren", "Copy file"),
    ("Löschen", "Delete"),
    ("Gelöscht:", "Deleted:"),
    ("Löschen fehlgeschlagen", "Deleting failed"),
    ("In diesem Ordner sind keine Fotos oder Videos mehr.", "There are no more photos or videos in this folder."),
    (
        "Auf diesem Laufwerk gibt es keinen Papierkorb. Datei endgültig löschen?",
        "This drive has no Recycle Bin. Permanently delete the file?",
    ),
    ("Datei in den Papierkorb verschieben?", "Move the file to the Recycle Bin?"),
    ("Nicht mehr nachfragen", "Don't ask again"),
    ("Ton bevorzugt", "Preferred audio"),
    ("Untertitel bevorzugt", "Preferred subtitles"),
    ("zum Beispiel: jpn; Japanisch", "for example: jpn; Japanese"),
    ("zum Beispiel: SDH eng; eng", "for example: SDH eng; eng"),
    ("Begriffe mit ; trennen, der erste Treffer gilt", "Separate terms with ; and the first match wins"),
    ("Videos starten", "Start videos"),
    ("Von vorn", "From the beginning"),
    ("An letzter Stelle", "Where you left off"),
    ("Weiter bei", "Resuming at"),
    ("Vor dem Löschen", "Before deleting"),
    ("Abbrechen", "Cancel"),
    ("Sprache", "Language"),
    ("Wie Windows", "Same as Windows"),
    ("Nachfragen", "Ask"),
    ("Nicht nachfragen", "Don't ask"),
    ("Bild kopieren", "Copy image"),
    ("Datei kopiert", "File copied"),
    ("Bild kopiert", "Image copied"),
    ("Kopieren fehlgeschlagen", "Copying failed"),
    ("Öffnen fehlgeschlagen", "Opening failed"),
    // Aktionen
    ("Blättern", "Browse"),
    ("Lautstärke", "Volume"),
    ("Zoom", "Zoom"),
    ("Nächste Datei", "Next file"),
    ("Vorherige Datei", "Previous file"),
    ("Erste Datei", "First file"),
    ("Letzte Datei", "Last file"),
    ("Spulen", "Seek"),
    ("Nächster Ordner", "Next folder"),
    ("Vorheriger Ordner", "Previous folder"),
    ("Ordnerleiste umschalten", "Switch folder bar side"),
    ("Ordnerleiste", "Folder bar"),
    ("Links", "Left"),
    ("Rechts", "Right"),
    ("Auflösung", "Resolution"),
    ("in HDR gezeigt", "shown in HDR"),
    ("für SDR umgerechnet", "converted to SDR"),
    ("bis", "up to"),
    ("Dateigröße", "File size"),
    ("Aufgenommen", "Taken"),
    ("Erstellt", "Created"),
    ("Geändert", "Modified"),
    ("Länge", "Length"),
    ("Bildrate", "Frame rate"),
    ("Codec", "Codec"),
    ("Bitrate", "Bit rate"),
    ("Kamera", "Camera"),
    ("Objektiv", "Lens"),
    ("Belichtung", "Exposure"),
    ("Keine Unterordner", "No subfolders"),
    ("1 Datei", "1 file"),
    ("Dateien", "files"),
    ("1 Ordner", "1 folder"),
    ("Ordner", "folders"),
    ("Vorspulen", "Seek forward"),
    ("Zurückspulen", "Seek back"),
    ("Spulschritt", "Seek step"),
    ("Lauter", "Volume up"),
    ("Leiser", "Volume down"),
    ("Ton aus", "Mute"),
    ("Ton an", "Sound on"),
    ("Pause", "Pause"),
    ("Wiederholung", "Repeat"),
    ("Wiederholung an", "Repeat on"),
    ("Wiederholung aus", "Repeat off"),
    ("Vergrößern", "Zoom in"),
    ("Verkleinern", "Zoom out"),
    ("Vollbild", "Full screen"),
    ("Schließen", "Close"),
    // Tasten
    ("Strg + ", "Ctrl + "),
    ("Umschalt + ", "Shift + "),
    ("Alt + ", "Alt + "),
    ("Mausrad", "Mouse wheel"),
    ("Mittelklick", "Middle click"),
    ("Maustaste 4", "Mouse button 4"),
    ("Maustaste 5", "Mouse button 5"),
    ("Pfeil links", "Left arrow"),
    ("Pfeil rechts", "Right arrow"),
    ("Pfeil hoch", "Up arrow"),
    ("Pfeil runter", "Down arrow"),
    ("Bild auf", "Page up"),
    ("Bild ab", "Page down"),
    ("Pos1", "Home"),
    ("Ende", "End"),
    ("Einfg", "Insert"),
    ("Entf", "Delete"),
    ("Rücktaste", "Backspace"),
    ("Tab", "Tab"),
    ("Eingabe", "Enter"),
    ("Esc", "Esc"),
    ("Leertaste", "Space"),
    ("Taste", "Key"),
    // Tastenbelegung
    ("Tastenbelegung", "Key bindings"),
    ("Mausrad drehen …", "Turn the wheel …"),
    ("Taste drücken …", "Press a key …"),
    ("Strg, Umschalt und Alt sind kombinierbar", "Ctrl, Shift and Alt can be combined"),
    ("Klick: ändern   Rechtsklick: entfernen", "Click: change   Right-click: remove"),
    ("Zurücksetzen", "Reset"),
    ("Fertig", "Done"),
    ("Alles auf Standard zurückgesetzt", "Everything reset to defaults"),
    ("war bisher", "was previously"),
    // Meldungen
    ("Windows kann dieses Video nicht abspielen.", "Windows cannot play this video."),
    ("Die Datei lässt sich nicht öffnen:", "The file cannot be opened:"),
    ("Die Datei ist leer.", "The file is empty."),
    ("Die Datei enthält kein Video.", "The file contains no video."),
    ("Die Datei ist beschädigt oder noch nicht vollständig.", "The file is damaged or not complete yet."),
    ("Das Videoformat ist {}.", "The video format is {}."),
    ("Dafür fehlt meistens „{}“ aus dem Microsoft Store.", "This usually means that “{}” from the Microsoft Store is missing."),
    ("Fehler", "Error"),
    ("Windows kann dieses Bild nicht lesen.", "Windows cannot read this image."),
    ("Keine unterstützten Fotos oder Videos gefunden.", "No supported photos or videos found."),
    ("Flick konnte nicht starten:", "Flick could not start:"),
    ("Fotos und Videos", "Photos and videos"),
    ("Foto/Video", "Photo/Video"),
    ("Schneller Foto- und Video-Viewer", "Fast photo and video viewer"),
    ("Die Registrierung ist fehlgeschlagen.", "Registration failed."),
    (
        "Flick wurde abgemeldet. Die Datei flick.exe kann jetzt gelöscht werden.",
        "Flick has been unregistered. You can now delete flick.exe.",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Jeder in tr("...") benutzte Text und jede Menuebeschriftung braucht eine Uebersetzung.
    #[test]
    fn alles_uebersetzt() {
        let src = [
            include_str!("main.rs"),
            include_str!("panel.rs"),
            include_str!("keys.rs"),
            include_str!("shell.rs"),
            include_str!("dates.rs"),
            include_str!("clip.rs"),
            include_str!("folders.rs"),
            include_str!("info.rs"),
            include_str!("setup.rs"),
            include_str!("trash.rs"), include_str!("update.rs"), include_str!("edit.rs"), include_str!("video.rs"), include_str!("tracks.rs"),
        ];
        let mut n = 0;
        for s in src {
            for (i, _) in s.match_indices("tr(\"").filter(|x| !s[..x.0].ends_with(['_', 's'])) {
                let part = &s[i + 4..];
                let t = part.split('"').next().unwrap().replace("\\n", "\n");
                let t = t.as_str();
                assert!(english(t).is_some(), "fehlt: {t}");
                n += 1;
            }
        }
        assert!(n > 25, "nur {n} gefunden");
        let labels = (crate::shell::SORTS.iter().map(|x| x.1))
            .chain(crate::backdrop::BACKDROPS.iter().map(|x| x.1))
            .chain(crate::strip::MODES.iter().map(|x| x.1))
            .chain(crate::keys::ACTIONS.iter().map(|x| x.label));
        for l in labels {
            assert!(english(l).is_some(), "fehlt: {l}");
        }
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
