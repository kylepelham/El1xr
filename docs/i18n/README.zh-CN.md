<div align="center">

![El1xr：在 Windows PC 上运行 Xbox Series 版 Grand Theft Auto VI。RTX 5090 上 1440p 开放世界 30 分钟游戏约 24 fps、零崩溃，0 个被拒绝的管线，从启动到进入世界 24.6 秒，截至 2026 年 11 月 29 日可游玩](../images/hero.svg)

[English](../../README.md) · [Français](README.fr.md) · [Español](README.es.md) · [Deutsch](README.de.md) · [Italiano](README.it.md) · [Português](README.pt-BR.md) · [日本語](README.ja.md) · **中文** · [Русский](README.ru.md)

</div>

El1xr 让 Xbox Series 版 Grand Theft Auto VI（版本 1.0.2.1）在 Windows PC 上运行，是 Bone/Nevaa 的项目。游戏自身的 x86-64 代码在你的处理器上以原生方式运行；它的主机系统调用、Direct3D 12.X 命令和 RDNA 2 着色器则在游戏运行时被翻译为 PC 可用的形式。本项目不做 CPU 模拟，本仓库也不包含任何游戏内容：你需要使用自己的游戏副本。

## 现状

> [!NOTE]
> **截至 2026 年 11 月 29 日，GTA VI（Xbox Series，版本 1.0.2.1）已能在 Windows 上启动、进入菜单，并在开放世界中游玩。**在 RTX 5090 + Ryzen 9 9950X3D、2560x1440（1440p）的开放世界游玩中，游戏在 **30 分钟内稳定运行在约 24 fps，零崩溃、零 GPU 驱动重置**。海水、室外与室内阴影细节、1440p HUD 缩放以及室内光照稳定性均已在启动器默认配置中修复，**被拒绝的 GPU 管线为 0**。早先第 5 批在餐馆场景的一对无干扰基准测试（11 月 28 日，11 月 29 日修复之前）在 2560x1440 渲染的 3840x2160 输出下测得 15.5-17.0 fps。下一个目标是稳定 30 fps，随后是剩余的画面打磨（例如镜子）。

![里程碑：启动、主菜单和进入游戏于 2026 年 11 月 24 日前完成；2026 年 11 月 27 日可游玩，现在 1440p 开放世界 30 分钟约 24 fps 零崩溃；下一步 30 fps；稳定性进行中](../images/milestones.svg)

| 里程碑 | 状态 | 依据 | 日期 |
|---|---|---|---|
| 可执行文件运行 | 已完成 | Xbox Series 1.0.2.1 的可执行文件可在 Windows 上启动，其 x86-64 代码以原生方式运行。 | 2026 年 11 月 24 日前 |
| 第一帧 | 已完成 | 启动动画和法律声明画面渲染正常，没有闪烁。 | 2026 年 11 月 24 日前 |
| 主菜单 | 已完成 | 档案画面、首次运行设置、法律声明画面、加载画面和暂停菜单全部正常工作。菜单以 30 fps 运行（RTX 4070 SUPER）。 | 2026 年 11 月 24 日前 |
| 进入游戏 | 已完成 | 游戏可进入开放世界，角色可由玩家操控移动。在监狱中进行的一次 13 分钟游戏约为 4 fps（RTX 4070 SUPER）。 | 2026 年 11 月 24 日前 |
| 可游玩 | 已完成，接近 30 fps | 在 2560x1440（1440p）下开放世界游玩 30 分钟约 24 fps，零崩溃（RTX 5090 + Ryzen 9 9950X3D）。早先第 5 批一对无干扰的餐馆运行测得 15.5-17.0 fps（按帧加权，11 月 28 日）。 | 2026 年 11 月 29 日 |
| 剧情进度 | 已完成前两个任务 | 一位贡献者在一次约 2 fps 的 45 分钟游戏中完成了前两个任务（RTX 4070 SUPER；为本人报告，并非根据日志测得）。所有过场动画均可完整播放。在 Linux（Proton，RX 9070 XT）上，一次 23 分钟的运行通过了序章，进入第 1 章。 | 2026 年 11 月 25 日 |
| 30 fps | 接近（约 80%） | 1440p 开放世界约 24 fps（约 42 ms/帧），目标为 33.3 ms（RTX 5090 + Ryzen 9 9950X3D）。 | 2026 年 11 月 29 日 |
| 稳定 | 30 分钟开放世界，0 崩溃 | 1440p 下 30 分钟开放世界游戏稳定运行，零崩溃且零 GPU 驱动重置；15 分钟自动长时间运行在第 5 分钟后私有内存保持平稳。进入世界时的 8-9 秒停顿在 47 次以上启动中未再出现，主要渲染错误（缺失的海洋、纯黑阴影、室内频闪、1440p HUD 缩放）均已修复。峰值内存提交仍建议使用 64 GB 页面文件，关闭 RT 时的镜面与反射仍待解决（见“已知问题”）。 | 2026 年 11 月 29 日 |

