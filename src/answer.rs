//! What the server answers, and the code that reads it with the types of the answer.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use crate::Timestamp;
use crate::error::Error;
use crate::files::FileInfo;
use crate::json::{self, Body, Object, Raw};
use crate::value::{Decimal, Json, Record, Value, is_digits};

// These limits stop an answer whose many small values need far more memory than its bytes. The server gives
// at most 100,000 rows, 1000 entries of a history and 100 records of a dry run.
const MAX_ROWS: usize = 100_000;
const MAX_VALUES: usize = 4_000_000;
const MAX_COLUMNS: usize = 10_000;
const MAX_ENTRIES: usize = 10_000;
/// The most values of records in one answer.
const MAX_FIELDS: usize = 1_000_000;
/// The members of a change that have values of a record.
const STATES: &[&str] = &["after", "before"];

/// The answer to a query.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct QueryResult {
    /// The names of the columns.
    pub columns: Vec<String>,
    /// The type of each column, such as `int` or `link customers`.
    pub types: Vec<String>,
    /// One value for each column. [`Value`] has the table of the types.
    pub rows: Vec<Vec<Value>>,
    /// How the server ran the query.
    pub stats: Stats,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

impl QueryResult {
    /// Returns each row with the names of its columns. It fails when two columns have the same name, because
    /// one of them would be lost.
    pub fn records(&self) -> Result<Vec<Record>, Error> {
        let mut names = HashSet::new();
        if !self.columns.iter().all(|name| names.insert(name)) {
            return Err(Error::refuse("two columns of the result have the same name"));
        }
        let record =
            |row: &Vec<Value>| self.columns.iter().cloned().zip(row.iter().cloned()).collect();
        Ok(self.rows.iter().map(record).collect())
    }
}

/// Hides the rows.
impl fmt::Debug for QueryResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "QueryResult({} columns, {} rows)", self.columns.len(), self.rows.len())
    }
}

/// Tells how the server ran a query. `plan`, `scanned` and `elapsed` are `None` for a token with a role of
/// the database, because they depend on records that the role hides.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stats {
    /// How the server found the records.
    pub plan: Option<String>,
    /// The number of rows in the result.
    pub rows: usize,
    /// The number of records that the server read.
    pub scanned: Option<i64>,
    /// Is true when the limit of rows removed rows from the result.
    pub truncated: bool,
    /// The time that the server needed.
    pub elapsed: Option<Duration>,
}

/// Hides the plan, which can have names from the query.
impl fmt::Debug for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Stats({} rows, truncated: {})", self.rows, self.truncated)
    }
}

/// The answer to a write that is on the disk.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct WriteResult {
    /// The ids of the new records, in the order of the changes. One is `None` only when `replayed` is true, and
    /// the server does not tell the id, for example because the token cannot read the record now.
    pub inserted_ids: Vec<Option<i64>>,
    /// The number in the history. It is `None` when the database keeps none, when nothing changed, and for a
    /// token with a role of the database.
    pub change: Option<i64>,
    /// The values that the server added to new records. It can leave out a new record, so use [`Defaults::id`]
    /// to find the record, and not the position.
    pub defaults: Vec<Defaults>,
    /// Is true when some defaults are missing here, because there are too many.
    pub are_defaults_cut: bool,
    /// The triggers that ran, as JSON.
    pub triggers: Option<Json>,
    /// Is true when this is the answer to an earlier try of the same write, which the server kept. The changes
    /// are saved one time. Such an answer has no `defaults` and no `triggers`. See
    /// [`Options::write_keys`](crate::Options::write_keys).
    pub replayed: bool,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the values.
impl fmt::Debug for WriteResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WriteResult({} new records)", self.inserted_ids.len())
    }
}

/// The values that the server added to one new record.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct Defaults {
    /// The name of the collection.
    pub collection: String,
    /// The id of the record.
    pub id: i64,
    /// Only the fields that the server added.
    pub record: Record,
}

/// Hides the values.
impl fmt::Debug for Defaults {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Defaults({} fields)", self.record.len())
    }
}

/// What a write would do.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct DryRunResult {
    /// The records that would change.
    pub records: Vec<RecordChange>,
    /// The number of records that are not in `records`.
    pub more: i64,
    /// The triggers that ran, as JSON.
    pub triggers: Option<Json>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the values.
impl fmt::Debug for DryRunResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DryRunResult({} records, {} more)", self.records.len(), self.more)
    }
}

