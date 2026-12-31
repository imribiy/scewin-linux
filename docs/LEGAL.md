# Legal & Clean-Room Policy

## Copyright & Trademark Notice

- **AMI**, **AMISCE**, **SCEWIN**, and **SCELNX** are trademarks and proprietary software of **American Megatrends International, LLC (AMI)**.
- This project (`scewin-linux`) is an **independent, clean-room, open-source project** and is **not affiliated with, endorsed by, or sponsored by AMI**.

## What This Repository Does NOT Contain

This repository strictly **never** ships, mirrors, or vendors:
- `SCEWIN_64.exe`, `SCEWIN.exe`, `SCELNX_64`, `SCELNX`, or any AMI executable/DLL.
- `amifldrv64.sys`, `amifldrv_mod.o`, `amiscedrv`, or any proprietary kernel driver.
- Proprietary AMI BIOS ROM images or leaked OEM toolkits.

`.gitignore` explicitly blocks these patterns to prevent accidental commits.

## How `scewin-linux` Works Legally

1. **Clean-Room Native Engine**: Implements UEFI NVRAM access via the standard Linux kernel `efivarfs` interface (`/sys/firmware/efi/efivars`) and parses UEFI HII/IFR structures strictly according to the public **UEFI Specification** (UEFI Forum).
2. **Interoperability Format**: Supports reading and writing the human-readable `nvram.txt` text format and CLI flag conventions for interoperability with existing user workflows.
3. **Optional Bring-Your-Own-Binary (BYOB) Translation Layer**: Users who have legally obtained `SCELNX_64` from their hardware OEM may optionally point `scewin-linux` at their local binary (`--scelnx-bin` / `SCELNX_BIN`) to use `scewin-linux` as a safe translation/wrapper layer with automatic backups, diffs, and SCEWIN flag compatibility.
