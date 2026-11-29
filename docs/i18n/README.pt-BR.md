<div align="center">

![El1xr: Grand Theft Auto VI para Xbox Series rodando em um PC com Windows. Cerca de 24 fps em 1440p no mundo aberto ao longo de uma sessão de 30 minutos numa RTX 5090 com zero travamentos, 0 pipelines recusados, 24,6 s da inicialização até o mundo, jogável em 29 de novembro de 2026](../images/hero.svg)

[English](../../README.md) · [Français](README.fr.md) · [Español](README.es.md) · [Deutsch](README.de.md) · [Italiano](README.it.md) · **Português** · [日本語](README.ja.md) · [中文](README.zh-CN.md) · [Русский](README.ru.md)

</div>

O El1xr roda a versão de Xbox Series de Grand Theft Auto VI (build 1.0.2.1) em um PC com Windows. É o projeto de Bone/Nevaa. O próprio código x86-64 do jogo roda nativamente no seu processador. As chamadas de sistema do console, os comandos Direct3D 12.X e os shaders RDNA 2 são traduzidos para o PC enquanto o jogo roda. Não há emulação de CPU nem conteúdo do jogo neste repositório: você usa a sua própria cópia.

## Status

> [!NOTE]
> **Em 29 de novembro de 2026, GTA VI (Xbox Series, build 1.0.2.1) inicializa, chega aos menus e é jogável no mundo aberto no Windows.** Jogando no mundo aberto em uma RTX 5090 + Ryzen 9 9950X3D em 2560x1440 (1440p), o jogo roda a **cerca de 24 fps ao longo de uma sessão de 30 minutos, estável, com zero travamentos e zero reinicializações do driver da GPU**. Água do oceano, exteriores e interiores sombreados, escala do HUD em 1440p e estabilidade da iluminação interna estão todos corrigidos no perfil padrão do inicializador, com **0 pipelines de GPU recusados**. O par de benchmark sem carga anterior do lote 5 na cena da lanchonete (28 de novembro, antes das correções de 29 de novembro) mediu 15,5-17,0 fps com saída em 3840x2160 renderizada em 2560x1440. A próxima meta é 30 fps estáveis, seguida pelo polimento visual restante (como os espelhos).

![Marcos: inicialização, menu principal e jogo até 24 de novembro de 2026; jogável em 27 de novembro de 2026, agora cerca de 24 fps em 1440p por 30 minutos com zero travamentos; 30 fps a seguir; estabilidade em andamento](../images/milestones.svg)

| Marco | Status | Evidência | Data |
|---|---|---|---|
| Executável roda | Concluído | O executável 1.0.2.1 de Xbox Series inicia no Windows. Seu código x86-64 roda nativamente. | até 24/11/2026 |
| Primeiro quadro | Concluído | A animação de abertura e as telas legais são renderizadas sem cintilação. | até 24/11/2026 |
| Menu principal | Concluído | Tela de perfil, configurações da primeira execução, telas legais, tela de carregamento e menu de pausa funcionam. Os menus rodam a 30 fps (RTX 4070 SUPER). | até 24/11/2026 |
| Jogo em andamento | Concluído | O jogo chega ao mundo aberto e o personagem se move sob o controle do jogador. Uma sessão de 13 minutos na prisão rodou a cerca de 4 fps (RTX 4070 SUPER). | até 24/11/2026 |
| Jogável | Concluído, aproximando-se de 30 fps | O jogo em mundo aberto roda a cerca de 24 fps em 2560x1440 (1440p) ao longo de uma sessão de 30 minutos com zero travamentos (RTX 5090 + Ryzen 9 9950X3D). Um par anterior sem carga do lote 5 na lanchonete mediu 15,5-17,0 fps (ponderados por quadros, 28/11). | 29/11/2026 |
| Progresso na história | Duas primeiras missões concluídas | Um colaborador concluiu as duas primeiras missões em uma sessão de 45 minutos a cerca de 2 fps (RTX 4070 SUPER; relatado, não medido a partir dos logs). Todas as cutscenes são reproduzidas por inteiro. No Linux (Proton, RX 9070 XT), uma execução de 23 minutos passou do prólogo e chegou ao capítulo 1. | 25/11/2026 |
| 30 fps | Perto (~80%) | Cerca de 24 fps (~42 ms/quadro) no mundo aberto em 1440p contra a meta de 33,3 ms (RTX 5090 + Ryzen 9 9950X3D). | 29/11/2026 |
| Estável | 30 min em mundo aberto, 0 travamentos | Uma sessão de 30 minutos no mundo aberto em 1440p rodou de forma estável com zero travamentos e zero reinicializações do driver da GPU; a execução longa automatizada de 15 minutos manteve a memória privada estável após o minuto 5. A parada de 8-9 s ao entrar no mundo não voltou em mais de 47 inicializações, e grandes bugs de renderização (oceano ausente, sombras pretas, estrobo interno, escala do HUD em 1440p) foram corrigidos. Um arquivo de paginação de 64 GB continua recomendado para picos de commit, e espelhos/reflexos com RT desligado continuam em aberto (veja Problemas conhecidos). | 29/11/2026 |

