<img src="assets/logo.svg" width="96" alt="Fastload logo">

# Fastload

A Team Fortress 2 mod manager that is a single `.exe` and nothing else. No
installer, no Python, no folder of support files.

## What it does

- **Finds TF2 by itself.** It asks Steam where its libraries are and looks for
  TF2 in each one, so installs on other drives are found too. If that fails,
  it checks the usual Steam folders on every drive, and you can always pick
  the folder yourself.
- **First-run setup.** It finds TF2, checks that TF2's Steam launch options
  include `+exec fastload_preload.cfg` (with a Copy button and steps if not,
  or **Do it for me**, which closes Steam, adds it and starts Steam again),
  then offers to import the mods already in `tf/custom`.
- **Manages your mods.** Add `.zip`, `.rar`, `.7z` or `.vpk` files with the
  Add mods button (pick as many as you like), or drop them or mod folders on
  the window. Fastload finds the mod inside wrapper folders, and an archive
  holding several mods becomes several entries. You can:
  - turn mods on and off
  - drag them into order (higher in the list wins when two mods change the
    same file)
  - rename or remove them
  - search the list, or filter it to mods that overlap or have problems

  Each mod is labelled by what it changes (models, sounds, particles,
  lightmaps and so on). HUDs aren't managed: they stay in `tf/custom`.
- **Apply.** Apply builds every mod that's on into one VPK,
  `tf/custom/_fastload_dir.vpk`. Mods imported from `tf/custom` are moved out
  into a backup so they don't load twice, and **Settings → Restore originals**
  puts them back. Apply is greyed out while TF2 is running.
- **Particles.** Fastload merges the effects from all your particle mods into
  one set. The Particles tab shows where mods clash and lets you pick which
  mod wins each effect. The simple view works by group (explosions, fire,
  unusual effects and so on); the detailed view works effect by effect.
- **Compatibility checker.** Each mod is checked against your other mods and
  TF2's own files. You get a short summary that opens to plain-language
  details: missing textures, broken models, files at paths TF2 never loads,
  and so on. Right-click a mod to fix what can be fixed, like removing
  textures nothing uses or moving files out of a doubled folder.
- **Update check.** At startup Fastload tells you when a new version is out.
  **Settings → Updates** checks on demand.
- **Developer mode.** **Settings → Developer mode** adds a Logs tab showing
  what Fastload is doing, and writes the same lines to `fastload.log`.

Everything Fastload keeps (your mods, backups, settings, the log) is in
`%APPDATA%\Fastload`. Nothing is written next to the exe.

### Launching TF2 with your mods

Click **Apply**, then launch TF2 normally from Steam. You can close Fastload
after applying. Apply again whenever you change your mods, and after a TF2
update.

## Building

You need [Rust](https://rustup.rs/) (stable).

```sh
cargo build --release
```

The exe ends up at `target/release/fastload.exe`. It only depends on DLLs that
ship with Windows.

```sh
cargo clippy --all-targets -- -D warnings   # CI requires this to be clean
cargo test                                  # unit tests
cargo test -- --ignored                     # also uses this machine's TF2 install and GitHub
```

### Testing without touching your real setup

Three environment variables point Fastload somewhere else:

- `FASTLOAD_TF2`: the TF2 folder to use instead of the detected one. A folder
  with a `tf` subfolder holding `gameinfo.txt` and `tf2_misc_dir.vpk` is
  enough.
- `FASTLOAD_LIBRARY`: the mod library folder (default
  `%APPDATA%\Fastload\library`).
- `FASTLOAD_SETTINGS`: the settings folder, so the first-run setup shows again.

```powershell
$env:FASTLOAD_TF2 = "$env:TEMP\fastload-test\Team Fortress 2"
$env:FASTLOAD_LIBRARY = "$env:TEMP\fastload-test\library"
$env:FASTLOAD_SETTINGS = "$env:TEMP\fastload-test\settings"
.\target\release\fastload.exe
```

### Releasing

1. Bump `version` in `Cargo.toml` and commit.
2. Tag the commit `vX.Y.Z` and push the tag.

CI builds the exe and publishes it as a GitHub release, which the in-app
update check picks up.

### Developer tools

`examples/vpk.rs` is a small command-line tool for poking at VPKs with
Fastload's code:

```sh
cargo run --release --example vpk -- list    <file.vpk>
cargo run --release --example vpk -- verify  <file.vpk>
cargo run --release --example vpk -- extract <file.vpk> <out dir> [path prefix]
cargo run --release --example vpk -- pack    <src dir> <out.vpk>
cargo run --release --example vpk -- pack    <src dir> <out_dir.vpk> [archive MB]
```

The logo is drawn from shapes in `src/logo.rs`. After changing it, regenerate
`assets/logo.svg`, `assets/logo.png` and `assets/icon.ico` (the exe's icon)
with:

```sh
cargo run --example logo
```

For contributors and AI agents, [AGENTS.md](AGENTS.md) explains how the project
is laid out and the rules it follows.
