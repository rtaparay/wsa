// WSA-Next © 2026 Marek Wesołowski - wesmar
//! SHA-256 digests as the manifest writes them (64 hex digits, lower-case when shown).

use serde::{Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// A SHA-256 digest. Read from 64 ASCII hex digits of either case, shown in lower case (the
/// C++ lower-cased the text and compared it as text: the same thing).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha256Digest(pub [u8; 32]);

/// The text is not 64 ASCII hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadDigest;

impl fmt::Display for BadDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not 64 hex digits")
    }
}

impl std::error::Error for BadDigest {}

impl Sha256Digest {
    /// Reads 64 ASCII hex digits (upper or lower case); nothing else.
    pub fn from_hex(text: &str) -> Result<Self, BadDigest> {
        let bytes = text.as_bytes();
        if bytes.len() != 64 {
            return Err(BadDigest);
        }
        let mut out = [0u8; 32];
        for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
            out[i] = (nibble(pair[0]).ok_or(BadDigest)? << 4) | nibble(pair[1]).ok_or(BadDigest)?;
        }
        Ok(Self(out))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lower-case hex, as the manifest and the install state keep it.
    pub fn to_hex(&self) -> String {
        self.to_string()
    }
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl FromStr for Sha256Digest {
    type Err = BadDigest;
    fn from_str(s: &str) -> Result<Self, BadDigest> {
        Self::from_hex(s)
    }
}

impl From<[u8; 32]> for Sha256Digest {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Sha256Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256Digest({self})")
    }
}

impl Serialize for Sha256Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let text = "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855";
        let d = Sha256Digest::from_hex(text).unwrap();
        assert_eq!(d.to_hex(), text.to_ascii_lowercase());
        assert_eq!(d.0[0], 0xe3);
        assert_eq!(d.0[31], 0x55);
    }

    #[test]
    fn bad_hex() {
        let good = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert!(Sha256Digest::from_hex(&good[..63]).is_err());
        assert!(Sha256Digest::from_hex(&format!("{good}0")).is_err());
        assert!(Sha256Digest::from_hex(&good.replace('e', "g")).is_err());
        assert!(Sha256Digest::from_hex(&good.replacen('e', " ", 1)).is_err());
        // Fullwidth digits are not ASCII hex (and are more than one byte).
        assert!(Sha256Digest::from_hex(&format!("\u{FF10}{}", &good[3..])).is_err());
        assert!(Sha256Digest::from_hex("").is_err());
    }
}
