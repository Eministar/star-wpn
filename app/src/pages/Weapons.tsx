import { invoke } from "@tauri-apps/api/core";
import { open as pickFile } from "@tauri-apps/plugin-dialog";
import {Resources,type Path} from "../components/Resources";
import { Categories } from "../components/Categories";
import {Organization} from "../components/Organization";
import { MouseEvent, useEffect, useMemo, useRef, useState } from "react";
import {
  Accordion,
  AccordionHeader,
  AccordionItem,
  AccordionPanel,
  Badge,
  Button,
  Dropdown,
  Field,
  Input,
  Option,
  SearchBox,
  Select,
  Popover,
  PopoverSurface,
  PopoverTrigger,
  Spinner,
  Switch,
  tokens,
} from "@fluentui/react-components";
import { ArrowLeft20Regular, Filter20Regular, PanelLeft20Regular, Settings20Regular, Cube20Regular, FolderOpen20Regular, Image20Regular } from "@fluentui/react-icons";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { api, errorMessage, FileRow, formatBytes, IssueRow, ItemDetail, ItemFilter, ItemRow, itemName, ThumbnailMode } from "../api";
import { Key, issueHint, issueTitle, categoryName, itemTitle, useI18n } from "../i18n";
import { useApp } from "../state";
import { NoProject, PageTitle, SeverityIcon } from "../components/common";
import { usePagedRows, VirtualList } from "../components/VirtualList";
import { showNativeMenu } from "../components/contextMenu";
import { WeaponPreview } from "../components/WeaponPreview";
import { WeaponGallery } from "../components/WeaponGallery";
import { usePreviewRequest } from "../components/previewRequests";

const COLS = "var(--weapon-columns)";

export function useDebounced<T>(v: T, ms: number): T {
  const [d, setD] = useState(v);
  useEffect(() => {
    const h = setTimeout(() => setD(v), ms);
    return () => clearTimeout(h);
  }, [v, ms]);
  return d;
}

const LAYOUT_KEY = "weapons.layout";

