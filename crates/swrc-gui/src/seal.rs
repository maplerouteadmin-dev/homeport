//! Encryption for save sync: fresh keys for every connection, then sealed
//! messages. Everything cryptographic comes from `ring` (X25519, HKDF,
//! ChaCha20-Poly1305); here it's only put together.
//!
//! The link's secret alone isn't enough to keep the traffic private: up to
//! 0.2.0 it was made from a 6-digit code and two numbers sent in the open,
//! so someone who recorded the linking could work it out. Each connection
//! therefore also does a key exchange with throwaway keys: a recording is
//! worth nothing, even to someone who learns the secret later. The secret's
//! part is to prove who is at the other end.

use ring::{aead, agreement, hkdf};
use std::io::{Error, Result};

/// Random bytes from the operating system.
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("the system's random numbers");
    b
}

/// One side's throwaway key for one connection.
pub struct Offer {
    mine: agreement::EphemeralPrivateKey,
    pub public: Vec<u8>,
}

struct Len32;
impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        32
    }
}

impl Offer {
    pub fn new() -> Offer {
        let mine = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &ring::rand::SystemRandom::new()).expect("a new key");
        let public = mine.compute_public_key().expect("its public half").as_ref().to_vec();
        Offer { mine, public }
    }

    /// What both sides now share, mixed with `secret`.
    fn agree(self, theirs: &[u8], secret: &[u8]) -> Result<hkdf::Prk> {
        agreement::agree_ephemeral(self.mine, &agreement::UnparsedPublicKey::new(&agreement::X25519, theirs), |shared| {
            hkdf::Salt::new(hkdf::HKDF_SHA256, secret).extract(shared)
        })
        .map_err(|_| Error::other("bad key"))
    }

    /// A new link's secret (`mix`: the code and both sides' numbers).
    pub fn link_secret(self, theirs: &[u8], mix: &[u8]) -> Result<Vec<u8>> {
        let prk = self.agree(theirs, mix)?;
        let mut out = vec![0u8; 32];
        prk.expand(&[b"homeport link 2"], Len32).and_then(|o| o.fill(&mut out)).map_err(|_| Error::other("no key"))?;
        Ok(out)
    }

    /// The sealed channel of one connection. `about` is a hash of
    /// everything said so far, the same on both sides; `asked`: whether
    /// this side opened the connection.
    pub fn channel(self, theirs: &[u8], secret: &[u8], about: &[u8], asked: bool) -> Result<Sealed> {
        let prk = self.agree(theirs, secret)?;
        let key = |who: &[u8]| {
            prk.expand(&[b"homeport sync 2 ", who, about], &aead::CHACHA20_POLY1305)
                .map(|okm| aead::LessSafeKey::new(okm.into()))
                .map_err(|_| Error::other("no key"))
        };
        let (asker, answerer) = (key(b"asker ")?, key(b"answerer ")?);
        let (out, inn) = if asked { (asker, answerer) } else { (answerer, asker) };
        Ok(Sealed { out, inn, sent: 0, got: 0 })
    }
}

/// A connection's two keys (one each way) and how many messages each has
/// sealed. The keys are new for every connection and the count never goes
/// back, so no nonce is used twice; a message changed, repeated, dropped or
/// out of order doesn't open.
pub struct Sealed {
    out: aead::LessSafeKey,
    inn: aead::LessSafeKey,
    sent: u64,
    got: u64,
}

fn nonce(n: u64) -> aead::Nonce {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_le_bytes());
    aead::Nonce::assume_unique_for_key(b)
}

impl Sealed {
    pub fn seal(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let mut b = Vec::with_capacity(data.len() + 16);
        b.extend_from_slice(data);
        self.out.seal_in_place_append_tag(nonce(self.sent), aead::Aad::empty(), &mut b).map_err(|_| Error::other("couldn't seal"))?;
        self.sent += 1;
        Ok(b)
    }

    pub fn open(&mut self, mut b: Vec<u8>) -> Result<Vec<u8>> {
        let n = self.inn.open_in_place(nonce(self.got), aead::Aad::empty(), &mut b).map_err(|_| Error::other("message failed its check"))?.len();
        self.got += 1;
        b.truncate(n);
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(secret_a: &[u8], secret_b: &[u8], about_b: &[u8]) -> (Sealed, Sealed) {
        let (a, b) = (Offer::new(), Offer::new());
        let (pa, pb) = (a.public.clone(), b.public.clone());
        (a.channel(&pb, secret_a, b"about", true).unwrap(), b.channel(&pa, secret_b, about_b, false).unwrap())
    }

    #[test]
    fn opens_only_what_was_sealed_in_order() {
        let (mut a, mut b) = pair(b"secret", b"secret", b"about");
        let (one, two) = (a.seal(b"one").unwrap(), a.seal(b"one").unwrap());
        assert_ne!(one, two, "the same words look different each time");
        assert!(!one.windows(3).any(|w| w == b"one"));
        assert!(b.open(two.clone()).is_err(), "out of order");
        assert_eq!(b.open(one.clone()).unwrap(), b"one");
        assert!(b.open(one).is_err(), "repeated");
        let mut changed = two.clone();
        changed[0] ^= 1;
        assert!(b.open(changed).is_err(), "changed");
        assert_eq!(b.open(two).unwrap(), b"one");
        // The other way has its own key.
        let back = b.seal(b"yes").unwrap();
        assert!(b.open(back.clone()).is_err());
        assert_eq!(a.open(back).unwrap(), b"yes");
    }

    #[test]
    fn needs_the_same_secret_and_the_same_talk() {
        let (mut a, mut b) = pair(b"secret", b"other", b"about");
        assert!(b.open(a.seal(b"x").unwrap()).is_err());
        let (mut a, mut b) = pair(b"secret", b"secret", b"something else");
        assert!(b.open(a.seal(b"x").unwrap()).is_err());
        let (mut a, _) = pair(b"secret", b"secret", b"about");
        let (_, mut b) = pair(b"secret", b"secret", b"about");
        assert!(b.open(a.seal(b"x").unwrap()).is_err(), "another connection's keys");
    }

    #[test]
    fn both_sides_of_a_link_get_one_secret() {
        let (a, b) = (Offer::new(), Offer::new());
        let (pa, pb) = (a.public.clone(), b.public.clone());
        let (sa, sb) = (a.link_secret(&pb, b"mix").unwrap(), b.link_secret(&pa, b"mix").unwrap());
        assert_eq!(sa, sb);
        assert_eq!(sa.len(), 32);
    }
}
