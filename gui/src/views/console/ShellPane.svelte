<script lang="ts">
  // The board's shell: what was sent and answered, and the prompt with its history and Tab completion.
  import { onMount, tick } from "svelte";
  import { api } from "../../lib/api";
  import { complete, recall, shellRows, type ShellRow } from "../../lib/console-lines";
  import { consoleStore } from "../../lib/console.svelte";
  import FollowList from "../../lib/components/FollowList.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { explain } from "../../lib/format";
  import { fill, plural, t } from "../../lib/i18n/index.svelte";
  import type { Completions } from "../../lib/types";

  /** `foreign`: the board's firmware is from another version, so it would take no command. */
  let { up, foreign }: { up: boolean; foreign: boolean } = $props();
  const ready = $derived(up && !foreign);
  const hint = $derived(!up ? t().console.notConnected : foreign ? t().console.flashFirst : t().console.command);

  let input = $state<HTMLInputElement>();
  let follow = $state(true);
  let note = $state<{ text: string; bad: boolean } | null>(null);
  /** What Tab offers: behind `kept`, with `rest` after the cursor; `at` is the one in the line. */
  let offer = $state.raw<{ kept: string; rest: string; items: Completions["items"]; more: boolean; at: number | null } | null>(
    null,
  );
  /** Where the arrow keys are in the history, and the line they started from. */
  let past = $state.raw<{ began: string; at: number } | null>(null);
  /** Answers to an older Tab are about a line that is gone. */
  let asked = 0;

  const rows = $derived(shellRows(consoleStore.shell));

  onMount(() => input?.focus());

  /** Put `line` into the prompt with the cursor at `cursor`. */
  async function put(line: string, cursor = line.length) {
    consoleStore.line = line;
    await tick();
    input?.setSelectionRange(cursor, cursor);
  }

  async function run() {
    if (foreign) return;
    offer = null;
    past = null;
    note = null;
    asked++;
    follow = true;
    try {
      await consoleStore.run();
    } catch (e) {
      note = { text: explain(t(), e), bad: true };
    }
  }

  async function tab() {
    if (!input || foreign) return;
    const cursor = input.selectionStart ?? consoleStore.line.length;
    const [before, rest] = [consoleStore.line.slice(0, cursor), consoleStore.line.slice(cursor)];
    const question = ++asked;
    note = null;
    try {
      const found = await api.consoleComplete(before, rest);
      if (question !== asked || consoleStore.line !== before + rest) return;
      if (!found?.items.length) {
        note = { text: found ? t().console.nothing : t().console.silent, bad: false };
        return;
      }
      const done = complete(found);
      offer = done.choices.length ? { kept: found.kept, rest, items: done.choices, more: found.more, at: null } : null;
      await put(done.before + rest, done.before.length);
    } catch (e) {
      note = { text: explain(t(), e), bad: true };
    }
  }

  /** Put the choice `at` into the line; `take`: and be done with choosing. */
  async function choose(at: number, take: boolean) {
    if (!offer) return;
    const { kept, rest, items } = offer;
    const before = kept + items[at].text + (take ? items[at].then : "");
    offer = take ? null : { ...offer, at };
    await put(before + rest, before.length);
    if (take) input?.focus();
  }

  function move(step: -1 | 1) {
    if (!offer) return;
    const n = offer.items.length;
    void choose(offer.at === null ? (step > 0 ? 0 : n - 1) : (offer.at + step + n) % n, false);
  }

  function history(step: -1 | 1) {
    const began = past?.began ?? consoleStore.line;
    const at = recall(consoleStore.history, began, past?.at ?? null, step);
    past = at === null ? null : { began, at };
    void put(at === null ? began : consoleStore.history[at]);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    switch (e.key) {
      case "Enter":
        if (offer?.at != null) void choose(offer.at, true);
        else void run();
        break;
      // Shift+Tab leaves the prompt, as everywhere.
      case "Tab":
        if (e.shiftKey || e.ctrlKey || e.altKey || e.metaKey) return;
        if (offer) move(1);
        else void tab();
        break;
      case "ArrowUp":
      case "ArrowDown": {
        const step = e.key === "ArrowUp" ? -1 : 1;
        if (offer) move(step);
        else history(step);
        break;
      }
      case "Escape":
        if (!offer) return;
        offer = null;
        break;
      default:
        return;
    }
    e.preventDefault();
  }

  function oninput() {
    asked++;
    offer = null;
    past = null;
    note = null;
  }

  function unanswered(row: Extract<ShellRow, { kind: "unanswered" }>): string {
    const m = t().console;
    const what = fill(row.begun ? m.incomplete : m.unanswered, { line: row.line });
    return row.why ? `${what} (${m.why[row.why]})` : what;
  }
</script>

