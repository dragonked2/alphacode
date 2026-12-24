#!/usr/bin/env bash
# uninstall.sh — remove Alphacode installed by install.sh
#
# Fail-safe by design:
#   * --help prints this help and deletes NOTHING.
#   * --dry-run lists exactly what would be removed and deletes NOTHING.
#   * User data (~/.alphacode, ~/.config/alphacode) is KEPT by default;
#     deleting it requires the explicit --purge opt-in.
#   * Interactive runs ask for confirmation before deleting anything.
#     Non-interactive runs refuse unless --yes (or --purge, which is itself
#     an explicit deletion request) is given.
#   * ALPHACODE_HOME sandboxes everything: only paths inside it are touched,
#     never the real ~/.config/alphacode, shell startup files, or symlinks.
set -euo pipefail

DRY_RUN=""
ASSUME_YES=""
PURGE=""
KEEP_PATH=""

usage() {
  cat <<'USAGE'
uninstall.sh — remove Alphacode (Linux, macOS and Termux).

By default this removes the alphacode binary, its GUI sibling, the PATH
block the installer added to your shell startup files, and any installer
symlink — and KEEPS your data (~/.alphacode and ~/.config/alphacode) so a
reinstall picks up where you left off.

Flags:
  --purge       Also delete user data (~/.alphacode, ~/.config/alphacode).
                This is permanent and cannot be undone.
  --keep-data   Keep user data (the default; accepted for clarity).
  --keep-path   Leave shell startup files and symlinks alone.
  --dry-run     List what would be removed; delete nothing.
  -y, --yes     Do not prompt for confirmation (required when stdin is
                not a terminal, unless --purge is given).
  -h, --help    Show this help and exit without deleting anything.

Environment:
  ALPHACODE_HOME=<dir>         Sandbox: only remove paths inside <dir>
                               (binary in <dir>/bin, data is <dir> itself).
  ALPHACODE_INSTALL_DIR=<dir>  Binary directory of a custom install.
  ALPHACODE_BIN_DIR=<dir>      Binary directory (overrides prefix).
  ALPHACODE_PREFIX=<dir>       Install prefix (default: ~/.local).
  ALPHACODE_LINK_DIR=<dir>     Directory holding the installer symlink.
USAGE
}

while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --dry-run) DRY_RUN=1; shift ;;
    -y|--yes) ASSUME_YES=1; shift ;;
    --purge) PURGE=1; shift ;;
    --keep-data) PURGE=""; shift ;;
    --keep-path) KEEP_PATH=1; shift ;;
    *) echo "uninstall.sh: unknown flag: $1 (try --help); nothing deleted." >&2; exit 2 ;;
  esac
done

# --- Determine paths (mirrors install.sh and the Rust storage layout) ---
SANDBOXED=""
CUSTOM_BIN=""
if [ -n "${ALPHACODE_HOME:-}" ]; then
  SANDBOXED=1
  BIN_DIR="$ALPHACODE_HOME/bin"
  DATA_DIRS=("$ALPHACODE_HOME")
elif [ -n "${ALPHACODE_INSTALL_DIR:-}" ]; then
  CUSTOM_BIN=1
  BIN_DIR="$ALPHACODE_INSTALL_DIR"
  DATA_DIRS=("$HOME/.alphacode" "${XDG_CONFIG_HOME:-$HOME/.config}/alphacode")
elif [ -n "${ALPHACODE_BIN_DIR:-}" ]; then
  CUSTOM_BIN=1
  BIN_DIR="$ALPHACODE_BIN_DIR"
  DATA_DIRS=("$HOME/.alphacode" "${XDG_CONFIG_HOME:-$HOME/.config}/alphacode")
else
  BIN_DIR="${ALPHACODE_PREFIX:-$HOME/.local}/bin"
  DATA_DIRS=("$HOME/.alphacode" "${XDG_CONFIG_HOME:-$HOME/.config}/alphacode")
fi

# Refuse to ever purge a directory that is plainly not an alphacode data dir.
for d in "${DATA_DIRS[@]}"; do
  case "$d" in
    ""|"/"|"$HOME"|"$HOME/")
      echo "uninstall.sh: refusing to treat '$d' as an alphacode data directory; nothing deleted." >&2
      exit 2 ;;
  esac
