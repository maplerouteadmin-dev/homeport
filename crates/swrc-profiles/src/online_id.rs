//! What a game shows Homeport's online play server when it signs in, in
//! place of the token Nintendo's account server gives a console:
//!
//! `homeport.<account>.2-<proof>-<invite key>`
//!
//! - account: the player's number (16 hex digits), which other players see.
//! - proof: only this player's computers can make it, and it's another one
//!   for every server. The server keeps the first one it gets for an
//!   account and takes no other afterwards.
//! - invite key: from the host's invite. Without it the server signs nobody
//!   in (unless the host still lets in friends who joined before 0.4.4).
//!
//! Homeport before 0.4.4 sends `homeport.<account>.placeholder`, and its
//! servers read the account only, so either side may be older.

/// Hex digits in a proof.
const PROOF: usize = 64;
/// Letters and digits in an invite's key.
pub const KEY_LEN: usize = 24;

#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    pub account: u64,
    /// Empty: from Homeport before 0.4.4 (or joined without one).
    pub proof: String,
    /// Empty: joined without the key.
    pub key: String,
}

fn hex_digits(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `s` looks like an invite's key.
pub fn valid_key(s: &str) -> bool {
    s.len() == KEY_LEN && s.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

impl Token {
    pub fn text(&self) -> String {
        if self.proof.is_empty() {
            format!("homeport.{:016x}.placeholder", self.account)
        } else {
            format!("homeport.{:016x}.2-{}-{}", self.account, self.proof, self.key)
        }
    }

    /// Reads a whole token.
    pub fn read(s: &str) -> Option<Token> {
        let (account, rest) = s.strip_prefix("homeport.")?.split_once('.')?;
        if account.len() != 16 || !hex_digits(account) {
            return None;
        }
        let account = u64::from_str_radix(account, 16).ok()?;
        if rest == "placeholder" {
            return Some(Token { account, proof: String::new(), key: String::new() });
        }
        let (proof, key) = rest.strip_prefix("2-")?.split_once('-')?;
        let good = proof.len() == PROOF && hex_digits(proof) && (key.is_empty() || valid_key(key));
        good.then(|| Token { account, proof: proof.to_owned(), key: key.to_owned() })
    }

    /// Finds the token inside a game's sign-in message.
    pub fn find(b: &[u8]) -> Option<Token> {
        const START: &[u8] = b"homeport.";
        let at = b.windows(START.len()).position(|w| w == START)?;
        let len = b[at..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'.' || **c == b'-').count();
        Token::read(std::str::from_utf8(&b[at..at + len]).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_read_back() {
        let key = "abcdefghijkl012345678901";
        for (proof, key) in [("", ""), (&*"5a".repeat(32), key), (&*"5a".repeat(32), "")] {
            let t = Token { account: 0xdef6_6da4_4dc6_8221, proof: proof.into(), key: key.into() };
            let s = t.text();
            assert!(Token::read(&s) == Some(t.clone()), "{s}");
            // As servers before 0.4.4 read it.
            let old = s.strip_prefix("homeport.").and_then(|t| t.split('.').next()).and_then(|h| u64::from_str_radix(h, 16).ok());
            assert_eq!(old, Some(t.account));
            let inside = [&b"\x03\0\0\0\x26\0"[..], s.as_bytes(), b"\0\x04\0\0"].concat();
            assert!(Token::find(&inside) == Some(t));
        }
        for bad in ["", "homeport.1.placeholder", "homeport.def66da44dc68221.", "homeport.def66da44dc68221.2--", "homeport.+ef66da44dc68221.placeholder"] {
            assert!(Token::read(bad).is_none(), "{bad}");
        }
        assert!(Token::find(b"nothing here").is_none());
    }
}