/// A record at one time.
#[derive(Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct State {
    /// Is `None` when there was no record, and when `is_purged` is true.
    pub record: Option<Record>,
    /// Is true when somebody removed the values for ever.
    pub is_purged: bool,
}

/// Hides the values.
impl fmt::Debug for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields = self.record.as_ref().map_or(0, Record::len);
        write!(f, "State({fields} fields, purged: {})", self.is_purged)
    }
}

/// A record before and after a change.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct RecordChange {
    /// The name of the collection.
    pub collection: String,
    /// The id of the record. A dry run does not have it for a new record when the token has a role of the
    /// database, because it would tell how many records there are. The history always has it.
    pub id: Option<i64>,
    /// The record before the change.
    pub before: State,
    /// The record after the change.
    pub after: State,
}

/// Hides the values.
impl fmt::Debug for RecordChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecordChange")
    }
}

/// Selects a part of the history. The default gives the last changes.
///
/// `None` means "not set". The client refuses a negative number. It sends 0, and the server decides about it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HistoryRequest {
    /// Selects the changes of one record, together with `id`.
    pub collection: Option<String>,
    /// The id of the record.
    pub id: Option<i64>,
    /// Selects the records of one change.
    pub change: Option<i64>,
    /// Selects changes before this number.
    pub before: Option<i64>,
    /// The most entries. With `None`, the server uses its own limit.
    pub limit: Option<u32>,
}

/// Hides the values.
impl fmt::Debug for HistoryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HistoryRequest")
    }
}

/// A part of the history, with the newest change first.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct History {
    /// The changes.
    pub changes: Vec<HistoryEntry>,
    /// The records of one change, when the request selected a change.
    pub records: Vec<RecordChange>,
    /// The number of entries that are not in the answer.
    pub more: i64,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the values.
impl fmt::Debug for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "History({} changes, {} records)", self.changes.len(), self.records.len())
    }
}

/// One change of the history.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct HistoryEntry {
    /// The number of the change.
    pub change: i64,
    /// When the change was made.
    pub at: Timestamp,
    /// Who made it, when the history has it.
    pub by: Option<String>,
    /// Why it was made, when somebody gave a reason.
    pub reason: Option<String>,
    /// The number of the change that this one took back.
    pub undoes: Option<i64>,
    /// The number of records that changed.
    pub records: i64,
    /// Is true when the change is one of the structure.
    pub is_schema: bool,
    /// The record before the change. Only the changes of one record have it.
    pub before: State,
    /// The record after the change. Only the changes of one record have it.
    pub after: State,
}

/// Hides the values.
impl fmt::Debug for HistoryEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HistoryEntry({})", self.change)
    }
}

/// A complete copy of the database on the server.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Backup {
    /// The name of the file on the server.
    pub file: String,
    /// The number of records in the copy.
    pub records: i64,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the name of the file.
impl fmt::Debug for Backup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Backup({} records)", self.records)
    }
}

pub(crate) fn read_query(body: &Body, request_id: Option<String>) -> Option<QueryResult> {
    let answer = json::read_answer(body, &["rows"])?;
    let text = |raw: Raw<'_>| raw.read_text().map(Cow::into_owned);
    let texts = |name| json::limited_list(answer.get(name), MAX_COLUMNS, "columns", text);
    let (columns, types) = (texts("columns")?, texts("types")?);
    let read = json::read_object(answer.get("stats")?, &[])?;
    let time = |read: &Object<'_>, name: &str| {
        read.count(name)?.try_into().ok().map(Duration::from_micros)
    };
    let stats = Stats {
        plan: read.optional("plan", Object::text)?,
        rows: read.count("rows")?.try_into().ok()?,
        scanned: read.optional("scanned", Object::count)?,
        truncated: read.flag("truncated")?,
        elapsed: read.optional("elapsed_us", time)?,
    };
    if columns.len() != types.len() {
        return None;
    }
    let values = stats.rows.saturating_mul(columns.len());
    for (what, count, limit) in [("rows", stats.rows, MAX_ROWS), ("values", values, MAX_VALUES)] {
        if count > limit {
            body.clock.exceed(what, limit);
            return None;
        }
    }
    let readers: Vec<Type> = types.iter().map(|name| Type::of(name)).collect();
    let rows = json::list(answer.get("rows"), stats.rows, |raw| read_row(raw, &readers))?;
    (rows.len() == stats.rows).then_some(QueryResult { columns, types, rows, stats, request_id })
}

