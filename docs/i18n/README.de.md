<div align="center">

![El1xr: Grand Theft Auto VI für Xbox Series auf einem Windows-PC. Etwa 24 fps bei 1440p in der offenen Welt über eine 30-minütige Sitzung auf einer RTX 5090 ohne Abstürze, 0 abgelehnte Pipelines, 24,6 s vom Start bis zur Spielwelt, spielbar seit dem 29. November 2026](../images/hero.svg)

[English](../../README.md) · [Français](README.fr.md) · [Español](README.es.md) · **Deutsch** · [Italiano](README.it.md) · [Português](README.pt-BR.md) · [日本語](README.ja.md) · [中文](README.zh-CN.md) · [Русский](README.ru.md)

</div>

El1xr führt die Xbox-Series-Version von Grand Theft Auto VI (Build 1.0.2.1) auf einem Windows-PC aus. Es ist das Projekt von Bone/Nevaa. Der x86-64-Code des Spiels selbst läuft nativ auf deinem Prozessor. Seine Konsolen-Systemaufrufe, Direct3D-12.X-Befehle und RDNA-2-Shader werden zur Laufzeit für den PC übersetzt. Es gibt keine CPU-Emulation und keine Spielinhalte in diesem Repository: Du bringst deine eigene Kopie mit.

## Status

> [!NOTE]
> **Stand 29. November 2026: GTA VI (Xbox Series, Build 1.0.2.1) startet, erreicht die Menüs und ist unter Windows in der offenen Welt spielbar.** Im offenen Spiel auf einer RTX 5090 + Ryzen 9 9950X3D bei 2560x1440 (1440p) läuft das Spiel mit **etwa 24 fps über eine 30-minütige Sitzung, stabil ohne Abstürze und ohne GPU-Treiber-Resets**. Ozeanwasser, schattierte Außen- und Innenbereiche, die 1440p-HUD-Skalierung und die Stabilität der Innenbeleuchtung sind im Standardprofil des Launchers behoben, bei **0 abgelehnten GPU-Pipelines**. Das frühere ruhige Benchmark-Paar von Batch 5 in der Diner-Szene (28. November, vor den Korrekturen vom 29. November) maß 15,5-17,0 fps bei 3840x2160 Ausgabe, aus 2560x1440 gerendert. Das nächste Ziel sind stabile 30 fps, gefolgt vom verbleibenden visuellen Feinschliff (etwa Spiegel).

![Meilensteine: Start, Hauptmenü und im Spiel bis 24. November 2026; spielbar am 27. November 2026, jetzt etwa 24 fps bei 1440p über 30 Minuten ohne Abstürze; als Nächstes 30 fps; Stabilität in Arbeit](../images/milestones.svg)

| Meilenstein | Status | Beleg | Datum |
|---|---|---|---|
| Programm läuft | Erledigt | Die ausführbare Datei der Xbox-Series-Version 1.0.2.1 startet unter Windows. Ihr x86-64-Code läuft nativ. | bis 24. Nov. 2026 |
| Erstes Bild | Erledigt | Die Startanimation und die rechtlichen Hinweise werden ohne Flackern dargestellt. | bis 24. Nov. 2026 |
| Hauptmenü | Erledigt | Profilbildschirm, Ersteinrichtung, rechtliche Hinweise, Ladebildschirm und Pausenmenü funktionieren. Die Menüs laufen mit 30 fps (RTX 4070 SUPER). | bis 24. Nov. 2026 |
| Im Spiel | Erledigt | Das Spiel erreicht die offene Welt, und die Figur lässt sich steuern. Eine 13-minütige Sitzung im Gefängnis lief mit etwa 4 fps (RTX 4070 SUPER). | bis 24. Nov. 2026 |
| Spielbar | Erledigt, kurz vor 30 fps | Das Spielen in der offenen Welt läuft mit etwa 24 fps bei 2560x1440 (1440p) über eine 30-minütige Sitzung ohne Abstürze (RTX 5090 + Ryzen 9 9950X3D). Ein früheres ruhiges Diner-Paar aus Batch 5 maß 15,5-17,0 fps (nach Frames gewichtet, 28. Nov.). | 29. Nov. 2026 |
| Story-Fortschritt | Erste zwei Missionen abgeschlossen | Ein Mitwirkender hat die ersten beiden Missionen in einer 45-minütigen Sitzung mit etwa 2 fps abgeschlossen (RTX 4070 SUPER; gemeldet, nicht aus Logs gemessen). Alle Zwischensequenzen laufen vollständig. Unter Linux (Proton, RX 9070 XT) kam ein 23-minütiger Lauf über den Prolog hinaus bis in Kapitel 1. | 25. Nov. 2026 |
| 30 fps | Nahe dran (~80 %) | Etwa 24 fps (~42 ms/Frame) in der offenen Welt bei 1440p gegenüber dem Ziel von 33,3 ms (RTX 5090 + Ryzen 9 9950X3D). | 29. Nov. 2026 |
| Stabil | 30 Min. offene Welt, 0 Abstürze | Eine 30-minütige Sitzung in der offenen Welt bei 1440p lief stabil ohne Abstürze und ohne GPU-Treiber-Resets; der 15-minütige automatisierte lange Lauf hielt den privaten Speicher ab Minute 5 flach. Der Stillstand von 8-9 s beim Betreten der Spielwelt trat über 47+ Starts nicht wieder auf, und große Rendering-Fehler (fehlender Ozean, schwarze Schatten, Innenraum-Stroboskop, 1440p-HUD-Skalierung) sind behoben. Eine 64-GB-Auslagerungsdatei wird für Spitzen beim Commit weiterhin empfohlen, und Spiegel/Reflexionen bei ausgeschaltetem RT sind noch offen (siehe Bekannte Probleme). | 29. Nov. 2026 |

