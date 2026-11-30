<script lang="ts">
  // A Profile's maturity: photos learned on the way to "ausgereift", with the stage marks. The
  // stages come from the Bridge (measured on a learning curve), the window only draws them.
  import type { Maturity } from "./api";
  import { t } from "./strings";

  let { maturity }: { maturity: Maturity } = $props();

  const share = $derived(Math.min(1, maturity.learned / maturity.mature_at));
</script>

<div class="maturity {maturity.stage}">
  <div class="head">
    <strong>{t.maturity.stage[maturity.stage]}</strong>
    <span>{t.maturity.learned(maturity.learned)}</span>
    <span class="rest">
      {#if maturity.next_at !== null && maturity.next_stage}
        {t.maturity.toNext(maturity.next_at - maturity.learned, t.maturity.stage[maturity.next_stage])}
      {:else}
        {t.maturity.mature}
      {/if}
    </span>
  </div>
  <div class="track" role="progressbar" aria-valuemin="0" aria-valuemax={maturity.mature_at} aria-valuenow={Math.min(maturity.learned, maturity.mature_at)}>
    <div class="fill" style:width="{share * 100}%"></div>
    {#each maturity.marks as [at, stage] (at)}
      <i class="mark" style:left="{(at / maturity.mature_at) * 100}%" title={t.maturity.stage[stage]}></i>
    {/each}
  </div>
</div>

<style>
  .maturity { display: grid; gap: 6px; font-size: 12px; color: var(--text-dim); }
  .head { display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 10px; }
  .head strong { color: var(--text); font-size: 13px; }
  .rest { color: var(--text-faint); }
  .track { position: relative; height: 6px; border-radius: 999px; background: var(--surface-2); overflow: hidden; }
  .fill { height: 100%; border-radius: 999px; background: var(--accent); transition: width 0.4s ease; }
  .learning .fill { opacity: 0.55; }
  .mark { position: absolute; top: 0; bottom: 0; width: 2px; background: var(--surface); }
</style>