done

# Binary candidates. A custom/sandboxed location means ONLY that location:
# never reach into the real install from a sandboxed invocation.
BIN_CANDIDATES=("$BIN_DIR/alphacode" "$BIN_DIR/AlphaCode.Desktop")
if [ -z "$SANDBOXED" ] && [ -z "$CUSTOM_BIN" ]; then
  BIN_CANDIDATES+=("$HOME/.local/bin/alphacode.exe" "/usr/local/bin/alphacode")
fi

# Shell startup files the installer may have edited (existing files only).
RC_FILES=()
if [ -z "$SANDBOXED" ] && [ -z "$KEEP_PATH" ]; then
  zdot="${ZDOTDIR:-$HOME}"
  xdg="${XDG_CONFIG_HOME:-$HOME/.config}"
  for f in "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.profile" \
           "$zdot/.zshrc" "$zdot/.zprofile" "$HOME/.cshrc" "$HOME/.tcshrc" \
           "$xdg/fish/conf.d/alphacode.fish" \
           "$xdg/nushell/env.nu" "$HOME/Library/Application Support/nushell/env.nu"; do
    [ -f "$f" ] && RC_FILES+=("$f")
  done
fi

BLOCK_BEGIN='# >>> alphacode >>>'
BLOCK_END='# <<< alphacode <<<'
LEGACY_MARKER='# added by alphacode install.sh'

# A startup file needs editing only if it carries our block (or legacy line)
# naming this bin dir (absolute or $HOME-relative, as install.sh writes it).
rc_needs_edit() {
  local f="$1" rel=""
  case "$BIN_DIR" in "$HOME"/*) rel="\$HOME/${BIN_DIR#"$HOME"/}" ;; esac
  grep -qF "$BLOCK_BEGIN" "$f" 2>/dev/null || grep -qF "$LEGACY_MARKER" "$f" 2>/dev/null || return 1
  grep -qF "$BIN_DIR" "$f" 2>/dev/null && return 0
  [ -n "$rel" ] && grep -qF "$rel" "$f" 2>/dev/null && return 0
  return 1
}

# Installer symlinks pointing at the binary being removed.
LINK_CANDIDATES=()
if [ -z "$SANDBOXED" ] && [ -z "$KEEP_PATH" ]; then
  for d in "${ALPHACODE_LINK_DIR:-}" /usr/local/bin /opt/homebrew/bin; do
    [ -n "$d" ] || continue
    link="$d/alphacode"
    [ "$link" != "$BIN_DIR/alphacode" ] || continue
    if [ -L "$link" ]; then
      case "$(readlink "$link")" in
        "$BIN_DIR/alphacode"|*/.local/bin/alphacode) LINK_CANDIDATES+=("$link") ;;
      esac
    fi
  done
fi

PLIST=""
if [ -z "$SANDBOXED" ]; then
  PLIST="$HOME/Library/LaunchAgents/com.alphacode.hotkey.plist"
fi

# --- Build the plan ---------------------------------------------------------
PLAN=()
for c in "${BIN_CANDIDATES[@]}"; do
  if [ -e "$c" ] || [ -L "$c" ]; then PLAN+=("remove file: $c"); fi
done
for f in "${RC_FILES[@]+"${RC_FILES[@]}"}"; do
  if rc_needs_edit "$f"; then PLAN+=("remove alphacode PATH block from: $f"); fi
done
for l in "${LINK_CANDIDATES[@]+"${LINK_CANDIDATES[@]}"}"; do
  PLAN+=("remove symlink: $l -> $(readlink "$l")")
done
if [ -n "$PLIST" ] && [ -f "$PLIST" ]; then PLAN+=("remove LaunchAgent: $PLIST"); fi
if [ -n "$PURGE" ]; then
  for d in "${DATA_DIRS[@]}"; do
    [ -d "$d" ] && PLAN+=("PURGE user data directory: $d")
  done
fi

if [ "${#PLAN[@]}" -eq 0 ]; then
  echo "No alphacode install found in the expected locations — nothing to do."
  if [ -z "$PURGE" ]; then
    for d in "${DATA_DIRS[@]}"; do
      [ -d "$d" ] && echo "Kept user data: $d (re-run with --purge to delete it)"
    done
  fi
  exit 0
