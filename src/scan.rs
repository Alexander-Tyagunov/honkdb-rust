//! Goes through JSON one time and without recursion, and stops when the time of the call is over.
//!
//! An answer can come from an attacker. So the work grows only with its bytes, and not with its levels, and the
//! clock is checked also inside one long text or number.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashSet;
use std::time::Instant;

/// The bytes between two looks at the clock.
const STEP: usize = 64 << 10;

/// The time for the work on one answer.
pub(crate) struct Clock {
    end: Option<Instant>,
    /// The bytes until the next look at the clock.
    left: Cell<usize>,
    is_over: Cell<bool>,
    /// All bytes that were read, also those that were read again.
    #[cfg(test)]
    pub spent: Cell<usize>,
}

impl Clock {
    pub fn until(end: Instant) -> Self {
        Clock { end: Some(end), ..Self::unlimited() }
    }

    /// Is for the data of the caller.
    pub fn unlimited() -> Self {
        Clock {
            end: None,
            left: Cell::new(STEP),
            is_over: Cell::new(false),
            #[cfg(test)]
            spent: Cell::new(0),
        }
    }

    /// Tells if work stopped because there was no time.
    pub fn is_over(&self) -> bool {
        self.is_over.get()
    }

    /// Counts work. It returns nothing when the time is over, and also each time after that.
    pub fn spend(&self, bytes: usize) -> Option<()> {
        #[cfg(test)]
        self.spent.set(self.spent.get() + bytes);
        if self.is_over() {
            return None;
        }
        let left = self.left.get();
        if bytes < left {
            self.left.set(left - bytes);
            return Some(());
        }
        self.left.set(STEP);
        let is_over = self.end.is_some_and(|end| Instant::now() >= end);
        self.is_over.set(is_over);
        (!is_over).then_some(())
    }
}

/// An array or an object that is open.
enum Level<'a> {
    List,
    /// Has the names until now, when they must be different.
    Object(HashSet<Cow<'a, str>>),
}

/// Reads JSON from its start. Each function returns nothing for a text that is not JSON.
pub(crate) struct Scanner<'a> {
    text: &'a str,
    at: usize,
    clock: &'a Clock,
}

impl<'a> Scanner<'a> {
    pub fn new(text: &'a str, clock: &'a Clock) -> Self {
        Scanner { text, at: 0, clock }
    }

    /// Returns the next byte and stays before it.
    pub fn here(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    pub fn byte(&mut self) -> Option<u8> {
        let byte = self.here()?;
        self.at += 1;
        self.clock.spend(1)?;
        Some(byte)
    }

    pub fn expect(&mut self, byte: u8) -> Option<()> {
        (self.byte()? == byte).then_some(())
    }

    fn skip(&mut self, is_part: impl Fn(u8) -> bool) -> Option<()> {
        loop {
            let rest = self.text.as_bytes().get(self.at..)?;
            let piece = rest.get(..STEP).unwrap_or(rest);
            let count = piece.iter().position(|c| !is_part(*c)).unwrap_or(piece.len());
            self.at += count;
            self.clock.spend(count)?;
            if count < STEP {
                return Some(());
            }
        }
    }

    pub fn space(&mut self) -> Option<()> {
        self.skip(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
    }

    /// Succeeds when only white space is left.
    pub fn end(&mut self) -> Option<()> {
        self.space()?;
        self.here().is_none().then_some(())
    }

    /// Reads a text and returns it with its quotes and escapes.
    pub fn string(&mut self) -> Option<&'a str> {
        let start = self.at;
        self.expect(b'"')?;
        loop {
            self.skip(|c| !matches!(c, b'"' | b'\\' | 0..=0x1f))?;
            match self.byte()? {
                b'"' => return self.text.get(start..self.at),
                b'\\' => self.escape()?,
                _ => return None,
            }
        }
    }

    fn escape(&mut self) -> Option<()> {
        match self.byte()? {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => Some(()),
            b'u' => {
                for _ in 0..4 {
                    self.byte().filter(u8::is_ascii_hexdigit)?;
                }
                Some(())
            }
            _ => None,
        }
    }

    fn number(&mut self) -> Option<()> {
        if self.here() == Some(b'-') {
            self.byte()?;
        }
        if self.here() == Some(b'0') {
            self.byte()?;
        } else {
            self.digits()?;
        }
        if self.here() == Some(b'.') {
            self.byte()?;
            self.digits()?;
        }
        if matches!(self.here(), Some(b'e' | b'E')) {
            self.byte()?;
            if matches!(self.here(), Some(b'+' | b'-')) {
                self.byte()?;
            }
            self.digits()?;
        }
        Some(())
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.at;
        self.skip(|c| c.is_ascii_digit())?;
        (self.at > start).then_some(())
    }

    fn word(&mut self) -> Option<()> {
        let rest = self.text.get(self.at..)?;
        let word = ["true", "false", "null"].into_iter().find(|word| rest.starts_with(*word))?;
        self.at += word.len();
        self.clock.spend(word.len())
    }

    /// Reads a value of any type with at most `max` levels and returns its text. With `is_unique`, no object in it
    /// can have a name twice.
    pub fn value(&mut self, max: usize, is_unique: bool) -> Option<&'a str> {
        self.space()?;
        let start = self.at;
        let mut levels = Vec::new();
        loop {
            let open = self.here()?;
            match open {
                b'{' | b'[' => {
                    if levels.len() == max {
                        return None;
                    }
                    self.byte()?;
                    self.space()?;
                    let close = if open == b'{' { b'}' } else { b']' };
                    if self.here()? != close {
                        if open == b'{' {
                            let mut names = HashSet::new();
                            self.name(&mut names, is_unique)?;
                            levels.push(Level::Object(names));
                        } else {
                            levels.push(Level::List);
                        }
                        continue;
                    }
                    self.byte()?;
                }
                b'"' => {
                    self.string()?;
                }
                b'-' | b'0'..=b'9' => self.number()?,
                _ => self.word()?,
            }
            // A value is complete. Close each level that ends here.
            loop {
                let Some(level) = levels.last_mut() else { return self.text.get(start..self.at) };
                self.space()?;
                let has_more = match (level, self.byte()?) {
                    (Level::List, b',') => {
                        self.space()?;
                        true
                    }
                    (Level::Object(names), b',') => {
                        self.space()?;
                        self.name(names, is_unique)?;
                        true
                    }
                    (Level::List, b']') | (Level::Object(_), b'}') => false,
                    _ => return None,
                };
                if has_more {
                    break;
                }
                levels.pop();
            }
        }
    }