{#snippet line(r: ShellRow)}
  <div class={["line", r.kind]} data-kind={r.kind}>
    {#if r.kind === "sent"}
      <span class="mark" aria-hidden="true">&gt;</span>{r.text}
    {:else if r.kind === "text"}
      {r.text || " "}
    {:else if r.kind === "done"}
      <span class={r.result === "Ok" ? "fine" : "bad"}>{t().console.results[r.result]}</span>
    {:else if r.kind === "unanswered"}
      {unanswered(r)}
    {:else if r.kind === "hole"}
      {t().console.hole}
    {:else if r.kind === "endless"}
      {fill(t().console.endless, { line: r.line })}
    {/if}
  </div>
{/snippet}

<section class="card pane" aria-label={t().console.shell} data-pane="shell">
  <div class="bar"><h2>{t().console.shell}</h2><span class="muted small">{t().console.shellHint}</span></div>
  {#if rows.length}
    <FollowList items={rows} row={line} label={t().console.shell} newBelow={(n) => plural(t().console.newBelow, n)} bind:follow />
  {:else}
    <p class="muted none">
      {t().console.shellEmpty}
      <button class="btn" type="button" data-action="help" disabled={!ready} onclick={() => put("help").then(run)}>help</button>
    </p>
  {/if}
  {#if offer}
    <div class="offer" id="console-offer" role="listbox" aria-label={t().console.choices}>
      {#each offer.items as item, i (i)}
        <button
          type="button"
          role="option"
          id="console-offer-{i}"
          class={{ active: offer.at === i }}
          aria-selected={offer.at === i}
          tabindex="-1"
          onclick={() => choose(i, true)}>{item.text}</button
        >
      {/each}
      {#if offer.more}<span class="muted">…</span>{/if}
    </div>
  {/if}
  {#if note}<p class={["note", { bad: note.bad }]} role={note.bad ? "alert" : "status"}>{note.text}</p>{/if}
  <div class="prompt">
    <span class="mark" aria-hidden="true">&gt;</span>
    <input
      class="mono"
      name="command"
      autocomplete="off"
      autocapitalize="off"
      spellcheck="false"
      role="combobox"
      aria-label={t().console.command}
      aria-autocomplete="list"
      aria-expanded={offer !== null}
      aria-controls="console-offer"
      aria-activedescendant={offer?.at != null ? `console-offer-${offer.at}` : undefined}
      placeholder={hint}
      bind:this={input}
      bind:value={consoleStore.line}
      {onkeydown}
      {oninput}
    />
    {#if consoleStore.state?.busy}<Icon name="loader" size={14} />{/if}
    <button class="btn" type="button" data-action="send" disabled={!ready || !consoleStore.line.trim()} onclick={run}>
      <Icon name="send" size={14} />{t().console.send}
    </button>
  </div>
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
    align-items: baseline;
    gap: 12px;
    padding: 8px 14px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    font-size: 14px;
  }
  .bar .small {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .none {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    margin: auto;
    padding: 12px 18px;
    text-align: center;
  }
  .none .btn {
    font-family: var(--mono);
    color: var(--text);
  }
  .line {
    padding: 1px 14px;
    font-family: var(--mono);
    font-size: 12.5px;
    line-height: 1.55;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .line:first-child,
  .line.sent {
    margin-top: 6px;
  }
  .line:last-child {
    margin-bottom: 6px;
  }
  .sent {
    font-weight: 600;
  }
  .mark {
    margin-right: 8px;
    color: var(--accent);
    font-family: var(--mono);
    font-weight: 700;
  }
  .fine {
    color: var(--good-text);
  }
  .bad,
  .endless,
  .note.bad {
    color: var(--critical-text);
  }
  .unanswered,
  .hole {
    color: var(--warning-text);
  }
  .note {
    margin: 0;
    padding: 4px 14px;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .offer {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    max-height: 96px;
    overflow-y: auto;
    padding: 8px 14px;
    border-top: 1px solid var(--border);
    background: var(--surface-2);
  }
  .offer button {
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface);
    color: var(--text);
    font-family: var(--mono);
    font-size: 12.5px;
    cursor: pointer;
  }
  .offer button:hover {
    background: var(--hover);
  }
  .offer button.active {
    border-color: var(--accent);
    background: var(--accent-weak);
  }
  .prompt {
    display: flex;
    align-items: center;
    padding: 8px 10px 8px 14px;
    border-top: 1px solid var(--border);
  }
  .prompt input {
    flex: 1;
    min-width: 0;
    height: 30px;
    border: none;
    background: transparent;
    font-size: 13px;
  }
  .prompt input:focus-visible {
    outline: none;
  }
  .prompt:focus-within {
    box-shadow: inset 0 2px 0 var(--focus);
  }
</style>
