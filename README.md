# `scewin-linux`

A **clean-room, native Linux** implementation of the UEFI/BIOS NVRAM setup workflow popularized by AMI SCEWIN, enabling inspection and modification of BIOS settings (including hidden options) natively on Linux via `efivarfs` and UEFI HII/IFR parsing, with a full SCEWIN `nvram.txt` & CLI flag translation layer.

> **Legal Notice:** This project is 100% clean-room open-source software and **does not ship, bundle, or vendor any AMI proprietary binaries or drivers** (`SCEWIN_64.exe`, `SCELNX_64`, `amifldrv`, etc.). See [docs/LEGAL.md](docs/LEGAL.md).

## Features

- **Native Linux `efivarfs` Engine**: Reads and writes UEFI NVRAM variables via `/sys/firmware/efi/efivars` with 4-byte attribute preservation, `FS_IMMUTABLE_FL` handling, bounds checking, `--dry-run` diffs, and automatic backup/rollback.
- **Clean-Room UEFI HII / IFR Parser**: Parses UEFI 2.x HII Package Lists, UCS-2 String Tables, and IFR Form Packages (`VarStore`, `VarStoreEfi`, `OneOf`, `Numeric`, `CheckBox`, `String`, `Default`) to discover standard and hidden BIOS settings.
- **100% SCEWIN `nvram.txt` Compatibility**: Parses, validates, diffs, and generates standard SCEWIN `nvram.txt` configuration scripts.
- **Dual CLI + Translation Layer**:
  - Classic SCEWIN slash flags (`/o`, `/i`, `/s`, `/h`, `/ms`, `/qv`, `/lang`)
  - Modern Linux subcommands (`doctor`, `list-vars`, `inspect-hii`, `export`, `diff`, `import`, `get`, `set`, `backup`, `restore`)
  - Optional Bring-Your-Own-Binary (`--backend byob-scelnx --scelnx-bin /path/to/SCELNX_64`) wrapper for users who legally obtained `SCELNX_64` from their OEM.

## Quickstart

**One-click launch (KDE / Linux file manager):** double-click `SCEWIN-Linux.desktop` (or run `./run-scewin.sh`). It automatically builds the release binary if needed, opens a terminal, requests `sudo` for write access (with automatic read-only fallback), and launches the interactive Export/Import TUI.

```bash
cargo build --release

# Launch the interactive terminal screen (Export, Diff, Import, Restore buttons)
./target/release/scewin-linux tui --hii hiidump.bin --script nvram.txt

# Check system UEFI / efivarfs readiness
./target/release/scewin-linux doctor

# List UEFI NVRAM variables
./target/release/scewin-linux list-vars --filter Setup

# Inspect an extracted HII dump
./target/release/scewin-linux inspect-hii hiidump.bin --search "C-states"

# Export current BIOS settings to SCEWIN-compatible nvram.txt
./target/release/scewin-linux export --hii hiidump.bin --out nvram.txt

# Preview changes before writing (safe dry-run)
./target/release/scewin-linux diff --script nvram.txt --hii hiidump.bin

# Apply changes (creates automatic backup before writing; requires root)
sudo ./target/release/scewin-linux import --script nvram.txt --hii hiidump.bin --apply
```

## Legal

- [docs/LEGAL.md](docs/LEGAL.md): Clean-room and copyright policy
