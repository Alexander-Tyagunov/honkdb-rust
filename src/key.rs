//! The key that makes a second try of a write safe.

use std::time::Duration;

use zeroize::Zeroizing;

use crate::moment::Moment;

/// 6 bits for each character, so this is enough for 128 bits. It is also the least that the server accepts.
const LENGTH: usize = 22;

/// The key of one write. It is a secret: it has no `Debug`, and it goes only into the head of a request.
pub(crate) struct WriteKey {
    text: Zeroizing<String>,
    /// How long the server keeps the key.
    life: Duration,
    /// The moment before the first try sends its first byte.
    start: Moment,
}

impl WriteKey {
    pub fn new(random: &[u8; 16], life: Duration, start: Moment) -> Self {
        let mut rest = Zeroizing::new(u128::from_le_bytes(*random));
        // It never grows, because a larger one would leave the old one in the memory.
        let mut text = Zeroizing::new(String::with_capacity(LENGTH));
        for _ in 0..LENGTH {
            text.push(letter((*rest & 63) as u8));
            *rest >>= 6;
        }
        WriteKey { text, life, start }
    }

    pub fn secret(&self) -> &str {
        &self.text
    }

    /// The server can have another time now. The shorter one holds.
    pub fn shorten(&mut self, life: Duration) {
        self.life = self.life.min(life);
    }

    /// Tells if another try can start. That is far from the end of the key, where the write could be saved again.
    pub fn can_repeat(&self, now: Moment) -> bool {
        self.start.is_within(self.life / 2, now)
    }
}

/// `bits` is less than 64.
fn letter(bits: u8) -> char {
    char::from(match bits {
        0..=25 => b'A' + bits,
        26..=51 => b'a' + (bits - 26),
        52..=61 => b'0' + (bits - 52),
        62 => b'-',
        _ => b'_',
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::moment::Clocks;

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn a_key_has_all_bits_of_the_random_number() {
        let letters: HashSet<char> = (0..64).map(letter).collect();
        assert_eq!(letters.len(), 64);
        assert!(letters.iter().all(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)));

        let (mut keys, now) = (HashSet::new(), Clocks::default().now());
        for bit in 0..128 {
            let key = WriteKey::new(&(1_u128 << bit).to_le_bytes(), HOUR, now);
            assert_eq!(key.secret().len(), 22);
            keys.insert(key.secret().to_owned());
        }
        assert_eq!(keys.len(), 128);
    }

    #[test]
    fn a_repetition_starts_only_in_the_first_half_of_the_shortest_time() {
        let start = Clocks::default().now();
        let mut key = WriteKey::new(&[0; 16], HOUR, start);
        let after = |key: &WriteKey, seconds: u64| {
            let passed = Duration::from_secs(seconds);
            key.can_repeat(start.moved(passed, passed, Duration::ZERO))
        };
        assert!(after(&key, 0) && after(&key, 1800) && !after(&key, 1801));
        key.shorten(2 * HOUR);
        assert!(!after(&key, 1801), "the time does not get longer");
        key.shorten(Duration::from_secs(60));
        assert!(after(&key, 30) && !after(&key, 31));
    }
}
