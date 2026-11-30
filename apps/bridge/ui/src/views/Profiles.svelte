<script lang="ts">
  // The photographer's Profiles: state, version, the marker for accepted photos; rename and
  // delete. Training and applying stay in Lightroom until the Shoots view arrives.
  import { HugeiconsIcon } from "@hugeicons/svelte";
  import { Edit02Icon, Delete02Icon } from "@hugeicons/core-free-icons";
  import { api, type Profile, type Marker } from "../lib/api";
  import { t } from "../lib/strings";
  import MaturityBar from "../lib/MaturityBar.svelte";

  let profiles: Profile[] = $state([]);
  let loaded = $state(false);
  let error: string | null = $state(null);
  let editing: string | null = $state(null);
  let draft = $state("");

  const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

  async function load() {
    try {
      // Usable ones first, then by name.
      const rank = (p: Profile) => (p.status === "ready" ? 0 : p.status === "failed" ? 2 : 1);
      profiles = (await api.profiles()).sort(
        (a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name, "de"),
      );
      error = null;
    } catch (e) {
      error = message(e);
    } finally {
      loaded = true;
    }
  }

  $effect(() => {
    load();
    const timer = setInterval(load, 5000);
    return () => clearInterval(timer);
  });

  function marker(m: Marker | null): string {
    if (!m || m.kind === "none") return t.profiles.marker.none;
    return m.kind === "label" ? t.profiles.marker.label(m.value ?? "") : t.profiles.marker.rating(m.min ?? 0);
  }

  function startRename(p: Profile) {
    editing = p.profile_id;
    draft = p.name;
  }

  async function saveRename(e: SubmitEvent, p: Profile) {
    e.preventDefault();
    const name = draft.trim();
    if (!name || name === p.name) {
      editing = null;
      return;
    }
    try {
      await api.renameProfile(p.profile_id, name);
      editing = null;
      await load();
    } catch (err) {
      error = message(err);
    }
  }

  async function remove(p: Profile) {
    if (!confirm(t.profiles.confirmDelete(p.name))) return;
    try {
      await api.deleteProfile(p.profile_id);
      await load();
    } catch (err) {
      error = message(err);
    }
  }
</script>

<section>
  <h1>{t.profiles.title}</h1>
  <p class="lead">{t.profiles.lead}</p>

  {#if error}
    <p class="error" role="alert">{t.error}: {error}</p>
  {/if}

  {#if loaded && profiles.length === 0 && !error}
    <p class="empty">{t.profiles.empty}</p>
  {/if}

  <ul>
    {#each profiles as p (p.profile_id)}
      <li>
        <div class="main">
          {#if editing === p.profile_id}
            <form onsubmit={(e) => saveRename(e, p)}>
              <!-- svelte-ignore a11y_autofocus -->
              <input
                bind:value={draft}
                maxlength="256"
                aria-label={t.profiles.rename}
                autofocus
                onkeydown={(e) => {
                  if (e.key === "Escape") editing = null;
                }}
              />
              <button type="submit" class="primary">{t.profiles.save}</button>
              <button type="button" onclick={() => (editing = null)}>{t.profiles.cancel}</button>
            </form>
          {:else}
            <h2>{p.name}</h2>
          {/if}
          <p class="meta">
            <span class="badge {p.status}">{t.profiles.state[p.status] ?? p.status}</span>
            {#if p.status === "ready"}<span>{t.profiles.version(p.version)}</span>{/if}
            <span>{marker(p.accepted_marker)}</span>
          </p>
          {#if p.maturity && p.status === "ready"}
            <div class="bar"><MaturityBar maturity={p.maturity} /></div>
          {/if}
          {#if p.status === "failed" && p.failure_reason}
            <p class="reason">{p.failure_reason}</p>
          {/if}
        </div>
        {#if editing !== p.profile_id}
          <div class="actions">
            <button class="icon" title={t.profiles.rename} aria-label={t.profiles.rename} onclick={() => startRename(p)}>
              <HugeiconsIcon icon={Edit02Icon} size={18} />
            </button>
            <button class="icon danger" title={t.profiles.delete} aria-label={t.profiles.delete} onclick={() => remove(p)}>
              <HugeiconsIcon icon={Delete02Icon} size={18} />
            </button>
          </div>
        {/if}
      </li>
    {/each}
  </ul>
</section>

<style>
  .bar { margin-top: 10px; max-width: 420px; }
  section { max-width: 880px; }
  h1 { font-size: 22px; }
  .lead { color: var(--text-dim); margin: 6px 0 24px; }
  ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 10px; }
  li {
    display: grid;
    grid-template-columns: 1fr auto;
    align-items: center;
    gap: var(--gap);
    padding: 16px 18px;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--radius);
  }
  h2 { font-size: 16px; }
  .meta { display: flex; flex-wrap: wrap; gap: 6px 14px; margin: 6px 0 0; color: var(--text-dim); font-size: 13px; }
  .reason { margin: 6px 0 0; color: var(--text-faint); font-size: 13px; }
  .badge { padding: 1px 8px; border-radius: 999px; background: var(--surface-2); color: var(--text-dim); }
  .badge.ready { color: var(--ok); }
  .badge.training, .badge.draft { color: var(--warn); }
  .badge.failed { color: var(--bad); }
  .actions { display: flex; gap: 4px; }
  .icon {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border: 0;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-dim);
  }
  .icon:hover { background: var(--surface-2); color: var(--text); }
  .icon.danger:hover { color: var(--bad); }
  form { display: flex; flex-wrap: wrap; gap: 8px; }
  input {
    flex: 1 1 240px;
    padding: 6px 10px;
    font: inherit;
    color: var(--text);
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
  }
  form button { padding: 6px 12px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--surface-2); }
  form button.primary { background: var(--accent); color: var(--accent-ink); border-color: var(--accent); font-weight: 600; }
  .error { color: var(--bad); }
  .empty { color: var(--text-faint); }
</style>
