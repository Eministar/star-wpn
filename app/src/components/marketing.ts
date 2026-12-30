import * as THREE from "three";
import { api, PreviewMaterials } from "../api";
import { applyMaterials, createViewer } from "./ModelViewer";

export type Subject = { title: string; model: number; variant?: number };
export type Brand = { id: string; name: string; logo?: string; line: string; font: string; accent: string };
export type Scene = {
  width: number; height: number;
  content: "front" | "frontBack" | "turn";
  background: "gradient" | "image" | "transparent";
  from: string; to: string; image?: string;
  text: string; showTitle: boolean; shadow: boolean; light: number; signature: boolean;
};
export const SIGNATURE = ["Rendered with STAR Weapon Manager", "discord.gg/c9kZaJk5z9"];
const VIEWS = { front: ["front"], frontBack: ["front", "back"], turn: ["front", "back", "reset"] } as const;

export async function loadImage(src: string) {
  const img = new Image();
  img.src = src;
  await img.decode();
  return img;
}

/** Bounding box of the visible pixels. */
function bounds(c: HTMLCanvasElement) {
  const { width, height } = c, data = c.getContext("2d")!.getImageData(0, 0, width, height).data;
  let x0 = width, y0 = height, x1 = -1, y1 = -1;
  for (let i = 3, p = 0; i < data.length; i += 4, p++) {
    if (data[i] < 8) continue;
    const x = p % width, y = (p - x) / width;
    if (x < x0) x0 = x;
    if (x > x1) x1 = x;
    if (y < y0) y0 = y;
    if (y > y1) y1 = y;
  }
  return x1 < 0 ? null : { x: x0, y: y0, w: x1 - x0 + 1, h: y1 - y0 + 1 };
}

/** Columns and cell scale that show `n` equal cells as large as possible. */
export function grid(n: number, w: number, h: number, areaW: number, areaH: number) {
  let best = { cols: 1, scale: 0 };
  for (let cols = 1; cols <= n; cols++) {
    const scale = Math.min(areaW / cols / w, areaH / Math.ceil(n / cols) / h);
    if (scale > best.scale) best = { cols, scale };
  }
  return best;
}

