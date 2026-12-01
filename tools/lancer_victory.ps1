<#
.SYNOPSIS
  El1xr launcher (Bone/Nevaa): builds (cargo skips the work when current) and launches VIctory (third_party/victory,
  Neptune base) on the user's own game folder.

.PARAMETER GameDir
  Folder of the game package (kept outside this repository). It must contain game_scarlett_master.exe.

.PARAMETER Warm
  Optional. Before the game, runs 'victory.exe warm' on the .rpf archives of the game folder only (never the folder
  itself: a game folder can hold other trees, which warm would walk too). It translates their shaders into the cache
  and makes their compute pipelines, with the same environment variables as the game (the cache key depends on them).
  About 7 minutes the first time; later launches reuse the cache.

.PARAMETER Precompile
  Optional. Before the game, runs 'victory.exe warm' on shaders.rpf, the game executable and its two DLLs
  (XboxBvhBuilder.dll, amd_fidelityfx_upscaler_xbox.dll), with the same environment variables as the game.
  Combine with -Warm to cover every archive as well.

.PARAMETER PrecompileRayTracing
  Optional. With -Precompile, also warms the other ray tracing variant (VICTORY_RAY_TRACING on if this launch has it
  off, else off): its switches are in the shader cache key, so turning Ray tracing on or off in the menu then does
  not translate the title's shaders again at the next launch.

.PARAMETER NoGame
  Optional. Stops after -Warm / -Precompile without starting the title (an offline prewarm: `dev.py prewarm`).

.PARAMETER WarmJobs
  Optional. Worker threads for -Warm / -Precompile (default: every logical core).

.PARAMETER WarmNoPipelines
  Optional. -Warm / -Precompile only translate shaders: no compute pipelines, no device on the card when
  VICTORY_HOST_WAVE and VICTORY_VIEW_LIMIT give the host's facts (as `dev.py prewarm` does).

.PARAMETER WarmRecipes
  Optional. After -Warm / -Precompile, makes the host pipeline of every recipe earlier runs wrote down
  (VICTORY_PIPELINE_RECIPES=1) into the pipeline library (`victory warm --recipes`). Makes a device on the card:
  only under the gpu lock (`dev.py prewarm --pipelines`).

.PARAMETER AutoA
  Optional. Taps A through the start screens for 150 s (VICTORY_AUTO_A=150), as Neptune's play.ps1 does by default.

.PARAMETER FrametimeDump
  Optional. Writes frametime.csv into the cache folder, one row a second (VICTORY_FRAMETIME_DUMP=1).

.PARAMETER Diag
  Optional. Builds and runs the diag profile with the diagnostics feature instead of the release build the frame rates
  were measured with. -Dred implies it.

.PARAMETER CargoProfile
  Optional. The release-family cargo profile to build and run (default release; release-lto: fat LTO and one codegen
  unit, in target\release-lto). -Diag wins over it.

.PARAMETER SkipBuild
  Optional. Skips `cargo build` and runs the already-built victory.exe directly (fails clearly if missing).
  Required under `dev.py --quiet` where other worktrees' cargo processes are suspended.

.PARAMETER SkipPipelines
  Optional. Passed unchanged to VICTORY_SKIP_PIPELINES when given.

.PARAMETER NoTunedSettings
  Optional. Does not set Neptune's switch set below (only VICTORY_GAME_DIR, VICTORY_DISCORD and
  VICTORY_OCEAN_READBACK are set).

.PARAMETER Dred
  Optional. Turns on device-removed data (VICTORY_D3D12_DRED) to diagnose a device loss; needs the diagnostics build,
  so it implies -Diag. Off by default: it notes every command list operation and slows each frame.

.PARAMETER XgDll
  Optional. Path to your own copy of xg_xs.dll, the offline PC build of the GDK's texture layout library (never in this
  repository). VIctory then lays out the title's textures with it (VICTORY_XG_DLL).

.PARAMETER XgMode
  Optional, with -XgDll. 'real' (default) serves the title from xg_xs.dll; 'compare' keeps VIctory's layouts and logs
  every difference with the library (VICTORY_XG_MODE).

.PARAMETER BatchCardRehash
  Optional. Sets VICTORY_CARD_REHASH_RUNS=1 even with -NoTunedSettings (Neptune's switch set already sets it).

.PARAMETER Override
  Optional. A hashtable of VICTORY_* variables set after the tuned set (and after -NoTunedSettings), for A/B runs:
  -Override @{ VICTORY_RELAY = '0'; VICTORY_PIPELINE_WAIT_MS = '12000' }. Applied last, so it wins over the set.

.PARAMETER Quality
  Optional. Applies the picture-first set on top of the tuned set (after -NoTunedSettings too, before -Override):
  windows and buffers are read fresh each frame instead of kept as card copies, with more VRAM headroom. It costs
  about half the frame rate: measured about 7 to 9 fps against 14 to 17 for the default set, with 51 to 93 texture
  refusals against 296 (run auto-ram-2326). Picture first, frame rate second.

.PARAMETER Mute
  Optional. Starts the title with its Windows audio session muted (VICTORY_MUTE=1) without touching XAudio2 or game
  timing. Set before -Override so -Override @{ VICTORY_MUTE = '0' } still wins.

.PARAMETER SkipIntro
  Optional. Skips the title's startup intro movie straight to the initial interactive screen (VICTORY_SKIP_INTRO=1,
  equivalent to prepending -skipToIIS to the title arguments) without affecting story cutscenes. Set before -Override
  so -Override @{ VICTORY_SKIP_INTRO = '0' } still wins.

.PARAMETER WindowMode
  Optional. windowed or borderless (VICTORY_WINDOW_MODE): borderless covers the whole monitor the game window is on,
  with no frame. Without it the choice saved from the in-game menu's Display tab (Window mode) applies, else windowed.
  Set after the settings file and before -Override, so -Override @{ VICTORY_WINDOW_MODE = 'windowed' } still wins.

.PARAMETER DataDir
  Optional. Isolated data directory for saves and persistent local storage (VICTORY_DATA_DIR). Set before -Override so
  -Override @{ VICTORY_DATA_DIR = '...' } still wins.

.PARAMETER FreezeGuard
  Optional. Turns on the freeze guard (freezeguard #514): VICTORY_FREEZE_GUARD=1, VICTORY_FREEZE_GUARD_KEY=ctrl+alt+end
  and VICTORY_FREEZE_GUARD_RESUME=1, each also settable on its own (settings file, -Override). A watcher
  (`victory guard`) runs beside the game: when no frame and no shader or pipeline work came for 30 s
  (VICTORY_FREEZE_GUARD_S) it saves a minidump, the log's last lines and the memory figures in
  %LOCALAPPDATA%\victory\freezeguard\freeze-<time> (VICTORY_FREEZE_GUARD_DIR), then asks: start the game
  again, end it, or wait (VICTORY_FREEZE_GUARD_RESTART_S=<s>: starts again by itself). Ctrl+Alt+End ends a
  frozen game at once. After a restart it offers to go back where the player was. The game's log is also
  written to game.log in that folder.

.PARAMETER VictoryExe
  Optional. Runs this victory.exe (a release package, or a build made elsewhere) instead of building the copy of this
  repository: no cargo, and no third_party/victory needed beside the script (the El1xr launcher app passes it).

.PARAMETER PrintEnv
  Optional. Prints every VICTORY_* variable the game would get, one NAME=value line each, sorted by name, then stops:
  no build, no warm, no game. The El1xr launcher app and its tests read the launcher's choices this way.

.PARAMETER KillOld
  Optional. Ends a victory.exe still running (a game left over from a crash holds its memory) instead of stopping.

.PARAMETER IgnoreMemory
  Optional. Starts the game even with less free memory (RAM + page file) than it needs (about 30 GB).

.PARAMETER TitleArgs
  Optional. Arguments forwarded to the title executable after `--` (e.g. -TitleArgs @('-skipToIIS')).

.NOTES
  The switch set is Neptune (VIctory Edit.) 2026-11-25c's play.ps1 for the Series X path (no PC FidelityFX DLL, no
  VICTORY_AUTO_A unless -AutoA), with the measured changes of 2026-11-25 on top (heap pass on dirty slots, copy
  coalescing, 1536 MB windows, texture room 93 %, idle times 8 s / 2 s / 1 s, 512 MB list pool). Measured by the
  maintainer on 2026-11-25 (RTX 4070 SUPER, i7-13700KF, Series X 4K, release build, after warm): median about 13.8 fps
  in the world (15.6 to 17.0 over the last minute), 72.5 ms a frame. VICTORY_CARD_WINDOWS_MB was sized for a 16 GB card:
  4096 spilled VRAM into system RAM on a 12 GB card; on a smaller card, lower VICTORY_CARD_BUFFERS_MB first.
  Discord Rich Presence stays off (VICTORY_DISCORD=0).
  The ocean's height maps are copied back for the title's CPU (VICTORY_OCEAN_READBACK=1), or boats sit on the sea bed.

.PARAMETER FrameGen
  Optional. NVIDIA DLSS frame generation through Streamline (VICTORY_FRAME_GEN=dlss): about 44 presented fps from
  22 real in batch 5. The menu's Frame generation = dlss does the same at the next launch. Either way the launcher
  adds what it needs when unset: VICTORY_CAMERA_CAPTURE=1, VICTORY_DLSSG_EVERY_FRAME=1 and VICTORY_STREAMLINE_DIR.