## 性能

![概览：1440p 开放世界 30 分钟约 24 fps 零崩溃，0 个被拒绝的 GPU 管线，0 次室内与餐馆光照闪烁，180 秒后 GPU 缓冲区内存 2.9 GB（原为 4.5 GB）](../images/stats.svg)

| 指标（RTX 5090 + Ryzen 9 9950X3D） | 当前 | 目标 |
|---|---|---|
| 2560x1440（1440p）开放世界帧率，30 分钟游戏 | **~24 fps（0 崩溃）** | 30+ fps |
| 餐馆场景基准测试，进入世界后 20-80 秒（按帧加权，第 5 批 AC 部分一对运行，2560x1440 放大至 3840x2160） | 15.5-17.0 fps | 30+ fps |
| 该餐馆分钟内第 99 百分位帧（5 秒窗口的中位数） | 174-190 ms | |
| 准备一帧的 CPU 时间（第 5 批基准） | 15.7-21.2 ms | 低于 GPU 时间 |
| 被拒绝的 GPU 管线 | **0**（此前为 1-7） | 0 |
| 从启动到世界第一帧 | 23.1-24.6 s | |
| 进入世界时的停顿 | 47 次以上启动均未出现；单次运行的最差帧 771-832 ms | 无卡顿 |
| 室内与片头周期-2 光照闪烁 | **0**（此前每次运行 349 次） | 无 |
| 餐馆中的单帧变暗闪烁 | **0**（此前每次运行 12-19 次） | 无 |
| 180 秒后的 GPU 缓冲区内存 | 2.9 GB（此前为 4.5 GB） | |

第一行来自 11 月 29 日版本上的 30 分钟开放世界游玩（RTX 5090 + Ryzen 9 9950X3D，2560x1440）：约 24 fps，稳定、零崩溃且零 GPU 驱动重置。第 2 和第 3 行来自第 5 批最近一对无干扰基准运行（AC 部分，运行 04_s0 和 07_s0b，11 月 28 日，在 11 月 29 日修复之前）：在餐馆场景中，取世界出现后 20 到 80 秒这一分钟的帧数除以秒数，使用游戏的 3840x2160 输出（由游戏自身的超分辨率从 2560x1440 渲染），GPU 开销诊断关闭。这些运行开启了描述符表分析器和机器负载日志，其他程序占用 5.6-8.2 个核心。仅场景本身就会让帧率变化约 1.5 fps，因此低于 2 fps 的差异应视为噪声。其余第 5 批数字来自更早的第 5 批对比运行及当时开启的开关。

![一帧的时间去向：游戏渲染通道 22.8 ms，El1xr 的 GPU 工作 7.0 ms，未计时 3.8 ms，GPU 空闲 6.2 ms，对照 30 fps 对应的 33.3 ms 线](../images/frame-budget.svg)

在第 3 批之前采集的最近一次 GPU 时间剖析中，稳定后的一帧约需 40 ms，其中游戏自身的渲染通道占 22.8 ms。在第 5 批中，DLSS 把 2561x1440 的渲染放大到 3840x2160 时为 21.8-22.0 fps，与以 2560x1440 渲染的游戏自身超分辨率（20.1-22.2 fps）相同。两者渲染的像素数大致相同，所以这一对比并不能说明限制帧率的是 CPU 还是 GPU；而完整渲染 3840x2160 目前还无法运行（见“已知问题”）。第 5 批保留的改动大多是在削减每帧的 CPU 时间。这些帧率使用的是偏高的旧测量方式。

![第 5 批：使用加载开关组后，从启动到世界第一帧由 26.2-26.7 秒缩短至 23.1-24.6 秒；使用 TABLE_NULL_ONCE 后，餐馆中的单帧变暗闪烁由每次运行 12-19 次降至 0 次；使用 HEAP_WARM 后，世界第一帧耗时 614-702 ms，而不是 781-1048 ms](../images/load-times.svg)

