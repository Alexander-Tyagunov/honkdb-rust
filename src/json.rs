//! Reads the JSON of an answer without a loss and with limits, and writes the JSON of a request.
//!
//! `serde_json` checks the syntax. This module keeps each value as its text, because the type of a value
//! is in another place of the answer, and a number must not become an `f64` on the way.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;

/// An answer has the values of a request inside its own lists and objects.
const MAX_ANSWER_DEPTH: usize = 128;

/// The names that the client reads in an answer.
const API_NAMES: [&str; 40] = [
    "after",
    "at",
    "before",
    "by",
    "change",
    "changes",
    "code",
    "collection",
    "columns",
    "committed",
    "defaults",
    "defaults_complete",
    "dry_run",
    "elapsed_us",
    "end",
    "error",
    "file",
    "hint",
    "id",
    "inserted_ids",
    "message",
    "more",
    "name",
    "plan",
    "position",
    "reason",
    "record",
    "records",
    "rows",
    "scanned",
    "schema",
    "size",
    "start",
    "states",
    "stats",
    "triggers",
    "truncated",
    "type",
    "types",
    "undoes",
];

/// The members of an object of the API that the client knows, each with its JSON text.
pub(crate) struct Object<'a>(Vec<(&'static str, &'a str)>);

impl<'a> Object<'a> {
    /// Returns nothing for a member that is missing or null.
    pub fn get(&self, name: &str) -> Option<&'a str> {
        self.0
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, raw)| *raw)
            .filter(|raw| *raw != "null")
    }

    /// Reads a member that the server can leave out, with one of the functions below. A missing member gives
    /// `Some(None)`, and one of another type gives nothing.
    pub fn optional<T>(
        &self,
        name: &str,
        read: impl FnOnce(&Self, &str) -> Option<T>,
    ) -> Option<Option<T>> {
        if self.get(name).is_none() { Some(None) } else { read(self, name).map(Some) }
    }

    /// Returns nothing for a member that is missing or has another type.
    pub fn text(&self, name: &str) -> Option<String> {
        read_text(self.get(name)?).map(Cow::into_owned)
    }

    /// Returns nothing for a member that is missing, negative or not an integer.
    pub fn count(&self, name: &str) -> Option<i64> {
        self.get(name)?.parse().ok().filter(|number| *number >= 0)
    }

    /// Returns nothing for a member that is missing or has another type.
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.get(name)?.parse().ok()
    }
}

/// Reads the body of an answer, as [`read_object`] does.
pub(crate) fn read_answer<'a>(body: &'a [u8], open: &[&str]) -> Option<Object<'a>> {
    let text = std::str::from_utf8(body).ok()?;
    if !is_shallow(text, MAX_ANSWER_DEPTH) {
        return None;
    }
    read_object(text, open)
}

/// Reads an object of the API. A name that is there twice at any level, or a known name in another form
/// such as "Committed", is an error: another program could read such an answer in another way.
///
/// `open` has the members with values of records. The caller checks these with their types, because a
/// JSON value of a user can have a name twice.
pub(crate) fn read_object<'a>(raw: &'a str, open: &[&str]) -> Option<Object<'a>> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let is_valid = members(raw, |name, value| {
        let known = API_NAMES.iter().find(|known| **known == name);
        if let Some(known) = known {
            found.push((*known, value));
        }
        let is_right = known.is_some() || !is_other_form(&name);
        let is_checked = open.contains(&&*name) || has_unique_names(value);
        is_right && is_checked && seen.insert(name)
    });
    is_valid.then_some(Object(found))
}

/// Finds the reason for an answer that the client refused already. It also looks into the JSON values of
/// a user, so it is not a check of a good answer.
pub(crate) fn has_repeated_name(body: &[u8]) -> bool {
    std::str::from_utf8(body).is_ok_and(|text| {
        is_shallow(text, MAX_ANSWER_DEPTH) && is_valid(text) && !has_unique_names(text)
    })
}

/// Finds a known name with other letters. Two steps also find letters such as U+017F, which is an "s".
fn is_other_form(name: &str) -> bool {
    let is_usual = name.bytes().all(|c| c.is_ascii_lowercase() || c == b'_');
    if is_usual || name.len() > 64 {
        return false;
    }
    let folded = name.to_uppercase().to_lowercase();
    API_NAMES.contains(&folded.as_str())
}

/// Gives each member of an object to `visit`. It returns false when `visit` does, and for other JSON.
pub(crate) fn members<'a>(raw: &'a str, visit: impl FnMut(Cow<'a, str>, &'a str) -> bool) -> bool {
    let mut reader = serde_json::Deserializer::from_str(raw);
    reader.deserialize_map(Members(visit)).is_ok() && reader.end().is_ok()
}