## Leistung

![Auf einen Blick: etwa 24 fps bei 1440p in der offenen Welt über 30 Minuten ohne Abstürze, 0 abgelehnte GPU-Pipelines, 0 Beleuchtungsflackern in Innenräumen und im Diner, 2,9 GB GPU-Pufferspeicher nach 180 s (vorher 4,5 GB)](../images/stats.svg)

| Messgröße (RTX 5090 + Ryzen 9 9950X3D) | Jetzt | Ziel |
|---|---|---|
| Bildrate in der offenen Welt bei 2560x1440 (1440p), 30-minütige Sitzung | **~24 fps (0 Abstürze)** | 30+ fps |
| Diner-Szenen-Benchmark, 20-80 s nach Eintritt in die Welt (nach Frames gewichtet, Batch-5-Teil-AC-Paar, 2560x1440 auf 3840x2160) | 15,5-17,0 fps | 30+ fps |
| Frame im 99. Perzentil in dieser Diner-Minute (Median der 5-Sekunden-Fenster) | 174-190 ms | |
| CPU-Zeit zur Vorbereitung eines Frames (Batch-5-Basis) | 15,7-21,2 ms | unter der GPU-Zeit |
| Abgelehnte GPU-Pipelines | **0** (vorher 1-7) | 0 |
| Vom Start bis zum ersten Bild der Spielwelt | 23,1-24,6 s | |
| Stillstand beim Betreten der Spielwelt | keiner in 47+ Starts; schlechtester Frame eines Laufs 771-832 ms | keine Ruckler |
| Perioden-2-Beleuchtungsflackern in Innenräumen und im Intro | **0** (vorher 349 pro Lauf) | keines |
| Dunkle Ein-Frame-Blitze im Diner | **0** (vorher 12-19 pro Lauf) | keine |
| GPU-Pufferspeicher nach 180 s | 2,9 GB (vorher 4,5 GB) | |

Die erste Zeile stammt aus einer 30-minütigen Sitzung in der offenen Welt auf dem Build vom 29. November (RTX 5090 + Ryzen 9 9950X3D, 2560x1440): etwa 24 fps, stabil ohne Abstürze und ohne GPU-Treiber-Resets. Die Zeilen 2 und 3 stammen aus dem letzten ruhigen Basispaar von Batch 5 (Teil AC, Läufe 04_s0 und 07_s0b, 28. November, vor den Korrekturen vom 29. November): Frames geteilt durch Sekunden über die Minute von 20 bis 80 s nach dem Erscheinen der Spielwelt, in der Diner-Szene, bei der 3840x2160-Ausgabe des Spiels (vom eigenen Upscaler des Spiels aus 2560x1440 gerendert), mit ausgeschalteter GPU-Kosten-Diagnose. In diesen Läufen waren ein Profiler der Deskriptortabellen und ein Log der Rechnerlast an, und andere Programme belegten 5,6-8,2 Kerne. Die Szene allein verschiebt die Bildrate um etwa 1,5 fps, Unterschiede unter 2 fps sind daher Rauschen. Die übrigen Werte aus Batch 5 stammen aus früheren Batch-5-Paaren mit den damals aktiven Schaltern.

![Wohin ein Frame geht: Spiel-Passes 22,8 ms, GPU-Arbeit von El1xr 7,0 ms, nicht erfasst 3,8 ms, GPU-Leerlauf 6,2 ms, gemessen an der 33,3-ms-Linie für 30 fps](../images/frame-budget.svg)

