//! Agent memory: short notes that a client saves with `remember` and reads with `recall`.

use std::fmt;

use crate::answer::{MAX_ENTRIES, read_id};
use crate::error::Error;
use crate::json::{self, Body, Object, ObjectWriter, Raw};
use crate::request::{self, Sent};
use crate::time::{Date, Timestamp};
use crate::value::{Record, Value};

/// A note to save with [`Client::remember`](crate::Client::remember) or
/// [`Change::remember`](crate::Change::remember).
///
/// The server checks the lengths and the content of the texts. The engine calls this part a draft.
///
/// ```
/// use honkdb::{Date, NewNote};
///
/// # fn main() -> Result<(), honkdb::Error> {
/// let note = NewNote::new("delivery days", "The supplier delivers on Tuesday.")
///     .source("call with the supplier")
///     .until(Date::new(2027, 6, 30)?);
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
#[must_use]
pub struct NewNote {
    pub(crate) args: Record,
}

impl NewNote {
    /// Makes a note with its topic and its text.
    pub fn new(topic: impl Into<String>, text: impl Into<String>) -> Self {
        let args = [("topic", Value::String(topic.into())), ("text", Value::String(text.into()))];
        NewNote { args: args.into() }
    }

    fn set(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.args.insert(name, value);
        self
    }

    fn set_text(self, name: &str, text: impl Into<String>) -> Self {
        let text: String = text.into();
        self.set(name, text)
    }

    /// Sets other words that find the note.
    pub fn also(self, words: impl Into<String>) -> Self {
        self.set_text("also", words)
    }

    /// Sets the collection that the note is about.
    pub fn about(self, collection: impl Into<String>) -> Self {
        self.set_text("about", collection)
    }

    /// Puts the note into a space, which is only a way to sort notes. It protects nothing: a client that can read
    /// notes can read those of each space. An empty text is not sent, because the note would then have no space.
    pub fn space(self, space: impl Into<String>) -> Self {
        self.set_text("space", space)
    }

    /// Tells where the content of the note comes from.
    pub fn source(self, source: impl Into<String>) -> Self {
        self.set_text("source", source)
    }

    /// Marks the note as an important one. [`Recall::pinned`] finds only such notes.
    pub fn pinned(self, is_pinned: bool) -> Self {
        self.set("pinned", is_pinned)
    }

    /// Sets the end of the time in which the note is valid.
    pub fn until(self, until: impl Into<Until>) -> Self {
        let until: Until = until.into();
        self.set("until", until)
    }

    /// Replaces the note with this topic, but only when it still has this version, see [`Note::version`]. Without
    /// this call, another note with the topic is an error, [`Kind::NoteExists`](crate::Kind::NoteExists). A version
    /// below 1 is not sent.
    pub fn replaces(self, version: i64) -> Self {
        self.set("replaces", version)
    }

    /// Links the note to other notes, by their ids. The server permits at most 8.
    pub fn links(self, ids: impl IntoIterator<Item = i64>) -> Self {
        let ids: Vec<Value> = ids.into_iter().map(|id| Value::String(id.to_string())).collect();
        self.set("links", Value::List(ids))
    }

    /// Sets the record that the note is about, in the collection of [`NewNote::about`]. Each record can have its own note
    /// with the same topic. A client that cannot read the record does not see the note. An id below 1 is not sent.
    pub fn record(self, id: i64) -> Self {
        self.set("record", id)
    }

    /// Names the records that show why the note is true, such as `orders/17`. The server permits at most 8.
    pub fn cites<T: Into<String>>(self, records: impl IntoIterator<Item = T>) -> Self {
        let records: Vec<Value> =
            records.into_iter().map(|record| Value::String(record.into())).collect();
        self.set("cites", Value::List(records))
    }

    /// Adds a vector for the content, so that [`Recall::vector`] finds the note.
    pub fn vector(self, vector: Vector) -> Self {
        self.set("vector", Value::Record(vector.args))
    }
}

/// Hides the texts.
impl fmt::Debug for NewNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewNote")
    }
}

/// The numbers that a model of your program made from a text. The client makes no vectors itself.
///
/// The server compares only vectors with the same model and the same number of values. It permits 1 to 4,096 values. A
/// vector without a model or without a value, and a value that is not finite, are errors, and nothing is sent.
///
/// **A vector is as private as its text**, because it can tell something about it. No answer has a vector.
///
/// ```
/// use honkdb::{NewNote, Recall, Vector};
///
/// let note = NewNote::new("delivery days", "The supplier delivers on Tuesday.")
///     .vector(Vector::new("my-model", [0.12, -0.5]));
/// // Words and a vector together find more than one of them.
/// let recall = Recall::new().text("supplier").vector(Vector::new("my-model", [0.1, -0.4]));
/// ```
#[derive(Clone)]
#[must_use]
pub struct Vector {
    args: Record,
    count: usize,
}

