# MCP-Server – STAR Weapon Manager

Status: **automatisiert getestet, nicht im Spiel.** Kein Ergebnis eines MCP-Werkzeugs bestätigt FiveM-Kompatibilität.

Der MCP-Server macht die Funktionen des Programms für KI-Assistenten nutzbar (Claude Code, Claude Desktop, Codex, Cursor, VS Code, Gemini CLI und jeder andere MCP-Client). Er verwendet **dieselbe Core-Engine** wie die Desktop-App (`weapon-core`). Es gibt keine zweite Implementierung der Logik. Sicherungen, Vorschauen, Rückgängig und Validierung sind dieselben wie in der Oberfläche.

- Protokoll: Model Context Protocol, Versionen `2025-06-18`, `2025-03-26`, `2024-11-05` (JSON-RPC 2.0).
- Transporte: **stdio** und **Streamable HTTP** (`POST /mcp`).
- Läuft vollständig lokal. Keine Cloud, keine kostenpflichtigen APIs, keine Telemetrie. Das Programm überträgt keine Projektdaten an Dritte. Was der Client mit gelesenen Daten macht (z. B. an sein Sprachmodell senden), entscheidet der Client.

## 1. Installation

Nach der Installation der App ist nichts weiter nötig. Der Server steckt in der Programmdatei:

| Aufruf | Zweck |
|---|---|
| `star-weapon-app.exe --mcp-stdio` | Headless-Server über stdio (ohne Fenster). So starten Clients den Server. |
| `star-weapon-app.exe --mcp-http [--port N]` | Headless-HTTP-Server ohne Fenster. |
| `star-mcp.exe [--http] [--port N]` | Eigenständige Variante (Workspace-Binary `crates/mcp-server`, für Entwicklung und Tests). |

Weitere Schalter: `--project <Ordner>` öffnet beim Start ein Projekt, `--data-dir <Ordner>` nutzt einen anderen Datenordner (z. B. für Tests).

In der App: **Integrationen**. Dort stehen Status, Adresse, Berechtigungen, freigegebene Ordner, verbundene Clients, Werkzeugliste, Protokoll und Verbindungstest sowie ein Einrichtungsassistent mit kopierfertigen Konfigurationen. Der Assistent setzt dabei den tatsächlichen Pfad der EXE ein.

## 2. Transporte

### stdio (empfohlen)
Der Client startet `star-weapon-app.exe --mcp-stdio` selbst (macOS: `/Applications/STAR Weapon Manager.app/Contents/MacOS/star-weapon-app --mcp-stdio`). Das funktioniert auch, wenn die App geschlossen ist. Jede Nachricht ist eine JSON-Zeile auf stdin/stdout. Protokolle gehen in `%LOCALAPPDATA%\…\logs\mcp.log`, nicht auf stdout. `tools/call` läuft in eigenen Threads, deshalb blockieren lange Aufrufe weder `ping` noch Abbruch.

### Streamable HTTP
In der App unter **Integrationen → HTTP-Endpunkt in der App** einschalten. Standardadresse: `http://127.0.0.1:47821/mcp`.

- `initialize` vergibt eine `Mcp-Session-Id`. Folgeanfragen ohne Sitzung erhalten 400, Anfragen mit unbekannter Sitzung 404.
- Notifications werden mit 202 beantwortet.
- Hat der Client `Accept: text/event-stream` gesetzt und ein `progressToken` gesendet, kommt die Antwort als SSE-Stream mit Fortschrittsmeldungen.
- `DELETE /mcp` beendet die Sitzung. `GET /mcp` liefert 405 (der Server sendet nichts unaufgefordert).
- `GET /health` ist eine einfache Lebendprüfung ohne Daten.
- Schutz vor DNS-Rebinding: Anfragen mit fremdem `Origin` werden mit 403 abgewiesen.
- Standardmäßig wird nur auf `127.0.0.1` gelauscht. Netzwerkzugriff (`0.0.0.0`) lässt sich nur mit Zugriffstoken einschalten (`Authorization: Bearer <Token>`, sonst 401). Die Verbindung ist **unverschlüsselt**: nur in vertrauenswürdigen Netzen verwenden.

