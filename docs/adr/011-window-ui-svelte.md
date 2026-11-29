# ADR 011 — The window's UI is Svelte with TypeScript

- **Status:** Accepted
- **Date:** 2026-11-29
- **Deciders:** Maintainer

## Context

The Bridge window (`apps/bridge/ui`) is about 60 lines of static HTML / JS without a build
step — enough for a status page. The desktop plan turns it into a workspace: a grid of
thousands of Previews, a loupe, a compare view, per-photo status, job progress. Options were
plain HTML / JS (gets hard at that size), React (largest ecosystem, more weight), Svelte, or
a pure-Rust UI (Slint, egui, Dioxus: one language, but thin on image grids and compare
widgets).

## Decision

The window is built with **Svelte 5 and TypeScript**, bundled by Vite, in Tauri's webview.
The UI only displays and asks: all logic stays in Rust, and the window talks to the Bridge's
local API like the Lightroom plugin does, so the two never disagree. Long lists use a
virtualised grid.

## Consequences / trade-offs

- Positive: small bundles, little boilerplate, readable components; the wireframes map
  directly onto it.
- Negative / risks: a Node toolchain joins the build (CI and contributors); the local API
  must be designed for a UI, not only for the plugin (contract first, `plugin-bridge-api.yaml`).
