//! The content of a website: types, drafts, and versions with the pages that visitors see.

use std::fmt;

use crate::error::Error;
use crate::json::{self, Body, Object, ObjectWriter, Raw};
use crate::request::{self, Sent};
use crate::value::{Json, Record, Value};

/// The operations with a result in [`WriteResult::content`](crate::WriteResult::content).
pub(crate) const OPERATIONS: &[&str] = &[
    "add_blocks",
    "add_document",
    "delete_block",
    "delete_document",
    "delete_settings",
    "delete_type",
    "erase_version",
    "go_back",
    "move_block",
    "move_document",
    "publish",
    "restore_document",
    "set_block",
    "set_settings",
    "set_type",
];

/// The answer of [`Client::content`](crate::Client::content).
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct Content {
    /// The whole answer. Read it with a JSON library, for example into a type of your own.
    pub answer: Json,
    /// Is `None` for a complete answer. If not, ask again with the same members and these.
    pub next: Option<Record>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the content.
impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Content(more: {})", self.next.is_some())
    }
}

pub(crate) fn body(question: &str, members: &Record) -> Result<String, Error> {
    if question.trim().is_empty() {
        return Err(Error::refuse("a question about the content needs its name"));
    }
    let mut body = String::new();
    let mut request = ObjectWriter::start(&mut body);
    json::write_text(request.name("ask"), question);
    for (name, value) in members {
        if name == "ask" {
            return Err(Error::refuse("a member cannot have the name ask"));
        }
        if request::is_blank(value) || is_empty_list(value) {
            return Err(Error::refuse(
                "a member is null, blank or an empty list, nothing was sent. Leave it out if you do not want it",
            ));
        }
        value.write(request.name(name), 1)?;
    }
    request.end();
    request::check_size(body)
}

fn is_empty_list(value: &Value) -> bool {
    match value {
        Value::List(list) => list.is_empty(),
        Value::Json(json) => {
            json.as_str().trim_start().starts_with('[') && !request::has_items(value)
        }
        _ => false,
    }
}

pub(crate) fn read(body: &Body, request_id: Option<String>) -> Option<Content> {
    let answer = json::read_answer(body, &[])?;
    let next = answer.optional("next", read_next)?;
    Some(Content { answer: Json::from_answer(json::read_json(body)?), next, request_id })
}

/// Refuses a place without a value. With it, a program would read the first part again and again.
fn read_next(answer: &Object<'_>, name: &str) -> Option<Record> {
    let mut next = Record::new();
    let mut has_value = false;
    let is_object = answer.get(name)?.members(|name, value| {
        has_value |= value.text != "null";
        next.insert(name, Json::from_answer(value));
        true
    });
    (is_object && has_value).then_some(next)
}

/// Reads the results of the operations. There must be one for each operation that the client knows, and there can be one
/// for each other. The inner value is `None` for "not told": without the member, the write can still be saved.
pub(crate) fn read_results(answer: &Object<'_>, sent: Sent) -> Option<Option<Vec<Json>>> {
    if !answer.has("content") {
        return Some((sent.content == 0).then(Vec::new));
    }
    let one = |raw: Raw<'_>| raw.members(|_, _| true).then(|| Json::from_answer(raw));
    let results = json::list(answer.get("content"), sent.changes, one)?;
    (results.len() >= sent.content).then_some(Some(results))
}
