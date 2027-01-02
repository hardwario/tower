<script lang="ts">
  // A line drawing of a board, so that one is told from another without reading: the Core Module with its
  // button, the r1 with two, the Radio Dongle with its plug.
  import type { BoardKind } from "../../lib/types";

  let {
    board,
    live = false,
    doing,
  }: {
    board: BoardKind;
    /** Its LED is on: it does what it should. */
    live?: boolean;
    /** The steps of pairing a Core Module: its button is held for 5 s, its LED flashes fast, its LED stays on. */
    doing?: "held" | "flashes" | "shines";
  } = $props();

  const PINS = [18, 25, 32, 39, 46, 53, 60];
</script>

<svg class={[doing, { live }]} viewBox="0 0 72 80" width="72" height="80" aria-hidden="true">
  {#if board === "radio_dongle"}
    <g transform="rotate(-90 36 40)">
      <rect class="metal" x="6" y="31" width="15" height="18" rx="1.5" />
      <rect class="hole" x="10" y="35.5" width="3" height="3" />
      <rect class="hole" x="10" y="41.5" width="3" height="3" />
      <rect class="board" x="21" y="27" width="47" height="26" rx="4" />
      <rect class="chip" x="29" y="34" width="12" height="12" rx="1.5" />
      <path class="trace" d="M47 32v16h3v-16h3v16h3v-16h3v16h3v-16" />
      <circle class="led" cx="25" cy="31" r="1.8" />
    </g>
  {:else}
    <rect class="metal" x="29" y="3" width="14" height="9" rx="2" />
    <rect class="board" x="13" y="8" width="46" height="68" rx="5" />
    {#each PINS as y (y)}
      <circle class="pin" cx="18.5" cy={y} r="1.6" />
      <circle class="pin" cx="53.5" cy={y} r="1.6" />
    {/each}
    <rect class="chip" x="27" y="26" width="18" height="18" rx="2" />
    {#if board === "core_module_r1"}
      <rect class="key" x="24" y="52" width="9" height="9" rx="1.5" />
      <rect class="key" x="39" y="52" width="9" height="9" rx="1.5" />
      <circle class="cap" cx="28.5" cy="56.5" r="2.4" />
      <circle class="cap" cx="43.5" cy="56.5" r="2.4" />
    {:else}
      <rect class="key" x="30" y="51" width="12" height="12" rx="2" />
      <circle class="cap" cx="36" cy="57" r="3.4" />
      {#if doing === "held"}<circle class="time" cx="36" cy="57" r="11" pathLength="1" />{/if}
    {/if}
    <circle class="led" cx="36" cy="19" r="2" />
  {/if}
</svg>

<style>
  svg {
    display: block;
    flex: none;
  }
  .board {
    fill: var(--surface-2);
    stroke: var(--text-muted);
    stroke-width: 1.5;
  }
  .metal {
    fill: var(--surface);
    stroke: var(--text-muted);
    stroke-width: 1.5;
  }
  .hole,
  .cap {
    fill: var(--text-muted);
  }
  .chip {
    fill: color-mix(in srgb, var(--text) 78%, var(--surface));
  }
  .key {
    fill: var(--surface);
    stroke: var(--text-muted);
  }
  .pin {
    fill: var(--c4);
    opacity: 0.75;
  }
  .trace {
    fill: none;
    stroke: var(--text-muted);
    stroke-width: 1.2;
  }
  .led {
    fill: var(--border-strong);
  }
  .live .led {
    fill: var(--good);
    filter: drop-shadow(0 0 2.5px var(--good));
  }
  .held .cap {
    fill: var(--accent);
  }
  /* The five seconds go around the button. */
  .time {
    fill: none;
    stroke: var(--accent);
    stroke-width: 2.5;
    stroke-linecap: round;
    stroke-dasharray: 1;
    transform: rotate(-90deg);
    transform-origin: 36px 57px;
    animation: held 6s linear infinite;
  }
  .flashes .led,
  .shines .led {
    r: 3px;
    fill: var(--accent);
    filter: drop-shadow(0 0 3px var(--accent));
  }
  .flashes .led {
    animation: flash 0.2s steps(1) infinite;
  }
  @keyframes held {
    from {
      stroke-dashoffset: 1;
    }
    83%,
    to {
      stroke-dashoffset: 0;
    }
  }
  @keyframes flash {
    50% {
      fill: var(--border-strong);
      filter: none;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .time,
    .flashes .led {
      animation: none;
    }
  }
</style>
