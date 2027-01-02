<script lang="ts">
  // What other programs need to use the network: the broker, the topics of the nodes, Home Assistant's
  // configuration, and the server for AI assistants.
  import CopyBlock from "../lib/components/CopyBlock.svelte";
  import CopyButton from "../lib/components/CopyButton.svelte";
  import Field from "../lib/components/Field.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import Section from "../lib/components/Section.svelte";
  import Words from "../lib/components/Words.svelte";
  import { listens } from "../lib/broker";
  import { api } from "../lib/api";
  import { fill, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { nav } from "../lib/nav.svelte";
  import { nodeName } from "../lib/props";
  import type { Described } from "../lib/topics";
  import Assistants from "./connect/Assistants.svelte";
  import Topics from "./connect/Topics.svelte";

  const s = $derived(live.settings);
  const remote = $derived(s?.gateway.mode === "remote");
  const at = $derived(listens(s?.broker.bind ?? ""));
  /** The address for a program on this computer; one elsewhere needs this computer's own. */
  const broker = $derived(
    remote
      ? { host: s?.remote.host ?? "", port: String(s?.remote.port), tls: !!s?.remote.tls, login: s?.remote.username ?? "" }
      : { host: at.where === "local" || at.host === "0.0.0.0" ? "127.0.0.1" : at.host, port: at.port, tls: !!s?.broker.tls_identity, login: s?.broker.username ?? "" },
  );
  const urlAt = $derived((host: string) => `${broker.tls ? "mqtts" : "mqtt"}://${host}:${broker.port}`);
  const url = $derived(urlAt(broker.host));
  /** This computer on its network; `null`: it is on none. */
  let address = $state<string | null>(null);
  const open = $derived(!remote && at.where === "network");
  /** Where the programs elsewhere find the broker, if they may. */
  const elsewhere = $derived(!open ? null : at.host === "0.0.0.0" ? address : at.host);
  $effect(() => {
    if (open) api.networkAddress().then((a) => (address = a), () => (address = null));
  });
  const login = $derived(broker.login ? ` -u ${broker.login} -P '…'` : "");
  const trust = $derived(!broker.tls ? "" : remote && s?.remote.ca ? ` --cafile '${s.remote.ca}'` : " --tls-use-os-certs");
  const listen = $derived(`mosquitto_sub -h ${broker.host} -p ${broker.port}${login}${trust} -t '${live.prefix}#' -v`);

  const nodes = $derived(
    live.nodes.flatMap((node): Described[] => {
      const table = live.tableOf(node);
      return table ? [{ addr: node.addr, name: nodeName(t(), node), table, states: node.states }] : [];
    }),
  );
</script>

<div class="view narrow">
  <PageHead page="connect" sub={t().connect.subtitle} />

  <Section title={t().connect.broker} description={t().connect.brokerBody}>
    <Field label={t().connect.address} hint={url}><CopyButton text={url} label={t().connect.address} /></Field>
    {#if elsewhere && elsewhere !== broker.host}
      <Field label={t().connect.elsewhere} hint={urlAt(elsewhere)}><CopyButton text={urlAt(elsewhere)} label={t().connect.elsewhere} /></Field>
    {/if}
    <Field label={t().connect.login} hint={broker.login ? fill(t().connect.loginAs, { name: broker.login }) : t().connect.noLogin}>
      {#if !remote}
        <span class="muted small">{at.where === "local" ? t().connect.onlyHere : t().connect.onNetwork}</span>
        <button class="btn" type="button" onclick={() => nav.open("settings")}>{t().connect.change}</button>
      {/if}
    </Field>
    <div class="pad"><CopyBlock label={t().connect.listen} text={listen} /></div>
    {#if !remote && broker.tls}
      <p class="pad note"><Icon name="info" size={15} />{t().connect.byCertificate}</p>
    {/if}
  </Section>

  {#if nodes.length}
    <Topics {nodes} />
  {/if}

  <Section title={t().connect.homeAssistant} description={t().connect.homeAssistantBody}>
    {#if at.where === "local" && !remote}
      <div class="pad note">
        <Icon name="info" size={15} />
        <span>{t().connect.haNetwork}</span>
        <button class="btn" type="button" data-action="open-broker" onclick={() => nav.open("settings")}>{t().connect.change}</button>
      </div>
    {/if}
    <ol class="pad">
      <li>{t().connect.haAdd}</li>
      <li>
        {fill(broker.login ? t().connect.haLogin : t().connect.haBroker, {
          host: open ? (elsewhere ?? t().connect.thisComputer) : broker.host,
          port: broker.port,
          name: broker.login,
        })}
      </li>
      <li>{t().connect.haDone}</li>
    </ol>
    {#if remote}
      <p class="pad note"><Icon name="info" size={15} /><span><Words text={t().connect.haRemote} /></span></p>
    {/if}
  </Section>

  <Assistants />
</div>

<style>
  .pad {
    margin: 0;
    padding: 12px 16px;
  }
  ol.pad {
    padding-left: 34px;
  }
  .note {
    display: flex;
    gap: 9px;
    color: var(--text-2);
    font-size: 13px;
  }
  .note span {
    flex: 1;
  }
  .note > :global(svg) {
    flex: none;
    margin-top: 2px;
  }
</style>
