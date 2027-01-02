<script lang="ts">
  // What to do on a node to pair it, as three pictures: its button is held, its LED flashes, its LED stays on.
  import { DEFAULT_BAND, gatewayBand } from "../../lib/band.svelte";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { enumName } from "../../lib/props";
  import BoardArt from "../devices/BoardArt.svelte";

  const STEPS = [
    { doing: "held", text: "stepHold" },
    { doing: "flashes", text: "stepRelease" },
    { doing: "shines", text: "stepDone" },
  ] as const;
</script>

<div class="guide">
  <ol>
    {#each STEPS as { doing, text }, i (doing)}
      <li>
        <span class="art"><BoardArt board="core_module" {doing} /></span>
        <span class="text"><span class="n" aria-hidden="true">{i + 1}</span>{t().pairing[text]}</span>
      </li>
    {/each}
  </ol>
  <p>{t().pairing.twoButtons}</p>
  <details>
    <summary>{t().pairing.nothingTitle}</summary>
    <ul>
      {#each t().pairing.nothing as help (help)}<li>{help}</li>{/each}
    </ul>
  </details>
  {#if gatewayBand.now && gatewayBand.now !== DEFAULT_BAND}
    <p>{fill(t().pairing.otherBand, { band: enumName(t(), "band", gatewayBand.now) })}</p>
  {/if}
</div>

<style>
  .guide {
    display: flex;
    flex-direction: column;
    gap: 10px;
    container-type: inline-size;
  }
  ol {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 12px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 16px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
  }
  .art {
    display: flex;
    justify-content: center;
  }
  .text {
    display: flex;
    align-items: baseline;
    gap: 9px;
  }
  .n {
    display: grid;
    flex: none;
    place-items: center;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    background: var(--accent-fill);
    color: #fff;
    font-weight: 600;
    font-size: 12px;
  }
  p,
  details {
    margin: 0;
    max-width: 80ch;
    color: var(--text-2);
  }
  details ul {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin: 6px 0 0;
    padding-left: 20px;
  }
  summary {
    width: fit-content;
    cursor: pointer;
  }
  summary:hover {
    color: var(--text);
  }
  @container (max-width: 560px) {
    ol {
      grid-template-columns: minmax(0, 1fr);
    }
    li {
      flex-direction: row;
      align-items: center;
    }
  }
</style>
