# Flyttdagen: vardagsrumsservern blir primär för Koherent

Körbok för **cutover** (P52 → `vardagsrum`), **rollback** och **dropbear-upplåsning av LUKS**.
Hör till `contracts/e10-server-backend.md` (E10a–c) och ADR `contracts/e6-desktop-deploy.md` §2c.
**Den här filen körs inte förrän Pierre-Emil har godkänt E10b och E10c.** Cutover är en mänsklig gate.

Läge före flyttdagen (E10a, skuggläge): `koherentd` kör på `vardagsrum` mot en märkt kopia
(`/var/lib/koherent/KOPIA-INTE-PRIMAR.txt`), P52:ans `~/.local/share/koherent/koherent.db` är primär,
`koherent-gcal-sync.timer` kör på P52:an, inga Google-credentials finns på servern.

Konventioner: `P52$` = Pierre-Emils ThinkPad, `SRV$` = `ssh vardagsrum` (användaren `pierre`, sudo utan lösenord).
`$W` = repot med den binär som ska ut (`/home/pierre-emil/src/koherent`, vald gren/commit efter godkännande).
Allt som skapar en token skriver den till en 0600-fil och skriver den **aldrig** till terminal, logg eller git.

---

## 0. Förkontroll (10 min, ingenting ändras)

1. E10b och E10c är godkända och mergade; `cargo build --release && cargo test --offline && cargo clippy --all-targets -- -D warnings` är gröna på det som ska ut.
2. Pierre-Emil är hemma och kan skriva lösenfras vid serverns tangentbord om något går snett (LUKS).
3. NAS:en svarar: `SRV$ ls /mnt/nas/admin/koherent/backups/db | tail -3` visar färska filer.
4. Servern är frisk och i skuggläge:
   ```
   SRV$ systemctl is-active koherentd koherent-nas-backup.timer
   SRV$ sudo ufw status | grep -E '8787|^22/tcp'     # 8787/tcp bara från 192.168.1.0/24
   SRV$ sudo /usr/local/bin/tv status                 # D3/D3, power-saver, turbo av
   SRV$ tail -2 ~/.local/state/halsologg/halsologg.csv
   P52$ curl -fsS http://192.168.1.247:8787/api/v1/health
   ```
5. Fyll i en **cutover-mapp** på P52:an och gör en total säkerhetskopia (mappen är rollback-underlaget):
   ```
   P52$ CUT=~/.local/share/koherent/backups/cutover-$(date +%Y%m%d-%H%M); mkdir -p -m700 $CUT; echo $CUT
   P52$ cp -a ~/.local/bin/koherent $CUT/koherent.bin
   P52$ cp -a ~/.config/systemd/user/koherent-gcal-sync.* $CUT/
   P52$ cp -a ~/.hermes/.env $CUT/hermes.env
   P52$ cp -a ~/.google_workspace_mcp/credentials $CUT/google-credentials   # 0700-mappen, inget lämnar P52:an här
   ```
6. Notera antal ärenden som kontrollsiffra: `P52$ sqlite3 ~/.local/share/koherent/koherent.db "select count(*) from cases; select count(*) from tasks;"`.

## 1. Stoppa alla skrivare på P52 (frys databasen)

Allt som skriver i `koherent.db` ska stå still. Läs-klienter (bar, `koherent-app`) kan stå kvar; de ser en frusen men intakt databas.

```
P52$ systemctl --user disable --now koherent-gcal-sync.timer          # Google-synken: flyttas i steg 8
P52$ systemctl --user stop koherent-gcal-sync.service 2>/dev/null; true
P52$ systemctl --user stop hermes-gateway.service hermes-dashboard.service
P52$ hermes kanban --help >/dev/null 2>&1; pgrep -af 'hermes|koherent' | grep -v pgrep   # inga kvarvarande skrivare
P52$ grep -l koherent ~/.config/systemd/user/*.service                # andra enheter som kallar koherent? Stoppa dem också
P52$ for p in ~/.hermes/profiles/*/; do ls "$p"gateway.pid 2>/dev/null; done              # profil-gateways: stoppa de som körs
```
Kontroll att ingen håller databasen öppen: `P52$ fuser -v ~/.local/share/koherent/koherent.db 2>&1` ska inte visa någon skrivande process
(`koherent-app`/barens läsare är OK; stäng dem annars). Från och med nu är P52:ans databas **fryst**; den är rollback-källan.

## 2. `.backup` och kontroll (kopian skickas först efter delningen i steg 3)

