#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$SCRIPT_DIR/target/release/scewin-linux"

# Parse optional flags passed to the launcher
READONLY=0
CHECK_ONLY=0
EXTRA_ARGS=()
for arg in "$@"; do
    case "$arg" in
        --readonly) READONLY=1 ;;
        --check) CHECK_ONLY=1 ;;
        *) EXTRA_ARGS+=("$arg") ;;
    esac
done

# If launched by double-click without a TTY, re-launch inside a terminal window.
if [ "$CHECK_ONLY" -eq 0 ] && { [ ! -t 0 ] || [ ! -t 1 ]; }; then
    if command -v konsole >/dev/null 2>&1; then
        exec konsole --workdir "$SCRIPT_DIR" -e "$0" "$@"
    elif command -v alacritty >/dev/null 2>&1; then
        exec alacritty --working-directory "$SCRIPT_DIR" -e "$0" "$@"
    elif command -v kitty >/dev/null 2>&1; then
        exec kitty --directory "$SCRIPT_DIR" "$0" "$@"
    elif command -v gnome-terminal >/dev/null 2>&1; then
        exec gnome-terminal --working-directory="$SCRIPT_DIR" -- "$0" "$@"
    elif command -v xfce4-terminal >/dev/null 2>&1; then
        exec xfce4-terminal --working-directory="$SCRIPT_DIR" -x "$0" "$@"
    elif command -v xterm >/dev/null 2>&1; then
        exec xterm -e "$0" "$@"
    else
        echo "No supported terminal emulator found. Please run $0 from a terminal." >&2
        exit 1
    fi
fi

cd "$SCRIPT_DIR"

# Auto-build the release binary if it doesn't exist yet.
if [ ! -x "$BIN" ]; then
    echo "Building scewin-linux (release)..."
    if ! cargo build --release; then
        echo ""
        echo "Build failed. Press Enter to close..."
        read -r _
        exit 1
    fi
fi

# Build default TUI arguments (auto-detect hiidump.bin if present in folder).
TUI_ARGS=(tui --script "$SCRIPT_DIR/nvram.txt")
if [ -f "$SCRIPT_DIR/hiidump.bin" ]; then
    TUI_ARGS+=(--hii "$SCRIPT_DIR/hiidump.bin")
fi
if [ "$READONLY" -eq 1 ]; then
    TUI_ARGS+=(--readonly)
fi
if [ "${#EXTRA_ARGS[@]}" -gt 0 ]; then
    TUI_ARGS+=("${EXTRA_ARGS[@]}")
fi

if [ "$CHECK_ONLY" -eq 1 ]; then
    echo "Launcher OK: $BIN ${TUI_ARGS[*]}"
    exit 0
fi

# Request root privileges for full Export + Import (write) access, with safe read-only fallback.
STATUS=0
if [ "$EUID" -eq 0 ] || [ "$READONLY" -eq 1 ]; then
    "$BIN" "${TUI_ARGS[@]}" || STATUS=$?
else
    echo "scewin-linux: Enter your password for root access (required for Import/Write to UEFI NVRAM),"
    echo "or press Ctrl+C / enter an empty line to launch in Read-Only mode."
    echo ""
    if sudo -v 2>/dev/null; then
        sudo "$BIN" "${TUI_ARGS[@]}" || STATUS=$?
        # Reclaim ownership of user-edited script and backup folder created under sudo
        OWNER="$(id -u):$(id -g)"
        if [ -f "$SCRIPT_DIR/nvram.txt" ] && [ ! -L "$SCRIPT_DIR/nvram.txt" ]; then
            sudo chown -h "$OWNER" "$SCRIPT_DIR/nvram.txt" 2>/dev/null || true
        fi
        if [ -d "$SCRIPT_DIR/scewin-backups" ] && [ ! -L "$SCRIPT_DIR/scewin-backups" ]; then
            sudo chown -hR "$OWNER" "$SCRIPT_DIR/scewin-backups" 2>/dev/null || true
        fi
    else
        echo ""
        echo "Continuing in Read-Only mode (Inspect & Export enabled; Import/Write disabled)..."
        sleep 1
        "$BIN" "${TUI_ARGS[@]}" --readonly || STATUS=$?
    fi
fi

if [ "$STATUS" -ne 0 ]; then
    echo ""
    echo "scewin-linux exited with status $STATUS. Press Enter to close..."
    read -r _
fi
exit "$STATUS"