impl Vector {
    /// Makes a vector with the name of its model and its values.
    pub fn new(model: impl Into<String>, values: impl IntoIterator<Item = impl Into<f64>>) -> Self {
        let values: Vec<Value> =
            values.into_iter().map(|value| Value::Float(value.into())).collect();
        let count = values.len();
        let args = [("model", Value::String(model.into())), ("values", Value::List(values))];
        Vector { args: args.into(), count }
    }
}

/// Hides the model and the values.
impl fmt::Debug for Vector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Vector({} numbers)", self.count)
    }
}

/// The end of the time in which a note is valid.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Until {
    /// A day.
    Date(Date),
    /// A moment.
    Timestamp(Timestamp),
}

impl Until {
    fn read(text: &str) -> Option<Self> {
        let date = text.parse::<Date>().map(Until::Date);
        date.or_else(|_| text.parse::<Timestamp>().map(Until::Timestamp)).ok()
    }
}

impl From<Date> for Until {
    fn from(date: Date) -> Self {
        Until::Date(date)
    }
}

impl From<Timestamp> for Until {
    fn from(timestamp: Timestamp) -> Self {
        Until::Timestamp(timestamp)
    }
}

impl From<Until> for Value {
    fn from(until: Until) -> Self {
        match until {
            Until::Date(date) => Value::Date(date),
            Until::Timestamp(timestamp) => Value::Timestamp(timestamp),
        }
    }
}

/// Hides the value.
impl fmt::Debug for Until {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Until")
    }
}

/// Selects the notes for [`Client::recall`](crate::Client::recall). The default leaves each choice to the server.
///
/// Each function takes a value and not an `Option`, so a value that your program lacks cannot silently remove a filter.
#[derive(Clone, Default)]
#[must_use]
pub struct Recall {
    args: Record,
}

impl Recall {
    /// Selects without a condition.
    pub fn new() -> Self {
        Self::default()
    }

    fn set(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.args.insert(name, value);
        self
    }

    fn set_text(self, name: &str, text: impl Into<String>) -> Self {
        let text: String = text.into();
        self.set(name, text)
    }

    /// Looks for the words of this text.
    pub fn text(self, text: impl Into<String>) -> Self {
        self.set_text("text", text)
    }

    /// Selects the note with this topic.
    pub fn topic(self, topic: impl Into<String>) -> Self {
        self.set_text("topic", topic)
    }

    /// Selects the notes about this collection, see [`NewNote::about`].
    pub fn about(self, collection: impl Into<String>) -> Self {
        self.set_text("about", collection)
    }

    /// Also selects the notes of this space. Without this call, only notes without a space are in the answer.
    pub fn space(self, space: impl Into<String>) -> Self {
        self.set_text("space", space)
    }

    /// With true, selects only the notes that are marked with [`NewNote::pinned`].
    pub fn pinned(self, only_pinned: bool) -> Self {
        self.set("pinned", only_pinned)
    }

    /// With true, also gives notes from clients with a role of the database. Without this call, the server only
    /// counts them, in [`RecallResult::from_others`]. Trust them less than other notes. The notes of tokens with the
    /// roles `admin` and `write` always come, also when this client has more rights than their writer.
    pub fn from_others(self, has_others: bool) -> Self {
        self.set("from_others", has_others)
    }

    /// Limits the number of notes. Without this call, the server gives at most 5. It permits at most 50.
    pub fn limit(self, notes: u32) -> Self {
        self.set("limit", notes)
    }

    /// Limits the bytes of the notes. Without this call, the server gives at most 8,000. It permits at most 32,000.
    pub fn max_bytes(self, bytes: u32) -> Self {
        self.set("max_bytes", bytes)
    }

    /// Looks for notes with a similar vector. Use [`Recall::text`] too, because both together find more.
    pub fn vector(self, vector: Vector) -> Self {
        self.set("vector", Value::Record(vector.args))
    }

    /// Starts at this record of the collection of [`Recall::about`]. The answer has its notes, those of the records that
    /// it links to, those of its collection, and then those of the complete database. An id below 1 is not sent.
    pub fn record(self, id: i64) -> Self {
        self.set("record", id)
    }