第 5 批保留了以下改动，现在由启动器默认开启。第 3、4 批的开关仍然开启。第 5 批中针对单个开关测得的帧率都只来自一对运行，经不起此后采用的更严格的测量（两对运行、固定场景窗口、低于 2 fps 的差异视为噪声），因此这里不再给出。

- **更快的加载**（`VICTORY_TEXTURE_HEAPS=1`、`VICTORY_TEXTURE_BLOCK_THREAD=1`、`VICTORY_DSTORAGE_STAGING_MB=256`、`VICTORY_DSTORAGE_POLL_WAIT=1`、`VICTORY_BAKE_STAGE_ALL=1`）：流式纹理共享在独立线程上创建的大内存块，同时进行的 DirectStorage 读取从 32 MiB 增加到最多 256 MiB，游戏对已完成磁盘读取的轮询在读取完成后立即返回，烘焙通道在加载期间集中准备。在两对无干扰的运行中，从启动到世界第一帧的时间从 26.7 秒降到 24.6 秒，以及从 26.2 秒降到 23.1 秒。
- **修复餐馆闪烁**（`VICTORY_TABLE_NULL_ONCE=1`）：在餐馆中，背景大约每 2 秒变暗一帧，每次运行 12-19 次。原因是每当某个纹理的准备工作被裁剪掉时，描述符表就会清空该纹理的槽位；现在一个槽位最多只清空一次。开启此开关后，在一次 110 秒运行和两段 18 秒的测试片段中都没有再出现这样的帧，也没有可测量的代价。
- **消除进入世界时的停顿**（`VICTORY_RAW_CHECK=2`）：由游戏着色器写入的间接绘制记录会在执行前接受检查。第 5 批早期，每次运行都会在进入世界约 4 秒后冻结 8.2-9.0 秒（5 次中 5 次）；此改动之后检查过的 47 次启动中没有一次出现停顿。
- **减少每帧的 CPU 时间**：
  - `VICTORY_SKIP_WC_BACK=1`：着色器对写合并内存的大块写入留在显卡上，不再拷回。
  - `VICTORY_CARD_BLOCK_REUSE=1`：GPU 内存块清零后重复使用，而不是重新分配。180 秒后 GPU 缓冲区内存为 2.9 GB，而不是 4.5 GB。
  - `VICTORY_SEND_THREAD=1` 和 `VICTORY_CARD_RECORD_SEND=1`：命令列表的提交和 GPU 同步列表的录制在独立线程上进行。帧线程上的提交时间由 1.56 ms 降至 0.11 ms。
  - `VICTORY_FLUSH_BESIDE=1`、`VICTORY_RESET_ASIDE=1`、`VICTORY_COPIED_SHARED=1`、`VICTORY_TEXTURE_HASH_BEHIND=1`、`VICTORY_RESULT_RING=1`，以及 `VICTORY_WIDE_WAKE_ONE=1` 配合 `VICTORY_WAIT_SPIN=50`：小幅削减每帧的 CPU 工作。
- **更快进入世界**（`VICTORY_HEAP_WARM=1`）：游戏视图堆的宿主机副本在加载画面期间创建，因此世界第一帧耗时 614 ms，而不是 1048 ms（第二组对比运行；第一组由 781 ms 降至 702 ms）。
- **更省的环境光**（`VICTORY_AMBIENT_ONCE=1`）：游戏环境光的替代实现只计算一次反弹。

在第 5 批的最后几部分（11 月 28 日），以下改动也被保留，并已在启动器中开启：