/// The fields of one record, without its id.
pub(crate) struct Found {
    pub types: Vec<String>,
    pub record: Record,
    /// The same values, each with the exact JSON of the answer.
    pub originals: Record,
}

/// Reads the answer to a query for the id and these fields of one record. It gives `Some(None)` when there is
/// no record.
pub(crate) fn read_fields(body: &Body, id: i64, fields: &[&str]) -> Option<Option<Found>> {
    let QueryResult { columns, mut types, rows, stats, .. } = read_query(body, None)?;
    let is_right = columns.iter().map(String::as_str).eq(["id"].iter().chain(fields).copied());
    if !is_right || stats.truncated || rows.len() > 1 {
        return None;
    }
    let Some(values) = rows.into_iter().next() else { return Some(None) };
    let answer = json::read_answer(body, &["rows"])?;
    let mut row = None;
    let is_read = answer.get("rows")?.items(|raw| {
        row = json::list(Some(raw), columns.len(), |raw| Some(Json::from_answer(raw)));
        row.is_some()
    });
    let mut originals = row.filter(|_| is_read)?.into_iter();
    // The answer must be about the record that was asked for.
    if originals.next()?.as_str() != format!("\"{id}\"") {
        return None;
    }
    types.remove(0);
    let names = || fields.iter().copied();
    Some(Some(Found {
        types,
        record: names().zip(values.into_iter().skip(1)).collect(),
        originals: names().zip(originals.map(Value::Json)).collect(),
    }))
}

/// Tells if the server compares values of this type with those of [`Change::expected`](crate::Change::expected).
pub(crate) fn can_be_expected(name: &str) -> bool {
    !matches!(Type::of(name), Type::File | Type::Json | Type::Other)
}

fn read_row(raw: Raw<'_>, types: &[Type]) -> Option<Vec<Value>> {
    let mut row = Vec::with_capacity(types.len());
    let is_valid = raw.items(|raw| {
        types.get(row.len()).and_then(|kind| kind.read(raw)).map(|value| row.push(value)).is_some()
    });
    (is_valid && row.len() == types.len()).then_some(row)
}

/// Reads the answer to a write with this number of changes.
pub(crate) fn read_write(
    body: &Body,
    request_id: Option<String>,
    changes: usize,
) -> Option<WriteResult> {
    let answer = json::read_answer(body, &["defaults"])?;
    if !answer.flag("committed")? {
        return None;
    }
    let mut records = RecordReader::new(&answer)?;
    let defaults = match answer.get("defaults") {
        Some(raw) => json::list(Some(raw), changes, |raw| records.defaults(raw))?,
        None => Vec::new(),
    };
    let is_complete = match answer.get("defaults_complete") {
        Some(raw) => raw.text.parse().ok()?,
        None => true,
    };
    // Only the stored answer to an earlier request can have "0", which means "no id".
    let new_id = |raw: Raw<'_>| {
        let is_none = body.is_replayed && raw.read_text()? == "0";
        if is_none { Some(None) } else { read_id(raw).map(Some) }
    };
    Some(WriteResult {
        inserted_ids: json::list(answer.get("inserted_ids"), changes, new_id)?,
        change: answer.optional("change", Object::count)?,
        defaults,
        are_defaults_cut: !is_complete,
        triggers: answer.get("triggers").map(Json::from_answer),
        replayed: body.is_replayed,
        request_id,
    })
}

/// Reads how long the server keeps the key of a write. The inner value is `None` when it has no keys.
pub(crate) fn read_key_life(body: &Body) -> Option<Option<Duration>> {
    let answer = json::read_answer(body, &[])?;
    let seconds = match answer.get("idempotency") {
        Some(raw) => json::read_object(raw, &[])?.optional("seconds", Object::count)?,
        None => None,
    };
    let seconds = seconds.and_then(|seconds| u64::try_from(seconds).ok());
    Some(seconds.filter(|seconds| *seconds > 0).map(Duration::from_secs))
}

/// Tells if an answer is one to a dry run. Without that, the server perhaps does not know `dry_run`, and
/// saved the changes.
pub(crate) fn is_dry_run(body: &Body) -> bool {
    json::read_answer(body, &["records"]).is_some_and(|answer| {
        answer.flag("dry_run") == Some(true)
            && answer.get("committed").is_none_or(|raw| raw.text == "false")
    })
}

