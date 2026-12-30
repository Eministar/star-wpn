// Typed wrappers around the Tauri commands exposed by src-tauri/src/lib.rs.
import { save as saveDialog, type SaveDialogOptions } from "@tauri-apps/plugin-dialog";
import { invoke } from "@tauri-apps/api/core";

export interface ApiError {
  code: string;
  message: string;
}

export function errorMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as ApiError).message);
  return String(e);
}

export interface AppInfo {
  quickPath?: string | null;
  mcpView?: boolean;
  version: string;
  dataDir: string;
  logsDir: string;
  defaultProjectsDir: string;
  accentColor: string | null;
  saveFilters: boolean;
}

export interface Settings {
  language: "system" | "de" | "en";
  theme: "system" | "light" | "dark";
  workerThreads: number;
  maxTextureSize: number;
  autoBackupHours: number;
  backupsToKeep: number;
  projectsDir: string | null;
  gtaDir: string | null;
  watchSources: boolean;
  thumbnailCacheMib: number;
  mcp: McpSettings;
}

export type McpPermission = "read" | "edit" | "full";

export interface McpSettings {
  httpEnabled: boolean;
  port: number;
  allowNetwork: boolean;
  requireToken: boolean;
  token: string;
  permission: McpPermission;
  allowedFolders: string[];
  liveView: boolean;
}

export interface McpSession {
  id: string;
  transport: string;
  clientName: string | null;
  clientVersion: string | null;
  protocolVersion: string;
  startedAt: string;
  lastSeen: string;
  calls: number;
}

export interface McpStatus {
  enabled: boolean;
  running: boolean;
  url: string | null;
  port: number;
  error: string | null;
  permission: McpPermission;
  allowNetwork: boolean;
  requireToken: boolean;
  hasToken: boolean;
  requests: number;
  startedAt: string | null;
  sessions: McpSession[];
  toolCount: number;
  toolsByLevel: Record<McpPermission, number>;
  exePath: string;
  auditPath: string;
  logPath: string;
  protocolVersions: string[];
  allowedRoots: string[];
}

export interface McpTool {
  name: string;
  title: string;
  description: string;
  level: McpPermission;
  readOnly: boolean;
  destructive: boolean;
  available: boolean;
}

export interface McpAuditEntry {
  ts: string;
  pid: number;
  event: string;
  transport: string;
  session: string;
  client: string | null;
  tool?: string;
  level?: McpPermission;
  ok?: boolean;
  error?: string | null;
  ms?: number;
  args?: unknown;
  detail?: string;
  /** Links the start of a tool with its end. */
  call?: string;
  title?: string;
  project?: string | null;
}

export interface LiveElement {
  kind: "image" | "text" | "rect" | "ellipse";
  path?: string; text?: string; color?: string; font?: string;
  view?: "front" | "back" | "left" | "right";
  x?: number; y?: number; width?: number; angle?: number; opacity?: number;
}
export interface LiveRequest {
  id: string; project: string; itemId: number; modelId: number; variantId: number; file: string; elements: LiveElement[];
}

export interface McpClientConfig {
  id: string;
  name: string;
  transport: "stdio" | "http";
  target: string;
  language: string;
  snippet: string;
  note: string;
}

export interface McpTestStep {
  name: string;
  ok: boolean;
  detail: string;
  ms: number;
}

export interface RecentProject {
  path: string;
  name: string;
  lastOpened: string;
  exists: boolean;
}

export interface ProjectInfo {
  id: string;
  name: string;
  path: string;
  createdAt: string;
  updatedAt: string;
  sources: number;
  files: number;
  items: number;
  textureFiles: number;
  drawableFiles: number;
  issues: [number, number, number, number, number];
  indexedBytes: number;
  databaseBytes: number;
  lastImport: string | null;
  lastValidation: string | null;
}

export interface BackupInfo {
  fileName: string;
  createdAt: string;
  reason: string;
  bytes: number;
}

export type JobStatus = "running" | "completed" | "failed" | "cancelled";

export interface JobInfo {
  id: number;
  kind: string;
  title: string;
  status: JobStatus;
  phase: string;
  done: number;
  total: number;
  error: string | null;
  result: any;
  startedAt: string;
  finishedAt: string | null;
}

export interface SyncLinkInfo {
  id: string;
  name: string;
  local: string;
  remote: string;
  lastSync: string | null;
  trackedFiles: number;
}

