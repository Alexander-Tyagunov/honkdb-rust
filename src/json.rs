//! Reads the JSON of an answer without a loss and with limits, and writes the JSON of a request.
//!
//! `serde_json` checks the syntax. This module keeps each value as its text, because the type of a value is in
//! another place of the answer, and a number must not become an `f64` on the way.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::scan::{self, Clock, Names, Walker};

/// The server can store a value with 125 levels, and an answer has it inside its own lists and objects.
const MAX_ANSWER_DEPTH: usize = 131;

/// The names that the client reads in an answer.
const API_NAMES: [&str; 128] = [
    "about",
    "access",
    "added_fields",
    "after",
    "also",
    "at",
    "auto",
    "before",
    "breaks",
    "by",
    "caller",
    "can_remember",
    "change",
    "changed",
    "changes",
    "checks",
    "choices",
    "cites",
    "code",
    "collection",
    "collections",
    "column",
    "columns",
    "committed",
    "computed",
    "condition",
    "content",
    "count",
    "created",
    "cut",
    "database_role",
    "days",
    "default",
    "default_expression",
    "defaults",
    "defaults_complete",
    "deleted",
    "dry_run",
    "elapsed_us",
    "empty",
    "end",
    "error",
    "examples",
    "expression",
    "field",
    "fields",
    "file",
    "filled",
    "fits",
    "from",
    "from_others",
    "hint",
    "history",
    "id",
    "idempotency",
    "indexed",
    "inserted",
    "inserted_ids",
    "is_filtered",
    "level",
    "limits",
    "links",
    "links_changed",
    "load_bytes",
    "memory",
    "message",
    "more",
    "name",
    "next",
    "note",
    "notes",
    "older_versions",
    "outside",
    "parts",
    "pinned",
    "plan",
    "position",
    "reason",
    "record",
    "records",
    "refs",
    "refs_complete",
    "renamed",
    "request_bytes",
    "required",
    "reuse_risk",
    "role",
    "roles_changed",
    "roles_not_changed",
    "rows",
    "rules",
    "rules_changed",
    "scanned",
    "schema",
    "schema_changes",
    "schema_kept",
    "score",
    "second_links",
    "seconds",
    "sha256",
    "size",
    "source",
    "space",
    "start",
    "states",
    "stats",
    "steps",
    "stops_at",
    "target",
    "text",
    "to",
    "topic",
    "triggers",
    "truncated",
    "type",
    "types",
    "undoes",
    "unique",
    "unique_together",
    "until",
    "updated",
    "use",
    "value",
    "values",
    "version",
    "visible_to_roles",
    "writable_by_roles",
    "zone",
];

/// The body of an answer.
pub(crate) struct Body {
    pub bytes: Vec<u8>,
    /// Ends with the call.
    pub clock: Clock,
    /// Tells that this is the stored answer to an earlier request.
    pub is_replayed: bool,
}

/// The JSON text of one value. `serde_json` has accepted it, alone or as a part of an answer.
#[derive(Clone, Copy)]
pub(crate) struct Raw<'a> {
    pub text: &'a str,
    clock: &'a Clock,
}

impl<'a> Raw<'a> {
    pub fn new(text: &'a str, clock: &'a Clock) -> Self {
        Raw { text, clock }
    }

    /// Two programs can read a name that is there twice in different ways, so a check of one says nothing about
    /// what the other one saves. It returns nothing when the time is over.
    pub fn check_names(self) -> Option<Names> {
        Walker::new(self.text, self.clock).check_names()
    }

    pub fn has_good_names(self) -> bool {
        self.check_names() == Some(Names::Good)
    }

    /// Notes that the answer around this value goes over a limit.
    pub fn exceed(self, what: &'static str, limit: usize) {
        self.clock.exceed(what, limit);
    }

