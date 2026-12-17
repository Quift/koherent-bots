---
name: koherent-karta
description: Use when en kanban-arbetare startar ett koherent-kort.
---

# Koherent-karta — kontext innan arbete

1. **Börja med kartan:** api-anropet `koherent map $HERMES_KANBAN_TASK` ger pelare → mål → kontrakt → projekt → ärende → kort, klart-när, material och staket på en skärm. Det ersätter `master.md`/`planning/**`/`grep -r` i valvet och är det du kör först eftersom kartan läser kedjan ur databasen, redan filtrerad för din tenant.

2. **Så läses kartan:** kedjan (överst) visar var kortet hör hemma; klart-när visar ärendets brief; material visar spec/läsning/repo/produkt och dokumentens färskhet; staketraden visar vad du får röra. Behöver du allt (`--full` lyfter 45-radersbudgeten, aldrig staketet): `koherent map $HERMES_KANBAN_TASK --full`. Gå djupare med `koherent record get <slag> <id>` och `koherent search` i stället för `grep -r` i valvet.

3. **Kartan saknar ärende?** Säg det i kortets första kommentar och fortsätt med kortets egen body. Skapa inga `Case:`-rader själv — det är en mänsklig/archivist-uppgift, inte agentens.

4. **Stängda rötter** i staketraden (`planning/`, `journaling/`, `people/`) läser du aldrig som filer; använd `koherent record get`/`koherent search`, som är staketade per person och tenant.

5. **Ange inte `--tenant` själv:** servern ser inte korten och kan inte verifiera att tenanten är kortets (gränsen i §5.2). Låt `koherent map` ta tenanten ur kortet, så att du håller dig i din egen tenant.