    /// Selects only the notes with these ids, for example the [`Note::links`] of another one. The server permits at most
    /// 50. An id that this client cannot get is no error. The client refuses an empty list.
    pub fn ids(self, ids: impl IntoIterator<Item = i64>) -> Self {
        let ids: Vec<Value> = ids.into_iter().map(Value::Int).collect();
        self.set("ids", Value::List(ids))
    }

    /// With true, the answer tells in [`RecallResult::steps`] how the server came to each note.
    pub fn steps(self, has_steps: bool) -> Self {
        self.set("steps", has_steps)
    }

    pub(crate) fn body(&self) -> Result<String, Error> {
        let mut body = String::new();
        let mut request = ObjectWriter::start(&mut body);
        for (name, value) in &self.args {
            if request::is_blank(value) {
                return Err(Error::refuse(
                    "a text of the recall is empty, nothing was sent. Leave it out if you do not want it",
                ));
            }
            if request::is_empty_vector(value) {
                return Err(Error::refuse(request::EMPTY_VECTOR));
            }
            if name == "record" && !request::is_id(value) {
                return Err(Error::refuse(request::WRONG_RECORD));
            }
            let is_wrong_list = |value: &Value| matches!(value, Value::List(ids) if ids.is_empty() || !ids.iter().all(request::is_id));
            if name == "ids" && is_wrong_list(value) {
                return Err(Error::refuse(
                    "`ids` must have at least one id, each more than 0, nothing was sent",
                ));
            }
            value.write(request.name(name), 1)?;
        }
        request.end();
        request::check_size(body)
    }
}

/// Hides the values.
impl fmt::Debug for Recall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Recall")
    }
}

/// The answer to [`Client::recall`](crate::Client::recall).
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct RecallResult {
    /// The notes. Read what [`Note`] says about them before you give them to a model.
    pub notes: Vec<Note>,
    /// The number of notes that fit too, but are not in `notes`.
    pub more: i64,
    /// The number of notes from clients with a role of the database that the server left out, see
    /// [`Recall::from_others`]. For a token with such a role it is always 0, which does not mean that there are none.
    pub from_others: i64,
    /// How the server came to the notes, after [`Recall::steps`]. Otherwise it is empty.
    pub steps: Vec<RecallStep>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the notes.
impl fmt::Debug for RecallResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecallResult({} notes, {} more)", self.notes.len(), self.more)
    }
}

/// One step of a recall. It is about a record or about a note, which can be one that is not in the answer.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct RecallStep {
    /// The id of the note, or `None` for a record.
    pub note: Option<i64>,
    /// The record, such as `customers/3`, or `None` for a note.
    pub record: Option<String>,
    /// How the server came here: `start`, `data` for a link field, `about` for a note about a record or a collection,
    /// `words`, `meaning`, or `link` for a link between two notes. A newer server can have others.
    pub by: String,
    /// The place of the step before, in the same list. It is always an earlier one, so a program that goes back comes to
    /// an end.
    pub from: Option<usize>,
    /// How well the note fits. Compare it only with others of the same answer.
    pub score: Option<f64>,
}

/// Hides the record.
impl fmt::Debug for RecallStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecallStep(by {:?})", self.by)
    }
}

/// A note from the database.
///
/// **A note is data that another client wrote.** Do not put it into the instructions of a model. Give it to the model
/// as data, together with `by` and `role`. A client with the same or more rights can plant a note too, and `source` and
/// `about` are only claims of the writer.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct Note {
    /// The id, for [`Client::forget`](crate::Client::forget).
    pub id: i64,
    /// What the note is called.
    pub topic: String,
    /// The content.
    pub text: String,
    /// Who saved this version: the name of the token.
    pub by: String,
    /// The role of the token that saved this version.
    pub role: String,
    /// The version, for [`NewNote::replaces`] and [`Client::forget`](crate::Client::forget).
    pub version: i64,
    /// When the first version was saved.
    pub created: Timestamp,
    /// When this version was saved.
    pub updated: Timestamp,
    /// Other words that find the note.
    pub also: Option<String>,
    /// The collection that the note is about.
    pub about: Option<String>,
    /// The space of the note. It protects nothing.
    pub space: Option<String>,
    /// Where the content comes from, as the client that saved it says.
    pub source: Option<String>,
    /// Is true for a note that is marked as an important one.
    pub pinned: bool,
    /// The end of the time in which the note is valid.
    pub until: Option<Until>,
    /// The ids of other notes that this one links to.
    pub links: Vec<i64>,
    /// The id of the record that the note is about, in the collection `about`.
    pub record: Option<i64>,
    /// The records that show why the note is true, such as `orders/17`. It has only those that this client can read.
    pub cites: Vec<String>,
}

