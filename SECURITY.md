# Security Policy

## Scope

`scewin-linux` reads and writes UEFI NVRAM variables via Linux `efivarfs` (`/sys/firmware/efi/efivars`) and optionally reads the firmware HII database via `/dev/mem` when run with root privileges. Because NVRAM writes affect firmware configuration, we treat safety, path confinement, and validation bugs as security issues.

## Safety Model

- Mutating CLI operations (`import`, `set`, `restore`, `/i`) default to `--dry-run` and require explicit `--apply`.
- `--readonly` and `--dry-run` override `--apply` across CLI, TUI, and launcher scripts.
- All `efivarfs` and backup file operations validate single-component filenames and use directory-FD-relative `O_NOFOLLOW` opens on Linux.
- Every live mutation requires a fresh, empty backup directory and verifies read-back and reverse-order rollback on partial failure.
- When `--hii` is supplied, every script question must match the HII schema (offset, width, option/range/step, and varstore metadata) before any write is planned.

## Reporting a Vulnerability

If you discover a security or NVRAM-safety issue, please open a private security advisory on GitHub (<https://github.com/imribiy/scewin-linux/security/advisories/new>) or contact the maintainer with a minimal reproduction against a mock `efivarfs` directory (never include live personal NVRAM dumps).
