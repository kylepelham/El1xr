<div align="center">

![El1xr : Grand Theft Auto VI pour Xbox Series, sur un PC Windows. Environ 24 fps en 1440p dans le monde ouvert sur une session de 30 minutes sur une RTX 5090 sans aucun plantage, 0 pipeline refusé, 24,6 s du lancement au monde, jouable au 29 novembre 2026](../images/hero.svg)

[English](../../README.md) · **Français** · [Español](README.es.md) · [Deutsch](README.de.md) · [Italiano](README.it.md) · [Português](README.pt-BR.md) · [日本語](README.ja.md) · [中文](README.zh-CN.md) · [Русский](README.ru.md)

</div>

El1xr fait tourner la version Xbox Series de Grand Theft Auto VI (build 1.0.2.1) sur un PC Windows. C'est le projet de Bone/Nevaa. Le code x86-64 du jeu lui-même s'exécute nativement sur votre processeur. Ses appels système de console, ses commandes Direct3D 12.X et ses shaders RDNA 2 sont traduits pour le PC pendant que le jeu tourne. Le projet n'émule pas le CPU et ce dépôt ne contient aucun contenu du jeu : vous fournissez votre propre copie.

## État

> [!NOTE]
> **Au 29 novembre 2026, GTA VI (Xbox Series, build 1.0.2.1) démarre, atteint les menus et se joue en monde ouvert sous Windows.** En monde ouvert sur une RTX 5090 + Ryzen 9 9950X3D en 2560x1440 (1440p), le jeu tourne à **environ 24 fps sur une session de 30 minutes, stable, sans aucun plantage et sans aucune réinitialisation du pilote GPU**. L'eau de l'océan, les extérieurs et intérieurs ombrés, la mise à l'échelle du HUD en 1440p et la stabilité de l'éclairage intérieur sont corrigés dans le profil par défaut du lanceur, avec **0 pipeline GPU refusé**. La paire de référence précédente du lot 5 au repos dans la scène du diner (28 novembre, avant les correctifs du 29 novembre) avait mesuré 15,5-17,0 fps en sortie 3840x2160 rendue en 2560x1440. Le prochain objectif est un 30 fps stable, suivi des derniers peaufinages visuels (comme les miroirs).

![Étapes : démarrage, menu principal et en jeu au 24 novembre 2026 ; jouable le 27 novembre 2026, désormais environ 24 fps en 1440p sur 30 minutes sans aucun plantage ; 30 fps ensuite ; stabilité en cours](../images/milestones.svg)

| Étape | État | Éléments de preuve | Date |
|---|---|---|---|
| L'exécutable tourne | Fait | L'exécutable Xbox Series 1.0.2.1 démarre sous Windows. Son code x86-64 s'exécute nativement. | au plus tard le 24 nov. 2026 |
| Première image | Fait | L'animation de démarrage et les écrans légaux s'affichent sans scintillement. | au plus tard le 24 nov. 2026 |
| Menu principal | Fait | L'écran de profil, les réglages du premier lancement, les écrans légaux, l'écran de chargement et le menu pause fonctionnent tous. Les menus tournent à 30 fps (RTX 4070 SUPER). | au plus tard le 24 nov. 2026 |
| En jeu | Fait | Le jeu atteint le monde ouvert et le personnage se déplace sous le contrôle du joueur. Une session de 13 minutes dans la prison a tourné à environ 4 fps (RTX 4070 SUPER). | au plus tard le 24 nov. 2026 |
| Jouable | Fait, proche des 30 fps | Le jeu en monde ouvert tourne à environ 24 fps en 2560x1440 (1440p) sur une session de 30 minutes sans aucun plantage (RTX 5090 + Ryzen 9 9950X3D). Une paire précédente au repos du lot 5 au diner avait mesuré 15,5-17,0 fps (pondérés par les images, 28 nov.). | 29 nov. 2026 |
| Progression de l'histoire | Deux premières missions terminées | Un contributeur a terminé les deux premières missions au cours d'une session de 45 minutes, à environ 2 fps (RTX 4070 SUPER ; rapporté, non mesuré dans les journaux). Toutes les cinématiques se jouent en entier. Sous Linux (Proton, RX 9070 XT), un essai de 23 minutes a dépassé le prologue et atteint le chapitre 1. | 25 nov. 2026 |
| 30 fps | Proche (~80 %) | Environ 24 fps (~42 ms/image) dans le monde ouvert en 1440p, contre l'objectif de 33,3 ms (RTX 5090 + Ryzen 9 9950X3D). | 29 nov. 2026 |
| Stabilité | 30 min en monde ouvert, 0 plantage | Une session de 30 minutes en monde ouvert en 1440p a tourné de manière stable sans aucun plantage ni aucune réinitialisation du pilote GPU ; l'essai long automatisé de 15 minutes a gardé la mémoire privée plate après la 5e minute. Le blocage de 8 à 9 s à l'entrée dans le monde n'est pas revenu sur 47+ lancements, et les bugs majeurs de rendu (océan manquant, ombres noires, stroboscope intérieur, échelle du HUD en 1440p) sont corrigés. Un fichier d'échange de 64 Go reste recommandé pour le pic de mémoire validée (commit), et les miroirs/reflets sans RT restent ouverts (voir Problèmes connus). | 29 nov. 2026 |