.PARAMETER FrameGenMult
  Optional. Frame generation multiplier, 2 to 6 or auto (VICTORY_FRAME_GEN_MULT); implies -FrameGen. Never above what
  the card can do: an RTX 40 shows 2x whatever is asked, an RTX 50 up to 6x; auto is Dynamic Multi Frame Generation to
  the display refresh where the card and driver have it. Live: the menu's Frame generation multiplier changes it in game.
  Set before -Override, so -Override @{ VICTORY_FRAME_GEN_MULT = '2' } still wins.

.PARAMETER Fps60
  Optional. The card-time preset for 60 fps (job upscale60): the title's 3D scene drawn at half the output's width and
  height and NVIDIA DLSS restoring the picture (VICTORY_UPSCALE=dlss, VICTORY_UPSCALE_QUALITY=performance: 1920x1080
  at 4K output instead of the title's 2560x1440), DLSS model K (VICTORY_DLSS_PRESET=k) and NIS sharpening after DLSS
  (VICTORY_SHARPEN=0.3), and the title's own 30 fps cap lifted to 60 with game time kept at real speed
  (VICTORY_SIM_TARGET_FPS=60, physdetach; without it nothing passes 30). The CPU side still limits the frame rate.
  Set after the settings file and before -Override, so -Override @{ VICTORY_UPSCALE_QUALITY = 'ultra_performance' }
  goes lower and still wins.

.PARAMETER StreamlineDir
  Optional. Folder with the Streamline DLLs (sl.interposer.dll); default: a vendor\streamline\bin\x64 folder next to
  this copy of El1xr or one of its parent folders.

.EXAMPLE
  .\tools\lancer_victory.ps1 -GameDir D:\Games\MyPackage -Warm

.EXAMPLE
  .\tools\lancer_victory.ps1 -GameDir D:\Games\MyPackage -XgDll D:\MyGdk\xg_xs.dll
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$GameDir,
    [switch]$Warm,
    [switch]$Precompile,
    [switch]$PrecompileRayTracing,
    [switch]$NoGame,
    [int]$WarmJobs = 0,
    [switch]$WarmNoPipelines,
    [switch]$WarmRecipes,
    [switch]$AutoA,
    [switch]$FrametimeDump,
    [switch]$Diag,
    [ValidateSet('release', 'release-lto', 'release-dev')][string]$CargoProfile = 'release',
    [switch]$SkipBuild,
    [string]$SkipPipelines,
    [switch]$NoTunedSettings,
    [switch]$Dred,
    [string]$XgDll,
    [ValidateSet('real', 'compare')][string]$XgMode = 'real',
    [switch]$BatchCardRehash,
    [switch]$Quality,
    [switch]$Mute,
    [switch]$Fps60,
    [switch]$SkipIntro,
    [ValidateSet('windowed', 'borderless')][string]$WindowMode,
    [switch]$FrameGen,
    [ValidateSet('2', '3', '4', '5', '6', 'auto')][string]$FrameGenMult,
    [string]$StreamlineDir,
    [string]$DataDir,
    [switch]$FreezeGuard,
    [string]$VictoryExe,
    [switch]$PrintEnv,
    [switch]$KillOld,
    [switch]$IgnoreMemory,
    [string[]]$TitleArgs = @(),
    [hashtable]$Override = @{}
)

$ErrorActionPreference = 'Stop'

$repo = Split-Path -Parent $PSScriptRoot
$victory = Join-Path $repo 'third_party\victory'
$manifest = Join-Path $victory 'Cargo.toml'

if (-not $VictoryExe -and -not (Test-Path -LiteralPath $manifest)) {
    throw "third_party/victory/Cargo.toml is missing: this copy of El1xr is incomplete."
}

$gameExe = Join-Path $GameDir 'game_scarlett_master.exe'
if (-not (Test-Path -LiteralPath $gameExe)) {
    throw "game_scarlett_master.exe not found in '$GameDir'."
}

# (lowmem #463) Pre-start guard. A game left over from a crash keeps its memory (Joe, 2026-11-30: 33 GB held by
# something else at start, commit spent 77 s in) and locks victory.exe for the build. EL1XR_TEST_* stand in for the PC
# in tests: EL1XR_TEST_RUNNING ('none' or pids, comma separated), EL1XR_TEST_FREE_COMMIT_MB, EL1XR_TEST_TOP
# ('name=MB;...'). EL1XR_GUARD = 'off' skips it (dev.py and gpud, which run one game at a time themselves).
$exitOldGame = 20
$exitLowMemory = 21
$guardOn = $env:EL1XR_GUARD -ne 'off'
function Get-OldGames {
    if ($null -ne $env:EL1XR_TEST_RUNNING) {
        if ($env:EL1XR_TEST_RUNNING -eq 'none') { return @() }
        return @($env:EL1XR_TEST_RUNNING -split ',' | ForEach-Object { [pscustomobject]@{ Id = [int]$_; PrivateMemorySize64 = 0 } })
    }
    return @(Get-Process -Name 'victory' -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $PID })
}
if ($guardOn -and -not $PrintEnv) {
    $oldGames = @(Get-OldGames)
    if ($oldGames.Count -gt 0) {
        $held = [math]::Round((($oldGames | Measure-Object -Property PrivateMemorySize64 -Sum).Sum) / 1GB, 1)
        $pids = ($oldGames | ForEach-Object { $_.Id }) -join ', '
        if (-not $KillOld) {
            Write-Host "victory.exe is still running (pid $pids, $held GB): a game left over from an earlier run holds its memory."
            Write-Host "Close it in Task Manager, or start again with -KillOld to end it."
            exit $exitOldGame
        }
        if ($null -eq $env:EL1XR_TEST_RUNNING) {
            $oldGames | Stop-Process -Force -ErrorAction SilentlyContinue
            $oldGames | Wait-Process -Timeout 30 -ErrorAction SilentlyContinue
        }
        Write-Host "Ended the victory.exe left running (pid $pids, $held GB)."
    }
}

# VIctory is its own Cargo workspace: its target folder is third_party\victory\target
# unless CARGO_TARGET_DIR is set.
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $victory 'target' }
$useDiag = $Diag -or $Dred
if ($useDiag) {
    $profileArgs = @('--profile', 'diag', '-p', 'victory', '--features', 'diagnostics')
    $exe = Join-Path $target 'diag\victory.exe'
} elseif ($CargoProfile -ne 'release') {
    $profileArgs = @('--profile', $CargoProfile, '-p', 'victory')
    $exe = Join-Path $target "$CargoProfile\victory.exe"
} else {
    # (quickresume #533) victory_engine.dll beside victory.exe, for VICTORY_QUICKRESUME_ENGINE=1.
    $profileArgs = @('--release', '-p', 'victory', '-p', 'victory-engine')
    $exe = Join-Path $target 'release\victory.exe'
}
if ($VictoryExe) {
    if (-not (Test-Path -LiteralPath $VictoryExe -PathType Leaf)) {
        throw "-VictoryExe '$VictoryExe' does not exist."
    }
    $exe = $VictoryExe
}

# Always ask cargo unless -SkipBuild is passed: cargo does nothing when victory.exe is current, and rebuilds it after
# a pull that changes third_party/victory (an old victory.exe would ignore the settings the new tree reads).
# The version: the VERSION file of a release package (tools/package_release.py), else git describe of this checkout.
$versionFile = Join-Path $repo 'VERSION'
$el1xrVersion = if (Test-Path -LiteralPath $versionFile -PathType Leaf) { (Get-Content -LiteralPath $versionFile -TotalCount 1).Trim() } else { '' }
if (-not $el1xrVersion -and (Get-Command git -ErrorAction SilentlyContinue)) {
    $prevErrorAction = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $el1xrVersion = (& git -C $repo describe --tags --match 'v[0-9]*' --always --dirty 2>$null | Select-Object -First 1)
    } catch {
        $el1xrVersion = ''
    } finally {
        $ErrorActionPreference = $prevErrorAction
    }
}
if (-not $el1xrVersion) { $el1xrVersion = 'dev' }
Write-Host "El1xr $el1xrVersion by Bone/Nevaa, running on VIctory (Marvisak and contributors)."
# Windows resets the GPU after 2 s without a response (TDR); some of the title's GPU work (shader warm-up, the BVH
# builder, long compute chains) can run longer on the first frames, which ends the run with DXGI_ERROR_DEVICE_HUNG
# (0x887A0006). 10 s is what the maintainers run with.
$tdrKey = 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers'
$tdr = (Get-ItemProperty -LiteralPath $tdrKey -Name TdrDelay -ErrorAction SilentlyContinue).TdrDelay
if ($null -eq $tdr -or $tdr -lt 10) {
    Write-Warning ("GPU timeout (TdrDelay) is $(if ($null -eq $tdr) { 'the Windows default of 2 s' } else { "$tdr s" }): " +
        'a long GPU stall can end the game with DXGI_ERROR_DEVICE_HUNG (0x887A0006). To raise it to 10 s, run in an ' +
        'administrator PowerShell, then reboot: ' +
        "Set-ItemProperty '$tdrKey' TdrDelay 10 -Type DWord; Set-ItemProperty '$tdrKey' TdrDdiDelay 10 -Type DWord")
}
if ($VictoryExe -or $PrintEnv) {
    # A given victory.exe is run as it is; -PrintEnv runs nothing.
} elseif ($SkipBuild) {
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "-SkipBuild requested but '$exe' does not exist (build it first with dev.py build or cargo build)."
    }
    Write-Host "Skipping cargo build; using existing $exe"
} else {
    Write-Host "Building VIctory ($(if ($useDiag) { 'diag profile, diagnostics feature' } else { $CargoProfile }))..."
    # Windows PowerShell 5.1 wraps redirected native stderr (`2>`) in NativeCommandError, which
    # $ErrorActionPreference = 'Stop' turns into a terminating error on benign warnings; rely on $LASTEXITCODE.
    $prevErrorAction = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & cargo build @profileArgs --manifest-path $manifest
    } finally {
        $ErrorActionPreference = $prevErrorAction
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit code $LASTEXITCODE)." }
}

