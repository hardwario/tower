<script lang="ts">
  // The registry as a table (docs/gui/design.md, *Nodes*): health, name (renamed in place), kind,
  // address, class, when last heard, signal, queued downlinks; a new key; remove with an inline confirm.
  // In a narrow window the less needed columns go.
  import { tick } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { api } from "../../lib/api";
  import Confirm from "../../lib/components/Confirm.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { NAME_MAX_BYTES, ago, exactTime, explain, nameBytes, shortAddr } from "../../lib/format";
  import { fill, plural, t, type Messages } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import type { Node } from "../../lib/types";

  let editing = $state<string | null>(null);
  let draft = $state("");
  let confirming = $state<string | null>(null);
  let wrap = $state<HTMLDivElement>();
  /** The addresses of the nodes an action is under way for. */
  const busy = new SvelteSet<string>();
  let error = $state<{ addr: string; text: string } | null>(null);

  const nowS = $derived.by(() => {
    void live.tick;
    return Date.now() / 1000;
  });

  function kindName(m: Messages, kind: string | null): string {
    if (kind === null) return m.kinds.unknown;
    return kind in m.kinds ? m.kinds[kind as keyof Messages["kinds"]] : kind;
  }

  function label(n: Node): string {
    return n.name ?? t().nodes.unnamed;
  }

  /** What a button of a row does, and to which node. */
  function named(action: string, n: Node): string {
    return `${action}: ${n.name ?? shortAddr(n.addr)}`;
  }

  const TONE: Record<Node["health"], string> = { good: "on", late: "warn", lost: "bad", unknown: "" };

  function edit(n: Node) {
    confirming = null;
    error = null;
    editing = n.addr;
    draft = n.name ?? "";
  }

  function focus(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  async function rename(n: Node) {
    const name = draft.trim();
    if (!name || name === n.name || (await ask(n, () => api.renameNode(n.addr, name)))) {
      if (editing === n.addr) close(n, "rename");
    }
  }

  /** Done with a row's editor or question: the keyboard goes back to the button that opened it. */
  function close(n: Node, opener: "rename" | "remove") {
    editing = confirming = null;
    void tick().then(() =>
      wrap?.querySelector<HTMLButtonElement>(`tr[data-addr="${n.addr}"] [data-action="${opener}"]`)?.focus(),
    );
  }

  /** One request to the gateway about a node, and whether it was done: its error shows under the row. */
  async function ask(n: Node, request: () => Promise<void>): Promise<boolean> {
    busy.add(n.addr);
    if (error?.addr === n.addr) error = null;
    try {
      await request();
      return true;
    } catch (e) {
      error = { addr: n.addr, text: explain(t(), e) };
      return false;
    } finally {
      busy.delete(n.addr);
    }
  }

  async function remove(n: Node) {
    await ask(n, () => api.removeNode(n.addr));
    if (confirming === n.addr) confirming = null;
  }
</script>

<div class="card wrap" bind:this={wrap}>
  <table>
    <thead>
      <tr>
        <th class="dot-col"><span class="sr">{t().nodes.health}</span></th>
        <th>{t().nodes.name}</th>
        <th class="least">{t().nodes.kind}</th>
        <th>{t().nodes.address}</th>
        <th class="less">{t().nodes.class}</th>
        <th>{t().nodes.lastSeen}</th>
        <th class="num less">{t().nodes.signal}</th>
        <th class="actions"><span class="sr">{t().nodes.actions}</span></th>
      </tr>
    </thead>
    <tbody>
      {#each live.nodes as n (n.addr)}
        {const tooLong = $derived(editing === n.addr && nameBytes(draft.trim()) > NAME_MAX_BYTES)}
        <tr data-addr={n.addr} class={{ dim: busy.has(n.addr) }}>
          <td class="dot-col">
            <span class={["dot", TONE[n.health]]} title={t().nodes[n.health]}><span class="sr">{t().nodes[n.health]}</span></span>
          </td>
          <td><div class="name">
            {#if editing === n.addr}
              <input
                class={["input", { bad: tooLong }]}
                aria-label={t().nodes.name}
                title={t().nodes.renameHint}
                aria-invalid={tooLong}
                bind:value={draft}
                {@attach focus}
                disabled={busy.has(n.addr)}
                onkeydown={(e) => {
                  if (e.key !== "Enter" && e.key !== "Escape") return;
                  // The key ends here: the button that gets the focus next would take it for a click.
                  e.preventDefault();
                  if (e.key === "Escape") close(n, "rename");
                  else if (!tooLong) void rename(n);
                }}
              />
            {:else}
              <button class="link" type="button" title={t().common.rename} onclick={() => edit(n)}>
                {label(n)}
              </button>
              {#if n.queued}
                <span class="badge" title={plural(t().nodes.queued, n.queued)}>{n.queued}</span>
              {/if}
              {#if n.renewing}
                <span class="badge" role="img" aria-label={t().nodes.renewing} title={t().nodes.renewing}>
                  <Icon name="key" size={11} />
                </span>
              {/if}
            {/if}
          </div></td>
          <td class="least">{kindName(t(), n.kind)}</td>
          <td class="mono" title={n.addr}>{shortAddr(n.addr)}</td>
          <td class="less">{t().nodes[n.class]}</td>
          <td class="tabular" title={exactTime(n.heard_ts) ?? t().nodes.unknown}>
            {n.heard_ts === null ? t().nodes.notYet : ago(t(), n.heard_ts, nowS * 1000)}
          </td>
          <td class="num tabular less">{n.rssi === null ? "" : `${n.rssi} dBm`}</td>
          <td class="actions">
            {#if editing === n.addr}
              <button class="btn" type="button" disabled={tooLong || busy.has(n.addr)} onclick={() => rename(n)}>
                {t().common.save}
              </button>
              <button class="btn ghost" type="button" onclick={() => close(n, "rename")}>{t().common.cancel}</button>
            {:else if confirming === n.addr}
              <Confirm
                yes={t().common.remove}
                busy={busy.has(n.addr)}
                onyes={() => remove(n)}
                onno={() => close(n, "remove")}
              />
            {:else}
              <button class="btn ghost icon" type="button" data-action="rename" aria-label={named(t().common.rename, n)} title={t().common.rename} onclick={() => edit(n)}>
                <Icon name="edit" size={14} />
              </button>
              <button
                class="btn ghost icon"
                type="button"
                data-action="renew"
                aria-label={named(t().nodes.renewKey, n)}
                title={t().nodes.renewKey}
                disabled={n.renewing || busy.has(n.addr)}
                onclick={() => ask(n, () => api.renewNodeKey(n.addr))}
              >
                <Icon name="key" size={14} />
              </button>
              <button
                class="btn ghost icon"
                type="button"
                data-action="remove"
                aria-label={named(t().common.remove, n)}
                title={t().common.remove}
                onclick={() => {
                  editing = null;
                  error = null;
                  confirming = n.addr;
                }}
              >
                <Icon name="trash" size={14} />
              </button>
            {/if}
          </td>
        </tr>
        {#if tooLong}
          <tr class="note error">
            <td></td>
            <td colspan="7"><span role="alert">{t().nodes.nameTooLong}</span></td>
          </tr>
        {/if}
        {#if confirming === n.addr}
          <tr class="note">
            <td></td>
            <td colspan="7">{fill(t().nodes.removeConfirm, { name: label(n) })}</td>
          </tr>
        {/if}
        {#if error?.addr === n.addr}
          <tr class="note error">
            <td></td>
            <td colspan="7"><span role="alert">{error.text}</span></td>
          </tr>
        {/if}
      {/each}
    </tbody>
  </table>
</div>

<style>
  .wrap {
    container-type: inline-size;
    overflow-x: auto;
  }
  @container (max-width: 770px) {
    .less {
      display: none;
    }
  }
  @container (max-width: 560px) {
    .least {
      display: none;
    }
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  th,
  td {
    padding: 8px 10px;
    text-align: left;
    white-space: nowrap;
  }
  th {
    font-size: 12px;
    font-weight: 500;
    color: var(--text-muted);
    border-bottom: 1px solid var(--border);
  }
  tbody tr + tr td {
    border-top: 1px solid var(--border);
  }
  tbody tr.note td {
    border-top: none;
    padding-top: 0;
    white-space: normal;
    color: var(--text-2);
    font-size: 13px;
  }
  tbody tr.note.error td {
    color: var(--critical);
  }
  .dim {
    opacity: 0.6;
  }
  .num {
    text-align: right;
  }
  .dot-col {
    width: 18px;
    padding-right: 0;
  }
  .dot.on {
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--good) 20%, transparent);
  }
  .name {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .name .input {
    width: 180px;
  }
  .input.bad {
    border-color: var(--critical);
  }
  .link {
    padding: 0;
    border: none;
    background: none;
    font-weight: 500;
    cursor: text;
  }
  .link:hover {
    text-decoration: underline dotted;
  }
  .badge {
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--surface-2);
    color: var(--text-2);
    font-size: 11px;
    line-height: 18px;
    text-align: center;
  }
  .actions {
    width: 1%;
    text-align: right;
  }
  .actions .btn + .btn {
    margin-left: 4px;
  }
</style>
