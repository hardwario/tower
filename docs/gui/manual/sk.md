# TOWER Playground

## Začnite tu

TOWER je stavebnica malých dosiek, ktoré merajú, spínajú a dorozumievajú sa medzi sebou rádiom. Na začiatok stačia dve:

- **Radio Dongle**, USB kľúč, je **brána**. Zostáva v tomto počítači a počuje všetko, čo ostatné hovoria.
- **Core Module** je **uzol**: teplomer, tlačidlo, detektor pohybu, spínač. Beží na batérie a kábel potrebuje len na nahranie firmvéru.

K prvým hodnotám vedie cesta na niekoľko minút:

1. Zapojte Radio Dongle do USB a otvorte [Zariadenia](#zariadenia). Ak doska hlási, že čaká na firmvér, kliknite na **Nahrať bránu**. Keď brána beží, ponuka dole hlási **Brána je online**.
2. Zapojte Core Module a kliknite na **Vybrať firmvér**. Čím má byť, záleží na moduloch, ktoré naň dáte; aplikácia pri každom firmvéri hovorí, čo potrebuje.
3. Kliknite na **Spárovať**, dajte uzlu názov a potvrďte. Obe strany sa dohodnú na vlastnom kľúči, takže vo vašej sieti nikto iný nič neprečíta ani neodošle.

![Core Module a čím môže byť](img/firmware.sk.webp)

Uzol sa objaví na stránke [Nástenka](#nástenka) so svojimi prvými hodnotami. Odpojte ho, dajte mu batérie a umiestnite ho tam, kam patrí.

Ešte nemáte dosky? **Vyskúšať ukážku** na stránke [Nástenka](#nástenka) predvedie aplikáciu s malou domácnosťou zo simulovaných uzlov.

> V Spojených štátoch a Kanade používa TOWER iné rádiové pásmo, 915 MHz. Zmeňte ho skôr, než spárujete prvý uzol: v časti [Uzly](#uzly) otvorte **Brána** a zvoľte **Zmeniť rádiové pásmo**. Uzol dostane pásmo pri prvom spárovaní po kábli.

## Nástenka

Každý uzol tu má kartu: ako sa mu darí, čo práve meria aj s čiarou posledných hodín a čo sa na ňom dá prepnúť. Nič netreba nastavovať; karta vznikne sama, keď uzol spárujete.

![Nástenka s piatimi uzlami](img/dashboard.sk.webp)

- Čas hore hovorí, ako ďaleko do minulosti siahajú malé grafy. Prvý deň rastú s tým, čo je namerané.
- Všetky grafy sa posúvajú spoločne: ťahaním sa pozriete ďalej do minulosti, tlačidlo **Teraz** vás vráti. Viac je v kapitole [História](#história).
- Šípky pod grafom ho zväčšia na celé okno.
- Kliknutie na názov otvorí stránku [uzla](#uzly).
- **Usporiadať** zoradí karty, ako chcete, a skryje tie, ktoré nepotrebujete.
- Bodka pri ikone hovorí, ako je na tom uzol: zelený sa hlási, ako má, žltý vynechal dve pravidelné hlásenia, červený štyri. Sivý sa od spustenia brány ešte neozval: kým sa neozve, zobrazuje posledné hodnoty z [histórie](#história).

Pod kartami je, čo sa stalo naposledy: tlačidlá, pohyb, otočená doska.

## Uzly

Zoznam brány a jej uzlov. Kliknutie na riadok ho otvorí.

![Zoznam brány a jej uzlov](img/nodes.sk.webp)

### Párovanie rádiom

Kábel potrebuje uzol len na firmvér, ktorý nová doska dostane na stránke [Zariadenia](#zariadenia). Na pripojenie ho nepotrebuje:

1. Kliknite na **Spárovať uzol**. Brána teraz dve minúty čaká na nový uzol.
2. Podržte tlačidlo na Core Module **5 sekúnd**, kým LED nezačne rýchlo blikať. Kedy ho pustíte, je jedno.
3. LED zostane 2 sekundy svietiť: uzol je spárovaný. Dajte mu názov.

![Tri kroky párovania](img/pairing.sk.webp)

Párujte na mieste, ktorému dôverujete: kým brána čaká, prijme ktorýkoľvek uzol, ktorý sa ozve. Uzol, ktorý už v zozname je, treba najprv odobrať.

### Stránka uzla

- **Prehľad**: jeho hodnoty, ovládanie, graf, čo sa na ňom stalo a kedy bolo relé zapnuté.
- **Nastavenia**: ako často meria, čo stojí za hlásenie, ako sa správa tlačidlo. Uzol si ich drží v pamäti.
- **Príkazy**: jeho príkazový riadok, dostupný rádiom. `help` vypíše, ktoré príkazy pozná.
- **O uzle**: adresa a firmvér, nový kľúč, odobranie.

![Stránka uzla](img/node.sk.webp)

### Program termostatu

V režime **Program** sa termostat riadi týždňom, ktorý má v pamäti. V časti **Príkazy** ho `thermostat program` vypíše a `thermostat point workdays 6:30 21` nastaví 21 °C od pol siedmej v pracovné dni. Teplota, ktorú nastavíte ručne, platí, kým ju program nezmení.

### Prečo zmena chvíľu trvá

Uzol na batérie medzi hláseniami spí a po každom z nich chvíľu počúva. Vaša zmena preto naň čaká, najdlhšie 15 minút. Po stlačení tlačidla sa uzol ohlási hneď. Napájaný uzol, napríklad relé, počúva stále a zmenu prijme okamžite.

## Pravidlá

Pravidlo hovorí, čo sa má diať samo: **keď** niečo príde, **len ak** niečo platí, **potom** urob toto.

![Zoznam pravidiel](img/rules.sk.webp)

- **Keď** môže byť udalosť (stlačenie tlačidla, pohyb), hodnota, ktorá stúpne nad hranicu alebo klesne pod ňu, zmena, uzol, ktorý sa odmlčal, alebo čas.
- **Len ak** je nepovinné: denný čas alebo hodnota ktoréhokoľvek uzla. Podmienky musia platiť všetky.
- **Potom** je jeden krok alebo viac: niečo na uzle nastaviť, počkať alebo vás upozorniť. „Zapnúť, počkať 5 minút, vypnúť“ pri pohybe nechá svetlo svietiť 5 minút po *poslednom* pohybe.

V časti **Presnejšie** sa dá nastaviť, aby hodnota zostala za hranicou nejaký čas a aby sa pravidlo nespúšťalo príliš často.

Nápady pri novom pravidle sú ušité na mieru uzlom, ktoré máte. **Spustiť teraz** v ponuke pravidla vyskúša, čo robí, nech podmienky platia alebo nie. Záznam pod pravidlami hovorí, čo ktoré urobilo a prečo sa niektoré vynechalo.

Pravidlá bežia, kým je TOWER Playground spustený. Na všetko zložitejšie, napríklad správu do telefónu, webovú službu alebo vlastnú logiku, je tu [Flows](#flows).

## Flows

S aplikáciou prichádza Node-RED, známy editor, v ktorom sa bloky spájajú do flow. Zapnite ho tu; prvýkrát to trvá až minútu a zaberie asi 250 MB na disku.

- Čo uzly hovoria, prichádza blokom **mqtt in**, a čo od nich chcete, odchádza blokom **mqtt out**. Prvý flow ukazuje ako.
- Ďalšie príklady má ponuka editora: **Import**, **Examples**, **tower-playground**.
- Zmeny začnú platiť, keď stlačíte **Deploy**.
- Flow môže mať aj vlastnú stránku s grafmi a tlačidlami: to je **Dashboard** hore.

Flow bežia rovnako dlho ako aplikácia, nech je otvorená ktorákoľvek stránka.

## História

Všetko, čo uzly merajú a hlásia, zostáva uložené v tomto počítači. Vyberte čas a uzly na porovnanie; každá veličina má svoj graf s čiarou pre každý uzol.

![Graf piatich uzlov na stránke História](img/history.sk.webp)

- Prejdite myšou po grafe a prečítate si hodnoty v jednom okamihu.
- Ťahaním sa graf posúva v čase, až tam, kde sa história začína. **Teraz** vás vráti.
- Priblížite ho gestom dvoch prstov alebo kolieskom myši, keď držíte Ctrl (na Macu ⌘). Ťahaním so Shiftom vyberiete úsek.
- Šípky v rohu zväčšia graf na celé okno, Esc ho zavrie.
- Kliknite na **min**, **priemer** alebo **max** a nakreslí sa ako čiara.
- Z klávesnice: šípky čítajú hodnoty, `+` a `-` približujú a odďaľujú, Shift so šípkou posúva, `0` vracia na teraz.
- **Signál**, posledný graf, hovorí, ako silno brána každý uzol počula: pozrite sa tam, keď má čiara medzery.
- **Udalosti** vypisujú, čo sa stalo, deň po dni.
- **Export** uloží to, čo je zobrazené, alebo všetko, ako súbor CSV pre tabuľkový procesor.

Ako dlho sa história uchováva, je v [Nastaveniach](#nastavenia).

## Správy

Pod tým všetkým je MQTT, spoločná reč domácej automatizácie: každá hodnota má svoju **tému** (topic) a prečíta si ju každý program, ktorý tému pozná. Táto stránka ukazuje správy, ako idú okolo.

![Správy, ako prechádzajú](img/messages.sk.webp)

- Filtrujte podľa slov, názvu uzla alebo filtrom MQTT, napríklad `nodes/+/state/#`.
- Voľbou **Pripnúť** zostane posledná správa témy hore.
- **Nová správa** jednu publikuje: hodnota do témy, ktorá obsahuje `set`, napríklad `tower/nodes/0x0000ab14/set/power-relay`, ju na uzle zmení.
- **Rádiový šum** pridá, čo brána dvakrát za sekundu meria na svojom kanáli. Je vypnutý, aby sa dalo čítať to ostatné.
- **Export** uloží, čo je zobrazené, do súboru v priečinku Stiahnuté.

## Zariadenia

Dosky TOWER zapojené do tohto počítača. Každá hovorí, čím je a čo potrebuje ďalej: firmvér, aktualizáciu alebo bránu, s ktorou sa spáruje. Veľké tlačidlo je ďalší krok; ostatné sú pod bodkami.

![Dve zariadenia Radio Dongle a dve dosky Core Module](img/devices.sk.webp)

**Výmena firmvéru** trvá najviac minútu. Uzlu zostane spárovanie aj nastavenia. Firmvér prichádza s aplikáciou, takže k sebe vždy patria. Radio Dongle sa aktualizuje rovnako: brána sa na tú minútu odmlčí a uzly s ňou zostanú spárované. Firmvér, ktorý ste si sami zostavili pomocou [SDK](https://github.com/hardwario/tower/blob/main/docs/firmware/sdk.md), nahráte voľbou **Vlastný súbor** pod zoznamom.

### Prvý Core Module

Prvý Core Module (r1) má dve tlačidlá a vlastný konektor USB. Aplikácia si ho na nový firmvér pripraví sama. Len keď na ňom beží niečo iné než firmvér TOWER, urobte to ručne: držte **BOOT**, stlačte a pustite **RESET**, pustite **BOOT**.

### Keď doska v zozname nie je

- Skúste iný kábel: mnohé len nabíjajú.
- V Linuxe musí byť váš používateľ v skupine `dialout` a Core Module r1 potrebuje pravidlo udev.
- Vo Windows potrebuje Core Module r1 pre svoj bootloader ovládač WinUSB; nainštaluje ho program Zadig.

## Konzola

Čo hovorí doska na USB: hore jej záznam počas behu, dole príkazový riadok. Sem sa pozrite, keď doska nerobí, čo má, alebo keď píšete vlastný firmvér.

![Konzola tlačidla](img/console.sk.webp)

- **Tab** doplní príkaz, šípka nahor vráti, čo ste poslali.
- **Reštartovať** ukáže štart dosky od prvého riadka.
- Brána pracuje ďalej, aj keď je jej konzola otvorená.

## Prepojenie

Ako s vašimi uzlami pracujú iné programy:

- **MQTT broker**: adresa pre každý program, ktorý rozumie MQTT, a témy každého uzla pripravené na skopírovanie. Broker beží aj bez zariadenia Radio Dongle, napríklad pre TOWER Bridge.
- **Home Assistant**: pripojte ho k brokeru a vaše uzly si nájde sám, aj tie, ktoré pridáte neskôr. Na inom počítači potrebuje broker prístupný zo siete a adresu tohto počítača, ktorú potom stránka ukáže.
- **AI asistenti**: Claude a ďalší si môžu vašu sieť prezrieť a s vaším povolením ju aj meniť. Potom stačí povedať, čo chcete: z vety *„Keď sa po zotmení niekto pohne v predsieni, zasvieť na päť minút“* je [pravidlo](#pravidlá).

Zo začiatku sa pripoja len programy na tomto počítači. Ak chcete pustiť aj iné, zmeňte v [Nastaveniach](#nastavenia) voľbu **Kto sa môže pripojiť k brokeru**.

## Nastavenia

- **Brána**: Radio Dongle v tomto počítači alebo brána, ktorá beží inde (`tower gateway`) a aplikácia sa k nej len pripája.
- **Kto sa môže pripojiť k brokeru**: tento počítač alebo celá sieť. V sieti broker potrebuje prihlásenie, a ak majú byť správy šifrované, aj certifikát.
- **Oznámenia**: na čo vás systém upozorní, keď pracujete v inom okne.
- **História a správy**: ako dlho sa uchovávajú a kde.
- **Spúšťať po prihlásení**: aplikácia sa spustí s počítačom. Inak brána, pravidlá aj história čakajú, kým ju otvoríte.
- **Hľadať novšiu verziu**: raz denne. Dostanete odkaz; nič sa nenainštaluje samo.

### Z klávesnice

**⌘1** až **⌘9** otvoria stránky v poradí ponuky, **⌘,** otvorí nastavenia; vo Windows a v Linuxe namiesto toho držte **Ctrl**. **F1** otvorí kapitolu tohto návodu o stránke, na ktorej ste. Keď píšete v editore Flows, klávesy patria jemu.

## Keď niečo nefunguje

| Čo vidíte | Čo s tým |
|---|---|
| Brána nie je online | Je Radio Dongle zapojený? [Nástenka](#nástenka) hovorí, čo potrebuje. |
| Radio Dongle drží iný program | Zavrite `tower gateway`, `tower console` alebo terminál, ktorý ho má otvorený. Aplikácia to sama skúsi znova. |
| LED rýchlo bliká, potom prestane a nič nie je spárované | Čas uplynul, brána je príliš ďaleko alebo dosky nie sú v rovnakom rádiovom pásme. Skúste to znova bližšie. |
| LED nezačne rýchlo blikať | Nová doska ešte nemá firmvér: nahrajte jej ho na stránke [Zariadenia](#zariadenia). Inak je uzol už spárovaný a jeho brána odpovedá. Najprv ho tam odoberte a potom znova podržte tlačidlo. Ak už tá brána nie je: uzol reštartujte, do 3 sekúnd od krátkeho bliknutia LED stlačte tlačidlo a pustite ho, keď LED začne blikať. |
| Uzol mlčí | Stlačte na ňom tlačidlo: funkčný uzol sa hneď ohlási. Ak nie, má vybité batérie alebo je brána mimo dosahu: **O uzle** na jeho stránke ukazuje, ako sa signál vyvíjal. Na USB jeho [Konzola](#konzola) povie, či mu brána odpovedá. |
| MQTT broker sa nepodarilo spustiť | Jeho port používa iný program, často Mosquitto. Zavrite ho alebo zmeňte **Port** v [Nastaveniach](#nastavenia) pod **Ďalšie**. |
| Hodnota sa nezmení hneď | Uzol spí do najbližšieho hlásenia. Stlačte na ňom tlačidlo. |
| Doska „z inej verzie“ | Nahrajte na ňu na stránke [Zariadenia](#zariadenia) firmvér, ktorý patrí k tejto aplikácii. |

## Slovníček

- **Uzol**: doska, ktorá meria alebo spína a hovorí rádiom.
- **Brána**: Radio Dongle, ktorý spája uzly s týmto počítačom.
- **Párovanie**: ako sa uzol a brána dohodnú na kľúči, ktorý budú používať.
- **Firmvér**: program v doske. Rozhoduje o tom, čím doska je.
- **Broker**: pošta pre MQTT; programy mu posielajú správy a žiadajú si tie, ktoré chcú. Táto aplikácia má jeden v sebe.
- **Téma** (topic): adresa správy, napríklad `tower/nodes/0x0000ab12/state/humidity`.
- **Hlásenie**: čo uzol posiela. Keď sa hodnota dosť zmení, a pravidelne, každých 15 minút, ak to nezmeníte.