    /// Reads a name and the colon, up to the value.
    fn name(&mut self, names: &mut HashSet<Cow<'a, str>>, is_unique: bool) -> Option<()> {
        let name = self.string()?;
        if is_unique && !names.insert(decode(name, self.clock)?) {
            return None;
        }
        self.space()?;
        self.expect(b':')?;
        self.space()
    }
}

/// Replaces the escapes of a text from [`Scanner::string`]. It makes no copy when there is none.
pub(crate) fn decode<'a>(quoted: &'a str, clock: &Clock) -> Option<Cow<'a, str>> {
    let mut rest = quoted.strip_prefix('"')?.strip_suffix('"')?;
    if !rest.contains('\\') {
        return Some(Cow::Borrowed(rest));
    }
    let mut text = String::new();
    while let Some((before, after)) = rest.split_once('\\') {
        clock.spend(before.len() + 1)?;
        text.push_str(before);
        let (c, after) = read_escape(after)?;
        text.push(c);
        rest = after;
    }
    text.push_str(rest);
    Some(Cow::Owned(text))
}

/// Returns the character after a backslash, and the text after it.
fn read_escape(text: &str) -> Option<(char, &str)> {
    let kind = text.chars().next()?;
    let rest = text.get(kind.len_utf8()..)?;
    let c = match kind {
        '"' | '\\' | '/' => kind,
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'u' => return read_code(rest),
        _ => return None,
    };
    Some((c, rest))
}