/// Gives each item of an array to `visit`, as [`members`] does.
pub(crate) fn items<'a>(raw: &'a str, visit: impl FnMut(&'a str) -> bool) -> bool {
    let mut reader = serde_json::Deserializer::from_str(raw);
    reader.deserialize_seq(Items(visit)).is_ok() && reader.end().is_ok()
}

/// Reads an array with at most `max` items. A missing array is an error.
pub(crate) fn list<'a, T>(
    raw: Option<&'a str>,
    max: usize,
    mut read: impl FnMut(&'a str) -> Option<T>,
) -> Option<Vec<T>> {
    let mut all = Vec::new();
    let is_valid = items(raw?, |raw| {
        if all.len() == max {
            return false;
        }
        read(raw).map(|one| all.push(one)).is_some()
    });
    is_valid.then_some(all)
}

pub(crate) fn read_text(raw: &str) -> Option<Cow<'_, str>> {
    let mut reader = serde_json::Deserializer::from_str(raw);
    let text = Text.deserialize(&mut reader).ok()?;
    reader.end().ok()?;
    Some(text)
}

struct Members<F>(F);

impl<'de, F: FnMut(Cow<'de, str>, &'de str) -> bool> Visitor<'de> for Members<F> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        while let Some(name) = map.next_key_seed(Text)? {
            let value: &'de RawValue = map.next_value()?;
            if !(self.0)(name, value.get()) {
                return Err(de::Error::custom("refused"));
            }
        }
        Ok(())
    }
}

struct Items<F>(F);

impl<'de, F: FnMut(&'de str) -> bool> Visitor<'de> for Items<F> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        while let Some(value) = seq.next_element::<&'de RawValue>()? {
            if !(self.0)(value.get()) {
                return Err(de::Error::custom("refused"));
            }
        }
        Ok(())
    }
}

/// Reads a text without a copy when it has no escape.
struct Text;

impl<'de> DeserializeSeed<'de> for Text {
    type Value = Cow<'de, str>;

    fn deserialize<D: Deserializer<'de>>(self, reader: D) -> Result<Self::Value, D::Error> {
        reader.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for Text {
    type Value = Cow<'de, str>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a text")
    }

    fn visit_borrowed_str<E>(self, text: &'de str) -> Result<Self::Value, E> {
        Ok(Cow::Borrowed(text))
    }

    fn visit_str<E>(self, text: &str) -> Result<Self::Value, E> {
        Ok(Cow::Owned(text.to_owned()))
    }
}

/// Returns false for JSON with too many levels. It runs before each parser.
pub(crate) fn is_shallow(text: &str, max: usize) -> bool {
    let (mut depth, mut is_in_text, mut is_escaped) = (0_usize, false, false);
    for c in text.bytes() {
        match c {
            _ if is_escaped => is_escaped = false,
            b'\\' if is_in_text => is_escaped = true,
            b'"' => is_in_text = !is_in_text,
            _ if is_in_text => {}
            b'{' | b'[' => {
                depth += 1;
                if depth > max {
                    return false;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

/// Is for JSON that is valid and not deep. Two programs can read a name that is there twice in different
/// ways, so a check of one says nothing about what the other one saves.
pub(crate) fn has_unique_names(raw: &str) -> bool {
    match raw.trim_start().bytes().next() {
        Some(b'{') => {
            let mut seen = HashSet::new();
            members(raw, |name, value| seen.insert(name) && has_unique_names(value))
        }
        Some(b'[') => items(raw, has_unique_names),
        _ => true,
    }
}

pub(crate) fn is_valid(text: &str) -> bool {
    serde_json::from_str::<de::IgnoredAny>(text).is_ok()
}

/// Writes a text with its quotes.
pub(crate) fn write_text(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Writes one object. Write the value after each call of [`ObjectWriter::name`].
pub(crate) struct ObjectWriter<'a> {
    out: &'a mut String,
    is_first: bool,
}

impl<'a> ObjectWriter<'a> {
    pub fn start(out: &'a mut String) -> Self {
        out.push('{');
        ObjectWriter { out, is_first: true }
    }

    pub fn name(&mut self, name: &str) -> &mut String {
        if !self.is_first {
            self.out.push(',');
        }
        self.is_first = false;
        write_text(self.out, name);
        self.out.push(':');
        self.out
    }

    pub fn end(self) {
        self.out.push('}');
    }
}

/// Writes an array. `write` writes one item.
pub(crate) fn write_list<T, E>(
    out: &mut String,
    list: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut String, T) -> Result<(), E>,
) -> Result<(), E> {
    out.push('[');
    for (index, item) in list.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write(out, item)?;
    }
    out.push(']');
    Ok(())
}
