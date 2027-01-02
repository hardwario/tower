<script lang="ts">
  // What the nodes said, as far back as this computer keeps it: a chart for each quantity with a line for
  // each node, and the events. One choice of the nodes and the time holds for all of it.
  import ActivityChart from "../lib/components/ActivityChart.svelte";
  import EventList from "../lib/components/EventList.svelte";
  import Failure from "../lib/components/Failure.svelte";
  import HoursControl from "../lib/components/HoursControl.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import Menu from "../lib/components/Menu.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import SavedFile from "../lib/components/SavedFile.svelte";
  import Tabs from "../lib/components/Tabs.svelte";
  import { followActivity } from "../lib/activity.svelte";
  import { api } from "../lib/api";
  import { dayOf, fileSize } from "../lib/format";
  import { fill, i18n, plural, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { movingHint } from "../lib/moving";
  import { nav } from "../lib/nav.svelte";
  import { LINES, lineColors } from "../lib/palette";
  import { isReading, kindIcon, nodeName, propName, quantity, quantityName, rank } from "../lib/props";
  import { SIGNAL } from "../lib/radio";
  import { Span } from "../lib/span.svelte";
  import type { Exported, HistoryInfo, Node } from "../lib/types";
  import QuantityCard, { type Line } from "./history/QuantityCard.svelte";
  import Switched from "./history/Switched.svelte";

  let info = $state.raw<HistoryInfo | null>(null);
  let failed = $state.raw<unknown>(null);
  let part = $state<"values" | "events">("values");
  /** The nodes chosen, by address; none chosen means all of them. */
  let chosen = $state.raw<number[]>([]);
  const span = new Span();

  api.historyInfo().then((i) => (info = i), (e) => (failed = e));

  /** The nodes that the history knows something of. */
  const nodes = $derived.by(() => {
    const known = new Set((info ? info[part] : []).map((s) => s.addr));
    return live.nodes.filter((n) => known.has(n.addr_num));
  });
  const shown = $derived.by(() => {
    const some = nodes.filter((n) => chosen.includes(n.addr_num));
    return some.length ? some : nodes;
  });
  /** By the address, so that a new name does not change the colour. */
  const inOrder = $derived(nodes.map((n) => n.addr_num).sort((a, b) => a - b));
  const colors = $derived(lineColors(inOrder, shown.map((n) => n.addr_num)));
  /** More nodes than colours: the first of them are drawn. */
  const tooMany = $derived(part === "values" && shown.length > LINES);

  function choose(node: Node) {
    const addr = node.addr_num;
    chosen = chosen.includes(addr) ? chosen.filter((a) => a !== addr) : [...chosen, addr];
  }

  /** Everything that can be drawn of the nodes shown, with its colour. */
  const lines = $derived.by(() => {
    if (!info) return [];
    const kept = new Set(info.values.map((s) => `${s.addr}/${s.prop}`));
    return shown.flatMap((node) => {
      const color = colors.get(node.addr_num);
      const props = node.table ? (live.tables[node.table]?.props ?? []) : [];
      if (!color) return [];
      return props
        .filter((p) => (p.access === "state" || p.access === "control") && kept.has(`${node.addr_num}/${p.name}`))
        .map((prop): Line => ({ node, prop, name: nodeName(t(), node), color }));
    });
  });

  const numbers = $derived.by(() => {
    const all = new Map<string, Line[]>();
    for (const line of lines.filter((l) => l.prop.type === "number" && isReading(l.prop))) {
      const key = quantity(line.prop.name);
      all.set(key, [...(all.get(key) ?? []), line]);
    }
    // What most of the nodes have is what they are compared by.
    const nodesOf = (of: Line[]) => new Set(of.map((l) => l.node.addr_num)).size;
    return [...all]
      .sort(([a, as], [b, bs]) => nodesOf(bs) - nodesOf(as) || rank({ name: a }) - rank({ name: b }))
      .map(([name, of]) => ({ name, lines: compared(of) }));
  });

  /** Of several nodes their main reading each; of one node every sensor it has. */
  function compared(of: Line[]): Line[] {
    if (shown.length === 1) {
      return of.map((l, i) => ({ ...l, name: propName(t(), l.prop.name), color: `var(--c${(i % LINES) + 1})` }));
    }
    return shown.flatMap((node) => {
      const own = of.filter((l) => l.node === node);
      return own.find((l) => !l.prop.name.endsWith("/system")) ?? own[0] ?? [];
    });
  }

  const switches = $derived(
    lines
      .filter((l) => l.prop.type === "bool")
      .map((l) => ({ ...l, name: shown.length === 1 ? propName(t(), l.prop.name) : `${l.name} · ${propName(t(), l.prop.name)}` })),
  );

  /** How well the gateway heard each of them, which is what a hole in the charts above may come from. */
  const signals = $derived.by(() => {
    const heard = new Set((info?.values ?? []).filter((s) => s.prop === SIGNAL.name).map((s) => s.addr));
    return shown.flatMap((node): Line[] => {
      const color = colors.get(node.addr_num);
      return color && heard.has(node.addr_num) ? [{ node, prop: SIGNAL, name: nodeName(t(), node), color }] : [];
    });
  });

  const happened = $derived((info?.events ?? []).filter((s) => shown.some((n) => n.addr_num === s.addr)));
  const activity = followActivity(() => ({
    series: part === "events" ? happened : [],
    span: span.seconds,
    end: span.end,
    points: 72,
  }));
  /** Apart from the nodes, which change at every report: the time would be another one each time. The list
   * waits until the chart above it is no longer moved. */
  let time = $state.raw(span.fixed());
  $effect(() => {
    const next = span.fixed();
    const wait = setTimeout(() => (time = next), 200);
    return () => clearTimeout(wait);
  });
  const events = $derived({ ...(chosen.length ? { addrs: shown.map((n) => n.addr_num) } : {}), ...time });

  const moment = $derived(
    new Intl.DateTimeFormat(i18n.locale, { weekday: "short", day: "numeric", month: "numeric", hour: "numeric", minute: "2-digit" }),
  );
  const reaches = $derived(info?.oldest_ts !== null && info !== null && info.oldest_ts < span.from);

  let exporting = $state(false);
  let exported = $state.raw<Exported | null>(null);
  let exportError = $state.raw<unknown>(null);

  async function save(all: boolean) {
    [exporting, exported, exportError] = [true, null, null];
    try {
      const mine = (s: { addr: number }) => shown.some((n) => n.addr_num === s.addr);
      const series = all || !chosen.length || !info ? null : [...info.values, ...info.events].filter(mine);
      exported = await api.exportHistory(all ? 0 : span.from, span.end ?? Math.floor(Date.now() / 1000) + 1, series);
    } catch (e) {
      exportError = e;
    } finally {
      exporting = false;
    }
  }
</script>

<div class="view">
  <PageHead
    page="history"
    sub={info?.oldest_ts ? fill(t().history.since, { day: dayOf(info.oldest_ts), size: fileSize(info.bytes) }) : t().history.subtitle}
  >
    {#if nodes.length}
      <Menu
        button={{ icon: exporting ? "loader" : "download", text: t().common.export }}
        items={[
          { label: t().history.exportShown, icon: "table", action: "export-shown", disabled: exporting, onclick: () => save(false) },
          { label: t().history.exportAll, icon: "folder", action: "export-all", disabled: exporting, onclick: () => save(true) },
        ]}
      />
    {/if}
  </PageHead>

  <SavedFile file={exported} error={exportError} onclose={() => (exported = exportError = null)} />

  {#if failed !== null}
    <div class="card pad"><Failure error={failed} /></div>
  {:else if info && !info.values.length && !info.events.length}
    <section class="card empty">
      <Icon name="chart" size={28} />
      <h2>{t().history.empty}</h2>
      <p>{t().history.emptyBody}</p>
      <button class="btn" type="button" onclick={() => nav.open("nodes")}>{t().history.toNodes}</button>
    </section>
  {:else if info}
    <div class="tools">
      <HoursControl {span} />
      <div class="when">
        <button class="btn ghost icon" type="button" data-action="earlier" title={t().history.earlier} aria-label={t().history.earlier} disabled={!reaches} onclick={() => span.earlier()}>
          <Icon name="chevron-left" size={16} />
        </button>
        <span class="tabular" role="status">
          {span.end === null
            ? fill(t().history.untilNow, { from: moment.format(span.from * 1000) })
            : fill(t().history.between, { from: moment.format(span.from * 1000), to: moment.format(span.to * 1000) })}
        </span>
        <button class="btn ghost icon" type="button" data-action="later" title={t().history.later} aria-label={t().history.later} disabled={span.end === null} onclick={() => span.later()}>
          <Icon name="chevron-right" size={16} />
        </button>
        {#if span.moved}
          <button class="btn" type="button" data-action="now" onclick={() => span.last()}>{t().history.now}</button>
        {/if}
      </div>
    </div>

    {#if nodes.length > 1}
      <div class="nodes" role="group" aria-label={t().history.nodes}>
        <button class={["chip", { on: !chosen.length }]} type="button" aria-pressed={!chosen.length} onclick={() => (chosen = [])}>{t().history.all}</button>
        {#each nodes as node (node.addr)}
          {const on = $derived(chosen.includes(node.addr_num))}
          <button class={["chip", { on }]} type="button" data-addr={node.addr} aria-pressed={on} onclick={() => choose(node)}>
            {#if part === "values" && colors.has(node.addr_num) && shown.length > 1}
              <span class="key" style:background={colors.get(node.addr_num)}></span>
            {:else}
              <Icon name={kindIcon(node.kind)} size={13} />
            {/if}
            {nodeName(t(), node)}
          </button>
        {/each}
      </div>
    {/if}

    <Tabs
      label={t().history.title}
      value={part}
      tabs={[
        { key: "values", label: t().history.values },
        { key: "events", label: t().history.events },
      ]}
      onchange={(key) => (part = key)}
    />

    <p class="muted small hint">{movingHint()}</p>

    {#if part === "values"}
      {#if tooMany}<p class="muted small">{fill(t().history.tooMany, { n: LINES })}</p>{/if}
      {#each numbers as q (q.name)}
        <QuantityCard title={quantityName(t(), q.name)} lines={q.lines} {span} />
      {/each}
      {#if switches.length}<Switched lines={switches} {span} />{/if}
      {#if !numbers.length && !switches.length}<p class="card pad muted">{t().history.noValues}</p>{/if}
      {#if signals.length}<QuantityCard title={propName(t(), SIGNAL.name)} lines={signals} {span} />{/if}
    {:else}
      {#if activity.activity && (activity.total || span.moved)}
        <section class="card pad">
          <p class="count">{plural(t().history.count, activity.total)}</p>
          <ActivityChart activity={activity.activity} {span} window={activity.window} color="var(--c1)" label={t().history.events} />
        </section>
      {/if}
      <section class="card"><EventList of={events} limit={50} follow={span.end === null} named dated /></section>
    {/if}
  {/if}
</div>

<style>
  .pad {
    margin: 0;
    padding: 14px 16px;
  }
  .hint {
    margin: -4px 0 -6px;
  }
  .tools {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 8px 16px;
  }
  .when {
    display: flex;
    align-items: center;
    gap: 4px;
    color: var(--text-2);
    font-size: 13px;
  }
  .nodes {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 7px;
    height: 28px;
    padding: 0 11px;
    border: 1px solid var(--border);
    border-radius: 14px;
    background: var(--surface);
    color: var(--text-2);
    font-size: 13px;
    white-space: nowrap;
    cursor: pointer;
  }
  .chip:hover {
    border-color: var(--border-strong);
    color: var(--text);
  }
  .chip.on {
    border-color: var(--text-2);
    color: var(--text);
    font-weight: 500;
  }
  .key {
    width: 9px;
    height: 9px;
    border-radius: 50%;
  }
  .count {
    margin: 0 0 8px;
    font-size: 14.5px;
    font-weight: 600;
  }
</style>