```
P52$ sqlite3 ~/.local/share/koherent/koherent.db ".backup '$CUT/koherent-cutover.db'"
P52$ sqlite3 $CUT/koherent-cutover.db "PRAGMA integrity_check; select count(*) from cases; select count(*) from tasks;"   # ok + samma siffror som i 0.6
P52$ sum=$(python3 -c "import hashlib,sys; print(hashlib.sha256(open('$CUT/koherent-cutover.db','rb').read()).hexdigest())"); echo $sum
```
Kopian skickas **inte** till servern här: den innehåller Hermes-tabellerna (kort, kommentarer) som servern inte ska ha. Först delas den i steg 3, sedan skickas serverhalvan (3b).
**Aldrig `cp` av den levande filen** (WAL). Alltid `.backup`.
När databasen är installerad på servern (steg 4) och verifierad (steg 5) raderas kopiorna med full data på servern: `SRV$ shred -u ~/koherent-cutover.db` samt `SRV$ shred -u ~/koherent-e10a/copy.db` (skuggkopian från E10a, om den finns kvar). `$CUT` på P52:an är den frysta rollbackkällan och sparas enligt slutet av steg 10.

## 3. Dela Hermes-tabellerna (alternativ B: varje laptop har egen `kanban.db`)

3a. Servern ska ha **bara** Koherent-tabellerna. Det görs av delningen i 3b: serverhalvan innehåller inga Hermes-tabeller (E10c.2). Det är serverhalvan som skickas till servern, under namnet `~/koherent-cutover.db` så att steg 4 gäller oförändrat.

3b. Dela den frysta `.backup`-kopian i tre filer med `scripts/e10c-split-db.py`: serverns `koherent.db`, Pierre-Emils `kanban.db` (alla Hermes-rader, ursprunglig DDL, id:n och idempotency-nycklar oförändrade) och en tom `kanban.db` åt Solveig. Skriptet vägrar en levande WAL-databas, skriver aldrig över något och lämnar inget efter ett fel:
```
P52$ cd $W && python3 scripts/e10c-split-db.py $CUT/koherent-cutover.db \
       --server-out $CUT/koherent-cutover-server.db \
       --kanban-out $CUT/kanban-pierre-emil.db \
       --empty-kanban-out $CUT/kanban-solveig.db
     # skriver radantal per tabell; sista raderna: "rows before: N / rows after: N (server S + kanban K)",
     # "foreign_key_check: empty in both", "integrity_check: ok in both", "result: created"
P52$ python3 scripts/e10c-split-db.py $CUT/koherent-cutover.db --server-out $CUT/koherent-cutover-server.db \
       --kanban-out $CUT/kanban-pierre-emil.db --empty-kanban-out $CUT/kanban-solveig.db | tail -1
     # andra körningen: "result: unchanged" (ändrar inte en byte)
```
Godkänn bara om `rows before` = server + kanban, båda `foreign_key_check` är tomma och andra körningen säger `unchanged`. Rehearsal (E10c, färsk kopia 2026-12-11): 4369 rader = 3213 server + 1156 kanban (tasks 18), `foreign_key_check` tom, andra körningen byte-identisk; `scripts/e10c-prove-on-copy.sh` upprepar hela provet mot en kopia.

Skicka sedan **serverhalvan** (inte hela kopian) till servern och kontrollera hashen:
```
P52$ sum=$(python3 -c "import hashlib; print(hashlib.sha256(open('$CUT/koherent-cutover-server.db','rb').read()).hexdigest())"); echo $sum
P52$ scp $CUT/koherent-cutover-server.db vardagsrum:koherent-cutover.db
SRV$ sha256sum ~/koherent-cutover.db            # ska vara samma hash som ovan
SRV$ sqlite3 ~/koherent-cutover.db "select count(*) from sqlite_master where name in ('tasks','task_events','task_comments','task_links','task_runs','task_attachments','kanban_notify_subs')"   # ska vara 0
```
Pierre-Emils `kanban.db` stannar på P52:an (steg 9). Solveigs laptop får en tom `kanban.db` (`$CUT/kanban-solveig.db`, eller låt Hermes skapa den vid första körning).

3c. Peka om Hermes på P52 (görs i steg 9, efter att servern svarar): `~/.hermes/kanban.db` är idag en **symlänk** till `koherent.db`; den ersätts med riktiga filen, och `HERMES_KANBAN_DB` i `~/.hermes/.env` (rad `HERMES_KANBAN_DB=…/koherent.db`) ska peka på `~/.hermes/kanban.db`.

## 4. Lägg in databasen på servern och starta som primär