## Desempenho

![Resumo: cerca de 24 fps em 1440p no mundo aberto por 30 minutos com zero travamentos, 0 pipelines de GPU recusados, 0 cintilações de iluminação em interiores e na lanchonete, 2,9 GB de memória de buffers da GPU após 180 s (antes 4,5 GB)](../images/stats.svg)

| Medida (RTX 5090 + Ryzen 9 9950X3D) | Agora | Meta |
|---|---|---|
| Taxa de quadros no mundo aberto em 2560x1440 (1440p), sessão de 30 minutos | **~24 fps (0 travamentos)** | 30+ fps |
| Benchmark da cena da lanchonete, de 20 a 80 s após entrar no mundo (ponderado por quadros, par parte AC do lote 5, 2560x1440 para 3840x2160) | 15,5-17,0 fps | 30+ fps |
| Quadro no percentil 99 nesse minuto na lanchonete (mediana das janelas de 5 segundos) | 174-190 ms | |
| Tempo de CPU para preparar um quadro (linha de base do lote 5) | 15,7-21,2 ms | abaixo do tempo da GPU |
| Pipelines de GPU recusados | **0** (eram 1-7) | 0 |
| Da inicialização ao primeiro quadro do mundo | 23,1-24,6 s | |
| Parada ao entrar no mundo | nenhuma em mais de 47 inicializações; pior quadro de uma execução 771-832 ms | sem engasgos |
| Cintilação de iluminação de período 2 em interiores e introdução | **0** (eram 349 por execução) | nenhuma |
| Escurecimentos de um quadro na lanchonete | **0** (eram 12-19 por execução) | nenhum |
| Memória de buffers de GPU após 180 s | 2,9 GB (eram 4,5 GB) | |

A primeira linha vem de uma sessão de 30 minutos jogando no mundo aberto na build de 29 de novembro (RTX 5090 + Ryzen 9 9950X3D, 2560x1440): cerca de 24 fps, estável com zero travamentos e zero reinicializações do driver da GPU. As linhas 2 e 3 vêm do último par de base sem carga do lote 5 (parte AC, execuções 04_s0 e 07_s0b, 28 de novembro, antes das correções de 29 de novembro): quadros divididos por segundos no minuto que vai de 20 a 80 s depois que o mundo aparece, na cena da lanchonete, na saída de 3840x2160 do jogo (renderizada em 2560x1440 pelo upscaler do próprio jogo), com o diagnóstico de custo da GPU desligado. Nessas execuções estavam ligados um profiler das tabelas de descritores e um log da carga da máquina, e outros programas usavam 5,6-8,2 núcleos. Só a cena já move a taxa de quadros em cerca de 1,5 fps, então trate diferenças abaixo de 2 fps como ruído. Os demais números do lote 5 vêm de pares anteriores do lote 5 com os switches ligados na época.

![Para onde vai um quadro: passes do jogo 22,8 ms, trabalho de GPU do El1xr 7,0 ms, não medido 3,8 ms, GPU ociosa 6,2 ms, contra a linha de 33,3 ms dos 30 fps](../images/frame-budget.svg)

