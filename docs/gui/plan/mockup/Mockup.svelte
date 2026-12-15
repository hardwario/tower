<script lang="ts">
  // TOWER Playground, phase 1 mockup: Overview, Dongle, Devices.
  // Uses TOWER Bridge components and tokens unchanged (shell, Section, Field,
  // Banner, Toggle, SegmentedControl, Icon), data is static.
  import Icon from "../lib/components/Icon.svelte";
  import Section from "../lib/components/Section.svelte";
  import Field from "../lib/components/Field.svelte";
  import Banner from "../lib/components/Banner.svelte";
  import Toggle from "../lib/components/Toggle.svelte";
  import SegmentedControl from "../lib/components/SegmentedControl.svelte";
  import logo from "../assets/hardwario-tower.svg";
  import logoReversed from "../assets/hardwario-tower-reversed.svg";

  type Tab = "overview" | "dongle" | "devices" | "manual" | "settings";
  type DongleState = "ready" | "none" | "wrong_fw" | "demo";

  const q = new URLSearchParams(location.search);
  let tab = $state<Tab>((q.get("tab") as Tab) ?? "overview");
  let dongle = $state<DongleState>((q.get("state") as DongleState) ?? "ready");
  let selected = $state<number | null>(null);
  let pairing = $state(false);
  let countdown = $state(60);
  let timer: ReturnType<typeof setInterval> | undefined;

  const dark = matchMedia("(prefers-color-scheme: dark)").matches || document.documentElement.dataset.theme === "dark";

  const TABS: { key: Tab; icon: string; label: string }[] = [
    { key: "overview", icon: "gauge", label: "Přehled" },
    { key: "dongle", icon: "radio", label: "Dongle" },
    { key: "devices", icon: "plug", label: "Zařízení" },
    { key: "manual", icon: "book", label: "Návod" },
    { key: "settings", icon: "sliders", label: "Nastavení" },
  ];

  interface Node {
    id: string;
    name: string;
    fw: string;
    version: string;
    rssi: number;
    battery: number | null;
    seen: string;
    online: boolean;
    values: { label: string; value: string }[];
  }
  const NODES: Node[] = [
    { id: "836d19839558", name: "Kuchyň – klima", fw: "radio-climate-monitor", version: "2.4.0", rssi: -62, battery: 92, seen: "před 12 s", online: true,
      values: [{ label: "Teplota", value: "22,9 °C" }, { label: "Vlhkost", value: "42 %" }, { label: "Osvětlení", value: "477 lx" }, { label: "Tlak", value: "1000,8 hPa" }] },
    { id: "836d1983a1f0", name: "Obývák – tlačítko", fw: "radio-push-button", version: "2.4.0", rssi: -71, battery: 78, seen: "před 4 min", online: true,
      values: [{ label: "Stisků", value: "17" }, { label: "Teplota", value: "21,4 °C" }] },
    { id: "836d19830c12", name: "Garáž – relé", fw: "radio-power-controller", version: "2.3.1", rssi: -84, battery: null, seen: "před 31 s", online: true,
      values: [{ label: "Relé", value: "Zapnuto" }, { label: "LED pásek", value: "40 %" }] },
    { id: "836d19837e55", name: "Sklep – PIR", fw: "radio-motion-detector", version: "2.2.0", rssi: -93, battery: 15, seen: "před 3 h", online: false,
      values: [{ label: "Pohyb", value: "—" }] },
  ];
  const nodes = $derived(dongle === "ready" || dongle === "demo" ? NODES : []);
  const online = $derived(nodes.filter((n) => n.online).length);

  function quality(rssi: number): { text: string; tone: string; bars: number } {
    if (rssi >= -70) return { text: "Výborný", tone: "good", bars: 4 };
    if (rssi >= -80) return { text: "Dobrý", tone: "good", bars: 3 };
    if (rssi >= -90) return { text: "Slabý", tone: "warn", bars: 2 };
    return { text: "Velmi slabý", tone: "crit", bars: 1 };
  }

  function startPairing() {
    pairing = true;
    countdown = 60;
    clearInterval(timer);
    timer = setInterval(() => {
      countdown -= 1;
      if (countdown <= 0) stopPairing();
    }, 1000);
  }
  function stopPairing() {
    pairing = false;
    clearInterval(timer);
  }
  let led = $state(false);
  let relay = $state(true);
