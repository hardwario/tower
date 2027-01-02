# TOWER Playground

## Zacznij tutaj

TOWER to zestaw małych płytek, które mierzą, przełączają i rozmawiają ze sobą przez radio. Na początek wystarczą dwie:

- **Radio Dongle**, mały moduł USB podobny do pendrive'a, to **bramka**. Zostaje w tym komputerze i słyszy wszystko, co mówią pozostałe płytki.
- **Core Module** to **węzeł**: termometr, przycisk, czujnik ruchu, przełącznik. Działa na bateriach, a kabla potrzebuje tylko po to, aby dostać firmware.

Droga do pierwszych wartości zajmuje kilka minut:

1. Podłącz Radio Dongle do USB i otwórz [Urządzenia](#urządzenia). Jeśli płytka mówi, że czeka na firmware, kliknij **Zainstaluj bramkę**. Gdy bramka działa, na dole menu widać **Bramka online**.
2. Podłącz Core Module i kliknij **Wybierz firmware**. To, czym ma być, zależy od modułów, które na nim umieścisz; aplikacja mówi, który firmware czego potrzebuje.
3. Kliknij **Sparuj**, nadaj węzłowi nazwę i potwierdź. Węzeł i bramka uzgodnią własny klucz, więc nikt inny niczego w Twojej sieci nie odczyta ani nie wyśle.

![Core Module i to, czym może być](img/firmware.pl.webp)

Węzeł pojawi się na [Pulpicie](#pulpit) ze swoimi pierwszymi wartościami. Odłącz go, włóż baterie i umieść tam, gdzie ma być.

Nie masz jeszcze płytek? **Wypróbuj demo** na [Pulpicie](#pulpit) pokazuje aplikację z małym domem pełnym symulowanych węzłów.

> W Stanach Zjednoczonych i Kanadzie TOWER używa innego pasma radiowego, 915 MHz. Zmień je, zanim sparujesz pierwszy węzeł: w [Węzłach](#węzły) otwórz **Bramka** i wybierz **Zmień pasmo radiowe**. Węzeł dostaje pasmo przy pierwszym parowaniu kablem.

## Pulpit

Każdy węzeł ma tu kartę: w jakim jest stanie, co teraz mierzy, z linią ostatnich godzin, i co można na nim przełączyć. Niczego nie trzeba ustawiać; karta powstaje sama, gdy sparujesz węzeł.

![Pulpit z pięcioma węzłami](img/dashboard.pl.webp)

- Godziny u góry mówią, jak daleko wstecz sięgają małe wykresy. Pierwszego dnia rosną razem z tym, co zmierzono.
- Wszystkie wykresy przesuwają się razem: przeciągnij jeden z nich, aby spojrzeć dalej wstecz, i naciśnij **Teraz**, aby wrócić. Więcej o tym jest w rozdziale [Historia](#historia).
- Strzałki pod wykresem powiększają go na całe okno.
- Kliknięcie nazwy otwiera stronę [węzła](#węzły).
- **Uporządkuj** układa karty w wybranej kolejności i ukrywa te, których nie potrzebujesz.
- Kropka na ikonie mówi, w jakim stanie jest węzeł: zielony raportuje tak, jak powinien, żółty pominął dwa regularne raporty, czerwony cztery. Szary nie odezwał się od uruchomienia bramki: dopóki tego nie zrobi, pokazuje ostatnie wartości z [historii](#historia).

Pod kartami jest to, co wydarzyło się ostatnio: przyciski, ruch, obrócona płytka.

## Węzły

Lista z bramką i jej węzłami. Kliknięcie wiersza otwiera stronę bramki lub węzła.

![Lista z bramką i jej węzłami](img/nodes.pl.webp)

### Parowanie radiowe

Kabel jest potrzebny węzłowi tylko do firmware'u, który nowa płytka dostaje w [Urządzeniach](#urządzenia). Aby dołączyć do sieci, już go nie potrzebuje:

1. Kliknij **Sparuj węzeł**. Bramka przez dwie minuty czeka na nowy węzeł.
2. Przytrzymaj przycisk na Core Module przez **5 sekund**, aż jego dioda LED zacznie szybko migać. Kiedy go puścisz, nie ma znaczenia.
3. Dioda LED świeci przez 2 sekundy: węzeł jest sparowany. Nadaj mu nazwę.

![Trzy kroki parowania](img/pairing.pl.webp)

Paruj w miejscu, któremu ufasz: dopóki bramka czeka, przyjmie każdy węzeł, który o to poprosi. Węzeł, który jest już na liście, trzeba najpierw usunąć.

### Strona węzła

- **Przegląd**: jego wartości, sterowanie, wykres, co się na nim wydarzyło i kiedy przekaźnik był włączony.
- **Ustawienia**: jak często mierzy, kiedy warto wysłać raport, jak działa jego przycisk. Węzeł przechowuje je w swojej pamięci.
- **Polecenia**: jego wiersz poleceń, przez radio. `help` wypisuje, co potrafi.
- **O węźle**: jego adres i firmware, nowy klucz, usunięcie.

![Strona węzła](img/node.pl.webp)

### Program termostatu

W trybie **Program** termostat działa według planu tygodnia, który przechowuje w swojej pamięci. W zakładce **Polecenia** `thermostat program` go wypisuje, a `thermostat point workdays 6:30 21` ustawia 21 °C od wpół do siódmej w dni robocze. Temperatura ustawiona ręcznie obowiązuje, dopóki nie zmieni jej program.

### Dlaczego zmiana chwilę trwa

Węzeł na bateriach śpi między raportami i po każdym z nich przez chwilę nasłuchuje. Twoja zmiana czeka więc na niego, najdłużej 15 minut. Krótkie naciśnięcie przycisku na węźle sprawia, że raportuje od razu. Węzeł ze stałym zasilaniem, na przykład przekaźnik, nasłuchuje cały czas i przyjmuje zmianę natychmiast.

## Reguły

Reguła mówi, co ma się dziać samo: **gdy** coś nadejdzie, **tylko jeśli** coś jest spełnione, **wtedy** zrób to.

![Lista reguł](img/rules.pl.webp)

- **Gdy** może oznaczać zdarzenie (krótkie naciśnięcie, ruch), wartość, która wzrośnie powyżej limitu lub spadnie poniżej niego, zmianę, węzeł, który zamilkł, albo porę dnia.
- **Tylko jeśli** jest opcjonalne: pora dnia albo wartość dowolnego węzła. Spełnione muszą być wszystkie warunki.
- **Wtedy** to jeden krok lub więcej: ustaw coś na węźle, odczekaj albo powiadom. „Włącz, odczekaj 5 minut, wyłącz” przy ruchu sprawia, że światło świeci jeszcze 5 minut po *ostatnim* ruchu.

W części **Dokładniej** możesz ustawić, że wartość ma przez pewien czas pozostawać poza limitem i że reguła nie ma działać zbyt często.

Propozycje przy nowej regule są przygotowane dla węzłów, które masz. **Uruchom teraz** w menu reguły pozwala wypróbować, co reguła robi, bez względu na jej warunki. Dziennik pod regułami mówi, co zrobiła każda z nich i dlaczego którąś pominięto.

Reguły działają, gdy TOWER Playground jest otwarty. Do wszystkiego, co wykracza poza to, na przykład wiadomości na telefon, usługi internetowej czy własnej logiki, służy [Flows](#flows).

## Flows

Node-RED, znany edytor, w którym łączy się bloki w przepływy, jest częścią aplikacji. Włącz go tutaj; za pierwszym razem trwa to do minuty i zajmuje około 250 MB na dysku.

- Wszystko, co mówią Twoje węzły, przychodzi blokiem **mqtt in**, a to, co mają zrobić, wychodzi blokiem **mqtt out**. Pierwszy przepływ pokazuje, jak to działa.
- Więcej przykładów na początek jest w menu edytora: **Import**, **Examples**, **tower-playground**.
- Naciśnij **Deploy**, aby Twoje zmiany zaczęły działać.
- Przepływ może mieć własną stronę z wykresami i przyciskami: to **Dashboard** u góry.

Przepływy działają tak długo jak aplikacja, niezależnie od otwartej strony.

## Historia

Wszystko, co węzły mierzą i raportują, jest przechowywane na tym komputerze. Wybierz czas i węzły do porównania; każda wielkość ma swój wykres z linią dla każdego węzła.

![Wykres pięciu węzłów na stronie Historia](img/history.pl.webp)

- Wskaż wykres, aby odczytać wartości z jednej chwili.
- Przeciągnij wykres, aby przesunąć go w czasie, aż do początku historii. **Teraz** przywraca bieżący widok.
- Powiększaj gestem albo kółkiem myszy, trzymając Ctrl (na Macu ⌘). Przeciągnij z klawiszem Shift, aby wybrać fragment.
- Strzałki w rogu powiększają wykres na całe okno; Esc go zamyka.
- Kliknij **min.**, **śr.** lub **maks.**, aby narysować tę wartość jako linię.
- Z klawiatury: strzałki odczytują wartości, `+` i `-` zmieniają powiększenie, Shift ze strzałką przesuwa, `0` wraca.
- **Sygnał**, ostatni wykres, mówi, jak mocno bramka słyszała każdy węzeł: zajrzyj tam, gdy linia ma przerwy.
- **Zdarzenia** pokazują, co się wydarzyło, dzień po dniu.
- **Eksportuj** zapisuje to, co widać, albo wszystko, jako plik CSV do arkusza kalkulacyjnego.

To, jak długo przechowywana jest historia, określisz w [Ustawieniach](#ustawienia).

## Wiadomości

Podstawą tego wszystkiego jest MQTT, wspólny język automatyki domowej: każda wartość ma swój **temat** i może ją odczytać każdy program, który ten temat zna. Ta strona pokazuje wiadomości na bieżąco.

![Wiadomości na bieżąco](img/messages.pl.webp)

- Filtruj według słów, nazwy węzła albo filtrem MQTT, na przykład `nodes/+/state/#`.
- **Przypnij** temat, aby jego ostatnia wiadomość została u góry.
- **Nowa wiadomość** publikuje jedną: wartość wysłana do tematu, który zawiera `set`, na przykład `tower/nodes/0x0000ab14/set/power-relay`, zmienia ją na węźle.
- **Szum radiowy** dodaje to, co bramka mierzy w swoim kanale dwa razy na sekundę. Jest wyłączony, aby dało się czytać resztę.
- **Eksportuj** zapisuje to, co widać, do pliku w folderze Pobrane.

## Urządzenia

Płytki TOWER podłączone do tego komputera. Każda mówi, czym jest i czego teraz potrzebuje: firmware'u, aktualizacji albo bramki, z którą można ją sparować. Duży przycisk to następny krok; pozostałe są pod kropkami.

![Dwa Radio Dongle i dwa Core Module](img/devices.pl.webp)

**Zmiana firmware'u** trwa do minuty. Węzeł zachowuje parowanie i ustawienia. Firmware jest dostarczany z aplikacją, więc zawsze do siebie pasują. Radio Dongle aktualizuje się tak samo: bramka zatrzymuje się na tę minutę, a Twoje węzły pozostają z nią sparowane. Aby zainstalować firmware zbudowany samodzielnie za pomocą [SDK](https://github.com/hardwario/tower/blob/main/docs/firmware/sdk.md), wybierz **Własny plik** pod listą.

### Pierwszy Core Module

Pierwszy Core Module (r1) ma dwa przyciski i własne gniazdo USB. Aplikacja sama przygotowuje go na nowy firmware. Tylko gdy działa na nim coś innego niż firmware TOWER, zrób to ręcznie: przytrzymaj **BOOT**, naciśnij i puść **RESET**, puść **BOOT**.

### Gdy płytki nie ma na liście

- Spróbuj innego kabla: wiele kabli tylko ładuje.
- W systemie Linux Twój użytkownik musi należeć do grupy `dialout`, a Core Module r1 potrzebuje reguły udev.
- W systemie Windows bootloader Core Module r1 potrzebuje sterownika WinUSB; zainstaluje go program Zadig.

## Konsola

To, co ma do powiedzenia płytka na USB: u góry jej dziennik na żywo, na dole wiersz poleceń. Zajrzyj tutaj, gdy płytka nie robi tego, co powinna, albo gdy piszesz własny firmware.

![Konsola przycisku](img/console.pl.webp)

- **Tab** uzupełnia polecenie, strzałka w górę przywraca to, co wysłano.
- **Uruchom ponownie** pokazuje start płytki od pierwszego wiersza.
- Bramka działa dalej, także gdy jej konsola jest otwarta.

## Integracje

Jak inne programy korzystają z Twoich węzłów:

- **Broker MQTT**: adres dla każdego programu, który obsługuje MQTT, i tematy każdego węzła gotowe do skopiowania. Broker działa też bez Radio Dongle, na przykład dla TOWER Bridge.
- **Home Assistant**: połącz go z brokerem, a sam znajdzie Twoje węzły, także te, które dodasz później. Na innym komputerze potrzebuje brokera otwartego dla sieci i adresu tego komputera, który strona wtedy podaje.
- **Asystenci AI**: Claude i inni mogą zajrzeć do Twojej sieci, a za Twoją zgodą także ją zmieniać. Wtedy wystarczy powiedzieć, czego chcesz: *„Gdy po zmroku ktoś przejdzie przez przedpokój, włącz światło na pięć minut”* staje się [regułą](#reguły).

Na początku mogą się łączyć tylko programy na tym komputerze. Aby wpuścić inne, zmień **Kto może połączyć się z brokerem** w [Ustawieniach](#ustawienia).

## Ustawienia

- **Bramka**: Radio Dongle w tym komputerze albo bramka, która działa gdzie indziej (`tower gateway`), a aplikacja tylko się z nią łączy.
- **Kto może połączyć się z brokerem**: ten komputer albo cała sieć. W sieci broker wymaga logowania, a jeśli wiadomości mają być szyfrowane, także certyfikatu.
- **Powiadomienia**: o czym system Cię powiadamia, gdy pracujesz w innym oknie.
- **Historia i wiadomości**: jak długo są przechowywane i gdzie.
- **Uruchamiaj przy logowaniu**: aplikacja uruchamia się razem z komputerem. Bez tego bramka, reguły i historia czekają, aż ją otworzysz.
- **Sprawdzaj aktualizacje**: raz dziennie. Dostaniesz link; nic nie instaluje się samo.

### Z klawiatury

**⌘1** do **⌘9** otwierają strony w kolejności menu, **⌘,** otwiera ustawienia; w systemach Windows i Linux zamiast tego przytrzymaj **Ctrl**. **F1** otwiera rozdział tej instrukcji o stronie, na której jesteś. Gdy piszesz w edytorze Flows, klawisze należą do niego.

## Gdy coś nie działa

| Co widzisz | Co zrobić |
|---|---|
| Bramka nie jest online | Czy Radio Dongle jest podłączony? [Pulpit](#pulpit) mówi, czego potrzebuje. |
| Radio Dongle jest używany przez inny program | Zamknij `tower gateway`, `tower console` albo terminal, który go używa. Aplikacja sama spróbuje ponownie. |
| Dioda LED szybko miga, potem przestaje i nic nie jest sparowane | Czas minął, bramka jest za daleko albo płytki nie są w tym samym paśmie radiowym. Spróbuj ponownie bliżej. |
| Dioda LED nie miga szybko | Nowa płytka nie ma jeszcze firmware'u: zainstaluj go w [Urządzeniach](#urządzenia). W innym przypadku węzeł jest już sparowany, a jego bramka odpowiada. Najpierw usuń go tam, a potem jeszcze raz przytrzymaj przycisk. Jeśli tamtej bramki już nie ma: uruchom węzeł ponownie, naciśnij przycisk w ciągu 3 sekund od krótkiego błysku diody LED i puść go, gdy dioda zacznie migać. |
| Węzeł milczy | Naciśnij jego przycisk: sprawny węzeł od razu wyśle raport. Jeśli tego nie zrobi, ma rozładowane baterie albo bramka jest poza zasięgiem: **O węźle** na jego stronie pokazuje, jak zmieniał się sygnał. Gdy jest podłączony do USB, jego [Konsola](#konsola) mówi, czy bramka mu odpowiada. |
| Nie udało się uruchomić brokera MQTT | Jego portu używa inny program, często Mosquitto. Zamknij go albo zmień **Port** w [Ustawieniach](#ustawienia), w części **Więcej**. |
| Wartość nie zmienia się od razu | Węzeł śpi do następnego raportu. Naciśnij jego przycisk. |
| Płytka „z innej wersji” | Zainstaluj w [Urządzeniach](#urządzenia) firmware, który należy do tej aplikacji. |

## Słowniczek

- **Węzeł**: płytka, która mierzy lub przełącza i komunikuje się przez radio.
- **Bramka**: Radio Dongle, który łączy węzły z tym komputerem.
- **Parowanie**: sposób, w jaki węzeł i bramka uzgadniają klucz, którego będą używać.
- **Firmware**: program w płytce. Decyduje o tym, czym płytka jest.
- **Broker**: poczta dla MQTT; programy wysyłają do niego wiadomości i proszą o te, które chcą dostawać. Ta aplikacja ma go w sobie.
- **Temat**: adres wiadomości, na przykład `tower/nodes/0x0000ab12/state/humidity`.
- **Raport**: to, co wysyła węzeł. Gdy wartość zmieni się wystarczająco, a także regularnie, co 15 minut, jeśli tego nie zmienisz.