O último perfil de tempos de GPU, feito antes do lote 3, indicava cerca de 40 ms por quadro estabilizado, dos quais os passes de renderização do próprio jogo precisam de 22,8 ms. No lote 5, o upscaling DLSS de uma renderização em 2561x1440 para 3840x2160 rodou a 21,8-22,0 fps, o mesmo que o upscaler do próprio jogo, que renderiza em 2560x1440 (20,1-22,2 fps). Os dois renderizam mais ou menos o mesmo número de pixels, então essa comparação não mostra se é a CPU ou a GPU que limita o quadro, e renderizar os 3840x2160 completos não funciona hoje (veja Problemas conhecidos). A maior parte das mudanças mantidas no lote 5 reduz o tempo de CPU por quadro. Essas taxas de quadros usam a medida antiga, que dá valores mais altos.

![Lote 5: com o pacote de carregamento, da inicialização ao primeiro quadro do mundo caiu de 26,2-26,7 s para 23,1-24,6 s; com TABLE_NULL_ONCE, os escurecimentos de um quadro na lanchonete caíram de 12-19 por execução para 0; com HEAP_WARM, o primeiro quadro do mundo levou 614-702 ms em vez de 781-1048 ms](../images/load-times.svg)

O lote 5 manteve estas mudanças, agora ligadas por padrão no inicializador. Os switches dos lotes 3 e 4 continuam ligados. As taxas de quadros medidas para switches isolados no lote 5 vieram cada uma de um único par de execuções e não se sustentam na medida mais rigorosa usada desde então (dois pares, uma janela fixa da cena, diferenças abaixo de 2 fps tratadas como ruído), então nenhuma é dada aqui.

- **Carregamento mais rápido** (`VICTORY_TEXTURE_HEAPS=1`, `VICTORY_TEXTURE_BLOCK_THREAD=1`, `VICTORY_DSTORAGE_STAGING_MB=256`, `VICTORY_DSTORAGE_POLL_WAIT=1`, `VICTORY_BAKE_STAGE_ALL=1`): texturas em streaming compartilham grandes blocos de memória criados numa thread própria, até 256 MiB de leituras do DirectStorage ficam em andamento em vez de 32, a consulta do jogo por leituras de disco concluídas retorna assim que elas terminam e as passagens de bake são preparadas juntas durante o carregamento. Em dois pares sem carga, o tempo da inicialização até o primeiro quadro do mundo caiu de 26,7 para 24,6 s e de 26,2 para 23,1 s.
- **Cintilação da lanchonete corrigida** (`VICTORY_TABLE_NULL_ONCE=1`): na lanchonete, o fundo escurecia por um quadro a cada cerca de 2 s, 12-19 vezes por execução. Uma tabela de descritores esvaziava o slot de uma textura toda vez que o trabalho de preparação dessa textura era descartado; agora um slot é esvaziado no máximo uma vez. Com o switch ligado, nenhum quadro assim apareceu em uma execução de 110 segundos nem em dois trechos de teste de 18 segundos, sem custo medido.
- **Fim da parada ao entrar no mundo** (`VICTORY_RAW_CHECK=2`): os registros de draws indiretos escritos pelos shaders do jogo são verificados antes de serem executados. No início do lote 5, toda execução congelava por 8,2-9,0 s cerca de 4 s depois de entrar no mundo (5 de 5); nenhuma das 47 inicializações verificadas depois dessa mudança parou.
- **Menos tempo de CPU por quadro**:
  - `VICTORY_SKIP_WC_BACK=1`: grandes escritas de shaders em memória write-combining ficam na placa em vez de serem copiadas de volta.
  - `VICTORY_CARD_BLOCK_REUSE=1`: pedaços de memória da GPU são zerados e reutilizados em vez de alocados de novo. Depois de 180 s, a memória de buffers da GPU era de 2,9 GB em vez de 4,5 GB.
  - `VICTORY_SEND_THREAD=1` e `VICTORY_CARD_RECORD_SEND=1`: as listas de comandos são enviadas, e as listas de sincronização de GPU gravadas, em uma thread própria. O tempo de envio na thread do quadro caiu de 1,56 para 0,11 ms.
  - `VICTORY_FLUSH_BESIDE=1`, `VICTORY_RESET_ASIDE=1`, `VICTORY_COPIED_SHARED=1`, `VICTORY_TEXTURE_HASH_BEHIND=1`, `VICTORY_RESULT_RING=1` e `VICTORY_WIDE_WAKE_ONE=1` com `VICTORY_WAIT_SPIN=50`: cortes menores no trabalho de CPU de cada quadro.