# Every variable from here on goes into this PowerShell's own environment for victory.exe: a second run in the same
# console would inherit them (-Dred would leave DRED on). They are put back as they were when the script ends.
$envBefore = @{}
Get-ChildItem Env: | ForEach-Object { $envBefore[$_.Name] = $_.Value }
try {

# No victory.toml is needed: VIctory reads the game folder from VICTORY_GAME_DIR.
$env:VICTORY_GAME_DIR = $GameDir
# Neptune's Discord Rich Presence stays off (our copy also needs VICTORY_DISCORD=1 to turn it on).
$env:VICTORY_DISCORD = '0'
# The title's CPU reads the ocean height maps its wave passes write on the GPU: boats float on them. Off by default in
# our copy (texback.rs); without it they read memory nothing wrote and boats sit on the sea bed. Linear layouts only
# (VICTORY_TEXTURE_BACK_MODES left unset): the height maps are linear, XOR modes turned the water to foam.
$env:VICTORY_OCEAN_READBACK = '1'
# The six one-wave scene kernels' wave-wide form (emit/mod.rs is_scene_kernel) was the code default from
# 05769baa until the second audit (#5) made it opt-in; every run, tuned or not, keeps it as it was.
$env:VICTORY_SCENE_KERNEL_WIDE = '1'
if (-not $NoTunedSettings) {
    # Neptune (VIctory Edit.) 2026-11-25c, play.ps1, Series X path. Its VICTORY_WAVE_OWN_LDS_GROUPS is left out: no code
    # of this tree reads it (Neptune's shader translator, from soldsawn/victory-nvidia-8gb, dropped that wave rule).
    $tuned = [ordered]@{
        VICTORY_CARD_WINDOWS_MB          = '1536'      # draw data on the card; 4096 spilled VRAM on a 12 GB card
        VICTORY_BAKE_TEXTURES_MS         = '500'       # cap decoration/character bake upload to avoid 2s+ mid-gameplay freezes
        VICTORY_EARLY_TEXTURES_MS        = '16'        # tight frame-pacing budget for early placed textures (background prepare handles detile)
        VICTORY_WIDE_MERGE               = '1'         # shader results merged back on several threads
        VICTORY_RELAY_WIDE_MERGE         = '1'         # relay landings merged back on several threads
        VICTORY_RELAY_OWN_QUEUE          = '1'         # copy-back fetches on a GPU queue of their own
        VICTORY_UNDER_WRITES_WORDS       = '1'         # small changes under shader writes do not force a wait
        VICTORY_UNDER_WRITES_RUNS        = '100000'
        VICTORY_UNDER_WRITES_MASKS       = '1'
        VICTORY_RELAY                    = '2'
        VICTORY_WIDE_REFRESH             = '1'
        VICTORY_ASK_ONCE                 = '1'
        VICTORY_TEXTURE_NO_WAIT          = '1'         # do not stall xmem streaming threads waiting on texture remaps
        VICTORY_CARD_REHASH_RUNS         = '1'
        VICTORY_JOIN_COPIES              = '1'
        VICTORY_D3D12_BACKGROUND         = '0'
        VICTORY_LATE_WAIT_LISTS          = '1024'
        VICTORY_WINDOW_TAILS             = '1'
        VICTORY_TEXTURE_STAGE_MB         = '512'
        VICTORY_CARD_BUFFERS_MIN_KB      = '64'
        VICTORY_ASK_QUIET                = '8'         # quiet blocks checked once a frame; recently written blocks every submission
        VICTORY_WATCH_4K                 = '1'         # refresh only written 4 KiB sub-pages instead of whole 64 KiB pages
        VICTORY_COPY_CHANGED             = '1'         # only bytes that differ go up to the card
        VICTORY_QUIET_BACK               = '1'         # copied-back shader results are not read again
        VICTORY_LIST_POOL_MOST           = '2048'      # command lists kept, not made anew each frame
        VICTORY_LIST_POOL_MB             = '512'
        VICTORY_WIDE_THREADS             = '16'
        VICTORY_UNDER_WRITES_MASKS_LEAST = '1'         # small changes go up in one pass per buffer
        VICTORY_INDIRECT_RAW             = '2'         # indirect draws use the game's own arguments
        VICTORY_TEXTURE_HASH_EVERY       = '8'         # guarded textures no write was seen to are read and hashed every 8 frames (the code default)
        VICTORY_LEVELS_ON_DEMAND         = '1'         # card memory only for the mip levels the game holds
        VICTORY_VIEWS_REMADE_QUIET       = '0'         # apply mip/LOD view promotions immediately instead of deferring while submissions are in flight
        VICTORY_BVH_NO_HIT               = '1'         # ray tests return clean miss when BVH builder is off: fixes oily skin, lit corners, and GPU cost
        VICTORY_HDR_STANDIN              = '10'        # R16G16B16A16_FLOAT stand-in for R9G9B9E5 (matches victory-fork)
        VICTORY_WAVE_PAIRS               = '0'         # avoid 16x16 blocky tile artifacts from unsynced paired-lane LDS on Volta+
        VICTORY_WAVE_LDS_LOOSE           = '0'         # avoid loose intra-region LDS ordering in wave64 compute shaders
        VICTORY_WINDOW_KB                = '1024'
        VICTORY_CARD_BUFFERS_MB          = '1536'
        VICTORY_CARD_WINDOW_UPLOAD       = '1'
        VICTORY_DROP_DXIL                = '1'
        VICTORY_VRAM_IDLE_MS             = '8000,2000,1000'    # an unused texture is kept 8 s while the card has room
        VICTORY_TEXTURE_ROOM_PERCENT     = '93'        # textures use up to 93 % of the card's room
        VICTORY_HEAP_PASS_DIRTY          = '1'         # the heap pass looks only at slots marked since its last pass
        VICTORY_COPY_COALESCE            = '1024'      # changed runs up to 1024 bytes apart go up as one range
        VICTORY_REAPER                   = '1'         # drop released host D3D12 objects on a background reaper thread
        VICTORY_ASYNC_SUBMIT             = '1'         # submissions prepared on a thread of ours; the title's call returns at once
        VICTORY_GUARD_HOT                = '0'         # keep page guards active on hot view memory blocks
        VICTORY_AMBIENT                  = '0.8'       # ambient diffuse light level (RTX visual fix)
        VICTORY_AMBIENT_AIR              = '1.5'       # ambient air/sky multiplier (RTX visual fix)
        VICTORY_AMBIENT_MOST             = '1.2'       # ambient lighting cap (RTX visual fix)
        VICTORY_NAN_SCRUB                = '1'         # scrub NaN shader outputs (RTX visual fix)
        VICTORY_SHOW_AFTER               = '1'         # present after pending work (RTX visual fix)
        VICTORY_THREAD_TICKET            = '0'         # avoid WAVE_PAIRS=0 + ticket GPU hang on tiled lighting
        VICTORY_HEAP_SCAN_EVERY          = '16'        # scan kept heap slots every 16 passes (+7% FPS, 4x fewer stutters)
        VICTORY_CLAMP_AFTER_WRITER       = '1'         # sanitize indirect args once after writer instead of per-draw barriers
        VICTORY_WAVE32_NVIDIA            = '1'         # NVIDIA native Wave32 lowering (ACCC, active loop, restored lanes)
        VICTORY_REUSE_ROOT_CBV           = '1'         # deduplicate repeated unaligned root CBV staging per list
        VICTORY_TEXTURE_PREPARE_THREADS  = '4'         # prepare & detile streamed textures off the recording thread
        VICTORY_WATCH_RESERVATION        = '1'         # batch GetWriteWatch queries by memory reservation
        VICTORY_PORT_CBV                 = '1'         # bind 16-byte-aligned table CBVs in-place as raw SRVs (skips ~22k scratch copies/frame)
        VICTORY_DIRTY_4K                 = '1'         # narrow write-watched copy spans to dirty 4 KiB subpages (-45% copy bytes)
        VICTORY_PORT_GUARD               = '1'         # concurrent guard lock (GUARDS.read + per-block claims)
        VICTORY_STAGING_UNLOCKED         = '1'         # batch 1: staging buffers built outside the global lock
        VICTORY_PREPARE_TAKE_BY_TABLE    = '1'         # batch 1: a table's take frees the prepare entry at once
        VICTORY_SHADOW_ALLOC_OUTSIDE     = '1'         # batch 1: buffer copies made outside the table lock (Vice-Tay #199)
        VICTORY_LOOSE_ALLOC_OUTSIDE      = '1'         # batch 1: loose copies made outside the table lock (Vice-Tay #238)
        VICTORY_SHADOW_READ_LOCKS        = '1'         # batch 1: read-only table walks take read locks (Vice-Tay #238)
        VICTORY_TABLED_ALL               = '1'         # batch 1: every slot of a bound table marked (fxceless #1414)
        VICTORY_LIST_VIEWS               = '1'         # batch 1: a fresh table's views made once per list (cool_fox)
        VICTORY_BAKE_PARALLEL            = '8'         # batch 1: bake textures created on 8 threads
        VICTORY_BAKE_STAGE_AHEAD         = '1'         # batch 1: bake textures fully prepared ahead
        VICTORY_TRANSLATE_AHEAD          = '4'         # batch 1: shaders translated when the title creates the pipeline
        VICTORY_LIBRARY_NAME_LOCK        = '1'         # batch 1: pipeline library loads lock per name (fxceless #1442)
        VICTORY_LIBRARY_PREFETCH         = '1'         # batch 1: pipeline library read ahead (avatarmanz #443)
        VICTORY_MAP_LEAN                 = '1'         # batch 1: map straight into freed space
        VICTORY_STREAM_PRIORITY          = '1'         # batch 1: title streaming thread above normal (cool_fox)
        VICTORY_REMAP_KEEP               = '1'         # batch 1: a failed remap keeps the old pages (fxceless #1460)
        VICTORY_BUFFER_AHEAD             = '1'         # batch 1: heap-buffers pass makes its host copies ahead
        VICTORY_PRELUDE_RECHECK          = '1'         # batch 1: no stale prelude upload over a baked texture (trustno1 #33)
        VICTORY_SAMPLER_ORDER            = '1'         # batch 1: static samplers in a fixed order (fxceless #1461)
        VICTORY_ALIAS_AFTER_UPLOAD       = '1'         # batch 1: GPU-written texture copy kept after a CPU upload (Vice-Tay #141)
        VICTORY_PREFILL_RETRY            = '1'         # batch 1: cached mips kept when upload room runs out (Vice-Tay)
        VICTORY_CARD_SIDE                = '1'         # batch 3: card-side copies
        VICTORY_SECTION_MB               = '2'         # batch 3: 2 MB sections
        VICTORY_HELPER_PRIORITY          = '1'         # batch 3: helper threads above normal
        VICTORY_DSTORAGE_PRIORITY        = '-1'        # batch 3: DirectStorage thread below normal
        VICTORY_JOINED_APART             = '1'         # batch 3: joined copies kept apart
        VICTORY_SCENE_INPUT              = '1'         # batch 3: scene input
        VICTORY_ALIAS_PINS               = '1'         # batch 3: alias pins
        VICTORY_STAGING_BLOCKS           = '1'         # batch 3: staging from pooled blocks (boot 32 s vs 60 s)
        VICTORY_CARD_BUFFER_BLOCKS       = '1'         # batch 3: card buffers from pooled blocks
        VICTORY_SHARED_BUFFER_BLOCKS     = '1'         # batch 3: shared buffers from pooled blocks
        VICTORY_UPLOAD_BLOCKS            = '1'         # batch 3: uploads from pooled blocks
        VICTORY_GUARD_4K                 = '1'         # batch 3: 4 KiB guards, no crash, neutral
        VICTORY_BAKE_INPUTS              = '1'         # batch 4: face/skin bakes get their own textures first (0 black faces in 24 diner snaps vs 0-3 per run)
        VICTORY_LOAD_FPS                 = '60'        # batch 4: loading screen up to 60 fps until the world (boot -5 s)
        VICTORY_LOAD_END                 = 'world'     # batch 4: loading rate ends at the first world frame
        VICTORY_LOAD_UNPACED             = '1'         # batch 4: loading screen not paced by our clock
        VICTORY_RAW_CHECK                = '2'         # batch 5: raw indirect records checked (8-9 s world-entry stall gone)
        VICTORY_WIDE_WAKE_ONE            = '1'         # batch 5: spread work wakes one kept thread per job (+1.4 fps with WAIT_SPIN)
        VICTORY_WAIT_SPIN                = '50'        # batch 5: spin 50 us for the last helper before sleeping
        VICTORY_AMBIENT_ONCE             = '1'         # batch 5: ambient stand-in counts one bounce (steady p99 -11 ms)
        VICTORY_SKIP_WC_BACK             = '1'         # batch 5: large shader writes to write-combining memory stay on the card (24.6 fps vs 21.5, prep -7 ms)
        VICTORY_HOLD_LAST_FRAME          = '1'         # batch 4: an all-black present shows the last good frame (40 of 71 hidden)
        VICTORY_SEND_THREAD              = '1'         # batch 5J: lists sent and fences signalled on a thread of their own (exec_submit 1.56 -> 0.11 ms)
        VICTORY_CARD_RECORD_SEND         = '1'         # batch 5J: card sync/compare lists recorded on the send thread (card_before 2.13 -> 0.57, prep -0.98, +0.8 fps)
        VICTORY_COPIED_SHARED            = '1'         # batch 5J: page-stamp reads share the host copy's lock (batch_flush -0.6, prep -0.55)
        VICTORY_TEXTURE_HASH_BEHIND      = '1'         # batch 5K: guarded-texture looks for missed writes on threads of their own (run_other 7.83 -> 6.30, prep -1.78)
        VICTORY_RESULT_RING              = '1'         # batch 5K: compare result slices handed back as read (prep -0.47, +0.85 fps)
        VICTORY_FLUSH_BESIDE             = '1'         # batch 5J/K: final flush refreshes beside the preludes (batch_flush 7.88 -> 6.23, prep -0.85)
        VICTORY_RESET_ASIDE              = '1'         # batch 5M: landed lists and their preludes reset on victory-land-aside (prep -1.0, run_other -0.57)
        VICTORY_CARD_BLOCK_REUSE         = '1'         # batch 5O: card pieces zeroed and reused (blocks 4480 -> 2944 MB, fps 23.6 -> 26.0)
        VICTORY_HEAP_WARM                = '1'         # batch 5N/O: view heaps' host copies made on the loading screen (world-entry frame 1048 -> 614 ms)
        VICTORY_TABLE_NULL_ONCE          = '1'         # batch 5R2: the diner background dark one frame every ~2 s gone (0 vs 12-19 per run, no cost)
        VICTORY_TEXTURE_HEAPS            = '1'         # batch 5T/U: streamed texture host copies in shared blocks (loading bundle: world frame 26.7 -> 24.6 s, boot 29.2 -> 26.2 s)
        VICTORY_TEXTURE_BLOCK_THREAD     = '1'         # batch 5T/U: texture blocks made and freed on their own thread (loading bundle)
        VICTORY_DSTORAGE_STAGING_MB      = '256'       # batch 5T/U: 256 MiB of DirectStorage source in flight, not 32 (loading bundle)
        VICTORY_DSTORAGE_POLL_WAIT       = '1'         # batch 5T/U: the title's disk-read poll returns as reads finish (loading bundle)
        VICTORY_BAKE_STAGE_ALL           = '1'         # batch 5T/U: bake passes staged together while loading (loading bundle)
        VICTORY_WIDE_LOCK                = '1'         # batch 5W/X: lock around wave-wide/paired shader translation overrides (fixes race caching wrong form)
        VICTORY_BUDGET_ON_CARD           = '1'         # batch 5Y: indirect clamp budgets in GPU memory, not PCIe system memory (gpu_busy 34.4 -> 24.2 ms, 0 slots lost)
        VICTORY_MESH_LINK                = '1'         # batch 5X/Y: oversize mesh+pixel pairs linked per pipeline so the mesh writes only what the pixel reads (valid DXIL)
        VICTORY_TABLE_FAST_ALLOC         = '1'         # batch 5AA: premade null views + 256-slot dynamic chunks per list (fps 21.6 -> 23.4, p99 152.7 -> 99.3 ms)
        VICTORY_TABLE_CBV_FAST           = '1'         # batch 5AA: table CBVs skip impossible shadow finds, slab staging, per-list reuse (64.7% hits)
        VICTORY_VIEW_REPOINT             = '1'         # batch 5AB: slots made stale by an overlapping view are requeued when their data lands (prison sill correct from the first frame, 2/2)
        VICTORY_STALE_PACKED             = '1'         # batch 5AB: packed neighbours kept instead of made stale (with VIEW_REPOINT: no sill flash; 492 vs 37,572 stale-nulled)
        VICTORY_SWEEP_FAST               = '1'         # batch 5AB streaming bundle: texture sweep resumes faster (p99 137 vs 156-196 ms, worst frame 802 vs 958-2168 ms)
        VICTORY_PLACED_FIRST_MIP_ARRAY   = '1'         # batch 5AB streaming bundle: placed array textures described from their first mip
        VICTORY_POOL_FENCE_REST          = '1'         # batch 5AB streaming bundle: pool pieces rest on their fence before reuse (held 0)
        VICTORY_BAKE_WORLD_OWN           = '1'         # batch 5AB: world bake draws make only their own textures (world bake stalls 0 vs 93-98, >250 ms frames 4 vs 7-10)
        VICTORY_HEAP_VIEW_ADDRESS        = '1'         # batch 5AC: descriptors read as data by address (with MASK_ELSEWHERE + VOLUMETRICS_WIDE=2: refused=0, refused_ahead=0)
        VICTORY_MASK_ELSEWHERE           = '1'         # batch 5AC: lane masks holding lanes elsewhere translate (zero refused pipelines)
        VICTORY_VOLUMETRICS_WIDE         = '2'         # batch 5AC: all three water volumetrics shaders in 32-lane waves (zero refused pipelines)
        VICTORY_HEAP_POOL_TRIM           = '1'         # batch 5AC: empty heap pool blocks released after 10 s idle (private -0.72 GB)
        VICTORY_DROP_DXIL_AHEAD          = '1'         # batch 5AC: translated DXIL dropped after translate-ahead too (585 MB -> 0)
        VICTORY_TRIM_IDLE_RINGS          = '1'         # batch 5AC: idle upload/staging rings trimmed (private -0.99 GB)
        VICTORY_CLEAN_LOCKFREE           = '1'         # batch 5AC: clean checks read page stamps without the lock (clean 2.2 -> 0.7 ms)
        VICTORY_DETILE_FIXED_RUNS        = '1'         # batch 5AC: detiler copies fixed-size runs (detiling 7.6 -> 5.5 ms, byte-exact)
        VICTORY_MOD_MENU                 = '1'         # Kyle 2026-11-28: El1xr ships with the F8 trainer on (finds the title's script natives at start)
        VICTORY_LAND_BEFORE_REMAP        = '1'         # batch 5AF: card writes land before a title remap (with BUDGET_END_NO_WAIT: cw_fps +2.3/+1.8 ABBA, p99 66 -> 59 ms)
        VICTORY_BUDGET_END_NO_WAIT       = '1'         # batch 5AF: budget end pass drops its redundant wait (~42 waits/frame, 0 slots lost)
        VICTORY_SUBPAGES_SKIP            = '1'         # batch 5AC/AF: 4 KiB guard refreshes skip the sub-page table (subpages 1.1 -> 0.05 ms)
        VICTORY_HEAP_KEEP_BATCH          = '1'         # batch 5AF: heap buffer keeps applied after the view makes (-7% per slot, identical state)
        VICTORY_HEAP_NET_SPREAD          = '1'         # batch 5AF: safety-net heap pass spread over 8192-slot parts (hitches 7 -> 1, fps neutral)
        VICTORY_AMBIENT_TILED            = '1'         # batch 5AF: ambient cover pass tiled (identical image)
        VICTORY_SCRUB_KEEP_INT           = '1'         # batch 5AF: NaN scrub keeps integer outputs (110 pipelines, 0 refused, no specks)
        VICTORY_FIXED_TRIPS_CHAIN        = '1'         # batch 5AF: fixed-trip loops chained, no loop cap on a467d848/8992ac65/f9b6e272 (fuller cell lighting)
        VICTORY_HUD_LAYOUT_4K            = '1'         # bug phase (#361): lay UI out at 4K and scale down below 4K output (fixes 1.5x oversized HUD at 1440p; no-op at 4K)
        VICTORY_AMBIENT_ONCE_SUB         = '1'         # bug phase (#96): subtractive ambient one-bounce stops indoor period-2 lighting strobe (349 -> 0 flickers)
        VICTORY_AMBIENT_DAY              = '0.25'       # bug phase (#387): exposure-calibrated daylight ambient cap (fixes black shadows / dark exteriors)
        VICTORY_AMBIENT_FLOOR            = '0.05'       # bug phase (#387): exposure-calibrated hue-tinted indirect light floor (fixes pitch-black shadows/interiors)
        VICTORY_AMBIENT_AIR_LOCAL        = '1'          # bug phase (#387): bound near-field ambient air by local surface luminance (fixes milky indoor haze)
        VICTORY_AMBIENT_COLOR_BOUND      = '1'          # bug phase (#387): per-channel dark-scene color bound + depth isfinite guard
        VICTORY_AMBIENT_REFLECT          = '2'          # bug phase (#387): bound ambient reflection multiplier (eliminates blown white glass & floor plastic glitter)
        VICTORY_AMBIENT_SKY_BOUND        = '1'          # bug phase (#387): bound ambient sky contribution
        VICTORY_AMBIENT_CHROMA_SCRUB     = '1'          # bug phase (#387): scrub chroma outliers in ambient cover
        VICTORY_AMBIENT_DEPTH_CHECK      = '1'          # bug phase (#387): ambient depth check
        VICTORY_RAYMISS_LEAVE_OUT        = '1'          # bug phase (#387): skip CS_RayMiss for opaque/alpha layers under BVH_NO_HIT (cuts indoor specks 83-89%, 0 in bathroom)
        VICTORY_RAW_INDIRECT_BARRIER     = '1'         # bug phase (#385): transition UAV->INDIRECT_ARGUMENT around raw ExecuteIndirect (restores entire missing ocean surface)
        VICTORY_WAVE_PAIRS_VT            = '1'         # bug phase (#385): paired Wave64 form for water volumetrics + shadow masks (eliminates horizontal black block bands on water, keeps turquoise water light)
        VICTORY_OCEAN_BACK_TILED         = '1'         # bug phase (#385): copy back SW_64KB_R_X (mode 27) ocean heightmap into title memory (boats float properly, XCL-verified)
        VICTORY_DSP_CONVOLVE             = '1'         # bug phase (#399): run XDSP audio convolution (fixes silent phone calls/TVs; 100% mono 1024-frame, 0 NaN/Inf, ~3.9% of 1 core)
        VICTORY_REAL_OCCLUSION_QUERIES   = '1'         # bug phase (#399): real host D3D12 occlusion queries instead of hardcoded 1<<20 visible (66.6% of ~30 queries/frame accurately occluded)
        VICTORY_CONST_TABLE_TRIM         = '1'         # bug phase (#398): shrink shader code tables to start after code (trims 17 KB hair private array; 0 refused)
        VICTORY_CBV_SUBWORD              = '1'         # bug phase (#398): extract byte/16-bit CBV loads instead of full dwords (tn1 #1285)
        VICTORY_SWIZZLE_EXEC             = '1'         # bug phase (#398): zero ds_swizzle_b32 reads from inactive EXEC lanes (tn1 #845)
        VICTORY_QUAD_HELPERS             = '1'         # bug phase (#398): pixel quad reads reach helper lanes (fixes edge seams on paint, glass, skin)
        VICTORY_QUAD_GUARD               = '1'         # bug phase (#398): guard divergent pixel quad reads against inactive-lane garbage (tn1 c4cc5453 + #1860)
        VICTORY_D16_INT                  = '1'         # bug phase (#398): preserve 16-bit integer values on d16 texture loads (fixes 1,659 GTA VI shaders)
        VICTORY_LDS_SUBWORD_CAS          = '1'         # bug phase (#398): atomic CAS loop for ds_write_b8/b16 (fixes 31 sites in 10 GTA VI shaders)
        VICTORY_SCC_SIGNED_ADD           = '1'         # bug phase (#398): signed overflow SCC on s_add_i32/s_sub_i32/s_addk_i32 (tn1 #1421, 7 shaders)
        VICTORY_WAVE_PROVENANCE          = '1'         # bug phase (#398): track VGPR source-lane provenance in whole-wave symbolic simulation (tn1 #1885)
        VICTORY_WATER_VBUFFER_MISS       = '1'         # bug phase (#385 r2): run CS_RaytraceVBuffer clean miss after CS_RayPrePass_Water* (fixes water blotches & restores near-water sky reflections)
        VICTORY_SAMPLE_MASK_X            = '1'         # bug phase (#404): honor OMSetSampleMaskX 2x2 quad dithering + PSO reset (565-850 calls/f; fixes foliage/LOD cross-fade)
        VICTORY_COPY_DEST_KEEP           = '1'         # bug phase (#404): keep GPU copy destinations from late CPU uploads (33,942 blocked; fixes printed shirt / BC3 decals)
        VICTORY_FILTER_3D                = '1'         # bug phase (#404): 8-tap trilinear 3D LUT in PS_CompositeNMB (sky colors 1.6k-3.7k -> 12.2k; fixes green/magenta banding)
        VICTORY_AMBIENT_ALPHA            = '1'         # bug phase (#404): bound 32x16x64 transparent/particle frustum volume (eliminates indoor floating white particle specks)
        VICTORY_CLAMP_NO_GLOBAL_UAV      = '1'         # batch 6 (#405): drop redundant global NULL UAV barrier after record_clamp_as (-1.2 to -2.6 ms gpu_busy, -9 ms cw_p99)
        VICTORY_INDIRECT_WIDE            = '1'         # batch 7 (r15 #3, trustno1 #2045): indirect dispatches over 65,535 groups run in full (dark blocks at 1440p/4K on NVIDIA; dock pair clean, gpu_busy -2.8 ms)
        VICTORY_BCPACK_BC7_FIX           = '1'         # batch 7 (#415, tn1 f9de61c5 / mandy b589e0fe): BCPack BC7 dictionary indices read in order (73% of BC7 blocks wrong upstream; dock pair clean)
        VICTORY_PRESENT_SMOOTH_READY     = '2'         # no smoothing hold before the first world frame: boot ~4.6 s shorter (itspeed r3)
        VICTORY_FAULT_TRUST              = '1'         # batch 9 live ABAB: title-thread fault time -22..34%
        VICTORY_DS_MARK                  = '1'         # batch 9: with FAULT_TRUST/REFRESH_GAPS
        VICTORY_REFRESH_GAPS             = '1'         # batch 9: with FAULT_TRUST/DS_MARK
        VICTORY_TABLE_VIEW_CACHE         = '1'         # batch 9: binding -7 ms/frame summed, no stale PNGs
        VICTORY_TABLE_VIEW_CACHE_BUFFERS = '1'         # batch 9: with TABLE_VIEW_CACHE
        VICTORY_TABLE_VIEW_MEMO          = '1'         # batch 9: with TABLE_VIEW_CACHE
        VICTORY_TABLE_VIEW_MEMO_KEEP     = '1'         # batch 9: with TABLE_VIEW_CACHE
        VICTORY_PRELUDE_SEND             = '1'         # batch 9: run_other -1.5 ms, 0 prelude waits (needs SEND_THREAD)
        VICTORY_REAP_IDLE                = '1'         # batch 9: idle staging/twins dropped on the reaper
        VICTORY_SYNC_SHADOW              = '1'         # batch 9 restart arm: heap-sync skips unchanged blocks (records 84,961 -> 346 fingerprinted, guard wait 2.6-3.9 -> 1.7 ms)
        VICTORY_TEXTURE_HASH_BACKOFF     = '16'        # batch 10 KEEP: hash-behind 5.09 -> 0.46 ms/frame, 0 textures found changed
        VICTORY_STAGING_ZERO_SKIP        = '1'         # batch 10 KEEP: zeroing a taken buffer 0.6-0.76 -> 0 ms/frame
        VICTORY_ASK_GAP_COST             = '1'         # batch 10 KEEP: ask_once 5.4 -> 5.0 ms, pages walked -3.5%
        VICTORY_READ_BACK_POOL           = '1'         # batch 10 KEEP: committed creations on title threads 172 -> 0 per window
        VICTORY_MERGE_SUBMISSIONS        = '1'         # batch 10 KEEP: batch_flush -1.2..-1.7 ms in four OFF/ON pairs, no visual change
        VICTORY_ALIAS_DIRECT             = '1'         # batch 10 KEEP (picked at boot): alias copies 1.45-1.61 -> 0.50-0.61 ms card time
        VICTORY_CARD_SKIP_COMPARE        = '1'         # cardbatch r2 live ABAB: card check 2.28 -> 1.84 ms, ours 7.16 -> 6.85 ms, PNGs clean
        VICTORY_RESIDENT_LINE_SKIP       = '1'         # hitchfree r3: no 30 s whole-address-space walk (0.9-1.7 s each; hitches 3.2x denser inside walks); diag line only
        VICTORY_SIM_MAX_STEP_MS          = '100'       # physdetach r3: frames under 15 fps keep game speed (ABAB 0.92/0.89 -> 0.97/0.98)
        VICTORY_TRAINER_TELEPORT         = '1'         # modux r1: F8 Teleport tab works without Find (map marker, places, saved spots kept across launches)
        VICTORY_TRAINER_VMCALL           = '1'         # modmenu r28/r29: F8 Spawn ped / Spawn vehicle run on a script thread (proven 27a/27c)
        VICTORY_HELPERS_ANY_CORE         = '1'         # submitpipe: refresh helpers on any core (ABAB flush wait -1.3/-1.8 ms, fps 17.5 -> 22.4)
        VICTORY_MEMO_TEXTURE_GEN         = '1'         # tablereuse r2: a texture let-go stales only its memo entries (ABAB -6..-23% us/bind)
        VICTORY_PHOTO_SAVE               = '1'         # photomode #502: Photo Studio (hold A) saves to Pictures\GTA VI (pair OFF 162120066 'screenshot not taken' / ON 162120077 two 3840x2160 PNGs, no HUD)
        VICTORY_MEMO_WIDE                = '1'         # tablereuse r3: 64k-slot per-thread view memo (wraps -90%, misses -2..-5 pts)
        VICTORY_SIM_FREE_STEP            = '1'
        VICTORY_SHADER_KEY_NORMAL        = '1'
        VICTORY_PIPELINE_COMPILE_NO_WAIT = '1'
        VICTORY_PIPELINE_COMPILE_NO_WAIT_BACKLOG = '200'
        VICTORY_VIEW_CACHE_FAST          = '1'
        VICTORY_WATCHDOG_S               = '300'
        VICTORY_RAMLINE_BESIDE           = '1'
        VICTORY_HEAP_PASS_CAP            = '2048'
        VICTORY_HEAP_PASS_CAP_INDEX      = '1'
        VICTORY_SWEEP_ASYNC              = '1'
        VICTORY_MENU                     = '1'         # in-game settings menu: F9 (or View+Menu held 1 s); inert while closed
        VICTORY_MENU_PLAYER              = '1'         # F9 opens the player menu (Display/Performance/Game); the full menu is under Advanced
        VICTORY_TRAINER_DIRECT           = '1'         # modmenu r27-r33: spawns, weapons give/equip/swap, god, wanted clear through the game's own calls (proven r32/r33 PNGs)
        VICTORY_TRAINER_EXTRAS           = '1'         # modmenu r28: repair, never wanted, fast run, next weather rows
        VICTORY_TRAINER_NEVER_FLAG       = '1'         # modmenu r32: never wanted holds (r33: stars stayed gone 37 s)
        VICTORY_TRAINER_PLACE            = '1'         # modmenu r34/r35: spawned vehicles on dry land or the nearest road, wheels down
        VICTORY_MENU_V2                  = '1'         # modux r4-r7: F8 menu v2 (categories, search, favourites, weapons with the 9-slot limit)
        VICTORY_RT_REFLECT_BOUND         = '1'         # rtfrost: with RT on, keeps the reflection bounds (ABAB 195050759: white frost on floors gone)
        VICTORY_PRIORITY_LIVE            = '1'         # base.env KEEP: thread priorities follow the switches while running
        VICTORY_SHADOW_FAST              = '1'         # base.env KEEP (ABAB in STATE 2026-11-30)
        VICTORY_KEEP_PER_LIST            = '1'         # base.env KEEP (ABAB in STATE 2026-11-30)
        VICTORY_HOT_SWITCHES             = '1'         # hotswap #457: 30 restart switches follow the menu live; base.env since train 872618f9, every gpud request ran with it
        VICTORY_HOT_SHADERS              = '1'         # hotswap #457: five translator switches live, pipelines swap at a draw; base.env since train 872618f9
        VICTORY_PC_CONTROLS              = '1'         # pcinput #438: keyboard and mouse play (walk, drive, enter/exit), proven in game 2026-11-30
        VICTORY_PC_MENU_GUARD            = '1'         # pcinput #438: keys held as a menu closes do not reach the game
        VICTORY_DROP_SPLIT               = '1'         # dropdraws #489: log only, ray work left out on purpose counted apart from real drops; base.env since train 870a8986
        VICTORY_CLOSE_DROP               = '1'         # heapcap #492: a host list that will not close is left out instead of ending the run (ABAB 181757674: fps same, picture clean)
        VICTORY_ASK_OUTSIDE              = '1'         # watchcut #448: write-watch asking's kernel calls outside the journal lock (ABAB 145233779: fps same, p99 86 -> 75 ms)
        VICTORY_HEAP_MADE_STRIPES        = '64'        # heappass #484: made records in 64 lock stripes, with PASS_THREADS (pairs 155632377, 185321425/185731237: 23.2 -> 28.1 fps, made-lock wait 7x lower)
        VICTORY_HEAP_PASS_THREADS        = '4'         # heappass #484: heap-buffers pass views made on 4 threads; pays off only with MADE_STRIPES (ABAB 140144475 alone: neutral)
        VICTORY_REAL_OCCLUSION_STRICT    = '1'         # auditfix r6: overlapping occlusion queries no longer cut short (320-394 per segment -> 0), visible objects no longer culled; fps same
        VICTORY_REFUSAL_RELIEF           = '1'         # lowmem r26: on an out-of-memory refusal, pools free their empty blocks (no-op until memory runs out)
        VICTORY_UPLOAD_REFUSAL_SURVIVE   = '1'         # lowmem r28: a refused upload steps down and retries within 150 ms a frame (2 s cool-down) instead of ending the run; no-op in play (ABAB 190138500)
    }
    foreach ($name in $tuned.Keys) {
        Set-Item -Path "Env:$name" -Value $tuned[$name]
    }
}
# (lowmem #463) Low-memory profile: on a PC with under 48 GB of RAM or a commit limit (RAM + page file) under 96 GB,
# the pools and caches that hold the PC's commit are kept small, so the run does not end when commit runs out (Joe's
# 31 GB PC: 32 GB private, commit spent 2-3 min in). VICTORY_LOW_MEMORY = '1' forces it on, '0' off; unset: detected.
# Before the settings file and -Override, so both still win over each of its values.
$lowMemoryRamMb = 0
$lowMemoryCommitMb = 0
if ($env:VICTORY_LOW_MEMORY -ne '0' -and $env:VICTORY_LOW_MEMORY -ne '1') {
    $os = Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue
    if ($os) {
        $lowMemoryRamMb = [math]::Floor($os.TotalVisibleMemorySize / 1024)
        $lowMemoryCommitMb = [math]::Floor($os.TotalVirtualMemorySize / 1024)
    }
    if ($env:EL1XR_TEST_RAM_MB) { $lowMemoryRamMb = [int64]$env:EL1XR_TEST_RAM_MB }
    if ($env:EL1XR_TEST_COMMIT_MB) { $lowMemoryCommitMb = [int64]$env:EL1XR_TEST_COMMIT_MB }
}
$lowMemoryWhy = if ($env:VICTORY_LOW_MEMORY -eq '1') {
    'forced on (VICTORY_LOW_MEMORY=1)'
} elseif ($env:VICTORY_LOW_MEMORY -eq '0') {
    ''
} elseif ($lowMemoryRamMb -gt 0 -and $lowMemoryRamMb -lt 49152) {
    "RAM $lowMemoryRamMb MB is under 48 GB (commit limit $lowMemoryCommitMb MB)"
} elseif ($lowMemoryCommitMb -gt 0 -and $lowMemoryCommitMb -lt 98304) {
    "commit limit $lowMemoryCommitMb MB (RAM + page file) is under 96 GB (RAM $lowMemoryRamMb MB)"
} else {
    ''
}
if ($lowMemoryWhy) {
    # Kept to what measured safe (r29 5090 pair: the wider set cost fps and saved nothing; idle evict let nothing go).
    $lowMemory = [ordered]@{
        VICTORY_LIBRARY_CAP_MB        = '1024'      # pipeline library and its save buffer bounded; above Joe's 698 MB so starts stay warm
        VICTORY_POOL_SLACK_MB         = '8192'      # under 8 GB free commit every pool keeps 1 empty 64 MB block (Joe: 12 kept, 768 MB)
        VICTORY_REFUSAL_RELIEF        = '1'         # pools give empty blocks back on a refusal
        VICTORY_WINDOW_OVERFLOW_FLOOR_MB = '4096'   # under 4 GB free commit window copies wait for the upload pool, no 1 MB slabs (loads)
    }
    foreach ($name in $lowMemory.Keys) {
        Set-Item -Path "Env:$name" -Value $lowMemory[$name]
    }
    $env:VICTORY_LOW_MEMORY_PROFILE = $lowMemoryWhy
    Write-Host "Low-memory profile on: $lowMemoryWhy. VICTORY_LOW_MEMORY=0 turns it off."
}
if ($Quality) {
    # Picture first: windows and buffers are read fresh each frame instead of kept as card copies (0 = no windows),
    # with more VRAM headroom for the textures. About half the frame rate of the default set.
    $env:VICTORY_CARD_WINDOWS_MB = '0'
    $env:VICTORY_CARD_BUFFERS_MB = '1024'
    $env:VICTORY_LIST_POOL_MOST = '256'
    $env:VICTORY_LIST_POOL_MB = '256'
    $env:VICTORY_TEXTURE_STAGE_MB = '192'
}
# The user's settings file (the in-game menu writes it, %LOCALAPPDATA%\victory\settings.toml; VICTORY_SETTINGS_FILE names
# another, 'none' for no file as dev.py's runs use): its values win over the tuned set and -Quality; the switches below
# and -Override win over it. VIctory reads the same file for what the environment leaves unset.
$settingsFile = if ($env:VICTORY_SETTINGS_FILE) { $env:VICTORY_SETTINGS_FILE } elseif ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA 'victory\settings.toml' } else { '' }
# Play launches (the user's settings file, even before the menu first writes it) output at this monitor's resolution
# until one is chosen in the menu; the file's values and -Override win. dev.py's runs ('none') keep the title's 3840x2160.
if ($settingsFile -and $settingsFile -ne 'none' -and -not $env:VICTORY_NATIVE_DEFAULT) {
    $env:VICTORY_NATIVE_DEFAULT = '1'
}
if ($settingsFile -and $settingsFile -ne 'none' -and (Test-Path -LiteralPath $settingsFile -PathType Leaf)) {
    foreach ($line in Get-Content -LiteralPath $settingsFile -Encoding UTF8) {
        if ($line -notmatch '^\s*(VICTORY_[A-Z0-9_]+)\s*=\s*(.*?)\s*$') { continue }
        $name = $Matches[1]
        $value = $Matches[2]
        if ($value -match '^"((?:[^"\\]|\\.)*)"') {
            $value = $Matches[1] -replace '\\(.)', '$1'
        } elseif ($value -match "^'([^']*)'") {
            $value = $Matches[1]
        } else {
            $value = $value -replace '\s*#.*$', ''
            if ($value -eq 'true') { $value = '1' } elseif ($value -eq 'false') { $value = '0' }
        }
        Set-Item -Path "Env:$name" -Value $value
    }
}
# rtbudget (#460): VICTORY_RAYMISS_LEAVE_OUT is for ray tracing off (sky grain under BVH_NO_HIT); with ray tracing on
# it would leave traced metal and glass black (trustno1 #3058) should the builder stop. -Override still wins.
if ($env:VICTORY_RAY_TRACING -in @('on', 'native')) {
    Remove-Item -Path Env:VICTORY_RAYMISS_LEAVE_OUT -ErrorAction SilentlyContinue
}
if ($Mute) {
    $env:VICTORY_MUTE = '1'
}
if ($Fps60) {
    $env:VICTORY_UPSCALE = 'dlss'
    $env:VICTORY_UPSCALE_QUALITY = 'performance'
    $env:VICTORY_DLSS_PRESET = 'k'
    $env:VICTORY_SHARPEN = '0.3'
    $env:VICTORY_SIM_TARGET_FPS = '60'
}
if ($FrameGenMult) {
    $FrameGen = $true
    $env:VICTORY_FRAME_GEN_MULT = $FrameGenMult
}
if ($FrameGen) {
    $env:VICTORY_FRAME_GEN = 'dlss'
}
if ($env:VICTORY_FRAME_GEN -eq 'dlss') {
    if (-not $env:VICTORY_CAMERA_CAPTURE) { $env:VICTORY_CAMERA_CAPTURE = '1' }
    if (-not $env:VICTORY_DLSSG_EVERY_FRAME) { $env:VICTORY_DLSSG_EVERY_FRAME = '1' }
    if ($StreamlineDir) {
        $env:VICTORY_STREAMLINE_DIR = $StreamlineDir
    } elseif (-not $env:VICTORY_STREAMLINE_DIR) {
        $dir = $repo
        while ($dir) {
            $candidate = Join-Path $dir 'vendor\streamline\bin\x64'
            if (Test-Path -LiteralPath (Join-Path $candidate 'sl.interposer.dll')) {
                $env:VICTORY_STREAMLINE_DIR = $candidate
                break
            }
            $dir = Split-Path -Parent $dir
        }
        if (-not $env:VICTORY_STREAMLINE_DIR) {
            Write-Warning 'Frame generation: no vendor\streamline\bin\x64 found; pass -StreamlineDir.'
        }
    }
}
if ($SkipIntro) {
    $env:VICTORY_SKIP_INTRO = '1'
}
if ($WindowMode) {
    $env:VICTORY_WINDOW_MODE = $WindowMode
}
if ($PSBoundParameters.ContainsKey('DataDir') -and $DataDir) {
    $env:VICTORY_DATA_DIR = $DataDir
}
if ($FreezeGuard) {
    $env:VICTORY_FREEZE_GUARD = '1'
    if (-not $env:VICTORY_FREEZE_GUARD_KEY) { $env:VICTORY_FREEZE_GUARD_KEY = 'ctrl+alt+end' }
    $env:VICTORY_FREEZE_GUARD_RESUME = '1'
}
foreach ($name in $Override.Keys) {
    if ($name -notlike 'VICTORY_*') { throw "-Override takes VICTORY_* names only: '$name'." }
    Set-Item -Path "Env:$name" -Value ([string]$Override[$name])
}
if ($AutoA) {
    $env:VICTORY_AUTO_A = '150'
    # A is jump in the world: stop the taps at the world's first frame (a fast boot gets there in ~30 s).
    if (-not $env:VICTORY_AUTO_A_UNTIL_WORLD) { $env:VICTORY_AUTO_A_UNTIL_WORLD = '1' }
}
if ($FrametimeDump) {
    $env:VICTORY_FRAMETIME_DUMP = '1'
}
# VIctory turns DRED on when the variable exists, whatever its value: only set it when asked.
if ($Dred) {
    $env:VICTORY_D3D12_DRED = '1'
}
if ($BatchCardRehash) {
    $env:VICTORY_CARD_REHASH_RUNS = '1'
}
if ($PSBoundParameters.ContainsKey('SkipPipelines') -and $SkipPipelines) {
    $env:VICTORY_SKIP_PIPELINES = $SkipPipelines
}
# Your own copy of the GDK's offline PC xg_xs.dll (never in this repository): Microsoft's library lays out the textures.
if ($PSBoundParameters.ContainsKey('XgDll') -and $XgDll) {
    if (-not (Test-Path -LiteralPath $XgDll -PathType Leaf)) {
        throw "xg_xs.dll not found: '$XgDll'."
    }
    $env:VICTORY_XG_DLL = (Resolve-Path -LiteralPath $XgDll).Path
    $env:VICTORY_XG_MODE = $XgMode
}