pub(crate) fn read_dry_run(body: &Body, request_id: Option<String>) -> Option<DryRunResult> {
    let answer = json::read_answer(body, &["records"])?;
    let mut records = RecordReader::new(&answer)?;
    Some(DryRunResult {
        records: json::limited_list(answer.get("records"), MAX_ENTRIES, "entries", |raw| {
            records.change(raw)
        })?,
        more: answer.count("more")?,
        triggers: answer.get("triggers").map(Json::from_answer),
        request_id,
    })
}

pub(crate) fn read_history(
    body: &Body,
    request_id: Option<String>,
    part: &HistoryRequest,
) -> Option<History> {
    let answer = json::read_answer(body, &["after", "before", "changes", "states"])?;
    let mut records = RecordReader::new(&answer)?;
    let more = answer.count("more")?;
    if part.change.is_none() {
        let collection = part.collection.as_deref().unwrap_or_default();
        let entry = |raw| records.entry(collection, &json::read_object(raw, STATES)?);
        let changes = json::limited_list(answer.get("changes"), MAX_ENTRIES, "entries", entry)?;
        return Some(History { changes, records: Vec::new(), more, request_id });
    }
    let states = json::limited_list(answer.get("states"), MAX_ENTRIES, "entries", |raw| {
        records.change(raw).filter(|change| change.id.is_some())
    })?;
    let changes = vec![records.entry("", &answer)?];
    Some(History { changes, records: states, more, request_id })
}

/// Returns the number of the change, if the answer has one.
pub(crate) fn read_upload(body: &Body) -> Option<Option<i64>> {
    let answer = json::read_answer(body, &[])?;
    if answer.flag("committed")? { answer.optional("change", Object::count) } else { None }
}

pub(crate) fn read_backup(body: &Body, request_id: Option<String>) -> Option<Backup> {
    let answer = json::read_answer(body, &[])?;
    let (file, records) = (answer.text("file")?, answer.count("records")?);
    (!file.is_empty()).then_some(Backup { file, records, request_id })
}

/// How to read a value that is not null. The form of a value does not tell its type: a float can look
/// like an integer.
#[derive(Clone, Copy)]
enum Type {
    Int,
    Link,
    Float,
    Exact,
    Bool,
    Text,
    Date,
    Timestamp,
    Appointment,
    File,
    Json,
    /// A type that this version does not know.
    Other,
}

impl Type {
    fn of(name: &str) -> Self {
        match name.split(' ').next().unwrap_or_default() {
            "int" => Type::Int,
            "link" => Type::Link,
            "float" => Type::Float,
            "decimal" | "money" => Type::Exact,
            "bool" => Type::Bool,
            "string" | "choice" => Type::Text,
            "date" => Type::Date,
            "timestamp" => Type::Timestamp,
            "appointment" => Type::Appointment,
            "file" => Type::File,
            "json" => Type::Json,
            _ => Type::Other,
        }
    }

    fn read(self, raw: Raw<'_>) -> Option<Value> {
        if raw.text == "null" {
            return Some(Value::Null);
        }
        Some(match self {
            Type::Int => Value::Int(read_int(raw)?),
            Type::Link => Value::Int(read_id(raw)?),
            // The parser of the standard library is exact to the last bit. It also accepts "inf", but JSON does not.
            Type::Float => {
                Value::Float(raw.text.parse().ok().filter(|number: &f64| number.is_finite())?)
            }
            Type::Exact => Value::Decimal(raw.read_text()?.parse::<Decimal>().ok()?),
            Type::Bool => Value::Bool(raw.text.parse().ok()?),
            Type::Text => Value::String(raw.read_text()?.into_owned()),
            Type::Date => Value::Date(raw.read_text()?.parse().ok()?),
            Type::Timestamp => Value::Timestamp(raw.read_text()?.parse().ok()?),
            Type::Appointment => Value::Appointment(raw.read_text()?.parse().ok()?),
            Type::File => Value::File(read_file(raw)?),
            // The server keeps the text of a user as it is, also with a name that is there twice.
            Type::Json => Value::Json(Json::from_answer(raw)),
            Type::Other => Value::Json(raw.has_good_names().then(|| Json::from_answer(raw))?),
        })
    }
}

/// Reads an integer, which is a text in an answer: many languages lose digits of a JSON number.
fn read_int(raw: Raw<'_>) -> Option<i64> {
    let text = raw.read_text()?;
    let digits = text.strip_prefix('-').unwrap_or(&text);
    if is_digits(digits) { text.parse().ok() } else { None }
}