- **Entrada mais rápida no mundo** (`VICTORY_HEAP_WARM=1`): as cópias no host dos heaps de views do jogo são feitas na tela de carregamento, então o primeiro quadro do mundo levou 614 ms em vez de 1048 ms (segundo par; no primeiro par, de 781 para 702 ms).
- **Luz ambiente mais barata** (`VICTORY_AMBIENT_ONCE=1`): o substituto da iluminação ambiente do jogo conta um único rebote.

Nas últimas partes do lote 5 (28 de novembro), estas mudanças também foram mantidas e estão ligadas no inicializador:

- **Peitoril da janela da prisão corrigido** (`VICTORY_VIEW_REPOINT=1` com `VICTORY_STALE_PACKED=1`): as views de textura que uma view sobreposta tinha deixado de fora são refeitas assim que a memória sob elas é mapeada ou escrita, em vez de esperar que a varredura de texturas as encontre. O peitoril ficou certo desde o primeiro quadro da prisão em 2 de 2 execuções; sem o par, ficava errado nos primeiros 2-5 s da tomada em 3 de 5 execuções recentes. O peitoril mais escuro depois, na mesma tomada, é a iluminação do próprio jogo.
- **Sem travadas de bake no mundo** (`VICTORY_BAKE_WORLD_OWN=1`): no mundo, um draw de bake de rosto ou de pele cria só as texturas que lê. Na execução que o testou, a vigilância de bakes marcou 0 travadas no mundo, contra 93 e 98 nas duas execuções de base.
- **Nenhum pipeline recusado** (`VICTORY_HEAP_VIEW_ADDRESS=1`, `VICTORY_MASK_ELSEWHERE=1`, `VICTORY_VOLUMETRICS_WIDE=2`): os shaders de raios de sombra e de volumétricos da água que eram recusados agora são traduzidos. Numa execução na lanchonete com o cache pré-aquecido nenhum pipeline foi recusado, nem no jogo nem antecipadamente (1 e 6-7 nas execuções de base), e as imagens ficaram limpas. As cenas debaixo d'água ainda não foram verificadas com eles.
- **Menos memória** (`VICTORY_HEAP_POOL_TRIM=1`, `VICTORY_DROP_DXIL_AHEAD=1`, `VICTORY_TRIM_IDLE_RINGS=1`), ligados um de cada vez numa mesma inicialização na lanchonete: blocos vazios dos pools de heap são devolvidos (832 MB liberados, memória do processo 0,72 GB menor), o código de shader traduzido também é liberado da memória depois da tradução antecipada (de 585 MB para 0) e os anéis de upload e de staging ociosos são reduzidos (memória do processo 0,99 GB menor). Nenhum quadro lento novo.
- **Também ligados, sem efeito medido na taxa de quadros:** o conjunto de streaming (`VICTORY_SWEEP_FAST=1`, `VICTORY_PLACED_FIRST_MIP_ARRAY=1`, `VICTORY_POOL_FENCE_REST=1`), tabelas de descritores mais rápidas (`VICTORY_TABLE_FAST_ALLOC=1`, `VICTORY_TABLE_CBV_FAST=1`), orçamentos de draws indiretos na memória da placa (`VICTORY_BUDGET_ON_CARD=1`), pipelines mesh feitos de programas traduzidos juntos (`VICTORY_MESH_LINK=1`), shaders de waves traduzidos sob um lock (`VICTORY_WIDE_LOCK=1`), verificações de limpeza sem lock (`VICTORY_CLEAN_LOCKFREE=1`) e cópias de detiling de tamanho fixo (`VICTORY_DETILE_FIXED_RUNS=1`).

Em 29 de novembro de 2026, uma rodada de correções de renderização e estabilidade no mundo aberto entrou e está ligada por padrão no inicializador:

