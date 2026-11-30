<script lang="ts">
  // One Shoot: its photos as a grid with Lightroom's own previews (the photographer's edits),
  // a state per photo (open / applied by Calotype / corrected), selection, "show in Lightroom"
  // and applying a Profile. Everything goes through the plugin channel or the Bridge.
  import { HugeiconsIcon } from "@hugeicons/svelte";
  import { ArrowLeft01Icon } from "@hugeicons/core-free-icons";
  import { api, carriesMarker, type Folder, type PhotoState, type Profile, type Progress, type ShootPhoto } from "../lib/api";
  import FinishDialog from "./FinishDialog.svelte";
  import ProgressBar from "../lib/ProgressBar.svelte";
  import { t } from "../lib/strings";

  let { folder, onback }: { folder: Folder; onback: () => void } = $props();

  const THUMB_SIZE = 400;
  const BATCH = 24;

  let photos = $state<ShootPhoto[] | null>(null);
  let states = $state<Record<string, PhotoState>>({});
  let lastProfile = $state<Record<string, string>>({});
  let finishing = $state(false);
  let thumbs = $state<Record<string, string>>({});
  let profiles = $state<Profile[]>([]);
  let profileId = $state("");
  let selected = $state<Set<string>>(new Set());
  let anchor: number | null = null;
  let error = $state<string | null>(null);
  let busy = $state<string | null>(null);
  let progress = $state<Progress | null>(null);
  let notice = $state<string | null>(null);

  const message = (e: unknown) => (e instanceof Error ? e.message : String(e));
  const stateOf = (uuid: string): PhotoState => states[uuid] ?? "unknown";
  /** What the grid shows: `applied` becomes `accepted` when the photo carries the marker of
   *  the profile that made its result. */
  function shown(p: ShootPhoto): string {
    const s = stateOf(p.uuid);
    if (s !== "applied") return s;
    const marker = profiles.find((x) => x.profile_id === lastProfile[p.uuid])?.accepted_marker;
    return carriesMarker(marker, p) ? "accepted" : s;
  }
  const counts = $derived.by(() => {
    const c: Record<string, number> = {};
    for (const p of photos ?? []) c[shown(p)] = (c[shown(p)] ?? 0) + 1;
    return c;
  });
  const openUuids = $derived((photos ?? []).filter((p) => stateOf(p.uuid) === "open").map((p) => p.uuid));
  const target = $derived(selected.size > 0 ? [...selected] : openUuids);
  const profile = $derived(profiles.find((p) => p.profile_id === profileId));

  async function load() {
    try {
      const r = await api.folderPhotos(folder.path);
      photos = r.photos;
      const st = await api.photoStates(r.photos);
      states = st.states;
      lastProfile = st.profiles;
      error = null;
    } catch (e) {
      error = message(e);
    }
  }

  async function loadProfiles() {
    try {
      const all = await api.profiles();
      profiles = all.filter((p) => p.status === "ready").sort((a, b) => a.name.localeCompare(b.name, "de"));
      profileId ||= profiles[0]?.profile_id ?? "";
    } catch (e) {
      error = message(e);
    }
  }

  $effect(() => {
    load();
    loadProfiles();
  });

  async function finished(text: string) {
    finishing = false;
    notice = text;
    await loadProfiles();
    await load();
  }

  // ---- thumbnails: requested for tiles that scroll into view, a batch at a time ----------
  const wanted = new Set<string>();
  let loading = false;

  async function pump() {
    if (loading) return;
    loading = true;
    try {
      while (wanted.size > 0) {
        const batch = [...wanted].slice(0, BATCH);
        batch.forEach((u) => wanted.delete(u));
        try {
          const r = await api.thumbnails(batch, THUMB_SIZE);
          for (const [uuid, b64] of Object.entries(r.thumbnails)) thumbs[uuid] = `data:image/jpeg;base64,${b64}`;
        } catch (e) {
          error = message(e);
          break;
        }
      }
    } finally {
      loading = false;
    }
  }

  function lazy(node: HTMLElement, uuid: string) {
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting) && !thumbs[uuid]) {
          wanted.add(uuid);
          pump();
        } else if (!entries.some((e) => e.isIntersecting)) {
          wanted.delete(uuid);
        }
      },
      { rootMargin: "400px" },
    );
    io.observe(node);
    return { destroy: () => io.disconnect() };
  }

  // ---- selection --------------------------------------------------------------------------
  function pick(e: MouseEvent, index: number) {
    if (!photos) return;
    const uuid = photos[index].uuid;
    const next = new Set(e.ctrlKey || e.metaKey || e.shiftKey ? selected : []);
    if (e.shiftKey && anchor !== null) {
      const [a, b] = [Math.min(anchor, index), Math.max(anchor, index)];
      for (let i = a; i <= b; i++) next.add(photos[i].uuid);
    } else if (next.has(uuid) && (e.ctrlKey || e.metaKey)) {
      next.delete(uuid);
    } else {
      next.add(uuid);
      anchor = index;
    }
    selected = next;
  }

  async function show(uuids: string[]) {
    try {
      await api.selectInLightroom(uuids);
    } catch (e) {
      error = message(e);
    }
  }

  async function apply() {
    if (!profile || target.length === 0) return;
    if (!confirm(t.shoot.confirmApply(profile.name, target.length))) return;
    const uuids = [...target];
    busy = t.shoot.applying(profile.name);
    notice = null;
    try {
      progress = null;
      const r = await api.apply(profile.profile_id, uuids, (p) => (progress = p));
      notice = [r.title, r.text].filter(Boolean).join(" — ");
      for (const u of uuids) delete thumbs[u];
      selected = new Set();
      await load();
    } catch (e) {
      error = message(e);
    } finally {
      busy = null;
    }
  }
