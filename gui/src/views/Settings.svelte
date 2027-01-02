<script lang="ts">
  // The settings that do something (`tower_hub::settings`), by what they are about. What stands alone is
  // stored at once; the gateway and its broker are changed together (`settings/Connection.svelte`).
  import ActionRow from "../lib/components/ActionRow.svelte";
  import Confirm from "../lib/components/Confirm.svelte";
  import Field from "../lib/components/Field.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import Section from "../lib/components/Section.svelte";
  import SegmentedControl from "../lib/components/SegmentedControl.svelte";
  import Toggle from "../lib/components/Toggle.svelte";
  import { api } from "../lib/api";
  import { flows } from "../lib/flows.svelte";
  import { dayOf, explain, fileSize } from "../lib/format";
  import { fill, i18n, LANGUAGES, languageName, plural, t, type LanguagePref } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { nav } from "../lib/nav.svelte";
  import { notices } from "../lib/notices.svelte";
  import { update } from "../lib/update.svelte";
  import type { HistoryInfo } from "../lib/types";
  import Connection from "./settings/Connection.svelte";

  const DAYS = [7, 30, 90, 365, 1825];
  const MESSAGES = [1000, 10_000, 50_000, 100_000];

  const NOTICES = [
    { key: "node_lost", label: () => t().settings.nodeLost, hint: () => t().settings.nodeLostHint },
    { key: "gateway_lost", label: () => t().settings.gatewayLost, hint: () => t().settings.gatewayLostHint },
    { key: "pairing", label: () => t().settings.joined, hint: undefined },
  ] as const;

  let history = $state.raw<HistoryInfo | null>(null);

  /** Kept by the system, which can change it too. `null`: not known yet. */
  let atLogin = $state<boolean | null>(null);
  let loginError = $state.raw<unknown>(null);
  const readLogin = () => api.openAtLogin().then((on) => (atLogin = on), (e) => (loginError = e));
  void readLogin();

  async function setLogin(on: boolean) {
    loginError = null;
    atLogin = on;
    await api.setOpenAtLogin(on).catch((e) => (loginError = e));
    await readLogin();
  }

  /** One in the window and one of the system: macOS asks at the first whether the app may. */
  function trial() {
    const [title, body] = [t().notices.trialTitle, t().notices.trialBody];
    notices.tell({ icon: "bell", title, body });
    if (document.hasFocus()) void api.notify(title, body);
  }

  /** What the app contains by others; `null` while it is not shown. */
  let licences = $state.raw<string | null>(null);
  async function showLicences() {
    try {
      licences = licences === null ? await api.notices() : null;
    } catch (e) {
      notices.failed(e);
    }
  }

  function readHistory() {
    api.historyInfo().then((info) => (history = info), () => (history = null));
  }
  readHistory();

  /** The choices, with the one from the file when it is another. */
  const withNow = (choices: number[], now: number) => (choices.includes(now) ? choices : [...choices, now].sort((a, b) => a - b));
</script>

