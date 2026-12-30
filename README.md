# STAR Weapon Manager

Waffenskins für FiveM und GTA V ansehen, gestalten, zusammenführen und als Resource oder RPF speichern. OpenIV wird dafür nicht gebraucht. Alles läuft lokal: kein Konto, keine Cloud, keine Telemetrie.

Die Technik stammt aus dem STAR Clothing Manager: Kernlogik in Rust (`crates/`), Oberfläche mit Tauri 2, React und Fluent UI v9.

## Was das Programm kann

| Bereich | Funktion |
|---|---|
| **Neuer Skin** | Originalwaffe samt Magazinen und Aufsätzen aus der eigenen GTA-V-Installation ins Projekt kopieren |
| **Waffen** | Galerie und 3D-Vorschau, Logo, Text und Farbe direkt auf dem Modell. Normale Textur und Nahansicht (`+hi`) werden zusammen geändert |
| **Zusammenführen** | Mehrere Skins (ZIP, RAR, 7z, Ordner, RPF, einzelne Dateien) zu einer FiveM-Resource, einer neuen RPF oder einer bestehenden RPF machen. Bei Konflikten wählst du den Skin |
| **RPF-Explorer** | Archive öffnen, erstellen, Dateien hinzufügen, ersetzen, umbenennen, löschen, entpacken, Texturen direkt bearbeiten, rückgängig machen |
| **Showroom** | Waffen mit Logo auf einer 3D-Bühne, Produktbilder mit Vorlagen |
| **KI-Assistenten** | MCP-Server für Claude, Codex, Cursor und andere: [docs/MCP.md](docs/MCP.md) |

Originalarchive von GTA V werden nie verändert. Änderungen daran landen als Kopie im `mods`-Ordner.

## GTA V freischalten

Das Programm findet eine Steam-, Epic- oder Rockstar-Installation von selbst. Um die verschlüsselten Archive zu lesen, braucht es einmalig Schlüsseldaten aus der `CodeWalker.Core.dll` ([CodeWalker](https://github.com/dexyfex/CodeWalker)). Sie wird nur als Datei gelesen, nie ausgeführt. Ohne diesen Schritt gehen eigene und offene RPFs trotzdem.

## Weitere Dokumente

- [Aufbau](docs/ARCHITECTURE.md)
- [Was geprüft ist und was nicht](docs/LIMITATIONS.md)
- [Ganze Resources verwalten](docs/RESOURCE_MANAGEMENT.md), [Serverordner abgleichen](docs/SAFE_SYNC.md)
- [macOS](docs/MACOS.md), [Updates](docs/UPDATES.md), [Lizenzen](docs/LICENSES.md)

## Entwickeln

Voraussetzungen: Rust (stable, unter Windows MSVC) und Node.js ab Version 20.

```powershell
cd app
npm install
npx tauri dev
```

Tests und Installer:

```powershell
cargo test --workspace
```
```powershell
cd app; npx tauri build
```

Der Ablauftest mit echten Spieldateien steht in [app/tests/weapon-flow.mjs](app/tests/weapon-flow.mjs).
