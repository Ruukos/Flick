//! Sprache der Oberflaeche, wie in Flick eingestellt, sonst nach der Windows-Anzeigesprache.
use std::sync::OnceLock;
use windows::core::w;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

pub fn german() -> bool {
    static DE: OnceLock<bool> = OnceLock::new();
    *DE.get_or_init(|| match crate::shell::get_setting(w!("Language"), 0) {
        1 => true,
        2 => false,
        _ => unsafe { GetUserDefaultUILanguage() & 0x3ff == 7 },
    })
}

/// Uebersetzt einen Oberflaechentext. Der deutsche Text ist zugleich der Schluessel.
pub fn tr(de: &'static str) -> &'static str {
    if german() { de } else { TABLE.iter().find(|x| x.0 == de).map_or(de, |x| x.1) }
}

const TABLE: &[(&str, &str)] = &[
    ("Bilder", "Images"),
    ("Zuschneiden", "Crop"),
    ("Anpassen", "Adjust"),
    ("Verpixeln", "Pixelate"),
    ("Frei", "Free"),
    ("Original", "Original"),
    ("Breite", "Width"),
    ("Höhe", "Height"),
    ("Begradigen", "Straighten"),
    ("Beleuchtung", "Exposure"),
    ("Helligkeit", "Brightness"),
    ("Kontrast", "Contrast"),
    ("Lichter", "Highlights"),
    ("Tiefen", "Shadows"),
    ("Sättigung", "Saturation"),
    ("Temperatur", "Temperature"),
    ("Schärfe", "Sharpness"),
    ("Stärke", "Strength"),
    ("Alle entfernen", "Remove all"),
    ("Ziehe auf dem Bild einen Bereich auf.", "Drag on the image to mark an area."),
    ("Entf oder Rechtsklick entfernt ihn wieder.", "Delete or right-click removes it again."),
    ("Eigenes", "Custom"),
    ("Mausrad schneidet zu, mit Strg nur Ansicht", "Wheel crops, with Ctrl it only zooms the view"),
    ("Qualität", "Quality"),
    ("ca.", "approx."),
    ("vergrößert, evtl. unscharf", "enlarged, may look soft"),
    ("Eigenes Seitenverhältnis, z. B. 21:9", "Custom aspect ratio, e.g. 21:9"),
    ("Größe in Prozent des Ausschnitts", "Size in percent of the crop"),
    ("Pfeiltasten schieben pixelweise, mit Umschalt um 10", "Arrow keys move by 1 pixel, with Shift by 10"),
    ("Bildgröße", "Image size"),
    ("Zurücksetzen", "Reset"),
    ("Kopie speichern", "Save copy"),
    ("Ausschnitt kopieren", "Copy to clipboard"),
    ("In die Zwischenablage kopiert", "Copied to clipboard"),
    ("Kopieren fehlgeschlagen:", "Copying failed:"),
    ("Mit allen Änderungen in die Zwischenablage (Strg + C)", "With all changes to the clipboard (Ctrl + C)"),
    ("Ersetzen", "Replace"),
    ("Wirklich ersetzen?", "Really replace?"),
    ("Speichert …", "Saving …"),
    ("Gespeichert:", "Saved:"),
    ("Speichern fehlgeschlagen:", "Saving failed:"),
    ("Änderungen speichern?", "Save your changes?"),
    ("Verwerfen", "Discard"),
    ("Abbrechen", "Cancel"),
    ("bearbeitet", "edited"),
    ("Dieses Bild lässt sich nicht öffnen.", "This image cannot be opened."),
    ("WebP erlaubt höchstens 16383 Pixel je Seite.", "WebP allows at most 16383 pixels per side."),
    ("Das Bild ist für dieses Format zu groß.", "The image is too large for this format."),
    ("HDR-Bild: gespeichert wird eine normale Fassung.", "HDR image: it is saved as a standard version."),
    ("Flick Image konnte nicht starten:", "Flick Image could not start:"),
    // Hinweise unten im Feld
    ("Seitenverhältnis frei ziehen", "Drag to any aspect ratio"),
    ("Seitenverhältnis des Originals", "Aspect ratio of the original"),
    ("Festes Seitenverhältnis", "Fixed aspect ratio"),
    ("Hoch und quer tauschen (X)", "Swap portrait and landscape (X)"),
    ("Seitenverhältnis halten (L), beim Ziehen: Umschalt", "Keep aspect ratio (L), while dragging: Shift"),
    ("Seitenverhältnis halten oder Bild strecken", "Keep aspect ratio or stretch the image"),
    ("Ausschnitt in Pixeln, Eingabetaste übernimmt", "Crop size in pixels, Enter applies"),
    ("Von diesem Punkt aus wird verkleinert", "The crop is sized from this point"),
    ("Nach links drehen (Umschalt + R)", "Rotate left (Shift + R)"),
    ("Nach rechts drehen (R)", "Rotate right (R)"),
    ("Waagerecht spiegeln (H)", "Mirror horizontally (H)"),
    ("Senkrecht spiegeln (V)", "Mirror vertically (V)"),
    ("Doppelklick setzt zurück, Mausrad stellt fein ein", "Double-click resets, wheel fine-tunes"),
    ("Dateiformat", "File format"),
    ("Größe der gespeicherten Datei in Pixeln", "Size of the saved file in pixels"),
    ("Rückgängig (Strg + Z)", "Undo (Ctrl + Z)"),
    ("Wiederholen (Strg + Y)", "Redo (Ctrl + Y)"),
    ("Gedrückt halten zeigt das Original (Leertaste)", "Hold to see the original (Space)"),
    ("Alle Änderungen verwerfen", "Discard all changes"),
    ("Neue Datei neben dem Original (Strg + S)", "New file next to the original (Ctrl + S)"),
    ("Überschreibt das Original", "Overwrites the original"),
    ("Ersetzen geht nur im Format des Originals", "Replacing needs the original's format"),
];

#[cfg(test)]
mod tests {
    /// Jeder Text mit tr("...") braucht eine Uebersetzung.
    #[test]
    fn alles_uebersetzt() {
        for src in [include_str!("main.rs"), include_str!("panel.rs"), include_str!("shell.rs"), include_str!("save.rs")] {
            for t in src.split("tr(\"").skip(1) {
                let t = t.split('"').next().unwrap();
                assert!(super::TABLE.iter().any(|x| x.0 == t), "{t}");
            }
        }
    }
}
