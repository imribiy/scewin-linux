# `scewin-linux`

A **clean-room, native Linux** implementation of the UEFI/BIOS NVRAM setup workflow popularized by AMI SCEWIN, enabling inspection and modification of BIOS settings (including hidden options) natively on Linux via `efivarfs` and UEFI HII/IFR parsing, with a SCEWIN `nvram.txt` and CLI flag translation layer.

> **Legal Notice:** This project is 100% clean-room open-source software and **does not ship, bundle, or vendor any AMI proprietary binaries or drivers** (`SCEWIN_64.exe`, `SCELNX_64`, `amifldrv`, etc.). See [docs/LEGAL.md](docs/LEGAL.md).

![SCEWIN Linux TUI](docs/assets/tui-preview.svg)

## How to Use (Beginner Guide)

1. **Download the latest release** from [Releases](https://github.com/imribiy/scewin-linux/releases/latest) (`scewin-linux-vX.Y.Z-linux-x86_64.tar.gz`).
   - The `scewin-linux` binary is statically linked against musl with zero external Rust or shared-library runtime dependencies. The optional desktop launcher (`run-scewin.sh` / `SCEWIN-Linux.desktop`) uses Bash, a terminal emulator, and optionally `sudo`.
2. **Extract the archive** and open the `scewin-app/` folder.
3. **Double-click `SCEWIN-Linux.desktop`** (or run `./run-scewin.sh` in a terminal; pass `--readonly` to force read-only mode).
4. **Enter your `sudo` password** when prompted so the app can read live BIOS HII data and write UEFI NVRAM variables (or cancel to stay in enforced Read-Only mode).
5. **Export your BIOS settings**: click **`[ Export NVRAM ]`** (or press `Enter`). This creates `nvram.txt` in the same folder.
6. **Edit `nvram.txt`** in any text editor. Find the setting you want and move the `*` to your desired option:
   ```text
   Setup Question = Enhanced C-states
   Token = 38F // Do NOT change this line
   Offset = 16
   Width = 01
   BIOS Default = [01]Enabled
   Options = *[00]Disabled // Move "*" to the desired Option
              [01]Enabled
   ```
7. **Import your changes**: save `nvram.txt`, click **`[ Import NVRAM ]`**, review the preview, select **`[ Confirm Import ]`** (Cancel is selected by default), and press `Enter`.
   - A SHA-256 verified backup is automatically saved to a unique directory under `scewin-backups/` before anything is written.
8. **Reboot** (full shutdown / cold boot) for your BIOS changes to take effect.

> **Firmware Safety Warning:** Modifying UEFI NVRAM settings directly can leave a motherboard unbootable if an incompatible or invalid hardware setting is applied. Always keep your `scewin-backups/` directory safe. To undo changes while booted, run `sudo ./scewin-linux restore --from <backup-dir> --apply`; if your system fails to POST after a change, clear CMOS using your motherboard's jumper/button or BIOS flashback procedure.

> **Offline HII Dump Workflow (Recommended with Secure Boot / Kernel Lockdown):** Live auto-export reads the firmware's `HiiDB` table via `/dev/mem`, which kernels with Secure Boot / Kernel Lockdown restrict. Instead of weakening Secure Boot, extract your firmware's HII database offline (e.g. from your motherboard vendor's BIOS capsule/ROM image using UEFI extraction tools) and pass `--hii hiidump.bin` or place `hiidump.bin` inside the `scewin-app/` folder.

## Features

- **Simple 2-Button TUI**: Clickable `Export NVRAM` and `Import NVRAM` interface (mouse + keyboard) with Cancel-by-default confirmation, enforced `--readonly` / `--dry-run` write policies, and unique SHA-256 backups per import.
- **Automatic Live `HiiDB` Discovery & Offline HII Support**: Reads `HiiDB-1b838190-4625-4ead-abc9-cd5e6af18fe0` from `efivarfs` + `/dev/mem` when permitted, or loads an offline `hiidump.bin`.
- **Native Linux `efivarfs` Safety Engine**: Preserves the 4-byte UEFI attribute header, uses directory-FD-relative no-follow opens, handles `FS_IMMUTABLE_FL` via `ioctl` with checked restoration, performs single-write + read-back verification, rejects overlapping patches and stale plans, and rolls back multi-variable writes in reverse order on failure.
- **Clean-Room UEFI HII / IFR Parser**: Parses UEFI 2.x HII Package Lists, UCS-2 and SCSU String Tables, and IFR Form Packages (`VarStore`, `VarStoreEfi`, `OneOf`, `Numeric`, `CheckBox`, `String`, `Default`) to expose both standard and hidden settings with HII-aware schema validation.
- **SCEWIN `nvram.txt` & CLI Compatibility**: Supports classic SCEWIN slash flags (`/o`, `/i`, `/s`, `/h`, `/ms`, `/qv`, `/lang`) and modern Linux subcommands, plus an optional Bring-Your-Own-Binary preview wrapper (`--backend byob-scelnx --scelnx-bin /path/to/SCELNX_64 --dry-run`) for users who legally obtained `SCELNX_64` from their OEM (live BYOB `--apply` is disabled until full-NVRAM snapshot/rollback is implemented).

## Build From Source & CLI Usage

```bash
# Standard local build
cargo build --release

# Reproducible static musl release archive (requires x86_64-unknown-linux-musl target)
./scripts/build-release.sh

# Launch the 2-button TUI
sudo ./target/release/scewin-linux tui

# Launch TUI in strictly enforced read-only or dry-run mode
./target/release/scewin-linux tui --readonly
./target/release/scewin-linux tui --dry-run

# Check system UEFI / efivarfs readiness
./target/release/scewin-linux doctor

# List UEFI NVRAM variables
./target/release/scewin-linux list-vars --filter Setup

# Export current BIOS settings to nvram.txt (uses live HiiDB or --hii hiidump.bin)
sudo ./target/release/scewin-linux export --hii hiidump.bin --out nvram.txt

# Preview changes before writing (safe dry-run)
./target/release/scewin-linux diff --script nvram.txt --hii hiidump.bin

# Apply changes (creates automatic unique backup before writing)
sudo ./target/release/scewin-linux import --script nvram.txt --hii hiidump.bin --apply

# Classic SCEWIN flag syntax also works
sudo ./target/release/scewin-linux /o /s nvram.txt /h hiidump.bin
sudo ./target/release/scewin-linux /i /s nvram.txt /h hiidump.bin --apply
```

## License & Legal

- Dual-licensed under [LICENSE-MIT](LICENSE-MIT) or [LICENSE-APACHE](LICENSE-APACHE) at your option.
- [docs/LEGAL.md](docs/LEGAL.md): Clean-room and copyright policy
