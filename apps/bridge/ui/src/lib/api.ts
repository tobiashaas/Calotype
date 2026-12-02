// The Bridge's local API, as the Lightroom plugin uses it (ADR 011): the window only asks and
// displays; every decision stays in Rust. Address and token come from the Tauri shell.
import { t } from "./strings";
import { invoke } from "@tauri-apps/api/core";

export interface Status {
  version: string;
  port: number;
  engine: "local" | "remote";
  /** The Lightroom plugin is connected (polled within the last seconds). */
  lightroom: boolean;
  api_base_url: string;
  api_reachable: boolean;
  data_dir: string;
  photos: [string, number][];
  jobs: [string, number][];
}

export interface Marker {
  kind: "none" | "label" | "rating";
  value?: string;
  min?: number;
}

export interface Profile {
  profile_id: string;
  name: string;
  genre: string;
  format_type: string;
  color_type: string;
  status: "draft" | "training" | "ready" | "failed";
  version: number;
  failure_reason: string | null;
  accepted_marker: Marker | null;
  /** Photos the profile learned from (local engine; absent on the server engine). */
  learned_photos?: number | null;
  maturity?: Maturity | null;
}

/** How far a Profile has learned its look — stages measured by the Bridge (maturity.rs). */
export interface Maturity {
  stage: "learning" | "usable" | "good" | "mature";
  learned: number;
  next_at: number | null;
  next_stage: Maturity["stage"] | null;
  /** [photo count, stage] where the stages between the first and the last begin. */
  marks: [number, Maturity["stage"]][];
  mature_at: number;
  retrain_every: number;
}

/** A folder of the open catalog (plugin command `folders`). */
export interface Folder {
  /** Numbered per answer (1 …); the path is the folder's stable key. */
  id: number;
  parent: number | null;
  depth: number;
  name: string;
  path: string;
  photos: number;
}

/** A Photo's state, decided by the Bridge (ADR 013 update): never computed in the window. */
export type PhotoState = "open" | "applied" | "accepted" | "corrected" | "unsupported";

/** Why a Photo teaches a Profile nothing (the learning plan). */
export type Skip = "still_calotypes" | "no_slider" | "other_format" | "not_prepared";

/** What a Profile would learn from a Shoot: the rule training uses. */
export interface LearningPlan {
  profile_id: string;
  photos: { uuid: string; skip: Skip | null }[];
  learns: number;
  skipped: Partial<Record<Skip, number>>;
}

/** A Shoot's Finish, kept by the Bridge: which Profile learned from it, through which job. */
export interface Finished {
  path: string;
  /** Seconds since 1970. */
  finished_at: number;
  profile_id: string;
  job_id: string;
  /** How many Photos teach the Profile. */
  learned: number;
}

/** A job in the Bridge (train, edit): its state and, when it failed, why. */
export interface Job {
  job_id: string;
  status: "waiting_for_photos" | "queued" | "running" | "completed" | "failed" | string;
  last_error: string | null;
  failure_code: string | null;
  profile_id: string | null;
}

/** A Photo of a Shoot with its state, as the Bridge reads it from the Shoot's Workspace. */
export interface ShootPhoto {
  uuid: string;
  name: string;
  copy_name: string | null;
  file_format: string;
  format_type: "raw" | "jpeg_tiff" | null;
  rating: number | null;
  pick_status: number | null;
  /** Lightroom's colour label name ("red", "green" …, "none"). */
  label: string | null;
  virtual_copy: boolean;
  captured: number | null;
  state: PhotoState;
  /** The profile of Calotype's latest result for it. */
  profile_id: string | null;
}

/** What Lightroom reported after applying (plugin command `apply`). */
export interface ApplyResult {
  ok: boolean;
  title?: string;
  text?: string;
  applied?: number;
  canceled?: boolean;
}

/** How far a running plugin command is, as Lightroom's own progress bar shows it. */
export interface Progress {
  done?: number;
  total?: number;
  caption?: string;
}

interface PluginCommand<T> {
  id: number;
  status: "pending" | "running" | "done";
  progress: Progress | null;
  ok: boolean | null;
  result: T | { error: string } | null;
}

interface Endpoint {
  url: string;
  token: string;
}

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
    /** The Bridge's failure code (e.g. lightroom_not_connected), when it sent one. */
    public code?: string,
  ) {
    super(message);
  }
}

