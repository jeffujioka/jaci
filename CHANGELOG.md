# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1](https://github.com/jeffujioka/senna/releases/tag/v0.1.1) - 2026-12-10

senna turns an image into 24-bit colour ANSI art and shows it, with your system details, as a banner each time a shell starts. This is its first release on crates.io.

### Install

- Homebrew, on macOS and Linux: `brew install jeffujioka/tap/senna`
- Debian or Ubuntu: download `senna_0.1.1_amd64.deb` or `senna_0.1.1_arm64.deb` from the [release page](https://github.com/jeffujioka/senna/releases/tag/v0.1.1), then `sudo apt install ./senna_0.1.1_<arch>.deb`
- Cargo: `cargo install senna`
- Archives for macOS (Apple silicon and Intel) and Linux (x86_64 and arm64), each with a `.sha256` checksum

### Fixed

- The `.deb` packages now install on any Debian or Ubuntu with glibc 2.17 or newer; 0.1.0's asked for glibc 2.34.
- The README's archive steps check the checksum before unpacking and create `~/.local/bin` before moving `senna` into it.

### Changed

- Every change merged into senna now ships as a pre-release you can try, named `v<next>-rc.<N>`. Stable releases reach crates.io, GitHub and Homebrew together.