if ($PrintEnv) {
    Get-ChildItem Env: | Where-Object { $_.Name -like 'VICTORY_*' } | Sort-Object Name |
        ForEach-Object { Write-Output "$($_.Name)=$($_.Value)" }
    exit 0
}

$warmArgs = @()
if ($WarmJobs -gt 0) { $warmArgs += @('--jobs', [string]$WarmJobs) }
if ($WarmNoPipelines) { $warmArgs += '--no-pipelines' }
if ($WarmRecipes) { $warmArgs += '--recipes' }

if ($Warm) {
    # Same environment as the game below: the cache key depends on it. Only the game folder's own .rpf files.
    $archives = @(Get-ChildItem -LiteralPath $GameDir -Filter '*.rpf' -File | Sort-Object Name | ForEach-Object { $_.FullName })
    if ($archives.Count -eq 0) {
        throw "-Warm found no .rpf archive in '$GameDir'."
    }
    Write-Host "Warming the shader cache from $($archives.Count) archives (about 7 minutes the first time)..."
    $prevErrorAction = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $exe warm @warmArgs @archives
    } finally {
        $ErrorActionPreference = $prevErrorAction
    }
    if ($LASTEXITCODE -ne 0) { throw "victory warm failed (exit code $LASTEXITCODE)." }
}