</script>

<div class="app">
  <aside class="sidebar">
    <div class="brand"><img src={dark ? logoReversed : logo} alt="" width="132" height="36" /></div>
    <div class="product">Playground</div>
    <nav>
      {#each TABS as t (t.key)}
        <button type="button" class:active={tab === t.key} onclick={() => ((tab = t.key), (selected = null))}>
          <Icon name={t.icon} size={16} />
          <span>{t.label}</span>
          {#if t.key === "dongle" && (dongle === "none" || dongle === "wrong_fw")}<span class="count">!</span>{/if}
        </button>
      {/each}
    </nav>
    <div class="bottom">
      <div class="mock-label">Stav makety</div>
      <SegmentedControl
        label="Stav dongle"
        options={[
          { value: "ready", label: "OK" },
          { value: "none", label: "Bez" },
          { value: "wrong_fw", label: "FW" },
          { value: "demo", label: "Demo" },
        ]}
        value={dongle}
        onchange={(v) => (dongle = v)}
      />
    </div>
    <div class="status">
      {#if dongle === "ready" || dongle === "demo"}
        <span class="module"><span class="dot"></span><span class="label">{dongle === "demo" ? "Simulovaný dongle" : "Radio Dongle"}</span></span>
        <span class="module"><span class="dot"></span><span class="label">{online} z {nodes.length} zařízení online</span></span>
      {:else if dongle === "wrong_fw"}
        <span class="module warn"><span class="dot"></span><span class="label">Dongle: jiný firmware</span></span>
      {:else}
        <span class="module idle"><span class="dot"></span><span class="label">Dongle nepřipojen</span></span>
      {/if}
    </div>
    <div class="about">
      <div class="links"><a href="#docs">Dokumentace <Icon name="external" size={11} /></a><a href="#shop">E-shop <Icon name="external" size={11} /></a></div>
      <div class="version">Verze 2.0.0 · MCP zapnuto</div>
    </div>
  </aside>

  <main>
    {#if dongle === "demo"}
      <div class="demo-bar"><Icon name="info" size={14} /> Simulovaný režim: data nejsou ze skutečných zařízení. <button class="btn ghost small" onclick={() => (dongle = "none")}>Ukončit demo</button></div>
    {/if}

    {#if tab === "overview"}
      <div class="view">
        <header class="page-head"><h1>Přehled</h1><span class="muted small">Naposledy aktualizováno <span class="mono">15. 12. 2026 8:15:19</span></span></header>

        {#if dongle === "none"}
          <div class="card empty-hero">
            <Icon name="radio" size={36} stroke={1.5} />
            <h2>Připoj Radio Dongle</h2>
            <p class="muted">Zasuň Radio Dongle do USB. Playground ho najde sám a pomůže s nahráním firmwaru.</p>
            <div class="row">
              <button class="btn primary" onclick={() => (tab = "dongle")}><Icon name="radio" size={14} /> Průvodce připojením</button>
              <button class="btn" onclick={() => (dongle = "demo")}><Icon name="eye" size={14} /> Vyzkoušej demo</button>
            </div>
          </div>
        {:else}
          {#if dongle === "wrong_fw"}
            <Banner kind="warning" title="Radio Dongle má jiný firmware">
              Dongle je připojený, ale neběží v něm firmware brány TOWER. Nahraj ho jedním kliknutím.
              {#snippet actions()}<button class="btn primary" onclick={() => (tab = "dongle")}>Nahrát firmware</button>{/snippet}
            </Banner>
          {/if}
          <div class="tiles">
            <button class="card tile" onclick={() => (tab = "dongle")}>
              <span class="tile-head"><Icon name="radio" size={15} /> Dongle</span>
              <span class="tile-value">{dongle === "wrong_fw" ? "Pozor" : "Připojen"}</span>
              <span class="muted small">{dongle === "demo" ? "simulace" : "/dev/ttyUSB0 · FW 2.0.0"}</span>
            </button>
            <button class="card tile" onclick={() => (tab = "devices")}>
              <span class="tile-head"><Icon name="plug" size={15} /> Zařízení</span>
              <span class="tile-value tabular">{online}<span class="of"> / {nodes.length}</span></span>
              <span class="muted small">online / spárováno</span>
            </button>
            <div class="card tile">
              <span class="tile-head"><Icon name="warning" size={15} /> Pozornost</span>
              <span class="tile-value tabular">{nodes.filter((n) => !n.online || (n.battery ?? 100) < 20).length}</span>
              <span class="muted small">offline nebo slabá baterie</span>
            </div>
            <div class="card tile">
              <span class="tile-head"><Icon name="globe" size={15} /> MQTT broker</span>
              <span class="tile-value">Běží</span>
              <span class="muted small mono">localhost:1883</span>
            </div>
          </div>

          <Section title="Zařízení" description="Poslední hodnoty ze spárovaných zařízení. Kliknutím otevřeš detail.">
            <div class="card list">
              {#each nodes as n (n.id)}
                {@const qy = quality(n.rssi)}
                <button class="list-row" onclick={() => ((tab = "devices"), (selected = NODES.indexOf(n)))}>
                  <span class="dot {n.online ? 'good' : 'idle'}"></span>
                  <span class="name">{n.name}<span class="muted small">{n.fw}</span></span>
                  <span class="vals tabular">{n.values.slice(0, 2).map((v) => v.value).join(" · ")}</span>
                  <span class="sig {qy.tone}" title="{n.rssi} dBm">{#each [1, 2, 3, 4] as b}<i class:on={b <= qy.bars} style:height="{3 + b * 3}px"></i>{/each}</span>
                  <span class="muted small seen">{n.seen}</span>
                </button>
              {/each}
            </div>
          </Section>
        {/if}
      </div>
    {:else if tab === "dongle"}
      <div class="view">
        <header class="page-head"><h1>Dongle</h1></header>
        {#if dongle === "none"}
          <div class="card steps">
            <div class="step done"><span class="num"><Icon name="check" size={13} /></span><div><b>Spusť Playground</b><div class="muted small">Hotovo.</div></div></div>
            <div class="step active"><span class="num">2</span><div><b>Zasuň Radio Dongle do USB</b><div class="muted small">Čekám na zařízení… <span class="spin"><Icon name="loader" size={13} /></span></div></div></div>
            <div class="step"><span class="num">3</span><div><b>Nahraj firmware brány</b><div class="muted small">Pokud je potřeba, Playground to nabídne.</div></div></div>
            <div class="step"><span class="num">4</span><div><b>Spáruj první zařízení</b><div class="muted small">Na záložce Zařízení.</div></div></div>
          </div>
          <Banner kind="info" title="Linux: nevidíš dongle?">Přidej se do skupiny <code>dialout</code> a odhlas se. <a href="#manual">Návod</a></Banner>
        {:else}
          {#if dongle === "wrong_fw"}
            <Banner kind="warning" title="Firmware brány chybí">
              V dongle je jiný firmware (<span class="mono">twr-radio-dongle-blinky</span>). Pro TOWER Radio nahraj firmware brány.
              {#snippet actions()}<button class="btn primary"><Icon name="download" size={14} /> Nahrát firmware 2.0.0</button>{/snippet}
            </Banner>
          {/if}
          <Section title="Radio Dongle">
            <div class="card">
              <Field label="Stav" hint={dongle === "demo" ? "Simulovaný dongle pro výuku bez hardwaru" : "Připojen přes USB"}>
                <span class="pill {dongle === 'wrong_fw' ? 'warn' : 'good'}">{dongle === "wrong_fw" ? "Jiný firmware" : "Připraven"}</span>
              </Field>
              <Field label="Port"><span class="mono">{dongle === "demo" ? "simulace" : "/dev/ttyUSB0"}</span></Field>
              <Field label="Firmware" hint="Aktuální verze 2.0.0">
                <span class="mono">{dongle === "wrong_fw" ? "blinky 1.0.0" : "gateway 2.0.0"}</span>
                <button class="btn" disabled={dongle === "demo"}><Icon name="download" size={14} /> Nahrát</button>
              </Field>
              <Field label="Sériové číslo"><span class="mono">836d1983a3c4</span></Field>
              <Field label="Rádio" hint="Kanál a výkon vysílání">
                <span class="mono">868 MHz · kanál 1</span>
              </Field>
            </div>
          </Section>
          <Section title="Akce">
            <div class="card">
              <Field label="Restartovat dongle" hint="Při potížích s komunikací"><button class="btn" disabled={dongle === "wrong_fw"}><Icon name="refresh" size={14} /> Restart</button></Field>
              <Field label="Identifikovat" hint="Dongle krátce blikne LED"><button class="btn" disabled={dongle === "wrong_fw"}><Icon name="bulb" size={14} /> Bliknout</button></Field>
            </div>
          </Section>
        {/if}
      </div>
    {:else if tab === "devices"}
      <div class="view">
        {#if selected === null}
          <header class="page-head">
            <h1>Zařízení</h1>
            <button class="btn primary" disabled={dongle === "none" || dongle === "wrong_fw"} onclick={startPairing}><Icon name="plus" size={14} /> Spárovat zařízení</button>
          </header>
          {#if pairing}
            <div class="card pairing">
              <span class="spin"><Icon name="loader" size={18} /></span>
              <div class="grow"><b>Párování probíhá</b><div class="muted small">Na zařízení podrž tlačítko, dokud LED nezabliká. Zbývá <span class="mono">{countdown} s</span>.</div></div>
              <button class="btn" onclick={stopPairing}>Zrušit</button>
            </div>
          {/if}
          {#if dongle === "none" || dongle === "wrong_fw"}
            <Banner kind="info" title="Nejdřív připoj Radio Dongle">Bez dongle nejde párovat ani vidět data.{#snippet actions()}<button class="btn" onclick={() => (tab = "dongle")}>Na Dongle</button>{/snippet}</Banner>
          {:else}
            <div class="card table-wrap">
              <table class="tabular">
                <thead><tr><th>Název</th><th>Firmware</th><th>Signál</th><th>Baterie</th><th>Naposledy</th></tr></thead>
                <tbody>
                  {#each nodes as n, i (n.id)}
                    {@const qy = quality(n.rssi)}
                    <tr onclick={() => (selected = i)}>
                      <td><span class="dot {n.online ? 'good' : 'idle'}"></span> {n.name}</td>
                      <td class="muted">{n.fw} <span class="mono">{n.version}</span></td>
                      <td><span class="sig {qy.tone}">{#each [1, 2, 3, 4] as b}<i class:on={b <= qy.bars} style:height="{3 + b * 3}px"></i>{/each}</span> <span class="muted small">{qy.text} · {n.rssi} dBm</span></td>
                      <td class:low={(n.battery ?? 100) < 20}>{n.battery === null ? "síť" : `${n.battery} %`}</td>
                      <td class="muted">{n.seen}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
        {:else}
          {@const n = nodes[selected]}
          {@const qy = quality(n.rssi)}
          <header class="page-head">
            <h1><button class="back" onclick={() => (selected = null)} aria-label="Zpět"><Icon name="chevron-left" size={18} /></button>{n.name}</h1>
            <span class="pill {n.online ? 'good' : 'idle'}">{n.online ? "Online" : "Offline"}</span>
          </header>
          <div class="tiles">
            {#each n.values as v}
              <div class="card tile"><span class="tile-head">{v.label}</span><span class="tile-value tabular">{v.value}</span></div>
            {/each}
          </div>
          {#if n.fw === "radio-power-controller"}
            <Section title="Ovládání">
              <div class="card">
                <Field label="Relé"><Toggle checked={relay} label="Relé" onchange={(v) => (relay = v)} /></Field>
                <Field label="LED na modulu"><Toggle checked={led} label="LED" onchange={(v) => (led = v)} /></Field>
              </div>
            </Section>
          {/if}
          <Section title="Informace">
            <div class="card">
              <Field label="Název"><input class="input" value={n.name} /></Field>
              <Field label="Firmware"><span class="mono">{n.fw} {n.version}</span></Field>
              <Field label="ID"><span class="mono">{n.id}</span></Field>
              <Field label="Signál" hint="Síla příjmu na dongle"><span class="muted">{qy.text} · <span class="mono">{n.rssi} dBm</span></span></Field>
              <Field label="Baterie"><span class="mono">{n.battery === null ? "napájení ze sítě" : `${n.battery} %`}</span></Field>
              <Field label="MQTT topic"><span class="mono small">node/{n.id}/…</span></Field>
              <Field label="Odebrat zařízení" hint="Zruší spárování s dongle"><button class="btn danger">Odebrat</button></Field>
            </div>
          </Section>
        {/if}
      </div>
    {:else}
      <div class="view">
        <header class="page-head"><h1>{tab === "manual" ? "Návod" : "Nastavení"}</h1></header>
        <div class="card empty-hero"><Icon name={tab === "manual" ? "book" : "sliders"} size={32} stroke={1.5} /><p class="muted">Stejná stránka jako v TOWER Bridge – převzít beze změn.</p></div>
      </div>
    {/if}
  </main>
</div>

<style>
  /* Shell: copied from TOWER Bridge App.svelte. */
  .app { display: grid; grid-template-columns: 208px 1fr; height: 100vh; grid-template-rows: minmax(0, 1fr); }
  .sidebar { display: flex; flex-direction: column; gap: 14px; min-height: 0; overflow-y: auto; padding: 16px 12px 12px; background: var(--sidebar); border-right: 1px solid var(--border); }
  .brand { padding: 4px 8px; margin: -2px 0 -10px; }
  .brand img { display: block; }
  .product { padding: 0 8px; font-size: 12px; font-weight: 600; letter-spacing: 0.08em; text-transform: uppercase; color: var(--accent); }
  nav { display: flex; flex-direction: column; gap: 2px; }
  nav button { display: flex; align-items: center; gap: 10px; height: 32px; padding: 0 10px; border: none; border-radius: var(--radius-sm); background: transparent; color: var(--text-2); font-weight: 500; text-align: left; cursor: pointer; }
  nav button:hover { background: var(--hover); color: var(--text); }
  nav button.active { background: var(--surface); color: var(--text); box-shadow: var(--shadow), inset 0 0 0 1px var(--border); }
  nav button.active :global(svg) { color: var(--accent); }
  nav span:not(.count) { flex: 1; }
  .count { min-width: 18px; height: 18px; padding: 0 5px; border-radius: 9px; background: var(--critical); color: #fff; font-size: 11px; font-weight: 700; line-height: 18px; text-align: center; }
  .bottom { margin-top: auto; padding: 0 2px; display: flex; flex-direction: column; gap: 6px; }
  .mock-label { font-size: 11px; color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.06em; }
  .status { padding: 10px 10px 0; border-top: 1px solid var(--border); display: flex; flex-direction: column; gap: 3px; }
  .module { display: flex; align-items: center; gap: 7px; font-size: 12.5px; font-weight: 500; color: var(--text-2); white-space: nowrap; }
  .module .label { overflow: hidden; text-overflow: ellipsis; }
  .dot { display: inline-block; flex-shrink: 0; width: 8px; height: 8px; border-radius: 50%; background: var(--good); box-shadow: 0 0 0 3px color-mix(in srgb, var(--good) 20%, transparent); }
  .module.warn .dot, .dot.warn { background: var(--warning); box-shadow: 0 0 0 3px var(--warning-weak); }
  .module.idle .dot, .dot.idle { background: var(--text-muted); box-shadow: none; }
  .about { display: flex; flex-direction: column; gap: 4px; padding: 10px 10px 0; border-top: 1px solid var(--border); font-size: 12px; }
  .links { display: flex; gap: 4px 12px; }
  .links a { display: inline-flex; align-items: center; gap: 3px; color: var(--text-2); text-decoration: none; }
  .version { color: var(--text-muted); font-size: 11.5px; }
  main { overflow-y: auto; min-width: 0; }
  main :global(.view) { display: flex; flex-direction: column; gap: 16px; max-width: 1080px; margin: 0 auto; padding: 22px 26px 32px; }
  main :global(.page-head) { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  main :global(.page-head h1) { font-size: 22px; letter-spacing: -0.01em; display: flex; align-items: center; gap: 6px; }

  /* Playground additions, built from the same tokens. */
  .small { font-size: 12.5px; }
  .demo-bar { display: flex; align-items: center; gap: 8px; padding: 7px 26px; background: var(--accent-weak); color: var(--accent); font-size: 12.5px; font-weight: 500; }
  .demo-bar .btn { margin-left: auto; height: 26px; }
  .tiles { display: grid; grid-template-columns: repeat(auto-fill, minmax(190px, 1fr)); gap: 12px; }
  .tile { display: flex; flex-direction: column; gap: 4px; padding: 14px 16px; text-align: left; font: inherit; color: inherit; }
  button.tile { cursor: pointer; }
  button.tile:hover { border-color: var(--border-strong); }
  .tile-head { display: flex; align-items: center; gap: 6px; font-size: 13px; font-weight: 600; color: var(--text-2); }
  .tile-value { font-size: 26px; font-weight: 600; letter-spacing: -0.01em; }
  .of { font-size: 16px; color: var(--text-muted); }
  .list { display: flex; flex-direction: column; }
  .list-row { display: grid; grid-template-columns: 12px 1fr auto 40px 90px; align-items: center; gap: 12px; padding: 11px 14px; border: none; background: transparent; color: inherit; font: inherit; text-align: left; cursor: pointer; }
  .list-row + .list-row { border-top: 1px solid var(--border); }
  .list-row:hover { background: var(--hover); }
  .name { display: flex; flex-direction: column; font-weight: 500; }
  .seen { text-align: right; }
  .sig { display: inline-flex; align-items: flex-end; gap: 2px; height: 15px; vertical-align: middle; }
  .sig i { width: 4px; border-radius: 1px; background: var(--border-strong); }
  .sig.good i.on { background: var(--good); }
  .sig.warn i.on { background: var(--warning); }
  .sig.crit i.on { background: var(--critical); }
  .empty-hero { display: flex; flex-direction: column; align-items: center; gap: 10px; padding: 40px 24px; text-align: center; color: var(--text-2); }
  .empty-hero h2 { font-size: 18px; color: var(--text); }
  .empty-hero p { max-width: 420px; margin: 0; }
  .row { display: flex; gap: 8px; margin-top: 6px; }
  .steps { padding: 6px 0; }
  .step { display: flex; gap: 12px; padding: 12px 16px; align-items: flex-start; color: var(--text-muted); }
  .step + .step { border-top: 1px solid var(--border); }
  .step.active, .step.done { color: var(--text); }
  .num { display: grid; place-items: center; width: 22px; height: 22px; flex: none; border-radius: 50%; border: 1px solid var(--border-strong); font-size: 12px; font-weight: 600; }
  .step.active .num { background: var(--accent); border-color: var(--accent); color: #fff; }
  .step.done .num { background: var(--good); border-color: var(--good); color: #fff; }
  .spin { display: inline-flex; animation: spin 1s linear infinite; vertical-align: middle; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .pairing { display: flex; align-items: center; gap: 12px; padding: 14px 16px; border-color: var(--accent); }
  .grow { flex: 1; }
  .pill { padding: 2px 10px; border-radius: 10px; font-size: 12px; font-weight: 600; }
  .pill.good { background: color-mix(in srgb, var(--good) 14%, transparent); color: var(--good-text); }
  .pill.warn { background: var(--warning-weak); color: var(--warning-text); }
  .pill.idle { background: var(--hover); color: var(--text-muted); }
  .table-wrap { overflow: auto; }
  table { width: 100%; border-collapse: collapse; }
  th { text-align: left; font-size: 12.5px; font-weight: 600; color: var(--text-2); padding: 10px 14px; border-bottom: 1px solid var(--border); }
  td { padding: 10px 14px; border-top: 1px solid var(--border); white-space: nowrap; }
  tbody tr:first-child td { border-top: none; }
  tbody tr { cursor: pointer; }
  tbody tr:hover { background: var(--hover); }
  td.low { color: var(--critical); font-weight: 600; }
  .back { display: grid; place-items: center; width: 28px; height: 28px; border: none; border-radius: var(--radius-sm); background: transparent; color: var(--text-2); cursor: pointer; }
  .back:hover { background: var(--hover); }
  .btn.danger { color: var(--critical); }
</style>
