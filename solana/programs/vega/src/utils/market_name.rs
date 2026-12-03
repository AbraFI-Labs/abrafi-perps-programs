//! Fixed-width market-name comparison, shared by the fill paths.

/// Compare a fixed 32-byte market name (null-padded) against a string.
pub(crate) fn market_name_matches(name: &[u8; 32], s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() > 32 {
        return false;
    }
    for (i, b) in name.iter().enumerate() {
        if i < bytes.len() {
            if *b != bytes[i] {
                return false;
            }
        } else if *b != 0 {
            return false;
        }
    }
    true
}
