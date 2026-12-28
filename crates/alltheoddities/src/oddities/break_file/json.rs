//! A JSON object with two fields, and its faults.

const VALID: &str = "{\n  \"name\": \"odd\",\n  \"count\": 3\n}\n";

/// A comma comes before the last `}`.
pub fn trailing_comma() -> Vec<u8> {
    VALID.replace("3\n}", "3,\n}").into_bytes()
}

/// The last `}` is missing.
pub fn no_close() -> Vec<u8> {
    VALID.replace("}\n", "").into_bytes()
}

/// The value of `name` holds the byte `0xFF`, which UTF-8 never has.
pub fn bad_utf8() -> Vec<u8> {
    let mut b = VALID.as_bytes().to_vec();
    if let Some(at) = VALID.find("odd") {
        b[at] = 0xFF;
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The error of a JSON parser. None for a valid file.
    fn error(bytes: &[u8]) -> Option<String> {
        serde_json::from_slice::<serde_json::Value>(bytes)
            .err()
            .map(|e| e.to_string())
    }

    #[test]
    fn the_valid_file_parses() {
        assert_eq!(error(VALID.as_bytes()), None);
    }

    // Each test also takes the fault out again. The valid file that comes
    // back proves that the file has no second fault.

    #[test]
    fn trailing_comma_has_only_one_comma_more() {
        let b = trailing_comma();
        assert!(error(&b).unwrap().contains("trailing comma"));
        let text = String::from_utf8(b).unwrap();
        assert_eq!(text.replace("3,", "3"), VALID);
    }

    #[test]
    fn no_close_has_only_no_close() {
        let b = no_close();
        assert!(error(&b).unwrap().contains("EOF"));
        assert_eq!([&b[..], b"}\n"].concat(), VALID.as_bytes());
    }

    #[test]
    fn bad_utf8_has_only_one_bad_byte() {
        let b = bad_utf8();
        assert!(error(&b).unwrap().contains("unicode"));
        let fixed: Vec<u8> = b
            .iter()
            .map(|b| if *b == 0xFF { b'o' } else { *b })
            .collect();
        assert_eq!(fixed, VALID.as_bytes());
    }
}
