<script module lang="ts">
  import type { Settings } from "../../lib/types";

  /** What is stored with one Save. Which dongle it is, is chosen on the Devices page. */
  type Mine = Pick<Settings, "broker" | "remote" | "prefix"> & { gateway: Omit<Settings["gateway"], "dongle"> };

  /** What is being changed; `null` while it is what is stored. It stays while another page is open. */
  let draft = $state<Mine | null>(null);
  let more = $state(false);

  /** For a page that leads to what is under "More". */
  export function showMore() {
    more = true;
  }
</script>

<script lang="ts">
  // Where the gateway runs, and who can reach its broker. These belong together (a broker on the network
  // needs a login), and a change starts the gateway again: so they are changed first and stored at once.
  import Banner from "../../lib/components/Banner.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Field from "../../lib/components/Field.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import SecretField from "../../lib/components/SecretField.svelte";
  import Section from "../../lib/components/Section.svelte";
  import SegmentedControl from "../../lib/components/SegmentedControl.svelte";
  import Toggle from "../../lib/components/Toggle.svelte";
  import { listenOn, listens, problemOf } from "../../lib/broker";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";

  const mine = ({ gateway: { mode, reset_on_attach }, broker, remote, prefix }: Settings): Mine =>
    structuredClone({ gateway: { mode, reset_on_attach }, broker, remote, prefix });

  let { settings }: { settings: Settings } = $props();

  let saving = $state(false);
  let error = $state.raw<unknown>(null);
  /** Counts what ended with the stored values: the fields begin anew then. */
  let round = $state(0);

  const now = $derived(draft ?? mine(settings));
  const at = $derived(listens(now.broker.bind));
  const remote = $derived(now.gateway.mode === "remote");
  const problem = $derived(draft && problemOf(draft));

  function change(how: (s: Mine) => void) {
    const next = $state.snapshot(now) as Mine;
    how(next);
    error = null;
    draft = JSON.stringify(next) === JSON.stringify(mine(settings)) ? null : next;
  }

  function done() {
    [draft, error] = [null, null];
    round++;
  }

  async function save() {
    const { gateway, ...rest } = $state.snapshot(draft) as Mine;
    saving = true;
    error = null;
    try {
      await live.store((s) => Object.assign(s, rest, { gateway: { ...s.gateway, ...gateway } }));
      done();
    } catch (e) {
      error = e;
    } finally {
      saving = false;
    }
  }
</script>

