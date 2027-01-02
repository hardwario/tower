<script lang="ts">
  // The board's log: its records, what the app prints, its events, and what happened to the board (a start,
  // another port, records that were lost).
  import { eventText, LEAST, logMatches, uptimeText, type LogLine } from "../../lib/console-lines";
  import { consoleStore } from "../../lib/console.svelte";
  import FollowList from "../../lib/components/FollowList.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { clock } from "../../lib/format";
  import { fill, plural, t } from "../../lib/i18n/index.svelte";

  let { starting }: { starting: boolean } = $props();

  let follow = $state(true);

  const matching = $derived(
    consoleStore.log.filter((l) => logMatches(l, consoleStore.query, consoleStore.least)),
  );
</script>

{#snippet row(l: LogLine)}
  <div class={["line", l.kind, l.kind === "record" && l.level]} data-kind={l.kind}>
    <span class="time" title={l.kind === "record" ? fill(t().console.uptime, { s: uptimeText(l.uptime_us) }) : undefined}>
      {clock(l.ts_ms)}
    </span>
    {#if l.kind === "record"}
      <span class="level">{l.level}</span>
      <span class="text"><span class="module">{l.module}</span> {l.message}</span>
    {:else if l.kind === "print"}
      <span class="text">{l.text}</span>
    {:else if l.kind === "event"}
      <span class="level">{t().console.event}</span><span class="text">{eventText(l)}</span>
    {:else if l.kind === "connected" || l.kind === "started"}
      <span class="text">{fill(t().console.said[l.kind], { firmware: l.firmware })}</span>
    {:else if l.kind === "moved"}
      <span class="text">{fill(t().console.said.moved, { port: l.port })}</span>
    {:else if l.kind === "lost"}
      <span class="text">{plural(t().console.said.lost, l.records)}</span>
    {:else if l.kind === "mismatch"}
      <span class="text">{fill(t().console.mismatch, { device: l.device ?? t().console.thisBoard })}</span>
    {:else if l.kind === "framing"}
      <span class="text">{t().console.said.framing}</span>
    {/if}
  </div>
{/snippet}

<section class="card pane" aria-label={t().console.log} data-pane="log">
  <div class="bar">
    <h2>{t().console.log}</h2>
    {#if starting}<span class="muted"><Icon name="loader" size={13} /> {t().console.starting}</span>{/if}
    <input
      class="input mono"
      type="search"
      name="log-filter"
      spellcheck="false"
      aria-label={t().console.filter}
      placeholder={t().console.filter}
      bind:value={consoleStore.query}
    />
    <select class="select" aria-label={t().console.level} bind:value={consoleStore.least}>
      {#each LEAST as level (level)}<option value={level}>{t().console.levels[level]}</option>{/each}
    </select>
  </div>
  {#if !consoleStore.log.length}
    <p class="muted none">{t().console.logEmpty}</p>
  {:else if !matching.length}
    <p class="muted none">{t().console.noMatch}</p>
  {:else}
    <FollowList items={matching} {row} label={t().console.log} newBelow={(n) => plural(t().console.newBelow, n)} bind:follow />
  {/if}
</section>

<style>
  .pane {
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow: hidden;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px 8px 14px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    font-size: 14px;
  }
  .bar .input {
    flex: 1;
    min-width: 60px;
    margin-left: 6px;
  }
  .none {
    margin: auto;
    padding: 12px 18px;
    max-width: 56ch;
    text-align: center;
  }
  .line {
    display: flex;
    gap: 10px;
    padding: 1px 14px;
    font-family: var(--mono);
    font-size: 12.5px;
    line-height: 1.55;
    -webkit-user-select: text;
    user-select: text;
  }
  .line:first-child {
    margin-top: 6px;
  }
  .line:last-child {
    margin-bottom: 6px;
  }
  .time {
    flex: none;
    color: var(--text-muted);
  }
  .level {
    flex: none;
    width: 5ch;
    font-weight: 600;
    text-transform: uppercase;
    color: var(--text-muted);
  }
  .text {
    min-width: 0;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }
  .module {
    color: var(--text-2);
  }
  .Error .level,
  .mismatch,
  .framing {
    color: var(--critical-text);
  }
  .Warn .level,
  .lost {
    color: var(--warning-text);
  }
  .Info .level,
  .event .level {
    color: var(--good-text);
  }
  .Debug .text,
  .Trace .text {
    color: var(--text-muted);
  }
  /* A start is a line between two lives of the board. */
  .connected,
  .started {
    margin: 4px 0;
    border-top: 1px solid var(--border-strong);
    padding-top: 4px;
    font-weight: 600;
  }
  .connected:first-child,
  .started:first-child {
    border-top: none;
  }
</style>
