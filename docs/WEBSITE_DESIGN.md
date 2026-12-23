# Calotype — Website `calotype.xyz`

Die Website ist in Etch Studio gebaut (nicht in diesem Repository) und wird über Cloudflare
ausgeliefert. Diese Seite beschreibt die Gestaltungslinie, damit App, Plugin und Website
zusammenpassen.

## Gestaltungslinie „Negativ und Abzug“

- **Ton:** du-Form, nüchtern, keine Werbefloskeln. Schwache Messwerte stehen neben den guten.
- **Farben:** warmes Fast-Schwarz als Grund, papierweißer Text, Bernstein (`#E6A23C`) nur für
  Markierungen und den einen Hauptbutton.
- **Schrift:** Overused Grotesk für Text und Überschriften, JetBrains Mono für Werte, Dateinamen
  und Beschriftungen. Beide OFL, selbst gehostet.
- **Form:** Haarlinien statt Karten, linksbündiges Raster, eckige Buttons mit Mono-Beschriftung.
- **Leitmotiv:** Negativ und Abzug. Die Kalotypie macht aus einem Papiernegativ einen Abzug, darum
  steht im Einstieg ein echtes Negativ neben seinem Abzug, mit einem Regler dazwischen. Das Logo
  (halb heller, halb dunkler Kreis) ist zugleich der Griff dieses Reglers.
- **Bilder:** Nur freigegebene Fotos: eigene, CC0 oder gemeinfrei, immer mit Urheber, Jahr und
  Quelle unter dem Bild. Im Moment sind das historische Aufnahmen aus dem Cleveland Museum of Art
  (CC0) und Farbdias von Russell Lee aus der Library of Congress (gemeinfrei). Keine Stockfotos,
  keine erzeugten Bilder, keine gezeichneten Motive. Echte Hochzeits- oder Kundenfotos erst mit
  Freigabe der Abgebildeten.
- **Angenäherte Bilder:** Was nicht aus Lightroom oder Calotype kommt (Looks, Nachher-Bild,
  Masken), steht mit diesem Hinweis unter dem Bild. Gesichter und Körper werden nicht verändert,
  gezeigt werden nur Farbe, Licht und Maskenflächen.
- **Bewegung:** Drei Motive, jedes läuft einmal, wenn der Abschnitt ins Bild kommt.
  - *Text:* Überschriften und Messwerte steigen Zeile für Zeile auf. Die große Aussage unter dem
    Einstieg wird beim Scrollen Wort für Wort kräftiger, wie ein Abzug im Entwickler.
  - *Foto:* Große Fotos entwickeln sich, von blass und bräunlich zu ihren eigenen Farben, mit einer
    weichen Kante von oben nach unten.
  - *Funktion:* Der Regler im Einstieg fährt auf, der Kontaktbogen wird „bearbeitet“, die XMP-Zeilen
    werden geschrieben, das schiefe Foto richtet sich auf, Looks blenden über, Antworten gleiten auf.

  Fließtext, Tabellen und Bedienelemente bewegen sich nicht. Was beim Laden schon zu sehen ist,
  verschwindet nicht noch einmal. Mit reduzierter Bewegung, ohne Skript und beim Drucken ist sofort
  alles da.

## Seiten

| Pfad | Inhalt |
|---|---|
| `/`, `/de/` | Startseite EN / DE, Abschnitte siehe unten |
| `/research/`, `/de/research/` | Die Paper hinter Calotype mit direkten Links (arXiv, DOI), Status genutzt / geplant / getestet |
| `/legal-notice/`, `/privacy/`, `/de/impressum/`, `/de/datenschutz/` | Rechtliches; keine Cookies, Statistik mit Cloudflare Web Analytics, Schriften und eigene Skripte lokal |

Abschnitte der Startseite in dieser Reihenfolge, der Name ist die CSS-Klasse:

`opener` Negativ und Abzug · `gist` worum es geht · `edit` Bearbeiten mit Kontaktbogen · `xmp`
Regler statt Pixel · `lookroom` achtzehn Looks · `bins` Sortieren · `maskroom` Retusche mit
KI-Masken · `level` Begradigen · `readings` Messwerte · `course` Ablauf · `versus` Alternativen ·
`sources` Forschung · `ask` Fragen · `ahead` Roadmap · `closing` Ausprobieren

## Aufbau in Etch Studio

- Projekt „Calotype“. Speichern ändert die Website nicht, erst ein Deploy veröffentlicht sie.
- Kopf- und Fußzeile sind die Komponenten `MastheadDe` / `ColophonDe` und `MastheadEn` /
  `ColophonEn`, eingebunden in den Vorlagen „Layout DE“ und „Layout EN“.
- Die Statistik ist die Komponente `Statistics` in denselben Vorlagen. Sie lädt das Skript von
  Cloudflare Web Analytics (keine Cookies, kein Speicher im Browser), außer der Browser sendet
  „Do Not Track“ oder „Global Privacy Control“. Ein Banner gibt es nicht. Ein Dienst, der Cookies
  setzt oder Besucher wiedererkennt, braucht vorher eine Einwilligung und neue Datenschutzseiten.
- Der Inhalt jeder Startseite liegt in einem Block `.darkroom`. Die Klassen darunter folgen dem
  Muster `abschnitt__teil`.
- Bilder liegen in der Sammlung „Redesign Dezember 2026“, mit englischen Alternativtexten in der
  Mediathek und deutschen auf der deutschen Seite.

## Auslieferung über Cloudflare

- Eine Content Security Policy lässt nur eigene Dateien und Cloudflare Web Analytics zu. Neue
  fremde Dienste (Video, externes Formular, Schrift, Skript) bleiben blockiert, bis ihre Adresse in
  der Regel „Security headers“ (Rules, Response Header Transform) steht. Vorher prüfen, ob die
  Datenschutzseiten noch stimmen.
- Browser behalten Bilder einen Tag, Schriften 30 Tage, CSS mit Versionsnummer ein Jahr. Ein Bild,
  das unter gleichem Namen ersetzt wird, kann für wiederkehrende Besucher so lange alt bleiben.
- Von `@calotype.xyz` werden keine Mails verschickt, SPF, DKIM und DMARC lehnen sie ab. Wer das
  ändern will, passt zuerst diese DNS-Einträge an.
- Die Website ist nur über HTTPS erreichbar (HSTS, sechs Monate). Der Bot Fight Mode bleibt aus,
  weil er Cookies setzen kann.

## Regeln für Inhalte

- Zahlen zu Calotype nur aus eigenen Messungen (`tools/eval/`, `tools/lr_e2e/`).
- Andere Werkzeuge werden fair als Alternativen genannt, mit Quelle und Datum der Angaben.
- Geplantes steht unter „Roadmap“ und wird nicht als vorhanden beschrieben.
- Bezahlte Bausteine (Motion+, Hugeicons Pro) nur auf der Website, nie in diesem Repository
  oder in der App.