- **Superfície do oceano, faixas na água e física de barcos restauradas** (`VICTORY_RAW_INDIRECT_BARRIER=1`, `VICTORY_WAVE_PAIRS_VT=1`, `VICTORY_OCEAN_BACK_TILED=1`): fazer a transição de buffers de argumentos indiretos gravados por compute (`UNORDERED_ACCESS -> INDIRECT_ARGUMENT`) antes de `ExecuteIndirect` bruto restaurou a superfície ausente do oceano; volumétricos de água emparelhados Wave64 removeram faixas horizontais em blocos pretos preservando a iluminação azul-turquesa da água; e a cópia de volta em modo 27 (`SW_64KB_R_X`) do mapa de altura do oceano restaurou a flutuabilidade adequada dos barcos.
- **Sombras pretas, interiores escuros, vidro estourado e pontinhos em interiores corrigidos** (`VICTORY_AMBIENT_DAY=0.25`, `VICTORY_AMBIENT_FLOOR=0.05`, `VICTORY_AMBIENT_AIR_LOCAL=1`, `VICTORY_AMBIENT_COLOR_BOUND=1`, `VICTORY_AMBIENT_REFLECT=2`, `VICTORY_AMBIENT_SKY_BOUND=1`, `VICTORY_AMBIENT_CHROMA_SCRUB=1`, `VICTORY_AMBIENT_DEPTH_CHECK=1`, `VICTORY_RAYMISS_LEAVE_OUT=1`): iluminação ambiente diurna calibrada por exposição e piso indireto substituíram silhuetas externas totalmente pretas e interiores escuros por detalhes sombreados completos, eliminaram vidro branco estourado e brilho plástico no chão, e reduziram pontinhos brancos em interiores em 83-89% (0 em interiores escuros).
- **Estrobo de iluminação em interiores e introdução corrigido** (`VICTORY_AMBIENT_ONCE_SUB=1`): realimentação subtrativa de um rebote substituiu a oscilação multiplicativa que fazia a iluminação interna piscar claro/escuro a cada dois quadros (349 cintilações no mundo reduzidas a 0).
- **Escala de HUD e menus em 1440p corrigida** (`VICTORY_HUD_LAYOUT_4K=1`): abaixo de saída 4K, o jogo organiza o HUD, o minimapa e o mapa de pausa em 3840x2160 e reduz a escala, mantendo as proporções de 4K em vez de uma interface 1,5x superdimensionada.
- **Mais itens mantidos do lote 5AF**: `VICTORY_LAND_BEFORE_REMAP=1`, `VICTORY_BUDGET_END_NO_WAIT=1`, `VICTORY_SUBPAGES_SKIP=1`, `VICTORY_HEAP_KEEP_BATCH=1`, `VICTORY_HEAP_NET_SPREAD=1` (engasgos de 7 para 1), `VICTORY_AMBIENT_TILED=1`, `VICTORY_SCRUB_KEEP_INT=1`, `VICTORY_FIXED_TRIPS_CHAIN=1` (iluminação interna mais cheia), além do menu F9 compacto para jogadores (`VICTORY_MENU_PLAYER=1`), modo sem bordas/janela ao vivo (`VICTORY_WINDOW_MODE`) e trainer F8 (`VICTORY_MOD_MENU=1`).

O upscaling para uma saída em 3840x2160 não trava mais: três inicializações com upscaling rodaram sem divisão por zero (0xc0000094). O upscaling DLSS fica nítido, mas não aumenta a taxa de quadros em relação ao upscaler do próprio jogo, que renderiza os mesmos 2560x1440. A geração de quadros DLSS (`-FrameGen`, ou Frame generation = dlss no menu F9) exibe cerca de dois quadros para cada quadro real; ela fica desligada por padrão até que os quadros gerados sejam conferidos a olho. O lote 5 também descartou switches que quebravam algo, entre eles `PIPELINE_PIECES` (tela preta), `GUARD_PUBLISH_TRY` (um travamento) e `SPLIT_RAW` (congelamento). O ray tracing (Ray tracing = on no menu F9, ou `VICTORY_RAY_TRACING=on`) agora roda a praticamente a mesma taxa de quadros que sem ele, contra 0,6-1,1 fps antes: 19,7 fps com ele e 17,6 fps sem ele em execuções seguidas na casa (29 de novembro). Ele exige muita memória de vídeo (cerca de 20 GB dos 32 GB da RTX 5090 nos testes), por isso continua desligado por padrão.

