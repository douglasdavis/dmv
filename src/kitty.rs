//! Escape sequences of the kitty graphics protocol.
//! <https://sw.kovidgoyal.net/kitty/graphics-protocol/>

use base64::Engine;
use std::fmt::Write;

const CHUNK: usize = 4096;

/// Send `png` with the control keys in `keys`, split into chunks of at most
/// 4096 base64 bytes as the protocol requires.
fn send(out: &mut String, keys: &str, png: &[u8]) {
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let bytes = data.as_bytes();
    let n = bytes.len().div_ceil(CHUNK).max(1);
    for i in 0..n {
        let chunk = &data[i * CHUNK..((i + 1) * CHUNK).min(bytes.len())];
        let more = (i + 1 < n) as u8;
        if i == 0 {
            let _ = write!(out, "\x1b_G{keys},m={more};{chunk}\x1b\\");
        } else {
            let _ = write!(out, "\x1b_Gm={more};{chunk}\x1b\\");
        }
    }
}

/// Transmit an image and display it at the cursor, scaled into `cols`×`rows`
/// cells, without moving the cursor. No id is given, so later output can
/// never replace this image while it is still in the scrollback.
pub fn transmit_and_place(out: &mut String, png: &[u8], cols: usize, rows: usize) {
    send(out, &format!("a=T,f=100,q=2,C=1,c={cols},r={rows}"), png);
}

/// Which replies the terminal sends to a command.
#[derive(Clone, Copy)]
pub enum Replies {
    /// None at all: for output that nothing reads back.
    None,
    /// Errors only, such as `ENOENT` when a placement names an image the
    /// terminal no longer has.
    Errors,
}

impl Replies {
    fn q(self) -> u8 {
        match self {
            Replies::None => 2,
            Replies::Errors => 1,
        }
    }
}

/// Transmit an image to be placed later by id.
pub fn transmit(out: &mut String, png: &[u8], id: u32, replies: Replies) {
    send(out, &format!("a=t,f=100,q={},i={id}", replies.q()), png);
}

/// Show the rows `y..y+h` (in pixels) of a transmitted image at the cursor,
/// scaled into `cols`×`rows` cells.
#[allow(clippy::too_many_arguments)]
pub fn place(
    out: &mut String,
    id: u32,
    y: u32,
    w: u32,
    h: u32,
    cols: usize,
    rows: usize,
    replies: Replies,
) {
    let _ = write!(
        out,
        "\x1b_Ga=p,i={id},x=0,y={y},w={w},h={h},c={cols},r={rows},C=1,q={}\x1b\\",
        replies.q()
    );
}

/// A terminal's reply to a graphics command, from the body of the APC
/// string (between `ESC _` and `ESC \`), as (image id, error code). The code
/// is the message up to its first colon: `OK`, `ENOENT`, `EINVAL`, ...
pub fn parse_reply(body: &[u8]) -> Option<(u32, String)> {
    let s = std::str::from_utf8(body).ok()?.strip_prefix('G')?;
    let (control, message) = s.split_once(';')?;
    let id = control
        .split(',')
        .find_map(|kv| kv.strip_prefix("i="))?
        .parse()
        .ok()?;
    let code = message.split(':').next().unwrap_or_default().trim();
    Some((id, code.to_string()))
}

/// Remove every placement on screen, keeping image data for reuse.
pub fn delete_placements(out: &mut String) {
    out.push_str("\x1b_Ga=d,d=a,q=2\x1b\\");
}

/// Free a transmitted image.
pub fn delete_image(out: &mut String, id: u32) {
    let _ = write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_large_payloads() {
        let mut s = String::new();
        transmit_and_place(&mut s, &vec![0u8; 6000], 3, 2);
        // 6000 bytes -> 8000 base64 chars -> 2 chunks.
        assert_eq!(s.matches("\x1b_G").count(), 2);
        assert!(s.starts_with("\x1b_Ga=T,f=100,q=2,C=1,c=3,r=2,m=1;"));
        assert!(s.contains("\x1b\\\x1b_Gm=0;"));
    }

    #[test]
    fn parses_replies() {
        // kitty's wording, and Ghostty's.
        assert_eq!(
            parse_reply(b"Gi=77;ENOENT:Put command refers to non-existent image with id: 77"),
            Some((77, "ENOENT".into()))
        );
        assert_eq!(
            parse_reply(b"Gi=5,p=2;ENOENT: image not found"),
            Some((5, "ENOENT".into()))
        );
        assert_eq!(parse_reply(b"Gi=31;OK"), Some((31, "OK".into())));
        assert_eq!(parse_reply(b"G;EINVAL"), None);
        assert_eq!(parse_reply(b"Xi=1;OK"), None);
    }
}