export function WeaponsPage() {
  const { t, lang } = useI18n();
  const de = lang === "de";
  const [size, setSize] = useState(() => Math.max(128, Math.min(300, Number(localStorage.getItem("gallerySize")) || 148)));
  const app = useApp();
  const searchInput = useRef<HTMLInputElement>(null);
  const [search, setSearch] = useState<string>(app.pageParams.search??"");
  useEffect(()=>{setSelected(app.pageParams.itemId??null);setSearch(app.pageParams.search??"")},[app.pageParams]);
  const [kind, setKind] = useState<string | undefined>();
  const [category, setCategory] = useState<string | undefined>();
  const [withIssues, setWithIssues] = useState(false);
  const [selected, setSelected] = useState<number | null>(app.pageParams.itemId ?? null);
  const [focus, setFocus] = useState(0);
  const [layout, setLayout] = useState(() => localStorage.getItem(LAYOUT_KEY) ?? "gallery");
  const [widePreview, setWidePreview] = useState(false);
  const closePreview = () => {
    setSelected(null);
    setWidePreview(false);
    if (layout !== "gallery") searchInput.current?.focus({ preventScroll: true });
  };
  useEffect(() => {
    if (selected === null) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.repeat ||
          document.fullscreenElement || document.querySelector('[role="dialog"], [role="menu"], [role="listbox"]')) return;
      if (event.target instanceof Element && event.target.closest('input, textarea, select, [contenteditable="true"]')) return;
      event.preventDefault();
      closePreview();
    };
    document.addEventListener("keydown", escape);
    return () => document.removeEventListener("keydown", escape);
  }, [selected, layout]);
  const [thumbMode, setThumbMode] = useState<ThumbnailMode>("auto");
  const q = useDebounced(search, 200);

  const [path,setPath]=useState<Path>();
  const [order,sort]=useState("");
  function pick(p?:Path){
    setPath(p);setSelected(null);setKind(undefined);setCategory(p?.category);setWidePreview(false);
  }
  useEffect(()=>{setPath(undefined);setKind(undefined);setCategory(undefined);setWithIssues(false)},[app.project?.id,app.pageParams]);
  const filter: ItemFilter = useMemo(
    () => ({ search: q || undefined, kind, category, withIssues, sourceId:path?.source.id,weapon:path?.weapon,order }),
    [q, kind, category, withIssues,path,order],
  );
  const [batch,choose]=useState<number[]>([]);
  useEffect(()=>choose([]),[filter,app.dataVersion,app.project?.id,layout]);
  const rows = usePagedRows<ItemRow>((o, l) => api.listItems(filter, o, l), [filter, app.dataVersion, app.project?.id]);

  if (!app.project) return <div className="page"><NoProject /></div>;

  const kindLabel = (k: string) => t(`weapons.kind.${k}` as Key);
  const open = (id: number) => { setSelected(id); setFocus((n) => n + 1); };
  const project = app.project.id;
  const toggle = (id: number) => choose(list => list.includes(id) ? list.filter(x => x !== id) : list.length < 500 ? [...list, id] : list);
  const generate = async (save: boolean, variants: boolean) => {
    try {
      const out = save ? await pickFile({ directory: true }) : null;
      if (save && !out) return;
      await invoke("batch_thumbnails", { project, ids: batch, mode: thumbMode, variants, out });
    } catch (e) { app.notify("error", errorMessage(e)); }
  };
  const contextMenu = async (e: MouseEvent, id: number) => {
    e.preventDefault();
    setSelected(id);
    try {
      const d = await api.getItem(id);
      const first = d.drawables[0] ?? d.variations[0]?.file;
      const { revision } = await invoke<{ revision: string }>("get_annotation", { id });
      const cover = async (clear: boolean) => {
        try {
          const file = clear ? null : await pickFile({ filters: [{name:"PNG / JPEG", extensions:["jpg","jpeg","png"]}] });
          if (!clear && !file) return;
          await invoke("set_cover", { project, id, revision, file, clear });
          setThumbMode("auto");
          app.bumpData();
        } catch (e) { app.notify("error", errorMessage(e)); }
      };
      const variant = d.variations[0]?.file;
      await showNativeMenu([
        { text: de ? "Auswahl umschalten (Strg+Klick)" : "Toggle selection (Ctrl+click)", action: () => toggle(id) },
        { text: de ? "Titelbild wählen…" : "Choose cover…", action: () => cover(false) },
        { text: de ? "Titelbild entfernen" : "Remove cover", action: () => cover(true) },
        ...(variant ? [{ text: t("nav.studio"), action: () => app.navigate("studio", { path: variant.absPath, returnItem: id, returnVariant: variant.id, returnPage: app.page }) }] : []),
        { text: t("preview.open"), action: () => open(id) },
        { text: t("preview.window"), action: () => api.openWeaponPreview(id) },
        ...(first ? [
          { text: t("common.showInExplorer"), action: () => revealItemInDir(first.absPath) },
          { text: t("common.copyPath"), action: () => navigator.clipboard.writeText(first.absPath) },
        ] : []),
      ]);
    } catch (e) { app.notify("error", errorMessage(e)); }
  };

  return (
    <div className="page fill weapon-page">
      <PageTitle hint={t("weapons.hint")}>{t("weapons.title")}</PageTitle>
      <div className="toolbar weapon-toolbar">
        <Resources pick={pick}/>
        <SearchBox
          placeholder={t("weapons.searchPlaceholder")}
          value={search}
          onChange={(_, d) => setSearch(d.value)}
          className="weapon-search"
          ref={searchInput}
        />
        {batch.length>0&&<><Organization ids={batch}/>
          <Popover><PopoverTrigger disableButtonEnhancement><Button>PNG</Button></PopoverTrigger>
            <PopoverSurface className="weapon-popover">
              <Button onClick={() => generate(false,false)}>{de ? "Vorschauen vorbereiten" : "Cache previews"}</Button>
              <Button onClick={() => generate(true,false)}>{de ? "Auswahl exportieren…" : "Export selection…"}</Button>
              <Button onClick={() => generate(true,true)}>{de ? "Alle Varianten exportieren…" : "Export all variants…"}</Button>
            </PopoverSurface>
          </Popover><Button onClick={()=>choose([])}>× {batch.length}</Button></>}
        <Popover positioning="below-start">
          <PopoverTrigger disableButtonEnhancement>
            <Button icon={<Filter20Regular />} appearance={kind || order || withIssues ? "primary" : "secondary"}>{t("weapons.filter")}</Button>
          </PopoverTrigger>
          <PopoverSurface className="weapon-popover">
            <Dropdown
              value={`${t("weapons.kind")} · ${kind ? kindLabel(kind) : t("common.all")}`}
              selectedOptions={[kind ?? ""]}
              onOptionSelect={(_, d) => setKind(d.optionValue || undefined)}
              style={{ minWidth: 130 }}
              aria-label={t("weapons.kind")}
            >
              <Option value="">{t("common.all")}</Option>
              {["weapon", "component", "other"].map((k) => <Option key={k} value={k}>{kindLabel(k)}</Option>)}
            </Dropdown>
            <Select aria-label={t("weapons.sort")} title={t("weapons.sort")} value={order} onChange={(_,d)=>sort(d.value)}>
             <option value="">{t("weapons.type")}</option><option value="name">{t("weapons.label")}</option>
             <option value="textures">{t("weapons.textures")} ↓</option><option value="index">ID ↑</option>
            </Select>
            <Switch label={t("weapons.onlyIssues")} checked={withIssues} onChange={(_, d) => setWithIssues(d.checked)} />
          </PopoverSurface>
        </Popover>
        <Select value={layout} aria-label={t("preview.listMode")} title={t("preview.listMode")} onChange={(e) => {
          setLayout(e.target.value);
          localStorage.setItem(LAYOUT_KEY, e.target.value);
        }}>
          <option value="compact">{t("preview.compact")}</option>
          <option value="detail">{t("preview.detail")}</option>
          <option value="gallery">{t("preview.gallery")}</option>
        </Select>
        {layout === "gallery" && <Popover positioning="below-end">
          <PopoverTrigger disableButtonEnhancement>
            <Button icon={<Settings20Regular />} aria-label={t("preview.gallerySettings")} title={t("preview.gallerySettings")} />
          </PopoverTrigger>
          <PopoverSurface className="weapon-popover">
            <Field label={(de ? "Kachelgröße" : "Tile size") + " · " + size + " px"}>
              <input type="range" min={128} max={300} step={4} value={size} onChange={e => {setSize(+e.target.value);localStorage.setItem("gallerySize",e.target.value)}} />
            </Field>
            <Field label={t("preview.thumbMode")}><Select aria-label={t("preview.thumbMode")} value={thumbMode} onChange={(e) => setThumbMode(e.target.value as ThumbnailMode)}>
              <option value="auto">{t("preview.thumbAuto")}</option>
              <option value="model">{t("preview.thumbModel")}</option>
              <option value="texture">{t("preview.thumbTexture")}</option>
            </Select></Field>
          </PopoverSurface>
        </Popover>}
        <span className="muted weapon-result-count">
          {rows.total !== null && t("common.results", { n: rows.total.toLocaleString() })}
        </span>
      </div>
      <Categories path={path} category={category} pick={setCategory} />
      {path&&<div style={{display:"flex",gap:4,alignItems:"center",flexWrap:"wrap"}}>
        <Button size="small" appearance="subtle" onClick={()=>pick()}>{app.project.name}</Button> ›
        <Button size="small" onClick={()=>pick({source:path.source})}>{path.source.resourceName}</Button>
        {[category&&categoryName(t,category),path.weapon].filter(Boolean).map((text,i)=><span key={i}>› {text}</span>)}
        <Button size="small" onClick={()=>pick()}>×</Button></div>}
      <div className={"split weapon-split" + (selected !== null ? " has-preview" : "") + (widePreview ? " wide-preview" : "") + (layout === "gallery" ? " gallery-split preview-page-split" : "")}>
        <div className="master">
          {layout !== "gallery" && <div className="list-header" style={{ gridTemplateColumns: COLS }}>
            <span />
            <span>{t("weapons.item")}</span>
            <span>{t("weapons.label")}</span>
            <span>{t("weapons.weapon")}</span>
            <span>{t("weapons.type")}</span>
            <span style={{ textAlign: "right" }} title={t("weapons.textures")}>
              {t("weapons.variantsShort")}
            </span>
          </div>}
          {rows.total === null ? (
            <div className="empty">
              <Spinner size="small" />
            </div>
          ) : rows.total === 0 ? (
            <div className="empty">{app.project.items === 0 ? <>
              <strong>{app.project.name}</strong>
              <p>{t("weapons.emptyProject")}</p>
              <Button appearance="primary" onClick={() => app.pickAndImport(true)}>{t("home.importFolder")}</Button>
              <Button onClick={() => app.pickAndImport(false)}>{t("home.importFiles")}</Button>
            </> : t("weapons.empty")}</div>
          ) : layout === "gallery" ? (
            <WeaponGallery total={rows.total} get={rows.get} selected={selected}
              size={size} batch={batch} toggle={toggle} select={id => {choose([]); setSelected(id)}} open={open} contextMenu={contextMenu}
              mode={thumbMode} />
          ) : (
            <VirtualList
              key={layout}
              count={rows.total}
              get={rows.get}
              version={rows.version}
              rowHeight={layout === "detail" ? 64 : 40}
              render={(r) =>
                r ? (
                  <div
                    className={"list-row" + ((batch.includes(r.id)||selected === r.id) ? " selected" : "") + (layout === "detail" ? " weapon-detail-row" : "")}
                    style={{ gridTemplateColumns: COLS }}
                    role="button"
                    tabIndex={0}
                    aria-pressed={selected === r.id}
                    title="Ctrl + Click · Tags"
                    onClick={e => {if(e.ctrlKey)toggle(r.id);else {choose([]);setSelected(r.id)}}}
                    onDoubleClick={() => open(r.id)}
                    onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(r.id); } }}
                    onContextMenu={(e) => void contextMenu(e, r.id)}
                  >
                    <span style={{ display: "flex" }}>
                      {r.worstSeverity !== null ? (
                        <SeverityIcon severity={r.worstSeverity} />
                      ) : r.kind !== "weapon" ? (
                        <Image20Regular />
                      ) : (
                        <Cube20Regular />
                      )}
                    </span>
                    <span className="item-title" title={itemName(r)}>
                      <span className="truncate">{itemTitle(r)}</span>
                      <span className="mono">{kindLabel(r.kind)}</span>
                    </span>
                    <span className={r.label ? "truncate" : "truncate empty-label"} title={r.label ?? undefined}>
                      {r.label ?? <span className="tertiary">–</span>}
                    </span>
                    <span className="truncate muted" title={r.weapon}>
                      {r.weapon}
                    </span>
                    <span className="muted truncate">{categoryName(t, r.category)}</span>
                    <span style={{ textAlign: "right" }}>{r.textureCount}</span>
                    {layout === "detail" && <small className="truncate muted">{r.sourceName}</small>}
                  </div>
                ) : (
                  <div className="list-row" style={{ gridTemplateColumns: COLS }}>
                    <span />
                    <span className="tertiary">…</span>
                  </div>
                )
              }
            />
          )}
        </div>
        {(selected !== null || layout !== "gallery") && <div className="detail">
          {selected === null ? <div className="empty">{t("weapons.select")}</div> : <>
            <div className="weapon-preview-navigation">
              <Button className="weapon-back" appearance="subtle" size="small" icon={<ArrowLeft20Regular />}
                onClick={closePreview} aria-keyshortcuts="Escape" title="Esc">
                {layout === "gallery" ? t("preview.backToGallery") : t("preview.backToList")}
              </Button>
              <Button className="weapon-toggle-list" appearance="subtle" size="small" icon={<PanelLeft20Regular />}
                aria-expanded={!widePreview} onClick={() => setWidePreview((value) => !value)}>
                {t(widePreview ? "preview.showList" : "preview.hideList")}
              </Button>
            </div>
            <ItemPanel key={app.project.id + "/" + selected} id={selected} focus={focus} />
          </>}
        </div>}
      </div>
    </div>
  );
}

