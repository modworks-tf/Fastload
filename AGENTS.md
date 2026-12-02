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
4. **Safe with the user's files.** TF2's own files are never damaged, Apply
   writes to a temp file first, and anything moved out of `tf/custom` is
   backed up and can be restored.

Windows comes first. Linux paths exist and must keep compiling, but Windows is
what gets tested.

## Where things are

The crate is a library (`src/lib.rs`: everything testable, no UI) plus a
binary (`src/main.rs` and `src/app/`: the egui window).

| Path | What it does |
| --- | --- |
| `src/main.rs` | Entry point: window options, icon, and logging setup. Release builds have no console window. |
| `src/app.rs` | The main window: app state, background jobs, the sidebar with Apply, the Mods page and Settings. |
| `src/app/setup.rs` | The first-run setup: find TF2, check the launch option, then offer to import what's in `tf/custom`. |
| `src/app/launch.rs` | TF2's preload launch option: the check, the Copy button and Do it for me. Used by setup and Settings. |
| `src/app/particle_picker.rs` | The Particles tab: simple and detailed views, picking clash winners, and stock effects a mod leaves out. |
| `src/app/logs.rs` | The logger behind developer mode: the Logs tab and `fastload.log`. |
| `src/app/updates.rs` | The update pop-up at startup and Settings → Updates. |
| `src/app/style.rs` | Theme colours, plus the custom widgets: toggle, cards, buttons, and painter-drawn icons. |
| `src/steam.rs` | Reads and edits TF2's launch options in Steam's `localconfig.vdf` (Steam must be closed to edit it). |
| `src/tf2.rs` | Finding and validating the TF2 install (Steam libraries, then common paths), and whether TF2 is running. |
| `src/update.rs` | Asks GitHub's releases API for a version newer than `CARGO_PKG_VERSION`. |
| `src/mods/mod.rs` | The mod library: adding, ordering, enabling, renaming, particle selections, `library.json`. |
| `src/mods/import.rs` | Turns a folder, `.zip`, `.rar`, `.7z` or `.vpk` into mods. The slow part runs off the UI thread. |
| `src/mods/build.rs` | Conflicts between mods, and building the enabled mods into `tf/custom/_fastload_dir.vpk`. |
| `src/mods/particles.rs` | Particle previews and per-effect choices used by Apply and the Particles tab. |
| `src/mods/preload.rs` | Registers merged particle collections in TF2's particle manifest. |
| `src/mods/scan.rs` | Finds unmanaged mods in `tf/custom`, and which names are left alone. |
| `src/mods/originals.rs` | Moves imported originals out of `tf/custom` into a backup on Apply, and restores them. |
| `src/check/` | The compatibility checker: missing textures and materials, broken models, wrong paths. `vmt.rs` and `mdl.rs` are minimal parsers. |
| `src/pcf/` | Reads, merges and writes binary DMX v2 particle files (`.pcf`). |
| `src/mdl/` | Writes version 48 `.mdl` files that only include other models (`$includemodel`), matching studiomdl's output. `testdata/` holds studiomdl's own output to compare against. |
| `src/vpk/` | Reads (v1 and v2, split or single) and writes (v2, matching Valve's `vpk.exe`) VPK archives. |
| `src/logo.rs` | The logo as shapes, rasterized for the window icon and setup screen. |
| `examples/vpk.rs` | A developer CLI for inspecting and building VPKs. |
| `examples/logo.rs` | Regenerates `assets/logo.svg`, `assets/icon.ico` and the PNG from `src/logo.rs`. |
| `build.rs`, `assets/fastload.rc` | Embed the icon in the exe on Windows. |
| `.github/workflows/ci.yml` | Clippy with `-D warnings`, tests, a release build, and a GitHub release for `v*` tags. |

Tests sit next to the code (`tests.rs` in each module folder, or a `tests`
module at the bottom of a file).

### Where Fastload keeps data

Everything lives in `%APPDATA%\Fastload`, never next to the exe:

- `library\library.json` and `library\mods\<id>\`: the user's mods, their
  order and their selections.
- `tf-custom-backups\<unix time>\`: originals moved out of `tf/custom`.
- `fastload.log`: written only while developer mode is on.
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
- egui's default fonts lack many symbols (`⏶⏷⬆⬇→` render as boxes). Draw
  icons with the painter (`style::Icon`) instead of using glyphs.
- Use the helpers in `style.rs` (`primary_button`, `secondary_button`,
  `card`, `section`, `toggle`, `icon_button`) so everything looks the same.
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
- `FastloadApp::job` is the one slot for work that must block Apply (import
  and build). Other background work gets its own slot so it doesn't flash
  the Apply area: particle reads, compatibility checks and the update check
  each have one.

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
    shows again.
  - `FASTLOAD_STEAM`: a fake Steam folder (`userdata/<n>/config/localconfig.vdf`)
    for the launch option check. With it set, Do it for me edits that file and
    leaves the real Steam running. Never test Do it for me without it.
- Don't run `cargo fmt` across the whole crate. Not every file is
  rustfmt-formatted, and a crate-wide format buries real changes in noise.
  Format only the files you're working on.
- To release:
  1. Bump `version` in `Cargo.toml`.
  2. Commit, then tag `vX.Y.Z`.
  3. Push the tag.

  CI builds the exe and publishes the GitHub release. The in-app update check
  compares that tag with the running version, so the tag and `Cargo.toml`
  must match. The check only works once the repository is public.

## Working in this repo

- Commit only the files you changed, by explicit path. Never sweep someone
  else's uncommitted work into your commit.
- Commit messages: a short summary line, then a paragraph on what changed and
  why.
- Keep the README in step when user-facing behaviour changes.
- Ask the owner before adding a dependency that pulls in a runtime file, a
  C library you'd have to ship, or a background service. Goal 1 comes first.