- **修复了监狱窗台**（`VICTORY_VIEW_REPOINT=1` 配合 `VICTORY_STALE_PACKED=1`）：被重叠视图遗漏的纹理视图，会在其下方内存被映射或写入时立即重建，而不必等纹理扫描找到它们。在 2 次运行中，窗台 2 次都从监狱的第一帧起就正确；没有这对开关时，最近 5 次运行中有 3 次在镜头的前 2-5 秒出错。镜头后段窗台变暗是游戏本身的光照。
- **世界中的烘焙卡顿消失**（`VICTORY_BAKE_WORLD_OWN=1`）：在世界中，面部或皮肤的烘焙绘制只生成它读取的纹理。在其测试运行中，烘焙监视在世界中标记的卡顿为 0 次，两次基准运行中分别为 93 次和 98 次。
- **没有被拒绝的管线**（`VICTORY_HEAP_VIEW_ADDRESS=1`、`VICTORY_MASK_ELSEWHERE=1`、`VICTORY_VOLUMETRICS_WIDE=2`）：原先被拒绝的阴影光线和水体体积效果着色器现在可以转换。在一次预热缓存的餐馆运行中，无论游戏中还是提前创建，都没有管线被拒绝（基准运行中为 1 和 6-7），画面也正常。水下场景尚未用它们检查。
- **更少的内存**（`VICTORY_HEAP_POOL_TRIM=1`、`VICTORY_DROP_DXIL_AHEAD=1`、`VICTORY_TRIM_IDLE_RINGS=1`，在同一次餐馆启动中依次开启）：归还堆池中的空块（释放 832 MB，进程内存减少 0.72 GB），提前转换之后也从内存中释放已转换的着色器代码（从 585 MB 降到 0），并缩减空闲的上传和暂存环（进程内存减少 0.99 GB）。没有出现新的慢帧。
- **同样开启、对帧率没有测得效果的：** 流式加载组（`VICTORY_SWEEP_FAST=1`、`VICTORY_PLACED_FIRST_MIP_ARRAY=1`、`VICTORY_POOL_FENCE_REST=1`）、更快的描述符表（`VICTORY_TABLE_FAST_ALLOC=1`、`VICTORY_TABLE_CBV_FAST=1`）、间接绘制预算放在显卡内存中（`VICTORY_BUDGET_ON_CARD=1`）、由一起转换的程序生成的网格管线（`VICTORY_MESH_LINK=1`）、在锁内转换的波着色器（`VICTORY_WIDE_LOCK=1`）、无锁的干净检查（`VICTORY_CLEAN_LOCKFREE=1`）以及固定大小的反平铺拷贝（`VICTORY_DETILE_FIXED_RUNS=1`）。

2026 年 11 月 29 日，一批开放世界渲染与稳定性修复合入，并在启动器中默认开启：

- **恢复海面、水体条带与船只物理**（`VICTORY_RAW_INDIRECT_BARRIER=1`、`VICTORY_WAVE_PAIRS_VT=1`、`VICTORY_OCEAN_BACK_TILED=1`）：在原始 `ExecuteIndirect` 之前对计算着色器写入的间接参数缓冲区执行状态转换（`UNORDERED_ACCESS -> INDIRECT_ARGUMENT`），恢复了缺失的海面；成对的 Wave64 水体体积效果去除了水平黑色块状条带并保留了碧绿的水体光照；模式 27（`SW_64KB_R_X`）的海洋高度图回拷恢复了正常的船只浮力。
- **修复纯黑阴影、过暗室内、过曝玻璃与室内白点**（`VICTORY_AMBIENT_DAY=0.25`、`VICTORY_AMBIENT_FLOOR=0.05`、`VICTORY_AMBIENT_AIR_LOCAL=1`、`VICTORY_AMBIENT_COLOR_BOUND=1`、`VICTORY_AMBIENT_REFLECT=2`、`VICTORY_AMBIENT_SKY_BOUND=1`、`VICTORY_AMBIENT_CHROMA_SCRUB=1`、`VICTORY_AMBIENT_DEPTH_CHECK=1`、`VICTORY_RAYMISS_LEAVE_OUT=1`）：按曝光校准的日光环境光和间接光下限用完整的阴影细节取代了漆黑的室外剪影和昏暗的室内，消除了过曝发白的玻璃和地面的塑料反光，并将室内白点减少了 83-89%（暗室内为 0）。
- **修复室内与片头光照频闪**（`VICTORY_AMBIENT_ONCE_SUB=1`）：减法单次反弹反馈取代了每两帧在明暗之间交替频闪室内光照的乘法振荡（世界内闪烁从 349 次降至 0 次）。
- **修复 1440p HUD 与菜单缩放**（`VICTORY_HUD_LAYOUT_4K=1`）：低于 4K 输出时，游戏先按 3840x2160 布局 HUD、小地图和暂停地图再缩小，保持 4K 比例而非 1.5 倍过大的界面。
- **第 5AF 批其他保留项**：`VICTORY_LAND_BEFORE_REMAP=1`、`VICTORY_BUDGET_END_NO_WAIT=1`、`VICTORY_SUBPAGES_SKIP=1`、`VICTORY_HEAP_KEEP_BATCH=1`、`VICTORY_HEAP_NET_SPREAD=1`（卡顿从 7 次降至 1 次）、`VICTORY_AMBIENT_TILED=1`、`VICTORY_SCRUB_KEEP_INT=1`、`VICTORY_FIXED_TRIPS_CHAIN=1`（更饱满的室内光照），以及紧凑的玩家 F9 菜单（`VICTORY_MENU_PLAYER=1`）、实时无边框/窗口模式切换（`VICTORY_WINDOW_MODE`）和 F8 修改器（`VICTORY_MOD_MENU=1`）。