Das letzte GPU-Zeitprofil, aufgenommen vor Batch 3, ergab etwa 40 ms für einen eingependelten Frame, wovon die Render-Passes des Spiels selbst 22,8 ms brauchen. In Batch 5 lief DLSS-Upscaling von 2561x1440 auf 3840x2160 mit 21,8-22,0 fps, genauso wie der eigene Upscaler des Spiels, der in 2560x1440 rendert (20,1-22,2 fps). Beide rendern etwa gleich viele Pixel, daher zeigt dieser Vergleich nicht, ob die CPU oder die GPU den Frame begrenzt, und das Rendern in vollen 3840x2160 läuft derzeit nicht (siehe Bekannte Probleme). Die meisten in Batch 5 behaltenen Änderungen senken die CPU-Zeit pro Frame. Diese Bildraten verwenden die ältere Messung, die höher liegt.

![Batch 5: Mit dem Ladepaket sank die Zeit vom Start bis zum ersten Bild der Spielwelt von 26,2-26,7 s auf 23,1-24,6 s; mit TABLE_NULL_ONCE sanken die dunklen Ein-Frame-Blitze im Diner von 12-19 pro Lauf auf 0; mit HEAP_WARM dauerte das erste Bild der Spielwelt 614-702 ms statt 781-1048 ms](../images/load-times.svg)

Batch 5 hat diese Änderungen behalten, die der Launcher jetzt standardmäßig einschaltet. Die Schalter aus Batch 3 und 4 bleiben an. Die Bildraten, die in Batch 5 für einzelne Schalter gemessen wurden, stammen jeweils aus nur einem Laufpaar und halten der strengeren Messung, die seitdem gilt (zwei Paare, ein festes Szenenfenster, Unterschiede unter 2 fps gelten als Rauschen), nicht stand; deshalb steht hier keine.

- **Schnelleres Laden** (`VICTORY_TEXTURE_HEAPS=1`, `VICTORY_TEXTURE_BLOCK_THREAD=1`, `VICTORY_DSTORAGE_STAGING_MB=256`, `VICTORY_DSTORAGE_POLL_WAIT=1`, `VICTORY_BAKE_STAGE_ALL=1`): Gestreamte Texturen teilen sich große Speicherblöcke, die auf einem eigenen Thread angelegt werden, bis zu 256 MiB an DirectStorage-Lesevorgängen sind gleichzeitig unterwegs statt 32, die Abfrage des Spiels nach fertigen Lesevorgängen kehrt zurück, sobald diese fertig sind, und Bake-Passes werden beim Laden gemeinsam bereitgestellt. In zwei ruhigen Paaren sank die Zeit vom Start bis zum ersten Bild der Spielwelt von 26,7 auf 24,6 s und von 26,2 auf 23,1 s.
- **Diner-Flackern behoben** (`VICTORY_TABLE_NULL_ONCE=1`): Im Diner wurde der Hintergrund etwa alle 2 s für einen Frame dunkel, 12-19 Mal pro Lauf. Eine Deskriptortabelle leerte den Slot einer Textur jedes Mal, wenn die Vorbereitungsarbeit dieser Textur verworfen wurde; jetzt wird ein Slot höchstens einmal geleert. Mit eingeschaltetem Schalter trat weder in einem 110-Sekunden-Lauf noch in zwei 18-Sekunden-Testabschnitten ein solcher Frame auf, ohne messbare Kosten.
- **Kein Stillstand mehr beim Betreten der Spielwelt** (`VICTORY_RAW_CHECK=2`): Indirekte Draw-Records, die die Shader des Spiels schreiben, werden geprüft, bevor sie ausgeführt werden. Früh in Batch 5 fror jeder Lauf etwa 4 s nach dem Betreten der Spielwelt für 8,2-9,0 s ein (5 von 5); keiner der 47 Starts, die nach dieser Änderung geprüft wurden, blieb stehen.
- **Weniger CPU-Zeit pro Frame**:
  - `VICTORY_SKIP_WC_BACK=1`: Große Shader-Schreibvorgänge in Write-Combining-Speicher bleiben auf der Grafikkarte, statt zurückkopiert zu werden.
  - `VICTORY_CARD_BLOCK_REUSE=1`: GPU-Speicherstücke werden genullt und wiederverwendet, statt neu angelegt zu werden. Nach 180 s lag der GPU-Pufferspeicher bei 2,9 GB statt 4,5 GB.
  - `VICTORY_SEND_THREAD=1` und `VICTORY_CARD_RECORD_SEND=1`: Befehlslisten werden auf einem eigenen Thread abgeschickt und GPU-Synchronisationslisten dort aufgezeichnet. Die Sendezeit auf dem Frame-Thread sank von 1,56 auf 0,11 ms.
  - `VICTORY_FLUSH_BESIDE=1`, `VICTORY_RESET_ASIDE=1`, `VICTORY_COPIED_SHARED=1`, `VICTORY_TEXTURE_HASH_BEHIND=1`, `VICTORY_RESULT_RING=1` sowie `VICTORY_WIDE_WAKE_ONE=1` mit `VICTORY_WAIT_SPIN=50`: kleinere Einsparungen bei der CPU-Arbeit jedes Frames.