```
SRV$ sudo systemctl stop koherentd
SRV$ sudo mv /var/lib/koherent/koherent.db /var/lib/koherent/koherent.db.skuggkopia-$(date +%Y%m%d)    # behåll skuggkopian en vecka, radera sedan
SRV$ sudo rm -f /var/lib/koherent/koherent.db-wal /var/lib/koherent/koherent.db-shm /var/lib/koherent/KOPIA-INTE-PRIMAR.txt
SRV$ sudo install -m600 -o pierre -g pierre ~/koherent-cutover.db /var/lib/koherent/koherent.db
SRV$ sqlite3 /var/lib/koherent/koherent.db "PRAGMA integrity_check; select count(*) from cases;"
SRV$ printf 'PRIMAR sedan %s. Kopia av P52:ans koherent.db tagen %s.\nP52:ans databas ar fryst (rollback-kalla): se deploy/CUTOVER.md.\n' "$(date -Is)" "<tidpunkt från steg 2>" | sudo tee /var/lib/koherent/PRIMAR.txt
SRV$ sudo chown pierre:pierre /var/lib/koherent/PRIMAR.txt
```
Om den nya binären ska ut: `SRV$ mkdir -p ~/koherent-e10a/target/release ~/koherent-e10a/deploy`, `scp` binär + `deploy/*`, sedan
`SRV$ cd ~/koherent-e10a && sudo ./deploy/install-livingroom-server.sh --dry-run`, läs listan, och `sudo ./deploy/install-livingroom-server.sh --apply`
(startar om `koherentd` när binären ändrats; kör `--apply` igen: ska säga `0 change(s)`). Annars: `SRV$ sudo systemctl start koherentd`.

Servern kör **bara en skrivare mot nätverket** (`koherentd`); undantagen är `token create` i steg 7 och `gcal sync` i steg 8 (samma värd, lokal WAL). Starta inte `koherent`-CLI mot `/var/lib/koherent/koherent.db` med skrivande kommandon vid sidan om, förutom `token create` i steg 7.

## 5. Verifiera servern (P52:an har inga tokens ännu: använd tokens från steg 7 eller kör dessa efter steg 7)

```
P52$ curl -fsS http://192.168.1.247:8787/api/v1/health                       # {"ok":true,...}
SRV$ systemctl is-active koherentd; ss -ltn | grep 8787; ps -o rss,cmd -C koherent | head -2
```
Paritet mot cutover-filen (efter steg 7), per person:
```
P52$ koherent --db $CUT/koherent-cutover.db --actor pierre-emil --json queue --state alla | python3 -c 'import json,sys; d=json.load(sys.stdin); print(len(d["items"]), d["counts"]["total"])'
P52$ curl -fsS -H "Authorization: Bearer $(cat ~/.config/koherent/token)" "http://192.168.1.247:8787/api/v1/queue?state=alla" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(len(d["items"]), d["counts"]["total"])'
```
Båda raderna ska vara lika (kontrollsiffra den 2026-12-11: live hade 368 ärenden, 204 redo för Pierre-Emil).

## 6. Backup körs mot den skarpa databasen

```
SRV$ sudo systemctl start koherent-nas-backup.service
SRV$ ls -la /mnt/nas/admin/koherent/backups/db/ | tail -4
SRV$ cd /mnt/nas/admin/koherent/backups/db && cat koherent-latest.db.blake3 && sqlite3 koherent-latest.db "PRAGMA integrity_check; select count(*) from cases;"
```
`ok` och rätt antal ärenden. BLAKE3 kan kontrolleras oberoende: `uv run --with blake3 python -c "import blake3,sys; print(blake3.blake3(open('koherent-latest.db','rb').read()).hexdigest())"` ska vara hashen i `.blake3`-filen.

## 6b. Mänsklig gate: ärenden utan org (före tokens)

Solveig ska inte få en token förrän detta är avgjort. Ett ärende utan `org_id` begränsas inte av något orgmedlemskap, så `shared` betyder "syns för båda". På kopian från 2026-12-11 gällde det 112 av Pierre-Emils ärenden (54 öppna), bland dem `hermes-t_*`-ärenden vars text är kortinnehåll från kanban, och kundärenden (`…-sense-pitch-wallerstein`). `visibility='private'` räcker alltså inte som skydd.
```
SRV$ sqlite3 /var/lib/koherent/koherent.db "SELECT count(*), sum(status!='closed') FROM cases WHERE org_id IS NULL AND owner_id='pierre-emil' AND visibility='shared' AND (assignee_id IS NULL OR assignee_id!='solveig');"
SRV$ sqlite3 /var/lib/koherent/koherent.db "SELECT id, title FROM cases WHERE org_id IS NULL AND owner_id='pierre-emil' AND visibility='shared' AND status!='closed' ORDER BY id;"
```
**Pierre-Emil bestämmer** (ingen agent väljer åt honom), ett av:
1. **Backfilla `org_id`** (till exempel `koherent` för kundärenden, `famille` för det som ska delas) och/eller sätt `visibility='private'` på resten. Gör det mot servern medan `koherentd` är stoppad (`sudo systemctl stop koherentd` … `start`) och anteckna vilka id:n som ändrades.
2. **Ändra regeln** i koden (ärenden utan org syns bara för ägaren/assignee) och släpp ny binär. Det är en kodändring med egen granskning, inte en flyttdagsåtgärd.
3. **Acceptera** och skriv beslutet i beslutsloggen. Då är det ett medvetet val att Solveig ser dessa ärenden.

Kör frågan igen: resultatet ska vara `0` (alternativ 1/2) eller ett dokumenterat beslut (alternativ 3) innan steg 7.

