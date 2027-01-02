# TOWER Playground

## Erste Schritte

TOWER ist ein Baukasten aus kleinen Boards, die messen, schalten und per Funk miteinander sprechen. Für den Anfang genügen zwei davon:

- Der **Radio Dongle**, ein USB-Stick, ist das **Gateway**. Er bleibt in diesem Computer und hört alles, was die anderen melden.
- Ein **Core Module** ist ein **Knoten**: ein Thermometer, ein Taster, ein Bewegungsmelder, ein Schalter. Es läuft mit Batterien und braucht ein Kabel nur für seine Firmware.

Bis zu Ihren ersten Werten dauert es wenige Minuten:

1. Stecken Sie den Radio Dongle in einen USB-Anschluss und öffnen Sie [Geräte](#geräte). Wenn das Board meldet, dass es auf Firmware wartet, klicken Sie auf **Gateway installieren**. Sobald es läuft, steht unten im Menü **Gateway online**.
2. Schließen Sie das Core Module an und klicken Sie auf **Firmware wählen**. Was es sein soll, hängt von den Modulen ab, die Sie darauf stecken; die App sagt, welche Firmware was braucht.
3. Klicken Sie auf **Koppeln**, geben Sie dem Knoten einen Namen und bestätigen Sie. Die beiden vereinbaren einen eigenen Schlüssel, sodass niemand sonst in Ihrem Netzwerk etwas lesen oder senden kann.

![Ein Core Module und was es sein kann](img/firmware.de.webp)

Der Knoten erscheint auf dem [Dashboard](#dashboard) mit seinen ersten Werten. Ziehen Sie ihn ab, geben Sie ihm Batterien und bringen Sie ihn an seinen Platz.

Noch keine Boards? **Demo ausprobieren** auf dem [Dashboard](#dashboard) zeigt die App mit einem kleinen Zuhause aus simulierten Knoten.

> In den USA und in Kanada verwendet TOWER ein anderes Frequenzband, 915 MHz. Ändern Sie es, bevor Sie den ersten Knoten koppeln: Öffnen Sie unter [Knoten](#knoten) das **Gateway** und wählen Sie **Frequenzband ändern**. Ein Knoten erhält das Frequenzband, wenn Sie ihn zum ersten Mal per Kabel koppeln.

## Dashboard

Jeder Knoten hat hier eine Karte: wie es ihm geht, was er gerade misst, mit einer Linie der letzten Stunden, und was sich schalten lässt. Sie müssen nichts einrichten; ein Knoten, den Sie koppeln, bekommt seine Karte von selbst.

![Das Dashboard mit fünf Knoten](img/dashboard.de.webp)

- Die Stunden oben geben an, wie weit die kleinen Diagramme zurückreichen. Am ersten Tag wachsen sie mit dem, was gemessen wurde.
- Alle Diagramme bewegen sich gemeinsam: Ziehen Sie an einem, um weiter zurückzublicken, und klicken Sie auf **Jetzt**, um zurückzukehren. Mehr dazu steht unter [Verlauf](#verlauf).
- Die Pfeile unter einem Diagramm vergrößern es auf das ganze Fenster.
- Ein Klick auf den Namen öffnet die Seite des [Knotens](#knoten).
- **Anordnen** bringt die Karten in die gewünschte Reihenfolge und blendet die aus, die Sie nicht brauchen.
- Ein Punkt am Symbol zeigt, wie es dem Knoten geht: Bei Grün meldet er sich, wie er soll, bei Gelb sind zwei regelmäßige Meldungen ausgeblieben, bei Rot vier. Bei Grau hat er sich seit dem Start des Gateways nicht gemeldet: Bis er es tut, sind seine Werte die letzten aus dem [Verlauf](#verlauf).

Unter den Karten steht, was zuletzt passiert ist: Tasten, Bewegung, ein gedrehtes Board.

## Knoten

Die Liste mit dem Gateway und seinen Knoten. Ein Klick auf eine Zeile öffnet sie.

![Die Liste mit dem Gateway und seinen Knoten](img/nodes.de.webp)

### Einen Knoten per Funk koppeln

Das Kabel braucht ein Knoten nur für seine Firmware, die ein neues Board unter [Geräte](#geräte) erhält. Zum Beitreten braucht er es nicht:

1. Klicken Sie auf **Knoten koppeln**. Das Gateway nimmt zwei Minuten lang einen neuen Knoten an.
2. Halten Sie die Taste am Core Module **5 Sekunden** lang gedrückt, bis seine LED schnell blinkt. Wann Sie loslassen, spielt keine Rolle.
3. Die LED leuchtet 2 Sekunden lang: Der Knoten ist gekoppelt. Geben Sie ihm einen Namen.

![Die drei Schritte des Koppelns](img/pairing.de.webp)

Koppeln Sie an einem Ort, dem Sie vertrauen: Solange das Gateway wartet, nimmt es jeden Knoten an, der fragt. Ein Knoten, der schon in der Liste ist, muss zuerst entfernt werden.

### Die Seite eines Knotens

- **Übersicht**: seine Werte, die Steuerung, ein Diagramm, was an ihm passiert ist und wann ein Relais eingeschaltet war.
- **Einstellungen**: wie oft er misst, was eine Meldung wert ist, wie sich seine Taste verhält. Sie sind im Knoten gespeichert.
- **Befehle**: seine Befehlszeile, per Funk. `help` listet auf, was er kennt.
- **Info**: seine Adresse und Firmware, ein neuer Schlüssel, das Entfernen.

![Die Seite eines Knotens](img/node.de.webp)

### Das Programm des Thermostats

Im Modus **Programm** folgt ein Thermostat einem Wochenplan, den er gespeichert hat. Unter **Befehle** gibt `thermostat program` ihn aus, und `thermostat point workdays 6:30 21` stellt an Arbeitstagen ab halb sieben 21 °C ein. Eine Temperatur, die Sie von Hand einstellen, gilt, bis das Programm sie ändert.

### Warum eine Änderung eine Weile dauert

Ein Knoten mit Batterien schläft zwischen seinen Meldungen und hört nach jeder einen Moment lang zu. Eine Änderung wartet deshalb auf ihn, höchstens 15 Minuten. Ein kurzer Druck auf die Taste des Knotens bringt ihn dazu, sich sofort zu melden. Ein Knoten am Netzteil, zum Beispiel ein Relais, hört immer zu und übernimmt eine Änderung sofort.

## Regeln

Eine Regel sagt, was von selbst passieren soll: **Wenn** etwas eintritt, **nur falls** etwas gilt, **dann** tu dies.

![Die Liste der Regeln](img/rules.de.webp)

- **Wenn** kann ein Ereignis sein (ein Tastendruck, Bewegung), ein Wert, der über eine Grenze steigt oder unter sie fällt, eine Änderung, ein Knoten, der sich nicht mehr meldet, oder eine Uhrzeit.
- **Nur falls** ist freiwillig: eine Uhrzeit oder der Wert eines beliebigen Knotens. Alle Bedingungen müssen erfüllt sein.
- **Dann** ist ein Schritt oder mehrere: etwas an einem Knoten einstellen, warten oder Sie benachrichtigen. „Ein, 5 Minuten warten, aus“ bei Bewegung lässt ein Licht noch 5 Minuten nach der *letzten* Bewegung an.

Unter **Genauer** können Sie verlangen, dass ein Wert eine Zeit lang jenseits der Grenze bleibt und dass die Regel nicht zu oft läuft.

Die Vorschläge für eine neue Regel passen zu den Knoten, die Sie haben. **Jetzt ausführen** im Menü einer Regel probiert aus, was sie tut, egal was ihre Bedingungen sagen. Das Protokoll unter den Regeln zeigt, was jede getan hat und warum eine ausgelassen wurde.

Regeln laufen, solange TOWER Playground geöffnet ist. Für alles Weitere, etwa eine Nachricht an ein Telefon, einen Webdienst oder Ihre eigene Logik, gibt es [Flows](#flows).

## Flows

Node-RED, der bekannte Editor, in dem man Blöcke zu Flows verbindet, ist in der App enthalten. Schalten Sie ihn hier ein; beim ersten Mal dauert das bis zu einer Minute und belegt etwa 250 MB auf dem Datenträger.

- Alles, was Ihre Knoten melden, kommt mit einem Block **mqtt in** herein, und was sie tun sollen, geht mit **mqtt out** hinaus. Der erste Flow zeigt, wie.
- Im Menü des Editors gibt es mehr für den Anfang: **Import**, **Beispiele**, **tower-playground**.
- Klicken Sie auf **Übernahme (deploy)**, damit Ihre Änderungen laufen.
- Ein Flow kann eine eigene Seite mit Diagrammen und Schaltflächen haben: Das ist das **Dashboard** oben.

Flows laufen so lange wie die App, egal welche Seite geöffnet ist.

## Verlauf

Alles, was die Knoten messen und melden, wird auf diesem Computer aufbewahrt. Wählen Sie den Zeitraum und die Knoten, die Sie vergleichen möchten; jede Messgröße hat ihr Diagramm mit einer Linie für jeden Knoten.

![Ein Diagramm mit fünf Knoten auf der Seite Verlauf](img/history.de.webp)

- Zeigen Sie auf ein Diagramm, um die Werte eines Augenblicks zu lesen.
- Ziehen Sie ein Diagramm, um es in der Zeit zu verschieben, bis dorthin, wo der Verlauf beginnt. **Jetzt** bringt Sie zurück.
- Zoomen Sie mit zwei Fingern oder mit dem Mausrad, während Sie Strg gedrückt halten (⌘ auf dem Mac). Ziehen mit Umschalt wählt einen Bereich.
- Die Pfeile in der Ecke vergrößern ein Diagramm auf das ganze Fenster; Esc schließt es.
- Klicken Sie auf **Min.**, **Ø** oder **Max.**, um es als Linie zu zeichnen.
- Mit der Tastatur: Die Pfeiltasten lesen die Werte, `+` und `-` zoomen, Umschalt mit einer Pfeiltaste verschiebt, `0` kehrt zurück.
- **Signal**, das letzte Diagramm, zeigt, wie stark das Gateway jeden Knoten gehört hat: Sehen Sie dort nach, wenn eine Linie Lücken hat.
- **Ereignisse** listet Tag für Tag auf, was passiert ist.
- **Exportieren** speichert das Angezeigte oder alles als CSV-Datei für eine Tabellenkalkulation.

Wie lange der Verlauf aufbewahrt wird, steht in den [Einstellungen](#einstellungen).

## Nachrichten

Unter all dem liegt MQTT, die gemeinsame Sprache der Hausautomation: Jeder Wert hat ein **Topic**, und jedes Programm, das dieses Topic kennt, kann ihn lesen. Diese Seite zeigt die Nachrichten, während sie durchlaufen.

![Durchlaufende Nachrichten](img/messages.de.webp)

- Filtern Sie nach Wörtern, nach dem Namen eines Knotens oder mit einem MQTT-Filter wie `nodes/+/state/#`.
- **Anheften** hält die letzte Nachricht eines Topics oben fest.
- **Neue Nachricht** veröffentlicht eine: Ein Wert an ein Topic mit `set` darin, zum Beispiel `tower/nodes/0x0000ab14/set/power-relay`, ändert ihn am Knoten.
- **Funkrauschen** fügt hinzu, was das Gateway zweimal pro Sekunde auf seinem Kanal misst. Es ist ausgeschaltet, damit sich der Rest lesen lässt.
- **Exportieren** schreibt das Angezeigte in eine Datei in Ihrem Ordner Downloads.

## Geräte

Die TOWER-Boards, die an diesem Computer stecken. Jedes zeigt, was es ist und was es als Nächstes braucht: Firmware, ein Update oder ein Gateway zum Koppeln. Die große Schaltfläche ist der nächste Schritt; die anderen Schritte liegen hinter den Punkten.

![Zwei Radio Dongles und zwei Core Module](img/devices.de.webp)

**Die Firmware zu ändern** dauert bis zu einer Minute. Ein Knoten behält seine Kopplung und seine Einstellungen. Die Firmware ist in der App enthalten, deshalb passen beide immer zusammen. Der Radio Dongle wird genauso aktualisiert: Das Gateway pausiert diese Minute lang, und Ihre Knoten bleiben mit ihm gekoppelt. Um Firmware zu installieren, die Sie selbst mit dem [SDK](https://github.com/hardwario/tower/blob/main/docs/firmware/sdk.md) gebaut haben, wählen Sie **Eigene Datei** unter der Liste.

### Das erste Core Module

Das erste Core Module (r1) hat zwei Tasten und einen eigenen USB-Anschluss. Die App bereitet es selbst auf neue Firmware vor. Nur wenn darauf etwas anderes als TOWER-Firmware läuft, tun Sie es von Hand: Halten Sie **BOOT** gedrückt, drücken Sie **RESET** und lassen Sie es los, dann lassen Sie **BOOT** los.

### Wenn ein Board nicht in der Liste ist

- Probieren Sie ein anderes Kabel: Viele laden nur.
- Unter Linux muss Ihr Benutzer in der Gruppe `dialout` sein, und ein Core Module r1 braucht eine udev-Regel.
- Unter Windows braucht ein Core Module r1 den WinUSB-Treiber für seinen Bootloader; das Programm Zadig installiert ihn.

## Konsole

Was ein Board am USB zu sagen hat: oben sein laufendes Protokoll, unten seine Befehlszeile. Hier sehen Sie nach, wenn ein Board nicht tut, was es soll, oder wenn Sie eigene Firmware schreiben.

![Die Konsole eines Tasters](img/console.de.webp)

- **Tab** vervollständigt einen Befehl, der Pfeil nach oben holt zurück, was Sie gesendet haben.
- **Neu starten** zeigt den Start des Boards ab der ersten Zeile.
- Das Gateway arbeitet weiter, während seine Konsole geöffnet ist.

## Anbindung

Wie andere Programme Ihre Knoten verwenden:

- **MQTT-Broker**: die Adresse für jedes Programm, das MQTT spricht, und die Topics jedes Knotens zum Kopieren. Der Broker läuft auch ohne Radio Dongle, zum Beispiel für TOWER Bridge.
- **Home Assistant**: Verbinden Sie ihn mit dem Broker, dann findet er Ihre Knoten von selbst, auch die, die Sie später hinzufügen. Läuft er auf einem anderen Computer, muss der Broker für das Netzwerk geöffnet sein, und er braucht die Adresse dieses Computers, die dann auf der Seite steht.
- **KI-Assistenten**: Claude und andere können Ihr Netzwerk ansehen und es mit Ihrer Erlaubnis ändern. Dann sagen Sie einfach, was Sie möchten: Aus *„Wenn sich nach Einbruch der Dunkelheit jemand im Flur bewegt, schalte das Licht für fünf Minuten ein“* wird eine [Regel](#regeln).

Am Anfang können sich nur Programme auf diesem Computer verbinden. Um andere zuzulassen, ändern Sie **Wer sich mit dem Broker verbinden darf** in den [Einstellungen](#einstellungen).

## Einstellungen

- **Gateway**: der Radio Dongle in diesem Computer oder ein Gateway, das anderswo läuft (`tower gateway`) und mit dem sich diese App dann nur verbindet.
- **Wer sich mit dem Broker verbinden darf**: dieser Computer oder das Netzwerk. Im Netzwerk braucht der Broker eine Anmeldung, und ein Zertifikat, wenn die Nachrichten verschlüsselt sein sollen.
- **Benachrichtigungen**: worüber das System Sie informiert, während Sie in einem anderen Fenster arbeiten.
- **Verlauf und Nachrichten**: wie lange sie aufbewahrt werden und wo.
- **Bei Anmeldung öffnen**: Die App startet mit dem Computer. Sonst warten Gateway, Regeln und Verlauf, bis Sie die App öffnen.
- **Nach Updates suchen**: einmal täglich. Sie erhalten einen Link; nichts wird von selbst installiert.

### Mit der Tastatur

**⌘1** bis **⌘9** öffnen die Seiten in der Reihenfolge des Menüs, **⌘,** öffnet die Einstellungen; unter Windows und Linux halten Sie stattdessen **Strg** gedrückt. **F1** öffnet das Kapitel dieses Handbuchs zu der Seite, auf der Sie sind. Während Sie im Editor von Flows schreiben, gehören die Tasten ihm.

## Wenn etwas nicht funktioniert

| Was Sie sehen | Was Sie tun können |
|---|---|
| Das Gateway ist nicht online | Ist der Radio Dongle eingesteckt? Das [Dashboard](#dashboard) zeigt, was er braucht. |
| Ein anderes Programm belegt den Radio Dongle | Schließen Sie `tower gateway`, `tower console` oder ein Terminal, das ihn geöffnet hat. Die App versucht es von selbst erneut. |
| Die LED blinkt schnell, hört dann auf, und nichts ist gekoppelt | Die Zeit war um, das Gateway ist zu weit weg, oder die beiden Boards sind nicht auf demselben Frequenzband. Versuchen Sie es näher am Gateway erneut. |
| Die LED blinkt nicht schnell | Ein neues Board hat noch keine Firmware: Installieren Sie sie unter [Geräte](#geräte). Sonst ist der Knoten schon gekoppelt, und sein Gateway antwortet. Entfernen Sie ihn zuerst dort und halten Sie dann die Taste erneut gedrückt. Gibt es dieses Gateway nicht mehr: Starten Sie den Knoten neu, drücken Sie die Taste innerhalb von 3 Sekunden nach dem kurzen Blinken seiner LED und lassen Sie los, wenn die LED blinkt. |
| Ein Knoten ist stumm | Drücken Sie seine Taste: Ein Knoten, der funktioniert, meldet sich sofort. Wenn nicht, sind seine Batterien leer, oder das Gateway ist außer Reichweite: **Info** auf seiner Seite zeigt, wie sich sein Signal entwickelt hat. Am USB zeigt seine [Konsole](#konsole), ob das Gateway ihm antwortet. |
| Der MQTT-Broker konnte nicht starten | Ein anderes Programm verwendet seinen Port, oft Mosquitto. Beenden Sie es oder ändern Sie den **Port** in den [Einstellungen](#einstellungen), unter **Mehr**. |
| Ein Wert ändert sich nicht sofort | Der Knoten schläft bis zu seiner nächsten Meldung. Drücken Sie kurz seine Taste. |
| Ein Board „aus einer anderen Version“ | Installieren Sie unter [Geräte](#geräte) die Firmware, die zu dieser App gehört. |

## Glossar

- **Knoten**: ein Board, das misst oder schaltet und per Funk spricht.
- **Gateway**: der Radio Dongle, der die Knoten mit diesem Computer verbindet.
- **Koppeln**: wie ein Knoten und ein Gateway den Schlüssel vereinbaren, den sie verwenden.
- **Firmware**: das Programm in einem Board. Es entscheidet, was das Board ist.
- **Broker**: das Postamt von MQTT; Programme senden ihm Nachrichten und fordern die an, die sie haben möchten. Diese App hat einen eingebaut.
- **Topic**: die Adresse einer Nachricht, zum Beispiel `tower/nodes/0x0000ab12/state/humidity`.
- **Meldung**: was ein Knoten sendet, wenn sich ein Wert deutlich genug ändert, und außerdem regelmäßig, alle 15 Minuten, solange Sie nichts anderes einstellen.