- **Schnelleres Betreten der Spielwelt** (`VICTORY_HEAP_WARM=1`): Die Host-Kopien der View-Heaps des Spiels werden auf dem Ladebildschirm angelegt, daher dauerte das erste Bild der Spielwelt 614 ms statt 1048 ms (zweites Paar; erstes Paar 781 auf 702 ms).
- **Günstigeres Umgebungslicht** (`VICTORY_AMBIENT_ONCE=1`): Der Ersatz für die Umgebungsbeleuchtung des Spiels zählt nur eine Lichtreflexion.

In den letzten Teilen von Batch 5 (28. November) wurden auch diese Änderungen behalten; der Launcher schaltet sie ein:

- **Fensterbank im Gefängnis behoben** (`VICTORY_VIEW_REPOINT=1` mit `VICTORY_STALE_PACKED=1`): Textur-Views, die eine überlappende View ausgelassen hatte, werden neu erstellt, sobald der Speicher darunter gemappt oder beschrieben wird, statt zu warten, bis der Textur-Sweep sie findet. Die Fensterbank war in 2 von 2 Läufen ab dem ersten Gefängnis-Frame richtig; ohne das Paar war sie in 3 von 5 jüngeren Läufen in den ersten 2-5 s der Einstellung falsch. Die dunklere Fensterbank später in der Einstellung ist die Beleuchtung des Spiels selbst.
- **Keine Bake-Hänger mehr in der Spielwelt** (`VICTORY_BAKE_WORLD_OWN=1`): In der Spielwelt erzeugt ein Bake-Draw für Gesicht oder Haut nur die Texturen, die er liest. In seinem Lauf meldete die Bake-Überwachung 0 Hänger in der Spielwelt, gegen 93 und 98 in den beiden Basisläufen.
- **Keine abgelehnten Pipelines** (`VICTORY_HEAP_VIEW_ADDRESS=1`, `VICTORY_MASK_ELSEWHERE=1`, `VICTORY_VOLUMETRICS_WIDE=2`): Die Shader für Schattenstrahlen und Wasser-Volumetrie, die abgelehnt wurden, werden jetzt übersetzt. In einem Diner-Lauf mit vorgewärmtem Cache wurde keine Pipeline abgelehnt, weder im Spiel noch im Voraus (1 und 6-7 in den Basisläufen), und die Bilder waren sauber. Unterwasserszenen wurden damit noch nicht geprüft.
- **Weniger Speicher** (`VICTORY_HEAP_POOL_TRIM=1`, `VICTORY_DROP_DXIL_AHEAD=1`, `VICTORY_TRIM_IDLE_RINGS=1`), nacheinander eingeschaltet in einem einzigen Diner-Start: Leere Blöcke der Heap-Pools werden zurückgegeben (832 MB freigegeben, Prozessspeicher 0,72 GB niedriger), übersetzter Shader-Code wird auch nach dem Vorab-Übersetzen aus dem Speicher entfernt (585 MB auf 0), und ungenutzte Upload- und Staging-Ringe werden verkleinert (Prozessspeicher 0,99 GB niedriger). Keine neuen langsamen Frames.
- **Ebenfalls an, ohne gemessene Wirkung auf die Bildrate:** die Streaming-Gruppe (`VICTORY_SWEEP_FAST=1`, `VICTORY_PLACED_FIRST_MIP_ARRAY=1`, `VICTORY_POOL_FENCE_REST=1`), schnellere Deskriptortabellen (`VICTORY_TABLE_FAST_ALLOC=1`, `VICTORY_TABLE_CBV_FAST=1`), Budgets indirekter Draws im Speicher der Karte (`VICTORY_BUDGET_ON_CARD=1`), Mesh-Pipelines aus gemeinsam übersetzten Programmen (`VICTORY_MESH_LINK=1`), Wave-Shader unter einem Lock übersetzt (`VICTORY_WIDE_LOCK=1`), Sauberkeitsprüfungen ohne Lock (`VICTORY_CLEAN_LOCKFREE=1`) und Detiling-Kopien fester Größe (`VICTORY_DETILE_FIXED_RUNS=1`).

Am 29. November 2026 kam eine Reihe von Korrekturen für Open-World-Rendering und Stabilität hinzu, die im Launcher standardmäßig aktiv sind:

- **Meeresoberfläche, Wasserstreifen und Bootsphysik wiederhergestellt** (`VICTORY_RAW_INDIRECT_BARRIER=1`, `VICTORY_WAVE_PAIRS_VT=1`, `VICTORY_OCEAN_BACK_TILED=1`): Der Übergang von durch Compute-Shader geschriebenen indirekten Argumentpuffern (`UNORDERED_ACCESS -> INDIRECT_ARGUMENT`) vor rohem `ExecuteIndirect` stellte die fehlende Meeresoberfläche wieder her; gepaarte Wave64-Wasser-Volumetrie entfernte waagerechte schwarze Blockstreifen bei Erhalt der türkisfarbenen Wasserbeleuchtung; und das Zurückkopieren der Ozean-Höhenkarte im Modus 27 (`SW_64KB_R_X`) stellte den korrekten Bootsauftrieb wieder her.
- **Schwarze Schatten, dunkle Innenräume, überstrahlendes Glas und weiße Punkte in Innenräumen behoben** (`VICTORY_AMBIENT_DAY=0.25`, `VICTORY_AMBIENT_FLOOR=0.05`, `VICTORY_AMBIENT_AIR_LOCAL=1`, `VICTORY_AMBIENT_COLOR_BOUND=1`, `VICTORY_AMBIENT_REFLECT=2`, `VICTORY_AMBIENT_SKY_BOUND=1`, `VICTORY_AMBIENT_CHROMA_SCRUB=1`, `VICTORY_AMBIENT_DEPTH_CHECK=1`, `VICTORY_RAYMISS_LEAVE_OUT=1`): Belichtungskalibriertes Tageslicht-Umgebungslicht und ein indirekter Unterboden ersetzten pechschwarze Außensilhouetten und dunkle Innenräume durch volle Schattendetails, beseitigten überstrahltes weißes Glas sowie Plastikglitzern auf Böden und senkten weiße Punkte in Innenräumen um 83-89 % (0 in dunklen Innenräumen).
- **Beleuchtungs-Stroboskop in Innenräumen und im Intro behoben** (`VICTORY_AMBIENT_ONCE_SUB=1`): Subtraktive Ein-Bounce-Rückkopplung ersetzte die multiplikative Oszillation, die Innenbeleuchtung alle zwei Frames zwischen hell und dunkel blinken ließ (349 Welt-Flackerer auf 0 gesenkt).
- **1440p-HUD- und Menü-Skalierung behoben** (`VICTORY_HUD_LAYOUT_4K=1`): Unterhalb von 4K-Ausgabe legt das Spiel HUD, Minimap und Pausen-Karte in 3840x2160 an und skaliert sie herunter, passend zu den 4K-Proportionen statt einer um Faktor 1,5 zu großen Oberfläche.
- **Weitere behaltene Änderungen aus Batch 5AF**: `VICTORY_LAND_BEFORE_REMAP=1`, `VICTORY_BUDGET_END_NO_WAIT=1`, `VICTORY_SUBPAGES_SKIP=1`, `VICTORY_HEAP_KEEP_BATCH=1`, `VICTORY_HEAP_NET_SPREAD=1` (Ruckler von 7 auf 1 gesenkt), `VICTORY_AMBIENT_TILED=1`, `VICTORY_SCRUB_KEEP_INT=1`, `VICTORY_FIXED_TRIPS_CHAIN=1` (vollere Innenbeleuchtung), dazu das kompakte Spieler-F9-Menü (`VICTORY_MENU_PLAYER=1`), der Live-Randlos-/Fenstermodus (`VICTORY_WINDOW_MODE`) und der F8-Trainer (`VICTORY_MOD_MENU=1`).

Upscaling auf 3840x2160 Ausgabe stürzt nicht mehr ab: Drei Starts mit Upscaling liefen ohne Division durch null (0xc0000094). DLSS-Upscaling sieht scharf aus, bringt aber keine höhere Bildrate als der eigene Upscaler des Spiels, der dieselben 2560x1440 rendert. DLSS-Frame-Generation (`-FrameGen` oder Frame generation = dlss im F9-Menü) zeigt etwa zwei Frames für jeden echten an; sie bleibt standardmäßig aus, bis die erzeugten Frames mit eigenen Augen geprüft wurden. Batch 5 hat außerdem Schalter verworfen, die etwas kaputt machten, darunter `PIPELINE_PIECES` (schwarzer Bildschirm), `GUARD_PUBLISH_TRY` (ein Absturz) und `SPLIT_RAW` (Hänger). Raytracing (Raytracing = on im F9-Menü oder `VICTORY_RAY_TRACING=on`) läuft jetzt mit etwa derselben Bildrate wie ohne, statt mit 0,6-1,1 fps: 19,7 fps mit und 17,6 fps ohne Raytracing in direkt aufeinanderfolgenden Läufen am Haus (29. November). Es braucht viel Videospeicher (im Test etwa 20 GB der 32 GB der RTX 5090) und bleibt daher standardmäßig aus.

