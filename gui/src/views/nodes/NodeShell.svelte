<script lang="ts">
  // The commands of a node, over the radio: what was sent, what it answered, and what still waits for it.
  import { api, follow } from "../../lib/api";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { explain, nameBytes, remaining } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { confirmsWithin } from "../../lib/pending.svelte";
  import type { Node, ShellRecord } from "../../lib/types";

  let { node }: { node: Node } = $props();

  /** What a request over the radio has room for. */
  const MAX_BYTES = 56;
  const commands = $derived(["help", "system status", "system settings print", ...(node.kind === "thermostat" ? ["thermostat program"] : [])]);

  let records = $state.raw<ShellRecord[]>([]);
  /** Lines of this page that have no answer yet, by their ids. */
  let sent = $state<{ id: string; line: string }[]>([]);
  let line = $state("");
  let sending = $state(false);
  let error = $state.raw<unknown>(null);
  let input = $state<HTMLInputElement>();

  const addr = $derived(node.addr_num);
  const tooLong = $derived(nameBytes(line.trim()) > MAX_BYTES);
  /** What the gateway holds for the node, and what has not reached its queue yet. */
  const waiting = $derived.by(() => {
    const queued = node.queue.flatMap((q) => (q.kind === "shell" ? [{ id: q.id, line: q.line, ref: q.ref }] : []));
    const mine = sent.filter((s) => !queued.some((q) => q.id === s.id)).map((s) => ({ ...s, ref: null }));
    return [...queued, ...mine].filter((w) => !records.some((r) => r.id === w.id));
  });

  $effect(() => {
    const of = addr;
    const read = async () => {
      try {
        const now = await api.nodeShellLog(of);
        if (of !== addr) return;
        records = now;
        sent = sent.filter((s) => !now.some((r) => r.id === s.id));
      } catch (e) {
        error = e;
      }
    };
    const { ready, stop } = follow("node-shell", (e) => e.addr === of && e.done && void read());
    void ready.then(read);
    return stop;
  });

  async function send(what: string) {
    const text = what.trim();
    if (!text || tooLong || sending) return;
    sending = true;
    error = null;
    try {
      const { id } = await api.nodeShell(addr, text);
      sent.push({ id, line: text });
      // What is being written stays when one of the suggested commands was sent.
      if (line.trim() === text) line = "";
    } catch (e) {
      error = e;
    } finally {
      sending = false;
      input?.focus();
    }
  }

  /** The newest answer stays in view. */
  function atEnd(el: HTMLElement) {
    void [records.length, waiting.length];
    el.scrollTop = el.scrollHeight;
  }
</script>

<div class="card shell">
  <div class="out" role="log" aria-label={t().node.tabs.shell} {@attach atEnd}>
    {#if !records.length && !waiting.length}
      <p class="muted intro">{t().node.shellIntro}</p>
    {/if}
    {#each records as r (r.id)}
      <div class="entry">
        <div class="line mono"><Icon name="chevron-right" size={13} />{r.line ?? "?"}</div>
        {#if r.answer?.text}<pre class="mono">{r.answer.text}</pre>{/if}
        {#if r.answer?.truncated}<p class="warn-text small">{t().node.shellCut}</p>{/if}
        {#if r.answer?.error || r.error}
          <p class="error small">{explain(t(), { code: "refused", refusal: (r.answer?.error ?? r.error)?.code, message: (r.answer?.error ?? r.error)?.message })}</p>
        {:else if r.answer && !r.answer.text}
          <p class="muted small"><Icon name="check" size={12} /> {t().console.results.Ok}</p>
        {/if}
      </div>
    {/each}
    {#each waiting as w (w.id)}
      <div class="entry">
        <div class="line mono"><Icon name="chevron-right" size={13} />{w.line}</div>
        <p class="muted small wait">
          <Icon name={node.class === "listening" ? "loader" : "timer"} size={12} />
          {node.class === "listening"
            ? t().node.shellWaiting
            : fill(t().node.shellSleeping, { time: remaining(t(), confirmsWithin(node)) })}
          {#if w.ref !== null}
            <button class="link" type="button" data-action="drop" onclick={() => api.dropQueued(node.addr, w.ref).catch((e) => (error = e))}>
              {t().node.shellDrop}
            </button>
          {/if}
        </p>
      </div>
    {/each}
  </div>
  {#if error !== null}<div class="failure"><Failure {error} /></div>{/if}
  <form
    onsubmit={(e) => {
      e.preventDefault();
      void send(line);
    }}
  >
    <input
      class="input mono"
      bind:this={input}
      bind:value={line}
      aria-label={t().node.command}
      placeholder={t().node.command}
      autocomplete="off"
      autocapitalize="off"
      spellcheck="false"
      disabled={!live.online}
    />
    <button class="btn primary" type="submit" disabled={!live.online || sending || tooLong || !line.trim()}>
      <Icon name="send" size={14} />{t().node.send}
    </button>
  </form>
  <div class="try">
    {#if tooLong}
      <span class="error small" role="alert">{t().node.shellTooLong}</span>
    {:else}
      <span class="muted small">{t().node.shellTry}</span>
      {#each commands as c (c)}
        <button class="chip mono" type="button" disabled={!live.online || sending} onclick={() => send(c)}>{c}</button>
      {/each}
    {/if}
  </div>
</div>

<style>
  .shell {
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .out {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-height: 180px;
    max-height: min(52vh, 560px);
    padding: 16px;
    overflow-y: auto;
  }
  .intro {
    margin: auto;
    text-align: center;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 4px;
    font-weight: 600;
  }
  pre {
    margin: 4px 0 0 17px;
    overflow-x: auto;
    color: var(--text-2);
    line-height: 1.5;
    -webkit-user-select: text;
    user-select: text;
  }
  .entry p {
    margin: 4px 0 0 17px;
  }
  .wait {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 6px;
  }
  .failure {
    padding: 0 16px 10px;
  }
  form {
    display: flex;
    gap: 8px;
    padding: 12px 12px 8px;
    border-top: 1px solid var(--border);
  }
  form .input {
    flex: 1;
  }
  .try {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    padding: 0 14px 12px;
  }
  .chip {
    height: 24px;
    padding: 0 9px;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: var(--surface-2);
    color: var(--text-2);
    font-size: 12px;
    cursor: pointer;
  }
  .chip:hover:not(:disabled) {
    border-color: var(--border-strong);
    color: var(--text);
  }
  .chip:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--focus);
    cursor: pointer;
  }
</style>
