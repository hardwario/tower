<script lang="ts">
  // What a node is, at a glance: the icon of its kind on the kind's colour, and how it is doing as a dot in
  // the corner.
  import { t } from "../i18n/index.svelte";
  import { kindIcon } from "../props";
  import type { Health } from "../types";
  import Icon from "./Icon.svelte";

  let { kind, health, size = 40 }: { kind: string | null; health?: Health; size?: number } = $props();

  const tone = { good: "on", late: "warn", lost: "bad", unknown: "" };
</script>

<span class="tile" data-kind={kind} style:--size="{size}px">
  <Icon name={kindIcon(kind)} size={Math.round(size * 0.5)} />
  {#if health}<span class="dot {tone[health]}" title={t().nodes.healthHint[health]}></span>{/if}
</span>

<style>
  .tile {
    --kind: var(--text-muted);
    position: relative;
    display: grid;
    flex: none;
    place-items: center;
    width: var(--size);
    height: var(--size);
    border-radius: calc(var(--size) * 0.28);
    background: color-mix(in srgb, var(--kind) 13%, transparent);
    color: color-mix(in srgb, var(--kind) 88%, var(--text));
  }
  .tile[data-kind="climate"] {
    --kind: var(--c1);
  }
  .tile[data-kind="motion"] {
    --kind: var(--c2);
  }
  .tile[data-kind="actuator"] {
    --kind: var(--c3);
  }
  .tile[data-kind="sensor"] {
    --kind: var(--c6);
  }
  .tile[data-kind="thermostat"] {
    --kind: var(--c5);
  }
  .tile[data-kind="button"] {
    --kind: var(--c7);
  }
  .tile[data-kind="gateway"] {
    --kind: var(--accent);
  }
  .dot {
    position: absolute;
    right: -3px;
    bottom: -3px;
    width: 12px;
    height: 12px;
    border: 2px solid var(--surface);
  }
</style>
