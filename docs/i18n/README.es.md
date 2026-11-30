<div align="center">

![El1xr: Grand Theft Auto VI para Xbox Series, en un PC con Windows. Unos 24 fps a 1440p en el mundo abierto durante una sesión de 30 minutos en una RTX 5090 sin cierres inesperados, 0 pipelines rechazados, 24,6 s desde el arranque hasta el mundo, jugable a 29 de noviembre de 2026](../images/hero.svg)

[English](../../README.md) · [Français](README.fr.md) · **Español** · [Deutsch](README.de.md) · [Italiano](README.it.md) · [Português](README.pt-BR.md) · [日本語](README.ja.md) · [中文](README.zh-CN.md) · [Русский](README.ru.md)

</div>

El1xr ejecuta la versión de Xbox Series de Grand Theft Auto VI (build 1.0.2.1) en un PC con Windows. Es el proyecto de Bone/Nevaa. El propio código x86-64 del juego se ejecuta de forma nativa en tu procesador. Sus llamadas al sistema de la consola, sus comandos Direct3D 12.X y sus shaders RDNA 2 se traducen para PC mientras el juego se ejecuta. No hay emulación de CPU ni contenido del juego en este repositorio: tienes que aportar tu propia copia.

## Estado

> [!NOTE]
> **A 29 de noviembre de 2026, GTA VI (Xbox Series, build 1.0.2.1) arranca, llega a los menús y es jugable en el mundo abierto en Windows.** Jugando en el mundo abierto en una RTX 5090 + Ryzen 9 9950X3D a 2560x1440 (1440p), el juego va a **unos 24 fps durante una sesión de 30 minutos, estable, sin cierres inesperados y sin reinicios del controlador de la GPU**. El agua del océano, los exteriores e interiores sombreados, el escalado del HUD a 1440p y la estabilidad de la iluminación interior están corregidos en el perfil por defecto del lanzador, con **0 pipelines de GPU rechazados**. La pareja de pruebas anterior del lote 5 en la escena del diner sin carga (28 de noviembre, antes de las correcciones del 29 de noviembre) midió 15,5-17,0 fps con salida a 3840x2160 renderizada a 2560x1440. El siguiente objetivo son 30 fps estables, seguidos del pulido visual restante (como los espejos).

![Hitos: arranque, menú principal y partida a 24 de noviembre de 2026; jugable el 27 de noviembre de 2026, ahora unos 24 fps a 1440p durante 30 minutos sin cierres inesperados; después 30 fps; estabilidad en curso](../images/milestones.svg)

| Hito | Estado | Pruebas | Fecha |
|---|---|---|---|
| El ejecutable funciona | Hecho | El ejecutable de Xbox Series 1.0.2.1 arranca en Windows. Su código x86-64 se ejecuta de forma nativa. | a más tardar el 24 nov. 2026 |
| Primer fotograma | Hecho | La animación de inicio y las pantallas legales se muestran sin parpadeos. | a más tardar el 24 nov. 2026 |
| Menú principal | Hecho | La pantalla de perfil, los ajustes del primer arranque, las pantallas legales, la pantalla de carga y el menú de pausa funcionan. Los menús van a 30 fps (RTX 4070 SUPER). | a más tardar el 24 nov. 2026 |
| En partida | Hecho | El juego llega al mundo abierto y el personaje se mueve bajo el control del jugador. Una sesión de 13 minutos en la prisión funcionó a unos 4 fps (RTX 4070 SUPER). | a más tardar el 24 nov. 2026 |
| Jugable | Hecho, acercándose a 30 fps | El mundo abierto funciona a unos 24 fps a 2560x1440 (1440p) durante una sesión de 30 minutos sin cierres inesperados (RTX 5090 + Ryzen 9 9950X3D). Una pareja anterior sin carga del lote 5 en el diner midió 15,5-17,0 fps (ponderados por fotogramas, 28 nov.). | 29 nov. 2026 |
| Avance en la historia | Dos primeras misiones completadas | Un colaborador completó las dos primeras misiones en una sesión de 45 minutos a unos 2 fps (RTX 4070 SUPER; según su informe, no medido a partir de los registros). Todas las cinemáticas se reproducen completas. En Linux (Proton, RX 9070 XT), una prueba de 23 minutos superó el prólogo y llegó al capítulo 1. | 25 nov. 2026 |
| 30 fps | Cerca (~80 %) | Unos 24 fps (~42 ms/fotograma) en el mundo abierto a 1440p frente al objetivo de 33,3 ms (RTX 5090 + Ryzen 9 9950X3D). | 29 nov. 2026 |
| Estable | 30 min en mundo abierto, 0 cierres | Una sesión de 30 minutos en el mundo abierto a 1440p funcionó de forma estable sin cierres inesperados ni reinicios del controlador de la GPU; la prueba larga automatizada de 15 minutos mantuvo plana la memoria privada tras el minuto 5. El parón de 8-9 s al entrar en el mundo no volvió en más de 47 arranques, y los grandes fallos de renderizado (océano ausente, sombras negras, parpadeo estroboscópico interior, escala del HUD a 1440p) están corregidos. Sigue recomendándose un archivo de paginación de 64 GB para el pico de memoria confirmada, y los espejos/reflejos con RT desactivado siguen abiertos (ver Problemas conocidos). | 29 nov. 2026 |