if ($Precompile) {
    $shaders = Join-Path $GameDir 'shaders.rpf'
    $dlls = @('XboxBvhBuilder.dll', 'amd_fidelityfx_upscaler_xbox.dll') | ForEach-Object { Join-Path $GameDir $_ }
    foreach ($needed in @($shaders) + $dlls) {
        if (-not (Test-Path -LiteralPath $needed -PathType Leaf)) {
            throw "-Precompile needs '$needed'."
        }
    }
    Write-Host 'Precompiling the shaders of shaders.rpf, the game and its DLLs into the cache...'
    $prevErrorAction = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        & $exe warm @warmArgs $shaders $gameExe @dlls
    } finally {
        $ErrorActionPreference = $prevErrorAction
    }
    if ($LASTEXITCODE -ne 0) { throw "victory warm failed (exit code $LASTEXITCODE)." }
    if ($PrecompileRayTracing) {
        # VIctory adds the ray tracing switches itself at start (settings/ray_tracing.rs): flipping the one setting
        # makes the other cache variant(s).
        $rayTracing = $env:VICTORY_RAY_TRACING
        $currentRt = if ($rayTracing -eq 'on' -or $rayTracing -eq 'native') { $rayTracing } else { 'off' }
        $others = if ($env:VICTORY_RAY_TRACING_NATIVE -eq '1') {
            @('off', 'on', 'native') | Where-Object { $_ -ne $currentRt }
        } else {
            @(if ($currentRt -eq 'on') { 'off' } else { 'on' })
        }
        foreach ($other in $others) {
            Write-Host "Precompiling the ray tracing $other variant too..."
            $prevErrorAction = $ErrorActionPreference
            try {
                $ErrorActionPreference = 'Continue'
                $env:VICTORY_RAY_TRACING = $other
                & $exe warm @warmArgs $shaders $gameExe @dlls
            } finally {
                $ErrorActionPreference = $prevErrorAction
                if ($null -eq $rayTracing) { Remove-Item -Path Env:VICTORY_RAY_TRACING -ErrorAction SilentlyContinue } else { $env:VICTORY_RAY_TRACING = $rayTracing }
            }
            if ($LASTEXITCODE -ne 0) { throw "victory warm failed for the ray tracing $other variant (exit code $LASTEXITCODE)." }
        }
    }
}

