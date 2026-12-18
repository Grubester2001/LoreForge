# Changelog

All notable changes to LoreForge are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Cargo workspace with `loreforge-core` (library) and `loreforge-gui` (desktop app) crates,
  pinned toolchain, and shared lint settings.
- Desktop window with Dark (default), Light, Dark Blue and Gray themes, and Ctrl + scroll-wheel
  zoom.
- App icon embedded in the Windows executable along with version information, set as the
  window icon on every platform, and shipped with a Linux `.desktop` entry.
- Structured logging through `tracing`, configured by `LOREFORGE_LOG`, with automatic redaction
  of sensitive fields.
- Criterion benchmarks for the logging path.
- GitHub Actions CI: format, clippy, docs, and tests plus release builds on Windows x86-64,
  Linux x86-64 and Linux ARM64; benchmark baselines on `main`.
- Dual MIT / Apache-2.0 licensing, README and `.env.example`.