## 7. Nya tokens (en per människa, agenter vid behov)

Skuggtokens finns bara i skuggkopian och försvann i steg 4. Skapa nya mot den skarpa databasen på servern (kommandot skriver token på stdout; fånga den direkt i en 0600-fil, skriv den inte i terminalen):
```
SRV$ umask 077; for who in pierre-emil solveig; do
       /usr/local/bin/koherent --db /var/lib/koherent/koherent.db --json token create --for-actor $who --label "cutover-$(date +%F)" \
         | python3 -c 'import json,sys; sys.stdout.write(json.load(sys.stdin)["token"])' > ~/token-$who
     done; ls -l ~/token-*
P52$ umask 077; mkdir -p ~/.config/koherent; scp vardagsrum:token-pierre-emil ~/.config/koherent/token; chmod 600 ~/.config/koherent/token
     # Solveigs: scp vardagsrum:token-solveig till hennes laptop (~/.config/koherent/token, 0600), sedan:
SRV$ shred -u ~/token-pierre-emil ~/token-solveig
```
Agenttokens (`koherent-puls`, `critic`, …) endast där en agent kör på en annan maskin än klienten; samma kommando med `--for-actor <agent>`. Lista: `SRV$ sqlite3 /var/lib/koherent/koherent.db "select id,actor_id,label,created_at,revoked_at from api_tokens"`. Återkalla en token: `UPDATE api_tokens SET revoked_at=datetime('now') WHERE id='…'` (via `sqlite3` mot databasen medan `koherentd` kör; WAL tål det).

Klientens miljö på laptoparna (E10b): `KOHERENT_URL=http://192.168.1.247:8787`, token i `~/.config/koherent/token` (0600; CLI:n vägrar annars).

## 8. Google-kalendern flyttas (exakt en värd per konto)

`gcal sync` ska köra på **en** värd. (Undantag från "bara en skrivare": `koherent gcal sync` skriver direkt i `/var/lib/koherent/koherent.db` bredvid `koherentd`. Det är samma värd och samma lokala WAL-fil, så SQLite serialiserar skrivningarna; det är en kort schemalagd körning, inte ett nätverksmonterat andra skrivställe. Lägg aldrig en skrivare på en annan maskin.) P52-timern stoppades i steg 1; nu startas den på servern. `gcal_push_map` följde med i databasen, så inga dubbla Google-händelser skapas.

```
P52$ ssh vardagsrum 'install -d -m700 ~/.google_workspace_mcp/credentials'
P52$ scp ~/.google_workspace_mcp/credentials/pierre-emil@koherent.se.json vardagsrum:.google_workspace_mcp/credentials/
SRV$ chmod 600 ~/.google_workspace_mcp/credentials/*.json
SRV$ sudo systemctl stop koherentd                                    # ingen skrivare under dry-run-provet
SRV$ /usr/local/bin/koherent --db /var/lib/koherent/koherent.db --actor pierre-emil gcal sync --dry-run    # inga konstiga push/delete-antal
SRV$ sudo systemctl start koherentd
```
Användarenheter på servern (lingering är på, så de kör utan session; skapa i `~/.config/systemd/user/`):
```
koherent-gcal-sync.service:
  [Unit]
  Description=Koherent Google Calendar sync (server)
  After=network-online.target
  [Service]
  Type=oneshot
  EnvironmentFile=/etc/koherent/koherent.env
  ExecStart=/usr/local/bin/koherent --actor pierre-emil gcal sync
  Nice=10
koherent-gcal-sync.timer:  (samma som deploy/koherent-gcal-sync.timer)
```
```
SRV$ systemctl --user daemon-reload && systemctl --user enable --now koherent-gcal-sync.timer
SRV$ systemctl --user start koherent-gcal-sync.service; journalctl --user -u koherent-gcal-sync -n 20 --no-pager
```
Kontroll: Google-kalendern "Koherent" har inga dubbletter; `curl … /api/v1/gcal/events` listar händelser. På P52:an förblir `koherent-gcal-sync.timer` **disabled** (och `systemctl --user mask koherent-gcal-sync.timer` så ingen startar den av misstag).
`koherentd` skriver `bar-<actor>.json` och `calendar-<actor>.ics` i `/var/lib/koherent/`; baren och Intemporel på laptoparna läser dem via klientläget (E10b.4), inte via fil.

## 8b. Hermes-pluginet installeras (E10c; körs på **varje laptop**, av Pierre-Emil)

