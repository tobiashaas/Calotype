<script lang="ts">
  // A running plugin command's progress: Lightroom's caption and, when known, a bar.
  import type { Progress } from "./api";

  let { label, progress }: { label: string; progress: Progress | null } = $props();
  const share = $derived(
    progress?.total && progress.done !== undefined ? Math.min(1, Math.max(0, progress.done / progress.total)) : null,
  );
</script>

<div class="progress" role="status">
  <p>{progress?.caption ?? label}</p>
  <div class="track" class:indeterminate={share === null}>
    <div class="fill" style:width={share === null ? undefined : `${Math.round(share * 100)}%`}></div>
  </div>
</div>

<style>
  .progress {
    margin: 12px 0 0;
    padding: 10px 14px;
    border-radius: var(--radius-sm);
    background: var(--surface);
    border: 1px solid var(--line);
  }
  p { margin: 0 0 8px; font-size: 13px; color: var(--text-dim); }
  .track { position: relative; height: 4px; border-radius: 2px; background: var(--surface-2); overflow: hidden; }
  .fill { height: 100%; background: var(--accent); transition: width 0.4s ease; }
  .indeterminate .fill { position: absolute; width: 30%; animation: slide 1.4s ease-in-out infinite; }
  @keyframes slide {
    from { left: -30%; }
    to { left: 100%; }
  }
  @media (prefers-reduced-motion: reduce) {
    .indeterminate .fill { animation: none; left: 0; width: 100%; opacity: 0.4; }
  }
</style>
