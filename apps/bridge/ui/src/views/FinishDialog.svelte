<script lang="ts">
  // Finish a Shoot: a Profile learns from its finished photos (retrain, its earlier photos
  // stay). The dialog shows the Bridge's learning plan; Finish itself is one call — the Bridge
  // reads the Shoot once, plans and trains from that plan. The dialog decides nothing.
  import { api, type LearningPlan, type Profile, type Progress, type ShootPhoto } from "../lib/api";
  import ProgressBar from "../lib/ProgressBar.svelte";
  import MaturityBar from "../lib/MaturityBar.svelte";
  import type { Maturity } from "../lib/api";
  import { t } from "../lib/strings";

  let {
    path,
    photos,
    profiles,
    onclose,
    ondone,
  }: {
    path: string;
    photos: ShootPhoto[];
    profiles: Profile[];
    onclose: () => void;
    /** The dialog is closed after a Finish was started. */
    ondone: () => void;
  } = $props();

  /** The profile applied most often in this Shoot, else the first ready one. */
  function usual(): string {
    const n: Record<string, number> = {};
    for (const p of photos) if (p.profile_id) n[p.profile_id] = (n[p.profile_id] ?? 0) + 1;
    const best = Object.entries(n)
      .filter(([id]) => profiles.some((p) => p.profile_id === id))
      .sort((a, b) => b[1] - a[1])[0];
    return best?.[0] ?? profiles[0]?.profile_id ?? "";
  }

  let profileId = $state(usual());
  let plan = $state<LearningPlan | null>(null);
  let busy = $state(false);
  let progress = $state<Progress | null>(null);
  let error = $state<string | null>(null);
  /** Shown once training is over, until the photographer closes the dialog. */
  let done = $state<{ profileName: string; version: number; learned: number } | null>(null);
  let after = $state<Maturity | null>(null);
  let dialog: HTMLDialogElement;

  const profile = $derived(profiles.find((p) => p.profile_id === profileId));

  $effect(() => {
    dialog.showModal();
  });

  // The plan for the chosen profile, asked again when the choice changes.
  $effect(() => {
    const id = profileId;
    plan = null;
    if (!id) return;
    api
      .learningPlan(path, id)
      .then((p) => {
        if (id === profileId) plan = p;
      })
      .catch((e) => (error = e instanceof Error ? e.message : String(e)));
  });

  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

  async function start() {
    if (!profile || !plan) return;
    busy = true;
    error = null;
    try {
      progress = null;
      const started = await api.finishShoot(path, profile.profile_id);
      plan = started.plan;
      let job = await api.job(started.job_id);
      while (job.status !== "completed" && job.status !== "failed") {
        progress = { caption: t.queue[job.status] ?? job.status };
        await sleep(1000);
        job = await api.job(started.job_id);
      }
      if (job.status === "failed") throw new Error(t.failure[job.failure_code ?? ""] ?? job.last_error ?? "failed");
      const now = (await api.profiles()).find((p) => p.profile_id === profile.profile_id);
      after = now?.maturity ?? null;
      done = { profileName: now?.name ?? profile.name, version: now?.version ?? profile.version, learned: started.learned };
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  const over = $derived(done !== null);
</script>

<dialog bind:this={dialog} oncancel={(e) => { e.preventDefault(); if (over) ondone(); else if (!busy) onclose(); }}>
  {#if done}
    <div class="done" role="status">
      <span class="check" aria-hidden="true">✓</span>
      <h2>{t.finish.doneTitle(done.profileName)}</h2>
      <p class="lead">{t.finish.doneText(done.learned, done.version)}</p>
    </div>
    {#if after}<div class="mbar"><MaturityBar maturity={after} /></div>{/if}
    <div class="buttons">
      <button class="primary" onclick={() => ondone()}>{t.finish.close}</button>
    </div>
  {:else}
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

  {#if profile?.maturity}<div class="mbar"><MaturityBar maturity={profile.maturity} /></div>{/if}

  <h3>{t.finish.learns}</h3>
  {#if plan}
    <ul>
      <li class="yes">{t.finish.learnsFrom(plan.learns)}</li>
      {#each Object.entries(plan.skipped) as [reason, n] (reason)}
        {#if n}<li class="no">{t.finish.skip[reason]?.(n) ?? `${n} ${reason}`}</li>{/if}
      {/each}
    </ul>
    {#if plan.learns < 1}<p class="error">{t.finish.tooFew}</p>{/if}
  {:else if !error}
    <p class="loading">{t.finish.loading}</p>
  {/if}

  {#if busy}<ProgressBar label={t.finish.learning(profile?.name ?? "")} {progress} />{/if}
  {#if error}<p class="error" role="alert">{t.error}: {error}</p>{/if}

  <div class="buttons">
    <button class="ghost" onclick={onclose} disabled={busy}>{t.finish.cancel}</button>
    <button class="primary" onclick={start} disabled={busy || !profile || !plan || plan.learns < 1}>{t.finish.start}</button>
  </div>
  {/if}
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
  .no { color: var(--text-faint); }
  .loading { color: var(--text-faint); font-size: 13px; }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; margin-top: 22px; }
  .ghost { background: transparent; color: var(--text-dim); }
  .primary { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .primary:disabled, .ghost:disabled { opacity: 0.45; cursor: default; }
  .error { color: var(--bad); font-size: 13px; }
  .mbar { margin-top: 16px; }
  .done { display: grid; justify-items: center; text-align: center; gap: 4px; padding: 8px 0 0; }
  .check {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    margin-bottom: 8px;
    border-radius: 50%;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 22px;
    font-weight: 700;
  }
</style>
