//! The key that makes a second try of a write safe.

use std::time::{Duration, Instant, SystemTime};

use zeroize::Zeroizing;

/// 6 bits for each character, so this is enough for 128 bits. It is also the least that the server accepts.
const LENGTH: usize = 22;

/// The key of one write. It is a secret: it has no `Debug`, and it goes only into the head of a request.
pub(crate) struct WriteKey {
    text: Zeroizing<String>,
    /// How long the server keeps the key.
    life: Duration,
    /// The moment before the first try, on two clocks. The first one can stand still while the computer sleeps,
    /// and a person can change the second one.
    start: Instant,
    start_time: SystemTime,
}

impl WriteKey {
    pub fn new(random: &[u8; 16], life: Duration) -> Self {
        let mut rest = Zeroizing::new(u128::from_le_bytes(*random));
        // It never grows, because a larger one would leave the old one in the memory.
        let mut text = Zeroizing::new(String::with_capacity(LENGTH));
        for _ in 0..LENGTH {
            text.push(letter((*rest & 63) as u8));
            *rest >>= 6;
        }
        WriteKey { text, life, start: Instant::now(), start_time: SystemTime::now() }
    }

    pub fn secret(&self) -> &str {
        &self.text
    }

    /// The server can have another time now. The shorter one holds.
    pub fn shorten(&mut self, life: Duration) {
        self.life = self.life.min(life);
    }

    /// Tells if another try can start. That is far from the end of the key, where the write could be saved again.
    pub fn can_repeat(&self) -> bool {
        self.can_repeat_at(Instant::now(), SystemTime::now())
    }

    fn can_repeat_at(&self, now: Instant, time: SystemTime) -> bool {
        let half = self.life / 2;
        // A clock that went back does not tell the age.
        let is_young = time.duration_since(self.start_time).is_ok_and(|age| age <= half);
        is_young && now.saturating_duration_since(self.start) <= half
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

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn a_key_has_all_bits_of_the_random_number() {
        let letters: HashSet<char> = (0..64).map(letter).collect();
        assert_eq!(letters.len(), 64);
        assert!(letters.iter().all(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)));

        let mut keys = HashSet::new();
        for bit in 0..128 {
            let key = WriteKey::new(&(1_u128 << bit).to_le_bytes(), HOUR);
            assert_eq!(key.secret().len(), 22);
            keys.insert(key.secret().to_owned());
        }
        assert_eq!(keys.len(), 128);
    }

    #[test]
    fn a_repetition_starts_only_in_the_first_half_of_the_time() {
        let mut key = WriteKey::new(&[0; 16], HOUR);
        let after = |key: &WriteKey, now: u64, time: u64| {
            let (now, time) = (Duration::from_secs(now), Duration::from_secs(time));
            key.can_repeat_at(key.start + now, key.start_time + time)
        };
        assert!(after(&key, 0, 0) && after(&key, 1800, 1800));
        assert!(!after(&key, 1801, 1800));
        // The computer was asleep.
        assert!(!after(&key, 5, 1801));
        // Somebody set the clock back.
        let before = key.start_time - Duration::from_secs(1);
        assert!(!key.can_repeat_at(key.start, before));

        key.shorten(2 * HOUR);
        assert!(!after(&key, 1801, 1801), "the time does not get longer");
        key.shorten(Duration::from_secs(60));
        assert!(after(&key, 30, 30) && !after(&key, 31, 31));
    }
}