    /// Returns nothing for a value that is not a text.
    pub fn read_text(self) -> Option<Cow<'a, str>> {
        let mut walker = Walker::new(self.text, self.clock);
        walker.space()?;
        scan::decode(walker.string()?, self.clock)
    }

    /// Gives each member of an object to `visit`. It returns false when `visit` does, and for another value.
    pub fn members(self, mut visit: impl FnMut(Cow<'a, str>, Raw<'a>) -> bool) -> bool {
        self.each(b'{', b'}', |walker| {
            let name = scan::decode(walker.string()?, self.clock)?;
            walker.space()?;
            walker.expect(b':')?;
            walker.space()?;
            visit(name, Raw { text: walker.value()?, ..self }).then_some(())
        })
        .is_some()
    }

    /// Gives each item of an array to `visit`, as [`Raw::members`] does.
    pub fn items(self, mut visit: impl FnMut(Raw<'a>) -> bool) -> bool {
        self.each(b'[', b']', |walker| visit(Raw { text: walker.value()?, ..self }).then_some(()))
            .is_some()
    }

    /// Goes through a list between two brackets. `read` reads one part of it.
    fn each(
        self,
        open: u8,
        close: u8,
        mut read: impl FnMut(&mut Walker<'a>) -> Option<()>,
    ) -> Option<()> {
        let mut walker = Walker::new(self.text, self.clock);
        walker.space()?;
        walker.expect(open)?;
        walker.space()?;
        if walker.here()? == close {
            return Some(());
        }
        loop {
            read(&mut walker)?;
            walker.space()?;
            match walker.byte()? {
                b',' => walker.space()?,
                byte => return (byte == close).then_some(()),
            }
        }
    }
}

/// The members of an object of the API that the client knows.
pub(crate) struct Object<'a>(Vec<(&'static str, Raw<'a>)>);

impl<'a> Object<'a> {
    /// Returns nothing for a member that is missing or null.
    pub fn get(&self, name: &str) -> Option<Raw<'a>> {
        debug_assert!(API_NAMES.contains(&name), "{name} is not in the list of the names");
        self.0
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, raw)| *raw)
            .filter(|raw| raw.text != "null")
    }

    /// Tells if the member is there, also when it is null.
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(known, _)| *known == name)
    }

    /// Is [`Object::optional`] for a member whose null has no meaning, so that it is a wrong answer.
    pub fn maybe<T>(
        &self,
        name: &str,
        read: impl FnOnce(&Self, &str) -> Option<T>,
    ) -> Option<Option<T>> {
        if self.has(name) { read(self, name).map(Some) } else { Some(None) }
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
        self.get(name)?.read_text().map(Cow::into_owned)
    }

    /// Returns nothing for a member that is missing, negative or not an integer.
    pub fn count(&self, name: &str) -> Option<i64> {
        self.get(name)?.text.parse().ok().filter(|number| *number >= 0)
    }

    /// Returns nothing for a member that is missing or has another type.
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.get(name)?.text.parse().ok()
    }
}

/// Returns the body of an answer when it is JSON.
pub(crate) fn read_json(body: &Body) -> Option<Raw<'_>> {
    let text = std::str::from_utf8(&body.bytes).ok()?;
    scan::is_json(text, MAX_ANSWER_DEPTH, &body.clock).then(|| Raw::new(text, &body.clock))
}

/// Reads the body of an answer, as [`read_object`] does.
pub(crate) fn read_answer<'a>(body: &'a Body, open: &[&str]) -> Option<Object<'a>> {
    read_object(read_json(body)?, open)
}

/// Reads one member of an answer, and looks at no other one. The inner value is `None` when the member is missing or
/// null. As in [`read_object`], it is an error when the name is there twice or in another form.
pub(crate) fn read_member<'a>(body: &'a Body, name: &str) -> Option<Option<Raw<'a>>> {
    let mut found = None;
    let is_valid = read_json(body)?.members(|other, value| {
        if other == name {
            return found.replace(value).is_none();
        }
        !is_other_form(&other) || fold(&other) != name
    });
    is_valid.then_some(found.filter(|raw| raw.text != "null"))
}

/// Reads an object of the API. A name that is there twice at any level, or a known name in another form
/// such as "Committed", is an error: another program could read such an answer in another way.
///
/// `open` has the members with values of records. The caller checks these with their types, because a
/// JSON value of a user can have a name twice.
pub(crate) fn read_object<'a>(raw: Raw<'a>, open: &[&str]) -> Option<Object<'a>> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let is_valid = raw.members(|name, value| {
        let known = API_NAMES.iter().find(|known| **known == name);
        if let Some(known) = known {
            found.push((*known, value));
        }
        let is_right = known.is_some() || !is_other_form(&name);
        let is_checked = open.contains(&&*name) || value.has_good_names();
        is_right && is_checked && seen.insert(name)
    });
    is_valid.then_some(Object(found))
}

