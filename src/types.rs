use crate::error::{Result, SceError};
use std::fmt;
use std::str::FromStr;

/// Write policy enforced across CLI, TUI, and native backend operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WritePolicy {
    /// Preview changes without writing to NVRAM.
    #[default]
    DryRun,
    /// Strictly read-only: all NVRAM write operations are blocked.
    ReadOnly,
    /// Allow live NVRAM writes (still requires a verified unique pre-write backup).
    Apply,
}

impl WritePolicy {
    /// Returns `true` if live NVRAM writes are permitted under this policy.
    pub fn allows_writes(self) -> bool {
        matches!(self, Self::Apply)
    }
}

/// Standard UEFI GUID (mixed-endian binary layout per UEFI Specification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self {
            data1,
            data2,
            data3,
            data4,
        }
    }

    /// Decode from 16-byte UEFI mixed-endian binary representation.
    pub fn from_le_bytes(bytes: [u8; 16]) -> Self {
        let data1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let data2 = u16::from_le_bytes([bytes[4], bytes[5]]);
        let data3 = u16::from_le_bytes([bytes[6], bytes[7]]);
        let mut data4 = [0u8; 8];
        data4.copy_from_slice(&bytes[8..16]);
        Self {
            data1,
            data2,
            data3,
            data4,
        }
    }

    /// Encode to 16-byte UEFI mixed-endian binary representation.
    pub fn to_le_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.data1.to_le_bytes());
        out[4..6].copy_from_slice(&self.data2.to_le_bytes());
        out[6..8].copy_from_slice(&self.data3.to_le_bytes());
        out[8..16].copy_from_slice(&self.data4);
        out
    }

    /// Canonical lowercase UUID string used by Linux `efivarfs`.
    pub fn to_canonical_string(self) -> String {
        format!(
            "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            self.data1,
            self.data2,
            self.data3,
            self.data4[0],
            self.data4[1],
            self.data4[2],
            self.data4[3],
            self.data4[4],
            self.data4[5],
            self.data4[6],
            self.data4[7],
        )
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_canonical_string())
    }
}

impl FromStr for Guid {
    type Err = SceError;

    fn from_str(s: &str) -> Result<Self> {
        let trimmed = s.trim().trim_matches(|c| c == '{' || c == '}');
        let parts: Vec<&str> = trimmed.split('-').collect();
        if parts.len() != 5
            || parts[0].len() != 8
            || parts[1].len() != 4
            || parts[2].len() != 4
            || parts[3].len() != 4
            || parts[4].len() != 12
            || !parts
                .iter()
                .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(SceError::InvalidGuid(s.to_string()));
        }

        let data1 =
            u32::from_str_radix(parts[0], 16).map_err(|_| SceError::InvalidGuid(s.to_string()))?;
        let data2 =
            u16::from_str_radix(parts[1], 16).map_err(|_| SceError::InvalidGuid(s.to_string()))?;
        let data3 =
            u16::from_str_radix(parts[2], 16).map_err(|_| SceError::InvalidGuid(s.to_string()))?;

        let mut data4 = [0u8; 8];
        let tail = format!("{}{}", parts[3], parts[4]);
        for i in 0..8 {
            data4[i] = u8::from_str_radix(&tail[i * 2..i * 2 + 2], 16)
                .map_err(|_| SceError::InvalidGuid(s.to_string()))?;
        }

        Ok(Self {
            data1,
            data2,
            data3,
            data4,
        })
    }
}

/// Identifies a UEFI variable as `<Name>-<GUID>` (matching Linux `efivarfs` filenames).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EfiVariableId {
    pub name: String,
    pub guid: Guid,
}

impl EfiVariableId {
    pub fn new(name: impl Into<String>, guid: Guid) -> Self {
        Self {
            name: name.into(),
            guid,
        }
    }

    /// Construct an [`EfiVariableId`] after validating that `name` is a single safe
    /// filename component (no path separators, NUL bytes, `.`, or `..`).
    pub fn try_new(name: impl Into<String>, guid: Guid) -> Result<Self> {
        let name = name.into();
        Self::validate_name(&name)?;
        Ok(Self { name, guid })
    }