## Rendimiento

![De un vistazo: unos 24 fps a 1440p en el mundo abierto durante 30 minutos sin cierres inesperados, 0 pipelines de GPU rechazados, 0 parpadeos de iluminación en interiores y en el diner, 2,9 GB de memoria de búferes de GPU tras 180 s (antes 4,5 GB)](../images/stats.svg)

| Medida (RTX 5090 + Ryzen 9 9950X3D) | Ahora | Objetivo |
|---|---|---|
| Tasa de fotogramas en mundo abierto a 2560x1440 (1440p), sesión de 30 minutos | **~24 fps (0 cierres)** | 30+ fps |
| Prueba en la escena del diner, de 20 a 80 s tras entrar en el mundo (ponderada por fotogramas, pareja parte AC del lote 5, 2560x1440 a 3840x2160) | 15,5-17,0 fps | 30+ fps |
| Fotograma en el percentil 99 en ese minuto del diner (mediana de ventanas de 5 segundos) | 174-190 ms | |
| Tiempo de CPU para preparar un fotograma (base del lote 5) | 15,7-21,2 ms | por debajo del tiempo de la GPU |
| Pipelines de GPU rechazados | **0** (antes 1-7) | 0 |
| Del arranque al primer fotograma del mundo | 23,1-24,6 s | |
| Parón al entrar en el mundo | ninguno en más de 47 arranques; peor fotograma de una prueba 771-832 ms | sin tirones |
| Parpadeo de iluminación de periodo 2 en interiores e intro | **0** (antes 349 por prueba) | ninguno |
| Destellos oscuros de un fotograma en el diner | **0** (antes 12-19 por prueba) | ninguno |
| Memoria de búferes de GPU tras 180 s | 2,9 GB (antes 4,5 GB) | |

La primera fila procede de una sesión de juego de 30 minutos en el mundo abierto con la build del 29 de noviembre (RTX 5090 + Ryzen 9 9950X3D, 2560x1440): unos 24 fps, estable sin cierres inesperados ni reinicios del controlador de la GPU. Las filas 2 y 3 proceden de la última pareja base sin carga del lote 5 (parte AC, pruebas 04_s0 y 07_s0b, 28 de noviembre, antes de las correcciones del 29 de noviembre): fotogramas entre segundos durante el minuto que va de 20 a 80 s después de que aparece el mundo, en la escena del diner, con la salida a 3840x2160 del juego (renderizada a 2560x1440 por el escalador del propio juego), con el diagnóstico de coste de GPU desactivado. En esas pruebas estaban activados un perfilador de tablas de descriptores y un registro de la carga de la máquina, y otros programas ocupaban 5,6-8,2 núcleos. La escena por sí sola mueve la tasa de fotogramas en torno a 1,5 fps, así que trata las diferencias de menos de 2 fps como ruido. Las demás cifras del lote 5 proceden de parejas anteriores del lote 5 con los switches activos entonces.

![En qué se va un fotograma: pasadas del juego 22,8 ms, trabajo de GPU de El1xr 7,0 ms, sin medir 3,8 ms, GPU inactiva 6,2 ms, frente a la línea de 33,3 ms de los 30 fps](../images/frame-budget.svg)

