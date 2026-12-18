# LoreForge

LoreForge is a native e-book and audiobook library manager written in Rust, inspired by
[Calibre](https://calibre-ebook.com/). It aims to open existing Calibre libraries, and it treats
audiobooks as first-class books: same library, same metadata, same devices.

**Status:** Phase 0 (foundation). The app opens an empty library window; library features begin in
Phase 1. The roadmap and checklist live in the shared LoreForge Roadmap & Checklist document.

## Platforms

| Platform | Support |
| --- | --- |
| Windows x86-64 | Required, tested in CI |
| Linux x86-64 | Required, tested in CI |
| Linux ARM64 | Target, tested in CI |

## Building

Requires the Rust toolchain pinned in `rust-toolchain.toml` (installed automatically by `rustup`).

On Debian or Ubuntu, install the windowing and font headers first:

```sh
sudo apt-get install libxkbcommon-dev libwayland-dev libfontconfig1-dev
```

Then:

```sh
cargo run -p loreforge-gui            # debug build of the desktop app
cargo build --release -p loreforge-gui # optimized binary: target/release/loreforge(.exe)
```

## Using the app

- **Themes:** View menu: Dark (default), Light, Dark Blue, Gray.
- **Zoom:** Ctrl + scroll wheel, or Ctrl +, Ctrl - and Ctrl 0 to reset.

## Configuration

Copy `.env.example` to `.env` to set local options. `.env` is gitignored and must never hold
committed secrets.

| Variable | Purpose | Default |
| --- | --- | --- |
| `LOREFORGE_LOG` | Log filter in `EnvFilter` syntax, e.g. `debug` or `loreforge_core=trace` | `info` |

Log fields whose names suggest secrets or personal data (password, token, email, ...) are written
as `[REDACTED]`.

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench --workspace
cargo doc --workspace --no-deps --open
```

### Layout

| Path | Contents |
| --- | --- |
| `crates/loreforge-core` | Shared library: services used by every binary (logging today) |
| `apps/loreforge-gui` | Desktop app (`egui`/`eframe`), builds the `loreforge` executable |
| `assets/icons` | App icon: multi-size `.ico` (embedded in the Windows exe) and 256 px PNG |
| `assets/linux` | `.desktop` launcher entry for Linux packaging |

On Linux, install the launcher with the icon named `loreforge`, for example
`assets/icons/loreforge-256.png` to `~/.local/share/icons/hicolor/256x256/apps/loreforge.png`
and `assets/linux/loreforge.desktop` to `~/.local/share/applications/`.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
LoreForge by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