function ItemPanel({ id, focus }: { id: number; focus: number }) {
  const app = useApp();
  const { t } = useI18n();
  const result = usePreviewRequest(JSON.stringify([app.project?.id, id, app.dataVersion]), () => api.getItem(id));
  const [last, setLast] = useState<ItemDetail>();
  useEffect(() => { if (result?.value) setLast(result.value); }, [result?.value]);
  const detail = result?.value ?? last;
  if (result?.error) return <div role="alert">{result.error}</div>;
  if (!detail) return <Spinner size="small" label={t("preview.modelLoading")} />;
  return <>
    <h2 className="weapon-name">{itemTitle(detail.item)}
      {detail.item.label && <span className="mono muted">{itemName(detail.item)}</span>}
      <Badge appearance="tint" shape="rounded">{categoryName(t, detail.item.category)}</Badge>
    </h2>
    <Organization key={app.project?.id+":"+detail.item.id+":"+app.dataVersion} ids={[detail.item.id]}/>
    <WeaponPreview detail={detail} focus={focus}
      initialVariant={app.pageParams.itemId === id ? app.pageParams.variantId : undefined}
      information={<ItemInformation d={detail} />} />
  </>;
}

function ItemInformation({ d }: { d: ItemDetail }) {
  const { t } = useI18n();
  const app = useApp();
  const [label, setLabel] = useState(d.item.label ?? "");
  const i = d.item;
  useEffect(() => { setLabel(i.label ?? ""); }, [i.label]);
  const saveLabel = async () => {
    if ((i.label ?? "") === label.trim()) return;
    try {
      await api.setItemLabel(i.id, label.trim() || null);
      app.bumpData();
    } catch (e) {
      app.notify("error", errorMessage(e));
    }
  };

  return (
    <div>
      <div className="muted" style={{ fontSize: 12, marginBottom: 12 }}>
        {t(`weapons.kind.${i.kind}` as Key)} · {i.weapon} · {i.sourceName}
      </div>

      <Field label={t("weapons.label")} style={{ marginBottom: 16 }}>
        <Input
          value={label}
          placeholder={t("weapons.labelPlaceholder")}
          onChange={(_, v) => setLabel(v.value)}
          onBlur={saveLabel}
          onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
        />
      </Field>

      <div className="section-title" style={{ marginTop: 0 }}>
        {t("weapons.issues")}
      </div>
      {d.issues.length === 0 ? (
        <div className="muted" style={{ fontSize: 13 }}>
          {t("weapons.noIssues")}
        </div>
      ) : (
        <IssueGroups d={d} />
      )}

      <div className="section-title">{t("weapons.model")}</div>
      {d.drawables.length === 0 && <div className="muted" style={{ fontSize: 13 }}>{t(d.gameModel === null ? "weapons.noModel" : "weapons.gameModel")}</div>}
      {d.drawables.map((f) => (
        <FileCard key={f.id} f={f} />
      ))}

      <div className="section-title">{t("weapons.textures")} ({d.variations.length})</div>
      {d.variations.map((v) => {
        const tex = v.textures[0];
        return (
          <div key={v.file.id} className="card">
            <span className="letter-badge">
              {v.file.hi ? "HI" : "LO"}
            </span>
            <div className="card-text">
              <span className="truncate selectable">{v.file.fileName}</span>
              <span className="card-desc">
                {tex ? `${tex.width}×${tex.height} · ${tex.format} · ${tex.levels} Mips` : "–"}
                {" · "}{formatBytes(v.file.size)}
                {v.textures.length > 1 && ` · ${t("weapons.textureCount", { n: v.textures.length })}`}
              </span>
            </div>
            <FileMenuButton f={v.file} />
          </div>
        );
      })}

      <Accordion collapsible style={{ marginTop: 16 }} className="tech-accordion">
        <AccordionItem value="adv">
          <AccordionHeader>{t("weapons.advanced")}</AccordionHeader>
          <AccordionPanel>
            {[...d.drawables, ...d.variations.map((v) => v.file)].map((f) => (
              <div key={f.id} className="tech-block">
                <div className="tech-title selectable" title={f.absPath}>
                  {f.fileName}
                </div>
                <div className="kv selectable">
                  <span>{t("textures.file")}</span>
                  <span className="mono wrap">{f.relPath}</span>
                  <span>{t("weapons.version")}</span>
                  <span>{f.rscVersion ?? "–"}</span>
                  <span>{t("weapons.inStream")}</span>
                  <span>{f.inStream ? t("common.yes") : t("common.no")}</span>
                  <span>{t("weapons.hash")}</span>
                  <span className="mono" title={f.hash ?? undefined}>
                    {f.hash ? `${f.hash.slice(0, 16)}…` : "–"}
                  </span>
                </div>
              </div>
            ))}
          </AccordionPanel>
        </AccordionItem>
      </Accordion>
    </div>
  );
}

