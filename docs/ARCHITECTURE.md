# Aufbau

```
STAR_WPN/
├─ crates/
│  ├─ gta-formats/     Dateinamen, RSC7, YTD, Manifest (kein Datei-, DB- oder UI-Zugriff)
│  ├─ texture-tools/   Bildimport, Kompression, Mipmaps, DDS/PNG
│  ├─ weapon-core/     Engine: Projekte, Import, Prüfung, Vorschau, RPF, Merge, Texture Studio
│  └─ mcp-server/      MCP-Protokoll, Werkzeuge, Berechtigungen, Pläne
└─ app/
   ├─ src-tauri/       Tauri-Commands, die die Engine aufrufen
   └─ src/             React-Oberfläche
```

Abhängigkeiten laufen nur in eine Richtung: `app` und `mcp-server` → `weapon-core` → `texture-tools` → `gta-formats`. App und MCP-Server nutzen dieselbe Engine, es gibt keine zweite Logik.

## Grundsätze

- **Projekte** sind Ordner mit eigener SQLite-Datenbank. Importierte Dateien werden referenziert, nicht kopiert. Nur Originalwaffen aus GTA V werden ins Projekt kopiert.
- **Schreiben** läuft über Vorschau, Sicherung, Schreiben, Zurücklesen. Jede Änderung ist rückgängig machbar.
- **RPF:** Originalarchive des Spiels sind schreibgeschützt behandelt. Änderungen gehen in eine Kopie unter `mods`.
- **Jobs** laufen im Hintergrund, melden Fortschritt und lassen sich abbrechen.
- **Zwei Texturstufen:** `x.ytd` und `x+hi.ytd` werden gemeinsam geändert, sonst wechselt der Skin im Spiel mit der Entfernung.
