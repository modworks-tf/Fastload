<img src="assets/logo.svg" width="96" alt="Fastload logo">

# Fastload

A TF2 mod preloader that is a single `.exe` and nothing else. No Python, no installer, no folder of support files.

Fastload is a Rust rewrite inspired by [casual-pre-loader](https://github.com/cueki/casual-pre-loader).

## Status

Early. What works today:

- **Finds TF2 by itself.** It asks Steam where its libraries are and looks for TF2 (app 440) in every one, so installs on other drives and in custom library folders are found too. If Steam's config can't be read, it scans the common Steam folders on every drive.
- **Manual fallback.** You can pick the `Team Fortress 2` folder, the `tf` folder or `tf/custom`, and Fastload works out the right one. Your choice is remembered.
- Settings live in `%APPDATA%\Fastload`, so nothing is written next to the exe.
- **VPK reader and writer** (`src/vpk/`). Reads VPK versions 1 and 2, single-file and split (`_dir.vpk` + `_000.vpk`…), checking each file's CRC and the MD5 hashes. Writes version 2 in the same layout and with the same hashes as Valve's `vpk.exe`, either as one file or split into numbered archives. Writes go to a temp file first, so a failed build never leaves a broken VPK in `tf/custom`.

- **Mod management.** Add mods as folders, `.zip` or `.vpk` files (with the buttons or by dropping them on the window). Fastload finds the mod content even inside wrapper folders, and a zip or folder holding several mods becomes several entries. Turn mods on and off, and order them: when two mods change the same file, the one higher in the list wins (particle collections resolve priority per effect), and each mod shows what it replaces or loses. Adding a mod with the same name again updates it in place.
- **Apply to TF2** builds every mod that's on into one VPK, `tf/custom/_fastload_dir.vpk` (plus numbered archives). With nothing on, it removes that VPK again. Fastload never edits TF2's own files, and refuses to build while TF2 has its VPK open, so a build can't end half-done.
- Mods are stored in `%APPDATA%\Fastload\library`, so the originals can be moved or deleted after adding.
- **Compatibility checker** (`src/check/`). Each mod is checked against itself, your other mods and TF2's own files, and shows a summary like "2 problems, 1 warning" that opens to plain-language details. Problems: materials pointing at missing textures, unreadable materials or models, models without their `.vvd`/`.vtx`, model materials that don't exist. Warnings: models, materials, textures and sounds at paths TF2 never uses, content one folder too deep, empty files. Notes: files TF2 doesn't load, like source art. Checks run in the background whenever mods are added, removed or updated, and never change a mod.

**Particle mixing.** Enable your particle packs, then open **Choose particle effects**. Expand a pack's PCF to see the effects it changes relative to your installed TF2 assets. Each checked edit is eligible to win by load order. Disable an edit to use a lower pack's edit or the stock effect. Expand **Other files** to inspect the materials and other assets packaged alongside the particles. Choices are saved in the library and take effect on **Apply to TF2**.

Fastload merges binary DMX v2 particle collections at the same path under `particles/`. Missing stock effects are kept by default. Use **Remove omitted stock effects** for deliberate deletions. Apply reports unresolved child references and unsupported files before replacing the installed VPK. Rendering in TF2 and Casual compatibility are separate from file-format checks.

### Preload particles on local maps

Enter the map names in **Local preload maps**, for example `cp_badlands, cp_granary`, then click **Apply to TF2**. Fastload packs a per-map particle manifest alongside the merged PCFs. TF2 reads the manifest when that map starts. An entry preloads the whole PCF, including stock effects retained in the merge. Clearing the field and applying again removes the generated manifests.

The Apply result reports the number of map manifests and any direct VMT references it could not find in the build, TF2's miscellaneous stock VPK, or loose TF2 files. Other mounted content can also supply a material. For testing, use local maps that allow your mods. Valve Casual support is a separate milestone.

## Building

You need [Rust](https://rustup.rs/) (stable).

```sh
cargo build --release
```

The exe ends up at `target/release/fastload.exe`. It only depends on DLLs that ship with Windows.

```sh
cargo test                 # unit tests
cargo test -- --ignored    # also tests against the TF2 install on this machine:
                           # detection, reading tf2_misc_dir.vpk, and
                           # cross-checking VPKs with TF2's bin/x64/vpk.exe
```

### Testing without touching your real setup

Two environment variables point Fastload somewhere else:

- `FASTLOAD_LIBRARY`: the mod library folder (default `%APPDATA%\Fastload\library`).
- `FASTLOAD_TF2`: the TF2 folder to use instead of the detected one. Point it at a copy, for example a folder with a `tf` subfolder holding `gameinfo.txt` and `tf2_misc_dir.vpk`.

```powershell
$env:FASTLOAD_LIBRARY = "$env:TEMP\fastload-test\library"
$env:FASTLOAD_TF2 = "$env:TEMP\fastload-test\Team Fortress 2"
.\target\release\fastload.exe
```

### VPK developer tool

`examples/vpk.rs` is a small command-line tool for poking at VPKs with Fastload's code. It isn't part of the app.

```sh
cargo run --release --example vpk -- list    <file.vpk>
cargo run --release --example vpk -- verify  <file.vpk>
cargo run --release --example vpk -- extract <file.vpk> <out dir> [path prefix]
cargo run --release --example vpk -- pack    <src dir> <out.vpk>
cargo run --release --example vpk -- pack    <src dir> <out_dir.vpk> [archive MB]
```

### Logo

The logo is defined as shapes in `src/logo.rs`. The app draws its window icon from them, and this regenerates `assets/logo.svg`, `assets/logo.png` and `assets/icon.ico` (the exe's icon) after a change:

```sh
cargo run --example logo
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