if ($NoGame) {
    exit 0
}

# (lowmem #463) Memory check before the game: the page file, and the commit free now.
$pageFileAdviceMb = 73728
$gameNeedsMb = 30720
$os = if ($guardOn -and $null -eq $env:EL1XR_TEST_FREE_COMMIT_MB) { Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue }
$commitLimitMb = if ($env:EL1XR_TEST_COMMIT_MB) { [int64]$env:EL1XR_TEST_COMMIT_MB } elseif ($os) { [int64][math]::Floor($os.TotalVirtualMemorySize / 1024) } else { 0 }
$commitFreeMb = if ($env:EL1XR_TEST_FREE_COMMIT_MB) { [int64]$env:EL1XR_TEST_FREE_COMMIT_MB } elseif ($os) { [int64][math]::Floor($os.FreeVirtualMemory / 1024) } else { 0 }
if ($guardOn -and $commitLimitMb -gt 0 -and $commitLimitMb -lt $pageFileAdviceMb) {
    Write-Host "Memory: RAM + page file is $([math]::Round($commitLimitMb / 1024)) GB; the game needs about 72 GB. Set a fixed page file:"
    Write-Host "  Win+R, SystemPropertiesAdvanced, Performance Settings, Advanced, Virtual memory, Change."
    Write-Host "  Untick 'Automatically manage', pick a drive with 60 GB free, Custom size: Initial 49152, Maximum 49152, Set, OK. Restart the PC."
}
if ($guardOn -and $commitFreeMb -gt 0 -and $commitFreeMb -lt $gameNeedsMb -and -not $IgnoreMemory) {
    Write-Host "Not enough free memory: $([math]::Round($commitFreeMb / 1024, 1)) GB free (RAM + page file), the game needs about 30 GB."
    Write-Host "Programs holding the most:"
    $top = if ($null -ne $env:EL1XR_TEST_TOP) {
        @($env:EL1XR_TEST_TOP -split ';' | ForEach-Object { $n, $mb = $_ -split '='; [pscustomobject]@{ Name = $n; Mb = [int64]$mb } })
    } else {
        @(Get-Process | Sort-Object PrivateMemorySize64 -Descending | Select-Object -First 5 |
            ForEach-Object { [pscustomobject]@{ Name = $_.ProcessName; Mb = [int64]($_.PrivateMemorySize64 / 1MB) } })
    }
    foreach ($p in $top) { Write-Host ("  {0,-28} {1,6:N1} GB" -f $p.Name, ($p.Mb / 1024)) }
    Write-Host "Close some of them (or restart the PC), or start again with -IgnoreMemory to play anyway."
    exit $exitLowMemory
}

