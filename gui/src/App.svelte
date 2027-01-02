<script lang="ts">
  // The shell (docs/gui/design.md, *The sidebar*): the sidebar, and the page that is open.
  import { onMount, tick } from "svelte";
  import logo from "./assets/hardwario-tower.svg";
  import logoReversed from "./assets/hardwario-tower-reversed.svg";
  import symbol from "./assets/hardwario-symbol.svg";
  import symbolReversed from "./assets/hardwario-symbol-reversed.svg";
  import Icon from "./lib/components/Icon.svelte";
  import PrefsSwitcher from "./lib/components/PrefsSwitcher.svelte";
  import StatusPill from "./lib/components/StatusPill.svelte";
  import { consoleStore } from "./lib/console.svelte";
  import { api } from "./lib/api";
  import Confirm from "./lib/components/Confirm.svelte";
  import NoticeList from "./lib/components/NoticeList.svelte";
  import { notices } from "./lib/notices.svelte";
  import { update } from "./lib/update.svelte";
  import { flows } from "./lib/flows.svelte";
  import { explain } from "./lib/format";
  import { fill, plural, t } from "./lib/i18n/index.svelte";
  import { live } from "./lib/live.svelte";
  import { nav, pageFor, PAGES, shortcut } from "./lib/nav.svelte";
  import { rules } from "./lib/rules.svelte";
  import { recent } from "./lib/recent.svelte";
  import { theme } from "./lib/theme.svelte";
  import Connect from "./views/Connect.svelte";
  import Console from "./views/Console.svelte";
  import Dashboard from "./views/Dashboard.svelte";
  import Devices from "./views/Devices.svelte";
  import Flows from "./views/Flows.svelte";
  import History from "./views/History.svelte";
  import Manual from "./views/Manual.svelte";
  import Messages from "./views/Messages.svelte";
  import Nodes from "./views/Nodes.svelte";
  import Rules from "./views/Rules.svelte";
  import Settings from "./views/Settings.svelte";

  const tab = $derived(nav.tab);
  let failed = $state.raw<unknown>(null);
  let main = $state<HTMLElement>();

  /** The sidebar folded to its icons; remembered on this machine. */
  const COLLAPSED_KEY = "tower-playground.sidebar.collapsed";
  let collapsed = $state(readCollapsed());

  function readCollapsed(): boolean {
    try {
      return localStorage.getItem(COLLAPSED_KEY) === "1";
    } catch {
      return false;
    }
  }

  function toggleSidebar() {
    collapsed = !collapsed;
    try {
      localStorage.setItem(COLLAPSED_KEY, collapsed ? "1" : "0");
    } catch {
      // Private mode: the sidebar opens expanded next time.
    }
  }

  onMount(() => {
    const told = live.init().then(() => {
      update.start();
      return notices.start();
    });
    Promise.all([told, consoleStore.start(), flows.start(), recent.start(), rules.start()]).catch((e) => (failed = e));
  });

  const writing = $derived(rules.draft !== null);
  // Every page starts at its top, and the keyboard goes on there when what it was on is gone.
  $effect(() => {
    if (tab === "flows") flows.visited = true;
    void [nav.node, nav.chapter, writing];
    main?.scrollTo({ top: 0 });
    void tick().then(() => document.activeElement === document.body && main?.focus({ preventScroll: true }));
  });

  function byKey(e: KeyboardEvent) {
    const page = pageFor(e);
    if (!page || e.defaultPrevented) return;
    e.preventDefault();
    if (page !== "manual") nav.open(page);
    // Help is about the page that is open.
    else if (tab !== "manual") nav.openManual(tab);
  }

  /** The window stays open, and the service asks the next time again. */
  function stayOpen() {
    live.closing = null;
    void api.flowsUnsaved(flows.unsaved);
  }

  /** Nodes silent for over four heartbeats: the count on the Nodes entry. */
  const lost = $derived(live.nodes.filter((n) => n.health === "lost").length);
</script>

<svelte:window onkeydown={byKey} />

