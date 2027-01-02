<script lang="ts">
  // Facts about something, as pairs of a name and a value; the values can be selected and copied.
  let { items }: { items: { label: string; value: string | null | undefined; mono?: boolean }[] } = $props();
</script>

<dl class="card">
  {#each items.filter((i) => i.value) as item (item.label)}
    <div>
      <dt>{item.label}</dt>
      <dd class={{ mono: item.mono }}>{item.value}</dd>
    </div>
  {/each}
</dl>

<style>
  dl {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
    gap: 14px 24px;
    margin: 0;
    padding: 16px;
  }
  dt {
    color: var(--text-muted);
    font-size: 12px;
  }
  dd {
    margin: 1px 0 0;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
