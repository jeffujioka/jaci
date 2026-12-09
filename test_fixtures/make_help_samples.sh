#!/bin/sh
# Writes the ascii style samples that `senna encode --help` and `senna init --help`
# show, src/help_samples/<style>.ansi, from test_fixtures/help-sample.png.
# Run from the repository root after a change to the ascii renderer:
#   sh test_fixtures/make_help_samples.sh
# An empty config folder keeps your own config's keys out of the samples.
set -eu
config=$(mktemp -d)
trap 'rm -rf "$config"' EXIT
cargo build --quiet
mkdir -p src/help_samples
for style in plain bright dense tinted; do
    XDG_CONFIG_HOME="$config" HOME="$config" target/debug/senna encode \
        test_fixtures/help-sample.png -o "src/help_samples/$style.ansi" \
        -m ascii --ascii-style "$style" -w 80
done
