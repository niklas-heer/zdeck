#!/bin/sh
set -eu

target=${1:-}
case "$target" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu|x86_64-apple-darwin|aarch64-apple-darwin) ;;
  *)
    printf 'usage: %s <supported-rust-target>\n' "$0" >&2
    exit 2
    ;;
esac

project_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
version=$(awk '
  /^\[workspace\.package\]$/ { package = 1; next }
  /^\[/ { package = 0 }
  package && /^version = "/ {
    value = $0
    sub(/^version = "/, "", value)
    sub(/".*$/, "", value)
    print value
    exit
  }
' "$project_dir/Cargo.toml")

if [ -z "$version" ]; then
  printf '%s\n' 'Could not read workspace.package.version from Cargo.toml' >&2
  exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$project_dir/target}"
binary="$target_dir/$target/release/zdeck"
if [ ! -x "$binary" ]; then
  printf 'Release binary is missing or not executable: %s\n' "$binary" >&2
  exit 1
fi

archive_name="zdeck-v${version}-${target}"
dist_dir="$project_dir/dist"
stage_dir=$(mktemp -d "${TMPDIR:-/tmp}/zdeck-package.XXXXXX")
smoke_dir=$(mktemp -d "${TMPDIR:-/tmp}/zdeck-release-smoke.XXXXXX")
trap 'rm -rf "$stage_dir" "$smoke_dir"' EXIT HUP INT TERM

mkdir -p "$dist_dir" "$stage_dir/$archive_name"
cp "$binary" "$stage_dir/$archive_name/zdeck"
cp "$project_dir/README.md" "$project_dir/LICENSE" "$stage_dir/$archive_name/"
chmod 755 "$stage_dir/$archive_name/zdeck"

COPYFILE_DISABLE=1 tar -czf "$dist_dir/$archive_name.tar.gz" -C "$stage_dir" "$archive_name"
tar -xzf "$dist_dir/$archive_name.tar.gz" -C "$smoke_dir"

extracted="$smoke_dir/$archive_name/zdeck"
"$extracted" --help >/dev/null
test "$("$extracted" --version)" = "zdeck $version"
themes_out=$("$extracted" themes)
printf '%s\n' "$themes_out" | grep -q 'tokyo-night'
doctor_out=$("$extracted" doctor --json)
printf '%s\n' "$doctor_out" | grep -q '"healthy":true'
printf '%s\n' "$doctor_out" | grep -q '"checks"'

printf 'Packaged and verified %s\n' "$dist_dir/$archive_name.tar.gz"
