import { Button, Checkbox, Dialog, DialogActions, DialogBody, DialogContent, DialogSurface, DialogTitle, SearchBox, Spinner } from "@fluentui/react-components";
import { CheckmarkCircle24Regular, Folder24Regular, LockClosed24Regular } from "@fluentui/react-icons";
import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useState } from "react";
import { api, errorMessage, formatBytes, GameStatus, GameWeapon } from "../api";
import { categoryName, itemTitle, useI18n } from "../i18n";
import { useApp } from "../state";
import { Card } from "./common";
import { VirtualList } from "./VirtualList";

export function useGameStatus(): [GameStatus | null, (s: GameStatus) => void] {
  const app = useApp();
  const [status, setStatus] = useState<GameStatus | null>(null);
  useEffect(() => {
    let active = true;
    api.gameStatus().then((s) => { if (active) setStatus(s); }).catch((e) => app.notify("error", errorMessage(e)));
    return () => { active = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [app.settings?.gtaDir]);
  return [status, setStatus];
}

/** Game folder and one-time unlocking of the game's own archives. */
export function GameSetup({ status, changed }: { status: GameStatus | null; changed: (s: GameStatus) => void }) {
  const app = useApp();
  const de = useI18n().lang === "de";
  const [busy, setBusy] = useState(false);
  if (!status) return <Spinner size="small" />;
  const chooseFolder = async () => {
    const gtaDir = await open({ directory: true });
    if (typeof gtaDir === "string" && app.settings) await app.setSettings({ ...app.settings, gtaDir });
  };
  const unlock = async (dll: string | null) => {
    const path = dll ?? await open({ filters: [{ name: "CodeWalker.Core.dll", extensions: ["dll"] }] });
    if (typeof path !== "string") return;
    setBusy(true);
    try {
      changed(await api.unlockGame(path));
      app.notify("success", de ? "Spielarchive freigeschaltet" : "Game archives unlocked");
    } catch (e) { app.notify("error", errorMessage(e)); } finally { setBusy(false); }
  };
  return <div className="legacy-settings">
    <Card icon={<Folder24Regular />} title={de ? "Spielordner (GTA V Legacy)" : "Game folder (GTA V Legacy)"}
      description={status.gtaDir ?? (de ? "Nicht gefunden. Wähle den Ordner, in dem GTA5.exe liegt." : "Not found. Choose the folder that contains GTA5.exe.")}>
      <div className="legacy-actions">
        <Button disabled={busy} onClick={() => void chooseFolder()}>{de ? "Auswählen" : "Browse"}</Button>
        {app.settings?.gtaDir && <Button disabled={busy} onClick={() => void app.setSettings({ ...app.settings!, gtaDir: null })}>{de ? "Automatisch erkennen" : "Detect"}</Button>}
      </div>
    </Card>
    <Card icon={status.unlocked ? <CheckmarkCircle24Regular /> : <LockClosed24Regular />} title={de ? "Spielarchive lesen" : "Read game archives"}
      description={status.unlocked
        ? (de ? "Freigeschaltet. Originalwaffen lassen sich ansehen, kopieren und im RPF-Explorer öffnen." : "Unlocked. Original weapons can be viewed, copied and opened in the RPF explorer.")
        : <>
          {de ? "Einmalig nötig: Die Schlüssel werden aus deiner GTA5.exe und der CodeWalker.Core.dll gelesen und bleiben auf diesem PC. Die DLL wird nur gelesen, nicht ausgeführt."
            : "Needed once: the keys are read from your GTA5.exe and CodeWalker.Core.dll and stay on this PC. The DLL is only read, never run."}
          {status.codewalker && <span className="legacy-status">{status.codewalker}</span>}
        </>}>
      {!status.unlocked && <div className="legacy-actions">
        {status.codewalker && <Button appearance="primary" disabled={busy || !status.gtaDir} onClick={() => void unlock(status.codewalker)}>{de ? "Freischalten" : "Unlock"}</Button>}
        <Button disabled={busy || !status.gtaDir} onClick={() => void unlock(null)}>{de ? "DLL wählen" : "Choose DLL"}</Button>
        {busy && <Spinner size="tiny" />}
      </div>}
    </Card>
  </div>;
}

/** Copies original weapons into the open project as a starting point for a skin. */
export function GameWeapons({ close }: { close: () => void }) {
  const app = useApp();
  const { t, lang } = useI18n();
  const de = lang === "de";
  const [status, setStatus] = useGameStatus();
  const [weapons, setWeapons] = useState<GameWeapon[]>();
  const [search, setSearch] = useState("");
  const [parts, setParts] = useState(true);
  const [chosen, choose] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!status?.unlocked) return;
    let active = true;
    api.gameWeapons().then((w) => { if (active) setWeapons(w); }).catch((e) => app.notify("error", errorMessage(e)));
    return () => { active = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [status?.unlocked]);
  const shown = useMemo(() => {
    const q = search.trim().toLowerCase();
    return (weapons ?? []).filter((w) => !q || w.weapon.includes(q) || categoryName(t, w.category).toLowerCase().includes(q));
  }, [weapons, search, t]);
  const models = (weapons ?? []).filter((w) => chosen.includes(w.weapon)).flatMap((w) => parts ? w.models : [w.weapon]);
  const copy = async () => {
    setBusy(true);
    try {
      await api.startGameCopy(models);
      app.navigate("weapons");
      close();
    } catch (e) { app.notify("error", errorMessage(e)); setBusy(false); }
  };
  return <Dialog open onOpenChange={(_, d) => !d.open && close()}>
    <DialogSurface>
      <DialogBody>
        <DialogTitle>{de ? "Originalwaffe aus GTA V holen" : "Get an original weapon from GTA V"}</DialogTitle>
        <DialogContent className="game-weapons">
          <p className="muted">{de ? "Modell und Texturen werden in dein Projekt kopiert. Das Spiel bleibt unverändert." : "Model and textures are copied into your project. The game stays unchanged."}</p>
          {!status?.unlocked ? <GameSetup status={status} changed={setStatus} /> : !weapons ? <Spinner label={de ? "Spielarchive werden gelesen …" : "Reading game archives…"} /> : <>
            <SearchBox autoFocus placeholder={de ? "z. B. carbinerifle oder Pistole" : "e.g. carbinerifle or pistol"} value={search} onChange={(_, d) => setSearch(d.value)} />
            <VirtualList count={shown.length} version={shown.length} get={(i) => shown[i]} rowHeight={36} render={(w) => w && <div className="game-weapon">
              <Checkbox checked={chosen.includes(w.weapon)} label={itemTitle({ name: w.weapon })}
                onChange={() => choose((all) => all.includes(w.weapon) ? all.filter((x) => x !== w.weapon) : [...all, w.weapon])} />
              <span className="muted truncate">{categoryName(t, w.category)} · {w.weapon} · {formatBytes(w.bytes)}</span>
            </div>} />
            <Checkbox checked={parts} onChange={(_, d) => setParts(d.checked === true)} label={de ? "Auch Magazine und Aufsätze" : "Include magazines and attachments"} />
          </>}
        </DialogContent>
        <DialogActions>
          <Button onClick={close}>{t("common.cancel")}</Button>
          <Button appearance="primary" disabled={busy || !models.length || models.length > 200} onClick={() => void copy()}>
            {de ? `In Projekt kopieren (${models.length})` : `Copy to project (${models.length})`}
          </Button>
        </DialogActions>
      </DialogBody>
    </DialogSurface>
  </Dialog>;
}
