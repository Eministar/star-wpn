# Was geprüft ist und was nicht

## Mit echten Dateien geprüft

- GTA V Legacy: 316 Waffenmodelle gelesen und gerendert.
- FiveM-Resource und `mods`-RPF geschrieben, wieder eingelesen und Inhalt verglichen. Im Spielordner wurde dabei nichts verändert.
- Der Ablauf in `app/tests/weapon-flow.mjs`: Waffe holen, gestalten, speichern, zusammenführen, RPF öffnen, Textur bearbeiten.

## Nicht geprüft

- **Im Spiel.** Weder eine erzeugte Resource noch eine erzeugte RPF wurde bisher in FiveM oder GTA V geladen.
- GTA V Enhanced (Gen9). Unterstützt wird nur Legacy.
- macOS. Der Code dafür ist übernommen, aber für dieses Programm nicht gebaut.

## Grenzen

- **Mods-RPF in FiveM:** Server mit aktivem Pure-Modus lassen veränderte Spieldateien nicht zu. Dort hilft nur eine Resource auf dem Server.
- **Mods-Ordner in GTA V:** Das Spiel braucht dafür einen Loader wie `OpenRPF.asi`.
- **Schlüsseldaten:** Zum Lesen der Originalarchive wird einmalig die `CodeWalker.Core.dll` gebraucht.
- **Magazine und Aufsätze** erscheinen als eigene Modelle. Sie werden nicht an die Waffe montiert.
- **Tint:** Viele Waffen speichern im Alphakanal der Textur die Spalte einer Farbpalette (`…_Dpal`). Setzt du ein eigenes Bild ein oder gestaltest auf dem Modell, rechnet STAR die Originalfarbe ein und macht die Palette weiß. Der Skin erscheint dann in seinen eigenen Farben, gekaufte Lackierungen wirken nicht mehr.
- **Modelle** werden angezeigt und kopiert, aber nicht bearbeitet.
- **Beleuchtung und Shader** der Vorschau sind angenähert.
- Verschlüsselte Dateien (Asset Escrow) werden gemeldet und nicht entschlüsselt.
