<script lang="ts" module>
  export type Section = "shoots" | "profiles" | "looks" | "settings";
</script>

<script lang="ts">
  // App header (wireframe variant 3b): the sections as an icon switch in the middle, no sidebar.
  import { HugeiconsIcon } from "@hugeicons/svelte";
  import { Camera02Icon, ProfileIcon, FilterHorizontalIcon, Settings01Icon } from "@hugeicons/core-free-icons";
  import { t } from "./strings";
  import type { Status } from "./api";

  let { section = $bindable(), status }: { section: Section; status: Status | null } = $props();

  const items = [
    { id: "shoots", icon: Camera02Icon },
    { id: "profiles", icon: ProfileIcon },
    { id: "looks", icon: FilterHorizontalIcon },
    { id: "settings", icon: Settings01Icon },
  ] as const;

  const preparing = $derived(
    status?.photos.filter(([s]) => s === "pending").reduce((n, [, c]) => n + c, 0) ?? 0,
  );
</script>

<header>
  <div class="brand">Calotype</div>
  <nav aria-label="Bereiche">
    {#each items as item (item.id)}
      <button
        class:active={section === item.id}
        aria-current={section === item.id ? "page" : undefined}
        onclick={() => (section = item.id)}
      >
        <HugeiconsIcon icon={item.icon} size={18} strokeWidth={1.6} />
        <span>{t.sections[item.id]}</span>
      </button>
    {/each}
  </nav>
  <div class="state" title={status ? status.data_dir : ""}>
    <span class="dot" class:ok={!!status?.lightroom} class:half={!!status && !status.lightroom}></span>
    {#if !status}
      {t.status.offline}
    {:else if preparing > 0}
      {t.status.preparing(preparing)}
    {:else if !status.lightroom}
      {t.status.noLightroom}
    {:else}
      {t.status.lightroom} · {t.engine[status.engine]}
    {/if}
  </div>
</header>

<style>
  header {
    display: grid;
    grid-template-columns: 1fr auto 1fr;
    align-items: center;
    gap: var(--gap);
    height: 56px;
    padding: 0 20px;
    background: var(--surface);
    border-bottom: 1px solid var(--line);
  }
  .brand { font-weight: 650; letter-spacing: 0.02em; }
  nav {
    display: flex;
    gap: 4px;
    padding: 4px;
    background: var(--bg);
    border: 1px solid var(--line);
    border-radius: 999px;
  }
  nav button {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 14px;
    border: 0;
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
  }
  nav button:hover { color: var(--text); }
  nav button.active { background: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .state {
    justify-self: end;
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--text-dim);
    font-size: 13px;
    white-space: nowrap;
  }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--bad); }
  .dot.ok { background: var(--ok); }
  .dot.half { background: var(--warn); }
  @media (width < 1050px) {
    nav span { display: none; }
  }
</style>