Pluginet (`hermes-plugin/`: `koherent_sync`, `koherent_notify`, hooks `on_kanban_dispatch_tick` och `on_kanban_worker_exited`) har ett fjärrläge: med `KOHERENT_URL` satt kör det bryggan (`koherent hermes sync`) som laptopens **person** (token i `~/.config/koherent/token`) mot servern, och Hermes behåller sin egen `kanban.db`. Det levereras med `deploy/install-hermes-plugin.sh`, som **inte har körts** av E10c: den är torrkörning som standard och rör aldrig `kanban.db`, `HERMES_KANBAN_DB` eller någon konfigfil.
```
P52$ cd $W && deploy/install-hermes-plugin.sh              # torrkörning: listar vad som skulle kopieras, ändrar inget
P52$ deploy/install-hermes-plugin.sh --apply               # kopierar __init__.py + plugin.yaml till ~/.hermes/plugins/koherent/
                                                           # och ~/.hermes/profiles/*/plugins/koherent/ (alla profiler), tar bort __pycache__
P52$ deploy/install-hermes-plugin.sh                       # ska nu säga "0 changes (dry-run; …)"
```
Solveigs laptop: samma tre rader (med `HERMES_HOME` om hennes Hermes ligger annorstädes). Skillen (`sync/hermes/skills/koherent/SKILL.md`) behöver ingen synkning: varje profils `skills/` är en symlänk till valvets.

Kontroll (efter steg 9, när `KOHERENT_URL` och token finns och Hermes startats om):
```
P52$ KOHERENT_URL=http://192.168.1.247:8787 koherent --json hermes sync    # rapport utan fel; körs som personen från token
```
Bryggan vägrar en agenttoken och en `kanban.db` som i själva verket är den gemensamma `koherent.db` (alltså om `HERMES_KANBAN_DB` fortfarande pekar dit efter steg 3c). Personens egna ärenden som är tilldelade `hermes` eller en profil blir kort; någon annans delade ärende blir bara kort om det är tilldelat personens egen Hermes (`hermes-pierre-emil` / `hermes-solveig`); privata ärenden hos den andra personen når aldrig laptopen.

## 9. Peka om laptoparna

P52:an (E10b/E10c):
```
P52$ mv ~/.hermes/kanban.db ~/.hermes/kanban.db.symlank-fore-cutover      # symlänken till koherent.db
P52$ install -m600 $CUT/kanban-pierre-emil.db ~/.hermes/kanban.db
P52$ sed -i 's|^HERMES_KANBAN_DB=.*|HERMES_KANBAN_DB=/home/pierre-emil/.hermes/kanban.db|' ~/.hermes/.env
P52$ grep -rn HERMES_KANBAN_DB ~/.hermes/profiles/*/.env 2>/dev/null          # profiler som har egen rad: samma ändring
P52$ echo 'export KOHERENT_URL=http://192.168.1.247:8787' >> ~/.config/environment.d/koherent.conf   # eller där klientläget konfigureras (E10b)
P52$ systemctl --user start hermes-gateway.service hermes-dashboard.service
P52$ koherent --json summary | head -c 300     # ska svara från servern, inte lokalt
```
Solveigs laptop: installera `koherent`-binären, token enligt steg 7, `KOHERENT_URL`, tom `~/.hermes/kanban.db` (Hermes skapar den, eller `$CUT/kanban-solveig.db` från steg 3b) och Hermes-pluginet enligt steg 8b. Starta hennes bar/app.

## 10. Slutverifiering (alla ska vara gröna innan P52-databasen får lämnas)

- [ ] `koherent --json queue --state alla` från båda laptoparna = serverns antal (steg 5).
- [ ] Solveig ser **inte** Pierre-Emils privata ärenden: `koherent --json cases --all` och `summary` på hennes laptop innehåller inga id:n från `sqlite3 $CUT/koherent-cutover.db "select id from cases where visibility='private' and owner_id='pierre-emil'"`.
- [ ] Solveig ser **inte** Pierre-Emils ärenden utan org, utom dem som beslutet i steg 6b lämnade öppna: `koherent --json cases --all` på hennes laptop mot `sqlite3 $CUT/koherent-cutover.db "select id from cases where org_id is null and owner_id='pierre-emil' and visibility='shared' and (assignee_id is null or assignee_id!='solveig')"`, minus det som backfillades.
- [ ] Ett nytt ärende skapat på P52:an syns på Solveigs laptop om det är delat, annars inte.
- [ ] `hermes kanban list` på P52:an visar Pierre-Emils 18 kort; Solveigs kanban är tom och innehåller inga kundärenden.
- [ ] NAS-backup (steg 6) ok; `systemctl list-timers koherent-nas-backup.timer` visar nästa körning.
- [ ] `gcal sync` kör var 5:e minut på servern och inte på P52:an; inga dubbletter i Google.
- [ ] `tv status` D3/D3, power-saver, turbo av; `halsologg.csv` får nya rader.
- [ ] Ingen process på P52:an har `koherent.db` öppen för skrivning (`fuser -v`).

Först därefter: P52:ans fryst databas (`~/.local/share/koherent/koherent.db`) och `$CUT` sparas i minst 30 dagar. P52:an kör `koherent` bara som klient.

---

## Rollback