$titleTail = @()
if ($TitleArgs.Count -gt 0) { $titleTail = @('--') + $TitleArgs }

# (freezeguard #514) The freeze guard's watcher beside the game: a separate process, since a frozen game
# cannot save itself. Off unless VICTORY_FREEZE_GUARD=1 or VICTORY_FREEZE_GUARD_KEY is set.
$guard = $null
$guardKey = $env:VICTORY_FREEZE_GUARD_KEY -and $env:VICTORY_FREEZE_GUARD_KEY -ne '0'
if ($env:VICTORY_FREEZE_GUARD -eq '1' -or $guardKey) {
    if (-not $env:VICTORY_FREEZE_GUARD_DIR) {
        $env:VICTORY_FREEZE_GUARD_DIR = Join-Path $env:LOCALAPPDATA 'victory\freezeguard'
    }
    $guardDir = $env:VICTORY_FREEZE_GUARD_DIR
    New-Item -ItemType Directory -Force -Path $guardDir | Out-Null
    $gameLog = Join-Path $guardDir 'game.log'
    $guard = Start-Process -FilePath $exe -PassThru -WindowStyle Minimized `
        -ArgumentList @('guard', '--launcher', $PID, '--log', "`"$gameLog`"", '--dir', "`"$guardDir`"")
    Write-Host "Freeze guard: watching (window 'victory guard', folder $guardDir)$(if ($guardKey) { "; $($env:VICTORY_FREEZE_GUARD_KEY) ends the game at once" })"
}

