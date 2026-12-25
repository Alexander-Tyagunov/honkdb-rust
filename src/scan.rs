//! The time for the work on an answer, and the places of the values in its JSON.
//!
//! `serde_json` alone decides if a text is JSON, and it replaces the escapes. [`Walker`] only follows texts and
//! brackets, in JSON that `serde_json` has accepted. Nothing here calls itself for a level, and the work grows
//! only with the bytes. The clock is checked also inside one long text or number.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashSet;
use std::io::{self, Read};
use std::time::Instant;

use serde::de::IgnoredAny;

/// The bytes between two looks at the clock.
const STEP: usize = 64 << 10;

/// A limit of this client that an answer goes over.
#[derive(Clone, Copy)]
pub(crate) struct Excess {
    /// What the answer has too many of, such as "rows".
    pub what: &'static str,
    pub limit: usize,
}

/// The time for the work on one answer. It also keeps the limit that ended the work.
pub(crate) struct Clock {
    end: Option<Instant>,
    /// The bytes until the next look at the clock.
    left: Cell<usize>,
    is_over: Cell<bool>,
    excess: Cell<Option<Excess>>,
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
            excess: Cell::new(None),
            #[cfg(test)]
            spent: Cell::new(0),
        }
    }

    /// Tells if work stopped because there was no time.
    pub fn is_over(&self) -> bool {
        self.is_over.get()
    }

    /// Notes that the answer goes over a limit. The caller ends the work.
    pub fn exceed(&self, what: &'static str, limit: usize) {
        self.excess.set(Some(Excess { what, limit }));
    }

    pub fn excess(&self) -> Option<Excess> {
        self.excess.get()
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

/// Gives a text to `serde_json`, and an error when the time is over.
struct Timed<'a> {
    rest: &'a [u8],
    clock: &'a Clock,
}

impl Read for Timed<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let count = self.rest.read(out)?;
        self.clock.spend(count).ok_or(io::ErrorKind::TimedOut)?;
        Ok(count)
    }
}

/// Tells if a text is JSON with at most `max` levels. `serde_json` skips values without recursion, but the levels
/// are counted before it all the same.
pub(crate) fn is_json(text: &str, max: usize, clock: &Clock) -> bool {
    let timed = Timed { rest: text.as_bytes(), clock };
    Walker::new(text, clock).has_few_levels(max).is_some()
        && serde_json::from_reader::<_, IgnoredAny>(timed).is_ok()
}

/// Reads a text with its quotes. It makes no copy when there is no escape.
pub(crate) fn decode<'a>(quoted: &'a str, clock: &Clock) -> Option<Cow<'a, str>> {
    if quoted.contains('\\') {
        let timed = Timed { rest: quoted.as_bytes(), clock };
        return serde_json::from_reader(timed).ok().map(Cow::Owned);
    }
    quoted.strip_prefix('"')?.strip_suffix('"').map(Cow::Borrowed)
}

/// What is known about the names of all objects in a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Names {
    Good,
    /// An object has a name twice.
    Repeated,
    /// JSON permits one half of a character as an escape, but such a name is not a text.
    Invalid,
}

/// Finds the parts of a text that is JSON. For another text, the parts have no meaning.
pub(crate) struct Walker<'a> {
    text: &'a str,
    at: usize,
    clock: &'a Clock,
}

impl<'a> Walker<'a> {
    pub fn new(text: &'a str, clock: &'a Clock) -> Self {
        Walker { text, at: 0, clock }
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

    /// Goes to the next byte that is not a part, or to the end.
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

    /// Returns a text with its quotes and escapes.
    pub fn string(&mut self) -> Option<&'a str> {
        let start = self.at;
        self.expect(b'"')?;
        loop {
            self.skip(|c| !matches!(c, b'"' | b'\\'))?;
            if self.byte()? == b'"' {
                return self.text.get(start..self.at);
            }
            self.byte()?;
        }
    }

    /// Goes to the next text or bracket and returns its first byte, or `None` at the end.
    fn next_part(&mut self) -> Option<Option<u8>> {
        self.skip(|c| !matches!(c, b'"' | b'[' | b']' | b'{' | b'}'))?;
        Some(self.here())
    }

