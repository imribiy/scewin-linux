//! Zero-dependency Linux POSIX raw terminal, alternate screen, SGR mouse
//! tracking, and ANSI input escape sequence parser.

use crate::error::{Result, SceError};
use std::io::{self, Write};

/// Parsed terminal keyboard or mouse input event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Tab,
    BackTab,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Ctrl(char),
    Function(u8),
    MouseClick { col: u16, row: u16 },
    MouseScrollUp { col: u16, row: u16 },
    MouseScrollDown { col: u16, row: u16 },
}

#[cfg(unix)]
mod sys {
    use std::os::raw::{c_int, c_ulong};

    pub const STDIN_FILENO: c_int = 0;
    pub const STDOUT_FILENO: c_int = 1;
    pub const TCSANOW: c_int = 0;

    #[cfg(target_os = "linux")]
    pub const TIOCGWINSZ: c_ulong = 0x5413;
    #[cfg(not(target_os = "linux"))]
    pub const TIOCGWINSZ: c_ulong = 0x4008_7468;

    pub const VTIME: usize = 5;
    pub const VMIN: usize = 6;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Termios {
        pub c_iflag: u32,
        pub c_oflag: u32,
        pub c_cflag: u32,
        pub c_lflag: u32,
        pub c_line: u8,
        pub c_cc: [u8; 32],
        pub c_ispeed: u32,
        pub c_ospeed: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct Winsize {
        pub ws_row: u16,
        pub ws_col: u16,
        pub ws_xpixel: u16,
        pub ws_ypixel: u16,
    }

    extern "C" {
        pub fn isatty(fd: c_int) -> c_int;
        pub fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
        pub fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
        pub fn cfmakeraw(termios_p: *mut Termios);
        #[cfg(target_env = "musl")]
        pub fn ioctl(fd: c_int, request: c_int, ...) -> c_int;
        #[cfg(not(target_env = "musl"))]
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }
}

/// RAII guard that enters raw mode, alternate screen, and SGR mouse tracking,
/// and unconditionally restores the terminal on `Drop`.
pub struct TerminalGuard {
    #[cfg(unix)]
    orig_termios: sys::Termios,
}

impl TerminalGuard {
    /// Verify stdin/stdout are interactive TTYs, switch to raw mode, enter the
    /// alternate screen, hide the cursor, and enable SGR mouse reporting.
    pub fn enter() -> Result<Self> {
        #[cfg(unix)]
        {
            // SAFETY: `isatty` is safe for standard file descriptors 0 and 1.
            let stdin_tty = unsafe { sys::isatty(sys::STDIN_FILENO) != 0 };
            let stdout_tty = unsafe { sys::isatty(sys::STDOUT_FILENO) != 0 };
            if !stdin_tty || !stdout_tty {
                return Err(SceError::CliError(
                    "TUI requires an interactive terminal (TTY)".to_string(),
                ));
            }

            let mut orig = sys::Termios::default();
            // SAFETY: `orig` is a valid initialized `Termios` struct.
            if unsafe { sys::tcgetattr(sys::STDIN_FILENO, &mut orig) } != 0 {
                return Err(SceError::Io {
                    path: None,
                    source: io::Error::last_os_error(),
                });
            }

            let mut raw = orig;
            // SAFETY: `raw` is a valid `Termios` struct.
            unsafe { sys::cfmakeraw(&mut raw) };
            // 100ms read timeout so terminal resizes are picked up without blocking forever.
            raw.c_cc[sys::VMIN] = 0;
            raw.c_cc[sys::VTIME] = 1;

            // SAFETY: `raw` is a valid `Termios` struct.
            if unsafe { sys::tcsetattr(sys::STDIN_FILENO, sys::TCSANOW, &raw) } != 0 {
                return Err(SceError::Io {
                    path: None,
                    source: io::Error::last_os_error(),
                });
            }

            let guard = Self { orig_termios: orig };

            // Enter alternate screen, hide cursor, enable button-event & SGR 1006 mouse tracking.
            let mut stdout = io::stdout();
            stdout.write_all(b"\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h")?;
            stdout.flush()?;

            Ok(guard)
        }

        #[cfg(not(unix))]
        {
            Err(SceError::UnsupportedPlatform(
                "Interactive TUI is only supported on Unix/Linux terminals".to_string(),
            ))
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(b"\x1b[?1006l\x1b[?1000l\x1b[?25h\x1b[?1049l");
        let _ = stdout.flush();

        #[cfg(unix)]
        {
            // SAFETY: Restoring the original `termios` snapshot captured on entry.
            unsafe {
                sys::tcsetattr(sys::STDIN_FILENO, sys::TCSANOW, &self.orig_termios);
            }
        }
    }
}

/// Query current terminal dimensions `(cols, rows)` via `TIOCGWINSZ`,
/// falling back to `(80, 24)` if unavailable.
pub fn terminal_size() -> (u16, u16) {
    #[cfg(unix)]
    {
        let mut ws = sys::Winsize::default();
        // SAFETY: `TIOCGWINSZ` writes into `Winsize`.
        #[cfg(target_env = "musl")]
        let rc = unsafe {
            sys::ioctl(
                sys::STDOUT_FILENO,
                sys::TIOCGWINSZ as std::os::raw::c_int,
                &mut ws,
            )
        };
        #[cfg(not(target_env = "musl"))]
        let rc = unsafe { sys::ioctl(sys::STDOUT_FILENO, sys::TIOCGWINSZ, &mut ws) };
        if rc == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
            return (ws.ws_col, ws.ws_row);
        }
    }
    (80, 24)
}

/// Parse a single ANSI/UTF-8 input event from the start of `buf`.
pub fn parse_input_event(buf: &[u8]) -> Option<InputEvent> {
    parse_next_event(buf).0
}

/// Parse all complete input events contained in `buf`.
pub fn parse_input_events(mut buf: &[u8]) -> Vec<InputEvent> {
    let mut events = Vec::new();
    while !buf.is_empty() {
        let (ev, consumed) = parse_next_event(buf);
        if let Some(e) = ev {
            events.push(e);
        }
        let step = consumed.max(1).min(buf.len());
        buf = &buf[step..];
    }
    events
}

fn parse_next_event(buf: &[u8]) -> (Option<InputEvent>, usize) {
    let Some(&first) = buf.first() else {
        return (None, 0);
    };

    match first {
        0x1b => parse_escape_sequence(buf),
        b'\r' | b'\n' => (Some(InputEvent::Enter), 1),
        0x09 => (Some(InputEvent::Tab), 1),
        0x7f | 0x08 => (Some(InputEvent::Backspace), 1),
        0x01..=0x1a => {
            let ch = (b'a' + (first - 1)) as char;
            (Some(InputEvent::Ctrl(ch)), 1)
        }
        b if b.is_ascii() => {
            if b >= 0x20 {
                (Some(InputEvent::Char(b as char)), 1)
            } else {
                (None, 1)
            }
        }
        _ => parse_utf8_char(buf),
    }
}

fn parse_utf8_char(buf: &[u8]) -> (Option<InputEvent>, usize) {
    let max_len = buf.len().min(4);
    for len in 1..=max_len {
        if let Ok(s) = std::str::from_utf8(&buf[..len]) {
            if let Some(ch) = s.chars().next() {
                return (Some(InputEvent::Char(ch)), ch.len_utf8());
            }
        }
    }
    (None, 1)
}

fn parse_escape_sequence(buf: &[u8]) -> (Option<InputEvent>, usize) {
    if buf.len() == 1 {
        return (Some(InputEvent::Esc), 1);
    }

    match buf[1] {
        b'[' => parse_csi_sequence(buf),
        b'O' => parse_ss3_sequence(buf),
        _ => (Some(InputEvent::Esc), 1),
    }
}

fn parse_ss3_sequence(buf: &[u8]) -> (Option<InputEvent>, usize) {
    if buf.len() < 3 {
        return (Some(InputEvent::Esc), 1);
    }
    let ev = match buf[2] {
        b'A' => Some(InputEvent::Up),
        b'B' => Some(InputEvent::Down),
        b'C' => Some(InputEvent::Right),
        b'D' => Some(InputEvent::Left),
        b'H' => Some(InputEvent::Home),
        b'F' => Some(InputEvent::End),
        b'P' => Some(InputEvent::Function(1)),
        b'Q' => Some(InputEvent::Function(2)),
        b'R' => Some(InputEvent::Function(3)),
        b'S' => Some(InputEvent::Function(4)),
        _ => None,
    };
    (ev, 3)
}

fn parse_csi_sequence(buf: &[u8]) -> (Option<InputEvent>, usize) {
    if buf.len() < 3 {
        return (Some(InputEvent::Esc), 1);
    }

    // SGR 1006 mouse sequence: `\x1b[<btn;col;rowM` (press) or `...m` (release)
    if buf[2] == b'<' {
        return parse_sgr_mouse(buf);
    }

    // Find CSI final byte (0x40..=0x7E)
    let Some(rel_end) = buf[2..].iter().position(|&b| (0x40..=0x7e).contains(&b)) else {
        return (None, buf.len());
    };
    let end = 2 + rel_end;
    let params = &buf[2..end];
    let final_byte = buf[end];
    let consumed = end + 1;

    let ev = match (params, final_byte) {
        (b"", b'A') => Some(InputEvent::Up),
        (b"", b'B') => Some(InputEvent::Down),
        (b"", b'C') => Some(InputEvent::Right),
        (b"", b'D') => Some(InputEvent::Left),
        (b"", b'H') => Some(InputEvent::Home),
        (b"", b'F') => Some(InputEvent::End),
        (b"", b'Z') => Some(InputEvent::BackTab),
        (b"1", b'~') | (b"7", b'~') => Some(InputEvent::Home),
        (b"3", b'~') => Some(InputEvent::Delete),
        (b"4", b'~') | (b"8", b'~') => Some(InputEvent::End),
        (b"5", b'~') => Some(InputEvent::PageUp),
        (b"6", b'~') => Some(InputEvent::PageDown),
        (b"11", b'~') => Some(InputEvent::Function(1)),
        (b"12", b'~') => Some(InputEvent::Function(2)),
        (b"13", b'~') => Some(InputEvent::Function(3)),
        (b"14", b'~') => Some(InputEvent::Function(4)),
        (b"15", b'~') => Some(InputEvent::Function(5)),
        (b"17", b'~') => Some(InputEvent::Function(6)),
        (b"18", b'~') => Some(InputEvent::Function(7)),
        (b"19", b'~') => Some(InputEvent::Function(8)),
        (b"20", b'~') => Some(InputEvent::Function(9)),
        (b"21", b'~') => Some(InputEvent::Function(10)),
        (b"23", b'~') => Some(InputEvent::Function(11)),
        (b"24", b'~') => Some(InputEvent::Function(12)),
        // Kitty / CSI-u protocol for Ctrl+<letter>, e.g. `\x1b[105;5u` for Ctrl+I
        (p, b'u') => parse_csi_u(p),
        _ => None,
    };

    (ev, consumed)
}

fn parse_csi_u(params: &[u8]) -> Option<InputEvent> {
    let text = std::str::from_utf8(params).ok()?;
    let mut parts = text.split(';');
    let codepoint: u32 = parts.next()?.parse().ok()?;
    let modifier: u32 = parts.next()?.parse().ok()?;
    // Modifier 5 = Ctrl
    if modifier == 5 {
        let ch = char::from_u32(codepoint)?.to_ascii_lowercase();
        if ch.is_ascii_alphabetic() {
            return Some(InputEvent::Ctrl(ch));
        }
    }
    None
}

fn parse_sgr_mouse(buf: &[u8]) -> (Option<InputEvent>, usize) {
    let Some(rel_end) = buf[3..].iter().position(|&b| b == b'M' || b == b'm') else {
        return (None, buf.len());
    };
    let end = 3 + rel_end;
    let is_press = buf[end] == b'M';
    let consumed = end + 1;

    if !is_press {
        // Ignore mouse release events to avoid double-triggering clicks.
        return (None, consumed);
    }

    let Ok(payload) = std::str::from_utf8(&buf[3..end]) else {
        return (None, consumed);
    };

    let mut parts = payload.split(';');
    let (Some(b_s), Some(c_s), Some(r_s)) = (parts.next(), parts.next(), parts.next()) else {
        return (None, consumed);
    };
    let (Ok(btn), Ok(col), Ok(row)) = (b_s.parse::<u16>(), c_s.parse::<u16>(), r_s.parse::<u16>())
    else {
        return (None, consumed);
    };

    let ev = match btn {
        0 => Some(InputEvent::MouseClick { col, row }),
        64 => Some(InputEvent::MouseScrollUp { col, row }),
        65 => Some(InputEvent::MouseScrollDown { col, row }),
        _ => None,
    };

    (ev, consumed)
}
