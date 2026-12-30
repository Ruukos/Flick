# Flick

Minimaler, schneller Foto- und Video-Viewer für Windows 10/11 (x64). Eine einzelne Datei, `flick.exe`, ohne Installation und ohne Abhängigkeiten.

## Bedienung

| Eingabe | Wirkung |
|--|--|
| Mausrad | nächste / vorherige Datei, die Galerie blendet sich dabei ein |
| Mittelklick (außerhalb der Galerie) | schließen |
| Rechtsklick | Menü: Sortierung, Galerie, Hintergrund, Wiederholung, Vollbild |
| Klick auf ein Galeriebild | springt dorthin |
| Galerie mit links ziehen | blättert mit Schwung, je schneller der Wisch und je größer der Ordner, desto weiter |
| Mittelklick auf die Galerie | schnelles Scrollen: Maus nach links/rechts bestimmt Tempo und Richtung, nächster Klick hält an |
| Klick auf das Bild | versteckt die Galerie |
| Ziehen am Bild | Fenster verschieben, gezoomt den Ausschnitt |
| Ziehen am Fensterrand | Größe ändern |
| Strg + Mausrad | an der Mausposition zoomen |
| Umschalt + Mausrad | Lautstärke |
| Umschalt + Mittelklick | Ton aus / an |
| Lautstärkeregler unten rechts (Video) | ziehen, klicken oder Mausrad darüber; Klick auf den Lautsprecher schaltet stumm |
| Maus in die Ecke oben rechts | blendet Minimieren, Maximieren und Schließen ein |
| Klick / Doppelklick auf ein Video | Pause / Vollbild |
| Doppelklick auf ein Foto | 100 % / einpassen |
| Maus an den unteren Rand | Galerie, bei Videos auch Zeitleiste und Lautstärkeregler |

Tastatur: Pfeil links/rechts oder `A`/`D` blättert, Pos1/Ende springt, Pfeil hoch/runter Lautstärke, Leertaste Pause, `M` Ton aus, `R` Wiederholung, `F11` oder Eingabe Vollbild, `Esc` verlässt das Vollbild und schließt.

Tasten, Maustasten und Mausrad-Kombinationen lassen sich ändern: Rechtsklick, dann „Tastenbelegung …“. Ein Klick auf ein Feld wartet auf die neue Eingabe, ein Rechtsklick leert es. Jede Eingabe gibt es nur einmal.

Alle Einstellungen sowie Lage und Größe des Fensters werden gemerkt.

Beim Öffnen und Schließen blendet das Fenster kurz ein und aus. Sind Animationseffekte in Windows abgeschaltet, entfällt das.

## Sprache

Flick folgt der Anzeigesprache von Windows: Deutsch auf deutschen Systemen, sonst Englisch.

## Sortierung

Standard ist das Aufnahmedatum, neueste zuerst. Es kommt aus den Dateien selbst (EXIF, MP4/MOV); fehlt es, zählt das Änderungsdatum. Zur Wahl stehen außerdem Änderungsdatum, Name, Größe, Typ und „Wie im Explorer“, jeweils auf- oder absteigend.

## Hintergrund

Acryl, Transparent oder Schwarz. „Acryl (Windows-Komposition)“ ist eine zweite Umsetzung über die offizielle Windows-Schnittstelle. Windows schaltet Acryl ab, wenn die Transparenzeffekte ausgeschaltet sind oder der Energiesparmodus läuft.

## Einrichten

`flick.exe` an einen festen Ort legen, dann `Als Standard einrichten.cmd` starten und Flick in den Windows-Einstellungen auswählen. `Abmelden.cmd` entfernt alle Einträge wieder. Ohne Einrichtung: Datei auf `flick.exe` ziehen oder `flick.exe` starten und eine Datei wählen.

## Formate

Flick benutzt die Decoder von Windows. JPEG, PNG, GIF (animiert), BMP, TIFF, ICO, H.264, WMV usw. gehen immer. HEIC, HEVC, AV1, WebP, AVIF, JPEG XL und Kamera-RAW brauchen die jeweilige Erweiterung aus dem Microsoft Store, viele sind vorinstalliert. Animiertes WebP zeigt nur das erste Bild.

## Warum es schnell ist

- Dekodiert wird parallel zum Start von Fenster und GPU.
- JPEGs werden schon beim Entpacken auf Bildschirmgröße verkleinert; volle Auflösung erst beim Zoomen.
- Die nächsten bis zu 8 Dateien in Scrollrichtung liegen fertig auf der GPU, von Videos das erste Bild.
- Videos laufen über den Hardware-Decoder und Direct3D 11. Gezeichnet wird nur, wenn sich etwas ändert.

## Bauen

    rustup target add x86_64-pc-windows-gnu
    cargo build --release --target x86_64-pc-windows-gnu

Unter Windows genügt `cargo build --release`. Zeitmessung: Umgebungsvariable `FLICK_LOG` auf einen Dateipfad setzen.