/** Issues of one item grouped by code: one card per problem type with the affected files. */
function IssueGroups({ d }: { d: ItemDetail }) {
  const { t, lang } = useI18n();
  const files = new Map<number, FileRow>();
  [...d.drawables, ...d.variations.map((v) => v.file)].forEach((f) => files.set(f.id, f));
  const groups = new Map<string, IssueRow[]>();
  for (const x of d.issues) groups.set(x.code, [...(groups.get(x.code) ?? []), x]);
  const sorted = [...groups.values()].sort((a, b) => a[0].severity - b[0].severity);
  return (
    <>
      {sorted.map((g) => {
        const x = g[0];
        const names = g.flatMap((i) => (i.fileIds.length ? i.fileIds.map((id) => files.get(id)?.fileName ?? null) : [null]));
        const shown = [...new Set(names.filter((n): n is string => !!n))];
        return (
          <div key={x.code} className="card issue-card">
            <SeverityIcon severity={x.severity} />
            <div className="card-text" style={{ gap: 4 }}>
              <span className="issue-head">
                <b>{issueTitle(lang, x.code)}</b>
                {g.length > 1 && (
                  <Badge appearance="tint" shape="rounded" size="small">
                    {t("weapons.affected", { n: g.length })}
                  </Badge>
                )}
              </span>
              <span className="card-desc">{issueHint(lang, x.code, x.suggestion)}</span>
              {shown.length > 0 ? (
                <ul className="issue-files selectable">
                  {shown.map((n) => (
                    <li key={n} title={n}>
                      {n}
                    </li>
                  ))}
                </ul>
              ) : (
                <span className="card-desc selectable wrap">{x.message}</span>
              )}
            </div>
          </div>
        );
      })}
    </>
  );
}

function FileCard({ f }: { f: FileRow }) {
  return (
    <div className="card">
      <Cube20Regular />
      <div className="card-text">
        <span className="truncate selectable">{f.fileName}</span>
        <span className="card-desc">
          {formatBytes(f.size)}
          {f.parseError && <span style={{ color: tokens.colorPaletteRedForeground1 }}> · {f.parseError}</span>}
        </span>
      </div>
      <FileMenuButton f={f} />
    </div>
  );
}

function FileMenuButton({ f }: { f: FileRow }) {
  const { t } = useI18n();
  return (
    <Button
      appearance="subtle"
      icon={<FolderOpen20Regular />}
      title={t("common.showInExplorer")}
      aria-label={t("common.showInExplorer")}
      onClick={() => revealItemInDir(f.absPath)}
      onContextMenu={(e) => {
        e.preventDefault();
        showNativeMenu([
          { text: t("common.showInExplorer"), action: () => revealItemInDir(f.absPath) },
          { text: t("common.copyPath"), action: () => navigator.clipboard.writeText(f.absPath) },
        ]);
      }}
    />
  );
}
