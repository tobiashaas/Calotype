// The Bridge's local API, as the Lightroom plugin uses it (ADR 011): the window only asks and
// displays; every decision stays in Rust. Address and token come from the Tauri shell.
import { invoke } from "@tauri-apps/api/core";

export interface Status {
  version: string;
  port: number;
  engine: "local" | "remote";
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
}

interface Endpoint {
  url: string;
  token: string;
}

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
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
    throw new ApiError(resp.status, data?.detail ?? data?.error ?? `HTTP ${resp.status}`);
  }
  return data as T;
}

export const api = {
  status: () => call<Status>("GET", "/v1/status"),
  profiles: () => call<Profile[]>("GET", "/v1/profiles"),
  renameProfile: (id: string, name: string) =>
    call<Profile>("PATCH", `/v1/profiles/${id}`, { schema_version: "profile-update-v1", name }),
  deleteProfile: (id: string) => call<null>("DELETE", `/v1/profiles/${id}`),
};
