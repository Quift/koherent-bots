# E9 — Prioritetskö och puls v2 (samlingskontrakt)

> Filen delas av E9a (prioritetskö), E9b (puls v2) och E9c (relationsradar). Varje delprojekt äger sitt eget `##`-avsnitt. E9a skapar sina avsnitt i grenen `wt/e9a-prio-queue`; vid rebase läggs de avsnitten före detta.

**Case:** `2026-12-10-e9-prio-ko-rangordning-beroenden-och-puls-v2`

---

## E9c Relationsradar — när det är dags att höra av sig

**Gren:** `wt/e9c-relationsradar` · **Repository:** `/home/pierre-emil/src/koherent`
**Beslut (Pierre-Emil 2026-12-10):** radarn bevakar **samtliga** relationstyper (kund, partner, lead, kollega, vän, familj, leverantör).

### 1. Mål

En sensor utan språkmodell som vet när det är dags att höra av sig till en person: återkoppling till dem Pierre-Emil vill göra affärer med, och att hålla kontakten varm med vänner och familj. Sensorn **läser bara**. Den skriver aldrig i personfilerna, skickar aldrig något och har ingen egen schemaläggning.

### 2. Filer

| Fil | Roll |
|---|---|
| `scripts/koherent_relationsradar.py` | Sensorn (endast stdlib). |
| `scripts/relationsradar-defaults.json` | Standardkadens per relation, uteslutna relationer, statusar som hoppas över, antal dagars paus, nyckelord för öppna trådar. |
| `tests/relationsradar/` | `test_relationsradar.py` + fixturfiler i `fixtures/people/`. |
| `~/.local/share/koherent/relationsradar-state.json` | Pulsloggen (enda filen sensorn skriver). |

### 3. Indata

- **Personfiler:** `~/Documents/Pierre-Emil/people/**/*.md` med frontmatter. Filer utan frontmatter eller utan `relation:` (ägarfilerna `pierre-emil`, `solveig`) hoppas över.
- **Waiting-ärenden:** `cases` i `koherent.db` med `status = 'waiting'` (öppnas `mode=ro`). Saknas databasen ger det en varning, inte ett fel.

### 4. Regler

1. **Senaste kontakt** = det senaste datumet som är `<=` idag på en rad i `## Interactions` (`- YYYY-MM-DD: …`, även `- **YYYY-MM-DD …`). Framtida datum (planerade möten) räknas inte. Finns inga sådana rader används frontmatterns `updated` (`kalla: "updated"`; filens ändringsdatum är en svagare signal än en loggad kontakt).
2. **Förfallen**, i fallande prioritet:
   1. `next-touch: YYYY-MM-DD` i frontmattern: förfallen när datumet är `<=` idag, `forfallen_dagar` = idag − next-touch. Ligger datumet framåt är personen inte förfallen, hur länge sedan sist det än är.
   2. `cadence: 14d` (`d`, `w` = 7 dagar, `m` = 30 dagar), eller `cadence: none` för att stänga av personen.
   3. Standard per relation ur `relationsradar-defaults.json`: client 21d, family 21d, friend 30d, Samarbetspartner 30d, professional 30d, colleague 45d, contact 60d, vendor 90d. En sammansatt relation (`Samarbetspartner, vän`) får den kortaste kadensen av de kända delarna.
   Förfallen när `dagar_sedan > kadens` (exakt på kadensen är inte förfallet). `forfallen_dagar` = `dagar_sedan − kadens`.
3. **Uteslutna:** relationerna `adversary` och `pet`, `status: inactive|archived|deceased`, relationer utan standardkadens (varning), ogiltiga `cadence`/`next-touch` (varning, faller tillbaka på standard).
4. **Öppna trådar** (en person kan vara både förfallen och ha en öppen tråd). Signaltyper i `signaler`:
   - `waiting_arende`: personens `name` (versaler och diakritiska tecken ignoreras, hela ord) finns i `status_detail` på ett waiting-ärende.
   - `waiting_arende_lank`: personfilen länkar `[[planning/cases/<id>]]` till ett waiting-ärende.
   - `text`: en rad om `faktur…` eller `offert…` under `## Context`, `## Interactions`, `## Notes` m.fl. Rubrikblocket under H1 (Role/Relation) och `## Active Cases & Projects` räknas inte.
   Signalen är medvetet enkel: den vet inte att en faktura sedan betalats. Agenten kontrollerar det innan den skriver (se §6).

