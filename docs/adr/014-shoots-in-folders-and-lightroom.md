# ADR 014 — Shoots live in folders or Lightroom; no catalog format of our own

- **Status:** Accepted
- **Date:** 2026-11-30
- **Deciders:** Maintainer

## Context

Until now the window showed only the folders of the open Lightroom catalog. Photographers who
cull and edit before Lightroom (as with Aftershoot) want to pick a folder, or import from a
memory card (copy or move), work there, and hand the Shoot to Lightroom later. ADR 013 planned
the `Workspace` seam with a `FolderWorkspace` adapter, but for phase 8.

The question was where such a Shoot's Photos and edits live. One option was a Calotype catalog:
one file holding the Photos' state, imported into Lightroom later. The other was plain folders:
the files stay ordinary RAWs, the edits go into XMP sidecars, and Calotype only keeps an index.

## Decision

- **A Shoot is a folder.** Either a folder of the open Lightroom catalog, through
  `LightroomWorkspace` (the plugin channel), or a folder on disk, through `FolderWorkspace`
  (scan + XMP sidecars). There is **no Calotype catalog format**. The Bridge keeps a `shoots`
  table for both kinds: id, Workspace, path, name, Cover, Finish (date, Profile).
- **Getting Photos in:** *add* a folder where it is; *copy* or *move* it (first version: a
  folder picker, memory-card detection later) into a root folder from the settings, under
  `YYYY-MM-DD <shoot name>`, with an optional second backup copy. Moving copies the file first,
  checks size and SHA-256, and deletes the original only if the check passes. Files already in
  a Calotype Shoot (same name, size and capture time) are skipped and reported.
- **Folder Shoots are RAW only for now.** Lightroom reads no sidecar for JPEG / TIFF, so editing
  those would mean writing into the original. Other files are copied along but not edited.
- **Apply on a folder Shoot** is computed and written by the Bridge (XMP). The previous sidecar
  of every Photo is backed up per run, which gives the window an *undo* for the last run.
- **Hand-over to Lightroom:** the sidecars are the format. Lightroom's own "Add" import reads
  them, and a button *"In Lightroom übernehmen"* adds the folder through the plugin
  (`catalog:addPhoto`). From then on the Shoot's Workspace is **Lightroom**: Lightroom is the
  master and Calotype stops writing sidecars for it.
- **One list of Shoots** on the home page, both Workspaces together, each Shoot marked with its
  Workspace. There is no container term above Shoots: "Library" stays the shared archive of
  ADR 012, and "catalog" stays Lightroom's word.
- **Cover:** every Shoot card shows a Cover, chosen once at random from the Shoot's best Photos
  (pick flag or ≥ 4 stars, else any), kept, and re-rollable. The Bridge caches it: Lightroom's
  preview with the edits, or the camera preview for folder Shoots. It is refreshed when re-rolled
  and after an apply or Finish in that Shoot.
- **Previews in folder Shoots** are the RAW's embedded camera JPEG, marked as unedited, until the
  RAW renderer (phase 8) exists.
- `calotype-folder` uses the same `FolderWorkspace`. That leaves one rule for "written by
  Calotype" instead of the text match on `calotype:Profile=`.
- **Order** (supersedes the `Workspace` timing in ADR 013): Photo state and the learning plan in
  the Bridge, already over the `Workspace` seam; then folder Shoots (*add*); then *copy / move*;
  then *hand-over to Lightroom*. All of it belongs to phase 2, the first release.

## Consequences / trade-offs

- Positive: the files stay open to every program (Lightroom, Camera Raw, darktable reads XMP),
  nothing is locked into Calotype, and a Shoot can always be handed on. The `Workspace` seam
  gets its second real adapter now, so the window, folder mode and the command line share one
  model of Shoots and Photos.
- Negative / risks: two Workspaces mean every Shoot feature is built and tested twice (plugin
  channel and filesystem). A folder that also sits in a Lightroom catalog *without* the
  hand-over drifts: Lightroom does not re-read sidecars by itself. The window warns, and the
  hand-over is the supported path. The first release gets bigger.
- Not decided here: JPEG / TIFF in folder Shoots, memory-card detection, file renaming on
  import, and folder Shoots' culling (it comes with the culling port, phase 4).

## Update 2026-11-30 — which Lightroom catalog

- Lightroom has one catalog open at a time, and a plugin cannot open another. The plugin
  always works on the **open** catalog.
- A Lightroom Shoot is identified by the catalog's own id (`Adobe_storeProviderID` in the
  `.lrcat`) and the folder's id (`AgLibraryFolder.id_global`), not by paths. The Bridge reads both
  ids from the catalog file, because the SDK does not expose them. Moving the catalog or
  relinking a folder keeps Cover, Finish and the Profile. Paths are stored for display only and
  refreshed on every read. A copied catalog shares its id with the original, which is
  accepted.
- The Bridge remembers every catalog the plugin was connected to; "Katalog hinzufügen" adds an
  `.lrcat` it never saw. The home page shows the **open** catalog's Shoots live, with every
  action. It shows **other known catalogs read-only** (folders, photo counts, cached Covers,
  status) with the hint to open them in Lightroom to apply or Finish.
- **Who reads what:** the open catalog only through the plugin, because Lightroom holds it
  locked and writes to it. Closed catalogs are read directly from the file, read-only
  (`catalog.rs`). The Bridge never writes into a catalog; only Lightroom does, through the
  plugin.