$prevErrorAction = $ErrorActionPreference
try {
    $ErrorActionPreference = 'Continue'
    do {
        $again = $false
        if ($guard) {
            Remove-Item -LiteralPath (Join-Path $guardDir 'relaunch') -ErrorAction SilentlyContinue
            # The game's log goes on to the console (or the caller's file) and into game.log for the evidence.
            $logWriter = New-Object System.IO.StreamWriter($gameLog, $false, (New-Object System.Text.UTF8Encoding($false)))
            $logWriter.AutoFlush = $true
            try {
                & $exe run $gameExe --execute @titleTail 2>&1 | ForEach-Object { $line = "$_"; $logWriter.WriteLine($line); $line }
                $code = $LASTEXITCODE
            } finally {
                $logWriter.Dispose()
            }
            if (Test-Path -LiteralPath (Join-Path $guardDir 'relaunch')) {
                $again = $true
                $position = Join-Path $guardDir 'position.txt'
                if ($env:VICTORY_FREEZE_GUARD_RESUME -eq '1' -and (Test-Path -LiteralPath $position)) {
                    Copy-Item -LiteralPath $position -Destination (Join-Path $guardDir 'resume.txt') -Force
                }
                Copy-Item -LiteralPath $gameLog -Destination (Join-Path $guardDir 'game.before-freeze.log') -Force
                Write-Host 'Freeze guard: the game froze and was ended; starting it again...'
            }
        } else {
            & $exe run $gameExe --execute @titleTail
            $code = $LASTEXITCODE
        }
    } while ($again)
} finally {
    $ErrorActionPreference = $prevErrorAction
    if ($guard -and -not $guard.HasExited) { Stop-Process -Id $guard.Id -ErrorAction SilentlyContinue }
}
$launcherExit = $code
} finally {
    Get-ChildItem Env: | Where-Object { -not $envBefore.ContainsKey($_.Name) } |
        ForEach-Object { Remove-Item -LiteralPath "Env:$($_.Name)" -ErrorAction SilentlyContinue }
    foreach ($name in @($envBefore.Keys)) {
        if ([Environment]::GetEnvironmentVariable($name) -cne $envBefore[$name]) {
            Set-Item -LiteralPath "Env:$name" -Value $envBefore[$name]
        }
    }
}
exit $launcherExit