### Langer Lauf

Gemessen: 15 min 00 s auf RTX 5090 + Ryzen 9 9950X3D, Ausgabe 3840x2160, eigenes Upscaling des Spiels, Launcher-Standards mit Überschreibungen, Build ee99ef6f.

| Durchschnitt | 1 % Low | 0,1 % Low | Median-Frame | Frame im 99. Perzentil |
| --- | --- | --- | --- | --- |
| 20,1 fps | 5,8 fps | 1,9 fps | 46,5 ms | 106,5 ms |

| Frames über | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| Pro Minute | 450,66 | 14,53 | 0,73 |
| Im Lauf | 6760 | 218 | 11 |

Vom Start bis zum ersten Frame der Spielwelt vergingen 37,1 s. Abgelehnte Pipelines: 1. Treiber-Resets während des Laufs: 0.

Berechnet von `tools/dev.py report` aus dem Log des Laufs (18068 Frames ab dem ersten Frame der Spielwelt, Laden eingeschlossen). Die 1-%- und 0,1-%-Lows sind die durchschnittliche Bildrate der langsamsten 1 % und 0,1 % der Frames.

Das ist ein automatisierter 15-Minuten-Lauf, der Stabilität und Speicher neben der oben genannten 30-minütigen Sitzung in der offenen Welt misst: Er begann im Diner und stand ohne Eingabe ab der zweiten Minute am Gefängnisfenster. In seinen ersten 9 Minuten belegte der Test eines anderen Programms etwa 11 CPU-Kerne; die Minuten 10 bis 15 liefen ohne ihn mit 20,6-25,0 fps und einem Frame im 99. Perzentil von 64-81 ms. Der Speicher des Spiels wuchs in den ersten 5 Minuten um 6,9 GB und blieb danach gleich (91 MB mehr über die letzten 10).

### Testrechner

| Komponente | Modell |
|---|---|
| GPU | NVIDIA GeForce RTX 5090, 32 GB, Treiber 621.24 |
| CPU | AMD Ryzen 9 9950X3D, 16 Kerne / 32 Threads |
| Arbeitsspeicher | 64 GB DDR5-6000 |
| Auslagerungsdatei | 64 GB (Commit-Limit 142 GB) |
| Mainboard | MSI PRO B650-P WIFI |
| Speicher | NVMe-SSDs (Samsung 990 EVO Plus) |
| Betriebssystem | Windows 11 (Build 26200) |
| Spiel | GTA VI für Xbox Series, Build 1.0.2.1 (deine eigene Kopie) |

Alle aktuellen Werte stammen von diesem Rechner. Ältere Werte in diesem README wurden auf einer RTX 4070 SUPER (Windows) oder einer RX 9070 XT (Linux) gemessen, und das ist jeweils angegeben.

## Funktionsweise

![Funktionsweise: Der x86-64-Code des Spiels läuft nativ auf der CPU; Konsolen-Systemaufrufe gehen an den HLE-Kernel unter Windows; D3D12.X-Befehle werden als Direct3D 12 des Host-Systems neu aufgebaut; RDNA-2-Shader werden nach DXIL übersetzt und zwischengespeichert](../images/how-it-works.svg)

- **Spielcode** wird unverändert geladen und ausgeführt. Xbox Series und Windows-PC teilen sich den x86-64-Befehlssatz, daher wird kein einziger Befehl emuliert.
- **Systemaufrufe** an den Konsolen-Kernel und die GDK-Bibliotheken bedient die High-Level-Emulation (HLE) von El1xr auf Basis von Windows: Speicher, Threads, Dateien und Systemdienste.
- **Lesezugriffe auf die Festplatte**: Die DirectStorage-Anfragen des Spiels bedienen eigene Worker-Threads von El1xr, mit bis zu 256 MiB gleichzeitig unterwegs. Gestreamte Texturen liegen in gemeinsamen Speicherblöcken: in einem typischen Lauf etwa 115.000 Texturen in 116 Blöcken.
- **Grafik**: Die Direct3D-12.X-Befehlslisten, der Speicher und die Ressourcen der Konsole werden als Standard-Direct3D-12 auf deiner GPU neu aufgebaut. Befehlslisten werden von einem eigenen Thread abgeschickt, sodass der Frame-Thread des Spiels weniger von dieser Arbeit erledigt.
- **Deskriptor-Heaps**: Das Spiel adressiert bis zu 1.245.184 Deskriptor-Slots (seine Tabelle der Textur- und Puffer-Views). El1xr spiegelt sie in einen einzigen Host-Heap mit etwa 1.000.000 Slots, den es mit seinen eigenen Views teilt, und legt die Host-Kopien auf dem Ladebildschirm an. Wie der Rest hineinpasst, ist noch offen (siehe Bekannte Probleme).
- **Shader**, die für die RDNA-2-GPU der Konsole kompiliert wurden, werden nach DXIL übersetzt. Bis auf 6 der 26.148 Shader-Programme des Spiels lassen sich alle übersetzen, und jede Übersetzung wird auf der Festplatte zwischengespeichert. `dev.py prewarm` baut die 25.751 GPU-Pipelines des Spiels vor einem Lauf, sodass sie nicht während des Spielens kompiliert werden.

