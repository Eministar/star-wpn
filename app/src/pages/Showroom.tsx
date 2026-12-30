import { Button, SearchBox, Select, Spinner } from "@fluentui/react-components";
import { ArrowReset20Regular, ArrowSync20Regular, Camera20Regular, Dismiss20Regular, Image20Regular } from "@fluentui/react-icons";
import { save } from "@tauri-apps/plugin-dialog";
import { ChangeEvent, useEffect, useMemo, useRef, useState } from "react";
import { api, errorMessage, ItemFilter, ItemRow, modelFiles } from "../api";
import { WeaponGallery } from "../components/WeaponGallery";
import { NoProject, PageTitle, ShowroomTabs } from "../components/common";
import { applyMaterials, TINTS } from "../components/ModelViewer";
import { usePreviewRequest } from "../components/previewRequests";
import { createShowroom, Exhibit, PICTURE, Showroom } from "../components/showroomScene";
import { usePagedRows } from "../components/VirtualList";
import { itemTitle, useI18n } from "../i18n";
import { useApp } from "../state";
import { useDebounced } from "./Weapons";

const MAX = 5;
const LOGO_KEY = "showroom.logo";

interface Slot {
  key: number;
  itemId: number;
  /** The weapon's tint: row of its palette. */
  tint: number;
  back: boolean;
}

function drawImage(url: string) {
  return new Promise<HTMLCanvasElement>((resolve, reject) => {
    const image = new Image();
    image.onload = () => {
      // SVG files without a size report 0.
      const [w, h] = [image.naturalWidth || 1024, image.naturalHeight || 1024];
      const scale = Math.min(1, 1024 / Math.max(w, h));
      const canvas = document.createElement("canvas");
      canvas.width = Math.max(1, Math.round(w * scale));
      canvas.height = Math.max(1, Math.round(h * scale));
      canvas.getContext("2d")!.drawImage(image, 0, 0, canvas.width, canvas.height);
      resolve(canvas);
    };
    image.onerror = () => reject(new Error("image"));
    image.src = url;
  });
}

function drawName(name: string) {
  const canvas = document.createElement("canvas");
  const context = canvas.getContext("2d")!;
  const style = () => { context.font = "600 200px 'Segoe UI Variable Display', 'Segoe UI', sans-serif"; context.letterSpacing = "36px"; };
  style();
  canvas.width = Math.ceil(context.measureText(name.toUpperCase()).width) + 40;
  canvas.height = 280;
  style(); // resizing resets the context
  context.fillStyle = "#f3efe9";
  context.textBaseline = "middle";
  context.fillText(name.toUpperCase(), 38, 140);
  return canvas;
}

/** One weapon: loads it, keeps it in the 3D room and shows its controls below the picture. */
function StageItem({ slot, index, count, room, change, remove }: {
  slot: Slot; index: number; count: number; room: Showroom | null; change: (part: Partial<Slot>) => void; remove: () => void;
}) {
  const app = useApp();
  const { t } = useI18n();
  const version = JSON.stringify([app.project?.id, app.dataVersion, slot.itemId]);
  const detail = usePreviewRequest(version, () => api.getItem(slot.itemId));
  const file = detail?.value && modelFiles(detail.value)[0];
  const variant = detail?.value?.variations[0]?.file.id;
  const geometry = usePreviewRequest(file ? version + file.id : null, async () => {
    const [drawable] = await api.weaponModelInfo(file!.id);
    if (!drawable?.lods.length) throw new Error(t("showroom.noModel"));
    return api.weaponModelGeometry(file!.id, 0, drawable.lods[0]);
  });
  const maps = usePreviewRequest(file ? JSON.stringify([version, file.id, variant]) : null,
    () => api.weaponModelTextures(file!.id, 0, variant));
  const [exhibit, setExhibit] = useState<Exhibit | null>(null);
  useEffect(() => {
    if (!room || !geometry?.value) return;
    const added = room.addExhibit(geometry.value);
    setExhibit(added);
    return () => { setExhibit(null); room.removeExhibit(added); };
  }, [room, geometry?.value]);
  useEffect(() => { if (exhibit) room?.place(exhibit, index, count, slot.back); }, [room, exhibit, index, count, slot.back]);
  const [mapError, setMapError] = useState(false);
  useEffect(() => {
    if (!room || !exhibit) return;
    setMapError(false);
    return applyMaterials({ group: exhibit.group, refresh: room.refresh, tintRow: { value: slot.tint } }, maps?.value, true, true, true, () => setMapError(true));
  }, [room, exhibit, maps?.value, slot.tint]);
  const error = detail?.error ?? (detail?.value && !file ? t("showroom.noModel") : undefined) ?? geometry?.error
    ?? maps?.error ?? (mapError ? t("preview.loadError") : undefined);
  const title = detail?.value ? detail.value.item.label || itemTitle(detail.value.item) : "…";
  return <div className="showroom-slot" role="group" aria-label={title}>
    <div className="showroom-slot-title">
      <span className="truncate" title={title}>{title}</span>
      {!error && !maps && <Spinner size="extra-tiny" />}
      <Button size="small" appearance="subtle" icon={<Dismiss20Regular />} title={t("showroom.remove")} aria-label={t("showroom.remove")} onClick={remove} />
    </div>
    {error ? <small role="alert">{error}</small> : <div className="showroom-slot-title">
      {maps?.value?.materials.some((m) => m.tint) && <Select size="small" value={slot.tint} aria-label={t("preview.tint")}
        onChange={(e) => change({ tint: Number(e.target.value) })}>
        {Array.from({ length: TINTS }, (_, i) => <option key={i} value={i}>{t("showroom.colour", { n: i })}</option>)}
      </Select>}
      <Button size="small" icon={<ArrowSync20Regular />} aria-pressed={slot.back} onClick={() => change({ back: !slot.back })}>
        {t(slot.back ? "preview.back" : "preview.front")}
      </Button>
    </div>}
  </div>;
}

