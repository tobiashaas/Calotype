<script lang="ts">
  // Shoots = folders of the open Lightroom catalog that hold photos, read through the plugin
  // channel. Per-Shoot status (new / culled / applied / finished) and the Shoot view follow.
  import { HugeiconsIcon } from "@hugeicons/svelte";
  import { Folder01Icon, RefreshIcon } from "@hugeicons/core-free-icons";
  import { api, type Folder } from "../lib/api";
  import { t } from "../lib/strings";

  let { lightroom }: { lightroom: boolean } = $props();

  let folders = $state<Folder[] | null>(null);
  let catalog = $state("");
  let loading = $state(false);
  let tried = false; // load once by itself; after that only on "Neu laden"
  let error = $state<string | null>(null);

  const shoots = $derived((folders ?? []).filter((f) => f.photos > 0));

  /** The folder's parent path, shown under its name ("D:\Fotos\2026"). */
  function where(f: Folder): string {
    const cut = Math.max(f.path.lastIndexOf("\\"), f.path.lastIndexOf("/"));
    return cut > 0 ? f.path.slice(0, cut) : "";
  }

  async function load() {
    tried = true;
    loading = true;
    try {
      const r = await api.folders();
      folders = r.folders;
      catalog = r.catalog;
      error = null;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  // Read once Lightroom is there.
  $effect(() => {
    if (lightroom && !tried) load();
  });
</script>

<section>
  <div class="head">
    <div>
      <h1>{t.shoots.title}</h1>
      <p class="lead">{t.shoots.lead}</p>
    </div>
    {#if lightroom}
      <button class="ghost" onclick={load} disabled={loading}>
        <HugeiconsIcon icon={RefreshIcon} size={16} />
        {t.shoots.reload}
      </button>
    {/if}
  </div>

  {#if !lightroom}
    <p class="note">{t.shoots.noLightroom}</p>
  {:else if error}
    <p class="error" role="alert">{t.error}: {error}</p>
  {:else if folders === null}
    <p class="note">{t.shoots.loading}</p>
  {:else if shoots.length === 0}
    <p class="note">{t.shoots.empty}</p>
  {:else}
    <p class="catalog">{t.shoots.catalog}: {catalog}</p>
    <ul>
      {#each shoots as f (f.path)}
        <li>
          <span class="icon"><HugeiconsIcon icon={Folder01Icon} size={20} /></span>
          <div class="text">
            <h2>{f.name}</h2>
            <p class="where" title={f.path}>{where(f)}</p>
          </div>
          <span class="count">{t.shoots.photos(f.photos)}</span>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  section { max-width: 1100px; }
  .head { display: flex; flex-wrap: wrap; align-items: flex-start; justify-content: space-between; gap: var(--gap); }
  h1 { font-size: 22px; }
  .lead { color: var(--text-dim); margin: 6px 0 24px; }
  .ghost {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 12px;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-dim);
  }
  .ghost:hover:not(:disabled) { color: var(--text); background: var(--surface-2); }
  .ghost:disabled { opacity: 0.5; cursor: default; }
  .catalog { margin: 0 0 12px; color: var(--text-faint); font-size: 12px; word-break: break-all; }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 10px;
  }
  @media (width >= 900px) {
    ul { grid-template-columns: repeat(auto-fill, minmax(min(100%, 320px), 1fr)); }
  }
  li {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto;
    align-items: center;
    gap: 12px;
    padding: 14px 16px;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--radius);
  }
  .icon { color: var(--accent); display: grid; }
  h2 { font-size: 15px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .where { margin: 2px 0 0; color: var(--text-faint); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .count { color: var(--text-dim); font-size: 13px; white-space: nowrap; }
  .note {
    padding: 16px;
    border: 1px dashed var(--line);
    border-radius: var(--radius);
    color: var(--text-faint);
  }
  .error { color: var(--bad); }
</style>
