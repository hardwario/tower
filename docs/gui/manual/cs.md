# TOWER Playground

## Začněte tady

TOWER je stavebnice malých desek, které měří, spínají a domlouvají se spolu rádiem. Na začátek stačí dvě:

- **Radio Dongle**, USB klíčenka, je **brána**. Zůstává v tomto počítači a slyší všechno, co ostatní říkají.
- **Core Module** je **uzel**: teploměr, tlačítko, čidlo pohybu, spínač. Běží na baterie a kabel potřebuje jen kvůli firmwaru.

K prvním hodnotám vede cesta na pár minut:

1. Zapojte Radio Dongle do USB a otevřete [Zařízení](#zařízení). Když deska hlásí, že čeká na firmware, klikněte na **Nahrát bránu**. Jakmile běží, nabídka dole hlásí **Brána je online**.
2. Zapojte Core Module a klikněte na **Vybrat firmware**. Čím má být, záleží na modulech, které na něj dáte; aplikace u každého firmwaru říká, co potřebuje.
3. Klikněte na **Spárovat**, dejte uzlu jméno a potvrďte. Oba se domluví na vlastním klíči, takže ve vaší síti nikdo jiný nic nepřečte ani neodešle.

![Core Module a čím může být](img/firmware.cs.webp)

Uzel se objeví na stránce [Přehled](#přehled) se svými prvními hodnotami. Odpojte ho, dejte mu baterie a umístěte ho, kam patří.

Ještě nemáte desky? **Zkusit ukázku** na stránce [Přehled](#přehled) předvede aplikaci s malou domácností ze simulovaných uzlů.

> Ve Spojených státech a Kanadě používá TOWER jiné rádiové pásmo, 915 MHz. Změňte ho dřív, než spárujete první uzel: v [Uzlech](#uzly) otevřete **Brána** a zvolte **Změnit rádiové pásmo**. Uzel dostane pásmo při prvním spárování po kabelu.

## Přehled

Každý uzel tu má kartu: jak se mu daří, co právě měří i s čárou posledních hodin, a co se na něm dá přepnout. Nic se nenastavuje; karta vznikne sama, když uzel spárujete.

![Přehled s pěti uzly](img/dashboard.cs.webp)

- Hodiny nahoře říkají, jak daleko do minulosti sahají malé grafy. První den rostou s tím, co je naměřeno.
- Všechny grafy se posouvají společně: tažením se podíváte dál do minulosti, tlačítko **Teď** vás vrátí. Víc je v kapitole [Historie](#historie).
- Šipky pod grafem ho zvětší na celé okno.
- Klik na jméno otevře stránku [uzlu](#uzly).
- **Uspořádat** seřadí karty, jak chcete, a schová ty, které nepotřebujete.
- Tečka u ikony říká, jak na tom uzel je: zelená se hlásí, jak má, žlutá vynechala dvě pravidelná hlášení, červená čtyři. Šedá se od spuštění brány ještě neozvala: než se ozve, ukazuje poslední hodnoty z [historie](#historie).

Pod kartami je, co se stalo naposledy: tlačítka, pohyb, otočená deska.

## Uzly

Seznam brány a jejích uzlů. Klik na řádek ho otevře.

![Seznam brány a jejích uzlů](img/nodes.cs.webp)

### Párování rádiem

Kabel potřebuje uzel jen kvůli firmwaru, který nová deska dostane v [Zařízeních](#zařízení). K připojení ho nepotřebuje:

1. Klikněte na **Spárovat uzel**. Brána teď dvě minuty čeká na nový uzel.
2. Podržte tlačítko na modulu Core Module **5 sekund**, dokud LED nezačne rychle blikat. Kdy ho pustíte, je jedno.
3. LED zůstane 2 sekundy svítit: je spárováno. Dejte uzlu jméno.

![Tři kroky párování](img/pairing.cs.webp)

Párujte na místě, kterému věříte: dokud brána čeká, přijme kterýkoli uzel, který se ozve. Uzel, který už v seznamu je, se musí nejdřív odebrat.

### Stránka uzlu

- **Přehled**: jeho hodnoty, ovládání, graf, co se na něm stalo a kdy bylo relé zapnuté.
- **Nastavení**: jak často měří, co stojí za hlášení, jak se chová tlačítko. Uzel si to drží v paměti.
- **Příkazy**: jeho příkazová řádka, přes rádio. `help` vypíše, co umí.
- **O uzlu**: adresa a firmware, nový klíč, odebrání.

![Stránka uzlu](img/node.cs.webp)

### Program termostatu

V režimu **Program** se termostat řídí týdnem, který má v paměti. V **Příkazech** ho `thermostat program` vypíše a `thermostat point workdays 6:30 21` nastaví 21 °C od půl sedmé v pracovní dny. Teplota, kterou nastavíte rukou, platí, dokud ji program nezmění.

### Proč změna chvíli trvá

Uzel na baterie mezi hlášeními spí a po každém chvíli poslouchá. Vaše změna na něj proto čeká, nejdéle 15 minut. Stisk tlačítka na uzlu ho přiměje ohlásit se hned. Napájený uzel, třeba relé, poslouchá pořád a změnu přijme okamžitě.

## Pravidla

Pravidlo říká, co se má dít samo: **když** něco přijde, **jen pokud** něco platí, **pak** udělej tohle.

![Seznam pravidel](img/rules.cs.webp)

- **Když** může být událost (stisk tlačítka, pohyb), hodnota, která stoupne nad mez nebo klesne pod ni, změna, uzel, který se odmlčel, nebo čas.
- **Jen pokud** je nepovinné: denní doba nebo hodnota kteréhokoli uzlu. Podmínky musí platit všechny.
- **Pak** je jeden krok nebo víc: něco na uzlu nastavit, počkat, nebo vás upozornit. „Zapnout, počkat 5 minut, vypnout“ při pohybu nechá světlo svítit 5 minut po *posledním* pohybu.

V části **Přesněji** jde chtít, aby hodnota zůstala za mezí nějakou dobu a aby se pravidlo nespouštělo moc často.

Nápady u nového pravidla jsou šité na uzly, které máte. **Spustit hned** v nabídce pravidla vyzkouší, co dělá, ať podmínky platí, nebo ne. Záznam pod pravidly říká, co které udělalo a proč se některé vynechalo.

Pravidla běží, dokud je TOWER Playground spuštěný. Na všechno složitější, třeba zprávu do telefonu, webovou službu nebo vlastní logiku, jsou tu [Flows](#flows).

## Flows

S aplikací přichází Node-RED, oblíbený editor, ve kterém se bloky spojují do flow. Zapněte ho tady; poprvé to trvá až minutu a zabere asi 250 MB na disku.

- Co uzly říkají, přichází blokem **mqtt in**, a co po nich chcete, odchází blokem **mqtt out**. První flow ukazuje jak.
- Další příklady má nabídka editoru: **Import**, **Examples**, **tower-playground**.
- Změny začnou platit, když stisknete **Deploy**.
- Flow může mít i vlastní stránku s grafy a tlačítky: to je **Dashboard** nahoře.

Flow běží stejně dlouho jako aplikace, ať je otevřená kterákoli stránka.

## Historie

Všechno, co uzly měří a hlásí, zůstává uložené v tomto počítači. Vyberte čas a uzly k porovnání; každá veličina má svůj graf s čárou pro každý uzel.

![Graf pěti uzlů na stránce Historie](img/history.cs.webp)

- Přejeďte myší po grafu a přečtete si hodnoty v jednom okamžiku.
- Tažením se graf posouvá v čase, až tam, kde historie začíná. **Teď** vás vrátí.
- Přiblížíte ho gestem dvou prstů nebo kolečkem myši, když držíte Ctrl (na Macu ⌘). Tažením se Shiftem vyberete část.
- Šipky v rohu zvětší graf na celé okno, Esc ho zavře.
- Klikněte na **min**, **průměr** nebo **max** a nakreslí se jako čára.
- Z klávesnice: šipky čtou hodnoty, `+` a `-` přibližují a oddalují, Shift se šipkou posouvá, `0` vrací na teď.
- **Signál**, poslední graf, říká, jak silně brána každý uzel slyšela: podívejte se tam, když má čára mezery.
- **Události** vypisují, co se stalo, den po dni.
- **Export** uloží to, co je vidět, nebo všechno, jako soubor CSV pro tabulkový procesor.

Jak dlouho se historie uchovává, je v [Nastavení](#nastavení).

## Zprávy

Pod tím vším je MQTT, společná řeč domácí automatizace: každá hodnota má svůj **topic** a přečte si ji každý program, který ho zná. Tahle stránka ukazuje zprávy, jak jdou kolem.

![Zprávy, jak procházejí](img/messages.cs.webp)

- Filtrujte podle slov, jména uzlu nebo MQTT filtrem, třeba `nodes/+/state/#`.
- Topic si můžete **připnout** a jeho poslední zpráva zůstane nahoře.
- **Nová zpráva** jednu pošle: hodnota do topicu, který obsahuje `set`, třeba `tower/nodes/0x0000ab14/set/power-relay`, ji na uzlu změní.
- **Rádiový šum** přidá, co brána dvakrát za sekundu měří na svém kanálu. Je vypnutý, aby se dalo číst to ostatní.
- **Export** uloží, co je vidět, do souboru ve složce Stažené.

## Zařízení

Desky TOWER zapojené do tohoto počítače. Každá říká, co je zač a co potřebuje dál: firmware, aktualizaci, nebo spárovat s bránou. Velké tlačítko je další krok; ostatní jsou pod tečkami.

![Dva moduly Radio Dongle a dva moduly Core Module](img/devices.cs.webp)

**Výměna firmwaru** trvá nejvýš minutu. Uzel si nechá párování i nastavení. Firmware přichází s aplikací, takže k sobě vždy patří. Radio Dongle se aktualizuje stejně: brána na tu minutu počká a uzly s ní zůstanou spárované. Firmware, který jste si sami sestavili v [SDK](https://github.com/hardwario/tower/blob/main/docs/firmware/sdk.md), nahrajete volbou **Vlastní soubor** pod seznamem.

### První Core Module

První Core Module (r1) má dvě tlačítka a vlastní USB konektor. Aplikace si ho na nový firmware připraví sama. Jen když na něm běží něco jiného než firmware TOWER, udělejte to rukou: držte **BOOT**, stiskněte a pusťte **RESET**, pusťte **BOOT**.

### Když deska v seznamu není

- Zkuste jiný kabel: mnohé jen nabíjejí.
- V Linuxu musí být váš uživatel ve skupině `dialout` a Core Module r1 potřebuje pravidlo udev.
- Ve Windows potřebuje zavaděč Core Module r1 ovladač WinUSB; nainstaluje ho program Zadig.

## Konzole

Co říká deska na USB: nahoře její záznam za běhu, dole příkazová řádka. Sem se podívejte, když deska nedělá, co má, nebo když píšete vlastní firmware.

![Konzole tlačítka](img/console.cs.webp)

- **Tab** doplní příkaz, šipka nahoru vrátí, co jste poslali.
- **Restartovat** ukáže start desky od prvního řádku.
- Brána pracuje dál, i když je její konzole otevřená.

## Propojení

Jak vaše uzly využijí jiné programy:

- **MQTT broker**: adresa pro každý program, který umí MQTT, a topicy každého uzlu připravené ke zkopírování. Broker běží i bez zařízení Radio Dongle, třeba pro TOWER Bridge.
- **Home Assistant**: připojte ho k brokeru a vaše uzly si najde sám, i ty, které přidáte později. Na jiném počítači potřebuje broker otevřený do sítě a adresu tohoto počítače, kterou pak stránka ukáže.
- **AI asistenti**: Claude a další si mohou vaši síť prohlédnout a s vaším svolením ji i měnit. Pak stačí říct, co chcete: z věty *„Když se večer někdo pohne v předsíni, rozsviť na pět minut“* je [pravidlo](#pravidla).

Ze začátku se připojí jen programy na tomto počítači. Chcete-li pustit i jiné, změňte v [Nastavení](#nastavení), **Kdo se může připojit k brokeru**.

## Nastavení

- **Brána**: Radio Dongle v tomto počítači, nebo brána, která běží jinde (`tower gateway`) a aplikace se k ní jen připojuje.
- **Kdo se může připojit k brokeru**: tento počítač, nebo celá síť. V síti broker potřebuje přihlášení, a mají-li být zprávy šifrované, i certifikát.
- **Upozornění**: na co vás systém upozorní, když pracujete v jiném okně.
- **Historie a zprávy**: jak dlouho se uchovávají a kde.
- **Otevřít po přihlášení**: aplikace se spustí s počítačem. Jinak brána, pravidla i historie čekají, až ji otevřete.
- **Hledat novější verzi**: jednou denně. Dostanete odkaz; nic se neinstaluje samo.

### Z klávesnice

**⌘1** až **⌘9** otevřou stránky v pořadí nabídky, **⌘,** otevře nastavení; ve Windows a v Linuxu místo toho držte **Ctrl**. **F1** otevře kapitolu této příručky o stránce, na které jste. Když píšete v editoru Flows, patří klávesy jemu.

## Když něco nefunguje

| Co vidíte | Co s tím |
|---|---|
| Brána není online | Je Radio Dongle zapojený? [Přehled](#přehled) říká, co potřebuje. |
| Radio Dongle drží jiný program | Zavřete `tower gateway`, `tower console` nebo terminál, který ho má otevřený. Aplikace to zkouší znovu sama. |
| LED rychle bliká, pak přestane a nic není spárováno | Čas uplynul, brána je moc daleko, nebo desky nejsou ve stejném rádiovém pásmu. Zkuste to znovu blíž. |
| LED nezačne rychle blikat | Nová deska ještě nemá firmware: dejte jí ho v [Zařízeních](#zařízení). Jinak už je uzel spárovaný a jeho brána odpovídá. Nejdřív ho tam odeberte a pak znovu podržte tlačítko. Když už ta brána není: uzel restartujte, do 3 sekund od krátkého bliknutí LED stiskněte tlačítko a pusťte ho, až LED začne blikat. |
| Uzel mlčí | Stiskněte na něm tlačítko: funkční uzel se hned ohlásí. Pokud ne, má vybité baterie, nebo je brána mimo dosah: na jeho stránce **O uzlu** ukazuje, jak se signál vyvíjel. Na USB jeho [Konzole](#konzole) řekne, jestli mu brána odpovídá. |
| MQTT broker se nepodařilo spustit | Jeho port používá jiný program, často Mosquitto. Ukončete ho, nebo změňte **Port** v [Nastavení](#nastavení) pod **Další**. |
| Hodnota se nezmění hned | Uzel spí do příštího hlášení. Stiskněte na něm tlačítko. |
| Deska „z jiné verze“ | Nahrajte do ní v [Zařízeních](#zařízení) firmware, který patří k této aplikaci. |

## Slovníček

- **Uzel**: deska, která měří nebo spíná a mluví rádiem.
- **Brána**: Radio Dongle, který spojuje uzly s tímto počítačem.
- **Párování**: jak se uzel a brána domluví na klíči, který budou používat.
- **Firmware**: program v desce. Rozhoduje, čím deska je.
- **Broker**: pošta pro MQTT; programy mu posílají zprávy a říkají si o ty, které chtějí. Tahle aplikace má jeden v sobě.
- **Topic**: adresa zprávy, například `tower/nodes/0x0000ab12/state/humidity`.
- **Hlášení**: co uzel posílá. Když se hodnota dost změní, a pravidelně, každých 15 minut, pokud to nezměníte.
