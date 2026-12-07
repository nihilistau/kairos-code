#!/usr/bin/env sh
# Builds kc from this checkout and installs it into $PREFIX/bin (default: ~/.kairos-code/bin, or
# $KC_HOME/bin). Needs Rust (https://rustup.rs). The model profiles are built into kc; your own go in
# $PREFIX/profiles. Run it again after `git pull` to update.
set -eu

PREFIX="${1:-${KC_HOME:-$HOME/.kairos-code}}"
SRC="$(cd "$(dirname "$0")" && pwd)"

if ! command -v cargo >/dev/null 2>&1; then
    echo "kc is built from source with Rust. Install it from https://rustup.rs, open a new shell, and run this again." >&2
    exit 1
fi

cargo install --locked --force --path "$SRC/crates/kc-cli" --root "$PREFIX"
mkdir -p "$PREFIX/profiles"

"$PREFIX/bin/kc" --version
echo
"$PREFIX/bin/kc" profiles
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) printf '\nAdd kc to your PATH, e.g. in ~/.profile:\n  export PATH="%s/bin:$PATH"\n' "$PREFIX" ;;
esac