Princip: P52:ans fryst databas + `$CUT` är hela återvägen. Servern är inte stridens enda sanning förrän klienter skrivit mot den.

**A. Innan någon har skrivit mot servern (steg 1–8 gjorda men inga nya ärenden/ändringar sedan flytten, eller bara under de första timmarna):**
```
SRV$ systemctl --user disable --now koherent-gcal-sync.timer          # om steg 8 gjordes
P52$ systemctl --user unmask koherent-gcal-sync.timer; systemctl --user enable --now koherent-gcal-sync.timer
P52$ rm -f ~/.hermes/kanban.db && mv ~/.hermes/kanban.db.symlank-fore-cutover ~/.hermes/kanban.db      # symlänken till koherent.db tillbaka
P52$ cp -a $CUT/hermes.env ~/.hermes/.env                              # HERMES_KANBAN_DB tillbaka
P52$ sed -i '/KOHERENT_URL/d' ~/.config/environment.d/koherent.conf    # tillbaka till lokalt läge
P52$ systemctl --user start hermes-gateway.service hermes-dashboard.service
SRV$ sudo systemctl stop koherentd                                      # eller låt den stå i skuggläge mot en ny kopia, se steg 4
```
Google-credentials på servern tas bort: `SRV$ shred -u ~/.google_workspace_mcp/credentials/*.json`.

**B. Servern har tagit emot skrivningar som ska behållas:** ta serverns data hem i stället för att kasta den.
```
SRV$ sudo systemctl stop koherentd
SRV$ sqlite3 /var/lib/koherent/koherent.db ".backup '/home/pierre/koherent-rollback.db'"
P52$ scp vardagsrum:koherent-rollback.db $CUT/koherent-rollback.db
P52$ sqlite3 $CUT/koherent-rollback.db "PRAGMA integrity_check; select count(*) from cases;"
```
Hermes-tabellerna i serverns fil är de gamla (från cutover-ögonblicket); lägg tillbaka de levande korten från laptopens `kanban.db` i rollback-filen:
```
P52$ sqlite3 $CUT/koherent-rollback.db <<'SQL'
ATTACH '/home/pierre-emil/.hermes/kanban.db' AS kb;
BEGIN;
-- för varje Hermes-tabell: ersätt med laptopens version
DELETE FROM tasks;              INSERT INTO tasks SELECT * FROM kb.tasks;
DELETE FROM task_links;         INSERT INTO task_links SELECT * FROM kb.task_links;
DELETE FROM task_comments;      INSERT INTO task_comments SELECT * FROM kb.task_comments;
DELETE FROM task_events;        INSERT INTO task_events SELECT * FROM kb.task_events;
DELETE FROM task_runs;          INSERT INTO task_runs SELECT * FROM kb.task_runs;
DELETE FROM task_attachments;   INSERT INTO task_attachments SELECT * FROM kb.task_attachments;
DELETE FROM kanban_notify_subs; INSERT INTO kanban_notify_subs SELECT * FROM kb.kanban_notify_subs;
COMMIT;
SQL
```
(Solveigs kort, om hon hunnit få några, finns bara i hennes `kanban.db`; de tas med genom att köra samma block mot hennes fil, eller lämnas för henne att återskapa.)
Sedan: stoppa P52:ans klientläge (som A), flytta undan fryst `koherent.db` till `$CUT`, `install -m600 $CUT/koherent-rollback.db ~/.local/share/koherent/koherent.db`, peka `HERMES_KANBAN_DB` på den, starta timer och Hermes som i A, och kör `koherent --json summary` som kontroll.

**C. Servern kommer inte upp (LUKS väntar på lösenfras, strömavbrott):** ingenting att rulla tillbaka i data. Gå till tangentbordet och skriv lösenfrasen. Behövs P52 som primär under tiden: som A (fryst databas) om inga skrivningar hunnit ske, annars som B när servern är uppe.

---

## Dropbear-upplåsning av LUKS (görs med Pierre-Emil på plats; kräver omstart)

**Varför:** efter ett strömavbrott eller en omstart väntar `vardagsrum` på lösenfrasen vid konsolen. Med SSH i initramfs kan Pierre-Emil låsa upp över nätet från vilken laptop som helst.
**Kör inte i förväg på distans.** Första omstarten görs med Pierre-Emil vid skärm och tangentbord, och efter att cutover är stabil.

### Vad som är fastställt på servern (2026-12-11, läst, inget ändrat)