El último perfil de tiempos de GPU, tomado antes del lote 3, situaba un fotograma estabilizado en unos 40 ms, de los que las pasadas de renderizado del propio juego necesitan 22,8 ms. En el lote 5, el escalado DLSS de un renderizado a 2561x1440 hasta 3840x2160 fue a 21,8-22,0 fps, lo mismo que el escalador del propio juego, que renderiza a 2560x1440 (20,1-22,2 fps). Ambos renderizan más o menos el mismo número de píxeles, así que esta comparación no muestra si el fotograma lo limita la CPU o la GPU, y renderizar los 3840x2160 completos no funciona hoy (ver Problemas conocidos). La mayoría de los cambios que conservó el lote 5 recortan el tiempo de CPU por fotograma. Estas tasas de fotogramas usan la medida antigua, que da más.

![Lote 5: con el paquete de carga, del arranque al primer fotograma del mundo pasó de 26,2-26,7 s a 23,1-24,6 s; con TABLE_NULL_ONCE, los destellos oscuros de un fotograma en el diner bajaron de 12-19 por prueba a 0; con HEAP_WARM, el primer fotograma del mundo tardó 614-702 ms en lugar de 781-1048 ms](../images/load-times.svg)

El lote 5 conservó estos cambios, que ahora el lanzador activa por defecto. Los switches de los lotes 3 y 4 siguen activados. Las tasas de fotogramas medidas para switches sueltos en el lote 5 salían cada una de una sola pareja de pruebas y no se sostienen con la medida más estricta que se usa desde entonces (dos parejas, una ventana fija de la escena, diferencias de menos de 2 fps tratadas como ruido), así que aquí no se da ninguna.

- **Carga más rápida** (`VICTORY_TEXTURE_HEAPS=1`, `VICTORY_TEXTURE_BLOCK_THREAD=1`, `VICTORY_DSTORAGE_STAGING_MB=256`, `VICTORY_DSTORAGE_POLL_WAIT=1`, `VICTORY_BAKE_STAGE_ALL=1`): las texturas en streaming comparten grandes bloques de memoria creados en un hilo propio, hay hasta 256 MiB de lecturas de DirectStorage en curso en lugar de 32, la consulta del juego por lecturas de disco terminadas vuelve en cuanto terminan y las pasadas de bake se preparan juntas durante la carga. En dos parejas sin carga, el tiempo desde el arranque hasta el primer fotograma del mundo bajó de 26,7 a 24,6 s y de 26,2 a 23,1 s.
- **Parpadeo del diner corregido** (`VICTORY_TABLE_NULL_ONCE=1`): en el diner, el fondo se oscurecía durante un fotograma más o menos cada 2 s, 12-19 veces por prueba. Una tabla de descriptores vaciaba la ranura de una textura cada vez que se descartaba el trabajo de preparación de esa textura; ahora una ranura se vacía como mucho una vez. Con el switch activado no apareció ningún fotograma así en una prueba de 110 segundos ni en dos segmentos de prueba de 18 segundos, sin coste medido.
- **Se acabó el parón al entrar en el mundo** (`VICTORY_RAW_CHECK=2`): los registros de draws indirectos que escriben los shaders del juego se comprueban antes de ejecutarse. Al principio del lote 5, todas las pruebas se congelaban 8,2-9,0 s unos 4 s después de entrar en el mundo (5 de 5); ninguno de los 47 arranques revisados después de este cambio se paró.
- **Menos tiempo de CPU por fotograma**:
  - `VICTORY_SKIP_WC_BACK=1`: las escrituras grandes de shaders en memoria write-combining se quedan en la tarjeta en lugar de copiarse de vuelta.
  - `VICTORY_CARD_BLOCK_REUSE=1`: los trozos de memoria de GPU se ponen a cero y se reutilizan en lugar de asignarse de nuevo. Tras 180 s, la memoria de búferes de GPU era de 2,9 GB en lugar de 4,5 GB.
  - `VICTORY_SEND_THREAD=1` y `VICTORY_CARD_RECORD_SEND=1`: las listas de comandos se envían, y las listas de sincronización de GPU se graban, en un hilo propio. El tiempo de envío en el hilo del fotograma bajó de 1,56 a 0,11 ms.
  - `VICTORY_FLUSH_BESIDE=1`, `VICTORY_RESET_ASIDE=1`, `VICTORY_COPIED_SHARED=1`, `VICTORY_TEXTURE_HASH_BEHIND=1`, `VICTORY_RESULT_RING=1`, y `VICTORY_WIDE_WAKE_ONE=1` con `VICTORY_WAIT_SPIN=50`: recortes menores del trabajo de CPU de cada fotograma.