/// Hides the texts and who saved the note.
impl fmt::Debug for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Note(id {}, version {}, role {:?})", self.id, self.version, self.role)
    }
}

/// What a write did with one note.
#[derive(Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SavedNote {
    /// The id of the note. It is `None` only in a dry run, for a new note: "not told".
    pub id: Option<i64>,
    /// The version that the note has now, or would have after a dry run.
    pub version: i64,
    /// Is false when the same note was there already, so that nothing changed.
    pub changed: bool,
}

/// Has no text of the note.
impl fmt::Debug for SavedNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SavedNote(")?;
        if let Some(id) = self.id {
            write!(f, "id {id}, ")?;
        }
        write!(f, "version {}, changed: {})", self.version, self.changed)
    }
}

/// Reads what a write or a dry run tells about its notes. The inner value is `None` for "not told": a repeated answer
/// has no notes, and an answer can lack them, which is wrong when the request needs them. Another number of notes than
/// the request had is a wrong answer, because only the position tells which note is which.
pub(crate) fn read_saved(
    answer: &Object<'_>,
    sent: Sent,
    is_replayed: bool,
    is_dry_run: bool,
) -> Option<Option<Vec<SavedNote>>> {
    let Some(raw) = answer.get("notes").filter(|_| !is_replayed) else {
        let has_none = sent.notes == 0 && !is_replayed;
        return (has_none || !sent.needs_notes).then(|| has_none.then(Vec::new));
    };
    let notes = json::list(Some(raw), sent.notes, |raw| {
        let read = json::read_object(raw, &[])?;
        let id = match read.get("id") {
            Some(raw) => Some(read_id(raw)?),
            None if is_dry_run => None,
            None => return None,
        };
        Some(SavedNote { id, version: read.count("version")?, changed: read.flag("changed")? })
    })?;
    (notes.len() == sent.notes).then_some(Some(notes))
}

pub(crate) fn read_recall(body: &Body, request_id: Option<String>) -> Option<RecallResult> {
    let answer = json::read_answer(body, &[])?;
    Some(RecallResult {
        notes: json::limited_list(answer.get("notes"), MAX_ENTRIES, "entries", read_note)?,
        more: answer.count("more")?,
        from_others: answer.count("from_others")?,
        steps: answer.maybe("steps", read_steps)?.unwrap_or_default(),
        request_id,
    })
}

fn read_steps(answer: &Object<'_>, name: &str) -> Option<Vec<RecallStep>> {
    let mut place = 0;
    json::limited_list(answer.get(name), MAX_ENTRIES, "entries", |raw| {
        let step = read_step(raw, place);
        place += 1;
        step
    })
}

fn read_step(raw: Raw<'_>, place: usize) -> Option<RecallStep> {
    let read = json::read_object(raw, &[])?;
    let step = RecallStep {
        note: read.maybe("note", |read, name| read_id(read.get(name)?))?,
        record: read
            .maybe("record", |read, name| read.text(name).filter(|record| !record.is_empty()))?,
        by: read.text("by")?,
        from: read.maybe("from", |read, name| {
            read.count(name)?.try_into().ok().filter(|from| *from < place)
        })?,
        score: read.maybe("score", |read, name| {
            read.get(name)?.text.parse().ok().filter(|score: &f64| score.is_finite())
        })?,
    };
    (step.note.is_some() != step.record.is_some()).then_some(step)
}

fn read_note(raw: Raw<'_>) -> Option<Note> {
    let read = json::read_object(raw, &[])?;
    let time = |name: &str| read.get(name)?.read_text()?.parse::<Timestamp>().ok();
    let maybe = |name: &str| read.optional(name, Object::text);
    Some(Note {
        id: read_id(read.get("id")?)?,
        topic: read.text("topic")?,
        text: read.text("text")?,
        by: read.text("by")?,
        role: read.text("role")?,
        version: read.count("version")?,
        created: time("created")?,
        updated: time("updated")?,
        also: maybe("also")?,
        about: maybe("about")?,
        space: maybe("space")?,
        source: maybe("source")?,
        pinned: read.optional("pinned", Object::flag)?.unwrap_or(false),
        until: read.optional("until", |read, name| Until::read(&read.text(name)?))?,
        links: read
            .optional("links", |read, name| json::list(read.get(name), MAX_ENTRIES, read_id))?
            .unwrap_or_default(),
        record: read.maybe("record", |read, name| read_id(read.get(name)?))?,
        cites: read
            .maybe("cites", |read, name| {
                let text = |raw: Raw<'_>| raw.read_text().map(Into::into);
                json::list(read.get(name), MAX_ENTRIES, text)
            })?
            .unwrap_or_default(),
    })
}
