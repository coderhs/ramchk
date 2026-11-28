#!/bin/sh
# Build and install ramchk from source.
#
#   From a clone:   ./install.sh
#   One-liner:      curl -fsSL https://raw.githubusercontent.com/coderhs/ramchk/master/install.sh | sh
#
# Options (env vars):
#   PREFIX=/usr/local   install to $PREFIX/bin (default: ~/.local/bin)
#   REF=v0.1.0          branch or tag to build when not run from a clone (default: master)
set -eu

REPO_URL="https://github.com/coderhs/ramchk.git"
REF="${REF:-master}"
BIN_DIR="${PREFIX:-$HOME/.local}/bin"

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

case "$(uname -s)" in
  Darwin|Linux) ;;
  *) die "ramchk supports macOS and Linux only (found $(uname -s))" ;;
esac

if ! command -v cargo >/dev/null 2>&1; then
  [ -x "$HOME/.cargo/bin/cargo" ] && PATH="$HOME/.cargo/bin:$PATH"
fi
command -v cargo >/dev/null 2>&1 || die "Rust is not installed. Install it from https://rustup.rs and re-run:
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"

# Use the current checkout if we're in one, otherwise fetch the source.
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd || echo "")
if [ -n "$SCRIPT_DIR" ] && [ -f "$SCRIPT_DIR/Cargo.toml" ] && grep -q 'name = "ramchk"' "$SCRIPT_DIR/Cargo.toml"; then
  SRC="$SCRIPT_DIR"
else
  command -v git >/dev/null 2>&1 || die "git is required"
  TMP=$(mktemp -d)
  trap 'rm -rf "$TMP"' EXIT
  say "Fetching ramchk ($REF)"
  git clone --quiet --depth 1 --branch "$REF" "$REPO_URL" "$TMP/ramchk"
  SRC="$TMP/ramchk"
fi

say "Building (release)"
cargo build --release --locked --manifest-path "$SRC/Cargo.toml"

mkdir -p "$BIN_DIR"
if [ -w "$BIN_DIR" ]; then
  install -m 755 "$SRC/target/release/ramchk" "$BIN_DIR/ramchk"
else
  say "$BIN_DIR is not writable, using sudo"
  sudo install -m 755 "$SRC/target/release/ramchk" "$BIN_DIR/ramchk"
fi
say "Installed $BIN_DIR/ramchk ($("$BIN_DIR/ramchk" --version))"

case ":$PATH:" in
  *":$BIN_DIR:"*) say "Run: ramchk" ;;
  *) printf '\n%s is not on your PATH. Add this to your shell profile:\n    export PATH="%s:$PATH"\n' "$BIN_DIR" "$BIN_DIR" ;;
esac
