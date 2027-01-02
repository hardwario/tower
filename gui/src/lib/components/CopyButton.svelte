<script lang="ts">
  // Copies a text, and says for a moment that it did. A secret is fetched only then (`from`).
  import { t } from "../i18n/index.svelte";
  import { notices } from "../notices.svelte";
  import Icon from "./Icon.svelte";

  let {
    text = "",
    from,
    label,
    words,
  }: { text?: string; from?: () => Promise<string>; /** What is copied, for a screen reader. */ label?: string; /** What the button says beside its icon. */ words?: string } =
    $props();

  let copied = $state(false);

  async function copy() {
    try {
      // WebKit takes what comes later only as a promise given to it during the click.
      if (from) await navigator.clipboard.write([new ClipboardItem({ "text/plain": from() })]);
      else await navigator.clipboard.writeText(text);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch (e) {
      notices.failed(e);
    }
  }
</script>

<button
  class={["btn", !words && "ghost icon"]}
  type="button"
  data-action="copy"
  title={words ? undefined : t().common.copy}
  aria-label={words ? undefined : `${t().common.copy} ${label ?? text}`}
  onclick={copy}
>
  <Icon name={copied ? "check" : "copy"} size={14} />{words}
</button>