Läuft der HTTP-Endpunkt in der App, aktualisiert sich die Oberfläche nach jeder ändernden Werkzeugausführung (Ereignis `mcp-activity`).

### App und Headless gleichzeitig
Beide Prozesse dürfen parallel laufen. Schreibende Vorgänge (Import, Analyse, Korrekturen, Skins, Merge, RPF, Rückgängig) nehmen eine Betriebssystem-Dateisperre pro Projekt bzw. Zielordner (`<Datenordner>\locks`). Ein zweiter Schreibvorgang wird mit einer klaren Meldung abgelehnt, statt gleichzeitig zu schreiben. Lesen ist immer möglich (SQLite im WAL-Modus).

### Live-Fenster
Beim ersten Werkzeugaufruf einer Sitzung öffnet STAR ein eigenes Fenster mit allen Schritten. Das gilt für stdio aus der Desktop-App und für den HTTP-Endpunkt, nicht für das eigenständige `star-mcp`. Wer es schließt, bekommt es in derselben Sitzung erst wieder, wenn der Assistent gestaltet. Abschalten: „KI-Assistenten → KI bei der Arbeit zusehen“.

`design_weapon` arbeitet in diesem Fenster und öffnet es deshalb immer. Der Assistent sendet die vollständige Liste der Elemente, der Nutzer sieht zu, wie sie auf das Modell kommen. Zurück kommen Bilder der benutzten Seiten und `stagedFile`. Das Pack bleibt unverändert, bis `preview_skin` und `apply_plan` mit Bestätigungscode gelaufen sind.

Das Fenster ist eine eigene Instanz (`--mcp-view`). Es liest das lokale Protokoll `audit.jsonl` und tauscht Aufträge über `<Datenordner>\mcp\live` aus. `node tests/ai-live.mjs` prüft den ganzen Weg mit einem echten stdio-Client.

## 3. Client-Konfiguration

`<EXE>` steht für den vollständigen Pfad, z. B. `C:\Program Files\STAR Weapon Manager\star-weapon-app.exe`. Die App zeigt unter **Integrationen → Einrichtung** dieselben Beispiele mit dem echten Pfad.

**Claude Code**
```powershell
claude mcp add --transport stdio --scope user star-weapon -- "<EXE>" --mcp-stdio
```
```powershell
claude mcp add --transport http --scope user star-weapon http://127.0.0.1:47821/mcp
```
Mit Token zusätzlich `--header "Authorization: Bearer <TOKEN>"` angeben.

