//! A ZIP with one file, and its faults. The file is stored, not compressed.

use super::crc32::crc32;

const FILE_NAME: &[u8] = b"hello.txt";
const DATA: &[u8] = b"Hello from odd break.\n";
/// 1 January 1980, the first date of ZIP. A clock time changes the bytes.
const DATE: u16 = 0x0021;
const LOCAL: u32 = 0x0403_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const END: u32 = 0x0605_4B50;
/// The size of an end record with no comment.
const END_SIZE: usize = 22;

/// The fields that the local header and the central directory both hold.
fn shared_fields(crc: u32) -> Vec<u8> {
    let size = DATA.len() as u32;
    let mut b = Vec::new();
    // The version to extract, the flags, the method (stored), and the time.
    for v in [10u16, 0, 0, 0, DATE] {
        b.extend(v.to_le_bytes());
    }
    for v in [crc, size, size] {
        b.extend(v.to_le_bytes());
    }
    b.extend((FILE_NAME.len() as u16).to_le_bytes());
    // The length of the extra field.
    b.extend(0u16.to_le_bytes());
    b
}

/// A ZIP that holds `crc` in both headers, and `offset` as the place of the
/// local header.
fn build(crc: u32, offset: u32) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(LOCAL.to_le_bytes());
    b.extend(shared_fields(crc));
    b.extend(FILE_NAME);
    b.extend(DATA);

    let central = b.len();
    b.extend(CENTRAL.to_le_bytes());
    // The version that made the file.
    b.extend(10u16.to_le_bytes());
    b.extend(shared_fields(crc));
    // The length of the comment, the disk, and the attributes.
    b.extend([0; 10]);
    b.extend(offset.to_le_bytes());
    b.extend(FILE_NAME);
    let central_size = b.len() - central;

    b.extend(END.to_le_bytes());
    // This disk, the disk of the directory, and the entries: here and in all.
    for v in [0u16, 0, 1, 1] {
        b.extend(v.to_le_bytes());
    }
    b.extend((central_size as u32).to_le_bytes());
    b.extend((central as u32).to_le_bytes());
    // The length of the comment.
    b.extend(0u16.to_le_bytes());
    b
}

/// The CRC-32 does not match the data.
pub fn bad_crc() -> Vec<u8> {
    build(!crc32(DATA), 0)
}

/// The end record is missing.
pub fn no_end_record() -> Vec<u8> {
    let mut b = build(crc32(DATA), 0);
    b.truncate(b.len() - END_SIZE);
    b
}

/// The central directory points one byte after the local header.
pub fn bad_offset() -> Vec<u8> {
    build(crc32(DATA), 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    /// Each problem of the file. It does not stop at the first one.
    fn problems(b: &[u8]) -> Vec<&'static str> {
        let mut found = Vec::new();
        let local = 0;
        let data = local + 30 + FILE_NAME.len();
        let central = data + DATA.len();
        if u32_at(b, local) != LOCAL {
            found.push("no local header");
        }
        if u32_at(b, central) != CENTRAL {
            found.push("no central directory");
        }
        let sum = crc32(&b[data..central]);
        if u32_at(b, local + 14) != sum {
            found.push("local crc");
        }
        if u32_at(b, central + 16) != sum {
            found.push("central crc");
        }
        for at in [local + 18, local + 22, central + 20, central + 24] {
            if u32_at(b, at) as usize != DATA.len() {
                found.push("size");
            }
        }
        if u32_at(b, central + 42) as usize != local {
            found.push("offset of the local header");
        }
        let end = central + 46 + FILE_NAME.len();
        if b.len() != end + END_SIZE || u32_at(b, end) != END {
            found.push("no end record");
        } else if u32_at(b, end + 12) as usize != end - central
            || u32_at(b, end + 16) as usize != central
        {
            found.push("end record");
        }
        found
    }

    #[test]
    fn the_valid_file_has_no_problem() {
        assert!(problems(&build(crc32(DATA), 0)).is_empty());
    }

    #[test]
    fn bad_crc_has_only_a_wrong_crc() {
        assert_eq!(problems(&bad_crc()), ["local crc", "central crc"]);
    }

    #[test]
    fn no_end_record_has_only_no_end_record() {
        assert_eq!(problems(&no_end_record()), ["no end record"]);
    }

    #[test]
    fn bad_offset_has_only_a_wrong_offset() {
        assert_eq!(problems(&bad_offset()), ["offset of the local header"]);
    }
}