### 5. Utskrift

Deterministisk JSON utan tidsstämplar. Samma indata ger samma bytes.

```json
{
  "wakeAgent": true,
  "forfallna": [
    {"slug": "…", "namn": "…", "relation": "client", "organisation": "…",
     "senaste_kontakt": "2026-05-25", "kalla": "interactions", "dagar_sedan": 199,
     "kadens_dagar": 21, "kadens_kalla": "standard", "next_touch": null,
     "forfallen_dagar": 178, "fil": "/…/people/alexander-hubel.md"}
  ],
  "oppna_tradar": [
    {"slug": "…", "…": "samma basfält", "signaler": [{"typ": "waiting_arende", "arende": "<case-id>", "status_detail": "…"}]}
  ],
  "kvar_till_nasta_korning": {"forfallna": 25, "oppna_tradar": 0},
  "varningar": ["…"]
}
```

- `forfallna` sorteras på `forfallen_dagar` (störst först), därefter `slug`. `oppna_tradar` sorteras på `dagar_sedan` (störst först), därefter `slug`.
- `kadens_kalla` är `frontmatter`, `standard` eller `next-touch`. `kvar_till_nasta_korning` och `varningar` finns bara när de behövs.
- Finns inget nytt skrivs exakt `{"wakeAgent": false}`.

**Pulslogg.** Sensorn skriver varje person den tar upp (datum) i `relationsradar-state.json` (`{"version":1,"surfaced":{"<slug>":"YYYY-MM-DD"}}`). En person i loggen tas inte upp igen förrän 7 dagar gått (`suppress_days`), varken som förfallen eller som öppen tråd. Loggen skrivs atomiskt. En trasig logg behandlas som tom (varning).

**Tak per körning.** Högst 5 förfallna och 5 öppna trådar tas upp (`--max-forfallna`, `--max-tradar`). Bara de som tas upp loggas, så resten kommer nästa körning. Det är avsiktligt: första körningen mot de riktiga filerna ger en lång kö av gammal skuld (se bilaga A), och agenten ska inte översvämma Hermes inkorg.

**Flaggor.** `--people-dir`, `--db`, `--state`, `--defaults`, `--today YYYY-MM-DD`, `--dry-run` (skriv inte pulsloggen), `--max-forfallna N`, `--max-tradar N`.

### 6. Så använder agenten som väcks utskriften

Agenten (profil `projektledare`) väcks bara när `wakeAgent` är `true`. Den får JSON-utskriften som indata och gör, per person i `forfallna` och `oppna_tradar` (högst 1 avbrott per pulsrunda, resten batchas i samma inkorgsmeddelande):

1. **Läs sammanhanget** i personfilen (`fil`) och länkade ärenden, och sök i Gmail efter senaste tråden med personen. För `oppna_tradar` ska den kontrollera att tråden verkligen fortfarande är öppen (är fakturan betald, har offerten fått svar?). Är den löst: hoppa över personen och nämn det i inkorgsmeddelandet.
2. **Skapa ett Gmail-utkast** (`draft_gmail_message`), ett per person, på personens språk och i Pierre-Emils ton. Ämne och text bygger på sammanhanget (återkoppling på offert, påminnelse om faktura, "hur har du det?" för vän och familj). Agenten **skickar aldrig** (`send_gmail_message` används inte).
3. **Skriv ingenting i personfilen.** En rad i personens `## Interactions` läggs till först när Pierre-Emil själv har skickat (agenten ser det i Gmail Skickat eller får beskedet av Pierre-Emil). Raden har formen `- YYYY-MM-DD: <kort beskrivning>` så att nästa körning ser kontakten och kadensen räknas om. Agenten lägger heller aldrig till `cadence:` eller `next-touch:` i personfiler: förslag om det går som en rad i inkorgsmeddelandet till Pierre-Emil.
4. **Leverera till Hermes inkorg:** ett kort svenskt meddelande per körning. Förfallna först (störst försening överst), sedan öppna trådar. Per person: namn, relation, dagar sedan sist, och länk till utkastet. Max ~10 rader. Ingen Telegram.
5. Gör inget externt, inget som rör pengar och inga nya ärenden (autonomitrappan i `koherent-puls`). Behövs ett beslut öppnas en gate.

