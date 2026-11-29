<script lang="ts">
  import Header, { type Section } from "./lib/Header.svelte";
  import Profiles from "./views/Profiles.svelte";
  import Settings from "./views/Settings.svelte";
  import Later from "./views/Later.svelte";
  import Shoots from "./views/Shoots.svelte";
  import { api, type Status } from "./lib/api";
  import { t } from "./lib/strings";

  let section: Section = $state("profiles");
  let status: Status | null = $state(null);

  async function poll() {
    try {
      status = await api.status();
    } catch {
      status = null;
    }
  }

  $effect(() => {
    poll();
    const timer = setInterval(poll, 3000);
    return () => clearInterval(timer);
  });
</script>

<div class="app">
  <Header bind:section {status} />
  <main>
    {#if section === "profiles"}
      <Profiles />
    {:else if section === "settings"}
      <Settings {status} />
    {:else if section === "shoots"}
      <Shoots lightroom={status?.lightroom ?? false} />
    {:else}
      <Later title={t.looks.title} lead={t.looks.lead} note={t.looks.soon} />
    {/if}
  </main>
</div>

<style>
  .app { display: grid; grid-template-rows: auto 1fr; height: 100%; }
  main { overflow: auto; padding: 32px clamp(16px, 4vw, 48px); }
</style>