{#snippet text(value: string, set: (s: Mine, value: string) => void, placeholder = "")}
  <input class="input" type="text" spellcheck="false" autocomplete="off" {value} {placeholder} oninput={(e) => change((s) => set(s, e.currentTarget.value))} />
{/snippet}

{#key round}
  <Section title={t().settings.gateway} description={remote ? t().settings.remoteBody : t().settings.localBody}>
    <Field label={t().settings.where}>
      <SegmentedControl
        label={t().settings.where}
        value={now.gateway.mode}
        options={[
          { value: "local", label: t().settings.whereLocal },
          { value: "remote", label: t().settings.whereRemote },
        ]}
        onchange={(mode) => change((s) => (s.gateway.mode = mode))}
      />
    </Field>

    {#if remote}
      <Field label={t().settings.host} hint={t().settings.hostHint}>
        {@render text(now.remote.host, (s, v) => (s.remote.host = v), "raspberrypi.local")}
      </Field>
      <Field label={t().settings.port}>
        <input class="input num" type="number" min="1" max="65535" value={now.remote.port} oninput={(e) => change((s) => (s.remote.port = Number(e.currentTarget.value)))} />
      </Field>
      <Field label={t().settings.username}>{@render text(now.remote.username, (s, v) => (s.remote.username = v))}</Field>
      <Field label={t().settings.password}>
        <SecretField value={now.remote.password} label={t().settings.password} onchange={(v) => change((s) => (s.remote.password = v))} />
      </Field>
      <Field label={t().settings.tls} hint={t().settings.tlsHint}>
        <Toggle bare checked={now.remote.tls} label={t().settings.tls} onchange={(on) => change((s) => (s.remote.tls = on))} />
      </Field>
    {:else}
      <Field label={t().settings.dongle} hint={settings.gateway.dongle ?? t().settings.noDongle}>
        <button class="btn" type="button" onclick={() => nav.open("devices")}>{t().settings.chooseDongle}</button>
      </Field>
      <Field label={t().settings.reach} hint={at.where === "local" ? t().settings.reachLocalHint : t().settings.reachNetworkHint}>
        <SegmentedControl
          label={t().settings.reach}
          value={at.where}
          options={[
            { value: "local", label: t().settings.reachLocal },
            { value: "network", label: t().settings.reachNetwork },
          ]}
          onchange={(where) => change((s) => (s.broker.bind = listenOn(s.broker.bind, where)))}
        />
      </Field>
      {#if at.where === "network" || more}
        <Field label={t().settings.username} hint={at.where === "local" ? t().settings.loginOptional : undefined}>
          {@render text(now.broker.username, (s, v) => (s.broker.username = v), "tower")}
        </Field>
        <Field label={t().settings.password}>
          <SecretField value={now.broker.password} label={t().settings.password} onchange={(v) => change((s) => (s.broker.password = v))} />
        </Field>
        <Field label={t().settings.identity} hint={t().settings.identityHint}>
          {@render text(now.broker.tls_identity, (s, v) => (s.broker.tls_identity = v), "/…/tower.p12")}
        </Field>
        {#if now.broker.tls_identity}
          <Field label={t().settings.identityPassword}>
            <SecretField
              value={now.broker.tls_identity_password}
              label={t().settings.identityPassword}
              onchange={(v) => change((s) => (s.broker.tls_identity_password = v))}
            />
          </Field>
        {:else if at.where === "network"}
          <Field label={t().settings.plaintext} hint={t().settings.plaintextHint}>
            <Toggle
              bare
              checked={now.broker.allow_plaintext}
              label={t().settings.plaintext}
              onchange={(on) => change((s) => (s.broker.allow_plaintext = on))}
            />
          </Field>
        {/if}
      {/if}
    {/if}

    {#if more}
      {#if remote}
        <Field label={t().settings.ca} hint={t().settings.caHint}>{@render text(now.remote.ca, (s, v) => (s.remote.ca = v), "/…/ca.pem")}</Field>
        <Field label={t().settings.clientIdentity} hint={t().settings.clientIdentityHint}>
          {@render text(now.remote.client_identity, (s, v) => (s.remote.client_identity = v), "/…/client.p12")}
        </Field>
        {#if now.remote.client_identity}
          <Field label={t().settings.identityPassword}>
            <SecretField
              value={now.remote.client_identity_password}
              label={t().settings.identityPassword}
              onchange={(v) => change((s) => (s.remote.client_identity_password = v))}
            />
          </Field>
        {/if}
      {:else}
        <Field label={t().settings.port}>
          <input
            class="input num"
            type="number"
            min="1"
            max="65535"
            value={at.port}
            oninput={(e) => change((s) => (s.broker.bind = `${at.host}:${e.currentTarget.value}`))}
          />
        </Field>
        <Field label={t().settings.resetOnAttach} hint={t().settings.resetOnAttachHint}>
          <Toggle
            bare
            checked={now.gateway.reset_on_attach}
            label={t().settings.resetOnAttach}
            onchange={(on) => change((s) => (s.gateway.reset_on_attach = on))}
          />
        </Field>
      {/if}
      <Field label={t().settings.prefix} hint={t().settings.prefixHint}>{@render text(now.prefix, (s, v) => (s.prefix = v), "tower/")}</Field>
    {:else}
      <button class="more" type="button" data-action="more-settings" onclick={() => (more = true)}>
        <Icon name="chevron" size={14} />{t().settings.more}
      </button>
    {/if}
  </Section>
{/key}

{#if draft}
  <div class="bar card" role="region" aria-label={t().common.save}>
    <div class="words">
      {#if error !== null}
        <Failure {error} />
      {:else if problem}
        <p class="warn-text">{t().settings.problems[problem]}</p>
      {:else}
        <p class="muted">{t().settings.restarts}</p>
      {/if}
    </div>
    <button class="btn ghost" type="button" data-action="undo" disabled={saving} onclick={done}>{t().common.undo}</button>
    <button class="btn primary" type="button" data-action="save" disabled={saving || problem !== null} onclick={save}>{t().common.save}</button>
  </div>
{:else if live.gateway.state === "lost"}
  <Banner kind="error" title={t().settings.lost}>{live.gateway.error}</Banner>
{/if}

<style>
  .input[type="text"] {
    width: 230px;
  }
  .more {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 11px 16px;
    border: none;
    border-top: 1px solid var(--border);
    background: none;
    color: var(--text-2);
    font-size: 13px;
    cursor: pointer;
  }
  .more:hover {
    color: var(--text);
  }
  .bar {
    position: sticky;
    bottom: 16px;
    z-index: 4;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 12px 10px 16px;
    border-color: var(--border-strong);
    box-shadow: 0 6px 24px rgba(10, 10, 20, 0.14);
  }
  .words {
    flex: 1;
    min-width: 0;
  }
  p {
    margin: 0;
  }
</style>
