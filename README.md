<!-- The logo sits inside the heading, and the <br> makes the heading as tall
as the logo, so GitHub's line under the title passes below the logo. -->
<h1><img src="assets/logo.svg" align="right" width="80" alt="Fastload logo">Fastload<br>&nbsp;</h1>

A mod manager and preloader for Team Fortress 2, in one small `.exe`.
Nothing to install, no Python, no folder of extra files.

Drop your mods in, put them in order and hit Apply. Fastload packs them into
one VPK and gets them working on Valve's casual servers too.

## Download

Grab `fastload.exe` from the
[latest release](https://github.com/modworks-tf/Fastload/releases/latest) and
run it from wherever you like.

The first time, Windows may say "Windows protected your PC". That's because
the exe isn't signed (certificates cost money). Click **More info**, then
**Run anyway**. If you want to check your download, each release has a
`fastload.exe.sha256` to compare against:

```powershell
(Get-FileHash .\fastload.exe -Algorithm SHA256).Hash
```

## Getting started

1. Open Fastload. It finds TF2 on its own and checks that your launch options
   have `+exec fastload_preload.cfg`. If they don't, **Do it for me** adds it
   (Steam restarts to save it).
2. Import the mods already in `tf/custom`, or drop `.zip`, `.rar`, `.7z` and
   `.vpk` files or mod folders on the window.
3. Click **Apply** and launch TF2 from Steam like normal.

Apply again when you change your mods or TF2 updates. Fastload tells you when
it's needed.

## What you get

- **Load order.** Drag mods up and down. When two change the same file, the
  higher one wins. Turn them on and off, rename them, search, or filter by
  type or by problems.
- **Profiles.** Separate mod lists, say one for Sniper and one for VSH. They
  share files, so they don't take extra space.
- **Casual support.** Apply patches `gameinfo.txt`, preloads materials on the
  main menu, loads modded map models (health and ammo packs, props) at
  startup, moves sounds where casual allows them, and fits particles and
  skyboxes into TF2's own files. Everything it touches is backed up first, and
  **Settings → Put TF2's files back** undoes all of it.
- **Particles.** Every particle mod is merged into one set. Pick which mod
  wins for a whole type of effect, or effect by effect.
- **Skyboxes.** Your top skybox mod shows on every map, not just the ones it
  was made for. You can turn that off.
- **Compatibility checker.** Flags missing textures, broken models, files in
  the wrong place and files nothing uses. Right-click a mod to fix what can be
  fixed.
- **Competitive mode.** One switch for league matches. It keeps only the mods
  you choose (HUDs, crosshairs and hitsounds by default) and puts TF2's files
  back to stock.
- **Gets along with other mods.** If a mod ships its own `valve.rc`, Fastload
  makes sure both it and your launch options still run.

HUDs aren't managed: they stay in `tf/custom` as they are. Mods you import
from `tf/custom` are moved into a backup when you apply, so they don't load
twice. **Settings → Restore originals** puts them back.

## Where things go

Everything lives in `%APPDATA%\Fastload`: your mods, backups and settings.
Nothing is written next to the exe. If Fastload ever crashes, it saves a
`crash.log` there. Please attach it if you report the problem.

## Building

You'll need [Rust](https://rustup.rs/) (stable).

```sh
cargo build --release
```

The exe ends up in `target/release/`. If you want to work on Fastload,
[AGENTS.md](AGENTS.md) explains how the project is laid out and how to test it
without touching your real TF2.

## Credits

The casual tricks build on cueki's casual-preloader. Icons are from
[Font Awesome Free](https://fontawesome.com) (SIL OFL 1.1, see
`assets/icons-LICENSE.txt`).
