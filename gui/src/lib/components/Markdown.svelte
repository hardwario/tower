<script lang="ts">
  // Markdown that is ours (the manual), as the app's own elements: no HTML in it, and a link to a chapter is
  // `onopen`'s.
  import type { Token, Tokens } from "marked";
  import { picture } from "../manual";
  import { theme } from "../theme.svelte";
  import Self from "./Markdown.svelte";

  let { tokens, onopen }: { tokens: Token[]; onopen: (anchor: string) => void } = $props();
</script>

{#snippet inline(tokens: Token[] | undefined)}{#if tokens}<Self {tokens} {onopen} />{/if}{/snippet}

{#each tokens as token, i (i)}
  {#if token.type === "heading"}
    <h3>{@render inline(token.tokens)}</h3>
  {:else if token.type === "paragraph"}
    <p>{@render inline(token.tokens)}</p>
  {:else if token.type === "blockquote"}
    <blockquote>{@render inline(token.tokens)}</blockquote>
  {:else if token.type === "list"}
    <svelte:element this={token.ordered ? "ol" : "ul"}>
      {#each (token as Tokens.List).items as item, j (j)}<li>{@render inline(item.tokens)}</li>{/each}
    </svelte:element>
  {:else if token.type === "table"}
    {const { header, rows } = $derived(token as Tokens.Table)}
    <table>
      <thead>
        <tr>{#each header as cell, j (j)}<th>{@render inline(cell.tokens)}</th>{/each}</tr>
      </thead>
      <tbody>
        {#each rows as row, j (j)}
          <tr>{#each row as cell, k (k)}<td>{@render inline(cell.tokens)}</td>{/each}</tr>
        {/each}
      </tbody>
    </table>
  {:else if token.type === "strong"}<strong>{@render inline(token.tokens)}</strong
  >{:else if token.type === "em"}<em>{@render inline(token.tokens)}</em
  >{:else if token.type === "image"}<img
      srcset="{picture(token.href, theme.effective)} 2x"
      alt={token.text}
    />{:else if token.type === "codespan"}<code>{token.text}</code
  >{:else if token.type === "link" && token.href.startsWith("#")}<button
      type="button"
      onclick={() => onopen(token.href)}>{@render inline(token.tokens)}</button
    >{:else if token.type === "link"}<a href={token.href} target="_blank" rel="noreferrer">{@render inline(token.tokens)}</a
    >{:else if token.type === "text" && "tokens" in token && token.tokens}{@render inline(token.tokens)}{:else if token.type === "text" || token.type === "escape"}{token.text}{/if}
{/each}

<style>
  img {
    display: block;
    max-width: 100%;
    margin: 16px 0;
    border: 1px solid var(--border-strong);
    border-radius: 10px;
  }
  h3 {
    margin: 24px 0 6px;
    font-size: 15px;
  }
  p,
  ul,
  ol,
  table,
  blockquote {
    margin: 10px 0;
  }
  ul,
  ol {
    padding-left: 24px;
  }
  li + li {
    margin-top: 5px;
  }
  blockquote {
    padding: 2px 16px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    color: var(--text-2);
  }
  code {
    padding: 1px 5px;
    border-radius: 4px;
    background: var(--surface-2);
    overflow-wrap: anywhere;
  }
  button,
  a {
    display: inline;
    padding: 0;
    border: none;
    background: none;
    color: var(--focus);
    text-align: left;
    text-decoration: none;
    cursor: pointer;
  }
  button:hover,
  a:hover {
    text-decoration: underline;
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  th,
  td {
    padding: 8px 12px 8px 0;
    border-bottom: 1px solid var(--border);
    text-align: left;
    vertical-align: top;
  }
  td:first-child {
    width: 38%;
    font-weight: 500;
  }
</style>
