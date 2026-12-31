<script lang="ts">
  // The registry as a table (docs/gui/design.md, *Nodes*): health, name (renamed in place), kind,
  // address, class, when last heard, signal, queued downlinks; a new key; remove with an inline confirm.
  import { api } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import { NAME_MAX_BYTES, ago, explain, health, nameBytes, shortAddr } from "../../lib/format";
  import { fill, plural, t, type Messages } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import type { Node } from "../../lib/types";

  let editing = $state<string | null>(null);
  let draft = $state("");
  let confirming = $state<string | null>(null);
  /** The address of the node an action is under way for. */
  let busy = $state<string | null>(null);
  let error = $state<{ addr: string; text: string } | null>(null);

  const nowS = $derived.by(() => {
    void live.tick;
    return Date.now() / 1000;
  });

  function kindName(m: Messages, kind: string): string {
    return kind in m.kinds ? m.kinds[kind as keyof Messages["kinds"]] : kind || m.kinds.unknown;
  }

  function label(n: Node): string {
    return n.name || t().nodes.unnamed;
  }

  function edit(n: Node) {
    confirming = null;
    error = null;
    editing = n.addr;
    draft = n.name;
  }

  function focus(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  async function rename(n: Node) {
    const name = draft.trim();
    if (!name || name === n.name) {
      editing = null;
      return;
    }
    busy = n.addr;
    try {
      await api.renameNode(n.addr, name);
      editing = null;
      error = null;
    } catch (e) {
      error = { addr: n.addr, text: explain(t(), e) };
    } finally {
      busy = null;
    }
  }

  /** One request to the gateway about a node: its error shows under the row. */
  async function ask(n: Node, request: () => Promise<void>) {
    busy = n.addr;
    try {
      await request();
      confirming = null;
      error = null;
    } catch (e) {
      error = { addr: n.addr, text: explain(t(), e) };
    } finally {
      busy = null;
    }
  }
</script>

<div class="card wrap">
  <table>
    <thead>
      <tr>
        <th class="dot-col"><span class="sr">{t().nodes.good}</span></th>
        <th>{t().nodes.name}</th>
        <th>{t().nodes.kind}</th>
        <th>{t().nodes.address}</th>
        <th>{t().nodes.class}</th>
        <th>{t().nodes.lastSeen}</th>
        <th class="num">{t().nodes.signal}</th>
        <th class="actions"><span class="sr">{t().nodes.actions}</span></th>
      </tr>
    </thead>
    <tbody>
      {#each live.nodes as n (n.addr)}
        {const h = $derived(health(n, nowS))}
        {const tooLong = $derived(editing === n.addr && nameBytes(draft.trim()) > NAME_MAX_BYTES)}
        <tr data-addr={n.addr} class={{ dim: busy === n.addr }}>
          <td class="dot-col">
            <span class="dot {h}" title={t().nodes[h]}></span>
          </td>
          <td><div class="name">
            {#if editing === n.addr}
              <input
                class={["input", { bad: tooLong }]}
                aria-label={t().nodes.name}
                title={t().nodes.renameHint}
                bind:value={draft}
                {@attach focus}
                disabled={busy === n.addr}
                onkeydown={(e) => {
                  if (e.key === "Enter" && !tooLong) rename(n);
                  if (e.key === "Escape") editing = null;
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
          <td>{kindName(t(), n.kind)}</td>
          <td class="mono" title={n.addr}>{shortAddr(n.addr)}</td>
          <td>{n.sleeping ? t().nodes.sleeping : t().nodes.listening}</td>
          <td class="tabular">{ago(t(), n.heard_ts, nowS * 1000)}</td>
          <td class="num tabular">{n.rssi === null ? "" : `${n.rssi} dBm`}</td>
          <td class="actions">
            {#if editing === n.addr}
              <button class="btn" type="button" disabled={tooLong || busy === n.addr} onclick={() => rename(n)}>
                {t().common.save}
              </button>
              <button class="btn ghost" type="button" onclick={() => (editing = null)}>{t().common.cancel}</button>
            {:else if confirming === n.addr}
              <button
                class="btn danger"
                type="button"
                disabled={busy === n.addr}
                onclick={() => ask(n, () => api.removeNode(n.addr))}
              >
                {t().common.remove}
              </button>
              <button class="btn ghost" type="button" onclick={() => (confirming = null)}>{t().common.cancel}</button>
            {:else}
              <button class="btn ghost icon" type="button" aria-label={t().common.rename} title={t().common.rename} onclick={() => edit(n)}>
                <Icon name="edit" size={14} />
              </button>
              <button
                class="btn ghost icon"
                type="button"
                aria-label={t().nodes.renewKey}
                title={t().nodes.renewKey}
                disabled={n.renewing || busy === n.addr}
                onclick={() => ask(n, () => api.renewNodeKey(n.addr))}
              >
                <Icon name="key" size={14} />
              </button>
              <button
                class="btn ghost icon"
                type="button"
                aria-label={t().common.remove}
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
    overflow-x: auto;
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
  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--text-muted);
  }
  .dot.good {
    background: var(--good);
    box-shadow: 0 0 0 3px color-mix(in srgb, var(--good) 20%, transparent);
  }
  .dot.late {
    background: var(--warning);
  }
  .dot.lost {
    background: var(--critical);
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
  .btn.icon {
    width: 28px;
    height: 28px;
    padding: 0;
    justify-content: center;
    color: var(--text-muted);
  }
  .btn.icon:hover {
    color: var(--text);
  }
  .btn.danger {
    background: var(--critical);
    border-color: var(--critical);
    color: #fff;
  }
  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
  }
</style>
