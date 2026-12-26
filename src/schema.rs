//! The collections and fields of a database, for programs.

use std::borrow::Cow;
use std::fmt;

use crate::answer::MAX_ENTRIES;
use crate::json::{self, Body, Object, Raw};
use crate::value::Json;

/// The answer to [`Client::schema`](crate::Client::schema). It has only what the token can see: a name that is missing
/// here can still be taken.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Schema {
    /// Changes with each part of the schema, but not with [`SchemaCollection::count`]. Compare it only with `==`.
    pub version: String,
    /// The time zone of the database.
    pub zone: String,
    /// How long the database keeps the history. `None` means "not told", which is so for a token with a role of the
    /// database.
    pub history: Option<SchemaHistory>,
    /// What the server knows about the token.
    pub caller: SchemaCaller,
    /// The collections that the token can see.
    pub collections: Vec<SchemaCollection>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the names.
impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Schema({} collections)", self.collections.len())
    }
}

/// How long the database keeps the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaHistory {
    /// It keeps none.
    Off,
    /// It keeps each change for this number of days.
    Days(i64),
    /// It keeps each change for ever.
    Forever,
}

/// The owner of a token.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaCaller {
    /// The name of the token.
    pub name: String,
    /// The role of the token: `read`, `write` or `admin`. A newer server can have others.
    pub role: String,
    /// The role of the database that limits the token, if there is one.
    pub database_role: Option<String>,
    /// Tells if the token can save notes in the agent memory now.
    pub can_remember: bool,
}

/// Hides the names.
impl fmt::Debug for SchemaCaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Caller")
    }
}

/// A collection that the token can see.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaCollection {
    /// The name.
    pub name: String,
    /// What the token can do with the records: `write` or `read`. Compare it with `write`: any other text gives no right
    /// to write.
    pub access: String,
    /// Is true for the collection with the notes of the agent memory.
    pub memory: bool,
    /// Is true when the token can see only some of the records.
    pub is_filtered: bool,
    /// The number of records. It is `None` when `is_filtered` is true.
    pub count: Option<i64>,
    /// The stored fields.
    pub fields: Vec<SchemaField>,
    /// The computed fields.
    pub computed: Vec<SchemaComputed>,
    /// The rules for each record.
    pub checks: Vec<SchemaCheck>,
    /// Groups of fields whose values together are there only once.
    pub unique_together: Vec<Vec<String>>,
}

/// Hides the names.
impl fmt::Debug for SchemaCollection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Collection({} fields)", self.fields.len())
    }
}

/// A stored field.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaField {
    /// The name.
    pub name: String,
    /// The type, such as `int` or `link customers`. A link names its collection also when the token cannot see it.
    pub kind: String,
    /// The choices of a field with the type `choice`.
    pub choices: Vec<String>,
    /// Is true when the field has an index.
    pub indexed: bool,
    /// Is true when each record must have a value.
    pub required: bool,
    /// Is true when each value is there only once.
    pub unique: bool,
    /// The JSON of the value that a new record gets. It does not always have the type of the field: a date can have
    /// `"today()"`, and a timestamp `"now()"`.
    pub default: Option<Json>,
    /// The expression that gives a new record its value.
    pub default_expression: Option<String>,
    /// How the server makes the value itself.
    pub auto: Option<String>,
}

/// Hides the names and the values.
impl fmt::Debug for SchemaField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Field")
    }
}

/// A computed field.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaComputed {
    /// The name.
    pub name: String,
    /// The type of its values.
    pub kind: String,
    /// The expression that gives the value.
    pub expression: String,
}

/// Hides the texts.
impl fmt::Debug for SchemaComputed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Computed")
    }
}

/// A rule for each record of a collection.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaCheck {
    /// The condition that must not be false.
    pub condition: String,
    /// What the server tells when it is false.
    pub message: Option<String>,
}

/// Hides the texts.
impl fmt::Debug for SchemaCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Check")
    }
}

pub(crate) fn read_schema(body: &Body, request_id: Option<String>) -> Option<Schema> {
    // A default is a value of the user.
    let answer = json::read_answer(body, &["collections"])?;
    let history = match answer.get("history") {
        Some(raw) => {
            let read = json::read_object(raw, &[])?;
            // A missing member does not tell that the history stays for ever.
            if !read.has("days") {
                return None;
            }
            let days = read.optional("days", Object::count)?;
            Some(days.map_or(SchemaHistory::Forever, SchemaHistory::Days))
        }
        None => answer.has("history").then_some(SchemaHistory::Off),
    };
    let caller = json::read_object(answer.get("caller")?, &[])?;
    Some(Schema {
        version: answer.text("version")?,
        zone: answer.text("zone")?,
        history,
        caller: SchemaCaller {
            name: caller.text("name")?,
            role: caller.text("role")?,
            database_role: caller.optional("database_role", Object::text)?,
            can_remember: flag(&caller, "can_remember")?,
        },
        collections: list(answer.get("collections"), read_collection)?,
        request_id,
    })
}

fn list<'a, T>(raw: Option<Raw<'a>>, read: impl FnMut(Raw<'a>) -> Option<T>) -> Option<Vec<T>> {
    json::limited_list(raw, MAX_ENTRIES, "entries", read)
}

/// Reads a list that the server can leave out when it is empty.
fn optional_list<'a, T>(
    raw: Option<Raw<'a>>,
    read: impl FnMut(Raw<'a>) -> Option<T>,
) -> Option<Vec<T>> {
    if raw.is_none() { Some(Vec::new()) } else { list(raw, read) }
}

/// Reads a flag that the server leaves out when it is false.
fn flag(read: &Object<'_>, name: &str) -> Option<bool> {
    Some(read.optional(name, Object::flag)?.unwrap_or(false))
}

fn text(raw: Raw<'_>) -> Option<String> {
    raw.read_text().map(Cow::into_owned)
}

fn read_collection(raw: Raw<'_>) -> Option<SchemaCollection> {
    let read = json::read_object(raw, &["fields"])?;
    let is_filtered = read.flag("is_filtered")?;
    let count = read.optional("count", Object::count)?;
    // Without this, a program could take a hidden number for an empty collection.
    if count.is_none() && !is_filtered {
        return None;
    }
    Some(SchemaCollection {
        name: read.text("name")?,
        access: read.text("access")?,
        memory: flag(&read, "memory")?,
        is_filtered,
        count,
        fields: list(read.get("fields"), read_field)?,
        computed: list(read.get("computed"), |raw| {
            let read = json::read_object(raw, &[])?;
            Some(SchemaComputed {
                name: read.text("name")?,
                kind: read.text("type")?,
                expression: read.text("expression")?,
            })
        })?,
        checks: optional_list(read.get("checks"), |raw| {
            let read = json::read_object(raw, &[])?;
            Some(SchemaCheck {
                condition: read.text("condition")?,
                message: read.optional("message", Object::text)?,
            })
        })?,
        unique_together: optional_list(read.get("unique_together"), |raw| list(Some(raw), text))?,
    })
}

fn read_field(raw: Raw<'_>) -> Option<SchemaField> {
    let read = json::read_object(raw, &["default"])?;
    Some(SchemaField {
        name: read.text("name")?,
        kind: read.text("type")?,
        choices: optional_list(read.get("choices"), text)?,
        indexed: read.flag("indexed")?,
        required: read.flag("required")?,
        unique: read.flag("unique")?,
        default: read.get("default").map(Json::from_answer),
        default_expression: read.optional("default_expression", Object::text)?,
        auto: read.optional("auto", Object::text)?,
    })
}
