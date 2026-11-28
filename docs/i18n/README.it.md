<div align="center">

![El1xr: Grand Theft Auto VI per Xbox Series, su un PC Windows. Circa 16 fps nella scena del diner con uscita a 3840x2160 (renderizzata a 2560x1440 dall'upscaler del gioco stesso) su una RTX 5090 (pesati sui fotogrammi, due sessioni), 1 pipeline rifiutata, 24,6 s dall'avvio al mondo, giocabile al 28 novembre 2026](../images/hero.svg)

[English](../../README.md) · [Français](README.fr.md) · [Español](README.es.md) · [Deutsch](README.de.md) · **Italiano** · [Português](README.pt-BR.md) · [日本語](README.ja.md) · [中文](README.zh-CN.md) · [Русский](README.ru.md)

</div>

El1xr esegue la versione Xbox Series di Grand Theft Auto VI (build 1.0.2.1) su un PC Windows. È il progetto di Bone/Nevaa. Il codice x86-64 del gioco viene eseguito in modo nativo sul tuo processore. Le sue chiamate di sistema della console, i comandi Direct3D 12.X e gli shader RDNA 2 vengono tradotti per PC durante l'esecuzione. Non c'è alcuna emulazione della CPU e nessun contenuto del gioco in questo repository: la copia del gioco la porti tu.

## Stato

> [!NOTE]
> **Al 28 novembre 2026, GTA VI (Xbox Series, build 1.0.2.1) si avvia, raggiunge i menu ed è giocabile nel mondo aperto su Windows.** Nell'ultima coppia di sessioni a riposo (batch 5, RTX 5090, uscita 3840x2160, renderizzata a 2560x1440 dall'upscaler del gioco stesso) la scena del diner gira a circa 16 fps: 15,5 e 17,0 fps, pesati sui fotogrammi nel minuto che va da 20 a 80 s dopo la comparsa del mondo. È circa metà del prossimo obiettivo, 30 fps stabili. Poi verranno l'assenza di scatti e di difetti visivi. I valori precedenti di 21,6-26,0 fps venivano da una misura più vecchia che dà valori più alti (vedi Prestazioni).

![Traguardi: avvio, menu principale e in gioco entro il 24 novembre 2026; giocabile il 27 novembre 2026, ora circa 16 fps nella scena del diner; poi 30 fps; stabilità in corso](../images/milestones.svg)

| Traguardo | Stato | Riscontro | Data |
|---|---|---|---|
| Eseguibile avviato | Fatto | L'eseguibile Xbox Series 1.0.2.1 si avvia su Windows. Il suo codice x86-64 viene eseguito in modo nativo. | entro il 24 nov 2026 |
| Primo fotogramma | Fatto | L'animazione iniziale e le schermate legali vengono visualizzate senza sfarfallio. | entro il 24 nov 2026 |
| Menu principale | Fatto | Schermata del profilo, impostazioni del primo avvio, schermate legali, schermata di caricamento e menu di pausa funzionano tutti. I menu girano a 30 fps (RTX 4070 SUPER). | entro il 24 nov 2026 |
| In gioco | Fatto | Il gioco raggiunge il mondo aperto e il personaggio si muove sotto il controllo del giocatore. Una sessione di 13 minuti nella prigione è girata a circa 4 fps (RTX 4070 SUPER). | entro il 24 nov 2026 |
| Giocabile | Fatto, sotto la velocità obiettivo | Il gioco gira a circa 16 fps nella scena del diner con uscita a 3840x2160, renderizzata a 2560x1440 dall'upscaler del gioco stesso (RTX 5090; due sessioni a riposo del batch 5, pesate sui fotogrammi). Una misura più vecchia che dà valori più alti indicava 21,6-26,0 fps in sessioni da 110 a 460 secondi. | 28 nov 2026 |
| Avanzamento della storia | Prime due missioni completate | Un collaboratore ha completato le prime due missioni in una sessione di 45 minuti a circa 2 fps (RTX 4070 SUPER; riferito, non misurato dai log). Tutte le cutscene vengono riprodotte per intero. Su Linux (Proton, RX 9070 XT) una sessione di 23 minuti ha superato il prologo ed è arrivata al capitolo 1. | 25 nov 2026 |
| 30 fps | Non ancora | Circa 16 fps, ovvero circa 62 ms per fotogramma, contro l'obiettivo di 33,3 ms (RTX 5090, uscita 3840x2160 renderizzata a 2560x1440, scena del diner). | 28 nov 2026 |
| Stabile | In corso | Con le impostazioni predefinite, le sessioni di prova del batch 5 non hanno avuto reset del driver GPU né perdite del dispositivo. Il blocco di 8-9 s all'ingresso nel mondo, visto in 5 sessioni su 5 all'inizio del batch 5, non si è ripresentato nei 47 avvii controllati da quando i record indiretti grezzi vengono verificati. Il gioco può ancora andare in crash quando Windows esaurisce la memoria di commit, e i difetti visivi cambiano ancora da una sessione all'altra (vedi Problemi noti). | 28 nov 2026 |

