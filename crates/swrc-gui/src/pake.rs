//! Linking two computers with a short code, without giving the code away.
//!
//! The code is far too short to be a key: nothing made from it may travel
//! over the network that could be compared with a code. A
//! password-authenticated key exchange sees to that: a wrong guess costs a
//! whole attempt with the other side, which counts them, and leaves nothing
//! to try other codes on.
//!
//! The exchange is OPAQUE (RFC 9807), from Meta's `opaque-ke` (Apache-2.0 or
//! MIT; reviewed by NCC Group in 2021); nothing cryptographic is made up
//! here. In its terms the computer showing the code is the server, which
//! registers the code with itself and forgets it with the code, and the one
//! where it's typed is the client. Three messages: `hello`, `answer`,
//! `finish`. Both computers' ids and names are part of what is proved, so
//! nobody in between can change them.

use opaque_ke::{
    CipherSuite, ClientLogin, ClientLoginFinishParameters, ClientRegistration, ClientRegistrationFinishParameters, CredentialFinalization,
    CredentialRequest, CredentialResponse, Identifiers, RegistrationResponse, ServerLogin, ServerLoginParameters, ServerRegistration,
    ServerSetup,
};
use rand::rngs::OsRng;

struct Suite;

impl CipherSuite for Suite {
    type OprfCs = opaque_ke::Ristretto255;
    type KeyExchange = opaque_ke::TripleDh<opaque_ke::Ristretto255, sha2::Sha512>;
    // A slow hash protects a password file that is stolen later. This one
    // lives five minutes in memory, next to the code itself.
    type Ksf = opaque_ke::ksf::Identity;
}

/// The one "account" of the computer showing a code.
const WHO: &[u8] = b"homeport link";

/// Both sides' ids and names, as they are proved: each with its length.
fn context(typing: (&str, &str), showing: (&str, &str)) -> Vec<u8> {
    let mut c = b"homeport link 3".to_vec();
    for p in [typing.0, typing.1, showing.0, showing.1] {
        c.extend_from_slice(&(p.len() as u32).to_le_bytes());
        c.extend_from_slice(p.as_bytes());
    }
    c
}

/// The link's secret, from the exchange's key.
fn secret(key: &[u8]) -> Option<Vec<u8>> {
    struct Len32;
    impl ring::hkdf::KeyType for Len32 {
        fn len(&self) -> usize {
            32
        }
    }
    let mut out = vec![0u8; 32];
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, b"homeport link 3").extract(key);
    prk.expand(&[b"secret"], Len32).ok()?.fill(&mut out).ok()?;
    Some(out)
}

/// The computer showing `code`, for as long as it shows it.
pub struct Showing {
    setup: ServerSetup<Suite>,
    file: ServerRegistration<Suite>,
}

/// It has answered a `hello` and waits for the `finish`.
pub struct Answered {
    state: ServerLogin<Suite>,
    context: Vec<u8>,
}

impl Showing {
    pub fn new(code: &str) -> Option<Showing> {
        let setup = ServerSetup::<Suite>::new(&mut OsRng);
        let asks = ClientRegistration::<Suite>::start(&mut OsRng, code.as_bytes()).ok()?;
        let reply: RegistrationResponse<Suite> = ServerRegistration::<Suite>::start(&setup, asks.message, WHO).ok()?.message;
        let done = asks.state.finish(&mut OsRng, code.as_bytes(), reply, ClientRegistrationFinishParameters::default()).ok()?;
        Some(Showing { setup, file: ServerRegistration::finish(done.message) })
    }

    /// The answer to a `hello`. Whoever gets it can check one guess with
    /// it, so every answer counts as a try. `typing` and `showing`: each
    /// side's id and name.
    pub fn answer(&self, hello: &[u8], typing: (&str, &str), showing: (&str, &str)) -> Option<(Answered, Vec<u8>)> {
        let context = context(typing, showing);
        let ask = CredentialRequest::deserialize(hello).ok()?;
        let r = ServerLogin::start(&mut OsRng, &self.setup, Some(self.file.clone()), ask, WHO, params(&context)).ok()?;
        let answer = r.message.serialize().to_vec();
        Some((Answered { state: r.state, context }, answer))
    }
}

fn params(context: &[u8]) -> ServerLoginParameters<'_, '_> {
    ServerLoginParameters { context: Some(context), identifiers: Identifiers::default() }
}