/// Finds a problem with the names in an answer that the client refused already. It also looks into the JSON
/// values of a user, so it is not a check of a good answer.
pub(crate) fn wrong_names(body: &Body) -> Option<Names> {
    read_json(body)?.check_names().filter(|names| *names != Names::Good)
}

/// Finds a known name with other letters.
fn is_other_form(name: &str) -> bool {
    let is_usual = name.bytes().all(|c| c.is_ascii_lowercase() || c == b'_');
    if is_usual || name.len() > 64 {
        return false;
    }
    API_NAMES.contains(&fold(name).as_str())
}

/// Makes all letters small. Two steps also find letters such as U+017F, which is an "s".
fn fold(name: &str) -> String {
    name.to_uppercase().to_lowercase()
}

/// Reads an array with at most `max` items. A missing array is an error.
pub(crate) fn list<'a, T>(
    raw: Option<Raw<'a>>,
    max: usize,
    mut read: impl FnMut(Raw<'a>) -> Option<T>,
) -> Option<Vec<T>> {
    let mut all = Vec::new();
    let is_valid = raw?.items(|raw| {
        if all.len() == max {
            return false;
        }
        read(raw).map(|one| all.push(one)).is_some()
    });
    is_valid.then_some(all)
}

/// Is [`list`] with a limit of this client. An answer that goes over it gets an error of its own, which names
/// `what`.
pub(crate) fn limited_list<'a, T>(
    raw: Option<Raw<'a>>,
    max: usize,
    what: &'static str,
    mut read: impl FnMut(Raw<'a>) -> Option<T>,
) -> Option<Vec<T>> {
    let mut count = 0;
    list(raw, usize::MAX, |raw| {
        if count == max {
            raw.exceed(what, max);
            return None;
        }
        count += 1;
        read(raw)
    })
}

/// Tells if a text of the caller is JSON with at most `max` levels.
pub(crate) fn is_valid(text: &str, max: usize) -> bool {
    scan::is_json(text, max, &Clock::unlimited())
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn body(text: String, clock: Clock) -> Body {
        Body { bytes: text.into_bytes(), clock, is_replayed: false }
    }

    /// A value with 130 levels around one long text.
    fn deep() -> String {
        let (open, close) = ("[".repeat(130), "]".repeat(130));
        format!("{{\"new\":{open}\"{}\"{close}}}", "a".repeat(1 << 20))
    }

    #[test]
    fn the_work_does_not_grow_with_the_levels() {
        let body = body(deep(), Clock::unlimited());
        assert!(read_answer(&body, &[]).is_some());
        assert_eq!(wrong_names(&body), None);
        let (spent, size) = (body.clock.spent.get(), body.bytes.len());
        assert!(spent < 10 * size, "{spent} bytes of work for an answer of {size}");
    }

    #[test]
    fn an_answer_is_one_object_in_utf_8() {
        let is_read = |bytes: &[u8]| {
            let clock = Clock::unlimited();
            read_answer(&Body { bytes: bytes.to_vec(), clock, is_replayed: false }, &[]).is_some()
        };
        assert!(is_read(b" {\"a\":\"\xc3\xa9\"}\n"));
        for wrong in [
            // A byte that no text has, a text in more bytes than it needs, and one half of a character.
            &b"{\"a\":\"\xff\"}"[..],
            b"{\"a\":\"\xc0\xaf\"}",
            b"{\"a\":\"\xed\xa0\x80\"}",
            b"{\"a\":\"\xc3\"}",
            b"\xef\xbb\xbf{}",
            b"{}x",
            b"{}\0",
            b"[]",
            b"",
        ] {
            assert!(!is_read(wrong), "{wrong:?}");
        }
    }

    #[test]
    fn a_reader_stops_when_the_time_is_over() {
        let body = body(deep(), Clock::until(Instant::now()));
        assert!(read_answer(&body, &[]).is_none() && body.clock.is_over());
        assert_eq!(wrong_names(&body), None, "nobody knows that");
    }
}
