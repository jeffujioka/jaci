#!/bin/sh
# senna's own version. With no argument, prints the [package] version of
# ./Cargo.toml. With <version>, writes it into ./Cargo.toml's [package] and
# ./Cargo.lock's senna entry.
set -eu

if [ $# -eq 0 ]; then
  # The [package] table's version, not a dependency's.
  awk -F '"' '/^\[/ { package = $0 == "[package]" } package && /^version *=/ { print $2; exit }' Cargo.toml
  exit 0
fi

awk -v version="$1" '
  /^\[/ { package = $0 == "[package]" }
  package && !done && /^version *=/ { $0 = "version = \"" version "\""; done = 1 }
  { print }
' Cargo.toml > Cargo.toml.tmp
mv Cargo.toml.tmp Cargo.toml

awk -v version="$1" '
  /^\[\[package\]\]/ { senna = 0 }
  $0 == "name = \"senna\"" { senna = 1 }
  senna && /^version = / { $0 = "version = \"" version "\""; senna = 0 }
  { print }
' Cargo.lock > Cargo.lock.tmp
mv Cargo.lock.tmp Cargo.lock