放大到 3840x2160 输出的超分辨率缩放不再崩溃：三次开启缩放的启动都没有出现除以零错误（0xc0000094）。DLSS 缩放画面清晰，但与同样渲染 2560x1440 的游戏自身超分辨率相比，不会提升帧率。DLSS 帧生成（`-FrameGen`，或 F9 菜单中的 Frame generation = dlss）每个真实帧约显示两帧；在生成的帧经过肉眼检查之前，它默认保持关闭。第 5 批还放弃了一些会造成问题的开关，其中包括 `PIPELINE_PIECES`（黑屏）、`GUARD_PUBLISH_TRY`（崩溃）和 `SPLIT_RAW`（卡死）。光线追踪（F9 菜单中的 Ray tracing = on，或 `VICTORY_RAY_TRACING=on`）现在的帧率与关闭时大致相同，而之前只有 0.6-1.1 fps：在房屋处连续运行（11 月 29 日），开启时 19.7 fps，关闭时 17.6 fps。它需要大量显存（测试中约占 RTX 5090 32 GB 中的 20 GB），因此默认保持关闭。

### 长时间运行

测量：RTX 5090 + Ryzen 9 9950X3D 上 15 分 00 秒，3840x2160 输出，游戏自身的超分辨率，启动器默认值加覆盖设置，构建 ee99ef6f。

| 平均 | 1% low | 0.1% low | 帧时间中位数 | 第 99 百分位帧时间 |
| --- | --- | --- | --- | --- |
| 20.1 fps | 5.8 fps | 1.9 fps | 46.5 ms | 106.5 ms |

| 超过该时间的帧 | 50 ms | 100 ms | 250 ms |
| --- | --- | --- | --- |
| 每分钟 | 450.66 | 14.53 | 0.73 |
| 整次运行 | 6760 | 218 | 11 |

从启动到世界的第一帧用时 37.1 秒。被拒绝的管线：1。运行期间驱动重置：0。

由 `tools/dev.py report` 根据这次运行的日志计算（从世界的第一帧起共 18068 帧，含加载）。1% low 和 0.1% low 是最慢的 1% 和 0.1% 帧的平均帧率。

这是一次 15 分钟的自动运行，配合上面的 30 分钟开放世界游玩测量稳定性与内存：它从餐馆开始，在没有任何输入的情况下，从第二分钟起一直停在监狱窗前。前 9 分钟里，另一个程序的测试占用了约 11 个 CPU 核心；没有它的第 10 到 15 分钟为 20.6-25.0 fps，第 99 百分位帧时间为 64-81 ms。游戏内存在前 5 分钟增长了 6.9 GB，之后保持平稳（最后 10 分钟只多了 91 MB）。

### 测试机器

| 部件 | 型号 |
|---|---|
| GPU | NVIDIA GeForce RTX 5090，32 GB，驱动 621.24 |
| CPU | AMD Ryzen 9 9950X3D，16 核 / 32 线程 |
| 内存 | 64 GB DDR5-6000 |
| 页面文件 | 64 GB（提交上限 142 GB） |
| 主板 | MSI PRO B650-P WIFI |
| 存储 | NVMe SSD（Samsung 990 EVO Plus） |
| 操作系统 | Windows 11（版本 26200） |
| 游戏 | Xbox Series 版 GTA VI，版本 1.0.2.1（你自己的副本） |

当前所有数据均来自这台机器。本 README 中较早的数据是在 RTX 4070 SUPER（Windows）或 RX 9070 XT（Linux）上测得的，每处都已注明。

## 工作原理

![工作原理：游戏的 x86-64 代码在 CPU 上原生运行；主机系统调用交给 Windows 上的 HLE 内核处理；D3D12.X 命令被重建为宿主机的 Direct3D 12；RDNA 2 着色器被翻译为 DXIL 并缓存](../images/how-it-works.svg)