    /// Validate that a UEFI variable name is a single normal filename component
    /// safe to join inside a directory without path traversal.
    pub fn validate_name(name: &str) -> Result<()> {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains('\0')
        {
            return Err(SceError::InvalidVariableId(format!(
                "Unsafe UEFI variable name '{}'",
                name
            )));
        }
        let mut comps = std::path::Path::new(name).components();
        match (comps.next(), comps.next()) {
            (Some(std::path::Component::Normal(_)), None) => Ok(()),
            _ => Err(SceError::InvalidVariableId(format!(
                "Unsafe UEFI variable name '{}'",
                name
            ))),
        }
    }

    /// Validate that this variable ID is safe for filesystem operations.
    pub fn validate(&self) -> Result<()> {
        Self::validate_name(&self.name)
    }

    pub fn filename(&self) -> String {
        format!("{}-{}", self.name, self.guid.to_canonical_string())
    }
}

impl fmt::Display for EfiVariableId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.name, self.guid)
    }
}

impl FromStr for EfiVariableId {
    type Err = SceError;

    fn from_str(s: &str) -> Result<Self> {
        // Canonical GUID is always 36 ASCII chars at the end, preceded by '-'.
        if s.len() <= 37 {
            return Err(SceError::InvalidVariableId(s.to_string()));
        }
        let split_at = s.len() - 37;
        if !s.is_char_boundary(split_at) || !s.is_char_boundary(split_at + 1) {
            return Err(SceError::InvalidVariableId(s.to_string()));
        }
        let bytes = s.as_bytes();
        if bytes[split_at] != b'-' {
            return Err(SceError::InvalidVariableId(s.to_string()));
        }
        let name = &s[..split_at];
        Self::validate_name(name)?;
        let guid = Guid::from_str(&s[split_at + 1..])?;
        Ok(Self {
            name: name.to_string(),
            guid,
        })
    }
}

/// Standard UEFI variable attribute bitflags.
pub mod efi_attrs {
    pub const NON_VOLATILE: u32 = 0x0000_0001;
    pub const BOOTSERVICE_ACCESS: u32 = 0x0000_0002;
    pub const RUNTIME_ACCESS: u32 = 0x0000_0004;
    pub const HARDWARE_ERROR_RECORD: u32 = 0x0000_0008;
    pub const AUTHENTICATED_WRITE_ACCESS: u32 = 0x0000_0010;
    pub const TIME_BASED_AUTHENTICATED_WRITE_ACCESS: u32 = 0x0000_0020;
    pub const APPEND_WRITE: u32 = 0x0000_0040;

    pub fn format_flags(attrs: u32) -> String {
        let mut parts = Vec::new();
        if attrs & NON_VOLATILE != 0 {
            parts.push("NV");
        }
        if attrs & BOOTSERVICE_ACCESS != 0 {
            parts.push("BS");
        }
        if attrs & RUNTIME_ACCESS != 0 {
            parts.push("RT");
        }
        if attrs & HARDWARE_ERROR_RECORD != 0 {
            parts.push("HR");
        }
        if attrs & AUTHENTICATED_WRITE_ACCESS != 0 {
            parts.push("AW");
        }
        if attrs & TIME_BASED_AUTHENTICATED_WRITE_ACCESS != 0 {
            parts.push("AT");
        }
        if attrs & APPEND_WRITE != 0 {
            parts.push("AP");
        }
        if parts.is_empty() {
            format!("0x{:08X}", attrs)
        } else {
            parts.join("|")
        }
    }
}

/// In-memory representation of a UEFI variable read from or written to `efivarfs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EfiVariable {
    pub id: EfiVariableId,
    pub attributes: u32,
    pub data: Vec<u8>,
}

impl EfiVariable {
    /// Read a little-endian unsigned integer of `width` bytes (1..=8) at `offset`.
    pub fn read_uint_le(&self, offset: usize, width: usize) -> Result<u64> {
        if width == 0 || width > 8 {
            return Err(SceError::InvalidValue(format!(
                "Unsupported integer width {} (expected 1..=8)",
                width
            )));
        }
        let end = offset.checked_add(width).ok_or(SceError::OutOfBounds {
            var: self.id.to_string(),
            offset,
            width,
            len: self.data.len(),
        })?;
        if end > self.data.len() {
            return Err(SceError::OutOfBounds {
                var: self.id.to_string(),
                offset,
                width,
                len: self.data.len(),
            });
        }
        let mut buf = [0u8; 8];
        buf[..width].copy_from_slice(&self.data[offset..end]);
        Ok(u64::from_le_bytes(buf))
    }