<div class={["app", { collapsed }]}>
  <aside class="sidebar">
    <div class="brand">
      {#if collapsed}
        <img src={theme.effective === "dark" ? symbolReversed : symbol} alt="HARDWARIO TOWER" width="22" height="28" />
      {:else}
        <img src={theme.effective === "dark" ? logoReversed : logo} alt="HARDWARIO TOWER" width="132" height="36" />
      {/if}
    </div>
    <nav>
      {#each PAGES as tab_ (tab_.key)}
        <button
          data-tab={tab_.key}
          class={{ active: tab === tab_.key }}
          aria-current={tab === tab_.key ? "page" : undefined}
          title={collapsed ? `${t().nav[tab_.key]} (${shortcut(tab_.key)})` : shortcut(tab_.key)}
          aria-label={collapsed ? t().nav[tab_.key] : undefined}
          onclick={() => nav.open(tab_.key)}
        >
          <Icon name={tab_.icon} size={16} />
          {#if !collapsed}<span>{t().nav[tab_.key]}</span>{/if}
          {#if tab_.key === "nodes" && lost}
            <span class="count" aria-label={plural(t().nav.attention, lost)}>{lost}</span>
          {/if}
        </button>
      {/each}
    </nav>
    {#if !collapsed}
      <div class="bottom">
        <PrefsSwitcher />
      </div>
      <div class="status">
        {#if live.ready}
          <button class="to-nodes" type="button" onclick={() => nav.openNode("gateway")}><StatusPill /></button>
        {/if}
        {#if live.broker.state === "listening"}
          <span class="muted small mono">{fill(t().nav.broker, { addr: live.broker.addr })}</span>
        {/if}
      </div>
      <div class="about">
        {#if live.app}<div class="version">{fill(t().nav.version, { version: live.app.version })}</div>{/if}
        {#if update.release}
          <a class="newer" href={update.release.url} target="_blank" rel="noreferrer">
            {fill(t().nav.newer, { version: update.release.version })}<Icon name="external" size={12} />
          </a>
        {/if}
      </div>
    {/if}
    <button
      class="fold"
      type="button"
      title={collapsed ? t().nav.expand : undefined}
      aria-label={collapsed ? t().nav.expand : undefined}
      aria-expanded={!collapsed}
      onclick={toggleSidebar}
    >
      <Icon name={collapsed ? "chevron-right" : "chevron-left"} size={14} />
      {#if !collapsed}<span>{t().nav.collapse}</span>{/if}
    </button>
  </aside>

  <main bind:this={main} tabindex="-1">
    {#if live.closing === "flashing"}
      <div class="closing" role="status"><Icon name="loader" size={14} />{t().common.closing}</div>
    {:else if live.closing === "flows_unsaved"}
      <div class="closing" role="alert">
        <Icon name="flow" size={14} /><span>{t().flows.unsaved}</span>
        <Confirm yes={t().flows.closeAnyway} onyes={() => api.closeWindow().catch(notices.failed)} onno={stayOpen} />
      </div>
    {/if}
    {#if live.saveError !== null}
      <div class="save-error" role="alert">
        <Icon name="warning" size={14} />
        <span>{fill(t().common.saveFailed, { error: explain(t(), live.saveError) })}</span>
        <button class="close" type="button" aria-label={t().common.close} onclick={() => (live.saveError = null)}>
          <Icon name="close" size={14} />
        </button>
      </div>
    {/if}
    {#if failed !== null}
      <div class="center muted">{fill(t().common.backendError, { error: explain(t(), failed) })}</div>
    {:else if !live.ready}
      <div class="center muted">{t().common.loading}</div>
    {:else if tab === "dashboard"}
      <Dashboard />
    {:else if tab === "nodes"}
      <Nodes />
    {:else if tab === "rules"}
      <Rules />
    {:else if tab === "history"}
      <History />
    {:else if tab === "messages"}
      <Messages />
    {:else if tab === "devices"}
      <Devices />
    {:else if tab === "console"}
      <Console />
    {:else if tab === "connect"}
      <Connect />
    {:else if tab === "settings"}
      <Settings />
    {:else if tab === "manual"}
      <Manual />
    {/if}
    {#if live.ready && flows.visited}<div class="kept" hidden={tab !== "flows"}><Flows /></div>{/if}
  </main>
  <NoticeList />
</div>

<style>
  main:focus {
    outline: none;
  }
  .app {
    display: grid;
    grid-template-columns: 208px 1fr;
    height: 100%;
    grid-template-rows: minmax(0, 1fr);
  }
  .sidebar {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-height: 0;
    overflow-y: auto;
    padding: 16px 12px 12px;
    background: var(--sidebar);
    border-right: 1px solid var(--border);
  }
  .app.collapsed {
    grid-template-columns: 60px 1fr;
  }
  .fold {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
    height: 28px;
    margin: -4px 0 0;
    padding: 0 8px;
    border: none;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-muted);
    font-size: 12.5px;
    cursor: pointer;
  }
  .fold:hover {
    background: var(--hover);
    color: var(--text);
  }
  .collapsed .fold {
    justify-content: center;
    margin-top: auto;
    padding: 0;
  }
  .brand {
    display: flex;
    align-items: center;
    padding: 4px 8px;
    margin: -2px 0;
  }
  .brand img {
    display: block;
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  nav button {
    display: flex;
    align-items: center;
    gap: 10px;
    height: 32px;
    padding: 0 10px;
    border: none;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-2);
    font-weight: 500;
    text-align: left;
    cursor: pointer;
  }
  nav button:hover {
    background: var(--hover);
    color: var(--text);
  }
  nav button.active {
    background: var(--raised);
    color: var(--text);
    box-shadow: var(--shadow), inset 0 0 0 1px var(--border);
  }
  nav button.active :global(svg) {
    color: var(--accent);
  }
  .collapsed nav button {
    position: relative;
    justify-content: center;
    padding: 0;
  }
  .collapsed .count {
    position: absolute;
    top: 1px;
    right: 1px;
    min-width: 15px;
    height: 15px;
    padding: 0 3px;
    font-size: 9.5px;
    line-height: 15px;
  }
  .collapsed .sidebar {
    padding: 18px 10px 14px;
  }
  nav span:not(.count) {
    flex: 1;
  }
  .count {
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--critical-fill);
    color: #fff;
    font-size: 11px;
    font-weight: 700;
    line-height: 18px;
    text-align: center;
  }
  .bottom {
    margin-top: auto;
    padding: 0 2px;
  }
  .status {
    padding: 10px 10px 0;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .to-nodes {
    padding: 0;
    border: none;
    background: none;
    text-align: left;
    cursor: pointer;
  }
  .status .small {
    font-size: 11.5px;
  }
  .about {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 10px 10px 0;
    border-top: 1px solid var(--border);
    font-size: 12px;
  }
  .version {
    color: var(--text-muted);
    font-size: 11.5px;
  }
  .newer {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    margin-top: 4px;
    color: var(--accent);
    font-size: 12px;
    font-weight: 500;
    text-decoration: none;
  }
  .newer:hover {
    text-decoration: underline;
  }
  /* In a low window the pages and the gateway's state stay in view; the rest is in the settings too. */
  @media (max-height: 740px) {
    .bottom {
      display: none;
    }
    .status {
      margin-top: auto;
    }
  }
  @media (max-height: 640px) {
    nav button {
      height: 30px;
    }
    .version,
    .about:not(:has(.newer)) {
      display: none;
    }
  }
  /* A column: a note on top takes its own height, and the page gets the rest. */
  main {
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    min-width: 0;
  }
  main > * {
    flex-shrink: 0;
  }
  .closing {
    position: sticky;
    top: 0;
    z-index: 5;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
    background: var(--surface);
    border-bottom: 1px solid var(--border);
  }
  .save-error {
    position: sticky;
    top: 0;
    z-index: 5;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
    background: var(--critical-weak);
    color: var(--critical-text);
    font-size: 13px;
  }
  .closing span,
  .save-error span {
    flex: 1;
  }
  .save-error .close {
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border: none;
    border-radius: var(--radius-sm);
    background: transparent;
    color: inherit;
    cursor: pointer;
  }
  main :global(.view) {
    display: flex;
    flex-direction: column;
    gap: 16px;
    width: 100%;
    max-width: 1080px;
    margin: 0 auto;
    padding: 22px 26px 32px;
  }
  /* A page of text and fields: as wide as is easy to read. */
  main :global(.view.narrow) {
    max-width: 800px;
  }
  /* A page of cards: as many columns as the window has room for. */
  main :global(.view.wide) {
    max-width: 1500px;
  }
  /* Its height follows from the columns, and they from its width, which a scrollbar must not change. */
  main:has(> :global(.view.wide)) {
    scrollbar-gutter: stable;
  }
  /* A page that is a tool, not a text: it fills the window, and a list in it scrolls (`fills`). In a
     window too low for that the page scrolls. */
  main :global(.view.full) {
    flex: 1 1 0;
    min-height: 0;
    max-width: none;
    padding-bottom: 18px;
  }
  main :global(.view.full > *) {
    flex-shrink: 0;
  }
  main :global(.view.full > .fills) {
    flex: 1 0 240px;
    min-height: 0;
  }
  .kept {
    display: flex;
    flex: 1 1 0;
    flex-direction: column;
    min-height: 0;
  }
  .kept[hidden] {
    display: none;
  }
  .center {
    display: grid;
    flex: 1;
    place-items: center;
  }
</style>
