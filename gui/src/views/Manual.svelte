<script lang="ts">
  // The manual (docs/gui/design.md, *Manual*): the chapters on the left, one of them open, and a search
  // through all.
  import Icon from "../lib/components/Icon.svelte";
  import Markdown from "../lib/components/Markdown.svelte";
  import { i18n, t } from "../lib/i18n/index.svelte";
  import type { IconName } from "../lib/icons";
  import { chapters, search } from "../lib/manual";
  import { nav, PAGES } from "../lib/nav.svelte";

  const ICONS: Record<string, IconName> = { start: "play", trouble: "warning", words: "book" };

  let asked = $state("");
  const all = $derived(chapters(i18n.lang));
  const shown = $derived(asked.trim() ? search(all, asked) : all.map((chapter) => ({ chapter, line: [] })));
  const at = $derived(Math.max(0, all.findIndex((c) => c.key === nav.chapter)));
  const chapter = $derived(all[at]);
  const next = $derived(all[at + 1]);
  const page = $derived(PAGES.find((p) => p.key === chapter.key));
  const icon = (key: string) => PAGES.find((p) => p.key === key)?.icon ?? ICONS[key] ?? "book";
</script>

<div class="view">
  <h1>{t().nav.manual}</h1>
  <div class="manual">
    <div class="contents">
      <label class="search">
        <Icon name="search" size={14} />
        <input class="input" type="search" placeholder={t().manual.search} aria-label={t().manual.search} bind:value={asked} />
      </label>
      <nav aria-label={t().manual.chapters}>
        {#each shown as { chapter: { key, title }, line } (key)}
          <button type="button" data-chapter={key} aria-current={key === chapter.key ? "true" : undefined} onclick={() => (nav.chapter = key)}>
            <Icon name={icon(key)} size={15} />
            <span>
              {title}
              {#if line.length}
                <span class="hit">{#each line as { text, hit }, i (i)}{#if hit}<mark>{text}</mark>{:else}{text}{/if}{/each}</span>
              {/if}
            </span>
          </button>
        {:else}
          <p class="muted">{t().manual.none}</p>
        {/each}
      </nav>
      <a href="https://github.com/hardwario/tower/tree/main/docs" target="_blank" rel="noreferrer">
        {t().manual.more}<Icon name="external" size={12} />
      </a>
    </div>

    <article class="card">
      <header>
        <h2>{chapter.title}</h2>
        {#if page}
          <button class="btn" type="button" data-action="open-page" onclick={() => nav.open(page.key)}>
            {t().manual.open}<Icon name="chevron-right" size={14} />
          </button>
        {/if}
      </header>
      <Markdown tokens={chapter.tokens} onopen={(anchor) => (nav.chapter = all.find((c) => c.anchor === anchor)?.key ?? nav.chapter)} />
      {#if next}
        <button class="btn next" type="button" data-action="next" onclick={() => (nav.chapter = next.key)}>
          {next.title}<Icon name="chevron-right" size={14} />
        </button>
      {/if}
    </article>
  </div>
</div>

<style>
  .view {
    container-type: inline-size;
  }
  h1 {
    font-size: 22px;
    letter-spacing: -0.01em;
  }
  .manual {
    display: grid;
    align-items: start;
    grid-template-columns: 210px minmax(0, 1fr);
    gap: 20px;
  }
  .contents {
    position: sticky;
    top: 16px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .search {
    position: relative;
    display: flex;
  }
  .search :global(svg) {
    position: absolute;
    top: 8px;
    left: 9px;
    color: var(--text-muted);
    pointer-events: none;
  }
  .search .input {
    flex: 1;
    padding-left: 29px;
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  nav button {
    display: flex;
    gap: 9px;
    padding: 6px 9px;
    border: none;
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-2);
    text-align: left;
    cursor: pointer;
  }
  nav button > :global(svg) {
    flex: none;
    margin-top: 3px;
  }
  nav button:hover {
    background: var(--hover);
  }
  nav button[aria-current] {
    background: var(--accent-weak);
    color: var(--text);
    font-weight: 600;
  }
  .hit {
    display: block;
    color: var(--text-muted);
    font-size: 12px;
    font-weight: 400;
    overflow-wrap: anywhere;
  }
  mark {
    border-radius: 2px;
    background: var(--warning-weak);
    color: var(--text);
  }
  nav p {
    margin: 4px 9px;
  }
  a {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    margin: 0 9px;
    color: var(--text-muted);
    font-size: 12.5px;
    text-decoration: none;
  }
  a:hover {
    text-decoration: underline;
  }
  article {
    padding: 22px 28px 26px;
    font-size: 14.5px;
    line-height: 1.6;
    -webkit-user-select: text;
    user-select: text;
  }
  article > :global(p),
  article > :global(ul),
  article > :global(ol) {
    max-width: 72ch;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
  }
  h2 {
    font-size: 19px;
  }
  .next {
    margin: 18px 0 0;
  }
  @container (max-width: 640px) {
    .manual {
      grid-template-columns: minmax(0, 1fr);
    }
    .contents {
      position: static;
    }
    nav {
      flex-flow: row wrap;
    }
    article {
      padding: 18px 20px 22px;
    }
  }
</style>
