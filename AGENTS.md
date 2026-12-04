# AGENTS.md

A guide for AI coding agents (and people) working on Fastload. Read it before
changing anything. `README.md` is the user-facing description, and
`ROADMAP.md` is the plan.

## What Fastload is

Fastload is a Team Fortress 2 mod manager and preloader, written in Rust.
The goals, in order:

1. **One `.exe`, nothing else.** No installer, no Python, no folder of
   support files, no DLLs beyond the ones Windows ships. Assets like the logo
   are drawn from code or embedded at build time. If a change needs a file
   next to the exe, find another way.
2. **Fast.** Startup is instant, and slow work (imports, Apply, checks,
   reading particles) runs in the background so the window never freezes.
3. **Friendly.** Plain language, no jargon, no surprises. The user should
   never have to read a log to know what happened. The log is there for when
   something goes wrong.
4. **Careful with the user's files.** TF2's own files are only changed
   where casual needs it (`gameinfo.txt`, and particles and skyboxes written
   inside `tf2_misc`, never the signed `tf2_misc_dir.vpk`), always with a
   backup checked against TF2's own checksums, and Settings → Put TF2's
   files back undoes all of it. Apply writes to a temp file first, and
   anything moved out of `tf/custom` is backed up and can be restored.

Windows comes first. Linux paths exist and must keep compiling, but Windows is
what gets tested.

## Where things are

The crate is a library (`src/lib.rs`: everything testable, no UI) plus a
binary (`src/main.rs` and `src/app/`: the egui window).

