// WebView2 end-to-end test with real game files: copy a weapon, view, design and save it, merge it, change an RPF.
// Needs a running debug app (remote debugging on STAR_PREVIEW_CDP) with GTA V found and unlocked.
import assert from "node:assert/strict";
import { mkdtemp, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright-core";

const browser = await chromium.connectOverCDP(process.env.STAR_PREVIEW_CDP ?? "http://localhost:9331");
const page = browser.contexts()[0].pages().find((tab) => !tab.url().includes("#weapon-preview/"));
page.setDefaultTimeout(15000);
const invoke = (command, args = {}) => page.evaluate(([cmd, payload]) => window.__TAURI_INTERNALS__.invoke(cmd, payload), [command, args]);
const shot = async (name) => process.env.STAR_PREVIEW_SCREENSHOTS && page.screenshot({ path: join(process.env.STAR_PREVIEW_SCREENSHOTS, name + ".png") });
const job = async (id) => {
  for (;;) {
    const found = (await invoke("list_jobs")).find((j) => j.id === id);
    if (found.status !== "running") { assert.equal(found.status, "completed", found.error); return found.result; }
    await delay(100);
  }
};
const go = async (name) => { await page.locator(`.nav-item[data-page="${name}"]`).click(); await delay(400); };
const errors = [];
page.on("pageerror", (error) => errors.push(error.message));
page.on("console", (m) => { if (m.type() === "error") errors.push(m.text().slice(0, 60) + m.text().slice(-700)); });
const dir = await mkdtemp(join(tmpdir(), "star-weapon-"));
try {
  await page.evaluate(() => { localStorage.setItem("tour.done", "1"); localStorage.setItem("star.communityHint", "1"); });
  await invoke("create_project", { name: "Skin Test", parent: dir });
  await page.reload();
  await page.locator(".nav-item[data-page=weapons]").waitFor();
  await shot("home");

  // The start page copies an original weapon.
  await page.locator(".tiles .card").filter({ hasText: /Neuen Skin|Start a new skin/ }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("searchbox").fill("w_ar_carbinerifle");
  await dialog.locator(".game-weapon").first().waitFor();
  await shot("game");
  await dialog.locator(".game-weapon").filter({ hasText: "w_ar_carbinerifle ·" }).getByRole("checkbox").check();
  await dialog.locator("button").last().click();
  await page.waitForFunction(async () => (await window.__TAURI_INTERNALS__.invoke("project_info"))?.items > 0, null, { timeout: 60000 });
  await delay(1500);
  const items = (await invoke("list_items", { filter: {}, offset: 0, limit: 50 })).rows;
  const weapon = items.find((i) => i.name === "w_ar_carbinerifle");
  assert(weapon?.hasModel && weapon.textureCount, "weapon with model and texture");
  await shot("weapons");

  const problems = await invoke("list_issues", { filter: {}, offset: 0, limit: 50 });
  console.log(problems.rows.map((i) => `${i.severity} ${i.code} ${i.message}`.slice(0, 160)).join("\n"));

  // The untouched originals as a FiveM resource; later one of two merge sources.
  const source = (await invoke("list_sources"))[0].rootPath;
  const original = await job(await invoke("start_merge_scan", { paths: [source] }));
  const request = (output, scan = original) => ({ scanId: scan.id, picks: {}, skip: [], fillHi: true, output });
  const built = await job(await invoke("start_merge", { request: request({ kind: "resource", folder: dir, name: "test_skins" }) }));
  assert((await stat(join(dir, "test_skins", "fxmanifest.lua"))).size > 0);
  assert(built.written > 0);

  // Design view: text on the model, saved into both texture files.
  const detail = await invoke("get_item", { id: weapon.id });
  assert.equal(detail.variations.length, 2, "normal and close-up texture");
  await page.locator(".gallery-open").filter({ hasText: /Carbinerifle\s*Sturmgewehr|Carbinerifle\s*Assault/ }).first().click();
  await page.locator(".model-canvas canvas").waitFor();
  await delay(2500);
  await shot("preview");
  await page.getByRole("button", { name: /Logo oder Text|Logo or text/ }).first().click();
  await page.locator('.layer-editor[data-ready="true"] .model-canvas canvas').waitFor();
  await page.getByRole("button", { name: "Text", exact: true }).click();
  await page.getByRole("textbox", { name: "Text" }).fill("STAR");
  await page.locator(".model-frame polygon").waitFor({ state: "attached" });
  await delay(1500);
  await shot("design");
  const before = detail.variations.map((v) => v.file.hash);
  await page.getByRole("button", { name: /^(Speichern|Save)$/ }).click();
  await page.locator(".layer-editor").waitFor({ state: "detached", timeout: 60000 });
  await delay(2500);
  await shot("designed");
  const after = await invoke("get_item", { id: weapon.id });
  after.variations.forEach((v, i) => assert.notEqual(v.file.hash, before[i], v.file.fileName + " changed"));

  // Merge the project folder into a resource and an RPF.
  await go("builder");
  // The interface: two sources with different versions of the same textures.
  await page.evaluate((paths) => window.__TAURI_INTERNALS__.invoke("plugin:event|emit",
    { event: "tauri://drag-drop", payload: { paths, position: { x: 600, y: 300 } } }), [source, join(dir, "test_skins")]);
  await page.locator(".merge-row").first().waitFor({ timeout: 30000 });
  await delay(1000);
  await shot("merge-ui");
  const scan = await job(await invoke("start_merge_scan", { paths: [join(dir, "test_skins"), source] }));
  assert.equal(scan.files.filter((f) => f.conflict).length, 2, "the designed textures differ, nothing else");
  const rpf = join(dir, "skins.rpf");
  await job(await invoke("start_merge", { request: request({ kind: "rpf", path: rpf }, scan) }));

  // Explorer: the texture opens in the studio and the archive offers undo.
  await page.evaluate((path) => localStorage.setItem("rpf.recent", JSON.stringify([path])), rpf);
  await go("rpf");
  await shot("rpf-start");
  await page.getByText("skins.rpf", { exact: true }).click();
  await page.locator(".rpf-row").first().waitFor();
  await page.getByRole("searchbox").fill("carbinerifle");
  await page.locator(".rpf-row").filter({ hasText: "carbinerifle.ytd" }).first().click();
  await shot("rpf");
  await page.getByRole("button", { name: /Textur bearbeiten|Edit texture/ }).click();
  await page.getByRole("button", { name: /Zurück zum Archiv|Back to the archive/ }).waitFor();
  await delay(1500);
  await shot("studio");

  await go("showroom");
  await page.locator(".showroom-stage canvas").waitFor();
  await page.locator(".showroom-pick .gallery-open").first().click();
  await page.locator(".showroom-pick .gallery-open").first().click();
  await delay(5000);
  await shot("showroom");
  await page.getByRole("tab", { name: /Produktbilder|Product/ }).click();
  await page.locator(".outfit-choice:enabled").first().click();
  await page.locator(".marketing-preview img[data-request]:not([data-request=''])").waitFor({ timeout: 30000 });
  await shot("marketing");
  for (const name of ["textures", "validation", "integrations", "settings", "projects"]) {
    const nav = page.locator(name === "projects" ? ".active-project" : `.nav-item[data-page="${name}"]`);
    await nav.click();
    await delay(900);
    await shot(name);
  }
  assert.deepEqual(errors, []);
  console.log("ok");
} finally {
  console.log(errors.slice(0, 5));
  await invoke("close_project").catch(() => {});
  await rm(dir, { recursive: true, force: true }).catch(() => {});
  await browser.close();
}
