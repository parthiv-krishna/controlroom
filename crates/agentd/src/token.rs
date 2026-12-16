//! The per-launch agent token: @controlroom/pi authenticates its session's agent socket with it
//! (`hello`), so only the process the daemon launched for the session can use the socket.

use std::fmt;

/// A 256-bit random token as 64 lowercase hex characters. `Debug` does not print it.
#[derive(Clone, PartialEq, Eq)]
pub struct AgentToken(String);

impl AgentToken {
    /// Generates a fresh token from the OS random source.
    pub fn generate() -> Result<Self, getrandom::Error> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)?;
        Ok(Self(bytes.iter().map(|b| format!("{b:02x}")).collect()))
    }

    /// Parses a token produced by [`AgentToken::generate`].
    pub fn parse(s: &str) -> Option<Self> {
        (s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Self(s.to_owned()))
    }

    /// The token as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Compares in constant time (for equal lengths).
    pub fn matches(&self, other: &AgentToken) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .bytes()
                .zip(other.0.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0
    }
}

impl fmt::Debug for AgentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip_and_compare() {
        let token = AgentToken::generate().unwrap();
        let parsed = AgentToken::parse(token.as_str()).unwrap();
        assert!(token.matches(&parsed));
        assert!(!token.matches(&AgentToken::generate().unwrap()));
        assert!(AgentToken::parse("not-a-token").is_none());
        assert_eq!(format!("{token:?}"), "AgentToken(<redacted>)");
    }
}