### Execução longa

Medido: 15 min 00 s em RTX 5090 + Ryzen 9 9950X3D, saída em 3840x2160, upscaling do próprio jogo, padrões do inicializador com ajustes, build ee99ef6f.

| Média | 1% low | 0,1% low | Quadro mediano | Quadro no percentil 99 |
| --- | --- | --- | --- | --- |
| 20,1 fps | 5,8 fps | 1,9 fps | 46,5 ms | 106,5 ms |

| Quadros acima de | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| Por minuto | 450,66 | 14,53 | 0,73 |
| Na execução | 6760 | 218 | 11 |

Da inicialização ao primeiro quadro do mundo levou 37,1 s. Pipelines recusados: 1. Reinicializações do driver durante a execução: 0.

Calculado por `tools/dev.py report` a partir do log da execução (18068 quadros a partir do primeiro quadro do mundo, carregamento incluído). Os lows de 1% e 0,1% são a taxa de quadros média dos 1% e 0,1% quadros mais lentos.

Esta é uma execução longa automatizada de 15 minutos que mede estabilidade e memória ao lado da sessão de 30 minutos no mundo aberto acima: começou na lanchonete e, sem nenhum comando, ficou parada na janela da prisão a partir do segundo minuto. Nos 9 primeiros minutos, o teste de outro programa usava cerca de 11 núcleos da CPU; os minutos 10 a 15, sem ele, rodaram a 20,6-25,0 fps com um quadro no percentil 99 de 64-81 ms. A memória do jogo cresceu 6,9 GB nos 5 primeiros minutos e depois ficou estável (91 MB a mais nos 10 últimos).

### Máquina de teste

| Componente | Modelo |
|---|---|
| GPU | NVIDIA GeForce RTX 5090, 32 GB, driver 621.24 |
| CPU | AMD Ryzen 9 9950X3D, 16 núcleos / 32 threads |
| Memória | 64 GB DDR5-6000 |
| Arquivo de paginação | 64 GB (limite de commit de 142 GB) |
| Placa-mãe | MSI PRO B650-P WIFI |
| Armazenamento | SSDs NVMe (Samsung 990 EVO Plus) |
| Sistema operacional | Windows 11 (build 26200) |
| Jogo | GTA VI para Xbox Series, build 1.0.2.1 (sua própria cópia) |

Todos os números atuais vêm desta máquina. Os números mais antigos deste README foram medidos em uma RTX 4070 SUPER (Windows) ou em uma RX 9070 XT (Linux), e cada um deles indica isso.

## Como funciona

![Como funciona: o código x86-64 do jogo roda nativamente na CPU; as chamadas de sistema do console vão para o kernel HLE no Windows; os comandos D3D12.X são reconstruídos como Direct3D 12 do host; os shaders RDNA 2 são traduzidos para DXIL e mantidos em cache](../images/how-it-works.svg)

- **O código do jogo** é carregado e executado como está. O Xbox Series e um PC com Windows compartilham o conjunto de instruções x86-64, então nenhuma instrução é emulada.
- **As chamadas de sistema** ao kernel do console e às bibliotecas do GDK são atendidas pela emulação de alto nível (HLE) do El1xr sobre o Windows: memória, threads, arquivos e serviços do sistema.
- **Leituras de disco**: as requisições DirectStorage do jogo são atendidas pelas próprias threads de trabalho do El1xr, com até 256 MiB em andamento. As texturas em streaming são colocadas em blocos de memória compartilhados: cerca de 115.000 texturas em 116 blocos em uma execução típica.
- **Gráficos**: as listas de comandos Direct3D 12.X, a memória e os recursos do console são reconstruídos como Direct3D 12 padrão na sua GPU. As listas de comandos são enviadas a partir de uma thread própria, então a thread de quadro do jogo faz menos desse trabalho.
- **Heaps de descritores**: o jogo endereça até 1.245.184 slots de descritores (sua tabela de views de texturas e buffers). O El1xr os espelha em um único heap do host de cerca de 1.000.000 de slots, compartilhado com suas próprias views, e faz as cópias no host na tela de carregamento. Acomodar o restante ainda é uma questão em aberto (veja Problemas conhecidos).
- **Os shaders** compilados para a GPU RDNA 2 do console são traduzidos para DXIL. Dos 26.148 programas de shader do jogo, todos exceto 6 são traduzidos, e cada tradução fica em cache no disco. `dev.py prewarm` constrói os 25.751 pipelines de GPU do jogo antes de uma execução, para que não sejam compilados durante o jogo.