## Prestazioni

![In breve: circa 16 fps nella scena del diner (15,5-17,0, pesati sui fotogrammi, due sessioni), 24,6 s dall'avvio al primo fotogramma del mondo (prima 26,7 s), 0 oscuramenti di un fotogramma nel diner (prima 12-19 a sessione), 2,9 GB di memoria dei buffer GPU dopo 180 s (prima 4,5 GB)](../images/stats.svg)

| Misura (RTX 5090, uscita 3840x2160 renderizzata a 2560x1440) | Ora | Obiettivo |
|---|---|---|
| Frame rate, scena del diner, da 20 a 80 s dopo la comparsa del mondo (pesato sui fotogrammi, due sessioni) | **15,5-17,0 fps** | 30+ fps |
| Fotogramma al 99° percentile in quel minuto (mediana delle finestre di 5 secondi) | 174-190 ms | |
| Frame rate, misura più vecchia che dà valori più alti (sessioni da 110 s; sessioni da 180 s e 460 s) | 21,6-22,4; 25,8-26,0 fps | |
| Tempo CPU per preparare un fotogramma | 15,7-21,2 ms | sotto il tempo della GPU |
| Pipeline GPU rifiutate | 1 | 0 |
| Dall'avvio al primo fotogramma del mondo | 23,1-24,6 s | |
| Blocco all'ingresso nel mondo | nessuno in 47 avvii; fotogramma peggiore di una sessione 771-832 ms | nessuno scatto |
| Fotogrammi oltre 250 ms nel mondo | 3-6 per sessione di 110 s | nessuno |
| Lampi scuri di un fotogramma nel diner | 0 (prima 12-19 per sessione) | nessuno |
| Memoria buffer GPU dopo 180 s | 2,9 GB (prima 4,5 GB) | |

Le prime due righe vengono dall'ultima coppia di base a riposo del batch 5 (parte AC, sessioni 04_s0 e 07_s0b), misurata come i test più recenti: fotogrammi diviso secondi nel minuto che va da 20 a 80 s dopo la comparsa del mondo, nella scena del diner, all'uscita 3840x2160 del gioco (il gioco renderizza a 2560x1440 e fa da sé l'upscaling), con la diagnostica del costo GPU disattivata. In quelle sessioni erano attivi un profiler delle tabelle dei descrittori e un log del carico della macchina, e altri programmi occupavano 5,6-8,2 core. La scena da sola sposta il frame rate di circa 1,5 fps, quindi considera rumore le differenze sotto i 2 fps. Gli altri valori vengono da sessioni precedenti del batch 5, con gli switch che il launcher attivava allora (le modifiche tenute più avanti nel batch 5, sotto, sono venute dopo), ciascuno da una o due coppie di sessioni: i valori su 110 secondi da due coppie di sessioni di caricamento consecutive, quello su 180 secondi dalla coppia di `CARD_BLOCK_REUSE` e quello su 460 secondi da un avvio di prova della CPU. Il loro frame rate è la mediana delle finestre di 5 secondi sulla seconda metà dei fotogrammi di una sessione nel mondo, una misura più vecchia che dà valori più alti (24,3 contro 18,6 fps in una sessione). Le compilazioni erano sospese in ogni sessione, ma l'uso della CPU degli altri programmi viene registrato solo dalla parte AC. In ogni sessione era attiva una parte dei log diagnostici.

![Dove va un fotogramma: passate del gioco 22,8 ms, lavoro GPU di El1xr 7,0 ms, non misurato 3,8 ms, GPU inattiva 6,2 ms, rispetto alla soglia di 33,3 ms per i 30 fps](../images/frame-budget.svg)

L'ultimo profilo dei tempi GPU, misurato prima del batch 3, indicava circa 40 ms per un fotogramma stabilizzato, di cui 22,8 ms servono alle passate di rendering del gioco stesso. Nel batch 5, l'upscaling DLSS di un rendering a 2561x1440 fino a 3840x2160 ha girato a 21,8-22,0 fps, come l'upscaler del gioco stesso, che renderizza a 2560x1440 (20,1-22,2 fps). Entrambi renderizzano circa lo stesso numero di pixel, quindi questo confronto non mostra se a limitare il fotogramma sia la CPU o la GPU, e il rendering a 3840x2160 pieni oggi non funziona (vedi Problemi noti). La maggior parte delle modifiche tenute nel batch 5 riduce il tempo CPU per fotogramma. Questi frame rate usano la misura più vecchia, che dà valori più alti.

![Batch 5: con il pacchetto di caricamento, dall'avvio al primo fotogramma del mondo da 26,2-26,7 s a 23,1-24,6 s; con TABLE_NULL_ONCE, lampi scuri di un fotogramma nel diner da 12-19 per sessione a 0; con HEAP_WARM, il primo fotogramma del mondo ha richiesto 614-702 ms invece di 781-1048 ms](../images/load-times.svg)

Il batch 5 ha tenuto queste modifiche, ora attive per impostazione predefinita nel launcher. Gli switch dei batch 3 e 4 restano attivi. I frame rate misurati per singoli switch nel batch 5 venivano ciascuno da una sola coppia di sessioni e non reggono alla misura più rigorosa usata da allora (due coppie, una finestra fissa della scena, differenze sotto i 2 fps considerate rumore), quindi qui non ne viene riportato nessuno.

- **Caricamento più rapido** (`VICTORY_TEXTURE_HEAPS=1`, `VICTORY_TEXTURE_BLOCK_THREAD=1`, `VICTORY_DSTORAGE_STAGING_MB=256`, `VICTORY_DSTORAGE_POLL_WAIT=1`, `VICTORY_BAKE_STAGE_ALL=1`): le texture in streaming condividono grandi blocchi di memoria creati su un thread dedicato, fino a 256 MiB di letture DirectStorage sono in corso invece di 32, il controllo del gioco sulle letture da disco completate ritorna appena queste finiscono e i passaggi di bake vengono preparati insieme durante il caricamento. In due coppie a riposo, il tempo dall'avvio al primo fotogramma del mondo è sceso da 26,7 a 24,6 s e da 26,2 a 23,1 s.
- **Sfarfallio del diner corretto** (`VICTORY_TABLE_NULL_ONCE=1`): nel diner lo sfondo diventava scuro per un fotogramma circa ogni 2 s, 12-19 volte per sessione. Una tabella di descrittori svuotava lo slot di una texture ogni volta che il lavoro di preparazione di quella texture veniva scartato; ora uno slot viene svuotato al massimo una volta. Con lo switch attivo non è comparso nessun fotogramma del genere né in una sessione di 110 secondi né in due segmenti di prova da 18 secondi, senza costi misurati.
- **Niente più blocco all'ingresso nel mondo** (`VICTORY_RAW_CHECK=2`): i record di draw indiretti scritti dagli shader del gioco vengono verificati prima di essere eseguiti. All'inizio del batch 5 ogni sessione si bloccava per 8,2-9,0 s circa 4 s dopo l'ingresso nel mondo (5 su 5); nessuno dei 47 avvii controllati dopo questa modifica si è bloccato.
- **Meno tempo CPU per fotogramma**:
  - `VICTORY_SKIP_WC_BACK=1`: le grandi scritture degli shader nella memoria write-combining restano sulla scheda invece di essere ricopiate.
  - `VICTORY_CARD_BLOCK_REUSE=1`: i pezzi di memoria GPU vengono azzerati e riutilizzati invece di essere allocati di nuovo. Dopo 180 s la memoria dei buffer GPU era di 2,9 GB invece di 4,5 GB.
  - `VICTORY_SEND_THREAD=1` e `VICTORY_CARD_RECORD_SEND=1`: le liste di comandi vengono inviate, e le liste di sincronizzazione GPU registrate, su un thread dedicato. Il tempo di invio sul thread del fotogramma è sceso da 1,56 a 0,11 ms.
  - `VICTORY_FLUSH_BESIDE=1`, `VICTORY_RESET_ASIDE=1`, `VICTORY_COPIED_SHARED=1`, `VICTORY_TEXTURE_HASH_BEHIND=1`, `VICTORY_RESULT_RING=1` e `VICTORY_WIDE_WAKE_ONE=1` con `VICTORY_WAIT_SPIN=50`: riduzioni minori del lavoro della CPU per ogni fotogramma.
- **Ingresso nel mondo più rapido** (`VICTORY_HEAP_WARM=1`): le copie host degli heap di view del gioco vengono create durante la schermata di caricamento, così il primo fotogramma del mondo ha richiesto 614 ms invece di 1048 ms (seconda coppia; prima coppia da 781 a 702 ms).
- **Luce ambientale meno costosa** (`VICTORY_AMBIENT_ONCE=1`): il sostituto dell'illuminazione ambientale del gioco conta un solo rimbalzo.

Nelle ultime parti del batch 5 (28 novembre) sono state tenute anche queste modifiche, attive nel launcher:

- **Davanzale della finestra della prigione corretto** (`VICTORY_VIEW_REPOINT=1` con `VICTORY_STALE_PACKED=1`): le viste di texture che una vista sovrapposta aveva lasciato fuori vengono ricreate non appena la memoria sotto di esse viene mappata o scritta, invece di aspettare che la scansione delle texture le ritrovi. Il davanzale era giusto fin dal primo fotogramma della prigione in 2 sessioni su 2; senza la coppia era sbagliato per i primi 2-5 s dell'inquadratura in 3 delle ultime 5 sessioni. Il davanzale più scuro più avanti nell'inquadratura è l'illuminazione del gioco stesso.
- **Niente più blocchi di bake nel mondo** (`VICTORY_BAKE_WORLD_OWN=1`): nel mondo, un draw di bake di volto o di pelle crea solo le texture che legge. Nella sua sessione il controllo dei bake ha segnalato 0 blocchi nel mondo, contro 93 e 98 nelle due sessioni di base.
- **Nessuna pipeline rifiutata** (`VICTORY_HEAP_VIEW_ADDRESS=1`, `VICTORY_MASK_ELSEWHERE=1`, `VICTORY_VOLUMETRICS_WIDE=2`): gli shader dei raggi d'ombra e dei volumetrici dell'acqua che venivano rifiutati ora vengono tradotti. In una sessione nel diner con la cache preriscaldata nessuna pipeline è stata rifiutata, né in gioco né in anticipo (1 e 6-7 nelle sessioni di base), e le immagini erano pulite. Le scene sott'acqua non sono ancora state verificate con questi switch.
- **Meno memoria** (`VICTORY_HEAP_POOL_TRIM=1`, `VICTORY_DROP_DXIL_AHEAD=1`, `VICTORY_TRIM_IDLE_RINGS=1`), attivati uno dopo l'altro in un solo avvio nel diner: i blocchi vuoti dei pool di heap vengono restituiti (832 MB rilasciati, memoria del processo più bassa di 0,72 GB), il codice shader tradotto viene liberato dalla memoria anche dopo la traduzione anticipata (da 585 MB a 0) e gli anelli di upload e di staging inattivi vengono ridotti (memoria del processo più bassa di 0,99 GB). Nessun nuovo fotogramma lento.
- **Attivi anche, senza effetto misurato sul frame rate:** il gruppo streaming (`VICTORY_SWEEP_FAST=1`, `VICTORY_PLACED_FIRST_MIP_ARRAY=1`, `VICTORY_POOL_FENCE_REST=1`), tabelle dei descrittori più veloci (`VICTORY_TABLE_FAST_ALLOC=1`, `VICTORY_TABLE_CBV_FAST=1`), budget dei draw indiretti nella memoria della scheda (`VICTORY_BUDGET_ON_CARD=1`), pipeline mesh create da programmi tradotti insieme (`VICTORY_MESH_LINK=1`), shader a wave tradotti sotto un lock (`VICTORY_WIDE_LOCK=1`), controlli di pulizia senza lock (`VICTORY_CLEAN_LOCKFREE=1`) e copie di detiling a dimensione fissa (`VICTORY_DETILE_FIXED_RUNS=1`).

L'upscaling verso un'uscita a 3840x2160 non va più in crash: tre avvii con upscaling si sono svolti senza divisione per zero (0xc0000094). L'upscaling DLSS ha un aspetto nitido ma non aumenta il frame rate rispetto all'upscaler del gioco stesso, che renderizza gli stessi 2560x1440. La generazione di fotogrammi DLSS (`-FrameGen`, oppure Frame generation = dlss nel menu F9) presenta circa due fotogrammi per ogni fotogramma reale; resta disattivata per impostazione predefinita finché i fotogrammi generati non saranno stati controllati a occhio. Il batch 5 ha anche scartato switch che rompevano qualcosa, tra cui `PIPELINE_PIECES` (schermo nero) e `GUARD_PUBLISH_TRY` (un crash). Il builder di ray tracing del gioco funziona se attivato, ma gira a 0,6-1,1 fps, quindi resta disattivato.

### Prova lunga

Misurato: 15 min 00 s su RTX 5090 + Ryzen 9 9950X3D, uscita a 3840x2160, upscaling del gioco stesso, impostazioni predefinite del launcher con override, build ee99ef6f.

| Media | 1% low | 0,1% low | Fotogramma mediano | Fotogramma al 99° percentile |
| --- | --- | --- | --- | --- |
| 20,1 fps | 5,8 fps | 1,9 fps | 46,5 ms | 106,5 ms |

| Fotogrammi oltre | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| Al minuto | 450,66 | 14,53 | 0,73 |
| Nella prova | 6760 | 218 | 11 |

Dall'avvio al primo fotogramma del mondo sono passati 37,1 s. Pipeline rifiutate: 1. Reset del driver durante la prova: 0.

Calcolato da `tools/dev.py report` dal log della prova (18068 fotogrammi dal primo fotogramma del mondo in poi, caricamento compreso). Gli 1% e 0,1% low sono il frame rate medio dell'1% e dello 0,1% dei fotogrammi più lenti.

È una sola prova di 15 minuti, e misura la stabilità e la memoria più del frame rate in gioco: è partita nel diner e, senza alcun comando, è rimasta alla finestra della prigione dal secondo minuto in poi. Nei primi 9 minuti il test di un altro programma usava circa 11 core della CPU; i minuti da 10 a 15, senza di esso, hanno girato a 20,6-25,0 fps con un fotogramma al 99° percentile di 64-81 ms. La memoria del gioco è cresciuta di 6,9 GB nei primi 5 minuti e poi è rimasta stabile (91 MB in più negli ultimi 10). I valori del diner qui sopra restano il riferimento per il frame rate finché una prova lunga pulita, in gioco, non li sostituirà.

### Macchina di prova

| Componente | Modello |
|---|---|
| GPU | NVIDIA GeForce RTX 5090, 32 GB, driver 621.24 |
| CPU | AMD Ryzen 9 9950X3D, 16 core / 32 thread |
| Memoria | 64 GB DDR5-6000 |
| File di paging | 64 GB (limite di commit 142 GB) |
| Scheda madre | MSI PRO B650-P WIFI |
| Archiviazione | SSD NVMe (Samsung 990 EVO Plus) |
| Sistema operativo | Windows 11 (build 26200) |
| Gioco | GTA VI per Xbox Series, build 1.0.2.1 (la tua copia) |

Tutti i dati attuali provengono da questa macchina. I dati meno recenti in questo README sono stati misurati su una RTX 4070 SUPER (Windows) o su una RX 9070 XT (Linux), e ciascuno lo indica.

## Come funziona

![Come funziona: il codice x86-64 del gioco viene eseguito in modo nativo sulla CPU; le chiamate di sistema della console passano al kernel HLE su Windows; i comandi D3D12.X vengono ricostruiti come Direct3D 12 del sistema host; gli shader RDNA 2 vengono tradotti in DXIL e messi in cache](../images/how-it-works.svg)

- **Il codice del gioco** viene caricato ed eseguito così com'è. Xbox Series e PC Windows condividono il set di istruzioni x86-64, quindi nessuna istruzione viene emulata.
- **Le chiamate di sistema** al kernel della console e alle librerie GDK vengono gestite dall'emulazione ad alto livello (HLE) di El1xr sopra Windows: memoria, thread, file e servizi di sistema.
- **Letture da disco**: le richieste DirectStorage del gioco vengono servite dai thread worker di El1xr, con fino a 256 MiB in corso. Le texture in streaming vengono collocate in blocchi di memoria condivisi: circa 115.000 texture in 116 blocchi in una sessione tipica.
- **Grafica**: le liste di comandi Direct3D 12.X, la memoria e le risorse della console vengono ricostruite come Direct3D 12 standard sulla tua GPU. Le liste di comandi vengono inviate da un thread dedicato, così il thread del fotogramma del gioco svolge meno di quel lavoro.
- **Heap di descrittori**: il gioco indirizza fino a 1.245.184 slot di descrittori (la sua tabella di view di texture e buffer). El1xr li rispecchia in un unico heap host di circa 1.000.000 di slot, condiviso con le proprie view, e crea le copie host durante la schermata di caricamento. Come far entrare il resto è ancora una questione aperta (vedi Problemi noti).
- **Gli shader** compilati per la GPU RDNA 2 della console vengono tradotti in DXIL. Tutti i 26.148 programmi shader del gioco tranne 6 vengono tradotti, e ogni traduzione viene messa in cache su disco. `dev.py prewarm` costruisce le 25.751 pipeline GPU del gioco prima di una sessione, così non vengono compilate durante il gioco.

## Avvialo

Servono la tua copia del gioco, Windows 10 o 11, una GPU con Shader Model 6.6 e mesh shader, e Rust.

```powershell
tools\lancer_victory.ps1 -GameDir <cartella del gioco> -Precompile -Warm   # primo avvio
tools\lancer_victory.ps1 -GameDir <cartella del gioco>                     # dopo
```

Il primo avvio compila El1xr e traduce gli shader del gioco prima di avviare il gioco. L'[avvio rapido](../running-gta6.md#quick-start-el1xr-november-2026) (in inglese) elenca ogni passaggio, compreso il file di paging da 64 GB.

La guida completa (installazione, impostazioni, risoluzione dei problemi) è in [docs/running-gta6.md](../running-gta6.md).

> [!IMPORTANT]
> Questo repository non contiene file del gioco, chiavi né eseguibili, e non spiega come ottenerli.

<details>
<summary>Comandi per sviluppatori</summary>

```powershell
python tools/dev.py build      # build release
python tools/dev.py prewarm    # traduce tutti gli shader offline (circa 45 s)
python tools/dev.py bench --quiet --seconds 200   # sessione di gioco misurata
python tools/dev.py gate       # tutti i test, fallisce a ogni avviso
```

</details>

## Problemi noti

- **La pelle può diventare nera.** In alcune sessioni la pelle di un personaggio, più spesso nel diner, diventa completamente nera per qualche secondo e poi torna normale ([#35](https://github.com/kylepelham/El1xr/issues/35)).
- **Quadrati scuri su una finestra.** Nella cutscene iniziale, a circa 44 s, dei quadrati scuri disposti a gradini coprono la finestra dietro Jason. Il batch 5 ha escluso due cause sospette; la ricerca continua.
- **Limite dell'heap di descrittori.** Il gioco indirizza fino a 1.245.184 slot di descrittori, ma l'heap host sulla RTX 5090 ne contiene circa 1.000.000. Nelle sessioni del batch 5, da 313.000 a 504.000 view attive del gioco si trovavano oltre la parte che l'heap host può contenere. Finora non è stato tenuto alcun modo per farle entrare.
- **Lo schermo del telefono non mostra immagini** nell'inquadratura del tavolo nel diner: il vetro incrinato viene disegnato, ma lo schermo sotto resta scuro ([#115](https://github.com/kylepelham/El1xr/issues/115)).
- **L'ispezione della foto è nera.** Nella cella della prigione, guardare la foto da vicino (LT per lo zoom) mostra uno schermo nero ([#337](https://github.com/kylepelham/El1xr/issues/337)). In corso di indagine.
- **Uso elevato di memoria.** Il processo del gioco raggiunge picchi di 33-35 GB. Con un file di paging troppo piccolo va in crash quando Windows esaurisce la memoria di commit. Il PC di prova usa un file di paging da 64 GB.
- **Il rendering in 4K nativo esaurisce la memoria.** Renderizzare i 3840x2160 pieni (scala 1.0), invece dell'upscaling del gioco da 2560x1440, oggi esaurisce la memoria del gioco. Ci si sta lavorando ([#317](https://github.com/kylepelham/El1xr/issues/317)).
- **Streaming lento.** Dopo l'ingresso nel mondo servono circa 72 s perché arrivino tutti gli asset, con elementi che compaiono all'improvviso nel frattempo.
- **Il fotogramma attende la CPU.** Preparare e inviare un fotogramma richiede 15,7-21,2 ms di tempo CPU.
- **L'illuminazione in ray tracing è disattivata.** Il gioco costruisce le sue strutture di ray tracing via software; quel builder funziona ma gira a 0,6-1,1 fps, quindi resta spento.
- **Una sola macchina di riferimento.** I dati attuali vengono dalla RTX 5090 indicata sopra. Le altre GPU non sono ancora state misurate con la build attuale.

## Prossimi passi

L'obiettivo sono 30 fps stabili con uscita a 3840x2160 (renderizzata a 2560x1440 dall'upscaler del gioco stesso) sulla RTX 5090, poi nessuno scatto e nessun difetto visivo. Ogni nuova modifica resta disattivata per impostazione predefinita finché sessioni di prova a macchina scarica non la confermano.

- **Meno tempo CPU per fotogramma**: il fotogramma è limitato dalla CPU, quindi i prossimi batch continuano a spostare il lavoro di invio e di controllo delle texture fuori dal thread del fotogramma.
- **I quadrati sulla finestra**, **la pelle che diventa nera** ([#35](https://github.com/kylepelham/El1xr/issues/35)) e **l'ispezione della foto nera** ([#337](https://github.com/kylepelham/El1xr/issues/337)).
- **L'heap di descrittori**: far entrare i 1.245.184 slot del gioco nell'heap host.
- **Ray tracing hardware sui core RT**, che riporterebbe l'illuminazione in ray tracing.
- **Frame generation DLSS attiva per impostazione predefinita**, una volta che i fotogrammi generati saranno stati controllati a occhio.

## In numeri

| Dato | Cosa |
|---|---|
| 4000+ test superati | crate Rust (`cargo test`) e strumenti Python (`pytest`), eseguiti da `dev.py gate` |
| 26.148 programmi shader | tradotti da RDNA 2 a DXIL e messi in cache su disco; 6 non vengono ancora tradotti |
| 25.751 pipeline GPU | costruite prima del gioco da `dev.py prewarm` |
| 1 pipeline rifiutata | sulla RTX 5090, nelle ultime sessioni |

## Contribuire

Issue e pull request sono benvenute. Esegui `python tools/dev.py gate` prima di aprire una pull request. Le regole sono in [CONTRIBUTING.md](../../CONTRIBUTING.md). Domande e resoconti dei test vanno a Bone/Nevaa su Discord: **bonemeld**.

## Riconoscimenti

- **El1xr**: Bone/Nevaa.
- **VIctory**: Marvisak e i suoi collaboratori ([VIctory](https://github.com/Marvisak/VIctory), GPL-3.0 o successiva), e gli autori dei fork da cui è stato assemblato, tra cui Neptune (VIctory Edit.) di Traffic & zm0kie.
- **AnyXboxX**: Looper_Salty e i suoi collaboratori, il progetto da cui El1xr è stato derivato.
- **I fork di VIctory da cui abbiamo imparato e portato codice**, tra cui fxceless/victory-fork, Peppacodes, Belobug, stellarr-studio/kelvaroq, uiliannn/VItoriaBr, DoubleGhosty/cool_fox, avatarmanz, 3cvil/M1LK, trustno1-coder, TaynanGT/Vice-Tay, Linox-IDK/LNX-victory, readmet3xt-lab/foxhound, RipcuBAN/victory-fork e Kemerd/VIctory-NVIDIA-RT.
- Ogni componente e ogni autore, modifica per modifica, è citato in [THIRD_PARTY.md](../../THIRD_PARTY.md). La storia precedente del progetto è in [docs/history.md](../history.md).

## Licenza

El1xr è distribuito sotto la [GNU GPL 3.0 o successiva](../../LICENSE). Le parti di terzi mantengono la propria licenza: il modulo `Task` di libHttpClient (MIT, `runtime/third_party/libhttpclient-task`) e le tabelle RDNA 2 generate dai test pubblici di codifica di LLVM (Apache 2.0 con eccezione LLVM, `PrototypeScarlett/emu/rdna2_ops.py` e `rdna2_shapes.py`).