{#if live.settings}
  {const s = $derived(live.settings)}
  <div class="view narrow">
    <PageHead page="settings" />

    <Section title={t().settings.general}>
      <Field label={t().settings.appearance}>
        <SegmentedControl
          label={t().settings.appearance}
          value={s.theme}
          options={[
            { value: "system", label: t().settings.themeSystem },
            { value: "light", label: t().settings.themeLight },
            { value: "dark", label: t().settings.themeDark },
          ]}
          onchange={(theme) => live.save((x) => (x.theme = theme))}
        />
      </Field>
      <Field label={t().settings.language}>
        <select
          class="select"
          value={s.language}
          onchange={(e) => {
            const language = e.currentTarget.value as LanguagePref;
            void live.save((x) => (x.language = language));
          }}
        >
          <option value="system">{fill(t().settings.languageSystem, { name: languageName(live.app?.system_language ?? "en") })}</option>
          {#each LANGUAGES as l (l.code)}<option value={l.code} lang={l.code}>{l.name}</option>{/each}
        </select>
      </Field>
      <Field label={t().settings.atLogin} hint={loginError === null ? t().settings.atLoginHint : explain(t(), loginError)}>
        <Toggle bare checked={atLogin ?? false} disabled={atLogin === null} label={t().settings.atLogin} onchange={setLogin} />
      </Field>
    </Section>

    <Connection settings={s} />

    <Section title={t().settings.notifications} description={t().settings.notificationsBody}>
      {#each NOTICES as { key, label, hint } (key)}
        <Field label={label()} hint={hint?.()}>
          <Toggle bare checked={s.notifications[key]} label={label()} onchange={(on) => live.save((x) => (x.notifications[key] = on))} />
        </Field>
      {/each}
      <Field label={t().settings.tryLabel}>
        <button class="btn" type="button" data-action="try-notice" onclick={trial}>{t().settings.tryNotice}</button>
      </Field>
    </Section>

    <Section title={t().settings.data}>
      <Field
        label={t().settings.keep}
        hint={history?.oldest_ts ? fill(t().settings.keeps, { day: dayOf(history.oldest_ts), size: fileSize(history.bytes) }) : t().settings.keepHint}
      >
        <select class="select" value={String(s.retention_days)} onchange={(e) => {
          const days = Number(e.currentTarget.value);
          void live.save((x) => (x.retention_days = days));
        }}>
          {#each withNow(DAYS, s.retention_days) as days (days)}
            <option value={String(days)}>{days % 365 === 0 ? plural(t().units.years, days / 365) : plural(t().units.days, days)}</option>
          {/each}
        </select>
      </Field>
      <Field label={t().settings.messages} hint={t().settings.messagesHint}>
        <select class="select" value={String(s.mqtt_log_size)} onchange={(e) => {
          const size = Number(e.currentTarget.value);
          void live.save((x) => (x.mqtt_log_size = size));
        }}>
          {#each withNow(MESSAGES, s.mqtt_log_size) as size (size)}<option value={String(size)}>{size.toLocaleString(i18n.locale)}</option>{/each}
        </select>
      </Field>
      <Field label={t().settings.folder} hint={live.app?.data_dir}>
        <button class="btn" type="button" data-action="open-data" onclick={() => api.openFolder("data").catch(notices.failed)}>
          <Icon name="folder" size={14} />{t().settings.openFolder}
        </button>
      </Field>
      {#if history?.values.length || history?.events.length}
        <ActionRow
          title={t().settings.forget}
          body={t().settings.forgetBody}
          button={t().settings.forgetButton}
          confirm={t().settings.forgetConfirm}
          icon="trash"
          action="forget-all"
          danger
          run={async () => {
            await api.forgetHistory(null);
            readHistory();
            live.readSince();
          }}
        />
      {/if}
    </Section>

    <Section title={t().settings.services}>
      <Field label={t().settings.flows} hint={flows.turningOff ? t().flows.unsaved : t().settings.flowsHint}>
        {#if flows.turningOff}
          <Confirm yes={t().flows.turnOffAnyway} onyes={() => flows.turn(false, true)} onno={() => (flows.turningOff = false)} />
        {:else}
          <Toggle bare checked={s.flows.enabled} label={t().settings.flows} onchange={(on) => flows.turn(on)} />
        {/if}
      </Field>
      <Field label={t().settings.api} hint={t().settings.apiHint}>
        <button class="btn" type="button" onclick={() => nav.open("connect")}>{t().settings.openConnect}</button>
      </Field>
    </Section>

    <Section title={t().settings.about}>
      <Field label="TOWER Playground" hint={fill(t().nav.version, { version: live.app?.version ?? "" })}>
        {#if update.release}
          <a class="btn primary" href={update.release.url} target="_blank" rel="noreferrer">
            {fill(t().nav.newer, { version: update.release.version })}<Icon name="external" size={13} />
          </a>
        {:else}
          <a class="btn" href="https://github.com/hardwario/tower/releases" target="_blank" rel="noreferrer">
            {t().settings.releases}<Icon name="external" size={13} />
          </a>
        {/if}
      </Field>
      <Field label={t().settings.updates} hint={t().settings.updatesHint}>
        <Toggle
          bare
          checked={s.check_for_updates}
          label={t().settings.updates}
          onchange={async (on) => {
            await live.save((x) => (x.check_for_updates = on));
            await update.look();
          }}
        />
      </Field>
      <Field label={t().settings.source} hint={t().settings.sourceHint}>
        <a class="btn" href="https://github.com/hardwario/tower" target="_blank" rel="noreferrer">GitHub<Icon name="external" size={13} /></a>
      </Field>
      <Field label={t().settings.others} hint={t().settings.othersHint}>
        <button class="btn" type="button" data-action="licences" aria-expanded={licences !== null} onclick={showLicences}>
          {licences === null ? t().settings.showLicences : t().settings.hideLicences}
        </button>
      </Field>
      {#if licences !== null}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex (a text that scrolls is read with the arrow keys) -->
        <pre class="mono" aria-label={t().settings.others} tabindex="0" {@attach (el) => el.scrollIntoView({ block: "nearest" })}>{licences}</pre>
      {/if}
    </Section>
  </div>
{/if}

<style>
  pre {
    max-height: 360px;
    overflow: auto;
    margin: 0;
    padding: 12px 16px;
    font-size: 11.5px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  a.btn {
    color: inherit;
    text-decoration: none;
  }
</style>