Föreslagen agentprompt (`--skill koherent-puls`):

> Relationsradarn har hittat personer att höra av sig till (JSON ovan). Följ kontraktet "E9c Relationsradar" §6 i `contracts/e9-prio-queue.md`: verifiera varje öppen tråd mot Gmail, skapa ett utkast per person (skicka aldrig), skriv inte i personfiler, leverera en kort sammanfattning till inkorgen.

### 7. Aktivering (körs av människa; Builder har inte gjort något av detta)

```bash
# Installera sensorn i pulsprofilens skriptmapp (båda filerna; skriptet läser defaults bredvid sig)
install -m 755 scripts/koherent_relationsradar.py ~/.hermes/profiles/projektledare/scripts/
install -m 644 scripts/relationsradar-defaults.json ~/.hermes/profiles/projektledare/scripts/

# Torrkörning mot de riktiga filerna (skriver inte pulsloggen, ändrar inga filer)
python3 ~/.hermes/profiles/projektledare/scripts/koherent_relationsradar.py --dry-run

# Cron: vardagar 08:00 (tysta timmar: inga helger, inget efter 19). Agenten väcks bara när wakeAgent = true.
hermes -p projektledare cron create --name relationsradar \
  --script koherent_relationsradar.py --skill koherent-puls --deliver inbox \
  '0 8 * * 1-5' '<agentprompten ovan>'

# Avaktivera
hermes -p projektledare cron pause <job-id>   # eller: cron remove <job-id>
```

`--deliver inbox` följer pulsbeslutet "Hermes inkorg" i `koherent-puls`. Avvisar `hermes cron create` målet `inbox` (det står inte i hjälptexten): använd `bot-chat:projektledare`.

**Innan aktivering:** första körningen vräker ut en lång kö av gammal skuld (30 förfallna 2026-12-10). Gå igenom listan med Pierre-Emil först: sätt `cadence:`/`next-touch:` där standarden inte stämmer (t.ex. `cadence: none` för barn i hushållet vars kontakt aldrig loggas), och lägg hellre till loggrader för kontakter som faktiskt skett. Det är Pierre-Emils förslag att besluta om, och sensorn ändrar inga personfiler.

### 8. Tester

```bash
python3 -m unittest discover -s tests/relationsradar -v
```

28 tester mot fixturerna i `tests/relationsradar/fixtures/people/` med fast "idag" (2026-12-10): standardkadens, frontmatterkadens, `next-touch` före kadens, `updated`-fallback, sammansatta relationer, fetstilade datum, framtida datum (ignoreras, senaste faktiska kontakt gäller), kortaste kadensen vid flera relationer, ordgräns i namnmatchningen (varken före eller efter namnet), uteslutna personer och statusar, ogiltiga värden, namnmatchning utan diakritiska tecken mot waiting-ärenden, länkar till waiting-ärenden, rubrikblock som inte räknas, `{"wakeAgent": false}`, 7-dagarsloggen (dag 6 tyst, dag 7 tillbaka), taket, trasig logg, determinism, och att personfiler, fixturer och databasen är orörda (sha256 + mtime).

### Bilaga A — Prov mot de riktiga personfilerna (2026-12-10)

Utskriften ligger i vaulten: `products/koherent/koherent-bots/deliverables/e9c-relationsradar-prov-2026-12-10.{txt,json}` (`--dry-run`, 45 filer i `people/` med oförändrad sha256 och mtime före och efter). Utan tak: 30 förfallna, 3 öppna trådar (Alexander Hübel, Alexander Törnqvist, Christoffer Öveby), 1 varning (Johan Finot Kvarnström saknar kontaktdatum).