- **Entrada en el mundo más rápida** (`VICTORY_HEAP_WARM=1`): las copias del sistema anfitrión de los heaps de vistas del juego se crean en la pantalla de carga, así que el primer fotograma del mundo tardó 614 ms en lugar de 1048 ms (segundo par; primer par de 781 a 702 ms).
- **Luz ambiental más barata** (`VICTORY_AMBIENT_ONCE=1`): el sustituto de la iluminación ambiental del juego cuenta un solo rebote.

En las últimas partes del lote 5 (28 de noviembre) también se conservaron estos cambios, activados en el lanzador:

- **Alféizar de la ventana de la prisión corregido** (`VICTORY_VIEW_REPOINT=1` con `VICTORY_STALE_PACKED=1`): las vistas de textura que una vista solapada había dejado fuera se vuelven a crear en cuanto la memoria que tienen debajo se mapea o se escribe, en lugar de esperar a que el barrido de texturas las encuentre. El alféizar estuvo bien desde el primer fotograma de la prisión en 2 de 2 pruebas; sin la pareja estaba mal durante los primeros 2-5 s del plano en 3 de 5 pruebas recientes. El alféizar más oscuro que se ve después en el plano es la iluminación propia del juego.
- **Sin bloqueos de bake en el mundo** (`VICTORY_BAKE_WORLD_OWN=1`): en el mundo, un draw de bake de cara o de piel crea solo las texturas que lee. En su prueba, la vigilancia de bakes marcó 0 bloqueos en el mundo, frente a 93 y 98 en las dos pruebas base.
- **Ningún pipeline rechazado** (`VICTORY_HEAP_VIEW_ADDRESS=1`, `VICTORY_MASK_ELSEWHERE=1`, `VICTORY_VOLUMETRICS_WIDE=2`): los shaders de rayos de sombra y de volumétricos del agua que se rechazaban ahora se traducen. En una prueba en el diner con la caché precalentada no se rechazó ningún pipeline, ni en juego ni por adelantado (1 y 6-7 en las pruebas base), y las imágenes salieron limpias. Las escenas bajo el agua aún no se han comprobado con ellos.
- **Menos memoria** (`VICTORY_HEAP_POOL_TRIM=1`, `VICTORY_DROP_DXIL_AHEAD=1`, `VICTORY_TRIM_IDLE_RINGS=1`), activados uno tras otro en un mismo arranque en el diner: los bloques vacíos de los pools de heap se devuelven (832 MB liberados, 0,72 GB menos de memoria del proceso), el código de shader traducido también se libera de la memoria tras la traducción anticipada (de 585 MB a 0) y se recortan los anillos de subida y de staging inactivos (0,99 GB menos de memoria del proceso). Ningún fotograma lento nuevo.
- **También activados, sin efecto medido en la tasa de fotogramas:** el conjunto de streaming (`VICTORY_SWEEP_FAST=1`, `VICTORY_PLACED_FIRST_MIP_ARRAY=1`, `VICTORY_POOL_FENCE_REST=1`), tablas de descriptores más rápidas (`VICTORY_TABLE_FAST_ALLOC=1`, `VICTORY_TABLE_CBV_FAST=1`), presupuestos de draws indirectos en la memoria de la tarjeta (`VICTORY_BUDGET_ON_CARD=1`), pipelines mesh creados a partir de programas traducidos juntos (`VICTORY_MESH_LINK=1`), shaders de oleadas traducidos bajo un bloqueo (`VICTORY_WIDE_LOCK=1`), comprobaciones de limpieza sin bloqueo (`VICTORY_CLEAN_LOCKFREE=1`) y copias de destilado de tamaño fijo (`VICTORY_DETILE_FIXED_RUNS=1`).

El 29 de noviembre de 2026 llegó una ronda de correcciones de renderizado y estabilidad en el mundo abierto, activada por defecto en el lanzador:

- **Superficie del océano, bandas de agua y física de barcos restauradas** (`VICTORY_RAW_INDIRECT_BARRIER=1`, `VICTORY_WAVE_PAIRS_VT=1`, `VICTORY_OCEAN_BACK_TILED=1`): transicionar los búferes de argumentos indirectos escritos por compute (`UNORDERED_ACCESS -> INDIRECT_ARGUMENT`) antes de `ExecuteIndirect` en bruto restauró la superficie ausente del océano; los volumétricos de agua emparejados Wave64 eliminaron las bandas negras horizontales en bloque conservando la iluminación turquesa del agua; y la copia de vuelta en modo 27 (`SW_64KB_R_X`) del mapa de alturas del océano restauró la flotabilidad correcta de los barcos.
- **Sombras negras, interiores oscuros, cristales quemados y motas en interiores corregidos** (`VICTORY_AMBIENT_DAY=0.25`, `VICTORY_AMBIENT_FLOOR=0.05`, `VICTORY_AMBIENT_AIR_LOCAL=1`, `VICTORY_AMBIENT_COLOR_BOUND=1`, `VICTORY_AMBIENT_REFLECT=2`, `VICTORY_AMBIENT_SKY_BOUND=1`, `VICTORY_AMBIENT_CHROMA_SCRUB=1`, `VICTORY_AMBIENT_DEPTH_CHECK=1`, `VICTORY_RAYMISS_LEAVE_OUT=1`): la luz ambiental diurna calibrada por exposición y el suelo indirecto sustituyeron las siluetas exteriores completamente negras y los interiores oscuros por detalle sombreado completo, eliminaron el cristal blanco quemado y el brillo plástico del suelo, y redujeron las motas blancas en interiores en un 83-89 % (0 en interiores oscuros).
- **Parpadeo estroboscópico de iluminación en interiores e intro corregido** (`VICTORY_AMBIENT_ONCE_SUB=1`): la realimentación sustractiva de un rebote sustituyó la oscilación multiplicativa que hacía parpadear la iluminación interior entre claro y oscuro cada dos fotogramas (de 349 parpadeos en el mundo a 0).
- **Escalado del HUD y menús a 1440p corregido** (`VICTORY_HUD_LAYOUT_4K=1`): por debajo de salida 4K, el juego maqueta el HUD, el minimapa y el mapa de pausa a 3840x2160 y reduce la escala, manteniendo las proporciones de 4K en lugar de una interfaz 1,5x sobredimensionada.
- **Más cambios conservados del lote 5AF**: `VICTORY_LAND_BEFORE_REMAP=1`, `VICTORY_BUDGET_END_NO_WAIT=1`, `VICTORY_SUBPAGES_SKIP=1`, `VICTORY_HEAP_KEEP_BATCH=1`, `VICTORY_HEAP_NET_SPREAD=1` (tirones de 7 a 1), `VICTORY_AMBIENT_TILED=1`, `VICTORY_SCRUB_KEEP_INT=1`, `VICTORY_FIXED_TRIPS_CHAIN=1` (iluminación interior más rica), además del menú F9 compacto para jugadores (`VICTORY_MENU_PLAYER=1`), el modo sin bordes/ventana en vivo (`VICTORY_WINDOW_MODE`) y el trainer F8 (`VICTORY_MOD_MENU=1`).

El escalado a una salida de 3840x2160 ya no provoca cierres: tres arranques con escalado se completaron sin división por cero (0xc0000094). El escalado DLSS se ve nítido, pero no aumenta la tasa de fotogramas respecto al escalador del propio juego, que renderiza los mismos 2560x1440. La generación de fotogramas DLSS (`-FrameGen`, o Frame generation = dlss en el menú F9) muestra unos dos fotogramas por cada fotograma real; sigue desactivada por defecto hasta que los fotogramas generados se hayan revisado a simple vista. El lote 5 también descartó switches que rompían algo, entre ellos `PIPELINE_PIECES` (pantalla negra), `GUARD_PUBLISH_TRY` (un cierre inesperado) y `SPLIT_RAW` (cuelgue). El ray tracing (Ray tracing = on en el menú F9, o `VICTORY_RAY_TRACING=on`) ahora va a aproximadamente la misma tasa de fotogramas que sin él, frente a los 0,6-1,1 fps de antes: 19,7 fps con él y 17,6 fps sin él en pasadas consecutivas en la casa (29 de noviembre). Necesita mucha memoria de vídeo (unos 20 GB de los 32 GB de la RTX 5090 en las pruebas), así que sigue desactivado por defecto.