export type SyncAction = "inSync" | "download" | "deleteLocal" | "upload" | "deleteRemote" | "conflict";

export interface SyncEntry {
  path: string;
  action: SyncAction;
  local: { size: number; mtime: number } | null;
  remote: { size: number; mtime: number } | null;
  tracked: boolean;
}

export interface SyncStatus {
  link: SyncLinkInfo;
  checkedAt: string;
  fingerprint: string;
  inSync: number;
  pull: number;
  push: number;
  conflicts: number;
  pullBytes: number;
  pushBytes: number;
  remoteLockedBy: string | null;
  entries: SyncEntry[];
}

export interface SyncProgress {
  phase: "scanLocal" | "scanRemote" | "hash" | "compare";
  localFiles: number;
  remoteFiles: number;
  done: number;
  total: number;
  bytesRead: number;
  current: string | null;
}

export interface SyncSummary {
  linkId: string;
  name: string;
  pull: number;
  push: number;
  conflicts: number;
  fingerprint: string;
  error: string | null;
}

export interface Page<T> {
  total: number;
  offset: number;
  rows: T[];
}

export interface ItemFilter {
  order?: string;
  search?: string;
  category?: string;
  kind?: string;
  weapon?: string;
  sourceId?: number;
  withIssues?: boolean;
}

export interface ItemRow {
  id: number;
  sourceId: number;
  sourceName: string;
  name: string;
  /** The weapon it belongs to: `w_ar_carbinerifle` for its magazine, too. */
  weapon: string;
  category: string;
  kind: "weapon" | "component" | "other";
  label: string | null;
  hasModel: boolean;
  textureCount: number;
  favorite: boolean;
  tags: string[];
  issueCount: number;
  worstSeverity: number | null;
}

export interface FileRow {
  id: number;
  sourceId: number;
  absPath: string;
  relPath: string;
  fileName: string;
  ext: string;
  size: number;
  hash: string | null;
  inStream: boolean;
  rscVersion: number | null;
  parseOk: boolean;
  parseError: string | null;
  role: string | null;
  /** Close-up version (`_hi.ydr`, `+hi.ytd`). */
  hi: boolean;
  itemId: number | null;
}

export interface InnerTexture {
  name: string;
  width: number;
  height: number;
  format: string;
  compressed: boolean;
  levels: number;
  dataSize: number | null;
}

export interface IssueRow {
  id: number;
  severity: number;
  code: string;
  params: Record<string, any>;
  message: string;
  suggestion: string;
  itemId: number | null;
  fileIds: number[];
}

export interface ItemDetail {
  item: ItemRow;
  drawables: FileRow[];
  variations: { file: FileRow; textures: InnerTexture[] }[];
  issues: IssueRow[];
  /** Preview id of the game's own model, if the project has none. */
  gameModel: number | null;
}

export type TextureChannel = "rgba" | "rgb" | "alpha" | "red" | "green" | "blue";
export type ThumbnailMode = "auto" | "model" | "texture";
export interface PreviewDrawable {
  name: string;
  hash: number;
  lods: string[];
  hasSkinWeights: boolean;
  bones: { name: string; position: [number, number, number]; rotation: [number, number, number, number] }[];
}
export interface PreviewGeometry {
  lod: string;
  meshes: { vertices: string; indices: string; shader: number; hasUv: boolean }[];
  warnings: string[];
}
export interface PreviewMaterials {
  materials: { name: string; externalDiffuse?: string | null; diffuse: string | null; normal: string | null; specular: string | null;
    /** Tint palette; the diffuse alpha selects the column, the tint the row. */
    tint: string | null; renderBucket: number }[];
  images: Record<string, string>;
  warnings: string[];
}

export type TextureSort = "name" | "resolutionDesc" | "resolutionAsc" | "memoryDesc" | "memoryAsc" | "fileSizeDesc" | "fileSizeAsc";

export interface TextureFilter {
  sort?: TextureSort;
  search?: string;
  format?: string;
  problem?: string;
  maxSize?: number;
}

export interface TextureRow {
  textureId: number;
  fileId: number;
  fileName: string;
  absPath: string;
  itemId: number | null;
  name: string;
  width: number;
  height: number;
  format: string;
  compressed: boolean;
  levels: number;
  dataSize: number | null;
  fileSize: number;
}

