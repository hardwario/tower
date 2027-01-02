<script lang="ts">
  // The app's server for AI assistants (MCP, docs/mcp.md): on or off, what they may do, and what to give them.
  import ActionRow from "../../lib/components/ActionRow.svelte";
  import CopyBlock from "../../lib/components/CopyBlock.svelte";
  import CopyButton from "../../lib/components/CopyButton.svelte";
  import Field from "../../lib/components/Field.svelte";
  import Section from "../../lib/components/Section.svelte";
  import Toggle from "../../lib/components/Toggle.svelte";
  import { api } from "../../lib/api";
  import { isPort } from "../../lib/broker";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";

  const s = $derived(live.settings?.api);
  const url = $derived(`http://127.0.0.1:${s?.port}/mcp`);
  const command = (token: string) => `claude mcp add --transport http tower ${url} --header "Authorization: Bearer ${token}"`;
</script>

{#if s}
  <Section title={t().connect.assistants} description={t().connect.assistantsBody}>
    <Field label={t().connect.mcpOn} hint={t().connect.mcpOnHint}>
      <Toggle bare checked={s.enabled} label={t().connect.mcpOn} onchange={(on) => live.save((x) => (x.api.enabled = on))} />
    </Field>
    {#if s.enabled}
      <Field label={t().connect.control} hint={t().connect.controlHint}>
        <Toggle bare checked={s.allow_control} label={t().connect.control} onchange={(on) => live.save((x) => (x.api.allow_control = on))} />
      </Field>
      {#if live.api.state === "error"}
        <p class="pad error" role="alert">{fill(t().connect.mcpFailed, { error: live.api.message })}</p>
      {/if}
      <div class="pad"><CopyBlock label={t().connect.claudeCode} text={command("…")} from={() => api.apiToken().then(command)} /></div>
      <Field label={t().connect.otherClients} hint={url}>
        <CopyButton text={url} words={t().connect.copyUrl} />
        <CopyButton from={api.apiToken} words={t().connect.copyToken} />
      </Field>
      <Field label={t().settings.port}>
        <input
          class="input num"
          type="number"
          min="1"
          max="65535"
          value={s.port}
          onchange={(e) => {
            const port = e.currentTarget.value;
            if (isPort(port)) void live.save((x) => (x.api.port = Number(port)));
            else e.currentTarget.value = String(s.port);
          }}
        />
      </Field>
      <div class="pad ask">
        <span class="muted small">{t().connect.ask}</span>
        {#each [...(s.allow_control ? t().connect.askControl : []), ...t().connect.askRead] as question (question)}
          <q>{question}</q>
        {/each}
      </div>
      <ActionRow
        title={t().connect.newToken}
        body={t().connect.newTokenBody}
        button={t().connect.newTokenButton}
        confirm={t().connect.newTokenConfirm}
        done={t().connect.newTokenDone}
        icon="key"
        action="new-token"
        run={() => live.store((x) => (x.api.token = ""))}
      />
    {/if}
  </Section>
{/if}

<style>
  .pad {
    margin: 0;
    padding: 12px 16px;
  }
  .ask {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .ask span {
    flex: 1 0 100%;
  }
  q {
    padding: 3px 10px;
    border-radius: 12px;
    background: var(--hover);
    font-size: 13px;
  }
</style>