### Prueba larga

Medido: 15 min 00 s en RTX 5090 + Ryzen 9 9950X3D, salida a 3840x2160, escalado del propio juego, valores por defecto del lanzador con ajustes, build ee99ef6f.

| Media | 1 % bajo | 0,1 % bajo | Fotograma mediano | Fotograma en el percentil 99 |
| --- | --- | --- | --- | --- |
| 20,1 fps | 5,8 fps | 1,9 fps | 46,5 ms | 106,5 ms |

| Fotogramas de más de | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| Por minuto | 450,66 | 14,53 | 0,73 |
| En la prueba | 6760 | 218 | 11 |

El arranque hasta el primer fotograma del mundo tardó 37,1 s. Pipelines rechazados: 1. Reinicios del controlador durante la prueba: 0.

Calculado por `tools/dev.py report` a partir del registro de la prueba (18068 fotogramas desde el primer fotograma del mundo, carga incluida). Los mínimos del 1 % y del 0,1 % son la tasa de fotogramas media del 1 % y del 0,1 % de fotogramas más lentos.

Esta es una prueba larga automatizada de 15 minutos que mide la estabilidad y la memoria junto con la sesión de 30 minutos en el mundo abierto de arriba: empezó en el diner y, sin ninguna entrada, se quedó en la ventana de la prisión desde el segundo minuto. Durante sus 9 primeros minutos la prueba de otro programa usaba unos 11 núcleos de la CPU; los minutos 10 a 15, sin ella, fueron a 20,6-25,0 fps con un fotograma en el percentil 99 de 64-81 ms. La memoria del juego creció 6,9 GB en los 5 primeros minutos y luego se mantuvo estable (91 MB más en los 10 últimos).

### Equipo de prueba

| Componente | Modelo |
|---|---|
| GPU | NVIDIA GeForce RTX 5090, 32 GB, controlador 621.24 |
| CPU | AMD Ryzen 9 9950X3D, 16 núcleos / 32 hilos |
| Memoria | 64 GB DDR5-6000 |
| Archivo de paginación | 64 GB (límite de memoria confirmada: 142 GB) |
| Placa base | MSI PRO B650-P WIFI |
| Almacenamiento | SSD NVMe (Samsung 990 EVO Plus) |
| Sistema operativo | Windows 11 (build 26200) |
| Juego | GTA VI para Xbox Series, build 1.0.2.1 (tu propia copia) |

Todas las cifras actuales proceden de este equipo. Las cifras más antiguas de este README se midieron en una RTX 4070 SUPER (Windows) o en una RX 9070 XT (Linux), y en cada caso se indica.

## Cómo funciona

![Cómo funciona: el código x86-64 del juego se ejecuta de forma nativa en la CPU; las llamadas al sistema de la consola van al kernel HLE sobre Windows; los comandos D3D12.X se reconstruyen como Direct3D 12 del sistema anfitrión; los shaders RDNA 2 se traducen a DXIL y se guardan en caché](../images/how-it-works.svg)

- **El código del juego** se carga y se ejecuta tal cual. La Xbox Series y un PC con Windows comparten el conjunto de instrucciones x86-64, así que no se emula ninguna instrucción.
- **Las llamadas al sistema** dirigidas al kernel de la consola y a las bibliotecas GDK las atiende la emulación de alto nivel (HLE) de El1xr sobre Windows: memoria, hilos, archivos y servicios del sistema.
- **Lecturas de disco**: las peticiones DirectStorage del juego las atienden hilos de trabajo propios de El1xr, con hasta 256 MiB en curso. Las texturas que llegan por streaming se colocan en bloques de memoria compartidos: unas 115.000 texturas en 116 bloques en una prueba típica.
- **Gráficos**: las listas de comandos Direct3D 12.X de la consola, su memoria y sus recursos se reconstruyen como Direct3D 12 estándar en tu GPU. Las listas de comandos se envían desde un hilo propio, de modo que el hilo del fotograma del juego hace menos de ese trabajo.
- **Heaps de descriptores**: el juego direcciona hasta 1.245.184 ranuras de descriptores (su tabla de vistas de texturas y búferes). El1xr las refleja en un único heap del sistema anfitrión de aproximadamente 1.000.000 de ranuras, compartido con sus propias vistas, y crea las copias del sistema anfitrión en la pantalla de carga. Hacer caber el resto sigue pendiente (ver Problemas conocidos).
- **Los shaders** compilados para la GPU RDNA 2 de la consola se traducen a DXIL. De los 26.148 programas de shaders del juego se traducen todos salvo 6, y cada traducción se guarda en caché en disco. `dev.py prewarm` construye los 25.751 pipelines de GPU del juego antes de una prueba, para que no se compilen durante la partida.

