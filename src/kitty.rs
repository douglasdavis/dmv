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

/// Transmit an image to be placed later by id.
pub fn transmit(out: &mut String, png: &[u8], id: u32) {
    send(out, &format!("a=t,f=100,q=2,i={id}"), png);
}

/// Show the rows `y..y+h` (in pixels) of a transmitted image at the cursor,
/// scaled into `cols`×`rows` cells.
pub fn place(out: &mut String, id: u32, y: u32, w: u32, h: u32, cols: usize, rows: usize) {
    let _ = write!(
        out,
        "\x1b_Ga=p,i={id},x=0,y={y},w={w},h={h},c={cols},r={rows},C=1,q=2\x1b\\"
    );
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
}
