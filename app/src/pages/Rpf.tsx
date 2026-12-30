import { Breadcrumb, BreadcrumbButton, BreadcrumbItem, Button, Checkbox, Dialog, DialogActions, DialogBody, DialogContent, DialogSurface, DialogTitle, Field, Input, Menu, MenuItem, MenuList, MenuPopover, MenuTrigger, MessageBar, MessageBarBody, SearchBox, Spinner } from "@fluentui/react-components";
import { Add20Regular, Archive20Regular, ArrowDownload20Regular, ArrowSwap20Regular, ArrowUndo20Regular, Delete20Regular, Dismiss20Regular, Document20Regular, Folder20Regular, FolderAdd20Regular, FolderOpen20Regular, History20Regular, Image20Regular, Rename20Regular } from "@fluentui/react-icons";
import { ask, open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { api, errorMessage, finishedJob, formatBytes, RpfAction, RpfEntry, RpfFolder, RpfHistoryEntry, save } from "../api";
import { useGameStatus } from "../components/Game";
import { Card, PageTitle } from "../components/common";
import { VirtualList } from "../components/VirtualList";
import { formatDate, useI18n } from "../i18n";
import { useApp } from "../state";

const RECENT = "rpf.recent";
const FILTER = [{ name: "RPF", extensions: ["rpf"] }];
const fileName = (path: string) => path.split(/[\\/]/).pop() || path;
const recentArchives = (): string[] => { try { return JSON.parse(localStorage.getItem(RECENT) ?? "[]"); } catch { return []; } };
const ICONS = { folder: <Folder20Regular />, archive: <Archive20Regular />, file: <Document20Regular /> };

/** Opens, creates and changes RPF archives, nested ones included. */
export function RpfPage() {
  const app = useApp();
  const { t, lang } = useI18n();
  const de = lang === "de";
  const [game] = useGameStatus();
  const [archive, setArchive] = useState<string | null>(app.pageParams.archive ?? null);
  const [folder, setFolder] = useState<string>(app.pageParams.folder ?? "");
  const [listing, setListing] = useState<RpfFolder>();
  const [error, setError] = useState("");
  const [search, setSearch] = useState("");
  const [hits, setHits] = useState<RpfEntry[]>();
  const [selected, select] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [version, setVersion] = useState(0);
  const [naming, setNaming] = useState<{ title: string; name: string; done: (name: string) => RpfAction }>();
  const [history, setHistory] = useState<RpfHistoryEntry[]>();
  const [recent, setRecent] = useState(recentArchives);
  const report = (e: unknown) => app.notify("error", errorMessage(e));
  const remember = (list: string[]) => { localStorage.setItem(RECENT, JSON.stringify(list)); setRecent(list); };

  const show = (path: string | null, inside = "") => { setArchive(path); setFolder(inside); setSearch(""); setListing(undefined); };
  useEffect(() => { if (app.pageParams.archive) show(app.pageParams.archive, app.pageParams.folder); }, [app.pageParams]);
  useEffect(() => {
    select([]);
    setError("");
    if (!archive) return;
    let active = true;
    api.rpfList(archive, folder).then((f) => {
      if (!active) return;
      setListing(f);
      remember([archive, ...recentArchives().filter((p) => p !== archive)].slice(0, 8));
    }).catch((e) => { if (active) { setListing(undefined); setError(errorMessage(e)); } });
    return () => { active = false; };
  }, [archive, folder, version]);
  useEffect(() => {
    setHits(undefined);
    select([]);
    if (!archive || !search.trim()) return;
    let active = true;
    const timer = setTimeout(() => api.rpfSearch(archive, search).then((h) => { if (active) setHits(h); })
      .catch((e) => { if (active) report(e); }), 300);
    return () => { active = false; clearTimeout(timer); };
  }, [archive, search, version]);

  const act = async (action: RpfAction) => {
    if (!archive || !listing) return;
    setBusy(true);
    try {
      const done = await finishedJob(await api.startRpfAction(archive, action));
      if (done.status !== "completed") return;
      // Changes to an original go into its copy, so continue there.
      if (listing.original) show(listing.writeTo, folder);
      else setVersion((v) => v + 1);
    } catch (e) { report(e); } finally { setBusy(false); }
  };
  useEffect(() => {
    const drop = (e: Event) => {
      if (!archive || !listing) return;
      e.preventDefault();
      if (!busy) void act({ op: "add", folder, files: (e as CustomEvent<string[]>).detail });
    };
    window.addEventListener("star-drop-files", drop);
    return () => window.removeEventListener("star-drop-files", drop);
  });

  const openArchive = async (defaultPath?: string) => {
    const path = await open({ defaultPath, filters: FILTER });
    if (typeof path === "string") show(path);
  };
  const create = async () => {
    let path = await save({ defaultPath: (game?.fivemModsDir ? game.fivemModsDir + "\\" : "") + "weapon_skins.rpf", filters: FILTER });
    if (!path) return;
    if (!/\.rpf$/i.test(path)) path += ".rpf";
    await api.rpfCreate(path);
    show(path);
  };
  const addFiles = async (directory: boolean) => {
    const files = await open({ multiple: true, directory });
    if (Array.isArray(files) && files.length) await act({ op: "add", folder, files });
  };
  const extract = async () => {
    const target = await open({ directory: true });
    if (typeof target !== "string") return;
    setBusy(true);
    try {
      const paths = selected.length ? selected : listing!.entries.map((e) => e.path);
      if ((await finishedJob(await api.startRpfExtract(archive!, paths, target))).status === "completed") await api.openFolder(target);
    } catch (e) { report(e); } finally { setBusy(false); }
  };
  const replace = async (entry: RpfEntry) => {
    const ext = entry.name.split(".").pop()!;
    const file = await open({ filters: [{ name: ext.toUpperCase(), extensions: [ext] }] });
    if (typeof file === "string") await act({ op: "replace", path: entry.path, file });
  };
  const remove = async () => {
    if (await ask(de ? `${selected.length} Einträge aus dem Archiv löschen? Das lässt sich über „Verlauf“ rückgängig machen.` : `Delete ${selected.length} entries from the archive? You can undo this under “History”.`, { kind: "warning" }))
      await act({ op: "delete", paths: selected });
  };
  const enter = async (entry: RpfEntry) => {
    if (entry.kind !== "file") { setSearch(""); setFolder(entry.path); return; }
    if (!/\.ytd$/i.test(entry.name)) return;
    setBusy(true);
    try {
      const path = await api.rpfOpenTexture(archive!, entry.path);
      app.navigate("studio", { path, returnArchive: archive, returnFolder: folder });
    } catch (e) { report(e); setBusy(false); }
  };
  const openHistory = () => api.rpfHistory().then(setHistory).catch(report);
  const undo = async (entry: RpfHistoryEntry) => {
    setBusy(true);
    try {
      if ((await finishedJob(await api.startRpfUndo([entry.id]))).status === "completed") setVersion((v) => v + 1);
      setHistory(await api.rpfHistory());
    } catch (e) { report(e); } finally { setBusy(false); }
  };

  const rows = search.trim() ? hits : listing?.entries;
  const one = selected.length === 1 ? rows?.find((e) => e.path === selected[0]) : undefined;
  const parts = folder ? folder.split("/") : [];
  const toggle = (path: string) => select((all) => all.includes(path) ? all.filter((p) => p !== path) : [...all, path]);

  return <div className="page fill">
    <PageTitle hint={archive ? undefined : de ? "RPF-Archive öffnen, erstellen und ändern. OpenIV brauchst du dafür nicht." : "Open, create and change RPF archives. No OpenIV needed."}
      actions={<>
        <Button icon={<History20Regular />} onClick={() => void openHistory()}>{de ? "Verlauf" : "History"}</Button>
        {archive && <>
          <Button icon={<Add20Regular />} disabled={busy} onClick={() => void create().catch(report)}>{de ? "Neue RPF" : "New RPF"}</Button>
          <Button icon={<FolderOpen20Regular />} disabled={busy} onClick={() => void openArchive().catch(report)}>{t("common.open")}</Button>
          <Button appearance="subtle" icon={<Dismiss20Regular />} disabled={busy} aria-label={t("common.close")} title={t("common.close")} onClick={() => show(null)} />
        </>}
      </>}>{t("nav.rpf")}</PageTitle>

    {!archive ? <div style={{ overflow: "auto" }}>
      <div className="tiles">
        <Card icon={<FolderOpen20Regular />} title={de ? "RPF öffnen" : "Open an RPF"} description={de ? "Oder Datei ins Fenster ziehen" : "Or drop a file into the window"} onClick={() => void openArchive().catch(report)} />
        <Card icon={<Add20Regular />} title={de ? "Neue RPF erstellen" : "Create a new RPF"} description={de ? "Leer anfangen und Dateien hineinziehen" : "Start empty and drop files into it"} onClick={() => void create().catch(report)} />
        {game?.gtaDir && <Card icon={<Archive20Regular />} title={de ? "GTA V durchsuchen" : "Browse GTA V"} onClick={() => game.unlocked ? void openArchive(game.gtaDir!).catch(report) : app.navigate("settings")}
          description={game.unlocked ? (de ? "Originale werden nie verändert, Änderungen landen in mods" : "Originals are never changed, edits go into mods") : (de ? "Muss einmal in den Einstellungen freigeschaltet werden" : "Must be unlocked once in the settings")} />}
      </div>
      {recent.length > 0 && <div className="section-title">{t("home.recent")}</div>}
      {recent.map((path) => <div className="card recent-project" key={path}>
        <button className="project-target" onClick={() => show(path)}><Archive20Regular />
          <span className="card-text"><strong>{fileName(path)}</strong><span className="card-desc" title={path}>{path}</span></span>
        </button>
        <Button appearance="subtle" icon={<Dismiss20Regular />} aria-label={t("common.remove") + " · " + fileName(path)} title={t("home.forget")} onClick={() => remember(recent.filter((p) => p !== path))} />
      </div>)}
    </div> : <>
      <Breadcrumb aria-label={de ? "Ordner" : "Folder"}>
        <BreadcrumbItem><BreadcrumbButton icon={<Archive20Regular />} title={archive} current={!folder} onClick={() => { setSearch(""); setFolder(""); }}>{fileName(archive)}</BreadcrumbButton></BreadcrumbItem>
        {parts.map((part, i) => <BreadcrumbItem key={i}>
          <BreadcrumbButton current={i === parts.length - 1} onClick={() => { setSearch(""); setFolder(parts.slice(0, i + 1).join("/")); }}>{part}</BreadcrumbButton>
        </BreadcrumbItem>)}
      </Breadcrumb>
      {listing?.original && <MessageBar style={{ flexShrink: 0 }}><MessageBarBody>{de ? "Original aus GTA V. Bei der ersten Änderung wird eine Kopie angelegt und nur diese geändert: " : "Original from GTA V. The first change creates a copy, and only that copy is changed: "}{listing.writeTo}</MessageBarBody></MessageBar>}
      <div className="toolbar" style={{ marginTop: 8 }}>
        <Menu><MenuTrigger disableButtonEnhancement><Button appearance="primary" icon={<Add20Regular />} disabled={busy || !listing}>{de ? "Hinzufügen" : "Add"}</Button></MenuTrigger>
          <MenuPopover><MenuList>
            <MenuItem icon={<Document20Regular />} onClick={() => void addFiles(false).catch(report)}>{de ? "Dateien" : "Files"}</MenuItem>
            <MenuItem icon={<Folder20Regular />} onClick={() => void addFiles(true).catch(report)}>{de ? "Ordner" : "Folders"}</MenuItem>
            <MenuItem icon={<FolderAdd20Regular />} onClick={() => setNaming({ title: de ? "Neuer Ordner" : "New folder", name: "", done: (name) => ({ op: "newFolder", path: folder ? folder + "/" + name : name }) })}>{de ? "Neuer Ordner" : "New folder"}</MenuItem>
          </MenuList></MenuPopover></Menu>
        <Button icon={<ArrowDownload20Regular />} disabled={busy || !rows?.length || (!!search.trim() && !selected.length)} onClick={() => void extract().catch(report)}>{selected.length || search.trim() ? (de ? "Entpacken" : "Extract") : (de ? "Alles entpacken" : "Extract all")}</Button>
        {one && /\.ytd$/i.test(one.name) && <Button icon={<Image20Regular />} disabled={busy} onClick={() => void enter(one)}>{t("preview.editTexture")}</Button>}
        {one?.kind === "file" && <Button icon={<ArrowSwap20Regular />} disabled={busy} onClick={() => void replace(one).catch(report)}>{de ? "Ersetzen" : "Replace"}</Button>}
        {one && <Button icon={<Rename20Regular />} disabled={busy} onClick={() => setNaming({ title: t("common.rename"), name: one.name, done: (name) => ({ op: "rename", path: one.path, name }) })}>{t("common.rename")}</Button>}
        {selected.length > 0 && <Button icon={<Delete20Regular />} disabled={busy} onClick={() => void remove().catch(report)}>{de ? "Löschen" : "Delete"}{selected.length > 1 && ` (${selected.length})`}</Button>}
        {busy && <Spinner size="tiny" />}
        <SearchBox style={{ marginInlineStart: "auto" }} value={search} onChange={(_, d) => setSearch(d.value)} placeholder={de ? "Im ganzen Archiv suchen" : "Search the whole archive"} />
      </div>
      {error ? <div className="empty" role="alert">{error}</div> : !rows ? <Spinner style={{ marginTop: 40 }} />
        : !rows.length ? <div className="empty">{search.trim() ? t("weapons.empty") : de ? "Leer. Zieh Dateien hierher." : "Empty. Drop files here."}</div>
          : <VirtualList count={rows.length} version={version} get={(i) => rows[i]} rowHeight={36} render={(e) => e && <div className={"rpf-row" + (selected.includes(e.path) ? " selected" : "")}
            onClick={(ev) => ev.ctrlKey || ev.metaKey ? toggle(e.path) : select([e.path])} onDoubleClick={() => { if (!busy) void enter(e); }}>
            <span onClick={(ev) => ev.stopPropagation()}><Checkbox checked={selected.includes(e.path)} aria-label={e.name} onChange={() => toggle(e.path)} /></span>
            <button className="rpf-name truncate" title={e.path} onKeyDown={(ev) => { if (ev.key === "Enter" && !busy) { ev.preventDefault(); void enter(e); } }}>{ICONS[e.kind]}<span className="truncate">{search.trim() ? e.path : e.name}</span></button>
            <span className="muted">{e.kind === "folder" ? (de ? "Ordner" : "Folder") : e.name.split(".").pop()!.toUpperCase()}</span>
            <span className="muted">{e.kind === "folder" ? "" : formatBytes(e.size)}</span>
          </div>} />}
    </>}

    {naming && <Dialog open onOpenChange={(_, d) => !d.open && setNaming(undefined)}><DialogSurface>
      <form onSubmit={(e) => { e.preventDefault(); const name = naming.name.trim(); if (name) { setNaming(undefined); void act(naming.done(name)); } }}><DialogBody>
        <DialogTitle>{naming.title}</DialogTitle>
        <DialogContent><Field label={t("common.name")}><Input autoFocus value={naming.name} onChange={(_, d) => setNaming({ ...naming, name: d.value })} /></Field></DialogContent>
        <DialogActions><Button appearance="primary" type="submit" disabled={!naming.name.trim()}>{t("common.save")}</Button><Button onClick={() => setNaming(undefined)}>{t("common.cancel")}</Button></DialogActions>
      </DialogBody></form>
    </DialogSurface></Dialog>}
    {history && <Dialog open onOpenChange={(_, d) => !d.open && setHistory(undefined)}><DialogSurface><DialogBody>
      <DialogTitle>{de ? "Änderungen an RPF-Archiven" : "Changes to RPF archives"}</DialogTitle>
      <DialogContent>
        {!history.length && <p className="muted">{de ? "Noch keine Änderungen." : "No changes yet."}</p>}
        {history.map((h) => <div className="merge-source" key={h.id}>
          <span style={{ minWidth: 0, overflowWrap: "anywhere" }}><strong>{h.title}</strong><br /><small className="muted" title={h.archive}>{fileName(h.archive)} · {formatDate(lang, h.createdAt)}</small></span>
          {h.undone ? <span className="muted">{de ? "Rückgängig gemacht" : "Undone"}</span> : <Button size="small" icon={<ArrowUndo20Regular />} disabled={busy || !h.canUndo} onClick={() => void undo(h)}>{t("fix.undo")}</Button>}
        </div>)}
      </DialogContent>
      <DialogActions><Button onClick={() => setHistory(undefined)}>{t("common.close")}</Button></DialogActions>
    </DialogBody></DialogSurface></Dialog>}
  </div>;
}
