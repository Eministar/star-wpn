import { Badge, Button, Checkbox, Field, Input, MessageBar, MessageBarBody, ProgressBar, Radio, RadioGroup, SearchBox, Select, Spinner } from "@fluentui/react-components";
import { ArrowUndo20Regular, Dismiss20Regular, Document20Regular, Folder20Regular, FolderOpen20Regular, Merge20Regular } from "@fluentui/react-icons";
import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, errorMessage, finishedJob, formatBytes, MergeFile, MergeOutput, MergePlan, MergeRequest, MergeResult, MergeScan, save } from "../api";
import { useGameStatus } from "../components/Game";
import { PageTitle } from "../components/common";
import { VirtualList } from "../components/VirtualList";
import { useI18n } from "../i18n";
import { useApp } from "../state";

const TYPES = ["zip", "rar", "7z", "rpf", "ytd", "ydr", "yft", "ydd", "ycd", "ytyp", "meta"];
const RESOURCE = /^[A-Za-z0-9_-]{1,64}$/;
const fileName = (path: string) => path.split(/[\\/]/).pop() || path;

/** Merges skins from archives, folders and files into one resource or RPF. */
export function BuilderPage() {
  const app = useApp();
  const { t, lang } = useI18n();
  const de = lang === "de";
  const [game] = useGameStatus();
  const [sources, setSources] = useState<string[]>([]);
  const [scan, setScan] = useState<MergeScan>();
  const [scanJob, setScanJob] = useState<number | null>(null);
  const [picks, setPicks] = useState<Record<string, number>>({});
  const [skip, setSkip] = useState<string[]>([]);
  const [fillHi, setFillHi] = useState(true);
  const [search, setSearch] = useState("");
  const [kind, setKind] = useState<MergeOutput["kind"]>("resource");
  const [name, setName] = useState("weapon_skins");
  const [folder, setFolder] = useState("");
  const [rpf, setRpf] = useState("");
  const [plan, setPlan] = useState<{ request: MergeRequest; plan?: MergePlan; error?: string }>();
  const [writing, setWriting] = useState<number | null>(null);
  const [result, setResult] = useState<MergeResult>();
  const report = (e: unknown) => app.notify("error", errorMessage(e));

  // Files dropped on the window or handed over by another page.
  const added = app.pageParams.add as string[] | undefined;
  useEffect(() => { if (added) add(added); }, [added]);
  function add(paths: string[]) {
    setSources((all) => [...all, ...paths.filter((p) => !all.includes(p))]);
  }

  const latest = useRef(0);
  useEffect(() => {
    const run = ++latest.current;
    setResult(undefined);
    setPlan(undefined);
    setScan(undefined);
    if (!sources.length) return;
    let job: number | undefined;
    void (async () => {
      try {
        job = await api.startMergeScan(sources);
        if (run !== latest.current) return void api.cancelJob(job);
        setScanJob(job);
        const done = await finishedJob(job);
        if (run !== latest.current || done.status !== "completed") return;
        const next = done.result as MergeScan;
        const key = new Map(next.files.map((f) => [f.key, f]));
        // Choices refer to a source by its position, so they only survive while that source still offers the file.
        setPicks((old) => Object.fromEntries(Object.entries(old).filter(([k, s]) => key.get(k)?.candidates.some((c) => c.source === s))));
        setSkip((old) => old.filter((k) => key.has(k)));
        setScan(next);
      } catch (e) { if (run === latest.current) report(e); } finally { if (run === latest.current) setScanJob(null); }
    })();
    return () => { if (latest.current === run) latest.current++; if (job !== undefined) void api.cancelJob(job).catch(() => {}); };
  }, [sources]);

  const output = useMemo((): MergeOutput | undefined => {
    if (kind === "resource") return folder && RESOURCE.test(name) ? { kind, folder, name } : undefined;
    if (kind === "game") return game?.unlocked ? { kind } : undefined;
    return rpf ? { kind, path: rpf } : undefined;
  }, [kind, folder, name, rpf, game?.unlocked]);
  const request = useMemo((): MergeRequest | undefined => scan && output && scan.files.length > skip.length
    ? { scanId: scan.id, picks, skip, fillHi, output } : undefined, [scan, output, picks, skip, fillHi]);
  useEffect(() => {
    if (!request || writing !== null) return;
    let active = true;
    const timer = setTimeout(() => api.planMerge(request).then(
      (p) => { if (active) setPlan({ request, plan: p }); },
      (e) => { if (active) setPlan({ request, error: errorMessage(e) }); }), 300);
    return () => { active = false; clearTimeout(timer); };
  }, [request, writing]);
  // A plan is only shown for exactly the choices it was made for.
  const current = plan && plan.request === request ? plan : undefined;

  const write = async () => {
    if (!request) return;
    try {
      const id = await api.startMerge(request);
      setWriting(id);
      const done = await finishedJob(id);
      if (done.status === "completed") setResult(done.result as MergeResult);
    } catch (e) { report(e); } finally { setWriting(null); }
  };
  const undo = async () => {
    if (!result?.undo) return;
    try {
      const u = result.undo;
      const done = await finishedJob(await ("change" in u ? api.startUndoChange(u.change) : api.startRpfUndo(u.rpf)));
      if (done.status !== "completed") return;
      setResult(undefined);
      setPlan(undefined);
      setSkip((s) => [...s]); // plan again, the target has changed
    } catch (e) { report(e); }
  };

  const pickFiles = async () => {
    const paths = await open({ multiple: true, filters: [{ name: "GTA", extensions: TYPES }] });
    if (Array.isArray(paths)) add(paths);
  };
  const pickFolders = async () => {
    const paths = await open({ directory: true, multiple: true });
    if (Array.isArray(paths)) add(paths);
  };
  const pickRpf = async () => {
    const mods = kind === "fivemMod" ? game?.fivemModsDir : null;
    const path = await save({ defaultPath: (mods ? mods + "\\" : "") + "weapon_skins.rpf", filters: [{ name: "RPF", extensions: ["rpf"] }] });
    if (path) setRpf(/\.rpf$/i.test(path) ? path : path + ".rpf");
  };

  const shown = useMemo(() => {
    const q = search.trim().toLowerCase();
    return (scan?.files ?? []).filter((f) => !q || f.key.includes(q)).sort((a, b) => Number(b.conflict) - Number(a.conflict));
  }, [scan, search]);
  const conflicts = scan?.files.filter((f) => f.conflict) ?? [];
  const progress = app.jobs.find((j) => j.id === (writing ?? scanJob));
  const count = (action: string) => current?.plan?.entries.filter((e) => e.action === action).length ?? 0;
  const row = (f?: MergeFile) => f && <div className="merge-row">
    <Checkbox checked={!skip.includes(f.key)} aria-label={f.key} disabled={writing !== null}
      onChange={(_, d) => setSkip((all) => d.checked ? all.filter((k) => k !== f.key) : [...all, f.key])} />
    <span className="truncate" title={f.key}>{f.key}</span>
    {f.conflict && <Badge color="warning" appearance="tint">{de ? "Doppelt" : "Conflict"}</Badge>}
    {f.candidates.length > 1 ? <Select size="small" aria-label={(de ? "Quelle für " : "Source for ") + f.key} disabled={writing !== null}
      value={picks[f.key] ?? f.candidates.at(-1)!.source} onChange={(_, d) => setPicks({ ...picks, [f.key]: Number(d.value) })}>
      {f.candidates.map((c) => <option key={c.source} value={c.source}>{scan!.sources[c.source].name} · {formatBytes(c.size)}</option>)}
    </Select> : <span className="muted truncate">{scan!.sources[f.candidates[0].source].name} · {formatBytes(f.candidates[0].size)}</span>}
  </div>;

  return <div className="page">
    <PageTitle hint={de ? "Mehrere Skins zu einer FiveM-Resource oder RPF zusammenführen. Die Quellen bleiben unverändert." : "Merge several skins into one FiveM resource or RPF. The sources stay unchanged."}>
      {t("nav.builder")}
    </PageTitle>

    <div className="section-title">{de ? "1. Skins hinzufügen" : "1. Add skins"}</div>
    <div className="card stack">
      <div className="toolbar" style={{ margin: 0 }}>
        <Button appearance={sources.length ? "secondary" : "primary"} icon={<Document20Regular />} disabled={writing !== null} onClick={() => void pickFiles().catch(report)}>{de ? "Dateien wählen" : "Choose files"}</Button>
        <Button icon={<Folder20Regular />} disabled={writing !== null} onClick={() => void pickFolders().catch(report)}>{de ? "Ordner wählen" : "Choose folders"}</Button>
        <span className="muted">{de ? "ZIP, RAR, 7z, RPF, Ordner oder einzelne Dateien. Hineinziehen geht auch." : "ZIP, RAR, 7z, RPF, folders or single files. You can also drop them here."}</span>
      </div>
      {sources.map((path) => <div className="merge-source" key={path}>
        <span className="truncate" title={path}><strong>{fileName(path)}</strong> <span className="muted">{path}</span></span>
        <Button size="small" appearance="subtle" icon={<Dismiss20Regular />} disabled={writing !== null} aria-label={t("common.remove") + " " + fileName(path)}
          onClick={() => setSources(sources.filter((p) => p !== path))} />
      </div>)}
      {scanJob !== null && <Spinner size="tiny" labelPosition="after" label={de ? "Dateien werden gelesen und verglichen …" : "Reading and comparing files…"} />}
      {scan?.warnings.map((w) => <span className="muted" key={w}>{w}</span>)}
    </div>

    {scan && <>
      <div className="section-title">{de ? `2. Auswahl prüfen: ${scan.files.length - skip.length} von ${scan.files.length} Dateien` : `2. Check the selection: ${scan.files.length - skip.length} of ${scan.files.length} files`}</div>
      {conflicts.length > 0 && <MessageBar intent="warning" layout="multiline"><MessageBarBody>
        {de ? `${conflicts.length} Dateien gibt es mehrfach mit unterschiedlichem Inhalt. Vorgewählt ist jeweils die zuletzt hinzugefügte Quelle.` : `${conflicts.length} files exist more than once with different content. The source added last is preselected.`}
        <div className="toolbar" style={{ margin: "8px 0 0" }}>
          {scan.sources.map((s, i) => conflicts.some((f) => f.candidates.some((c) => c.source === i)) && <Button key={i} size="small" disabled={writing !== null}
            onClick={() => setPicks({ ...picks, ...Object.fromEntries(conflicts.filter((f) => f.candidates.some((c) => c.source === i)).map((f) => [f.key, i])) })}>
            {de ? `Alles aus ${s.name}` : `All from ${s.name}`}
          </Button>)}
        </div>
      </MessageBarBody></MessageBar>}
      <div className="card stack">
        <SearchBox size="small" value={search} onChange={(_, d) => setSearch(d.value)} placeholder={de ? "Datei suchen" : "Find a file"} />
        <div className="merge-files" style={{ height: Math.min(360, Math.max(1, shown.length) * 34) }}>
          <VirtualList count={shown.length} version={shown.length} get={(i) => shown[i]} rowHeight={34} render={row} />
        </div>
        <Checkbox checked={fillHi} disabled={writing !== null} onChange={(_, d) => setFillHi(d.checked === true)}
          label={de ? "Fehlende Nahansicht ergänzen, damit der Skin auch aus der Nähe stimmt" : "Add missing close-up textures, so the skin is also right up close"} />
      </div>

      <div className="section-title">{de ? "3. Ziel" : "3. Target"}</div>
      <div className="card stack">
        <RadioGroup value={kind} disabled={writing !== null} onChange={(_, d) => { setKind(d.value as MergeOutput["kind"]); setRpf(""); }}>
          <Radio value="resource" label={de ? "FiveM-Resource für den Server" : "FiveM resource for the server"} />
          <Radio value="fivemMod" label={de ? "RPF für den eigenen FiveM-mods-Ordner" : "RPF for your own FiveM mods folder"} />
          <Radio value="rpf" label={de ? "Einzelne RPF-Datei" : "Single RPF file"} />
          <Radio value="game" label={de ? "Direkt in GTA V (Kopie im mods-Ordner)" : "Straight into GTA V (copy in the mods folder)"} />
        </RadioGroup>
        {kind === "resource" && <div className="merge-target">
          <Field label={de ? "Name der Resource" : "Resource name"} validationMessage={RESOURCE.test(name) ? undefined : de ? "Nur Buchstaben, Zahlen, - und _" : "Only letters, digits, - and _"}>
            <Input value={name} disabled={writing !== null} onChange={(_, d) => setName(d.value)} />
          </Field>
          <Field label={de ? "Speichern in" : "Save in"}><div className="merge-path">
            <Input readOnly value={folder} placeholder={de ? "z. B. resources deines Servers" : "e.g. your server's resources folder"} />
            <Button disabled={writing !== null} onClick={async () => { const dir = await open({ directory: true }); if (typeof dir === "string") setFolder(dir); }}>{t("projects.choose")}</Button>
          </div></Field>
        </div>}
        {(kind === "fivemMod" || kind === "rpf") && <Field label={de ? "RPF-Datei" : "RPF file"}
          hint={kind === "fivemMod" ? (de ? "Nur für dich sichtbar und nur auf Servern, die eigene Mods erlauben (sv_pureLevel 0)." : "Only visible to you, and only on servers that allow own mods (sv_pureLevel 0).") : undefined}>
          <div className="merge-path"><Input readOnly value={rpf} /><Button disabled={writing !== null} onClick={() => void pickRpf().catch(report)}>{t("projects.choose")}</Button></div>
        </Field>}
        {kind === "game" && (game?.unlocked
          ? !game.modsLoader && <span role="alert">{de ? "Im Spielordner fehlt OpenRPF.asi oder OpenIV.asi. Ohne einen solchen Lader beachtet GTA V den mods-Ordner nicht." : "OpenRPF.asi or OpenIV.asi is missing in the game folder. Without such a loader GTA V ignores the mods folder."}</span>
          : <div className="merge-path"><span>{de ? "Dafür müssen die Spielarchive einmal freigeschaltet werden." : "The game archives must be unlocked once for this."}</span><Button onClick={() => app.navigate("settings")}>{t("nav.settings")}</Button></div>)}
      </div>

      {request && <>
        <div className="section-title">{de ? "4. Erstellen" : "4. Create"}</div>
        <div className="card stack" aria-live="polite">
          {result ? <>
            <strong>{de ? "Fertig" : "Done"}: {t("jobs.mergeResult", { files: result.written, unchanged: result.unchanged, target: result.target })}</strong>
            <div className="toolbar" style={{ margin: 0 }}>
              <Button icon={<FolderOpen20Regular />} onClick={() => void api.openFolder(/\.rpf$/i.test(result.target) ? result.target.replace(/[\\/][^\\/]*$/, "") : result.target).catch(report)}>{t("common.open")}</Button>
              {/\.rpf$/i.test(result.target) && <Button onClick={() => app.navigate("rpf", { archive: result.target })}>{t("nav.rpf")}</Button>}
              {result.undo && <Button icon={<ArrowUndo20Regular />} onClick={() => void undo()}>{t("fix.undo")}</Button>}
            </div>
          </> : current?.error ? <span role="alert">{current.error}</span> : !current?.plan && writing === null ? <Spinner size="tiny" /> : <>
            {current?.plan && <>
              <span className="truncate" title={current.plan.target}>{current.plan.target}</span>
              <span className="muted">{de
                ? `${count("new")} neu, ${count("replace")} ersetzt, ${count("same")} unverändert · ${formatBytes(current.plan.bytes)}`
                : `${count("new")} new, ${count("replace")} replaced, ${count("same")} unchanged · ${formatBytes(current.plan.bytes)}`}</span>
              {current.plan.warnings.map((w) => <span key={w} className="muted">⚠ {w}</span>)}
            </>}
            <Button appearance="primary" style={{ alignSelf: "flex-start" }} icon={<Merge20Regular />} disabled={writing !== null || !current?.plan} onClick={() => void write()}>
              {writing !== null ? (de ? "Wird geschrieben …" : "Writing…") : de ? "Zusammenführen" : "Merge"}
            </Button>
          </>}
          {writing !== null && <ProgressBar value={progress?.done} max={progress?.total || undefined} />}
        </div>
      </>}
    </>}
  </div>;
}
