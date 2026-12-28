//! A PNG of 4 by 4 pixels in one colour, and its faults.
//!
//! The image data is stored in the zlib stream, not compressed.

use super::crc32::crc32;

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const SIDE: usize = 4;
const PIXEL: [u8; 3] = [0xC0, 0x84, 0xFC];

/// The rows of the image. Each row starts with its filter, 0 for none.
fn rows(count: usize) -> Vec<u8> {
    let mut row = vec![0];
    for _ in 0..SIDE {
        row.extend(PIXEL);
    }
    row.repeat(count)
}

/// The checksum of zlib.
fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for byte in bytes {
        a = (a + u32::from(*byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    b << 16 | a
}

/// A zlib stream with one stored block. `data` has fewer than 65536 bytes.
fn zlib(data: &[u8]) -> Vec<u8> {
    let len = data.len() as u16;
    // The header of zlib, then the header of the last block, stored.
    let mut b = vec![0x78, 0x01, 0x01];
    b.extend(len.to_le_bytes());
    b.extend((!len).to_le_bytes());
    b.extend(data);
    b.extend(adler32(data).to_be_bytes());
    b
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut body = kind.to_vec();
    body.extend(data);
    let mut b = (data.len() as u32).to_be_bytes().to_vec();
    b.extend(&body);
    b.extend(crc32(&body).to_be_bytes());
    b
}

fn header() -> Vec<u8> {
    let side = (SIDE as u32).to_be_bytes();
    let mut b = [side, side].concat();
    // 8 bits for each channel, RGB, and the default of each other field.
    b.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &b)
}

fn image(count: usize) -> Vec<u8> {
    chunk(b"IDAT", &zlib(&rows(count)))
}

/// The CRC of the `IDAT` chunk is wrong.
pub fn bad_crc() -> Vec<u8> {
    let mut image = image(SIDE);
    // The CRC is the last field of a chunk.
    if let Some(last) = image.last_mut() {
        *last = !*last;
    }
    [SIGNATURE, &header(), &image, &chunk(b"IEND", b"")].concat()
}

/// The `IEND` chunk is missing.
pub fn no_iend() -> Vec<u8> {
    [SIGNATURE, &header(), &image(SIDE)].concat()
}

/// The image data has one row less than the header says.
pub fn short_data() -> Vec<u8> {
    let image = image(SIDE - 1);
    [SIGNATURE, &header(), &image, &chunk(b"IEND", b"")].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> Vec<u8> {
        [SIGNATURE, &header(), &image(SIDE), &chunk(b"IEND", b"")].concat()
    }

    /// Each problem of the file. It does not stop at the first one.
    fn problems(b: &[u8]) -> Vec<String> {
        let mut found = Vec::new();
        if !b.starts_with(SIGNATURE) {
            found.push("signature".to_owned());
        }
        let mut kinds = Vec::new();
        let mut at = SIGNATURE.len();
        while at < b.len() {
            let len = u32::from_be_bytes(b[at..at + 4].try_into().unwrap()) as usize;
            let body = &b[at + 4..at + 8 + len];
            let kind = String::from_utf8_lossy(&body[..4]).into_owned();
            let crc = u32::from_be_bytes(b[at + 8 + len..at + 12 + len].try_into().unwrap());
            if crc != crc32(body) {
                found.push(format!("crc of {kind}"));
            }
            if kind == "IDAT" {
                let data = &body[4 + 7..body.len() - 4];
                if body[4..] != zlib(data) {
                    found.push("zlib".to_owned());
                }
                if data != rows(SIDE) {
                    found.push(format!("{} bytes of data", data.len()));
                }
            }
            kinds.push(kind);
            at += 12 + len;
        }
        if kinds != ["IHDR", "IDAT", "IEND"] {
            found.push(format!("chunks {}", kinds.join(" ")));
        }
        found
    }

    #[test]
    fn adler32_gives_a_known_value() {
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn the_valid_file_has_no_problem() {
        assert_eq!(problems(&valid()), Vec::<String>::new());
    }

    #[test]
    fn bad_crc_has_only_a_wrong_crc() {
        assert_eq!(problems(&bad_crc()), ["crc of IDAT"]);
    }

    #[test]
    fn no_iend_has_only_no_iend() {
        assert_eq!(problems(&no_iend()), ["chunks IHDR IDAT"]);
    }

    #[test]
    fn short_data_has_only_too_few_rows() {
        // Three rows of 13 bytes, and not four.
        assert_eq!(problems(&short_data()), ["39 bytes of data"]);
    }
}
