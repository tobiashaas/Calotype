<script lang="ts">
  // Finish a Shoot: a Profile learns from its finished photos (retrain, its earlier photos
  // stay). The counts explain what it learns from; the decision which photos teach stays with
  // the engine (no-self-learning guard) and the plugin (accepted marker).
  import { api, carriesMarker, type PhotoState, type Profile, type Progress, type ShootPhoto } from "../lib/api";
  import ProgressBar from "../lib/ProgressBar.svelte";
  import { t } from "../lib/strings";

  let {
    photos,
    states,
    lastProfile,
    profiles,
    onclose,
    ondone,
  }: {
    photos: ShootPhoto[];
    states: Record<string, PhotoState>;
    lastProfile: Record<string, string>;
    profiles: Profile[];
    onclose: () => void;
    ondone: (message: string) => void;
  } = $props();

  /** The profile applied most often in this Shoot, else the first ready one. */
  function usual(): string {
    const n: Record<string, number> = {};
    for (const p of photos) {
      const id = lastProfile[p.uuid];
      if (id) n[id] = (n[id] ?? 0) + 1;
    }
    const best = Object.entries(n)
      .filter(([id]) => profiles.some((p) => p.profile_id === id))
      .sort((a, b) => b[1] - a[1])[0];
    return best?.[0] ?? profiles[0]?.profile_id ?? "";
  }

  let profileId = $state(usual());
  let busy = $state(false);
  let progress = $state<Progress | null>(null);
  let error = $state<string | null>(null);
  let dialog: HTMLDialogElement;

  const profile = $derived(profiles.find((p) => p.profile_id === profileId));
  const fitting = $derived(photos.filter((p) => p.format_type && p.format_type === profile?.format_type));
  const counts = $derived.by(() => {
    const c = { corrected: 0, accepted: 0, own: 0, skipped: 0 };
    for (const p of fitting) {
      const s = states[p.uuid];
      if (s === "corrected") c.corrected++;
      else if (s === "applied" && carriesMarker(profile?.accepted_marker, p)) c.accepted++;
      else if (s === "applied") c.skipped++;
      else c.own++;
    }
    return c;
  });
  const learnable = $derived(counts.corrected + counts.accepted + counts.own);

  $effect(() => {
    dialog.showModal();
  });

  async function start() {
    if (!profile) return;
    busy = true;
    error = null;
    try {
      progress = null;
      const r = await api.train(profile, fitting.map((p) => p.uuid), (p) => (progress = p));
      if (r.ok === false && !r.canceled) throw new Error(r.text || r.title || "training failed");
      ondone([r.title, r.text].filter(Boolean).join(" — "));
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      busy = false;
    }
  }
</script>

<dialog bind:this={dialog} oncancel={(e) => { e.preventDefault(); if (!busy) onclose(); }}>
  <h2>{t.finish.title}</h2>
  <p class="lead">{t.finish.lead}</p>

  <label>
    <span>{t.finish.profile}</span>
    <select bind:value={profileId} disabled={busy}>
      {#each profiles as p (p.profile_id)}
        <option value={p.profile_id}>{p.name}</option>
      {/each}
    </select>
  </label>

  <h3>{t.finish.learns}</h3>
  <ul>
    <li class="yes">{t.finish.corrected(counts.corrected)}</li>
    {#if profile?.accepted_marker && profile.accepted_marker.kind !== "none"}
      <li class="yes">{t.finish.accepted(counts.accepted)}</li>
    {/if}
    {#if counts.own}<li class="maybe">{t.finish.own(counts.own)}</li>{/if}
    {#if counts.skipped}<li class="no">{t.finish.skipped(counts.skipped)}</li>{/if}
    {#if photos.length - fitting.length}<li class="no">{t.finish.otherFormat(photos.length - fitting.length)}</li>{/if}
  </ul>

  {#if learnable < 3}<p class="error">{t.finish.tooFew}</p>{/if}
  {#if busy}<ProgressBar label={t.finish.learning(profile?.name ?? "")} {progress} />{/if}
  {#if error}<p class="error" role="alert">{t.error}: {error}</p>{/if}

  <div class="buttons">
    <button class="ghost" onclick={onclose} disabled={busy}>{t.finish.cancel}</button>
    <button class="primary" onclick={start} disabled={busy || !profile || learnable < 3}>{t.finish.start}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(560px, calc(100vw - 32px));
    padding: 24px;
    border: 1px solid var(--line);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--text);
  }
  dialog::backdrop { background: rgb(0 0 0 / 0.55); }
  h2 { font-size: 18px; }
  h3 { font-size: 13px; color: var(--text-dim); font-weight: 600; margin: 18px 0 6px; }
  .lead { color: var(--text-dim); margin: 6px 0 18px; }
  label { display: grid; gap: 6px; color: var(--text-dim); font-size: 13px; }
  select, .ghost, .primary {
    padding: 7px 12px;
    font: inherit;
    border-radius: var(--radius-sm);
    border: 1px solid var(--line);
    background: var(--surface-2);
    color: var(--text);
  }
  ul { margin: 0; padding-left: 18px; display: grid; gap: 4px; font-size: 13px; }
  .yes { color: var(--text); }
  .maybe { color: var(--text-dim); }
  .no { color: var(--text-faint); }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 22px; }
  .ghost { background: transparent; color: var(--text-dim); }
  .primary { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .primary:disabled, .ghost:disabled { opacity: 0.45; cursor: default; }
  .error { color: var(--bad); font-size: 13px; }
</style>