**Claude Desktop**: `%APPDATA%\Claude\claude_desktop_config.json`, macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`
```json
{ "mcpServers": { "star-weapon": { "command": "<EXE>", "args": ["--mcp-stdio"] } } }
```

**Cursor**: `%USERPROFILE%\.cursor\mcp.json`
```json
{ "mcpServers": { "star-weapon": { "command": "<EXE>", "args": ["--mcp-stdio"] } } }
```
Für HTTP: `{ "mcpServers": { "star-weapon": { "url": "http://127.0.0.1:47821/mcp" } } }`

**VS Code**: `.vscode\mcp.json`
```json
{ "servers": { "star-weapon": { "type": "stdio", "command": "<EXE>", "args": ["--mcp-stdio"] } } }
```
Für HTTP: `"type": "http", "url": "http://127.0.0.1:47821/mcp"`

**Codex**: `%USERPROFILE%\.codex\config.toml`
```toml
[mcp_servers.star_weapon]
command = '<EXE>'
args = ["--mcp-stdio"]
startup_timeout_sec = 30
```
Für HTTP: `url = "http://127.0.0.1:47821/mcp"`. Den Token gibt man mit `bearer_token_env_var = "STAR_MCP_TOKEN"` an.

**Gemini CLI**: `%USERPROFILE%\.gemini\settings.json`
```json
{ "mcpServers": { "star-weapon": { "command": "<EXE>", "args": ["--mcp-stdio"], "timeout": 600000 } } }
```
Für HTTP: `"httpUrl": "http://127.0.0.1:47821/mcp"`

Die Konfigurationen folgen der Dokumentation der jeweiligen Clients und wurden mit diesem Programm noch nicht in den Clients selbst getestet.

## 4. Berechtigungen und Sicherheit

| Stufe | Erlaubt |
|---|---|
| **Nur Lesen** (Standard) | Alles ansehen; Vorschauen, Vergleichsbilder und Pläne erstellen. Keine Änderungen an Dateien oder Projekten. |
| **Bearbeiten** | Zusätzlich bestätigte Änderungen: Projekt anlegen/öffnen, Import, Analyse, Korrekturen, Skins, Merge, RPF-Änderungen, Texturen konvertieren, Rückgängig. |
| **Erweiterter Zugriff** | Zusätzlich destruktive Pläne, zum Beispiel Datenbank aus Sicherung wiederherstellen. |

Regeln:
- Die Stufe lässt sich **nur in der App** ändern. MCP-Werkzeuge können Berechtigungen, Token und Freigaben weder lesen noch ändern. `get_project_settings` gibt keine geheimen Werte aus.
- **Plan → Vorschau → Bestätigung → Ausführung → Validierung.** Jede Änderung braucht zuerst einen Plan (`preview_*`). Der Plan liefert `planId` und `confirmationToken`. Ausgeführt wird nur mit beiden Werten.
  - Der Token gilt für genau diesen Plan, nur einmal und höchstens 30 Minuten.
  - Vor der Ausführung wird neu geplant. Haben sich Dateien geändert, wird die Ausführung abgelehnt ("…hat sich seit der Vorschau geändert. Bitte Vorschau neu erstellen.").
- Jede Dateiänderung läuft über die Transaktionsschicht. Davor wird gesichert, danach automatisch validiert, und sie ist über `undo_operation` rückgängig machbar. Originaldateien werden vorher gesichert.
- Dateizugriff nur in freigegebenen Ordnern. Immer freigegeben sind:
  - der Projektordner,
  - das geöffnete Projekt und seine Quellordner,
  - zuletzt verwendete Projekte,
  - der interne Staging-Ordner,
  - die in der App freigegebenen Ordner.

  Pfade müssen absolut sein; `..` wird abgelehnt.
- Es gibt kein Werkzeug, das Shell-Befehle oder beliebige Programme ausführt.
- **Protokoll**: Jeder Aufruf (Werkzeug, Stufe, Argumente gekürzt, Ergebnis, Dauer, Client, Sitzung) wird in `<Datenordner>\mcp\audit.jsonl` geschrieben, auch abgelehnte und lesende Aufrufe. Rotation bei 5 MB. Argumente, deren Name "token" enthält, werden geschwärzt.
- Stabile IDs: `itemId`, `fileId`, `issueId`, `resourceId` sind Datenbank-IDs des Projekts. Sie bleiben über erneute Importe stabil, solange die Datei an derselben Stelle liegt.

## 5. Ergebnisse, Fortschritt, Abbruch, große Projekte

- Jedes Ergebnis enthält `structuredContent` (JSON) und dieselben Daten als Text. Bildwerkzeuge liefern zusätzlich PNG-Inhalte (`type: image`).
- Fehler in Werkzeugen kommen als `isError: true` mit einer deutschen Klartextmeldung. Das gilt auch für ungültige Argumente (mit Feldangabe, z. B. "limit: höchstens 200") und fehlende Berechtigung. Protokollfehler kommen als JSON-RPC-Fehler: `-32602` bei unbekanntem Werkzeug, `-32601` bei unbekannter Methode, `-32700` bei ungültigem JSON.
- Lange Vorgänge (Import, Analyse, Korrekturen, Merge, RPF, Konvertierung) laufen als Job:
  - `wait: true` (Standard) wartet bis `timeoutSeconds`, sendet dabei `notifications/progress` (wenn ein `progressToken` gesetzt ist) und liefert danach entweder das Ergebnis oder die `jobId`.
  - Mit `get_job_status`, `wait_for_job`, `cancel_job` lässt sich weiterarbeiten.
  - `notifications/cancelled` bricht den laufenden Aufruf und den zugehörigen Job ab.
- Listen sind immer gefiltert und seitenweise: `offset`/`limit`, höchstens 200 Einträge pro Aufruf, dazu `total`. Antworten über 200 KB werden gekürzt und als gekürzt gekennzeichnet. Auch bei Projekten mit über 100 000 Dateien werden nie ungefilterte Gesamtlisten ausgegeben.

## 6. Beispielabläufe

Alle Abläufe sind in `crates/mcp-server/tests/mcp.rs` automatisiert nachgestellt.

**Projekt prüfen und sicher korrigieren** (Stufe Bearbeiten)
1. `list_projects` → `open_project {path}`
2. `validate_project` (wartet auf den Job) → `get_errors {severity: 1, limit: 50}`
3. `preview_fixes {level: "safe"}` → dem Nutzer `summary` zeigen
4. `compare_fix_preview {fileId, textureIndex}` → Vorher/Nachher-PNG
5. Nach Zustimmung: `fix_errors {planId, confirmationToken}` → Ergebnis enthält die neue Validierung
6. Falls nötig: `get_change_history` → `preview_undo` → `undo_operation`

**Skin gestalten**
`search_weapons` → `design_weapon {itemId, elements}` (der Nutzer sieht zu) → `preview_skin` → `apply_plan {planId, confirmationToken}`

**Skins zusammenführen**
`preview_merge` mit Quellen, Auswahl bei Konflikten und Ziel → `apply_plan`

**RPF ändern**
`list_rpf` oder `search_rpf` → `preview_rpf_change` → `apply_plan`

## 7. Werkzeuge

Die vollständige Liste mit JSON-Schemas liefert `tools/list`, die App zeigt sie unter **KI-Assistenten**. `get_capabilities` sagt, was mit der eingestellten Stufe nutzbar ist.

## 8. Fehlersuche

| Symptom | Ursache / Lösung |
|---|---|
| Client meldet "server disconnected" bei stdio | Pfad zur EXE prüfen (Anführungszeichen bei Leerzeichen). `logs\mcp.log` im Datenordner ansehen. In der App: **Integrationen → stdio testen**. |
| `Port 47821 kann nicht geöffnet werden` | Port ist belegt (z. B. eine zweite Instanz). Anderen Port wählen. |
| HTTP 401 | Token fehlt oder ist falsch (`Authorization: Bearer …`). |
| HTTP 403 | Der Client sendet einen fremden `Origin` (Browser). Nur lokale Origins sind erlaubt. |
| HTTP 400/404 "Sitzung" | Client hat `Mcp-Session-Id` nicht mitgesendet oder die Sitzung wurde in der App getrennt; neu verbinden. |
| "wird gerade von einer anderen Instanz bearbeitet" | App und Headless-Server schreiben gleichzeitig ins selbe Projekt. Warten, bis der andere Vorgang fertig ist. |
| "…seit der Vorschau geändert" | Dateien haben sich seit der Vorschau geändert. Neue Vorschau erstellen. |
| "liegt außerhalb der freigegebenen Ordner" | Ordner in der App unter **Integrationen → Freigegebene Ordner** freigeben. |
| Werkzeug "benötigt Bearbeiten" | Stufe in der App erhöhen. Absichtlich nicht per MCP möglich. |

Diagnosewerkzeuge: `diagnose_connection`, `get_logs {contains: "ERROR"}`, in der App die Reiter **Protokoll** und **Verbindungstest**.

## 9. Grenzen

- Nicht im Spiel getestet. Kein Ergebnis eines MCP-Werkzeugs bestätigt Kompatibilität mit FiveM oder GTA V.
- Keine MCP-Resources oder Prompts: `resources/list` und `prompts/list` liefern leere Listen. Alles läuft über Werkzeuge.
- Keine serverseitigen Benachrichtigungen ohne Anfrage (`GET /mcp` → 405) und keine Sitzungswiederaufnahme nach Neustart.
- HTTP ohne TLS. Netzwerkzugriff nur in vertrauenswürdigen Netzen.
- Keine OAuth-Autorisierung, nur ein statischer Bearer-Token.
- Modellbilder kommen als PNG in MCP-`image`-Inhalten. Wähle mit `fileId` eine YDR-Datei oder verwende mit `itemId` das Modell der Waffe. Ohne `variantFileId` wird die erste zugehörige YTD verwendet. `view` akzeptiert `front`, `back`, `left`, `right`, `top`, `iso` oder Gradangaben wie `30:15`. Rendering-Warnungen und die tatsächliche LOD stehen in `structuredContent`. Die [Rendering-Grenzen](LIMITATIONS.md#grenzen) gelten auch für MCP.
