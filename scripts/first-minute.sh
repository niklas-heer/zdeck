#!/bin/sh
# A disposable project for an observed first run. No telemetry or key logging.
set -eu
binary=$(command -v "${1:-zdeck}") || { echo "Build or install zdeck first." >&2; exit 1; }
case "$binary" in /*) ;; *) binary="$PWD/$binary";; esac
command -v make >/dev/null || { echo "This practice project uses make." >&2; exit 1; }
root=$(mktemp -d "${TMPDIR:-/tmp}/zdeck-first.XXXXXXXX")
trap 'rm -rf "$root"' EXIT
trap 'exit 1' HUP INT TERM
mkdir -p "$root/home" "$root/shop/src"
cat > "$root/shop/src/total.sh" <<'SCRIPT'
#!/bin/sh
echo $((2 + 3 + 1))
SCRIPT
cat > "$root/shop/Makefile" <<'MAKE'
## Check whether the receipt adds up
test:
	@actual=$$(sh src/total.sh); \
	if [ "$$actual" != "5" ]; then \
	  echo "src/total.sh:2:1: expected 5, got $$actual"; exit 1; \
	fi; echo "Receipt total correct"
## Print the total
receipt:
	@sh src/total.sh
MAKE
printf '%s\n' '# Shop' '' 'The cart has two items priced at 2 and 3. The receipt should total 5.' > "$root/shop/README.md"
(
    cd "$root/shop"
    printf '%s\n' 'Find the failing test, correct the total and check the result. Exit when done.'
    env -i HOME="$root/home" ZDOTDIR="$root/home" PATH="$PATH" TERM="${TERM:-xterm-256color}" \
        LANG="${LANG:-C}" SHELL="${SHELL:-/bin/bash}" EDITOR="${EDITOR:-vi}" "$binary"
)
