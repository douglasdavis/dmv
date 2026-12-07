//! Terminal plumbing: sizes, raw mode, and asking the terminal whether it
//! speaks the kitty graphics protocol.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default)]
pub struct WinSize {
    pub cols: usize,
    pub rows: usize,
    pub px_w: usize,
    pub px_h: usize,
}

impl WinSize {
    /// Cell size in pixels, if the terminal reports its pixel size.
    pub fn cell(&self) -> Option<(f32, f32)> {
        (self.px_w > 0 && self.px_h > 0 && self.cols > 0 && self.rows > 0).then(|| {
            (
                self.px_w as f32 / self.cols as f32,
                self.px_h as f32 / self.rows as f32,
            )
        })
    }
}

pub fn is_tty(fd: i32) -> bool {
    unsafe { libc::isatty(fd) == 1 }
}

pub fn winsize(fd: i32) -> Option<WinSize> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
    (r == 0 && ws.ws_col > 0).then_some(WinSize {
        cols: ws.ws_col as usize,
        rows: ws.ws_row as usize,
        px_w: ws.ws_xpixel as usize,
        px_h: ws.ws_ypixel as usize,
    })
}

pub fn open_tty() -> Option<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()
}

/// Puts a terminal into raw mode and restores it when dropped.
pub struct RawMode {
    fd: i32,
    orig: libc::termios,
}

impl RawMode {
    pub fn enable(fd: i32) -> Option<RawMode> {
        let mut orig: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut orig) } != 0 {
            return None;
        }
        let mut raw = orig;
        unsafe { libc::cfmakeraw(&mut raw) };
        // Keep output post-processing so "\n" still means "\r\n".
        raw.c_oflag |= libc::OPOST | libc::ONLCR;
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return None;
        }
        Some(RawMode { fd, orig })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig) };
    }
}

/// Wait up to `timeout` for input on `fd`.
///
/// Uses `select` rather than `poll`: on macOS, `poll` does not support
/// character devices such as `/dev/tty` and reports `POLLNVAL` at once.
pub fn poll_readable(fd: i32, timeout: Duration) -> bool {
    if fd < 0 || fd >= libc::FD_SETSIZE as i32 {
        return false;
    }
    let mut tv = libc::timeval {
        tv_sec: timeout.as_secs().min(i32::MAX as u64) as libc::time_t,
        tv_usec: timeout.subsec_micros() as libc::suseconds_t,
    };
    unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_ZERO(&mut set);
        libc::FD_SET(fd, &mut set);
        let r = libc::select(
            fd + 1,
            &mut set,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut tv,
        );
        r > 0 && libc::FD_ISSET(fd, &set)
    }
}

pub fn read_some(fd: i32, buf: &mut [u8]) -> usize {
    let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    n.max(0) as usize
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GraphicsInfo {
    pub kitty: bool,
    /// Cell size reported by `CSI 16 t`, as (width, height).
    pub cell: Option<(f32, f32)>,
}

/// Ask the terminal (through /dev/tty) whether it supports the kitty
/// graphics protocol. A primary device attributes request goes last: every
/// terminal answers it, so we never wait for a reply that is not coming.
pub fn query_graphics() -> Option<GraphicsInfo> {
    let mut tty = open_tty()?;
    let fd = tty.as_raw_fd();
    let _raw = RawMode::enable(fd)?;
    tty.write_all(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[c")
        .ok()?;
    tty.flush().ok()?;

    let deadline = Instant::now() + Duration::from_millis(400);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        let now = Instant::now();
        if now >= deadline || !poll_readable(fd, deadline - now) {
            break;
        }
        let n = read_some(fd, &mut chunk);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if has_da1(&buf) {
            break;
        }
    }
    let s = String::from_utf8_lossy(&buf);
    Some(GraphicsInfo {
        kitty: s.contains("\x1b_Gi=31;OK"),
        cell: parse_cell_report(&s),
    })
}

fn has_da1(buf: &[u8]) -> bool {
    let s = String::from_utf8_lossy(buf);
    let Some(p) = s.find("\x1b[?") else {
        return false;
    };
    s[p + 3..]
        .chars()
        .find(|c| !(c.is_ascii_digit() || *c == ';'))
        == Some('c')
}

/// Parse `ESC [ 6 ; height ; width t`.
fn parse_cell_report(s: &str) -> Option<(f32, f32)> {
    let p = s.find("\x1b[6;")?;
    let rest = &s[p + 4..];
    let end = rest.find('t')?;
    let mut it = rest[..end].split(';');
    let h: f32 = it.next()?.parse().ok()?;
    let w: f32 = it.next()?.parse().ok()?;
    (w > 0.0 && h > 0.0).then_some((w, h))
}

/// Environment variables that identify terminals known to support kitty
/// graphics, used when the terminal cannot be asked directly.
pub fn env_suggests_kitty() -> bool {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let term = var("TERM");
    let prog = var("TERM_PROGRAM").to_ascii_lowercase();
    term.contains("kitty")
        || term.contains("ghostty")
        || !var("KITTY_WINDOW_ID").is_empty()
        || !var("GHOSTTY_RESOURCES_DIR").is_empty()
        || prog == "ghostty"
        || prog == "wezterm"
        || !var("WEZTERM_EXECUTABLE").is_empty()
}

pub fn in_multiplexer() -> bool {
    std::env::var_os("TMUX").is_some()
        || std::env::var("TERM").is_ok_and(|t| t.starts_with("screen") || t.starts_with("tmux"))
}

static RESIZED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_winch(_: libc::c_int) {
    RESIZED.store(true, Ordering::SeqCst);
}

/// Install a SIGWINCH handler (without SA_RESTART, so blocking reads wake).
pub fn watch_resize() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_winch as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        libc::sigaction(libc::SIGWINCH, &sa, std::ptr::null_mut());
    }
}

pub fn take_resized() -> bool {
    RESIZED.swap(false, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies() {
        assert!(has_da1(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;22c"));
        assert!(!has_da1(b"\x1b[?62;22"));
        assert_eq!(parse_cell_report("\x1b[6;20;10t"), Some((10.0, 20.0)));
    }
}