| Sak | Värde |
|---|---|
| Initramfs | **busybox** (`encrypt`-kroken, `cryptdevice=PARTUUID=cb456922-…:root:allow-discards,no-read-workqueue`), **inte** systemd. Effektiva `HOOKS`: `base udev keyboard autodetect omarchy-splash microcode modconf kms keymap consolefont block encrypt filesystems fsck omarchy-snapshot-overlay omarchy-restore`. De kommer från `/etc/mkinitcpio.conf.d/00-omarchy-hooks.conf`, som ersätter raden i `/etc/mkinitcpio.conf` (där `systemd` står men inte används). |
| Start | UKI (`/boot/EFI/Linux/omarchy-*.efi`, ~190 MB) via systemd-boot (`/boot/loader/loader.conf`, `timeout 0`, `editor no`; håll **mellanslag** vid start för menyn). Kommandoraden bakas in i UKI:n. |
| Verktyg | `omarchy-boot-cmdline set|unset NAME PARAMS` (skriver `/etc/cmdline.d/NAME.conf`), `omarchy-boot-rebuild` (bygger om UKI/initramfs). |
| Nät | Kabelnätverket `enp8s0` (DHCP via NetworkManager, `192.168.1.247`). Wi-Fi (`wlp9s0`) finns inte i initramfs. |
| Paket | `mkinitcpio-netconf`, `mkinitcpio-dropbear`, `mkinitcpio-utils` (`encryptssh`) finns i `extra`. Arch-wikin kallar dem underhållslösa och pekar på AUR-paketet `mkinitcpio-extras` (samma hookar `netconf`/`dropbear`/`tinyssh`); `yay` finns på servern. Välj efter vad som bygger rent: börja med `extra`-paketen. |
| Risk | `omarchy-splash` ritar det grafiska upplåsningsfönstret (sway + Quickshell) i initramfs. Det är **okänt** hur det samspelar med `encryptssh` (som ersätter `encrypt`). Testa med Pierre-Emil vid skärmen. Går det snett: återgång nedan. |

### Förberedelse (kan göras vid skärmen, ändrar inget förrän stegen nedan)

```
SRV$ sudo mkdir -p /root/uki-backup && sudo cp -a /boot/EFI/Linux/. /root/uki-backup/ && sudo cp -a /etc/kernel/cmdline /etc/mkinitcpio.conf.d /root/uki-backup/
SRV$ ip route | grep default                       # gatewayen (behövs bara om du väljer statisk IP)
SRV$ sudo cryptsetup luksDump $(sudo blkid -t TYPE=crypto_LUKS -o device | head -1) | grep -A3 Keyslots   # en nyckelplats (lösenfras) finns; ändra den inte
```
Bästa praxis: reservera `192.168.1.247` för serverns MAC i routern (DHCP-reservation) så att initramfs och vanliga systemet får samma adress. Alternativ: statisk adress i `ip=` nedan.

### Steg

1. Installera hookarna:
   ```
   SRV$ sudo pacman -S --needed mkinitcpio-netconf mkinitcpio-dropbear mkinitcpio-utils
   ```
   (`mkinitcpio-dropbear` drar in `dropbear`.) Om något saknas eller inte går att bygga: `yay -S mkinitcpio-extras` + `sudo pacman -S mkinitcpio-nfs-utils dropbear mkinitcpio-utils`.
2. Lägg Pierre-Emils nyckel som upplåsningsnyckel. Den ligger **olåst i initramfs** (UKI:n är läsbar på ESP): använd en **egen** nyckel bara för upplåsning, inte den vanliga.
   ```
   P52$ ssh-keygen -t ed25519 -f ~/.ssh/vardagsrum-unlock -C vardagsrum-luks-unlock      # med lösenfras på nyckeln
   P52$ scp ~/.ssh/vardagsrum-unlock.pub vardagsrum:unlock.pub
   SRV$ sudo install -d -m700 /etc/dropbear
   SRV$ sudo sh -c 'printf "restrict,pty,command=\"/bin/cryptsetup-askpass\" %s\n" "$(cat /home/pierre/unlock.pub)" > /etc/dropbear/root_key'
   SRV$ sudo chmod 600 /etc/dropbear/root_key; rm ~/unlock.pub
   ```
   (Om `/bin/cryptsetup-askpass` saknas i den installerade `encryptssh`, ta bort `command=…`-delen och kör kommandot manuellt vid inloggning; kontrollera med `mkinitcpio -H encryptssh`.)
3. Byt `encrypt` mot `encryptssh` och lägg till nät + SSH. Omarchys baslinje ligger i `00-omarchy-hooks.conf` och skrivs om av uppdateringar; lägg därför **en egen drop-in som sorteras sist** (`zz-`) med hela raden:
   ```
   SRV$ sudo tee /etc/mkinitcpio.conf.d/zz-dropbear.conf <<'EOF'
   # E10: SSH-upplåsning av LUKS. Samma som Omarchys rad, men encrypt -> encryptssh och netconf+dropbear före.
   HOOKS=(base udev keyboard autodetect omarchy-splash microcode modconf kms keymap consolefont block netconf dropbear encryptssh filesystems fsck omarchy-snapshot-overlay omarchy-restore)
   EOF
   ```
   Kontrollera att raden är densamma som baslinjen förutom de tre ändringarna: `sudo bash -c 'source /etc/mkinitcpio.conf; for f in /etc/mkinitcpio.conf.d/*.conf; do source $f; done; echo ${HOOKS[*]}'`. Om Omarchys baslinje har ändrats sedan 2026-12-11: utgå från den nya raden.