let endpoint: Promise<Endpoint> | null = null;

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  endpoint ??= invoke<Endpoint>("bridge_endpoint");
  const { url, token } = await endpoint;
  const resp = await fetch(url + path, {
    method,
    headers: { "x-calotype-token": token, ...(body ? { "content-type": "application/json" } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await resp.text();
  const data = text ? JSON.parse(text) : null;
  if (!resp.ok) {
    // A failure code the window has a hint for is shown as that hint, in its language.
    const hint = data?.code ? t.failure[data.code] : undefined;
    throw new ApiError(resp.status, hint ?? data?.detail ?? data?.error ?? `HTTP ${resp.status}`, data?.code);
  }
  return data as T;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** A command for Lightroom through the plugin channel; waits for the plugin's answer. */
async function plugin<T>(
  command: string,
  args: object = {},
  timeoutMs = 60_000,
  onProgress?: (p: Progress) => void,
): Promise<T> {
  const sent = await call<PluginCommand<T>>("POST", "/v1/plugin/commands", { command, args });
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    await sleep(250);
    const cmd = await call<PluginCommand<T>>("GET", `/v1/plugin/commands/${sent.id}`);
    if (cmd.progress && onProgress) onProgress(cmd.progress);
    if (cmd.status === "done") {
      if (!cmd.ok) throw new ApiError(500, (cmd.result as { error: string } | null)?.error ?? "failed in Lightroom");
      return cmd.result as T;
    }
  }
  throw new ApiError(504, "Lightroom did not answer in time");
}

export const api = {
  folders: () => plugin<{ catalog: string; folders: Folder[] }>("folders"),
  /** A Shoot's Photos with their state; the Bridge asks the Workspace itself. */
  shoot: (path: string) =>
    call<{ path: string; photos: ShootPhoto[]; finished: Finished | null }>(
      "GET",
      `/v1/shoots/photos?path=${encodeURIComponent(path)}`,
    ),
  /** Finish a Shoot: the Bridge reads it once, plans and starts the training from that plan. */
  finishShoot: (path: string, profileId: string) =>
    call<Finished & { plan: LearningPlan }>("POST", "/v1/shoots/finish", { path, profile_id: profileId }),
  job: (id: string) => call<Job>("GET", `/v1/jobs/${id}`),
  /** The Shoots that live in folders on disk (ADR 014). */
  folderShoots: () => call<{ folders: string[] }>("GET", "/v1/shoots"),
  /** Add a folder on disk as a Shoot; its Photos are then read from the folder. */
  addFolderShoot: (path: string) => call<{ path: string }>("POST", "/v1/shoots", { path }),
  /** Apply on a folder Shoot: the Bridge computes and writes the sidecars. */
  applyFolderShoot: (path: string, options: { profile_id?: string; learn_from_edits?: boolean; overwrite?: boolean }) =>
    call<Job>("POST", "/v1/shoots/apply", { path, ...options }),
  /** Undo the last Apply on a folder Shoot. */
  undoFolderShoot: (path: string) => call<{ path: string; restored: number }>("POST", "/v1/shoots/undo", { path }),
  /** What a Profile would learn from a Shoot. */
  learningPlan: (path: string, profileId: string) =>
    call<LearningPlan>(
      "GET",
      `/v1/shoots/plan?path=${encodeURIComponent(path)}&profile_id=${encodeURIComponent(profileId)}`,
    ),
  thumbnails: (uuids: string[], size: number) =>
    plugin<{ thumbnails: Record<string, string> }>("thumbnails", { uuids, size }, 120_000),
  selectInLightroom: (uuids: string[]) => plugin<{ selected: number }>("select", { uuids }),
  apply: (profileId: string, uuids: string[], onProgress?: (p: Progress) => void) =>
    plugin<ApplyResult>("apply", { profile: profileId, uuids }, 3_600_000, onProgress),
  status: () => call<Status>("GET", "/v1/status"),
  profiles: () => call<Profile[]>("GET", "/v1/profiles"),
  renameProfile: (id: string, name: string) =>
    call<Profile>("PATCH", `/v1/profiles/${id}`, { schema_version: "profile-update-v1", name }),
  deleteProfile: (id: string) => call<null>("DELETE", `/v1/profiles/${id}`),
};
