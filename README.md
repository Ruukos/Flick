# Flick

Minimaler, schneller Foto- und Video-Viewer für Windows 10/11 (x64). Eine einzelne Datei, `flick.exe`, ohne Installation und ohne Abhängigkeiten.

## Bedienung

| Eingabe | Wirkung |
|--|--|
| Mausrad | nächste / vorherige Datei im Ordner |
| Mittelklick | schließen |
| Strg + Mausrad | an der Mausposition zoomen |
| Umschalt + Mausrad | Lautstärke |
| Linksklick auf ein Video | Pause / weiter |
| Doppelklick auf ein Foto | 100 % / einpassen |
| Ziehen mit links | gezoomtes Bild verschieben |
| Maus an den unteren Rand | Zeitleiste, Klick oder Ziehen springt |

Tastatur: Pfeil links/rechts blättert, Pos1/Ende springt, Pfeil hoch/runter Lautstärke, Leertaste Pause, `M` Ton aus, `R` Wiederholung, `Esc` schließt.

Videos laufen standardmäßig in Schleife. Lautstärke, Stummschaltung und Wiederholung werden gemerkt.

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