| Path | What it does |
| --- | --- |
| `src/main.rs` | Entry point: window options, icon, logging setup, and the single-instance lock. Release builds have no console window. |
| `src/app.rs` | The main window: app state, background jobs, the sidebar with Apply, the Mods page and Settings. |
| `src/app/setup.rs` | The first-run setup: find TF2, check the launch option, then offer to import what's in `tf/custom`. |
| `src/app/launch.rs` | TF2's preload launch option: the check, the Copy button and Do it for me. Used by setup and Settings. |
| `src/app/competitive.rs` | The Competitive tab: the master switch, which mods it keeps, and what the leagues allow. |
| `src/app/profiles.rs` | The profile picker above Apply, the empty-profile view, and the dialog that brings mods in from other profiles. |
| `src/app/particle_picker.rs` | The Particles tab: clashes first, then a card per type that opens into a choice per effect, Reset, and an Advanced section (stock effects a mod leaves out, other files). |
| `src/app/logs.rs` | The logger behind developer mode: the Logs tab and `fastload.log`. Also crash handling: `crash.log` and the crash message box. |
| `src/app/updates.rs` | The update pop-up at startup and Settings → Updates. |
| `src/app/style.rs` | Theme colours, plus the custom widgets: toggle, cards, buttons, menus, the Apply button with its spinner, and the icon font. |
| `src/steam.rs` | Reads and edits TF2's launch options in Steam's `localconfig.vdf` (Steam must be closed to edit it). |
| `src/tf2.rs` | Finding and validating the TF2 install (Steam libraries, then common paths), and whether TF2 is running. |
| `src/update.rs` | Asks GitHub's releases API for a version newer than `CARGO_PKG_VERSION`. |
| `src/mods/mod.rs` | The mod library: adding, ordering, enabling, renaming, particle selections, `library.json`. |
| `src/mods/import.rs` | Turns a folder, `.zip`, `.rar`, `.7z` or `.vpk` into mods. The slow part runs off the UI thread. |
| `src/mods/profiles.rs` | Profiles: separate mod lists. `Library::mods` is the active profile's; mods only other profiles have wait in `others`, and their files are shared. There's always one profile, and the active one follows every save. |
| `src/mods/competitive.rs` | Competitive mode: which mods the leagues allow, the switch, and its fingerprint. With it on, Apply (`run_competitive` in `build.rs`) writes a plain VPK of the kept mods and puts TF2's own files back, with no casual tricks. |
| `src/mods/build.rs` | Conflicts between mods, and building the enabled mods into `tf/custom/_fastload_dir.vpk`. |
| `src/mods/particles.rs` | Particle previews and per-effect choices used by Apply and the Particles tab. Sends each effect back to the stock collection it lives in. |
| `src/mods/particle_map.rs` | Which stock collection each effect lives in, read from the installed TF2's own particle files. |
| `src/mods/patcher.rs` | Writes files that fit over TF2's own copies inside `tf2_misc` (never the signed `tf2_misc_dir.vpk`), backs up the originals, puts them back, and notices when Steam did. Stock is whatever matches the CRCs in `tf2_misc_dir.vpk`. |
| `src/mods/relocate.rs` | Casual: moves what the mods' models use (their VMTs, and the textures and includes those use) under `materials/console/`, points the models and every mod VMT there, and writes skybox VMTs that use those copies, for the `_hdr` faces too and, with Settings → Skyboxes on, for every sky. |
| `src/mods/sound_remap.rs` | Casual: moves custom sounds under `sound/misc/` and rewrites every sound script that names them, the mod's own and TF2's (all the sound manifests list, plus `*sound*` scripts and map level sounds). When mods change the same sound entry (one by replacing the file it plays, one by redefining it), the higher mod's version goes into every copy, since TF2 keeps the first copy it reads. |
| `src/mods/vgui.rs` | Casual: the main-menu preload panel. The enabled mods' materials, plus the rest of `tf/custom` picked by cueki's preload groups, plus cueki's stock list of TF2's own HUD icons, minus cueki's list of materials that misbehave. |
| `src/mods/gameinfo.rs` | Casual: patches `gameinfo.txt`, with a backup. |
| `src/mods/preload.rs` | Registers merged particle collections in TF2's particle manifest. |
| `src/mods/autoload.rs` | Casual: `cfg/fastload_preload.cfg` in Fastload's VPK, which the `+exec fastload_preload.cfg` launch option runs to preload at startup: it loads `itemtest` and, when there are map models to load, runs `quickprecache`'s script there. |
| `src/mods/quickprecache.rs` | Casual: include-only models that chain the mods' map props and pickups (QuickPrecache-style), so TF2 keeps them loaded on Valve servers, plus `scripts/vscripts/fastload_precache.nut`, which precaches the same models at startup so their meshes load too (the chain alone only loads headers). |
| `src/mods/valve_rc.rs` | When any mod (enabled, or anywhere in `tf/custom`) has a `cfg/valve.rc`, writes Fastload's own into its VPK: TF2 runs only the first one it finds, so Fastload's runs the others' lines once each, then `stuffcmds` (the launch options, and so the preload) if none had it. |
| `src/mods/scan.rs` | Finds unmanaged mods in `tf/custom`, and which names are left alone. |
| `src/mods/originals.rs` | Moves imported originals out of `tf/custom` into a backup on Apply, and restores them. |
| `src/check/` | The compatibility checker: missing textures and materials, broken models, wrong paths, and files nothing uses. A file is unused only if nothing in the mods or in TF2's own files (its materials, models, particles, scripts and `items_game.txt`, read once when needed) names it. `vmt.rs` and `mdl.rs` are minimal parsers. |
| `src/pcf/` | Reads, merges and writes binary DMX v2 particle files (`.pcf`). `compact.rs` shrinks them losslessly: unread names, engine defaults and duplicate operators go. |
| `src/mdl/` | Writes version 48 `.mdl` files that only include other models (`$includemodel`), matching studiomdl's output. `testdata/` holds studiomdl's own output to compare against. |
| `src/vpk/` | Reads (v1 and v2, split or single) and writes (v2, matching Valve's `vpk.exe`) VPK archives. |
| `src/logo.rs` | The logo as shapes, rasterized for the window icon and setup screen. |
| `examples/vpk.rs` | A developer CLI for inspecting and building VPKs. |
| `examples/logo.rs` | Regenerates `assets/logo.svg`, `assets/icon.ico` and the PNG from `src/logo.rs`. |
| `build.rs`, `assets/fastload.rc` | Embed the icon in the exe on Windows. |
| `assets/icons.ttf`, `assets/subset_icons.py` | The Font Awesome Free icons the app uses (renamed "Fastload Icons", as its licence asks, `assets/icons-LICENSE.txt`), and the script that cuts them from Font Awesome's `fa-solid-900.woff2`. |
| `.github/workflows/ci.yml` | Clippy with `-D warnings`, tests, a release build, and a GitHub release for `v*` tags. |

Tests sit next to the code (`tests.rs` in each module folder, or a `tests`
module at the bottom of a file).

### Where Fastload keeps data

Everything lives in `%APPDATA%\Fastload`, never next to the exe:

- `library\library.json` and `library\mods\<id>\`: the user's mods (every
  profile's), their selections, the profiles (each one's mods, order and
  switches) and the competitive switch.
- `tf-custom-backups\<unix time>\`: originals moved out of `tf/custom`.
- `tf2-backup\<path in the VPK>`: TF2's own files Apply wrote over inside
  `tf2_misc`, for example `tf2-backup\particles\crit.pcf`. A file is here
  only while it's patched. Settings → Put TF2's files back writes them all
  back.
- `gameinfo-backup\gameinfo.txt`: TF2's own `gameinfo.txt`.
- `fastload.log`: written only while developer mode is on.
- `crash.log`: the recent log, saved whenever Fastload panics, developer mode
  or not.
- `fastload.lock`: held while Fastload is open, so only one runs per library
  (`single_instance` in `src/main.rs`).
- eframe's settings storage holds `Settings` in `src/app.rs`.

## Rules for the code

### Logging

Log what Fastload does with the `log` macros. They show in the Logs tab
(Settings → Developer mode) and in `fastload.log`.

- `log::info!`: things the user did or would care about, such as adding a
  mod, applying, TF2 starting or closing, or an update being found.
- `log::debug!`: detail for debugging, such as job start and finish with
  timings, what an import contained, or check results.
- `log::warn!` and `log::error!`: anything that failed or was skipped. Use
  them even when the failure is silent in the UI, like an offline update
  check.
- `Status::ok` and `Status::error` in `src/app.rs` log their message already,
  so don't log the same text twice.
- New background work logs when it starts and when it finishes, with how
  long it took.
- Never log secrets or tokens. Paths are fine.

### UI text and behaviour

- Plain language, written for a TF2 player rather than a developer.
- No `...` or `…` in buttons. Progress labels like "Adding 3 items…" are fine.
- Get singular and plural right ("1 mod", "2 mods"), and say "Couldn't find
  any mods" rather than "Found 0 mods".
- A disabled control says why on hover, for example Apply's "Close TF2 to
  apply".
- Destructive actions confirm in place. For example, Remove becomes "Are you
  sure?" for 3 seconds.
- egui's default fonts lack many symbols (`⏶⏷⬆⬇→` render as boxes). Use
  `style::Icon`, drawn from the Font Awesome subset in `assets/icons.ttf`.
  To add an icon, rerun `assets/subset_icons.py` with every codepoint
  (`Icon::glyph` lists them), then add it to `Icon` and `Icon::ALL`; the test
  `the_icon_font_has_every_icon` catches a missing glyph. Keep the subset
  small: only icons the app draws go in.
- Use the helpers in `style.rs` (`primary_button`, `secondary_button`,
  `card`, `section`, `toggle`, `icon_button`, and `menu_item`,
  `menu_heading`, `menu_separator` and `toggle_chip` in menus, and
  `apply_button` with `ApplyState`) so everything looks the same.
- Messages above the profile picker are for errors and warnings only. What
  Apply did goes to the log.
- Reorder mod cards by dragging the whole card. Don't add grip handles or
  arrow buttons.

### What Fastload manages

- HUDs are ignored completely: no import, and scans don't list them.
- `is_left_alone` in `src/mods/scan.rs` decides what in `tf/custom` is never
  touched. That covers the `workshop` folder, `readme.txt`,
  `_VenomCrosshairsConfig`, anything with "comfig" in its name, dotfiles,
  Fastload's own output, and `.cache` files.
- `sound.cache` and other `.cache` files are stripped from imported mods,
  because TF2 regenerates them.

### Threads

- Never block the UI thread on disk or network work. Spawn a thread, send the
  result over an `mpsc` channel, call `ctx.request_repaint()`, and poll it in
  `ui()`.
- `FastloadApp::job` is the one slot for work that must block Apply (import,
  build, Put TF2's files back, Restore originals). Other background work gets
  its own slot so it doesn't flash the Apply area: particle reads,
  compatibility checks, tf/custom scans, backup deletes and the update check
  each have one.
- Release builds unwind on panic, so a bug in background work doesn't close
  the window. A thread that panics drops its sender without answering: poll
  with `answer` in `src/app.rs` (or handle `TryRecvError::Disconnected`) so
  the slot clears and shows `logs::crash_note()`, rather than waiting
  forever. A panic on the UI thread shows a message box and closes.

### egui

The project uses eframe/egui 0.37. The API differs from older examples you may
know:

- `App::ui(&mut self, ui, frame)`
- `egui::Panel::left/top/bottom(..).show(ui, ..)`
- `CentralPanel::default().show(ui, ..)`
- `Modal`, and `ui.close()` inside menus
- `Id::unique` (`Id::new` is deprecated)

### Errors

Use `anyhow` with `.context(..)` so messages read as a sentence. A message the
user sees says what went wrong and, if possible, what to do about it.

## Building, testing, releasing

```powershell
cargo clippy --all-targets -- -D warnings   # must be clean; CI fails otherwise
cargo test                                  # unit tests
cargo test -- --ignored                     # also uses this machine's TF2 install and GitHub
cargo build --release                       # target/release/fastload.exe
```

Developer tools:

```powershell
cargo run --release --example vpk -- list    <file.vpk>
cargo run --release --example vpk -- verify  <file.vpk>
cargo run --release --example vpk -- extract <file.vpk> <out dir> [path prefix]
cargo run --release --example vpk -- pack    <src dir> <out.vpk>
cargo run --release --example vpk -- pack    <src dir> <out_dir.vpk> [archive MB]
cargo run --example logo   # after changing src/logo.rs: regenerates assets/logo.svg, logo.png, icon.ico
```

`assets/subset_icons.py` needs Python's `fonttools` and `brotli`.

- The toolchain is stable Rust. Both `x86_64-pc-windows-gnu` (needs MinGW's
  `gcc` on PATH, for `ring`) and MSVC work.
- If the release build fails with "Access is denied", Fastload is still
  running. Close it first.
- **Never apply against a real TF2 install while testing.** Point Fastload
  somewhere else instead:
  - `FASTLOAD_TF2`: a fake or copied TF2 folder (a `tf` folder holding
    `gameinfo.txt` and `tf2_misc_dir.vpk` is enough).
  - `FASTLOAD_LIBRARY`: a throwaway mod library.
  - `FASTLOAD_SETTINGS`: a throwaway settings folder, so the first-run setup
    shows again. The backups of TF2's own files (`tf2-backup`,
    `gameinfo-backup`) go there too.
  - `FASTLOAD_STEAM`: a fake Steam folder (`userdata/<n>/config/localconfig.vdf`)
    for the launch option check. With it set, Do it for me edits that file and
    leaves the real Steam running. Never test Do it for me without it.
- Don't run `cargo fmt` across the whole crate. Not every file is
  rustfmt-formatted, and a crate-wide format buries real changes in noise.
  Format only the files you're working on.
- Don't change `version` in `Cargo.toml` as part of other work. It changes
  only when the owner releases, as the first step below.
- To release:
  1. Bump `version` in `Cargo.toml`.
  2. Commit, then tag `vX.Y.Z`.
  3. Push the tag.

  CI checks that the tag matches `Cargo.toml` (a mismatch fails the build
  before anything is published), builds the exe, and publishes the GitHub
  release with `fastload.exe.sha256` next to it. The in-app update check
  compares that tag with the running version, which is why they must match.
  The check only works once the repository is public.

## Working in this repo

- Commit only the files you changed, by explicit path. Never sweep someone
  else's uncommitted work into your commit.
- Commit messages: a short summary line, then a paragraph on what changed and
  why.
- Keep the README in step when user-facing behaviour changes.
- Ask the owner before adding a dependency that pulls in a runtime file, a
  C library you'd have to ship, or a background service. Goal 1 comes first.