## Como rodar

Você precisa da sua própria cópia do jogo, Windows 10 ou 11, uma GPU com Shader Model 6.6 e mesh shaders, e Rust.

```powershell
tools\lancer_victory.ps1 -GameDir <pasta do jogo> -Precompile -Warm   # primeira inicialização
tools\lancer_victory.ps1 -GameDir <pasta do jogo>                     # depois
```

A primeira inicialização compila o El1xr e traduz os shaders do jogo antes de abrir o jogo. O [início rápido](../running-gta6.md#quick-start-el1xr-november-2026) (em inglês) lista todos os passos, incluindo o arquivo de paginação de 64 GB.

O guia completo (instalação, configurações, solução de problemas) está em [docs/running-gta6.md](../running-gta6.md).

> [!IMPORTANT]
> Este repositório não contém arquivos do jogo, chaves nem executáveis, e não explica como obtê-los.

<details>
<summary>Comandos para desenvolvedores</summary>

```powershell
python tools/dev.py build      # build de release
python tools/dev.py prewarm    # traduz todos os shaders offline (cerca de 45 s)
python tools/dev.py bench --quiet --seconds 200   # execução medida do jogo
python tools/dev.py gate       # todos os testes, falha com qualquer aviso
```

</details>

## Problemas conhecidos

- **Espelhos.** Espelhos de banheiro e retrovisores laterais de veículos ficam pretos com ray tracing ligado ou desligado: a passada do espelho lê uma textura por um índice de descritor além do limite de 1.000.000 de views por heap da RTX 5090 (o heap do jogo tem 1.245.184 posições). Uma correção está em andamento.
- **A pele pode ficar preta.** Em algumas execuções, a pele de um personagem, na maioria das vezes na lanchonete, fica totalmente preta por alguns segundos e depois volta ao normal ([#35](https://github.com/kylepelham/El1xr/issues/35)).
- **Quadrados escuros sobre uma janela.** Na cutscene de abertura, por volta dos 44 s, quadrados escuros em degraus cobrem a janela atrás de Jason. O lote 5 descartou duas causas suspeitas; a busca continua.
- **Limite do heap de descritores.** O jogo endereça até 1.245.184 slots de descritores, mas o heap do host na RTX 5090 comporta cerca de 1.000.000. Nas execuções do lote 5, 313.000-504.000 das views ativas do jogo ficaram além da parte que o heap do host consegue comportar. Nenhuma forma de acomodá-las foi mantida até agora.
- **A tela do celular não mostra imagem** na tomada da mesa da lanchonete: o vidro rachado é desenhado, mas a tela por baixo continua escura ([#115](https://github.com/kylepelham/El1xr/issues/115)).
- **A inspeção da foto fica preta.** Na cela da prisão, olhar a foto de perto (LT para dar zoom) mostra uma tela preta ([#337](https://github.com/kylepelham/El1xr/issues/337)). Em investigação.
- **Alto uso de memória.** O processo do jogo chega a picos de 33-35 GB. Com um arquivo de paginação pequeno demais, ele cai quando o Windows fica sem memória de commit. O PC de teste roda com um arquivo de paginação de 64 GB.
- **A renderização em 4K nativo fica sem memória.** Renderizar os 3840x2160 completos (escala 1.0), em vez do upscaling do próprio jogo a partir de 2560x1440, esgota hoje a memória do jogo. Isso está sendo trabalhado ([#317](https://github.com/kylepelham/El1xr/issues/317)).
- **Streaming lento.** Depois de entrar no mundo, leva cerca de 72 s para todos os assets chegarem, com pop-in enquanto isso.
- **O quadro espera pela CPU.** Preparar e enviar um quadro leva 15,7-21,2 ms de tempo de CPU.
- **O ray tracing fica desligado por padrão.** Agora ele roda a praticamente a mesma taxa de quadros que sem ele, mas exige cerca de 20 GB de memória de vídeo, então só é viável em placas com muita memória de vídeo, como a RTX 5090.
- **Uma única máquina de referência.** Os números atuais são da RTX 5090 acima. Outras GPUs ainda não foram medidas com a build atual.

## Próximos passos

A meta é 30 fps estáveis com saída em 3840x2160 (renderizada em 2560x1440 pelo upscaler do próprio jogo) na RTX 5090 e, depois, nenhum engasgo e nenhuma falha visual. Cada nova mudança fica desligada por padrão até que execuções de teste com a máquina sem outra carga a comprovem.

- **Menos tempo de CPU por quadro**: o quadro é limitado pela CPU, então os próximos lotes continuam tirando o trabalho de envio e de verificação de texturas da thread do quadro.
- **Os quadrados da janela**, **a pele que fica preta** ([#35](https://github.com/kylepelham/El1xr/issues/35)) e **a inspeção da foto preta** ([#337](https://github.com/kylepelham/El1xr/issues/337)).
- **O heap de descritores**: acomodar os 1.245.184 slots do jogo no heap do host.
- **Ray tracing por hardware nos RT cores**, o que reduziria a memória de vídeo que o ray tracing exige e o tornaria utilizável em placas menores.
- **Geração de quadros do DLSS por padrão**, depois que seus quadros gerados forem verificados a olho.

## Em números

| Número | O quê |
|---|---|
| 4700+ testes aprovados | crates em Rust (`cargo test`) e ferramentas em Python (`pytest`), executados por `dev.py gate` (4.712 aprovados, 0 avisos) |
| 26.148 programas de shader | traduzidos de RDNA 2 para DXIL e em cache no disco; 6 ainda não são traduzidos |
| 25.751 pipelines de GPU | construídos antes do jogo por `dev.py prewarm` |
| 0 pipelines recusados | na RTX 5090, em execuções pré-aquecidas com o perfil padrão do inicializador |

## Como contribuir

Issues e pull requests são bem-vindos. Rode `python tools/dev.py gate` antes de abrir um pull request. As regras estão em [CONTRIBUTING.md](../../CONTRIBUTING.md). Dúvidas e relatos de testes podem ser enviados a Bone/Nevaa no Discord: **bonemeld**.

## Créditos

- **El1xr**: Bone/Nevaa.
- **VIctory**: Marvisak e seus colaboradores ([VIctory](https://github.com/Marvisak/VIctory), GPL-3.0 ou posterior), e os autores dos forks a partir dos quais ele foi montado, entre eles Neptune (VIctory Edit.), de Traffic & zm0kie.
- **AnyXboxX**: Looper_Salty e seus colaboradores, o projeto do qual o El1xr é um fork.
- **Os forks do VIctory com os quais aprendemos e dos quais portamos código**, entre eles fxceless/victory-fork, Peppacodes, Belobug, stellarr-studio/kelvaroq, uiliannn/VItoriaBr, DoubleGhosty/cool_fox, avatarmanz, 3cvil/M1LK, trustno1-coder, TaynanGT/Vice-Tay, Linox-IDK/LNX-victory, readmet3xt-lab/foxhound, RipcuBAN/victory-fork e Kemerd/VIctory-NVIDIA-RT.
- Cada componente e autor, mudança por mudança, é creditado em [THIRD_PARTY.md](../../THIRD_PARTY.md). A história anterior do projeto está em [docs/history.md](../history.md).

## Licença

O El1xr é distribuído sob a [GNU GPL 3.0 ou posterior](../../LICENSE). Partes de terceiros mantêm sua própria licença: o módulo `Task` da libHttpClient (MIT, `runtime/third_party/libhttpclient-task`) e as tabelas RDNA 2 geradas a partir dos testes públicos de codificação do LLVM (Apache 2.0 com exceção LLVM, `PrototypeScarlett/emu/rdna2_ops.py` e `rdna2_shapes.py`).
