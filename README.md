# Fastload

A TF2 mod preloader that is a single `.exe` and nothing else. No Python, no installer, no folder of support files.

Fastload is a Rust rewrite inspired by [casual-pre-loader](https://github.com/cueki/casual-pre-loader).

## Status

Early. What works today:

- **Finds TF2 by itself.** It asks Steam where its libraries are and looks for TF2 (app 440) in every one, so installs on other drives and in custom library folders are found too. If Steam's config can't be read, it scans the common Steam folders on every drive.
- **Manual fallback.** You can pick the `Team Fortress 2` folder, the `tf` folder or `tf/custom`, and Fastload works out the right one. Your choice is remembered.
- Settings live in `%APPDATA%\Fastload`, so nothing is written next to the exe.

Coming next: mod management, particle (PCF) merging and building the custom VPK.

## Building

You need [Rust](https://rustup.rs/) (stable).

```sh
cargo build --release
```

The exe ends up at `target/release/fastload.exe`. It only depends on DLLs that ship with Windows.

```sh
cargo test                 # unit tests
cargo test -- --ignored    # also checks detection against the TF2 install on this machine
```

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