    /// Returns the text of a value.
    pub fn value(&mut self) -> Option<&'a str> {
        let start = self.at;
        match self.here()? {
            b'"' => return self.string(),
            b'[' | b'{' => {
                let mut depth = 0_usize;
                loop {
                    match self.next_part()?? {
                        b'"' => {
                            self.string()?;
                            continue;
                        }
                        b'[' | b'{' => depth += 1,
                        _ => depth = depth.checked_sub(1)?,
                    }
                    self.byte()?;
                    if depth == 0 {
                        break;
                    }
                }
            }
            _ => self.skip(|c| !matches!(c, b',' | b']' | b'}' | b' ' | b'\t' | b'\n' | b'\r'))?,
        }
        self.text.get(start..self.at)
    }

    /// Also works for a text that is not JSON.
    fn has_few_levels(mut self, max: usize) -> Option<()> {
        let mut depth = 0_usize;
        while let Some(part) = self.next_part()? {
            match part {
                b'"' => {
                    self.string()?;
                    continue;
                }
                b'[' | b'{' if depth == max => {
                    self.clock.exceed("levels", max);
                    return None;
                }
                b'[' | b'{' => depth += 1,
                _ => depth = depth.saturating_sub(1),
            }
            self.byte()?;
        }
        Some(())
    }

    /// Checks the objects at all levels and returns the first problem. It returns nothing when the time is over.
    pub fn check_names(mut self) -> Option<Names> {
        // One set for each open array or object. Only a name has a colon after it.
        let mut levels: Vec<HashSet<Cow<'a, str>>> = Vec::new();
        while let Some(part) = self.next_part()? {
            match part {
                b'"' => {
                    let text = self.string()?;
                    self.space()?;
                    if self.here() == Some(b':') {
                        let Some(name) = decode(text, self.clock) else {
                            return (!self.clock.is_over()).then_some(Names::Invalid);
                        };
                        if !levels.last_mut()?.insert(name) {
                            return Some(Names::Repeated);
                        }
                    }
                    continue;
                }
                b'[' | b'{' => levels.push(HashSet::new()),
                _ => {
                    levels.pop();
                }
            }
            self.byte()?;
        }
        Some(Names::Good)
    }
}

#[cfg(test)]
mod tests {
    use std::fmt;
    use std::hash::{BuildHasher, RandomState};
    use std::time::Duration;

    use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
    use serde_json::value::RawValue;

    use super::*;
    use crate::json::Raw;