## Ejecútalo

Necesitas tu propia copia del juego, Windows 10 u 11, una GPU con Shader Model 6.6 y mesh shaders, y Rust.

```powershell
tools\lancer_victory.ps1 -GameDir <carpeta del juego> -Precompile -Warm   # primer arranque
tools\lancer_victory.ps1 -GameDir <carpeta del juego>                     # después
```

El primer arranque compila El1xr y traduce los shaders del juego antes de iniciar el juego. El [inicio rápido](../running-gta6.md#quick-start-el1xr-november-2026) (en inglés) recoge todos los pasos, incluido el archivo de paginación de 64 GB.

La guía completa (instalación, ajustes, solución de problemas) está en [docs/running-gta6.md](../running-gta6.md).

> [!IMPORTANT]
> Este repositorio no contiene archivos del juego, claves ni ejecutables, y no explica cómo conseguirlos.

<details>
<summary>Comandos de desarrollo</summary>

```powershell
python tools/dev.py build      # compilación release
python tools/dev.py prewarm    # traduce todos los shaders sin conexión (unos 45 s)
python tools/dev.py bench --quiet --seconds 200   # partida medida
python tools/dev.py gate       # todos los tests, falla ante cualquier aviso
```

</details>

## Problemas conocidos

- **Espejos.** Los espejos de los baños y los retrovisores de los vehículos se renderizan en negro con el ray tracing activado o desactivado: la pasada del espejo lee una textura a través de un índice de descriptor más allá del límite de 1.000.000 de vistas por heap de la RTX 5090 (el heap del juego tiene 1.245.184 posiciones). Hay una corrección en curso.
- **La piel puede volverse negra.** En algunas pruebas, la piel de un personaje, casi siempre en el diner, se vuelve negra por completo durante unos segundos y después vuelve a la normalidad ([#35](https://github.com/kylepelham/El1xr/issues/35)).
- **Cuadrados oscuros sobre una ventana.** En la cinemática inicial, hacia el segundo 44, unos cuadrados oscuros escalonados cubren la ventana detrás de Jason. El lote 5 descartó dos causas sospechosas; la búsqueda continúa.
- **Límite del heap de descriptores.** El juego direcciona hasta 1.245.184 ranuras de descriptores, pero el heap del sistema anfitrión en la RTX 5090 admite aproximadamente 1.000.000. En las pruebas del lote 5, entre 313.000 y 504.000 de las vistas activas del juego quedaban más allá de la parte que cabe en el heap del sistema anfitrión. Todavía no se ha conservado ninguna forma de hacerlas caber.
- **La pantalla del teléfono no muestra imagen** en el plano de la mesa del diner: el cristal roto se dibuja, pero la pantalla de debajo sigue oscura ([#115](https://github.com/kylepelham/El1xr/issues/115)).
- **La inspección de la foto sale negra.** En la celda de la prisión, mirar la foto de cerca (LT para ampliar) muestra una pantalla negra ([#337](https://github.com/kylepelham/El1xr/issues/337)). En investigación.
- **Uso de memoria elevado.** El proceso del juego llega a 33-35 GB. Con un archivo de paginación demasiado pequeño, se cierra cuando Windows se queda sin memoria confirmada. El PC de prueba funciona con un archivo de paginación de 64 GB.
- **El renderizado a 4K nativo se queda sin memoria.** Renderizar los 3840x2160 completos (escala 1.0), en lugar del escalado del propio juego desde 2560x1440, agota hoy la memoria del juego. Se está trabajando en ello ([#317](https://github.com/kylepelham/El1xr/issues/317)).
- **Streaming lento.** Tras entrar en el mundo, todos los recursos tardan unos 72 s en llegar, con elementos que aparecen de golpe mientras tanto.
- **El fotograma espera a la CPU.** Preparar y enviar un fotograma cuesta 15,7-21,2 ms de tiempo de CPU.
- **El ray tracing está desactivado por defecto.** Ahora va a aproximadamente la misma tasa de fotogramas que sin él, pero necesita unos 20 GB de memoria de vídeo, así que solo es práctico en tarjetas con mucha memoria de vídeo, como la RTX 5090.
- **Un único equipo de referencia.** Las cifras actuales proceden de la RTX 5090 indicada arriba. Las demás GPU no se han medido con la build actual.

## Próximos pasos

El objetivo son 30 fps estables con salida a 3840x2160 (renderizada a 2560x1440 por el escalador del propio juego) en la RTX 5090, y después eliminar los tirones y los fallos visuales. Cada cambio nuevo permanece desactivado por defecto hasta que pruebas con el equipo en reposo lo validen.

- **Menos tiempo de CPU por fotograma**: el fotograma está limitado por la CPU, así que los próximos lotes seguirán sacando del hilo del fotograma el trabajo de envío y de comprobación de texturas.
- **Los cuadrados de la ventana**, **la piel que se vuelve negra** ([#35](https://github.com/kylepelham/El1xr/issues/35)) y **la inspección de la foto en negro** ([#337](https://github.com/kylepelham/El1xr/issues/337)).
- **El heap de descriptores**: hacer caber las 1.245.184 ranuras del juego en el heap del sistema anfitrión.
- **Ray tracing por hardware en los núcleos RT**, que reduciría la memoria de vídeo que necesita el ray tracing y lo haría utilizable en tarjetas más pequeñas.
- **Generación de fotogramas DLSS por defecto**, cuando se hayan revisado a ojo sus fotogramas generados.

## El proyecto en cifras

| Cifra | Qué |
|---|---|
| 4700+ pruebas superadas | crates de Rust (`cargo test`) y herramientas de Python (`pytest`), ejecutadas por `dev.py gate` (4.712 superadas, 0 avisos) |
| 26.148 programas de shaders | traducidos de RDNA 2 a DXIL y en caché en disco; 6 todavía no se traducen |
| 25.751 pipelines de GPU | construidos antes de jugar por `dev.py prewarm` |
| 0 pipelines rechazados | en la RTX 5090, en pruebas precalentadas con el perfil por defecto del lanzador |

## Contribuir

Las issues y las pull requests son bienvenidas. Ejecuta `python tools/dev.py gate` antes de abrir una pull request. Las normas están en [CONTRIBUTING.md](../../CONTRIBUTING.md). Las preguntas y los informes de pruebas van dirigidos a Bone/Nevaa en Discord: **bonemeld**.

## Créditos

- **El1xr**: Bone/Nevaa.
- **VIctory**: Marvisak y sus colaboradores ([VIctory](https://github.com/Marvisak/VIctory), GPL-3.0 o posterior), y los autores de los forks a partir de los que se ensambló, entre ellos Neptune (VIctory Edit.) de Traffic & zm0kie.
- **AnyXboxX**: Looper_Salty y sus colaboradores, el proyecto del que El1xr es un fork.
- **Los forks de VIctory de los que hemos aprendido y portado código**, entre ellos fxceless/victory-fork, Peppacodes, Belobug, stellarr-studio/kelvaroq, uiliannn/VItoriaBr, DoubleGhosty/cool_fox, avatarmanz, 3cvil/M1LK, trustno1-coder, TaynanGT/Vice-Tay, Linox-IDK/LNX-victory, readmet3xt-lab/foxhound, RipcuBAN/victory-fork y Kemerd/VIctory-NVIDIA-RT.
- Cada componente y cada autor, cambio por cambio, se acredita en [THIRD_PARTY.md](../../THIRD_PARTY.md). La historia anterior del proyecto está en [docs/history.md](../history.md).

## Licencia

El1xr se distribuye bajo la [GNU GPL 3.0 o posterior](../../LICENSE). Las partes de terceros conservan su propia licencia: el módulo `Task` de libHttpClient (MIT, `runtime/third_party/libhttpclient-task`) y las tablas RDNA 2 generadas a partir de las pruebas públicas de codificación de LLVM (Apache 2.0 con excepción LLVM, `PrototypeScarlett/emu/rdna2_ops.py` y `rdna2_shapes.py`).