/** Renders real YDR geometry and YTD textures offscreen and composes one image. */
export function createStudio() {
  const host = document.createElement("div");
  host.style.cssText = "position:fixed;left:-10000px;top:0;overflow:hidden";
  document.body.append(host);
  let lost = false;
  const viewer = createViewer(host, () => { lost = true; }, true);
  let queue: Promise<unknown> = Promise.resolve();

  async function shoot(subject: Subject, scene: Scene, edge: number) {
    host.style.width = host.style.height = edge + "px";
    const info = await api.weaponModelInfo(subject.model);
    if (!info[0]?.lods.length) throw Error("YDR: 0 LODs");
    const geometry = await api.weaponModelGeometry(subject.model, 0, info[0].lods[0]);
    if (!geometry.meshes.length) throw Error("YDR: 0 Meshes");
    viewer.clear();
    viewer.setGeometry(geometry);
    viewer.configure(false, scene.light, "#000000");
    const maps: PreviewMaterials = await api.weaponModelTextures(subject.model, 0, subject.variant, 2048);
    const manager = new THREE.LoadingManager();
    let pending = false, failed = false;
    manager.onStart = () => { pending = true; };
    const loaded = new Promise<void>((resolve) => { manager.onLoad = resolve; });
    const clean = applyMaterials(viewer, maps, true, true, true, () => { failed = true; }, undefined, manager);
    const shots: HTMLCanvasElement[] = [];
    try {
      if (pending) await loaded;
      if (failed) throw Error("YTD");
      const views = VIEWS[scene.content];
      // One camera distance for all views keeps their scale identical.
      const distance = Math.max(...views.map((v) => viewer.setView(v)));
      for (const v of views) {
        viewer.setView(v, distance);
        shots.push(viewer.snapshot());
      }
    } finally { clean(); }
    if (lost) throw Error("WebGL");
    return shots;
  }

  async function compose(subject: Subject, scene: Scene, brand: Brand | undefined, scale: number) {
    const W = Math.round(scene.width * scale), H = Math.round(scene.height * scale);
    const count = VIEWS[scene.content].length;
    const edge = Math.max(128, Math.min(2048, Math.round(Math.max(W, H) / Math.sqrt(count))));
    const raw = await shoot(subject, scene, edge);
    const shots = raw.flatMap((canvas) => { const b = bounds(canvas); return b ? [{ canvas, b }] : []; });
    if (!shots.length) throw Error("YDR: 0 px");
    const out = document.createElement("canvas");
    out.width = W; out.height = H;
    const ctx = out.getContext("2d")!;
    ctx.imageSmoothingQuality = "high";
    if (scene.background === "gradient") {
      const g = ctx.createRadialGradient(W / 2, H * .45, 0, W / 2, H * .45, Math.hypot(W, H) * .6);
      g.addColorStop(0, scene.from); g.addColorStop(1, scene.to);
      ctx.fillStyle = g; ctx.fillRect(0, 0, W, H);
    } else if (scene.background === "image" && scene.image) {
      const img = await loadImage(scene.image), k = Math.max(W / img.width, H / img.height);
      ctx.drawImage(img, (W - img.width * k) / 2, (H - img.height * k) / 2, img.width * k, img.height * k);
    }
    const unit = Math.min(W, H), m = unit * .05;
    const font = (size: number, weight = 400) => `${weight} ${size}px "${brand?.font ?? "Segoe UI"}", sans-serif`;
    const fit = (text: string, max: number, size: number, weight: number) => {
      ctx.font = font(size, weight);
      return Math.min(size, size * max / Math.max(1, ctx.measureText(text).width));
    };
    let top = m, bottom = H - m;
    if (scene.signature) {
      const size = unit * .014;
      ctx.globalAlpha = .65; ctx.fillStyle = scene.text; ctx.textAlign = "right";
      ctx.font = `400 ${size}px "Segoe UI", sans-serif`;
      SIGNATURE.forEach((s, i) => ctx.fillText(s, W - m, H - m * .3 - (1 - i) * size * 1.3));
      ctx.globalAlpha = 1;
      bottom -= size * 1.4;
    }
    if (brand?.logo) {
      const img = await loadImage(brand.logo), k = Math.min(unit * .1 / img.height, W * .35 / img.width);
      ctx.drawImage(img, m, m, img.width * k, img.height * k);
      top += unit * .12;
    } else if (brand?.name) {
      const size = fit(brand.name, W * .5, unit * .04, 700);
      ctx.font = font(size, 700); ctx.fillStyle = scene.text; ctx.textAlign = "left";
      ctx.fillText(brand.name, m, m + size * .8);
      top += unit * .06;
    }
    const title = scene.showTitle ? subject.title.trim() : "", line = brand?.line.trim() ?? "";
    if (title || line) {
      const base = bottom;
      if (title) {
        const size = fit(title, W * (line ? .55 : .9), unit * .05, 700);
        ctx.font = font(size, 700); ctx.fillStyle = scene.text; ctx.textAlign = "left";
        ctx.fillText(title, m, base - unit * .026);
        ctx.fillStyle = brand?.accent ?? scene.text;
        ctx.fillRect(m, base - unit * .006, unit * .09, unit * .006);
      }
      if (line) {
        const size = fit(line, W * .32, unit * .026, 400);
        ctx.font = font(size); ctx.fillStyle = scene.text; ctx.textAlign = "right";
        ctx.fillText(line, W - m, base - unit * .02);
      }
      bottom -= unit * .09;
    }
    const w = Math.max(...shots.map((s) => s.b.w)), h = Math.max(...shots.map((s) => s.b.h));
    const cell = grid(shots.length, w * 1.1, h * 1.06, W - 2 * m, bottom - top);
    const rows = Math.ceil(shots.length / cell.cols);
    const cellW = (W - 2 * m) / cell.cols, cellH = (bottom - top) / rows;
    // Few wide cells would drift apart, so the columns stay close to the weapon width.
    const step = Math.min(cellW, w * cell.scale * 1.25);
    shots.forEach((s, i) => {
      const row = Math.floor(i / cell.cols), inRow = Math.min(cell.cols, shots.length - row * cell.cols);
      const cx = W / 2 + (i % cell.cols - (inRow - 1) / 2) * step;
      const cy = top + (row + .5) * cellH;
      const sw = s.b.w * cell.scale, sh = s.b.h * cell.scale;
      ctx.save();
      if (scene.shadow && scene.background !== "transparent") {
        ctx.shadowColor = "#0009"; ctx.shadowBlur = unit * .025; ctx.shadowOffsetY = unit * .014;
      }
      ctx.drawImage(s.canvas, s.b.x, s.b.y, s.b.w, s.b.h, cx - sw / 2, cy - sh / 2, sw, sh);
      ctx.restore();
    });
    return out;
  }
  return {
    /** Renders run one after another because they share the WebGL context. */
    render(subject: Subject, scene: Scene, brand?: Brand, scale = 1): Promise<HTMLCanvasElement> {
      const next = queue.then(() => compose(subject, scene, brand, scale));
      queue = next.catch(() => {});
      return next;
    },
    dispose() {
      void queue.then(() => { viewer.dispose(); host.remove(); });
    },
  };
}