- **游戏代码**按原样加载和运行。Xbox Series 与 Windows PC 使用相同的 x86-64 指令集，因此无需模拟任何指令。
- **系统调用**：对主机内核和 GDK 库的调用由 El1xr 基于 Windows 的高层模拟（HLE）处理，涵盖内存、线程、文件和系统服务。
- **磁盘读取**：游戏的 DirectStorage 请求由 El1xr 自己的工作线程处理，同时进行中的读取最多 256 MiB。流式加载的纹理被放入共享内存块：一次典型运行中约有 115,000 个纹理，分布在 116 个块中。
- **图形**：主机的 Direct3D 12.X 命令列表、内存和资源在你的 GPU 上被重建为标准的 Direct3D 12。命令列表从独立线程提交，因此游戏的帧线程承担的这部分工作更少。
- **描述符堆**：游戏最多寻址 1,245,184 个描述符槽位（它的纹理和缓冲区视图表）。El1xr 将它们镜像到一个约 1,000,000 个槽位的宿主机堆中，与自己的视图共用，并在加载画面期间创建宿主机副本。如何容纳其余部分仍未解决（见“已知问题”）。
- **着色器**：为主机 RDNA 2 GPU 编译的着色器会被翻译为 DXIL。游戏 26,148 个着色器程序中除 6 个外均可翻译，每个翻译结果都会缓存到磁盘。`dev.py prewarm` 在运行前构建游戏的 25,751 条 GPU 管线，因此游戏过程中不会编译它们。

## 运行

你需要自己的游戏副本、Windows 10 或 11、支持 Shader Model 6.6 和网格着色器的 GPU，以及 Rust。

```powershell
tools\lancer_victory.ps1 -GameDir <游戏文件夹> -Precompile -Warm   # 首次启动
tools\lancer_victory.ps1 -GameDir <游戏文件夹>                     # 之后
```

