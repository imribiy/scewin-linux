# `scewin-linux`

A **clean-room, native Linux** implementation of the UEFI/BIOS NVRAM setup workflow popularized by AMI SCEWIN, enabling inspection and modification of BIOS settings (including hidden options) natively on Linux via `efivarfs` and UEFI HII/IFR parsing, with a full SCEWIN `nvram.txt` and CLI flag translation layer.

> **Legal Notice:** This project is 100% clean-room open-source software and **does not ship, bundle, or vendor any AMI proprietary binaries or drivers** (`SCEWIN_64.exe`, `SCELNX_64`, `amifldrv`, etc.). See [docs/LEGAL.md](docs/LEGAL.md).

![SCEWIN Linux TUI](docs/assets/tui-preview.svg)

## How to Use (Beginner Guide)

1. **Download the latest release** from [Releases](https://github.com/imribiy/scewin-linux/releases/latest) (`scewin-linux-v0.1.0-linux-x86_64.tar.gz`).
   - It is a statically linked binary that works across Debian, Ubuntu, Fedora, Arch, CachyOS, Mint, Alpine, NixOS, SteamOS, and live USBs with zero dependencies.
2. **Extract the archive** and open the `scewin-app/` folder.
3. **Double-click `SCEWIN-Linux.desktop`** (or run `./run-scewin.sh` in a terminal).
4. **Enter your `sudo` password** when prompted so the app can read live BIOS HII data and write UEFI NVRAM variables.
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
7. **Import your changes**: save `nvram.txt`, click **`[ Import NVRAM ]`**, review the preview, and click **`[ Confirm Import ]`**.
   - A SHA-256 verified backup is automatically saved to `scewin-backups/` before anything is written.
8. **Reboot** (full shutdown / cold boot) for your BIOS changes to take effect.

> **Note on `/dev/mem` and Secure Boot:** Live auto-export reads the firmware's `HiiDB` table via `/dev/mem`. If your distro enables Kernel Lockdown / Secure Boot and blocks `/dev/mem`, either disable Secure Boot / boot with `iomem=relaxed`, or drop an extracted `hiidump.bin` into the `scewin-app/` folder.

## Features

- **Simple 2-Button TUI**: Clickable `Export NVRAM` and `Import NVRAM` interface (mouse + keyboard) with inline confirmation and automatic SHA-256 backups.
- **Automatic Live `HiiDB` Discovery**: Reads `HiiDB-1b838190-4625-4ead-abc9-cd5e6af18fe0` from `efivarfs` + `/dev/mem` automatically (or uses a local `hiidump.bin`).
- **Native Linux `efivarfs` Safety Engine**: Preserves the 4-byte UEFI attribute header, handles `FS_IMMUTABLE_FL` via `ioctl`, bounds-checks every write, and supports `--dry-run` diffs and checksum-verified backup/restore.
- **Clean-Room UEFI HII / IFR Parser**: Parses UEFI 2.x HII Package Lists, UCS-2 String Tables, and IFR Form Packages (`VarStore`, `VarStoreEfi`, `OneOf`, `Numeric`, `CheckBox`, `String`, `Default`) to expose both standard and hidden settings.
- **100% SCEWIN `nvram.txt` & CLI Compatibility**: Supports classic SCEWIN slash flags (`/o`, `/i`, `/s`, `/h`, `/ms`, `/qv`, `/lang`) and modern Linux subcommands, plus an optional Bring-Your-Own-Binary wrapper (`--backend byob-scelnx --scelnx-bin /path/to/SCELNX_64`) for users who legally obtained `SCELNX_64` from their OEM.

## Build From Source & CLI Usage

```bash
cargo build --release

# Launch the 2-button TUI
sudo ./target/release/scewin-linux tui

# Check system UEFI / efivarfs readiness
./target/release/scewin-linux doctor

# List UEFI NVRAM variables
./target/release/scewin-linux list-vars --filter Setup

# Export current BIOS settings to nvram.txt (uses live HiiDB or --hii hiidump.bin)
sudo ./target/release/scewin-linux export --out nvram.txt

# Preview changes before writing (safe dry-run)
./target/release/scewin-linux diff --script nvram.txt

# Apply changes (creates automatic backup before writing)
sudo ./target/release/scewin-linux import --script nvram.txt --apply

# Classic SCEWIN flag syntax also works
sudo ./target/release/scewin-linux /o /s nvram.txt
sudo ./target/release/scewin-linux /i /s nvram.txt --apply
```

## Legal

- [docs/LEGAL.md](docs/LEGAL.md): Clean-room and copyright policy