## Ausführen

Du brauchst deine eigene Kopie des Spiels, Windows 10 oder 11, eine GPU mit Shader Model 6.6 und Mesh-Shadern sowie Rust.

```powershell
tools\lancer_victory.ps1 -GameDir <Spielordner> -Precompile -Warm   # erster Start
tools\lancer_victory.ps1 -GameDir <Spielordner>                     # danach
```

Der erste Start baut El1xr und übersetzt die Shader des Spiels, bevor das Spiel startet. Der [Schnellstart](../running-gta6.md#quick-start-el1xr-november-2026) (auf Englisch) nennt jeden Schritt, die 64-GB-Auslagerungsdatei eingeschlossen.

Die vollständige Anleitung (Installation, Einstellungen, Fehlerbehebung) steht in [docs/running-gta6.md](../running-gta6.md).

> [!IMPORTANT]
> Dieses Repository enthält keine Spieldateien, Schlüssel oder ausführbaren Dateien und erklärt nicht, wie man sie bekommt.

<details>
<summary>Befehle für Entwickler</summary>

```powershell
python tools/dev.py build      # Release-Build
python tools/dev.py prewarm    # alle Shader offline übersetzen (etwa 45 s)
python tools/dev.py bench --quiet --seconds 200   # gemessener Spiellauf
python tools/dev.py gate       # alle Tests, schlägt bei jeder Warnung fehl
```

</details>

## Bekannte Probleme

- **Spiegel.** Badezimmer- und Fahrzeug-Seitenspiegel werden mit und ohne Raytracing schwarz gerendert: Der Spiegel-Pass liest eine Textur über einen Deskriptor-Index jenseits der Grenze von 1.000.000 Views pro Heap der RTX 5090 (der Heap des Spiels hat 1.245.184 Plätze). Ein Fix ist in Arbeit.
- **Haut kann schwarz werden.** In manchen Läufen wird die Haut einer Figur, meist im Diner, für einige Sekunden komplett schwarz und kehrt dann zurück ([#35](https://github.com/kylepelham/El1xr/issues/35)).
- **Dunkle Quadrate über einem Fenster.** In der Eröffnungs-Zwischensequenz bedecken nach etwa 44 s treppenförmig angeordnete dunkle Quadrate das Fenster hinter Jason. Batch 5 hat zwei vermutete Ursachen ausgeschlossen; die Suche geht weiter.
- **Grenze des Deskriptor-Heaps.** Das Spiel adressiert bis zu 1.245.184 Deskriptor-Slots, der Host-Heap auf der RTX 5090 fasst aber etwa 1.000.000. In Läufen aus Batch 5 lagen 313.000-504.000 der aktiven Views des Spiels jenseits des Teils, den der Host-Heap fassen kann. Ein Weg, sie unterzubringen, wurde bisher nicht behalten.
- **Der Telefonbildschirm zeigt kein Bild** in der Tischaufnahme im Diner: Das gesprungene Glas wird gezeichnet, der Bildschirm darunter bleibt dunkel ([#115](https://github.com/kylepelham/El1xr/issues/115)).
- **Die Fotoansicht ist schwarz.** In der Gefängniszelle zeigt das Betrachten des Fotos aus der Nähe (LT zum Zoomen) einen schwarzen Bildschirm ([#337](https://github.com/kylepelham/El1xr/issues/337)). Wird untersucht.
- **Hoher Speicherverbrauch.** Der Spielprozess erreicht Spitzen von 33-35 GB. Mit einer zu kleinen Auslagerungsdatei stürzt er ab, wenn Windows der Commit-Speicher ausgeht. Der Test-PC läuft mit einer 64-GB-Auslagerungsdatei.
- **Natives 4K-Rendering geht der Speicher aus.** Das Rendern in vollen 3840x2160 (Skalierung 1.0) statt des eigenen Upscalings des Spiels aus 2560x1440 erschöpft derzeit den Speicher des Spiels. Daran wird gearbeitet ([#317](https://github.com/kylepelham/El1xr/issues/317)).
- **Langsames Streaming.** Nach dem Betreten der Spielwelt dauert es etwa 72 s, bis alle Assets geladen sind; bis dahin ploppen Objekte auf.
- **Der Frame wartet auf die CPU.** Einen Frame vorzubereiten und abzuschicken kostet 15,7-21,2 ms CPU-Zeit.
- **Raytracing ist standardmäßig aus.** Es läuft jetzt mit etwa derselben Bildrate wie ohne, braucht aber etwa 20 GB Videospeicher und ist daher nur auf Karten mit sehr viel Videospeicher wie der RTX 5090 praktikabel.
- **Ein einziger Referenzrechner.** Die aktuellen Werte stammen von der oben genannten RTX 5090. Andere GPUs wurden mit dem aktuellen Build noch nicht gemessen.

## Wie es weitergeht

Ziel sind stabile 30 fps bei 3840x2160 Ausgabe (vom eigenen Upscaler des Spiels aus 2560x1440 hochgerechnet) auf der RTX 5090, danach keine Ruckler und keine Grafikfehler. Jede neue Änderung bleibt standardmäßig ausgeschaltet, bis ruhige Testläufe sie bestätigen.

- **Weniger CPU-Zeit pro Frame**: Der Frame ist CPU-gebunden, daher verlagern die nächsten Batches weiter Arbeit für das Abschicken und die Texturprüfung vom Frame-Thread weg.
- **Die Quadrate am Fenster**, **Haut, die schwarz wird** ([#35](https://github.com/kylepelham/El1xr/issues/35)) und **die schwarze Fotoansicht** ([#337](https://github.com/kylepelham/El1xr/issues/337)).
- **Der Deskriptor-Heap**: die 1.245.184 Slots des Spiels im Host-Heap unterbringen.
- **Hardware-Raytracing auf den RT-Kernen**, was den Videospeicherbedarf von Raytracing senken und es auf kleineren Karten nutzbar machen würde.
- **DLSS-Frame-Generation als Standard**, sobald ihre erzeugten Frames mit eigenen Augen geprüft sind.

## In Zahlen

| Zahl | Was |
|---|---|
| 4700+ bestandene Tests | Rust-Crates (`cargo test`) und Python-Werkzeuge (`pytest`), ausgeführt von `dev.py gate` (4.712 bestanden, 0 Warnungen) |
| 26.148 Shader-Programme | von RDNA 2 nach DXIL übersetzt und auf der Festplatte zwischengespeichert; 6 lassen sich noch nicht übersetzen |
| 25.751 GPU-Pipelines | vor dem Spielen von `dev.py prewarm` gebaut |
| 0 abgelehnte Pipelines | auf der RTX 5090, in vorgewärmten Läufen mit dem Standardprofil des Launchers |

## Mitwirken

Issues und Pull Requests sind willkommen. Führe `python tools/dev.py gate` aus, bevor du einen Pull Request öffnest. Die Regeln stehen in [CONTRIBUTING.md](../../CONTRIBUTING.md). Fragen und Testberichte gehen an Bone/Nevaa auf Discord: **bonemeld**.

## Danksagungen

- **El1xr**: Bone/Nevaa.
- **VIctory**: Marvisak und seine Mitwirkenden ([VIctory](https://github.com/Marvisak/VIctory), GPL-3.0 oder später) sowie die Autoren der Forks, aus denen es zusammengesetzt wurde, darunter Neptune (VIctory Edit.) von Traffic & zm0kie.
- **AnyXboxX**: Looper_Salty und seine Mitwirkenden, das Projekt, von dem El1xr abgespalten wurde.
- **Die VIctory-Forks, von denen wir gelernt und Code portiert haben**, darunter fxceless/victory-fork, Peppacodes, Belobug, stellarr-studio/kelvaroq, uiliannn/VItoriaBr, DoubleGhosty/cool_fox, avatarmanz, 3cvil/M1LK, trustno1-coder, TaynanGT/Vice-Tay, Linox-IDK/LNX-victory, readmet3xt-lab/foxhound, RipcuBAN/victory-fork und Kemerd/VIctory-NVIDIA-RT.
- Jede Komponente und jeder Autor ist, Änderung für Änderung, in [THIRD_PARTY.md](../../THIRD_PARTY.md) genannt. Die frühere Geschichte des Projekts steht in [docs/history.md](../history.md).

## Lizenz

El1xr wird unter der [GNU GPL 3.0 oder später](../../LICENSE) verbreitet. Teile von Dritten behalten ihre eigene Lizenz: das `Task`-Modul von libHttpClient (MIT, `runtime/third_party/libhttpclient-task`) und die RDNA-2-Tabellen, die aus den öffentlichen Encoding-Tests von LLVM erzeugt wurden (Apache 2.0 mit LLVM-Ausnahme, `PrototypeScarlett/emu/rdna2_ops.py` und `rdna2_shapes.py`).