</script>

<section>
  <div class="bar">
    <button class="back" onclick={onback}>
      <HugeiconsIcon icon={ArrowLeft01Icon} size={18} />
      {t.shoot.back}
    </button>
    <h1>{folder.name}</h1>
    <nav class="tabs" aria-label="Shoot">
      <span class="tab active">{t.shoot.tabs.photos}</span>
    </nav>
    {#if photos && photos.length > 0 && profiles.length > 0}
      <button class="finish" onclick={() => (finishing = true)} disabled={!!busy}>{t.shoot.finish}</button>
    {/if}
  </div>

  {#if error}
    <p class="error" role="alert">{t.error}: {error}</p>
  {/if}

  {#if photos === null}
    {#if !error}<p class="note">{t.shoot.loading}</p>{/if}
  {:else if photos.length === 0}
    <p class="note">{t.shoot.empty}</p>
  {:else}
    <div class="tools">
      <p class="legend">
        {#each ["open", "applied", "accepted", "corrected", "unknown"] as s (s)}
          {#if counts[s]}
            <span><i class="dot {s}"></i>{t.shoot.legend(counts[s], t.shoot.state[s])}</span>
          {/if}
        {/each}
      </p>
      <div class="actions">
        {#if selected.size > 0}
          <span class="sel">{t.shoot.selected(selected.size)}</span>
          <button class="ghost" onclick={() => (selected = new Set())}>{t.shoot.clear}</button>
          <button class="ghost" onclick={() => show([...selected])}>{t.shoot.showInLightroom}</button>
        {/if}
        <label class="profile">
          <span>{t.shoot.profile}</span>
          <select bind:value={profileId} disabled={profiles.length === 0 || !!busy}>
            {#if profiles.length === 0}<option value="">{t.shoot.noProfile}</option>{/if}
            {#each profiles as p (p.profile_id)}
              <option value={p.profile_id}>{p.name}</option>
            {/each}
          </select>
        </label>
        <button class="primary" onclick={apply} disabled={!profile || target.length === 0 || !!busy}>
          {selected.size > 0 ? t.shoot.applySelection(target.length) : t.shoot.applyOpen(target.length)}
        </button>
      </div>
    </div>
    {#if busy}<ProgressBar label={busy} {progress} />{/if}
    {#if notice}<p class="notice" role="status">{notice}</p>{/if}
    <p class="hint">{t.shoot.hint}</p>

    <ul class="grid">
      {#each photos as p, i (p.uuid)}
        <li>
          <button
            class="tile"
            class:selected={selected.has(p.uuid)}
            onclick={(e) => pick(e, i)}
            ondblclick={() => show([p.uuid])}
            title={`${p.name} — ${t.shoot.state[shown(p)]}`}
            use:lazy={p.uuid}
          >
            <span class="img">
              {#if thumbs[p.uuid]}<img src={thumbs[p.uuid]} alt={p.name} loading="lazy" />{/if}
            </span>
            <span class="caption">
              <i class="dot {shown(p)}"></i>
              <span class="name">{p.name}{p.copy_name ? ` (${p.copy_name})` : ""}</span>
            </span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</section>

{#if finishing && photos}
  <FinishDialog {photos} {states} {lastProfile} {profiles} onclose={() => (finishing = false)} ondone={finished} />
{/if}

<style>
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 12px 16px; margin-bottom: 18px; }
  .back {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 6px 10px 6px 6px;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-dim);
  }
  .back:hover { color: var(--text); background: var(--surface-2); }
  h1 { font-size: 20px; }
  .tabs { margin-left: auto; display: flex; gap: 4px; }
  .finish {
    padding: 6px 14px;
    font: inherit;
    font-weight: 600;
    border: 1px solid var(--accent);
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--accent);
  }
  .finish:hover:not(:disabled) { background: var(--accent); color: var(--accent-ink); }
  .finish:disabled { opacity: 0.45; cursor: default; }
  .tab { padding: 4px 12px; border-radius: 999px; color: var(--text-dim); }
  .tab.active { background: var(--surface-2); color: var(--text); }
  .tools { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; }
  .legend { display: flex; flex-wrap: wrap; gap: 6px 16px; margin: 0; color: var(--text-dim); font-size: 13px; }
  .legend span { display: inline-flex; align-items: center; gap: 6px; }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .sel { color: var(--text-dim); font-size: 13px; }
  .profile { display: flex; align-items: center; gap: 8px; color: var(--text-dim); font-size: 13px; }
  select, .ghost, .primary {
    padding: 6px 12px;
    font: inherit;
    border-radius: var(--radius-sm);
    border: 1px solid var(--line);
    background: var(--surface-2);
    color: var(--text);
  }
  .ghost { background: transparent; color: var(--text-dim); }
  .ghost:hover { color: var(--text); background: var(--surface-2); }
  .primary { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .primary:disabled { opacity: 0.45; cursor: default; }
  .hint { margin: 10px 0 14px; color: var(--text-faint); font-size: 12px; }
  .notice {
    margin: 12px 0 0;
    padding: 10px 14px;
    border-radius: var(--radius-sm);
    background: var(--surface);
    border: 1px solid var(--line);
    font-size: 13px;
  }
  .grid {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(100%, 170px), 1fr));
    gap: 10px;
  }
  .tile {
    display: grid;
    gap: 6px;
    width: 100%;
    padding: 6px;
    border: 1px solid var(--line);
    border-radius: var(--radius-sm);
    background: var(--surface);
    text-align: left;
  }
  .tile:hover { border-color: var(--text-faint); }
  .tile.selected { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .img { display: grid; place-items: center; aspect-ratio: 3 / 2; background: var(--bg); border-radius: 4px; overflow: hidden; }
  img { max-width: 100%; max-height: 100%; object-fit: contain; }
  .caption { display: flex; align-items: center; gap: 6px; min-width: 0; font-size: 12px; color: var(--text-dim); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dot { flex: none; display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--text-faint); }
  .dot.applied { background: var(--accent); }
  .dot.corrected { background: var(--ok); }
  .dot.accepted { background: var(--ok); box-shadow: 0 0 0 2px color-mix(in srgb, var(--ok) 35%, transparent); }
  .dot.unknown { background: transparent; border: 1px solid var(--text-faint); }
  .note { padding: 16px; border: 1px dashed var(--line); border-radius: var(--radius); color: var(--text-faint); }
  .error { color: var(--bad); }
</style>
