import { Streaming } from "./Streaming";
import { save } from "../api";
import {
  Button,
  Checkbox,
  Popover,
  PopoverTrigger,
  PopoverSurface,
  Spinner,
} from "@fluentui/react-components";
import { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { api, errorMessage, SourceRow, formatBytes } from "../api";
import { categoryName, useI18n } from "../i18n";
import { useApp } from "../state";

export type Group = {
  category: string;
  weapon: string;
  items: number;
  bytes: number;
  models: number;
  dictionaries: number;
  flagged: number;
};
export type Path = { source: SourceRow; category?: string; weapon?: string };
function Branch({ source, pick }: { source: SourceRow; pick: (p: Path) => void }) {
  const [open, toggle] = useState(false);
  const { t } = useI18n();
  const [groups, load] = useState<Group[]>();
  const [error, fail] = useState("");
  useEffect(() => {
    if (!open || groups) return;
    let live = true;
    invoke<Group[]>("resource_groups", { source: source.id })
      .then((g) => {
        if (live) load(g);
      })
      .catch((e) => {
        if (live) fail(errorMessage(e));
      });
    return () => {
      live = false;
    };
  }, [open, groups, source.id]);
  const categories = new Map<string, Group[]>();
  for (const g of groups ?? []) {
    if (!categories.has(g.category)) categories.set(g.category, []);
    categories.get(g.category)!.push(g);
  }
  return (
    <details onToggle={(e) => toggle(e.currentTarget.open)}>
      <summary style={{ cursor: "pointer", paddingBlock: 6 }} title={source.rootPath}>
        {source.resourceName} · {source.items} · {formatBytes(source.bytes)}
      </summary>
      {open && (
        <div style={{ paddingLeft: 14 }}>
          <Button appearance="subtle" size="small" onClick={() => pick({ source })}>
            {source.resourceName} · {source.manifestKind}
          </Button>
          <div className="muted" style={{ overflowWrap: "anywhere" }}>
            {source.rootPath}
          </div>
          <Streaming source={source} />
          {error || (!groups && <Spinner size="small" />)}
          {[...categories].map(([category, rows]) => (
            <details key={category}>
              <summary style={{ cursor: "pointer", paddingBlock: 4 }}>
                {categoryName(t, category)} · {rows.reduce((n, r) => n + r.items, 0)}
              </summary>
              <Button appearance="subtle" onClick={() => pick({ source, category })}>
                {categoryName(t, category)} ›
              </Button>
              {rows.map((g) => (
                <div key={g.weapon}>
                  <Button
                    size="small"
                    appearance="subtle"
                    onClick={() => pick({ source, category, weapon: g.weapon })}
                  >
                    {g.weapon || "–"} · {g.models} YDR · {g.dictionaries} YTD ·{" "}
                    {formatBytes(g.bytes)} {g.flagged ? "⚠ " + g.flagged : ""}
                  </Button>
                </div>
              ))}
            </details>
          ))}
        </div>
      )}
    </details>
  );
}
export function Resources({ pick }: { pick: (path?: Path) => void }) {
  const app = useApp();
  const [open, toggle] = useState(false);
  const [selected, choose] = useState<number[]>([]);
  const [busy, working] = useState(false);
  const { lang } = useI18n();
  const de = lang === "de";
  async function archive() {
    working(true);
    try {
      const path = await save({
        defaultPath: "resources.zip",
        filters: [{ name: "ZIP", extensions: ["zip"] }],
      });
      if (!path) return;
      const count = await invoke<number>("export_resources", {
        project: app.project!.id,
        sources: selected,
        path,
      });
      app.notify("success", de ? count + " Dateien exportiert" : count + " files exported", path);
    } catch (e) {
      app.notify("error", errorMessage(e));
    } finally {
      working(false);
    }
  }
  const [sources, load] = useState<SourceRow[]>();
  useEffect(() => {
    if (!open) return;
    let live = true;
    load(undefined);
    choose([]);
    api
      .listSources()
      .then((s) => {
        if (live) load(s);
      })
      .catch((e) => {
        if (live) {
          toggle(false);
          app.notify("error", errorMessage(e));
        }
      });
    return () => {
      live = false;
    };
  }, [open, app.project?.id, app.dataVersion]);
  function select(p?: Path) {
    pick(p);
    toggle(false);
  }
  return (
    <Popover open={open} onOpenChange={(_, d) => toggle(d.open)} positioning="below-start">
      <PopoverTrigger disableButtonEnhancement>
        <Button>{de ? "Packs & Ordner" : "Packs & folders"}</Button>
      </PopoverTrigger>
      <PopoverSurface style={{ maxHeight: "65vh", overflow: "auto", width: "min(540px,85vw)" }}>
        <Button size="small" onClick={() => select()}>
          / {app.project?.name}
        </Button>
        <Button size="small" disabled={!selected.length || busy} onClick={archive}>
          {busy ? "…" : "ZIP (" + selected.length + ")"}
        </Button>
        <div className="muted">
          {de
            ? "ZIP umfasst die angehakten Resources vollständig. Nur eingelesene Waffendateien und Manifest."
            : "ZIP includes entire checked resources. Indexed weapon files and manifest only."}
        </div>
        {sources ? (
          sources.map((s) => (
            <div style={{ display: "flex", gap: 6, alignItems: "start" }} key={s.id}>
              <Checkbox
                aria-label={"ZIP " + s.resourceName}
                checked={selected.includes(s.id)}
                disabled={
                  busy || s.manifestKind === "none" || (!selected.includes(s.id) && selected.length >= 256)
                }
                onChange={() =>
                  choose((prev) => (prev.includes(s.id) ? prev.filter((i) => i !== s.id) : [...prev, s.id]))
                }
              />
              <Branch source={s} pick={select} />
            </div>
          ))
        ) : (
          <Spinner />
        )}
      </PopoverSurface>
    </Popover>
  );
}