## Performances

![En bref : environ 24 fps en 1440p dans le monde ouvert sur 30 minutes sans aucun plantage, 0 pipeline GPU refusé, 0 scintillement d'éclairage en intérieur et au diner, 2,9 Go de mémoire de buffers GPU après 180 s (contre 4,5 Go)](../images/stats.svg)

| Mesure (RTX 5090 + Ryzen 9 9950X3D) | Aujourd'hui | Objectif |
|---|---|---|
| Fréquence d'images en monde ouvert en 2560x1440 (1440p), session de 30 minutes | **~24 fps (0 plantage)** | 30+ fps |
| Benchmark scène du diner, de 20 à 80 s après l'entrée dans le monde (pondéré par les images, paire partie AC du lot 5, 2560x1440 vers 3840x2160) | 15,5-17,0 fps | 30+ fps |
| Image au 99e centile sur cette minute au diner (médiane des fenêtres de 5 secondes) | 174-190 ms | |
| Temps CPU pour préparer une image (base du lot 5) | 15,7-21,2 ms | inférieur au temps GPU |
| Pipelines GPU refusés | **0** (contre 1-7) | 0 |
| Du lancement à la première image du monde | 23,1-24,6 s | |
| Blocage à l'entrée dans le monde | aucun en 47+ lancements ; pire image d'un essai 771-832 ms | aucun à-coup |
| Scintillement d'éclairage de période 2 en intérieur et dans l'intro | **0** (contre 349 par essai) | aucun |
| Flashs sombres d'une image au diner | **0** (contre 12-19 par essai) | aucun |
| Mémoire de buffers GPU après 180 s | 2,9 Go (contre 4,5 Go) | |

La première ligne vient d'une session de jeu de 30 minutes en monde ouvert sur le build du 29 novembre (RTX 5090 + Ryzen 9 9950X3D, 2560x1440) : environ 24 fps, stable, sans aucun plantage ni aucune réinitialisation du pilote GPU. Les lignes 2 et 3 viennent de la dernière paire de base au repos du lot 5 (partie AC, essais 04_s0 et 07_s0b, 28 novembre, avant les correctifs du 29 novembre) : images divisées par secondes sur la minute qui va de 20 à 80 s après l'apparition du monde, dans la scène du diner, à la sortie 3840x2160 du jeu (rendue en 2560x1440 par l'upscaler du jeu lui-même), avec le diagnostic de coût GPU désactivé. Dans ces essais, un profileur des tables de descripteurs et un journal de charge de la machine étaient activés, et d'autres programmes occupaient 5,6 à 8,2 cœurs. La scène seule fait varier la fréquence d'images d'environ 1,5 fps : tenez les écarts de moins de 2 fps pour du bruit. Les autres chiffres du lot 5 viennent de paires antérieures du lot 5 avec les switches alors activés.

![Où passe une image : passes du jeu 22,8 ms, travail GPU d'El1xr 7,0 ms, non mesuré 3,8 ms, GPU inactif 6,2 ms, face à la limite de 33,3 ms pour 30 fps](../images/frame-budget.svg)

Le dernier profil de temps GPU, mesuré avant le lot 3, donnait environ 40 ms pour une image stabilisée, dont 22,8 ms pour les passes de rendu du jeu lui-même. Au lot 5, l'upscaling DLSS d'un rendu en 2561x1440 vers 3840x2160 a tourné à 21,8-22,0 fps, comme l'upscaler du jeu lui-même, qui rend en 2560x1440 (20,1-22,2 fps). Les deux rendent à peu près le même nombre de pixels : cette comparaison ne dit donc pas si c'est le CPU ou le GPU qui limite l'image, et le rendu en 3840x2160 complet ne fonctionne pas aujourd'hui (voir Problèmes connus). La plupart des changements conservés au lot 5 réduisent le temps CPU par image. Ces fréquences d'images utilisent l'ancienne mesure, qui donne plus.

![Lot 5 : avec le groupe de chargement, du lancement à la première image du monde de 26,2-26,7 s à 23,1-24,6 s ; avec TABLE_NULL_ONCE, flashs sombres d'une image au diner de 12-19 par essai à 0 ; avec HEAP_WARM, première image du monde en 614-702 ms au lieu de 781-1048 ms](../images/load-times.svg)

Le lot 5 a conservé ces changements, désormais activés par défaut dans le lanceur. Les switches des lots 3 et 4 restent activés. Les fréquences d'images mesurées pour des switches isolés au lot 5 venaient chacune d'une seule paire d'essais et ne tiennent pas face à la mesure plus stricte utilisée depuis (deux paires, une fenêtre de scène fixe, écarts de moins de 2 fps tenus pour du bruit) ; aucune n'est donc donnée ici.

- **Un chargement plus rapide** (`VICTORY_TEXTURE_HEAPS=1`, `VICTORY_TEXTURE_BLOCK_THREAD=1`, `VICTORY_DSTORAGE_STAGING_MB=256`, `VICTORY_DSTORAGE_POLL_WAIT=1`, `VICTORY_BAKE_STAGE_ALL=1`) : les textures streamées partagent de grands blocs de mémoire créés sur un thread dédié, jusqu'à 256 Mio de lectures DirectStorage sont en cours au lieu de 32, l'interrogation par le jeu des lectures disque terminées rend la main dès qu'elles le sont, et les passes de bake sont préparées ensemble pendant le chargement. Dans deux paires au repos, le temps du lancement à la première image du monde est passé de 26,7 à 24,6 s et de 26,2 à 23,1 s.
- **Scintillement du diner corrigé** (`VICTORY_TABLE_NULL_ONCE=1`) : au diner, l'arrière-plan devenait sombre pendant une image environ toutes les 2 s, 12 à 19 fois par essai. Une table de descripteurs vidait l'emplacement d'une texture chaque fois que le travail de préparation de cette texture était élagué ; désormais, un emplacement n'est vidé qu'une fois au plus. Avec ce switch, aucune image de ce type n'est apparue sur un essai de 110 secondes ni sur deux segments de test de 18 secondes, sans coût mesuré.
- **Plus de blocage à l'entrée dans le monde** (`VICTORY_RAW_CHECK=2`) : les enregistrements de draws indirects écrits par les shaders du jeu sont vérifiés avant leur exécution. Au début du lot 5, chaque essai se figeait 8,2 à 9,0 s environ 4 s après l'entrée dans le monde (5 sur 5) ; aucun des 47 lancements examinés après ce changement ne s'est bloqué.
- **Moins de temps CPU par image** :
  - `VICTORY_SKIP_WC_BACK=1` : les grandes écritures de shaders en mémoire write-combining restent sur la carte au lieu d'être recopiées.
  - `VICTORY_CARD_BLOCK_REUSE=1` : les morceaux de mémoire GPU sont remis à zéro et réutilisés au lieu d'être alloués de nouveau. Après 180 s, la mémoire de buffers GPU était de 2,9 Go au lieu de 4,5 Go.
  - `VICTORY_SEND_THREAD=1` et `VICTORY_CARD_RECORD_SEND=1` : les listes de commandes sont envoyées, et les listes de synchronisation GPU enregistrées, sur un thread dédié. Le temps d'envoi sur le thread d'image est passé de 1,56 à 0,11 ms.
  - `VICTORY_FLUSH_BESIDE=1`, `VICTORY_RESET_ASIDE=1`, `VICTORY_COPIED_SHARED=1`, `VICTORY_TEXTURE_HASH_BEHIND=1`, `VICTORY_RESULT_RING=1`, et `VICTORY_WIDE_WAKE_ONE=1` avec `VICTORY_WAIT_SPIN=50` : des réductions plus modestes du travail CPU de chaque image.
- **Une entrée dans le monde plus rapide** (`VICTORY_HEAP_WARM=1`) : les copies hôtes des heaps de vues du jeu sont créées pendant l'écran de chargement ; la première image du monde a ainsi pris 614 ms au lieu de 1048 ms (seconde paire ; première paire de 781 à 702 ms).
- **Un éclairage ambiant moins coûteux** (`VICTORY_AMBIENT_ONCE=1`) : le substitut de l'éclairage ambiant du jeu ne compte qu'un rebond.

Dans les dernières parties du lot 5 (28 novembre), ces changements ont aussi été conservés et sont activés dans le lanceur :

- **Rebord de la fenêtre de la prison corrigé** (`VICTORY_VIEW_REPOINT=1` avec `VICTORY_STALE_PACKED=1`) : les vues de texture qu'une vue voisine qui les chevauchait avait laissées de côté sont refaites dès que la mémoire sous elles est mappée ou écrite, au lieu d'attendre que le balayage des textures les retrouve. Le rebord était juste dès la première image de la prison dans 2 essais sur 2 ; sans la paire, il était faux pendant les 2 à 5 premières secondes du plan dans 3 des 5 derniers essais. Le rebord plus sombre ensuite dans le plan est l'éclairage du jeu lui-même.
- **Plus de blocages de bake dans le monde** (`VICTORY_BAKE_WORLD_OWN=1`) : dans le monde, un draw de bake de visage ou de peau ne fabrique que les textures qu'il lit. Dans son essai, la surveillance des bakes a signalé 0 blocage dans le monde, contre 93 et 98 dans les deux essais de base.
- **Aucun pipeline refusé** (`VICTORY_HEAP_VIEW_ADDRESS=1`, `VICTORY_MASK_ELSEWHERE=1`, `VICTORY_VOLUMETRICS_WIDE=2`) : les shaders de rayons d'ombre et de volumétrie de l'eau qui étaient refusés sont désormais traduits. Dans un essai au diner avec cache préchauffé, aucun pipeline n'a été refusé, ni en jeu ni à l'avance (1 et 6-7 dans les essais de base), et les images étaient propres. Les scènes sous l'eau n'ont pas encore été vérifiées avec eux.
- **Moins de mémoire** (`VICTORY_HEAP_POOL_TRIM=1`, `VICTORY_DROP_DXIL_AHEAD=1`, `VICTORY_TRIM_IDLE_RINGS=1`), activés tour à tour dans un même lancement au diner : les blocs vides des pools de tas sont rendus (832 Mo libérés, mémoire du processus en baisse de 0,72 Go), le code de shader traduit est aussi libéré de la mémoire après la traduction anticipée (de 585 Mo à 0), et les anneaux d'upload et de staging inactifs sont réduits (mémoire du processus en baisse de 0,99 Go). Aucune nouvelle image lente.
- **Aussi activés, sans effet mesuré sur la fréquence d'images :** l'ensemble streaming (`VICTORY_SWEEP_FAST=1`, `VICTORY_PLACED_FIRST_MIP_ARRAY=1`, `VICTORY_POOL_FENCE_REST=1`), des tables de descripteurs plus rapides (`VICTORY_TABLE_FAST_ALLOC=1`, `VICTORY_TABLE_CBV_FAST=1`), les budgets des draws indirects dans la mémoire de la carte (`VICTORY_BUDGET_ON_CARD=1`), des pipelines mesh faits de programmes traduits ensemble (`VICTORY_MESH_LINK=1`), des shaders de vagues traduits sous un verrou (`VICTORY_WIDE_LOCK=1`), des vérifications de propreté sans verrou (`VICTORY_CLEAN_LOCKFREE=1`) et des copies de détuilage de taille fixe (`VICTORY_DETILE_FIXED_RUNS=1`).

Le 29 novembre 2026, une série de correctifs de rendu et de stabilité en monde ouvert a été intégrée et activée par défaut dans le lanceur :

- **Surface de l'océan, bandes d'eau et physique des bateaux rétablies** (`VICTORY_RAW_INDIRECT_BARRIER=1`, `VICTORY_WAVE_PAIRS_VT=1`, `VICTORY_OCEAN_BACK_TILED=1`) : la transition des buffers d'arguments indirects écrits en compute (`UNORDERED_ACCESS -> INDIRECT_ARGUMENT`) avant `ExecuteIndirect` brut a rétabli la surface manquante de l'océan ; la volumétrie de l'eau Wave64 appariée a supprimé les bandes horizontales en blocs noirs tout en préservant l'éclairage turquoise de l'eau ; et la recopie en mode 27 (`SW_64KB_R_X`) de la carte de hauteur de l'océan a rétabli la flottabilité correcte des bateaux.
- **Ombres noires, intérieurs sombres, vitres surexposées et points blancs en intérieur corrigés** (`VICTORY_AMBIENT_DAY=0.25`, `VICTORY_AMBIENT_FLOOR=0.05`, `VICTORY_AMBIENT_AIR_LOCAL=1`, `VICTORY_AMBIENT_COLOR_BOUND=1`, `VICTORY_AMBIENT_REFLECT=2`, `VICTORY_AMBIENT_SKY_BOUND=1`, `VICTORY_AMBIENT_CHROMA_SCRUB=1`, `VICTORY_AMBIENT_DEPTH_CHECK=1`, `VICTORY_RAYMISS_LEAVE_OUT=1`) : un éclairage ambiant diurne calibré sur l'exposition et un plancher indirect ont remplacé les silhouettes extérieures totalement noires et les intérieurs sombres par des détails ombrés complets, éliminé les vitres blanches surexposées et le scintillement plastique au sol, et réduit les points blancs en intérieur de 83 à 89 % (0 dans les intérieurs sombres).
- **Effet stroboscopique de l'éclairage en intérieur et dans l'intro corrigé** (`VICTORY_AMBIENT_ONCE_SUB=1`) : un retour soustractif à un rebond a remplacé l'oscillation multiplicative qui faisait clignoter l'éclairage intérieur clair/sombre toutes les deux images (349 scintillements dans le monde ramenés à 0).
- **Mise à l'échelle du HUD et des menus en 1440p corrigée** (`VICTORY_HUD_LAYOUT_4K=1`) : sous la sortie 4K, le jeu met en page son HUD, sa minicarte et sa carte de pause en 3840x2160 puis les réduit à l'échelle, en conservant les proportions 4K au lieu d'une interface 1,5x surdimensionnée.
- **Autres ajouts conservés du lot 5AF** : `VICTORY_LAND_BEFORE_REMAP=1`, `VICTORY_BUDGET_END_NO_WAIT=1`, `VICTORY_SUBPAGES_SKIP=1`, `VICTORY_HEAP_KEEP_BATCH=1`, `VICTORY_HEAP_NET_SPREAD=1` (à-coups ramenés de 7 à 1), `VICTORY_AMBIENT_TILED=1`, `VICTORY_SCRUB_KEEP_INT=1`, `VICTORY_FIXED_TRIPS_CHAIN=1` (éclairage intérieur plus complet), plus le menu joueur F9 compact (`VICTORY_MENU_PLAYER=1`), le mode sans bordure/fenêtré à chaud (`VICTORY_WINDOW_MODE`) et le trainer F8 (`VICTORY_MOD_MENU=1`).

L'upscaling vers une sortie 3840x2160 ne plante plus : trois lancements avec upscaling se sont déroulés sans division par zéro (0xc0000094). L'upscaling DLSS donne une image nette mais n'apporte aucun gain de fréquence d'images par rapport à l'upscaler du jeu, qui rend le même 2560x1440. La génération d'images DLSS (`-FrameGen`, ou Frame generation = dlss dans le menu F9) présente environ deux images pour chaque image réelle ; elle reste désactivée par défaut tant que les images générées n'ont pas été vérifiées à l'œil. Le lot 5 a aussi abandonné des switches qui cassaient quelque chose, dont `PIPELINE_PIECES` (écran noir), `GUARD_PUBLISH_TRY` (un plantage) et `SPLIT_RAW` (blocage). Le ray tracing (Ray tracing = on dans le menu F9, ou `VICTORY_RAY_TRACING=on`) tourne maintenant à peu près à la même fréquence d'images que sans, contre 0,6-1,1 fps auparavant : 19,7 fps avec et 17,6 fps sans lors de passages consécutifs à la maison (29 novembre). Il demande beaucoup de mémoire vidéo (environ 20 Go des 32 Go de la RTX 5090 lors des tests) ; il reste donc désactivé par défaut.

### Essai long

Mesuré : 15 min 00 s sur RTX 5090 + Ryzen 9 9950X3D, sortie 3840x2160, upscaling du jeu lui-même, réglages par défaut du lanceur avec des surcharges, build ee99ef6f.

| Moyenne | 1 % bas | 0,1 % bas | Image médiane | Image au 99e centile |
| --- | --- | --- | --- | --- |
| 20,1 fps | 5,8 fps | 1,9 fps | 46,5 ms | 106,5 ms |

| Images de plus de | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| Par minute | 450,66 | 14,53 | 0,73 |
| Sur l'essai | 6760 | 218 | 11 |

Le démarrage jusqu'à la première image du monde a pris 37,1 s. Pipelines refusés : 1. Réinitialisations du pilote pendant l'essai : 0.

Calculé par `tools/dev.py report` à partir du journal de l'essai (18068 images à partir de la première image du monde, chargement compris). Les 1 % et 0,1 % bas sont la fréquence d'images moyenne des 1 % et 0,1 % d'images les plus lentes.

C'est un essai long automatisé de 15 minutes qui mesure la stabilité et la mémoire en complément de la session de 30 minutes en monde ouvert ci-dessus : il a commencé au diner et, sans aucune commande, est resté devant la fenêtre de la prison à partir de la deuxième minute. Pendant ses 9 premières minutes, le test d'un autre programme occupait environ 11 cœurs du CPU ; les minutes 10 à 15, sans lui, ont tourné à 20,6-25,0 fps avec une image au 99e centile de 64-81 ms. La mémoire du jeu a augmenté de 6,9 Go pendant les 5 premières minutes, puis est restée stable (91 Mo de plus sur les 10 dernières).

### Machine de test

| Composant | Modèle |
|---|---|
| GPU | NVIDIA GeForce RTX 5090, 32 Go, pilote 621.24 |
| CPU | AMD Ryzen 9 9950X3D, 16 cœurs / 32 threads |
| Mémoire | 64 Go DDR5-6000 |
| Fichier d'échange | 64 Go (limite de mémoire validée : 142 Go) |
| Carte mère | MSI PRO B650-P WIFI |
| Stockage | SSD NVMe (Samsung 990 EVO Plus) |
| Système d'exploitation | Windows 11 (build 26200) |
| Jeu | GTA VI pour Xbox Series, build 1.0.2.1 (votre propre copie) |

Tous les chiffres actuels proviennent de cette machine. Les chiffres plus anciens de ce README ont été mesurés sur une RTX 4070 SUPER (Windows) ou sur une RX 9070 XT (Linux), et chacun le précise.

## Fonctionnement

![Fonctionnement : le code x86-64 du jeu s'exécute nativement sur le CPU ; les appels système de console vont au noyau HLE sous Windows ; les commandes D3D12.X sont reconstruites en Direct3D 12 sur l'hôte ; les shaders RDNA 2 sont traduits en DXIL et mis en cache](../images/how-it-works.svg)

- **Le code du jeu** est chargé et exécuté tel quel. La Xbox Series et un PC Windows partagent le jeu d'instructions x86-64 : aucune instruction n'est émulée.
- **Les appels système** au noyau de la console et aux bibliothèques GDK sont pris en charge par l'émulation de haut niveau (HLE) d'El1xr, au-dessus de Windows : mémoire, threads, fichiers et services système.
- **Lectures disque** : les requêtes DirectStorage du jeu sont servies par les threads de travail propres à El1xr, avec jusqu'à 256 Mio en cours. Les textures streamées sont placées dans des blocs de mémoire partagés : environ 115 000 textures dans 116 blocs lors d'un essai typique.
- **Graphismes** : les listes de commandes Direct3D 12.X de la console, sa mémoire et ses ressources sont reconstruites en Direct3D 12 standard sur votre GPU. Les listes de commandes sont envoyées depuis un thread dédié, ce qui allège d'autant le thread d'image du jeu.
- **Heaps de descripteurs** : le jeu adresse jusqu'à 1 245 184 emplacements de descripteurs (sa table de vues de textures et de buffers). El1xr les reflète dans un unique heap hôte d'environ 1 000 000 d'emplacements, partagé avec ses propres vues, et crée les copies hôtes pendant l'écran de chargement. Faire tenir le reste est encore un problème ouvert (voir Problèmes connus).
- **Les shaders** compilés pour le GPU RDNA 2 de la console sont traduits en DXIL. Sur les 26 148 programmes de shaders du jeu, tous sauf 6 se traduisent, et chaque traduction est mise en cache sur disque. `dev.py prewarm` construit les 25 751 pipelines GPU du jeu avant un essai, pour qu'ils ne soient pas compilés en cours de partie.

## Lancer le jeu

Il vous faut votre propre copie du jeu, Windows 10 ou 11, un GPU prenant en charge le Shader Model 6.6 et les mesh shaders, et Rust.

```powershell
tools\lancer_victory.ps1 -GameDir <dossier du jeu> -Precompile -Warm   # premier lancement
tools\lancer_victory.ps1 -GameDir <dossier du jeu>                     # ensuite
```

Le premier lancement compile El1xr et traduit les shaders du jeu avant de démarrer le jeu. Le [démarrage rapide](../running-gta6.md#quick-start-el1xr-november-2026) (en anglais) donne toutes les étapes, fichier d'échange de 64 Go compris.

Le guide complet (installation, réglages, dépannage) se trouve dans [docs/fr/lancer-gta6.md](../fr/lancer-gta6.md).

> [!IMPORTANT]
> Ce dépôt ne contient aucun fichier du jeu, aucune clé ni aucun exécutable, et n'explique pas comment les obtenir.

<details>
<summary>Commandes de développement</summary>

```powershell
python tools/dev.py build      # build release
python tools/dev.py prewarm    # traduit tous les shaders hors ligne (environ 45 s)
python tools/dev.py bench --quiet --seconds 200   # essai de jeu mesuré
python tools/dev.py gate       # tous les tests, échoue au moindre avertissement
```

</details>

## Problèmes connus

- **Miroirs.** Les miroirs de salle de bain et les rétroviseurs de véhicules apparaissent noirs, avec ou sans ray tracing : la passe du miroir lit une texture par un indice de descripteur au-delà de la limite de 1 000 000 de vues par heap de la RTX 5090 (le heap du jeu compte 1 245 184 emplacements). Un correctif est en cours.
- **La peau peut devenir noire.** Dans certains essais, la peau d'un personnage, le plus souvent au diner, devient d'un noir uni pendant quelques secondes, puis revient ([#35](https://github.com/kylepelham/El1xr/issues/35)).
- **Des carrés sombres sur une fenêtre.** Dans la cinématique d'ouverture, vers 44 s, des carrés sombres en escalier couvrent la fenêtre derrière Jason. Le lot 5 a écarté deux causes soupçonnées ; la recherche continue.
- **Limite du heap de descripteurs.** Le jeu adresse jusqu'à 1 245 184 emplacements de descripteurs, mais le heap hôte de la RTX 5090 en contient environ 1 000 000. Dans les essais du lot 5, 313 000 à 504 000 des vues actives du jeu se trouvaient au-delà de la partie que le heap hôte peut contenir. Aucune façon de les faire tenir n'a encore été conservée.
- **L'écran du téléphone n'affiche aucune image** dans le plan de la table au diner : la vitre fissurée est dessinée, mais l'écran dessous reste sombre ([#115](https://github.com/kylepelham/El1xr/issues/115)).
- **L'examen de la photo est noir.** Dans la cellule de la prison, regarder la photo de près (LT pour zoomer) affiche un écran noir ([#337](https://github.com/kylepelham/El1xr/issues/337)). À l'étude.
- **Une forte consommation de mémoire.** Le processus du jeu culmine à 33-35 Go. Avec un fichier d'échange trop petit, il plante quand Windows atteint sa limite de mémoire validée. Le PC de test utilise un fichier d'échange de 64 Go.
- **Le rendu en 4K native manque de mémoire.** Rendre l'image en 3840x2160 complet (échelle 1.0), au lieu de l'upscaling du jeu depuis 2560x1440, épuise aujourd'hui la mémoire du jeu. Le travail est en cours ([#317](https://github.com/kylepelham/El1xr/issues/317)).
- **Streaming lent.** Après l'entrée dans le monde, il faut environ 72 s pour que toutes les ressources arrivent, avec des apparitions tardives d'objets entre-temps.
- **L'image attend le CPU.** Préparer et envoyer une image demande 15,7 à 21,2 ms de temps CPU.
- **Le ray tracing est désactivé par défaut.** Il tourne maintenant à peu près à la même fréquence d'images que sans, mais il demande environ 20 Go de mémoire vidéo ; il n'est donc praticable que sur des cartes très bien dotées en mémoire vidéo, comme la RTX 5090.
- **Une seule machine de référence.** Les chiffres actuels proviennent de la RTX 5090 décrite plus haut. Les autres GPU n'ont pas été mesurés avec le build actuel.

## La suite

L'objectif est un 30 fps stable en sortie 3840x2160 (rendue en 2560x1440 par l'upscaler du jeu lui-même) sur la RTX 5090, puis l'absence d'à-coups et de défauts visuels. Chaque nouveau changement reste désactivé par défaut tant que des essais sur machine au repos n'en ont pas fait la preuve.

- **Moins de temps CPU par image** : l'image est limitée par le CPU, et les prochains lots continuent donc de sortir du thread d'image le travail d'envoi et de vérification des textures.
- **Les carrés de la fenêtre**, **la peau qui devient noire** ([#35](https://github.com/kylepelham/El1xr/issues/35)) et **l'examen de la photo qui reste noir** ([#337](https://github.com/kylepelham/El1xr/issues/337)).
- **Le heap de descripteurs** : faire tenir les 1 245 184 emplacements du jeu dans le heap hôte.
- **Le ray tracing matériel sur les cœurs RT**, qui réduirait la mémoire vidéo nécessaire au ray tracing et le rendrait utilisable sur des cartes plus modestes.
- **La génération d'images DLSS par défaut**, une fois ses images générées vérifiées à l'œil.

## Le projet en chiffres

| Chiffre | Quoi |
|---|---|
| 4700+ tests réussis | crates Rust (`cargo test`) et outils Python (`pytest`), lancés par `dev.py gate` (4 712 réussis, 0 avertissement) |
| 26 148 programmes de shaders | traduits de RDNA 2 en DXIL et mis en cache sur disque ; 6 ne se traduisent pas encore |
| 25 751 pipelines GPU | construits avant la partie par `dev.py prewarm` |
| 0 pipeline refusé | sur la RTX 5090, lors d'essais préchauffés avec le profil par défaut du lanceur |

## Contribuer

Les issues et les pull requests sont les bienvenues. Lancez `python tools/dev.py gate` avant d'ouvrir une pull request. Les règles sont dans [CONTRIBUTING.md](../../CONTRIBUTING.md). Pour les questions et les rapports d'essai, contactez Bone/Nevaa sur Discord : **bonemeld**.

## Crédits

- **El1xr** : Bone/Nevaa.
- **VIctory** : Marvisak et ses contributeurs ([VIctory](https://github.com/Marvisak/VIctory), GPL-3.0 ou ultérieure), ainsi que les auteurs des forks à partir desquels il a été assemblé, dont Neptune (VIctory Edit.) de Traffic & zm0kie.
- **AnyXboxX** : Looper_Salty et ses contributeurs, le projet dont El1xr est un fork.
- **Les forks de VIctory dont nous avons appris et dont nous avons porté du code**, parmi lesquels fxceless/victory-fork, Peppacodes, Belobug, stellarr-studio/kelvaroq, uiliannn/VItoriaBr, DoubleGhosty/cool_fox, avatarmanz, 3cvil/M1LK, trustno1-coder, TaynanGT/Vice-Tay, Linox-IDK/LNX-victory, readmet3xt-lab/foxhound, RipcuBAN/victory-fork et Kemerd/VIctory-NVIDIA-RT.
- Chaque composant et chaque auteur, changement par changement, est crédité dans [THIRD_PARTY.md](../../THIRD_PARTY.md). L'historique antérieur du projet se trouve dans [docs/fr/history.md](../fr/history.md).

## Licence

El1xr est distribué sous la [GNU GPL 3.0 ou ultérieure](../../LICENSE). Les parties tierces gardent leur propre licence : le module `Task` de libHttpClient (MIT, `runtime/third_party/libhttpclient-task`) et les tables RDNA 2 générées à partir des tests d'encodage publics de LLVM (Apache 2.0 avec exception LLVM, `PrototypeScarlett/emu/rdna2_ops.py` et `rdna2_shapes.py`).
