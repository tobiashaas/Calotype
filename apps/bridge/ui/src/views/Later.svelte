<script lang="ts">
  let { title, lead, note }: { title: string; lead: string; note: string } = $props();
</script>

<section>
  <h1>{title}</h1>
  <p class="lead">{lead}</p>
  <p class="note">{note}</p>
</section>

<style>
  section { max-width: 720px; }
  h1 { font-size: 22px; }
  .lead { color: var(--text-dim); margin: 6px 0 24px; }
  .note {
    padding: 16px;
    border: 1px dashed var(--line);
    border-radius: var(--radius);
    color: var(--text-faint);
  }
</style>