/// Reads the id of a record. It is more than 0, and has no sign and no zero in front.
fn read_id(raw: Raw<'_>) -> Option<i64> {
    let text = raw.read_text()?;
    if is_digits(&text) && !text.starts_with('0') { text.parse().ok() } else { None }
}

fn read_file(raw: Raw<'_>) -> Option<FileInfo> {
    let file = json::read_object(raw, &[])?;
    let info = FileInfo {
        name: file.text("name")?,
        media_type: file.text("type")?,
        size: file.count("size")?,
    };
    (!info.name.is_empty()).then_some(info)
}

/// Reads the records of one answer with the types that the answer has.
struct RecordReader {
    types: HashMap<String, HashMap<String, Type>>,
    left: usize,
}

impl RecordReader {
    fn new(answer: &Object<'_>) -> Option<Self> {
        let mut reader = RecordReader { types: HashMap::new(), left: MAX_FIELDS };
        let Some(types) = answer.get("types") else { return Some(reader) };
        let is_valid = types.members(|collection, raw| {
            let mut fields = HashMap::new();
            let are_valid = raw.members(|field, raw| {
                let Some(name) = raw.read_text() else { return false };
                reader.take(raw) && fields.insert(field.into_owned(), Type::of(&name)).is_none()
            });
            are_valid
                && reader.take(raw)
                && reader.types.insert(collection.into_owned(), fields).is_none()
        });
        is_valid.then_some(reader)
    }

    /// Counts one value or one name of a type.
    fn take(&mut self, raw: Raw<'_>) -> bool {
        let Some(left) = self.left.checked_sub(1) else {
            raw.exceed("values", MAX_FIELDS);
            return false;
        };
        self.left = left;
        true
    }

    fn record(&mut self, collection: &str, raw: Raw<'_>) -> Option<Record> {
        // The names are data of the user, so another form of a name is another field.
        let mut record = BTreeMap::new();
        let is_valid = raw.members(|field, raw| {
            let known = self.types.get(collection).and_then(|fields| fields.get(&*field)).copied();
            let kind = match known {
                // No field of a user can have this name.
                None | Some(Type::Int) if field == "id" => Type::Link,
                Some(kind) => kind,
                None => Type::Other,
            };
            let Some(value) = kind.read(raw) else { return false };
            self.take(raw) && record.insert(field.into_owned(), value).is_none()
        });
        is_valid.then(|| record.into_iter().collect())
    }

    /// Returns the empty state when there was no record.
    fn state(&mut self, collection: &str, raw: Option<Raw<'_>>) -> Option<State> {
        match raw {
            None => Some(State::default()),
            Some(raw) if raw.text == "\"purged\"" => Some(State { record: None, is_purged: true }),
            Some(raw) => self
                .record(collection, raw)
                .map(|record| State { record: Some(record), is_purged: false }),
        }
    }

    fn change(&mut self, raw: Raw<'_>) -> Option<RecordChange> {
        let read = json::read_object(raw, STATES)?;
        let collection = read.text("collection").filter(|name| !name.is_empty())?;
        let id = match read.get("id") {
            Some(raw) => Some(read_id(raw)?),
            None => None,
        };
        let before = self.state(&collection, read.get("before"))?;
        let after = self.state(&collection, read.get("after"))?;
        Some(RecordChange { collection, id, before, after })
    }

    fn defaults(&mut self, raw: Raw<'_>) -> Option<Defaults> {
        let read = json::read_object(raw, &["record"])?;
        let collection = read.text("collection").filter(|name| !name.is_empty())?;
        let record = self.record(&collection, read.get("record")?)?;
        Some(Defaults { id: read_id(read.get("id")?)?, collection, record })
    }

    /// Reads a change of the history. `collection` is that of the request for one record.
    fn entry(&mut self, collection: &str, read: &Object<'_>) -> Option<HistoryEntry> {
        Some(HistoryEntry {
            change: read.count("change").filter(|change| *change > 0)?,
            at: read.get("at")?.read_text()?.parse().ok()?,
            by: read.optional("by", Object::text)?,
            reason: read.optional("reason", Object::text)?,
            undoes: read.optional("undoes", Object::count)?,
            records: read.count("records")?,
            is_schema: match read.get("schema") {
                Some(raw) => raw.text.parse().ok()?,
                None => false,
            },
            before: self.state(collection, read.get("before"))?,
            after: self.state(collection, read.get("after"))?,
        })
    }
}
