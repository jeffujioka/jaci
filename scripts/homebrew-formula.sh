#!/bin/sh
# Prints the Homebrew formula for the senna release <tag>, its archives'
# checksums read from the `.sha256` files in <sha256-dir>.
#
# Usage: scripts/homebrew-formula.sh <tag> <sha256-dir>
set -eu

if [ "$#" -ne 2 ]; then
  echo "usage: $0 <tag> <sha256-dir>" >&2
  exit 2
fi
tag=$1
dir=$2
repo=https://github.com/jeffujioka/senna
manifest="$(dirname "$0")/../Cargo.toml"

desc=$(sed -n 's/^description = "\(.*\)"$/\1/p' "$manifest" | head -n 1)
if [ -z "$desc" ]; then
  echo "no description in $manifest" >&2
  exit 1
fi

# The url and sha256 lines of <target>'s archive.
archive() {
  name="senna-$tag-$1.tar.gz"
  file="$dir/$name.sha256"
  if [ ! -f "$file" ]; then
    echo "missing checksum file $file" >&2
    exit 1
  fi
  read -r sum _ < "$file" || true
  case $sum in
    *[!0-9a-f]* | "") sum=bad ;;
  esac
  if [ "${#sum}" -ne 64 ]; then
    echo "$file does not start with a SHA-256 checksum" >&2
    exit 1
  fi
  printf '      url "%s"\n      sha256 "%s"\n' "$repo/releases/download/$tag/$name" "$sum"
}

# Each archive's lines first, so a missing checksum prints no formula.
mac_arm=$(archive aarch64-apple-darwin)
mac_intel=$(archive x86_64-apple-darwin)
linux_arm=$(archive aarch64-unknown-linux-gnu)
linux_intel=$(archive x86_64-unknown-linux-gnu)

cat <<FORMULA
class Senna < Formula
  desc "$desc"
  homepage "$repo"
  version "${tag#v}"
  license "MIT"

  on_macos do
    on_arm do
$mac_arm
    end
    on_intel do
$mac_intel
    end
  end

  on_linux do
    on_arm do
$linux_arm
    end
    on_intel do
$linux_intel
    end
  end

  def install
    bin.install "senna"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/senna --version")
  end
end
FORMULA
