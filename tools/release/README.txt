El1xr {version}
==============

El1xr runs your own copy of GTA VI (the Xbox Series build 1.0.2.1) on a Windows PC, through VIctory.
This package does not contain the game and never will: you bring your own copy. Never share game files,
and never put them in this folder or attach them to an issue.

What you need
-------------

1. Windows 10 or 11, 64-bit, and a DirectX 12 graphics card with an up-to-date driver. The settings
   were measured on one PC (RTX 5090, Ryzen 9 9950X3D); other cards have not been measured yet.
2. Your own game folder: the folder of the Xbox Series 1.0.2.1 build that holds game_scarlett_master.exe.
3. Microsoft Visual C++ Redistributable 2015-2022 (x64), from Microsoft:
   https://aka.ms/vs/17/release/vc_redist.x64.exe
   Most PCs already have it. Without it the game does not start.
4. A Windows page file of 64 GB (48 GB is enough with 32 GB of RAM): Win+R, SystemPropertiesAdvanced,
   Performance Settings, Advanced, Virtual memory, Change. Untick "Automatically manage", pick a drive
   with room, Custom size 65536 and 65536, Set, OK, then restart Windows.
5. Room on drive C: the shader cache in %LOCALAPPDATA%\victory\cache grows to several GB.

Recommended: raise the Windows GPU timeout to 10 seconds, or a long GPU stall can end the game. In an
administrator PowerShell, then restart Windows:
   Set-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' TdrDelay 10 -Type DWord
   Set-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' TdrDdiDelay 10 -Type DWord

Starting the game
-----------------

1. Extract the whole zip to a folder of its own, for example C:\Games\El1xr. Not inside the game folder.
[launcher]
2. Double-click El1xr.exe, choose your game folder, then start the game.
   Or, without the window: double-click play.cmd and give it your game folder.
[/launcher]
[no-launcher]
2. Double-click play.cmd. Drag your game folder into the window (or type its path) and press Enter.
   You can also drop the game folder onto play.cmd.
[/no-launcher]
3. Windows may say "Windows protected your PC": the files are not signed. Click "More info", then
   "Run anyway".
4. The first start translates the game's shaders before the game opens: about 10 minutes, once. Later
   starts reuse that work.

In the game: F9 opens the settings menu, F8 the mod menu (or LS + RS held together on a pad), F12 saves
a screenshot to Pictures. Escape opens the pause menu.

If something goes wrong
-----------------------

- Saves, settings and crashes.log are in %LOCALAPPDATA%\victory\data.
- After a crash, restart Windows before you try again. If the game will not start, end any leftover
  victory.exe in Task Manager, Details.
- Close browsers and other programs before you play: they take from the same memory.
- Report problems at https://github.com/kylepelham/El1xr/issues with your graphics card, driver and the
  relevant lines of crashes.log. Never attach a game file.

Optional: DLSS frame generation (NVIDIA RTX 40 and 50)
------------------------------------------------------

NVIDIA's DLSS frame generation files are not in this package (their licence does not allow it here).
Download the Streamline SDK from https://github.com/NVIDIA-RTX/Streamline/releases, and copy its bin\x64
folder to vendor\streamline\bin\x64 inside this folder (so that this folder holds
vendor\streamline\bin\x64\sl.interposer.dll). Then turn Frame generation to dlss in the F9 menu.

Licence and source
------------------

El1xr is free software under the GNU General Public License, version 3 or later (LICENSE). It is built on
VIctory (Marvisak and contributors) and other projects credited in THIRD_PARTY.md. The source code of
this exact version is on the release page this package came from ("Source code"), and at
https://github.com/kylepelham/El1xr.
GTA VI is a trademark of Take-Two Interactive and Rockstar Games; El1xr is not affiliated with them,
with Microsoft or with NVIDIA.