4. Kernelparametrar (nätet i initramfs; DHCP på alla gränssnitt är robustast eftersom kärnnamnet på gränssnittet kan skilja från `enp8s0`):
   ```
   SRV$ sudo omarchy-boot-cmdline set dropbear-net ip=dhcp netconf_timeout=60
   ```
   Statisk variant (byt gateway mot värdet från `ip route`): `ip=192.168.1.247::192.168.1.1:255.255.255.0::eth0:none` (kontrollera gränssnittets kärnnamn med `dmesg | grep -i eth`).
5. Bygg om och kontrollera **innan** omstart:
   ```
   SRV$ sudo omarchy-boot-rebuild
   SRV$ sudo lsinitcpio /boot/EFI/Linux/omarchy-*.efi 2>/dev/null | grep -E 'dropbear|root_key|cryptsetup-askpass|netconf' | head   # UKI: om lsinitcpio inte läser UKI, extrahera initramfs-sektionen med objcopy först
   SRV$ cat /etc/cmdline.d/dropbear-net.conf
   ```
   Hookarna ska synas i bygget utan fel. Hellre ingen omstart än en halvbyggd UKI.
6. **Omstart med Pierre-Emil vid tangentbordet** (`sudo systemctl reboot`). Vänta tills initramfs svarar och lås upp över SSH. **Porten beror på paketet** och är inte verifierad här (paketen är inte installerade): `mkinitcpio-dropbear` i `extra` lyssnar på **22**, medan `mkinitcpio-extras` (AUR) lyssnar på **222** (Arch-wikin). Därför:
   - **Före omstarten** (efter steg 1): läs `mkinitcpio -H dropbear`; hjälptexten säger vilken port och vilken inställning som styr den. Sätt porten uttryckligen om hjälptexten tillåter det (helst 222, så att initramfs-värdnyckeln aldrig krockar med port 22), och skriv ner värdet i `references/livingroom-host.md`.
   - **Vid omstarten**: pröva båda och använd den som svarar innan vanliga `sshd` är uppe (på port 22 syns skillnaden på att värdnyckeln är en annan än den `ssh vardagsrum` känner; `HostKeyAlias` nedan hindrar förväxling):
     ```
     P52$ for port in 222 22; do nc -zv -w2 192.168.1.247 $port && echo "initramfs svarar på $port"; done
     ```
     Svarar ingen port inom en minut: skriv lösenfrasen lokalt vid skärmen (då är något fel, se "Går det snett").

   ```
   P52$ ssh -i ~/.ssh/vardagsrum-unlock -p <port> -o HostKeyAlias=vardagsrum-initrd -o StrictHostKeyChecking=accept-new root@192.168.1.247
   ```
   Skriv lösenfrasen. Efter upplåsning stänger dropbear och vanliga `sshd` (port 22) tar över efter en halv minut: `ssh vardagsrum`. (`HostKeyAlias` behövs eftersom initramfs har egna värdnycklar och annars krockar med `known_hosts` för port 22.)
7. Lägg en post i `~/.ssh/config` på laptoparna:
   ```
   Host vardagsrum-unlock
     HostName 192.168.1.247
     Port <port från steg 6>
     User root
     IdentityFile ~/.ssh/vardagsrum-unlock
     HostKeyAlias vardagsrum-initrd
   ```
   Lås upp med `ssh vardagsrum-unlock`.
8. Testa också att **lokal** upplåsning vid konsolen fortfarande fungerar (omstart nummer två, valfritt men rekommenderat), och dokumentera i `references/livingroom-host.md`.

### Går det snett (servern nåbar bara vid tangentbordet)

- Startar den inte upp till prompten, eller `omarchy-splash` och `encryptssh` krockar: håll **mellanslag** vid start och välj en äldre post om en sådan finns, eller starta Omarchy-/Arch-USB, lås upp `sda2` (`cryptsetup open /dev/sda2 root`), montera, och återställ:
  ```
  # i chroot eller på den uppstartade servern:
  sudo rm /etc/mkinitcpio.conf.d/zz-dropbear.conf
  sudo omarchy-boot-cmdline unset dropbear-net
  sudo omarchy-boot-rebuild
  # eller kopiera tillbaka /root/uki-backup/*.efi till /boot/EFI/Linux/
  ```
- `netconf` hittar inget DHCP-svar i 60 s: initramfs fortsätter till lokal prompt ändå (lösenfras vid konsolen fungerar fortfarande).
- Alternativ utan nätverk i initramfs: acceptera lokal upplåsning och skaffa ett UPS så att strömavbrott inte startar om maskinen. En nyckelfil på USB eller TPM är **inte** rekommenderat här (2013-maskin utan TPM; nyckeln på stickan följer med vid stöld).