export interface SourceRow {
  id: number;
  rootPath: string;
  resourceName: string;
  manifestKind: "fxmanifest" | "legacy" | "none";
  manifest: { fxVersion?: string; dataFiles: { kind: string; path: string }[] } | null;
  importedAt: string;
  files: number;
  items: number;
  bytes: number;
}

export interface IssueGroup {
  severity: number;
  code: string;
  count: number;
}

// ---- game, RPF archives and merging

export interface GameStatus {
  gtaDir: string | null;
  /** The archive keys are known, so the game's own files can be read. */
  unlocked: boolean;
  codewalker: string | null;
  modsLoader: boolean;
  fivemModsDir: string | null;
}
export interface GameWeapon { weapon: string; category: string; models: string[]; bytes: number }

export interface RpfEntry { name: string; path: string; kind: "folder" | "archive" | "file"; size: number; resourceVersion: number | null }
export interface RpfFolder { archive: string; folder: string; entries: RpfEntry[]; writeTo: string; original: boolean }
export type RpfAction =
  | { op: "add"; folder: string; files: string[] }
  | { op: "replace"; path: string; file: string }
  | { op: "delete"; paths: string[] }
  | { op: "rename"; path: string; name: string }
  | { op: "newFolder"; path: string };
export interface RpfHistoryEntry { id: string; archive: string; title: string; createdAt: string; files: number; undone: boolean; canUndo: boolean }

export interface MergeFile {
  key: string;
  kind: "model" | "texture" | "other" | "data";
  dataType: string | null;
  model: string | null;
  weapon: string | null;
  category: string | null;
  candidates: { source: number; path: string; size: number; hash: string }[];
  conflict: boolean;
}
export interface MergeScan {
  id: string;
  sources: { name: string; path: string; files: number }[];
  files: MergeFile[];
  warnings: string[];
}
export type MergeOutput =
  | { kind: "resource"; folder: string; name: string }
  | { kind: "fivemMod"; path: string }
  | { kind: "rpf"; path: string }
  | { kind: "game" };
export interface MergeRequest { scanId: string; picks: Record<string, number>; skip: string[]; fillHi: boolean; output: MergeOutput }
export interface MergePlan {
  target: string;
  entries: { key: string; source: string; target: string; action: "new" | "replace" | "same"; size: number }[];
  warnings: string[];
  bytes: number;
}
export interface MergeResult { target: string; written: number; unchanged: number; undo: { change: string } | { rpf: string[] } | null }

export type Profile = "quality" | "balanced" | "small";
export type TexFormat = "Dxt1" | "Dxt5" | "Ati2" | "Bc7" | "A8R8G8B8";

export interface EncodeOptions {
  profile: Profile;
  format: TexFormat | null;
  maxEdge: number | null;
  powerOfTwo: boolean;
  mipmaps: boolean;
  recompressDds: boolean;
  usage: number;
}

export const defaultEncodeOptions: EncodeOptions = {
  profile: "balanced",
  format: null,
  maxEdge: null,
  powerOfTwo: true,
  mipmaps: true,
  recompressDds: false,
  usage: 0x14,
};

export interface EncodeReport {
  sourceWidth: number;
  sourceHeight: number;
  width: number;
  height: number;
  format: unknown;
  levels: number;
  bytes: number;
  hasAlpha: boolean;
  psnr: number | null;
  copied: boolean;
  notes: string[];
}

export interface StudioTexture {
  contentHash: string;
  index: number;
  name: string;
  width: number;
  height: number;
  format: unknown;
  formatName: string;
  levels: number;
  bytes: number;
  usage: number;
  hints: string[];
}

export interface StudioInfo {
  path: string | null;
  textures: StudioTexture[];
  totalBytes: number;
  dirty: boolean;
  canUndo: boolean;
}

export interface ConvertedFile {
  source: string;
  output: string | null;
  report: EncodeReport | null;
  error: string | null;
}

// ---- transactional changes

export interface FileOp {
  op: "create" | "modify" | "copy" | "move" | "delete";
  path?: string;
  from?: string;
  to?: string;
  size: number;
}
export interface ChangeHistoryEntry {
  backupDir: string;
  createdAt: string;
  title: string;
  kind: string;
  ops: number;
  completed: boolean;
}

