<script lang="ts">
  // What a flow looks like, for who has not seen Node-RED yet: two small ones, drawn as its editor does.
  import Icon from "../../lib/components/Icon.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import type { IconName } from "../../lib/icons";
  import { propName } from "../../lib/props";

  interface Block {
    icon: IconName;
    name: string;
    color: string;
  }

  const flows: Block[][] = $derived([
    [
      { icon: "button", name: propName(t(), "button"), color: "var(--c7)" },
      { icon: "power", name: propName(t(), "power-relay"), color: "var(--c3)" },
    ],
    [
      { icon: "thermometer", name: propName(t(), "temperature"), color: "var(--c2)" },
      { icon: "chart", name: t().flows.views.dashboard, color: "var(--c1)" },
    ],
  ]);
</script>

<div class="picture" aria-hidden="true">
  {#each flows as flow, i (i)}
    <div class="flow">
      {#each flow as block (block.icon)}
        <span class="block" style:--color={block.color}>
          <span class="icon"><Icon name={block.icon} size={15} /></span>{block.name}
        </span>
      {/each}
    </div>
  {/each}
</div>

<style>
  .picture {
    display: grid;
    justify-items: center;
    gap: 14px;
    align-self: stretch;
    margin-bottom: 10px;
    padding: 26px 16px;
    border-radius: 10px;
    background: radial-gradient(var(--border-strong) 1px, transparent 1px) 0 0 / 16px 16px;
  }
  .flow {
    display: flex;
    gap: 72px;
  }
  .flow:nth-child(odd) {
    translate: -36px 0;
  }
  .flow:nth-child(even) {
    translate: 36px 0;
  }
  .block {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 34px;
    padding-right: 14px;
    border: 1px solid var(--border-strong);
    border-radius: 7px;
    background: var(--surface);
    font-size: 13px;
    font-weight: 500;
  }
  .icon {
    display: grid;
    place-items: center;
    width: 32px;
    height: 100%;
    border-radius: 6px 0 0 6px;
    background: color-mix(in srgb, var(--color) 16%, transparent);
    color: color-mix(in srgb, var(--color) 88%, var(--text));
  }
  /* The wire from a block to the next one, and the two sockets it is in. */
  .block + .block::before {
    content: "";
    position: absolute;
    right: 100%;
    top: 50%;
    width: 72px;
    height: 2px;
    margin-top: -1px;
    background: var(--text-muted);
  }
  .block::after {
    content: "";
    position: absolute;
    top: 50%;
    width: 9px;
    height: 9px;
    margin-top: -4.5px;
    border: 1.5px solid var(--text-muted);
    border-radius: 3px;
    background: var(--surface);
  }
  .block:first-child::after {
    right: -5px;
  }
  .block:last-child::after {
    left: -5px;
  }
</style>
