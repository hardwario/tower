<script lang="ts">
  // What happened at the nodes, the newest first: read from the history, kept current by the nodes, older
  // pages on demand.
  import { api, follow as followEvents } from "../api";
  import { ago, dayOf, exactTime, timeOfDay } from "../format";
  import { t } from "../i18n/index.svelte";
  import { live } from "../live.svelte";
  import { nav } from "../nav.svelte";
  import { eventText, newestFirst, nodeName, propIcon } from "../props";
  import type { EventRecord, EventSample, EventsQuery } from "../types";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";

  let {
    of = {},
    limit = 8,
    follow = true,
    named = false,
    dated = false,
  }: {
    of?: Omit<EventsQuery, "limit" | "before">;
    /** How many at first, and how many more each time. */
    limit?: number;
    /** Events that come now belong to it. */
    follow?: boolean;
    /** Say which node it was. */
    named?: boolean;
    /** The time of day under each day, instead of how long ago it was. */
    dated?: boolean;
  } = $props();

  /** Pages of the history, and what came since: together more than `room`, which is what shows. */
  let read = $state.raw<EventRecord[]>([]);
  let came = $state.raw<EventSample[]>([]);
  let room = $state(0);
  let more = $state(false);
  let loading = $state(true);
  let error = $state.raw<unknown>(null);

  const question = $derived(JSON.stringify({ of, limit }));

  $effect(() => {
    const { of, limit } = JSON.parse(question) as { of: EventsQuery; limit: number };
    [came, read, room, error] = [[], [], limit, null];
    const { ready, stop } = followEvents("node-event", (e) => {
      const mine = (!of.addrs || of.addrs.includes(e.addr)) && (of.prop === undefined || of.prop === e.prop);
      if (!follow || !mine) return;
      came = [...came, e];
      // The history has most of them by now: a page left open for weeks keeps no more than it shows.
      if (came.length > room) void load();
    });
    void ready.then(() => load());
    return stop;
  });

  /** Read what there is room for, or the next page of it. */
  async function load(before?: number) {
    const asked = question;
    loading = true;
    try {
      const limit_ = before === undefined ? room : limit;
      const page = await api.events({ ...of, limit: limit_, before });
      if (asked !== question) return;
      read = before === undefined ? page : [...read, ...page];
      came = came.filter((e) => e.ts >= (read[0]?.ts ?? 0));
      more = page.length === limit_;
      error = null;
    } catch (e) {
      if (asked === question) error = e;
    } finally {
      if (asked === question) loading = false;
    }
  }

  function older() {
    room += limit;
    if (all.length < room && more) void load(read.at(-1)?.id);
  }

  const all = $derived(newestFirst<EventSample>([...came, ...read]));
  const events = $derived(all.slice(0, room));
  const nodeOf = (addr: number) => live.nodes.find((n) => n.addr_num === addr);
</script>

{#if !events.length}
  {#if error === null}<p class="pad muted">{loading ? t().common.loading : t().node.noEvents}</p>{/if}
{:else}
  <ul>
    {#each events as e, i (`${e.addr}/${e.prop}/${e.counter}/${e.ts}`)}
      {const node = $derived(nodeOf(e.addr))}
      {#if dated && (i === 0 || dayOf(events[i - 1].ts) !== dayOf(e.ts))}<li class="day">{dayOf(e.ts)}</li>{/if}
      <li>
        <span class="icon"><Icon name={propIcon(e.prop)} size={15} /></span>
        <span class="what">
          {eventText(t(), e.prop, e.value)}{#if e.count > 1 && typeof e.value === "string"}{` (${e.count}×)`}{/if}
        </span>
        {#if named}
          {#if node}
            <button class="link" type="button" onclick={() => nav.openNode(e.addr)}>{nodeName(t(), node)}</button>
          {:else}
            <span class="muted">{t().kinds.unknown}</span>
          {/if}
        {/if}
        <time class="muted tabular" title={exactTime(e.ts)}>{dated ? timeOfDay(e.ts) : ago(t(), e.ts, live.nowMs)}</time>
      </li>
    {/each}
  </ul>
  {#if more || all.length > room}
    <div class="older">
      <button class="btn ghost" type="button" data-action="older" disabled={loading} onclick={older}>
        {t().node.older}
      </button>
    </div>
  {/if}
{/if}
{#if error !== null}<div class="pad"><Failure {error} /></div>{/if}

<style>
  ul {
    margin: 0;
    padding: 4px 0;
    list-style: none;
  }
  li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 7px 16px;
  }
  .day {
    padding: 12px 16px 4px;
    color: var(--text-2);
    font-size: 12.5px;
    font-weight: 600;
  }
  .icon {
    display: flex;
    color: var(--text-muted);
  }
  .what {
    flex: 1;
    min-width: 0;
  }
  time {
    font-size: 12.5px;
    white-space: nowrap;
  }
  .pad {
    margin: 0;
    padding: 14px 16px;
  }
  .older {
    padding: 0 10px 10px;
  }
  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--text-2);
    cursor: pointer;
  }
  .link:hover {
    text-decoration: underline;
  }
</style>
