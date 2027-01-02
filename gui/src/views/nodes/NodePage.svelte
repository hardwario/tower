<script lang="ts">
  // One node (docs/gui/design.md, *The page of a node*): its name, how it is, and its parts as tabs.
  import { tick } from "svelte";
  import { api } from "../../lib/api";
  import Banner from "../../lib/components/Banner.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import Signal from "../../lib/components/Signal.svelte";
  import Tabs from "../../lib/components/Tabs.svelte";
  import { NAME_MAX_BYTES, explain, nameBytes } from "../../lib/format";
  import { plural, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { healthText, kindName, nodeName } from "../../lib/props";
  import { waiting } from "../../lib/status";
  import type { Node } from "../../lib/types";
  import NodeAbout from "./NodeAbout.svelte";
  import NodeOverview from "./NodeOverview.svelte";
  import NodeSettings from "./NodeSettings.svelte";
  import NodeShell from "./NodeShell.svelte";

  let { node }: { node: Node } = $props();

  const changes = $derived(waiting(node.queue));

  type Part = "overview" | "settings" | "shell" | "about";
  let part = $state<Part>("overview");

  let draft = $state<string | null>(null);
  let saving = $state(false);
  let error = $state.raw<unknown>(null);
  let renameButton = $state<HTMLButtonElement>();

  const tooLong = $derived(draft !== null && nameBytes(draft.trim()) > NAME_MAX_BYTES);

  function focus(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  function done() {
    draft = null;
    error = null;
    void tick().then(() => renameButton?.focus());
  }

  async function rename() {
    const name = draft?.trim();
    if (!name || name === node.name) return done();
    if (tooLong) return;
    saving = true;
    error = null;
    try {
      await api.renameNode(node.addr, name);
      done();
    } catch (e) {
      error = e;
    } finally {
      saving = false;
    }
  }

  const sentence = $derived(healthText(t(), node, live.nowMs));
</script>

<header>
  <button class="btn ghost back" type="button" data-action="back" onclick={() => nav.open("nodes")}>
    <Icon name="arrow-left" size={15} />{t().nodes.title}
  </button>
  <div class="head">
    <NodeIcon kind={node.kind} health={node.health} size={52} />
    <div class="who">
      {#if draft !== null}
        <form
          onsubmit={(e) => {
            e.preventDefault();
            void rename();
          }}
        >
          <input
            class={["input", { bad: tooLong }]}
            aria-label={t().nodes.name}
            aria-invalid={tooLong}
            title={t().nodes.renameHint}
            bind:value={draft}
            disabled={saving}
            {@attach focus}
            onkeydown={(e) => {
              if (e.key !== "Escape") return;
              e.preventDefault();
              done();
            }}
          />
          <button class="btn primary" type="submit" disabled={tooLong || saving}>{t().common.save}</button>
          <button class="btn ghost" type="button" onclick={done}>{t().common.cancel}</button>
        </form>
      {:else}
        <h1>
          {nodeName(t(), node)}
          <button
            class="btn ghost icon"
            type="button"
            data-action="rename"
            bind:this={renameButton}
            aria-label={t().common.rename}
            title={t().common.rename}
            onclick={() => {
              error = null;
              draft = node.name ?? "";
            }}
          >
            <Icon name="edit" size={14} />
          </button>
        </h1>
      {/if}
      {#if tooLong}<p class="error" role="alert">{t().nodes.nameTooLong}</p>{/if}
      {#if error !== null}<p class="error" role="alert">{explain(t(), error)}</p>{/if}
      <p class="muted state">
        {#if node.name}<span>{kindName(t(), node.kind)}</span>{/if}
        <span class={{ "warn-text": node.health === "late", "bad-text": node.health === "lost" }} title={t().nodes.healthHint[node.health]}>
          {sentence}
        </span>
        <Signal rssi={node.rssi} />
        {#if changes}<span><Icon name="timer" size={13} /> {plural(t().nodes.queued, changes)}</span>{/if}
      </p>
    </div>
  </div>
  <Tabs
    label={nodeName(t(), node)}
    value={part}
    tabs={[
      { key: "overview", label: t().node.tabs.overview },
      { key: "settings", label: t().node.tabs.settings },
      { key: "shell", label: t().node.tabs.shell },
      { key: "about", label: t().node.tabs.about },
    ]}
    onchange={(p) => (part = p)}
  />
</header>

{#if node.health === "lost" && live.online}
  {#snippet help()}
    <button class="btn" type="button" data-action="silent-help" onclick={() => nav.openManual("trouble")}>{t().nodes.silentHelp}</button>
  {/snippet}
  <Banner kind="warning" title={t().nodes.silentTitle} actions={help}>{t().nodes.silentBody}</Banner>
{/if}

{#if part === "overview"}
  <NodeOverview {node} />
{:else if part === "settings"}
  <NodeSettings {node} />
{:else if part === "shell"}
  <NodeShell {node} />
{:else}
  <NodeAbout {node} />
{/if}

<style>
  header {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .back {
    align-self: flex-start;
    margin-left: -12px;
    color: var(--text-2);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 16px;
  }
  .who {
    min-width: 0;
  }
  h1 {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 22px;
    letter-spacing: -0.01em;
  }
  form {
    display: flex;
    gap: 6px;
  }
  form .input {
    width: 220px;
    font-size: 16px;
  }
  .input.bad {
    border-color: var(--critical);
  }
  .state {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 12px;
    margin: 2px 0 0;
    font-size: 13px;
  }
  .state span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .bad-text {
    color: var(--critical-text);
  }
</style>