    /// The members of an object, also with a name twice, as `serde_json` finds them.
    struct Pairs<'a>(Vec<(String, &'a RawValue)>);

    impl<'de> Deserialize<'de> for Pairs<'de> {
        fn deserialize<D: Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
            struct Members;
            impl<'de> Visitor<'de> for Members {
                type Value = Pairs<'de>;

                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("an object")
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<'de>, A::Error> {
                    let mut all = Vec::new();
                    while let Some(member) = map.next_entry()? {
                        all.push(member);
                    }
                    Ok(Pairs(all))
                }
            }
            reader.deserialize_map(Members)
        }
    }

    /// Makes changes from a seed, so that a failure can be repeated.
    struct Random(u64);

    impl Random {
        fn below(&mut self, end: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = self.0;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((x ^ (x >> 31)) % end as u64) as usize
        }

        fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
            all[self.below(all.len())]
        }

        fn space(&mut self, out: &mut String) {
            out.push_str(self.pick(&["", "", "", "", " ", "\n", "\t\r"]));
        }

        fn text(&mut self, out: &mut String) {
            const PARTS: &[&str] = &[
                "a",
                "a",
                "b",
                "é",
                "😀",
                "\u{7f}",
                "\\\"",
                "\\\\",
                "\\/",
                "\\n",
                "\\u0061",
                "\\u00E9",
                "\\ud83d\\ude00",
                "[",
                "]",
                "{",
                "}",
                ":",
                ",",
                "\\u0000",
                "\\ud800",
            ];
            out.push('"');
            for _ in 0..self.below(4) {
                out.push_str(self.pick(PARTS));
            }
            out.push('"');
        }

        fn value(&mut self, depth: usize, out: &mut String) {
            const PLAIN: &[&str] = &[
                "0",
                "-0",
                "7",
                "-12.50",
                "1e999",
                "1E-9",
                "0.1e+1",
                "123456789012345678901234567890",
                "true",
                "false",
                "null",
            ];
            let kind = self.below(if depth == 0 { 2 } else { 5 });
            match kind {
                0 => out.push_str(self.pick(PLAIN)),
                1 => self.text(out),
                _ => {
                    let is_object = kind == 4;
                    out.push(if is_object { '{' } else { '[' });
                    self.space(out);
                    for index in 0..self.below(5) {
                        if index > 0 {
                            out.push(',');
                            self.space(out);
                        }
                        if is_object {
                            self.text(out);
                            self.space(out);
                            out.push(':');
                            self.space(out);
                        }
                        self.value(depth - 1, out);
                        self.space(out);
                    }
                    out.push(if is_object { '}' } else { ']' });
                }
            }
        }
    }

    fn raw(bytes: &[u8]) -> Option<&RawValue> {
        serde_json::from_slice(bytes).ok()
    }

    fn is_good(text: &str, max: usize) -> bool {
        is_json(text, max, &Clock::unlimited())
    }

    fn has_unique_names(text: &str) -> bool {
        names_of(text) == Names::Good
    }

    fn names_of(text: &str) -> Names {
        Walker::new(text, &Clock::unlimited()).check_names().unwrap()
    }

    fn read(quoted: &str) -> Option<String> {
        Raw::new(quoted, &Clock::unlimited()).read_text().map(Cow::into_owned)
    }

    /// The same as [`Walker::check_names`], with `serde_json` for each level.
    fn is_unique(text: &str) -> bool {
        if text.starts_with('{') {
            let Ok(Pairs(all)) = serde_json::from_str(text) else { return false };
            let mut names = HashSet::new();
            all.into_iter().all(|(name, value)| names.insert(name) && is_unique(value.get()))
        } else if text.starts_with('[') {
            let all: Vec<&RawValue> = serde_json::from_str(text).unwrap();
            all.into_iter().all(|value| is_unique(value.get()))
        } else {
            true
        }
    }

    /// Both must accept the same bytes and find the same parts. The client refuses two more things on purpose:
    /// too many levels, which these texts do not have, and a name that is there twice.
    fn compare(bytes: &[u8], seed: u64) -> bool {
        let shown = || format!("seed {seed}: {:?}", String::from_utf8_lossy(bytes));
        let expected = raw(bytes);
        let text = std::str::from_utf8(bytes).ok().filter(|text| is_good(text, 131));
        assert_eq!(text.is_some(), expected.is_some(), "{}", shown());
        let (Some(text), Some(expected)) = (text, expected) else { return false };

        let clock = Clock::unlimited();
        let whole = Raw::new(text, &clock);
        assert_eq!(has_unique_names(text), is_unique(expected.get()), "{}", shown());
        let mut items = Vec::new();
        let is_list = whole.items(|item| {
            items.push(item.text);
            true
        });
        let list: Option<Vec<&RawValue>> = serde_json::from_str(text).ok();
        assert_eq!(is_list, list.is_some(), "{}", shown());
        if let Some(list) = list {
            assert!(list.iter().map(|item| item.get()).eq(items), "{}", shown());
        }
        let mut members = Vec::new();
        let is_object = whole.members(|name, value| {
            members.push((name.into_owned(), value.text));
            true
        });
        let pairs = serde_json::from_str::<Pairs<'_>>(text).ok();
        assert_eq!(is_object, pairs.is_some(), "{}", shown());
        if let Some(Pairs(pairs)) = pairs {
            let pairs = pairs.into_iter().map(|(name, value)| (name, value.get()));
            assert!(pairs.eq(members), "{}", shown());
        }
        assert_eq!(read(text), serde_json::from_str::<String>(text).ok(), "{}", shown());
        true
    }

    #[test]
    fn it_accepts_the_same_texts_as_serde_json() {
        // The second seed is new in each run. The text of a failure has it.
        for seed in [1, RandomState::new().hash_one(1)] {
            let mut random = Random(seed);
            let (mut good, mut bad) = (0, 0);
            for _ in 0..1000 {
                let mut text = String::new();
                random.space(&mut text);
                random.value(4, &mut text);
                random.space(&mut text);
                assert!(compare(text.as_bytes(), seed), "seed {seed}: {text:?}");
                let bytes = text.as_bytes();
                // Long texts would only cost time here.
                let ends = if bytes.len() <= 300 { bytes.len() } else { 0 };
                for end in 0..ends {
                    let is_good = compare(&bytes[..end], seed);
                    if is_good { good += 1 } else { bad += 1 }
                }
                for _ in 0..20 {
                    let mut bytes = bytes.to_vec();
                    for _ in 0..=random.below(3) {
                        const BYTES: &[u8] =
                            b"{}[]:,\"\\u0019-+.eE tfn/\0\n\x1f\x7f\x80\xc3\xed\xff";
                        let at = random.below(bytes.len() + 1);
                        let byte = BYTES[random.below(BYTES.len())];
                        match random.below(3) {
                            0 => bytes.insert(at, byte),
                            _ if at == bytes.len() => {}
                            1 => bytes[at] = byte,
                            _ => {
                                bytes.remove(at);
                            }
                        }
                    }
                    let is_good = compare(&bytes, seed);
                    if is_good { good += 1 } else { bad += 1 }
                }
            }
            assert!(good > 1000 && bad > 1000, "seed {seed}: {good} good and {bad} bad texts");
        }
    }

    /// These are the special cases of RFC 8259.
    #[test]
    fn it_follows_the_standard() {
        let good = [
            "0",
            "-0",
            "-0.0",
            "0e0",
            "1E+01",
            "1e-9",
            "-1.50",
            "1e999",
            "\"\"",
            "\"\u{7f}\u{2028}\"",
            r#""\u0000""#,
            // One half of a character is JSON, but it is not a text.
            r#""\ud800""#,
            r#""\udc00""#,
            r#""\ud800\u0041""#,
            r#""\ud800\ud800""#,
            " \t\r\n1 \t\r\n",
        ];
        let bad = [
            "",
            " ",
            "00",
            "01",
            "-01",
            "-",
            "+1",
            ".5",
            "1.",
            "1.e1",
            "1e",
            "1e+",
            "1e1.5",
            "0x1",
            "NaN",
            "Infinity",
            "True",
            "nul",
            "nulls",
            "\"",
            "'a'",
            "\"\t\"",
            "\"\n\"",
            "\"\0\"",
            "\"\u{1f}\"",
            r#""\x""#,
            r#""\u12""#,
            r#""\u+123""#,
            r#""\U0041""#,
            "\u{feff}1",
            "1\u{feff}",
            "\u{a0}1",
            "\u{b}1",
            "\u{c}1",
            "1 2",
            "1,",
            "{} {}",
            "[1,]",
            "[,1]",
            "[1 2]",
            "[",
            "]",
            "[}",
            "{\"a\":1,}",
            "{\"a\"}",
            "{\"a\":}",
            "{a:1}",
            "{1:1}",
            "{,}",
            "// a\n1",
            "1/**/",
        ];
        for (texts, expected) in [(&good[..], true), (&bad[..], false)] {
            for text in texts {
                assert_eq!(compare(text.as_bytes(), 0), expected, "{text:?}");
            }
        }
        // A byte that no text has, a text in more bytes than it needs, and one half of a character.
        for wrong in [&b"\"\xff\""[..], b"\"\xc0\xaf\"", b"\"\xed\xa0\x80\"", b"\"\xc3\""] {
            assert!(!compare(wrong, 0), "{wrong:?}");
        }
        for text in
            [r#""\ud800""#, r#""\udc00""#, r#""\ud800\u0041""#, r#""\ud800x""#, r#""\ude00\ud83d""#]
        {
            assert_eq!(read(text), None, "{text}");
        }
        assert_eq!(read(r#""\ud83d\uDE00\u0000""#).as_deref(), Some("\u{1f600}\0"));
    }

    #[test]
    fn it_counts_the_levels() {
        let lists = |count: usize| "[".repeat(count) + &"]".repeat(count);
        let objects = |count: usize| "{\"a\":".repeat(count) + "1" + &"}".repeat(count);
        for max in [1, 64, 131] {
            for text in [lists(max), objects(max)] {
                assert!(is_good(&text, max) && has_unique_names(&text), "{max}");
            }
            for text in [lists(max + 1), objects(max + 1)] {
                assert!(!is_good(&text, max) && raw(text.as_bytes()).is_some(), "{max}");
            }
        }
        // Levels beside each other do not count, and neither do those in a text.
        assert!(is_good(r#"[[1],[2],{"a":"[[[["},"\"[[["]"#, 2));
    }

    #[test]
    fn it_finds_a_name_that_is_there_twice() {
        for text in
            [r#"{"a":1,"a":2}"#, r#"{"a":1,"\u0061" :2}"#, r#"[{"b":{"a":1,"c":{"a":2},"a":3}}]"#]
        {
            assert!(is_good(text, 9), "{text}");
            assert_eq!(names_of(text), Names::Repeated, "{text}");
        }
        assert!(has_unique_names(r#"{"a":{"a":[{"a":1},{"a":1},"a","a"]},"A":"a"}"#));
    }

    #[test]
    fn a_name_with_one_half_of_a_character_is_not_a_repeated_one() {
        for text in [r#"{"\ud800":1}"#, r#"[{"a":{"b\udc00":1,"b\udc00":2}}]"#] {
            assert!(is_good(text, 9), "{text}");
            assert_eq!(names_of(text), Names::Invalid, "{text}");
        }
        // Only a name counts here, and not a value.
        assert_eq!(names_of(r#"{"a":"\ud800","b":["\ud800"]}"#), Names::Good);
    }

    #[test]
    fn it_stops_in_each_part_of_a_text_when_the_time_is_over() {
        let long = 4 * STEP;
        let digits = "1".repeat(long);
        let names: String = (0..STEP).map(|n| format!("\"{n}\":1,")).collect();
        let (letters, escapes) =
            (format!("\"{}\"", "a".repeat(long)), format!("\"{}\"", "\\n".repeat(long)));
        let json = |text: &str, clock: &Clock| is_json(text, 131, clock);
        let parser = |text: &str, clock: &Clock| {
            let timed = Timed { rest: text.as_bytes(), clock };
            serde_json::from_reader::<_, IgnoredAny>(timed).is_ok()
        };
        let names_of = |text: &str, clock: &Clock| Walker::new(text, clock).check_names().is_some();
        let value = |text: &str, clock: &Clock| {
            let mut walker = Walker::new(text, clock);
            walker.space().and_then(|()| walker.value()).is_some()
        };
        let text = |text: &str, clock: &Clock| decode(text, clock).is_some();
        type Work<'a> = &'a dyn Fn(&str, &Clock) -> bool;
        let all: [Work<'_>; 4] = [&json, &parser, &names_of, &value];
        let mut jobs = vec![(escapes.clone(), &text as Work<'_>)];
        for text in [
            letters,
            escapes,
            digits.clone(),
            format!("1.{digits}"),
            format!("1e{digits}"),
            " ".repeat(long) + "1",
            format!("[{}1]", "1,".repeat(long)),
            format!("[{}[]]", "[],".repeat(long)),
            format!("{{{names}\"a\":1}}"),
        ] {
            jobs.extend(all.map(|work| (text.clone(), work)));
        }
        for (index, (text, work)) in jobs.iter().enumerate() {
            let clock = Clock::until(Instant::now());
            assert!(!work(text, &clock) && clock.is_over(), "{index}");
            let spent = clock.spent.get();
            assert!(spent <= 2 * STEP, "{index}: it stopped only after {spent} bytes");
            assert!(clock.spend(0).is_none(), "the time stays over");

            let clock = Clock::until(Instant::now() + Duration::from_secs(600));
            assert!(work(text, &clock) && !clock.is_over(), "{index}");
        }
    }
}