首次启动会在游戏开始前构建 El1xr 并转换游戏的着色器。包括 64 GB 页面文件在内的所有步骤见[快速开始](../running-gta6.md#quick-start-el1xr-november-2026)（英文）。

完整指南（安装、设置、故障排除）见 [docs/running-gta6.md](../running-gta6.md)。

> [!IMPORTANT]
> 本仓库不包含任何游戏文件、密钥或可执行文件，也不说明如何获取它们。

<details>
<summary>开发者命令</summary>

```powershell
python tools/dev.py build      # release 构建
python tools/dev.py prewarm    # 离线翻译全部着色器（约 45 s）
python tools/dev.py bench --quiet --seconds 200   # 带测量的游戏运行
python tools/dev.py gate       # 全部测试，出现任何警告即失败
```

</details>

## 已知问题

- **镜子**：无论光线追踪开启与否，浴室镜子和车辆后视镜都渲染为黑色：镜子的渲染通道通过一个超出 RTX 5090 每个堆 1,000,000 个视图上限的描述符索引读取纹理（游戏的堆有 1,245,184 个槽位）。修复正在进行中。
- **皮肤可能变黑**：在某些运行中，角色的皮肤（最常见于餐馆）会变成纯黑几秒，然后恢复（[#35](https://github.com/kylepelham/El1xr/issues/35)）。
- **窗户上的暗色方块**：在开场过场动画约 44 秒处，阶梯状的暗色方块覆盖了 Jason 身后的窗户。第 5 批排除了两个疑似原因，排查仍在继续。
- **描述符堆上限**：游戏最多寻址 1,245,184 个描述符槽位，但 RTX 5090 上的宿主机堆只能容纳约 1,000,000 个。在第 5 批的运行中，游戏有 313,000-504,000 个活动视图位于宿主机堆能容纳的范围之外。目前还没有保留下来的容纳方案。
- **手机屏幕没有画面**：在餐馆的餐桌镜头中，碎裂的玻璃能画出来，但下面的屏幕一直是暗的（[#115](https://github.com/kylepelham/El1xr/issues/115)）。
- **查看照片时黑屏**：在监狱牢房中近看照片（按 LT 放大）会显示黑屏（[#337](https://github.com/kylepelham/El1xr/issues/337)）。正在调查。
- **内存占用高**：游戏进程峰值为 33-35 GB。页面文件太小时，游戏会在 Windows 内存提交耗尽时崩溃。测试 PC 使用 64 GB 的页面文件。
- **原生 4K 渲染会耗尽内存**：完整渲染 3840x2160（缩放 1.0），而不是使用游戏自身从 2560x1440 的放大，目前会耗尽游戏的内存。正在处理中（[#317](https://github.com/kylepelham/El1xr/issues/317)）。
- **流式加载缓慢**：进入世界后，所有资源到齐大约需要 72 秒，在此期间会出现物体突然弹出的现象。
- **帧在等待 CPU**：准备和提交一帧需要 15.7-21.2 ms 的 CPU 时间。
- **光线追踪默认关闭**：它现在的帧率与关闭时大致相同，但需要约 20 GB 显存，因此只适合 RTX 5090 这类显存很大的显卡。
- **仅有一台参考机器**：当前数据来自上述 RTX 5090，其他 GPU 尚未用当前版本测量。

## 下一步

目标是在 RTX 5090 上以 3840x2160 输出（由游戏自身的超分辨率从 2560x1440 放大）稳定运行在 30 fps，然后消除卡顿和画面错误。每项新改动在无负载测试运行证明其效果之前都默认关闭。

- **减少每帧的 CPU 时间**：帧受 CPU 限制，因此接下来的几批会继续把提交工作和纹理检查工作移出帧线程。
- **窗户方块问题**、**变黑的皮肤**（[#35](https://github.com/kylepelham/El1xr/issues/35)）以及**查看照片时的黑屏**（[#337](https://github.com/kylepelham/El1xr/issues/337)）。
- **描述符堆**：把游戏的 1,245,184 个槽位放进宿主机堆。
- **在 RT 核心上进行硬件光线追踪**，这将降低光线追踪所需的显存，让更小的显卡也能使用。
- **默认开启 DLSS 帧生成**：在人工目视检查其生成的帧之后。

## 项目数据

| 数字 | 内容 |
|---|---|
| 4700+ 项测试通过 | Rust crate（`cargo test`）和 Python 工具（`pytest`），由 `dev.py gate` 运行（4,712 项通过，0 项警告） |
| 26,148 个着色器程序 | 从 RDNA 2 翻译为 DXIL，缓存在磁盘上；有 6 个尚无法翻译 |
| 25,751 条 GPU 管线 | 由 `dev.py prewarm` 在游戏开始前构建 |
| 0 个被拒绝的管线 | 在 RTX 5090 上，使用启动器默认配置的预热运行中 |

## 参与贡献

欢迎提交 issue 和 pull request。提交 pull request 前请先运行 `python tools/dev.py gate`。规则见 [CONTRIBUTING.md](../../CONTRIBUTING.md)。问题和测试报告请在 Discord 上发给 Bone/Nevaa：**bonemeld**。

## 致谢

- **El1xr**：Bone/Nevaa。
- **VIctory**：Marvisak 及其贡献者（[VIctory](https://github.com/Marvisak/VIctory)，GPL-3.0 或更高版本），以及组装它所用的各个分支的作者，其中包括 Traffic & zm0kie 的 Neptune (VIctory Edit.)。
- **AnyXboxX**：Looper_Salty 及其贡献者，El1xr 即从该项目分支而来。
- **我们学习并移植过代码的 VIctory 分支**，其中包括 fxceless/victory-fork、Peppacodes、Belobug、stellarr-studio/kelvaroq、uiliannn/VItoriaBr、DoubleGhosty/cool_fox、avatarmanz、3cvil/M1LK、trustno1-coder、TaynanGT/Vice-Tay、Linox-IDK/LNX-victory、readmet3xt-lab/foxhound、RipcuBAN/victory-fork 和 Kemerd/VIctory-NVIDIA-RT。
- 每个组件和作者都按每次改动在 [THIRD_PARTY.md](../../THIRD_PARTY.md) 中注明。项目早期的历史见 [docs/history.md](../history.md)。

## 许可证

El1xr 以 [GNU GPL 3.0 或更高版本](../../LICENSE) 发布。第三方部分保留各自的许可证：libHttpClient 的 `Task` 模块（MIT，`runtime/third_party/libhttpclient-task`），以及根据 LLVM 公开编码测试生成的 RDNA 2 表（Apache 2.0 with LLVM exception，`PrototypeScarlett/emu/rdna2_ops.py` 和 `rdna2_shapes.py`）。