impl Answered {
    /// The link's secret, if the other side knew the code.
    pub fn finish(self, finish: &[u8]) -> Option<Vec<u8>> {
        let last = CredentialFinalization::deserialize(finish).ok()?;
        secret(&self.state.finish(last, params(&self.context)).ok()?.session_key)
    }
}

/// The computer where the code is typed.
pub struct Typing {
    state: ClientLogin<Suite>,
    code: String,
}

impl Typing {
    /// What to say first: a `hello` that tells nothing about the code.
    pub fn new(code: &str) -> Option<(Typing, Vec<u8>)> {
        let r = ClientLogin::<Suite>::start(&mut OsRng, code.as_bytes()).ok()?;
        Some((Typing { state: r.state, code: code.to_owned() }, r.message.serialize().to_vec()))
    }

    /// The `finish` to send and the link's secret. None: the other side
    /// shows another code (or doesn't know its own); nothing is sent then.
    pub fn finish(self, answer: &[u8], typing: (&str, &str), showing: (&str, &str)) -> Option<(Vec<u8>, Vec<u8>)> {
        let context = context(typing, showing);
        let answer = CredentialResponse::deserialize(answer).ok()?;
        let how = ClientLoginFinishParameters { context: Some(&context), ..Default::default() };
        let r = self.state.finish(&mut OsRng, self.code.as_bytes(), answer, how).ok()?;
        Some((r.message.serialize().to_vec(), secret(&r.session_key)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECK: (&str, &str) = ("aa11", "Deck");
    const PC: (&str, &str) = ("bb22", "PC");

    #[test]
    fn the_right_code_gives_both_one_secret() {
        let pc = Showing::new("12345678").unwrap();
        let mut seen = Vec::new();
        for _ in 0..2 {
            let (deck, hello) = Typing::new("12345678").unwrap();
            let (waiting, answer) = pc.answer(&hello, DECK, PC).unwrap();
            let (last, theirs) = deck.finish(&answer, DECK, PC).unwrap();
            let ours = waiting.finish(&last).unwrap();
            assert_eq!(ours, theirs);
            assert_eq!(ours.len(), 32);
            seen.push(ours);
        }
        assert_ne!(seen[0], seen[1], "a new secret every time");
    }

    #[test]
    fn a_wrong_code_ends_it_before_anything_more_is_said() {
        let pc = Showing::new("12345678").unwrap();
        let (deck, hello) = Typing::new("12345679").unwrap();
        let (_, answer) = pc.answer(&hello, DECK, PC).unwrap();
        assert!(deck.finish(&answer, DECK, PC).is_none());
        // And a made-up last message is refused.
        let (_, hello) = Typing::new("12345678").unwrap();
        let (waiting, _) = pc.answer(&hello, DECK, PC).unwrap();
        assert!(waiting.finish(&[7; 64]).is_none());
        assert!(pc.answer(b"nonsense", DECK, PC).is_none());
    }

    /// Someone in between can't put another computer's id or name in.
    #[test]
    fn ids_and_names_are_part_of_the_proof() {
        let pc = Showing::new("12345678").unwrap();
        for (typing, showing) in [(("aa11", "Dec"), PC), (("aa1", "1Deck"), PC), (DECK, ("cc33", "PC"))] {
            let (deck, hello) = Typing::new("12345678").unwrap();
            let (_, answer) = pc.answer(&hello, typing, showing).unwrap();
            assert!(deck.finish(&answer, DECK, PC).is_none());
        }
    }

    /// What a false computer that says it shows a code gets is random bytes
    /// whatever was typed, and its one answer is made from one guess.
    #[test]
    fn a_false_computer_gets_one_guess() {
        let (deck, hello) = Typing::new("12345678").unwrap();
        let (again, other) = Typing::new("12345678").unwrap();
        assert_ne!(hello, other, "nothing in it can be compared with a code");
        let guess = Showing::new("00000000").unwrap();
        let (_, answer) = guess.answer(&hello, DECK, PC).unwrap();
        assert!(deck.finish(&answer, DECK, PC).is_none());
        // An answer meant for another attempt is no use either.
        let right = Showing::new("12345678").unwrap();
        let (_, answer) = right.answer(&hello, DECK, PC).unwrap();
        assert!(again.finish(&answer, DECK, PC).is_none());
    }
}