/// Reads four digits, or two times four for a character that needs both. One half alone is not a character.
fn read_code(text: &str) -> Option<(char, &str)> {
    let four = |text: &str| u16::from_str_radix(text.get(..4)?, 16).ok();
    let (first, rest) = (four(text)?, text.get(4..)?);
    if let Some(c) = char::from_u32(first.into()) {
        return Some((c, rest));
    }
    let rest = rest.strip_prefix("\\u")?;
    let c = char::decode_utf16([first, four(rest)?]).next()?.ok()?;
    Some((c, rest.get(4..)?))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::value::RawValue;

    use super::*;

    fn is_json(text: &str, max: usize, is_unique: bool) -> bool {
        let clock = Clock::unlimited();
        let mut scanner = Scanner::new(text, &clock);
        scanner.value(max, is_unique).and_then(|_| scanner.end()).is_some()
    }

    fn read(text: &str) -> Option<String> {
        let clock = Clock::unlimited();
        let mut scanner = Scanner::new(text, &clock);
        let quoted = scanner.string()?;
        scanner.end()?;
        decode(quoted, &clock).map(Cow::into_owned)
    }

    /// `serde_json` is another reader of the same rules.
    #[test]
    fn it_accepts_the_same_texts_as_serde_json() {
        const PARTS: &[&str] = &[
            "", "{", "}", "[", "]", ",", ":", "\"", "\\", "\\u", "\\n", "d83d", "de00", "00e9",
            "0", "1", "9", "-", "+", ".", "e", "E", " ", "\n", "\t", "\u{1}", "\u{7f}", "é", "😀",
            "\"a\"", "\"a\":", "true", "false", "null", "tru", "/",
        ];
        const SEEDS: &[&str] = &[
            r#"{"a":[1,-0.5e+10,{"b":null,"c":[]}],"d":{},"e":"x\"\\\/\b\f\n\r\t"}"#,
            r#" [ true , false , null , "\u00e9\ud83d\ude00" , 0 , 10E-2 ] "#,
            r#""\ud83d\ude00é""#,
            "-12.5e3",
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        let (mut good, mut bad) = (0, 0);
        for round in 0..40_000 {
            let mut text = SEEDS[round % SEEDS.len()].to_owned();
            for _ in 0..next(4) {
                let mut ends = [next(text.len() + 1), next(text.len() + 1)];
                ends.sort_unstable();
                let end = ends[1].min(ends[0] + next(4));
                if text.is_char_boundary(ends[0]) && text.is_char_boundary(end) {
                    text.replace_range(ends[0]..end, PARTS[next(PARTS.len())]);
                }
            }
            let is_right = serde_json::from_str::<&RawValue>(&text).is_ok();
            assert_eq!(is_json(&text, 128, false), is_right, "{text:?}");
            let text = text.trim();
            assert_eq!(read(text), serde_json::from_str::<String>(text).ok(), "{text:?}");
            if is_right { good += 1 } else { bad += 1 }
        }
        assert!(good > 1000 && bad > 1000, "{good} {bad}");
    }

    #[test]
    fn it_counts_the_levels() {
        let lists = |count: usize| "[".repeat(count) + &"]".repeat(count);
        let objects = |count: usize| "{\"a\":".repeat(count) + "1" + &"}".repeat(count);
        for max in [1, 64, 131] {
            for text in [lists(max), objects(max)] {
                assert!(is_json(&text, max, true), "{max}");
            }
            for text in [lists(max + 1), objects(max + 1)] {
                assert!(!is_json(&text, max, true), "{max}");
            }
        }
        // Levels beside each other do not count, and neither do those in a text.
        assert!(is_json(r#"[[1],[2],{"a":"[[[["}]"#, 2, true));
    }

    #[test]
    fn it_finds_a_name_that_is_there_twice() {
        for text in
            [r#"{"a":1,"a":2}"#, r#"{"a":1,"\u0061":2}"#, r#"[{"b":{"a":1,"c":{"a":2},"a":3}}]"#]
        {
            assert!(is_json(text, 9, false) && !is_json(text, 9, true), "{text}");
        }
        assert!(is_json(r#"{"a":{"a":[{"a":1},{"a":1}]},"A":1}"#, 9, true));
    }

    #[test]
    fn it_stops_in_each_part_of_a_text_when_the_time_is_over() {
        let long = 4 * STEP;
        let digits = "1".repeat(long);
        let names: String = (0..STEP).map(|n| format!("\"{n}\":1,")).collect();
        for text in [
            format!("\"{}\"", "a".repeat(long)),
            format!("\"{}\"", "\\n".repeat(long)),
            digits.clone(),
            format!("1.{digits}"),
            format!("1e{digits}"),
            " ".repeat(long) + "1",
            format!("[{}1]", "1,".repeat(long)),
            format!("[{}[]]", "[],".repeat(long)),
            format!("{{{names}\"a\":1}}"),
        ] {
            let clock = Clock::until(Instant::now());
            let mut scanner = Scanner::new(&text, &clock);
            assert!(scanner.value(131, true).is_none() && clock.is_over());
            assert!(scanner.at <= 2 * STEP, "it stopped only after {} bytes", scanner.at);
            assert!(clock.spend(0).is_none(), "the time stays over");

            let clock = Clock::until(Instant::now() + Duration::from_secs(600));
            assert!(Scanner::new(&text, &clock).value(131, true).is_some() && !clock.is_over());
        }
        let clock = Clock::until(Instant::now());
        assert!(decode(&format!("\"{}\"", "\\n".repeat(long)), &clock).is_none());
        assert!(clock.is_over());
    }
}