export default function ShowroomPage() {
  const app = useApp();
  const { t } = useI18n();
  const host = useRef<HTMLDivElement>(null);
  const logoInput = useRef<HTMLInputElement>(null);
  const nextKey = useRef(1);
  const [room, setRoom] = useState<Showroom | null>(null);
  const [failure, setFailure] = useState("");
  const [saving, setSaving] = useState(false);
  const [logo, setLogo] = useState(() => localStorage.getItem(LOGO_KEY));
  const [slots, setSlots] = useState<Slot[]>(() => app.pageParams.itemId ? [{ key: 0, itemId: app.pageParams.itemId, tint: 0, back: false }] : []);
  const [search, setSearch] = useState("");
  const query = useDebounced(search, 200);
  const filter: ItemFilter = useMemo(() => ({ search: query || undefined }), [query]);
  const rows = usePagedRows<ItemRow>((o, l) => api.listItems(filter, o, l), [filter, app.dataVersion]);
  const name = app.project?.name ?? "";

  useEffect(() => {
    if (!host.current) return;
    let closed = false;
    let runtime: Showroom | undefined;
    createShowroom(host.current, () => setFailure(t("preview.gpuLost"))).then((created) => {
      if (closed) return created.dispose();
      runtime = created;
      setRoom(created);
    }, () => { if (!closed) setFailure(t("preview.gpu")); });
    return () => { closed = true; setRoom(null); runtime?.dispose(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => { room?.canvas.setAttribute("aria-label", t("showroom.title")); }, [room, t]);
  useEffect(() => {
    if (!room) return;
    let active = true;
    (logo ? drawImage(logo) : Promise.resolve(drawName(name))).catch(() => drawName(name))
      .then((image) => { if (active) room.setLogo(image); });
    return () => { active = false; };
  }, [room, logo, name]);

  if (!app.project) return <div className="page"><NoProject /></div>;

  const add = (itemId: number) => {
    if (slots.length >= MAX) return app.notify("info", t("showroom.full", { n: MAX }));
    const tint = slots.filter((s) => s.itemId === itemId).length;
    setSlots([...slots, { key: nextKey.current++, itemId, tint, back: false }]);
  };
  const chooseLogo = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    try {
      // Read as data URL: the app's content policy allows no blob images.
      const source = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(String(reader.result));
        reader.onerror = () => reject(reader.error);
        reader.readAsDataURL(file);
      });
      const image = (await drawImage(source)).toDataURL("image/png");
      setLogo(image);
      localStorage.setItem(LOGO_KEY, image);
    } catch { app.notify("error", t("showroom.logoError")); }
  };
  const picture = async () => {
    setSaving(true);
    try {
      const path = await save({ defaultPath: name + " Showroom.png", filters: [{ name: "PNG", extensions: ["png"] }] });
      if (!path) return;
      const image = await room?.picture();
      if (!image) throw new Error(t("preview.loadError"));
      await api.savePreviewPng(path, Array.from(new Uint8Array(await image.arrayBuffer())));
      app.notify("success", t("showroom.saved"), path);
    } catch (e) { app.notify("error", errorMessage(e)); } finally { setSaving(false); }
  };

  return <div className="page fill">
    <PageTitle hint={t("showroom.hint")}>{t("showroom.title")}</PageTitle>
    <ShowroomTabs page="showroom" />
    <div className="showroom">
      <div className="showroom-main">
        <div className="showroom-stage" ref={host}>
          {(failure || !room) && <div className="preview-status" role="status">{failure || <Spinner size="small" label={t("showroom.loading")} />}</div>}
        </div>
        <div className="toolbar">
          <Button appearance="primary" icon={<Camera20Regular />} disabled={!room || !!failure || !slots.length || saving}
            title={PICTURE.width + " × " + PICTURE.height} onClick={() => void picture()}>
            {t(saving ? "showroom.saving" : "showroom.save")}
          </Button>
          <Button icon={<Image20Regular />} onClick={() => logoInput.current?.click()}>{t("showroom.logo")}</Button>
          {logo && <Button appearance="subtle" onClick={() => { setLogo(null); localStorage.removeItem(LOGO_KEY); }}>{t("showroom.logoRemove")}</Button>}
          <Button appearance="subtle" icon={<ArrowReset20Regular />} disabled={!room} onClick={() => room?.resetView()}>{t("preview.reset")}</Button>
          <input ref={logoInput} type="file" accept="image/*" hidden onChange={(e) => void chooseLogo(e)} />
        </div>
        <div className="showroom-slots">
          {slots.map((slot, i) => <StageItem key={slot.key} slot={slot} index={i} count={slots.length} room={room}
            change={(part) => setSlots((all) => all.map((s) => s.key === slot.key ? { ...s, ...part } : s))}
            remove={() => setSlots((all) => all.filter((s) => s.key !== slot.key))} />)}
        </div>
      </div>
      <div className="showroom-pick">
        <strong>{t("showroom.pick")}</strong>
        <p className="muted">{t("showroom.pickHint", { n: MAX })}</p>
        <SearchBox placeholder={t("weapons.searchPlaceholder")} value={search} onChange={(_, d) => setSearch(d.value)} />
        {rows.total === 0 ? <div className="empty">{t("weapons.empty")}</div>
          : <WeaponGallery total={rows.total ?? 0} get={rows.get} selected={null} select={add} open={add} size={148} batch={[]} toggle={add}
            contextMenu={(e) => e.preventDefault()} mode="auto" />}
      </div>
    </div>
  </div>;
}