    /// Write a little-endian unsigned integer of `width` bytes (1..=8) at `offset`.
    pub fn write_uint_le(&mut self, offset: usize, width: usize, value: u64) -> Result<()> {
        if width == 0 || width > 8 {
            return Err(SceError::InvalidValue(format!(
                "Unsupported integer width {} (expected 1..=8)",
                width
            )));
        }
        if width < 8 && value >= (1u64 << (width * 8)) {
            return Err(SceError::InvalidValue(format!(
                "Value 0x{:X} does not fit in {} byte(s)",
                value, width
            )));
        }
        let end = offset.checked_add(width).ok_or(SceError::OutOfBounds {
            var: self.id.to_string(),
            offset,
            width,
            len: self.data.len(),
        })?;
        if end > self.data.len() {
            return Err(SceError::OutOfBounds {
                var: self.id.to_string(),
                offset,
                width,
                len: self.data.len(),
            });
        }
        let raw = value.to_le_bytes();
        self.data[offset..end].copy_from_slice(&raw[..width]);
        Ok(())
    }

    /// Read raw slice at `(offset, width)` with bounds checking.
    pub fn read_bytes(&self, offset: usize, width: usize) -> Result<&[u8]> {
        let end = offset.checked_add(width).ok_or(SceError::OutOfBounds {
            var: self.id.to_string(),
            offset,
            width,
            len: self.data.len(),
        })?;
        if end > self.data.len() {
            return Err(SceError::OutOfBounds {
                var: self.id.to_string(),
                offset,
                width,
                len: self.data.len(),
            });
        }
        Ok(&self.data[offset..end])
    }

    /// Write raw bytes at `offset` with bounds checking (never resizes variable).
    pub fn write_bytes(&mut self, offset: usize, bytes: &[u8]) -> Result<()> {
        let width = bytes.len();
        let end = offset.checked_add(width).ok_or(SceError::OutOfBounds {
            var: self.id.to_string(),
            offset,
            width,
            len: self.data.len(),
        })?;
        if end > self.data.len() {
            return Err(SceError::OutOfBounds {
                var: self.id.to_string(),
                offset,
                width,
                len: self.data.len(),
            });
        }
        self.data[offset..end].copy_from_slice(bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_round_trip() {
        let s = "ec87d643-eba4-4bb5-a1e5-3f3e36b20da9";
        let g = Guid::from_str(s).unwrap();
        assert_eq!(g.to_canonical_string(), s);
        let bytes = g.to_le_bytes();
        let g2 = Guid::from_le_bytes(bytes);
        assert_eq!(g, g2);
    }

    #[test]
    fn var_id_round_trip() {
        let raw = "Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9";
        let id = EfiVariableId::from_str(raw).unwrap();
        assert_eq!(id.name, "Setup");
        assert_eq!(id.filename(), raw);

        // Hyphenated variable names must also parse cleanly
        let raw2 = "My-Custom-Var-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9";
        let id2 = EfiVariableId::from_str(raw2).unwrap();
        assert_eq!(id2.name, "My-Custom-Var");
    }

    #[test]
    fn efi_var_bounds_and_rw() {
        let id = EfiVariableId::from_str("Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap();
        let mut v = EfiVariable {
            id,
            attributes: efi_attrs::NON_VOLATILE
                | efi_attrs::BOOTSERVICE_ACCESS
                | efi_attrs::RUNTIME_ACCESS,
            data: vec![0x00, 0x01, 0x34, 0x12],
        };
        assert_eq!(v.read_uint_le(2, 2).unwrap(), 0x1234);
        v.write_uint_le(2, 2, 0xABCD).unwrap();
        assert_eq!(v.data[2..4], [0xCD, 0xAB]);
        assert!(v.write_uint_le(3, 2, 0x01).is_err());
        assert!(v.write_uint_le(0, 1, 0x1FF).is_err());
    }
}
