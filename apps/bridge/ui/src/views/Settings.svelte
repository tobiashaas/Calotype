<script lang="ts">
  import type { Status } from "../lib/api";
  import { t } from "../lib/strings";

  let { status }: { status: Status | null } = $props();
  const label = (s: string) => t.queue[s] ?? s;
  const counts = (pairs: [string, number][]) =>
    pairs.length ? pairs.map(([s, n]) => `${n} ${label(s)}`).join(" · ") : t.settings.nothing;
</script>

<section>
  <h1>{t.settings.title}</h1>
  {#if status}
    <dl>
      <dt>{t.settings.engine}</dt>
      <dd>
        {#if status.engine === "local"}
          {t.settings.engineLocal}
        {:else}
          {t.settings.engineRemote(status.api_base_url)} —
          {status.api_reachable ? t.settings.reachable : t.settings.unreachable}
        {/if}
      </dd>
      <dt>{t.settings.lightroom}</dt>
      <dd>{status.lightroom ? t.status.lightroom : t.status.noLightroom}</dd>
      <dt>{t.settings.photos}</dt>
      <dd>{counts(status.photos)}</dd>
      <dt>{t.settings.jobs}</dt>
      <dd>{counts(status.jobs)}</dd>
      <dt>{t.settings.data}</dt>
      <dd class="mono">{status.data_dir}</dd>
      <dt>{t.settings.version}</dt>
      <dd>{status.version}</dd>
    </dl>
  {:else}
    <p class="lead">{t.status.offline}</p>
  {/if}
</section>

<style>
  section { max-width: 720px; }
  h1 { font-size: 22px; margin-bottom: 20px; }
  dl {
    display: grid;
    gap: 12px 24px;
    margin: 0;
    padding: 18px;
    background: var(--surface);
    border: 1px solid var(--line);
    border-radius: var(--radius);
  }
  @media (width >= 700px) {
    dl { grid-template-columns: 180px 1fr; }
  }
  dt { color: var(--text-dim); }
  dd { margin: 0; }
  .mono { font-family: ui-monospace, "Cascadia Mono", monospace; font-size: 12px; word-break: break-all; }
  .lead { color: var(--text-dim); }
</style>