export const api = {
  weaponTextureView: (fileId: number, index: number, mip: number, channel: TextureChannel, edge?: number, output?: string) =>
    invoke<string>("weapon_texture_view", { fileId, index, mip, channel, edge, output }),
  weaponTextureMetadata: (fileId: number) => invoke<InnerTexture[]>("weapon_texture_metadata", { fileId }),
  weaponModelInfo: (fileId: number) => invoke<PreviewDrawable[]>("weapon_model_info", { fileId }),
  weaponModelGeometry: (fileId: number, drawable: number, lod: string) =>
    invoke<PreviewGeometry>("weapon_model_geometry", { fileId, drawable, lod }),
  weaponModelTextures: (fileId: number, drawable: number, variant?: number, edge?: number) =>
    invoke<PreviewMaterials>("weapon_model_textures", { fileId, drawable, variant, edge }),
  weaponThumbnail: (itemId: number, mode: ThumbnailMode, variant?: number) =>
    invoke<{ url: string; kind: "model" | "texture" | "custom" }>("weapon_thumbnail", { itemId, mode, variant }),
  regenerateThumbnails: () => invoke<void>("regenerate_thumbnails"),
  openWeaponPreview: (itemId: number) => invoke<void>("open_weapon_preview", { itemId }),
  savePreviewPng: (path: string, png: number[]) => invoke<void>("save_preview_png", { path, png }),
  appInfo: () => invoke<AppInfo>("app_info"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  recentProjects: () => invoke<RecentProject[]>("recent_projects"),
  forgetRecent: (path: string) => invoke<void>("forget_recent", { path }),
  /** Opens an existing folder in Explorer or Finder (folders only, never files). */
  openFolder: (path: string) => invoke<void>("open_folder", { path }),
  safePlan:(id:string, resolve:string[],probe:boolean)=>invoke<{digest:string;phase:string;added:string[];removed:string[];replaced:string[];hardlinks:boolean|null;history:string[]}>("safe_plan",{id,resolve,probe}),
  safeStage:(id:string,resolve:string[],digest:string)=>invoke<number>("safe_stage",{id,resolve,digest}),
  syncLinks: () => invoke<SyncLinkInfo[]>("sync_links"),
  syncAddLink: (name: string, local: string, remote: string) =>
    invoke<SyncLinkInfo>("sync_add_link", { name, local, remote }),
  syncRemoveLink: (id: string) => invoke<void>("sync_remove_link", { id }),
  syncStatus: (id: string) => invoke<SyncStatus>("sync_status", { id }),
  syncCancel: (id: string) => invoke<void>("sync_cancel", { id }),
  startSync: (request: { linkId: string; direction: "pull" | "push"; fingerprint: string; resolve: string[] }) =>
    invoke<number>("start_sync", { request }),
  createProject: (name: string, parent?: string) =>
    invoke<ProjectInfo>("create_project", { name, parent: parent ?? null }),
  launchPreview: (path: string) => invoke<void>("quick_launch", { path }),
  openProject: (path: string) => invoke<ProjectInfo>("open_project", { path }),
  closeProject: () => invoke<void>("close_project"),
  projectInfo: () => invoke<ProjectInfo | null>("project_info"),
  renameProject: (name: string) => invoke<ProjectInfo>("rename_project", { name }),
  duplicateProject: (name: string) => invoke<string>("duplicate_project", { name }),
  listBackups: () => invoke<BackupInfo[]>("list_backups"),
  createBackup: () => invoke<BackupInfo>("create_backup"),
  restoreBackup: (fileName: string) => invoke<ProjectInfo>("restore_backup", { fileName }),
  startImport: (paths: string[]) => invoke<number>("start_import", { paths }),
  startValidation: () => invoke<number>("start_validation"),
  listJobs: () => invoke<JobInfo[]>("list_jobs"),
  cancelJob: (id: number) => invoke<boolean>("cancel_job", { id }),
  listItems: (filter: ItemFilter, offset: number, limit: number) =>
    invoke<Page<ItemRow>>("list_items", { filter, offset, limit }),
  getItem: (id: number) => invoke<ItemDetail>("get_item", { id }),
  setItemLabel: (id: number, label: string | null) => invoke<void>("set_item_label", { id, label }),
  listTextures: (filter: TextureFilter, offset: number, limit: number) =>
    invoke<Page<TextureRow>>("list_textures", { filter, offset, limit }),
  textureFormats: () => invoke<[string, number][]>("texture_formats"),
  listSources: () => invoke<SourceRow[]>("list_sources"),
  removeSource: (id: number) => invoke<void>("remove_source", { id }),
  listIssues: (severity: number | null, code: string | null, offset: number, limit: number) =>
    invoke<Page<IssueRow>>("list_issues", { severity, code, offset, limit }),
  issueGroups: () => invoke<IssueGroup[]>("issue_groups"),
  filePath: (id: number) => invoke<string>("file_path", { id }),
  studioOpen: (path: string | null) => invoke<StudioInfo>("studio_open", { path }),
  studioClose: () => invoke<void>("studio_close"),
  studioInfo: () => invoke<StudioInfo | null>("studio_info"),
  studioPreview: (index: number, maxEdge: number) => invoke<string>("studio_preview", { index, maxEdge }),
  studioAdd: (files: string[], options: EncodeOptions) => invoke<EncodeReport[]>("studio_add", { files, options }),
  studioReplace: (index: number, file: string, options: EncodeOptions) =>
    invoke<EncodeReport>("studio_replace", { index, file, options }),
  studioRecompress: (indices: number[], options: EncodeOptions) =>
    invoke<[number, EncodeReport][]>("studio_recompress", { indices, options }),
  studioRename: (index: number, name: string) => invoke<void>("studio_rename", { index, name }),
  studioRemove: (index: number) => invoke<void>("studio_remove", { index }),
  studioUndo: () => invoke<boolean>("studio_undo"),
  studioExport: (index: number, path: string) => invoke<void>("studio_export", { index, path }),
  /** Makes the tint palettes white, so skins keep their own colours. Returns the number of palettes. */
  studioNeutralTint: () => invoke<number>("studio_neutral_tint"),
  /** A finished design as a private file for startSkin. */
  stageDesign: (name: string, png: number[]) => invoke<string>("stage_design", { name, png }),
  /** Puts a picture or .ytd onto a weapon's texture file, both detail levels, undoable. */
  startSkin: (fileId: number, index: number, skin: string | null, neutralTint: boolean) =>
    invoke<number>("start_skin", { fileId, index, skin, neutralTint }),
  readImage: (path: string) => invoke<string>("read_image", { path }),
  studioSave: (path: string | null) =>
    invoke<{ path: string; bytes: number; backup: string | null; synced: string | null }>("studio_save", { path }),
  startConvert: (files: string[], outDir: string, options: EncodeOptions) =>
    invoke<number>("start_convert", { files, outDir, options }),
  stageTextures: (files: string[], options: EncodeOptions) => invoke<string[]>("stage_textures", { files, options }),
  gameStatus: () => invoke<GameStatus>("game_status"),
  /** Reads the archive keys from CodeWalker.Core.dll, once. */
  unlockGame: (codewalkerDll: string) => invoke<GameStatus>("unlock_game", { codewalkerDll }),
  gameWeapons: () => invoke<GameWeapon[]>("game_weapons"),
  startGameCopy: (models: string[]) => invoke<number>("start_game_copy", { models }),
  rpfList: (archive: string, folder: string) => invoke<RpfFolder>("rpf_list", { archive, folder }),
  rpfSearch: (archive: string, query: string) => invoke<RpfEntry[]>("rpf_search", { archive, query }),
  rpfCreate: (archive: string) => invoke<void>("rpf_create", { archive }),
  startRpfExtract: (archive: string, paths: string[], target: string) => invoke<number>("start_rpf_extract", { archive, paths, target }),
  startRpfAction: (archive: string, action: RpfAction) => invoke<number>("start_rpf_action", { archive, action }),
  rpfHistory: () => invoke<RpfHistoryEntry[]>("rpf_history"),
  startRpfUndo: (ids: string[]) => invoke<number>("start_rpf_undo", { ids }),
  rpfOpenTexture: (archive: string, inner: string) => invoke<string>("rpf_open_texture", { archive, inner }),
  startMergeScan: (paths: string[]) => invoke<number>("start_merge_scan", { paths }),
  planMerge: (request: MergeRequest) => invoke<MergePlan>("plan_merge", { request }),
  startMerge: (request: MergeRequest) => invoke<number>("start_merge", { request }),
  planFixes: (level: FixLevel) => invoke<FixPlan>("plan_fixes", { level }),
  startFixes: (plan: FixPlan) => invoke<number>("start_fixes", { plan }),
  watchStatus: () => invoke<{ enabled: boolean; active: boolean; folders: number }>("watch_status"),
  exportReport: (path: string) => invoke<void>("export_report", { path }),
  fixHistory: () => invoke<FixHistoryEntry[]>("fix_history"),
  startUndoFixes: (backupDir: string) => invoke<number>("start_undo_fixes", { backupDir }),
  changeHistory: (kind?: string) => invoke<ChangeHistoryEntry[]>("change_history", { kind: kind ?? null }),
  startUndoChange: (backupDir: string) => invoke<number>("start_undo_change", { backupDir }),
  mcpStatus: () => invoke<McpStatus>("mcp_status"),
  mcpTools: () => invoke<McpTool[]>("mcp_tools"),
  mcpLive: (seen: number) => invoke<{ size: number; steps: McpAuditEntry[] | null; request: LiveRequest | null }>("mcp_live", { seen }),
  mcpLiveAnswer: (id: string, answer: unknown) => invoke<void>("mcp_live_answer", { id, answer }),
  mcpAudit: (lines: number) => invoke<McpAuditEntry[]>("mcp_audit", { lines }),
  mcpGenerateToken: () => invoke<string>("mcp_generate_token"),
  mcpClientConfigs: () => invoke<McpClientConfig[]>("mcp_client_configs"),
  mcpCloseSession: (id: string) => invoke<void>("mcp_close_session", { id }),
  mcpTest: (transport: "http" | "stdio") => invoke<McpTestStep[]>("mcp_test", { transport }),
};

/** Waits until a job has ended. The app itself reports failures. */
export async function finishedJob(id: number): Promise<JobInfo> {
  for (;;) {
    const job = (await api.listJobs()).find((j) => j.id === id);
    if (!job) throw new Error(`Job ${id}`);
    if (job.status !== "running") return job;
    await new Promise((r) => setTimeout(r, 200));
  }
}

// ---- automatic fixes

export type FixLevel = "safe" | "standard" | "maximum";
export type TextureChange =
  | { mode: "addMipmaps" }
  | { mode: "reencode"; format: string; max_edge: number; power_of_two: boolean };
export interface TextureFix {
  texture: string;
  issues: string[];
  width: number;
  height: number;
  format: string;
  levels: number;
  change: TextureChange;
  result: string;
  lossy: boolean;
}
export interface FixAction {
  fileId: number;
  path: string;
  fileName: string;
  sourceRoot: string;
  size: number;
  mtime: number;
  sourceHash: string;
  textures: TextureFix[];
  lossy: boolean;
}
export interface FixPlan {
  level: FixLevel;
  maxTextureSize: number;
  actions: FixAction[];
  notFixed: { code: string; count: number; reason: string }[];
  textureCount: number;
  lossyCount: number;
}
export interface FixHistoryEntry {
  backupDir: string;
  createdAt: string;
  level: FixLevel;
  files: number;
  failed: number;
}

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v < 10 ? 1 : 0)} ${units[i]}`;
}

/** What the model viewer needs of a file; also describes a model read from the game. */
export type ModelFile = Pick<FileRow, "id" | "hash" | "fileName">;
/** The item's models, or the game's own one if the project only has textures. */
export const modelFiles = (d: ItemDetail): ModelFile[] =>
  d.drawables.length || d.gameModel === null ? d.drawables : [{ id: d.gameModel, hash: null, fileName: d.item.name + ".ydr" }];

export const itemName = (i: Pick<ItemRow, "name">) => i.name;

/** The texture a design belongs on: the one the model uses as its main colour, else the largest colour map. */
export function mainTexture(textures: StudioTexture[], maps?: PreviewMaterials): StudioTexture | undefined {
  const names = new Set(maps?.materials.map((m) => m.externalDiffuse?.toLowerCase()));
  const area = (t: StudioTexture) => t.width * t.height;
  const colour = textures.filter((t) => !/_(n|nm|s|spec|normal|dpal)$|decal/i.test(t.name));
  const used = colour.filter((t) => names.has(t.name.toLowerCase()));
  return [...(used.length ? used : colour.length ? colour : textures)].sort((a, b) => area(b) - area(a))[0];
}

/** Save dialog; without file type filters on systems that cannot show them. */
export async function save(options: SaveDialogOptions): Promise<string | null> {
  const { saveFilters } = await api.appInfo();
  return saveDialog(saveFilters ? options : { ...options, filters: undefined });
}