fi

echo "Alphacode uninstall plan:"
printf '  %s\n' "${PLAN[@]}"
if [ -z "$PURGE" ]; then
  for d in "${DATA_DIRS[@]}"; do
    [ -d "$d" ] && echo "  keep user data: $d (use --purge to delete it)"
  done
fi

if [ -n "$DRY_RUN" ]; then
  echo "Dry run: nothing was deleted."
  exit 0
fi

# --- Confirmation ------------------------------------------------------------
if [ -z "$ASSUME_YES" ] && [ -z "$PURGE" ]; then
  if [ -t 0 ]; then
    printf 'Proceed with the uninstall above? [y/N] '
    read -r reply || reply=""
    case "$reply" in
      y|Y|yes|YES) ;;
      *) echo "Aborted; nothing deleted."; exit 0 ;;
    esac
  else
    echo "uninstall.sh: stdin is not a terminal; refusing to delete without --yes (or --purge). Nothing deleted." >&2
    exit 2
  fi
elif [ -n "$PURGE" ] && [ -z "$ASSUME_YES" ] && [ -t 0 ]; then
  # --purge on a terminal still confirms the irreversible part.
  printf 'This permanently deletes the user data listed above. Proceed? [y/N] '
  read -r reply || reply=""
  case "$reply" in
    y|Y|yes|YES) ;;
    *) echo "Aborted; nothing deleted."; exit 0 ;;
  esac
fi

# --- Execute ------------------------------------------------------------------
remove_path() {
  if [ -e "$1" ] || [ -L "$1" ]; then
    rm -rf "$1" && echo "Removed $1" || echo "Warning: could not remove $1" >&2
  fi
}

for c in "${BIN_CANDIDATES[@]}"; do remove_path "$c"; done

# Strip only our marked block (and legacy marker + its PATH line); every
# other byte of the startup file is preserved.
strip_rc_block() {
  local f="$1" tmp
  tmp="$(mktemp "${TMPDIR:-/tmp}/alphacode-uninstall.XXXXXX")" || return 1
  awk -v b="$BLOCK_BEGIN" -v e="$BLOCK_END" -v legacy="$LEGACY_MARKER" -v bin="$BIN_DIR" '
    $0 == b { skip = 1; next }
    skip && $0 == e { skip = 0; next }
    skip { next }
    index($0, legacy) { drop_next = 1; next }
    drop_next { drop_next = 0; if (index($0, bin) || index($0, "alphacode")) next }
    { print }
  ' "$f" > "$tmp" || { rm -f "$tmp"; return 1; }
  # The fish drop-in file exists only for our block; remove it if now empty.
  if [ ! -s "$tmp" ]; then
    case "$f" in */fish/conf.d/alphacode.fish) rm -f "$tmp" "$f"; echo "Removed $f"; return 0 ;; esac
  fi
  cat "$tmp" > "$f" && echo "Removed alphacode PATH block from $f" \
    || echo "Warning: could not edit $f" >&2
  rm -f "$tmp"
}
for f in "${RC_FILES[@]+"${RC_FILES[@]}"}"; do
  if rc_needs_edit "$f"; then strip_rc_block "$f" || echo "Warning: could not edit $f" >&2; fi
done

for l in "${LINK_CANDIDATES[@]+"${LINK_CANDIDATES[@]}"}"; do
  if rm -f "$l" 2>/dev/null; then
    echo "Removed $l"
  else
    echo "Warning: could not remove symlink $l (try: sudo rm \"$l\")" >&2
  fi
done

if [ -n "$PLIST" ] && [ -f "$PLIST" ]; then
  launchctl unload "$PLIST" 2>/dev/null || true
  remove_path "$PLIST"
fi

if [ -n "$PURGE" ]; then
  for d in "${DATA_DIRS[@]}"; do remove_path "$d"; done
else
  for d in "${DATA_DIRS[@]}"; do
    [ -d "$d" ] && echo "Kept user data: $d"
  done
fi

echo ""
echo "Alphacode has been uninstalled."
