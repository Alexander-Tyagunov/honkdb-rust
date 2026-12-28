//! What the server answers, and the code that reads it with the types of the answer.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use crate::Timestamp;
use crate::content;
use crate::error::Error;
use crate::files::FileInfo;
use crate::json::{self, Body, Object, Raw};
use crate::memory::{self, SavedNote};
use crate::request::Sent;
use crate::value::{Decimal, Json, Record, Value, is_digits};

// These limits stop an answer whose many small values need far more memory than its bytes. The server gives
// at most 100,000 rows, 1000 entries of a history and 100 records of a dry run.
const MAX_ROWS: usize = 100_000;
const MAX_VALUES: usize = 4_000_000;
pub(crate) const MAX_COLUMNS: usize = 10_000;
pub(crate) const MAX_ENTRIES: usize = 10_000;
/// The most values of records in one answer.
const MAX_FIELDS: usize = 1_000_000;
/// The members of a change that have values of a record.
const STATES: &[&str] = &["after", "before"];
/// The members that [`read_write`] reads. Others come into [`WriteResult::other`].
const WRITE_MEMBERS: &[&str] = &[
    "added_fields",
    "change",
    "committed",
    "content",
    "defaults",
    "defaults_complete",
    "inserted_ids",
    "note",
    "renamed",
    "schema_kept",
    "notes",
    "second_links",
    "triggers",
    "types",
];
/// The members that [`read_dry_run`] reads. Others come into [`DryRunResult::other`].
const DRY_RUN_MEMBERS: &[&str] = &[
    "added_fields",
    "committed",
    "content",
    "dry_run",
    "more",
    "older_versions",
    "outside",
    "notes",
    "records",
    "renamed",
    "reuse_risk",
    "roles_changed",
    "schema_kept",
    "second_links",
    "triggers",
    "types",
];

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
    /// The fields that [`Change::add_fields`](crate::Change::add_fields) added. `None` means "not told", and not that
    /// nothing was added. This is so when `replayed` is true, and when the write has `add_fields` but the answer has no
    /// list of the fields.
    pub added_fields: Option<Vec<AddedField>>,
    /// The new links that break queries, see [`SecondLink`]. `None` means "not told", as for `added_fields`.
    pub second_links: Option<Vec<SecondLink>>,
    /// What [`Change::rename_field`](crate::Change::rename_field) and
    /// [`Change::rename_collection`](crate::Change::rename_collection) did, in their order. `None` means "not told", as
    /// for `added_fields`: the rename is saved too.
    pub renamed: Option<Vec<Renamed>>,
    /// Is true after an undo of a change that also changed the structure. The records have their earlier values, and the
    /// structure stays, for example a new field. `None` means "not told", which is so when `replayed` is true.
    pub schema_kept: Option<bool>,
    /// A text for the person who erases data with `purge` or `remove_history`: what to do with older copies and backups,
    /// which **still have the data**. Show it to this person. Do not compare it, because it can change.
    pub note: Option<String>,
    /// What the write did with its notes, one for each [`Change::remember`](crate::Change::remember) in their order.
    /// `None` means "not told". This is so when `replayed` is true, and when the write has notes but the answer does
    /// not tell them. Then: **The whole write is saved. Do not send it again. Read the notes with recall if you need
    /// their id.**
    pub notes: Option<Vec<SavedNote>>,
    /// The results of the operations on the content of a website, in their order, for example with the id of a new
    /// document. `None` means "not told", as for `notes`: the whole write is saved, so do not send it again.
    pub content: Option<Vec<Json>>,
    /// The triggers that ran, as JSON.
    pub triggers: Option<Json>,
    /// Is true when this is the answer to an earlier try of the same write, which the server kept. The changes
    /// are saved one time. Such an answer has no `defaults`, no `triggers`, no `added_fields`, no
    /// `second_links`, no `renamed`, no `schema_kept`, no `notes` and no `content`. See
    /// [`Options::write_keys`](crate::Options::write_keys).
    pub replayed: bool,
    /// The members of the answer that this version does not read, by name, with their exact JSON. A newer server
    /// can warn you there. They can have data.
    pub other: BTreeMap<String, Json>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the values. It shows the names in `other`, so that a warning of a newer server does not get lost.
impl fmt::Debug for WriteResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WriteResult({} new records", self.inserted_ids.len())?;
        end_with_names(f, &self.other)
    }
}

/// Ends a summary with the names of the members that this version does not read.
pub(crate) fn end_with_names(
    f: &mut fmt::Formatter<'_>,
    other: &BTreeMap<String, Json>,
) -> fmt::Result {
    if !other.is_empty() {
        f.write_str(", other: ")?;
        f.debug_list().entries(other.keys()).finish()?;
    }
    f.write_str(")")
}

/// A field that a write added to a collection, or that a dry run would add.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AddedField {
    /// The name of the collection.
    pub collection: String,
    /// The name of the field.
    pub field: String,
    /// The number of records that got the value from [`Change::fill`](crate::Change::fill). All others have null.
    pub filled: i64,
    /// The roles of the database that can read the field. Only a dry run tells it: `None` means "not told".
    pub visible_to_roles: Option<Roles>,
    /// The roles of the database that can write the field. Only a dry run tells it: `None` means "not told".
    pub writable_by_roles: Option<Roles>,
}

/// Hides the names.
impl fmt::Debug for AddedField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AddedField({} filled)", self.filled)
    }
}

/// The roles of the database that can do something. Only a token with the role `admin` gets their names.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Roles {
    /// These roles can do it. An empty list means that no role can.
    Names(Vec<String>),
    /// At least one role can do it. The server does not tell this token which one.
    Yes,
    /// No role can do it.
    No,
}

impl Roles {
    /// Tells if at least one role can do it.
    pub fn is_any(&self) -> bool {
        match self {
            Roles::Names(names) => !names.is_empty(),
            Roles::Yes => true,
            Roles::No => false,
        }
    }
}

/// Hides the names.
impl fmt::Debug for Roles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Roles::Names(names) => write!(f, "Names({})", names.len()),
            Roles::Yes => f.write_str("Yes"),
            Roles::No => f.write_str("No"),
        }
    }
}

/// A new link to a collection that had one link from this collection before. A query with `has(orders)` worked
/// until now. From now on it is an error, because it must name one of the links.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SecondLink {
    /// The collection with both links.
    pub collection: String,
    /// The new link.
    pub field: String,
    /// The collection that both links go to.
    pub target: String,
    /// The condition that finds the same as the short one did, such as `has(orders.product)`. The server calls it
    /// `use`.
    pub use_instead: String,
}

/// Hides the names.
impl fmt::Debug for SecondLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecondLink")
    }
}

/// A field or a collection with another name.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Renamed {
    /// The name of the collection. It is the old one when the collection itself has another name now.
    pub collection: String,
    /// The old name of the field. It is `None` when the collection itself has another name now.
    pub field: Option<String>,
    /// The new name.
    pub to: String,
    /// The number of saved rules and unique groups with a new text.
    pub rules_changed: i64,
    /// The number of link fields whose target has the new name.
    pub links_changed: i64,
    /// The names of these rules and groups. Only a token with the role `admin` gets them: `None` means "not told".
    pub rules: Option<Vec<String>>,
    /// The names of the roles of the database whose rule keeps the old name, because it did not work before. Only a token
    /// with the role `admin` gets them. The server leaves them out when there are none, so `None` does not tell which
    /// one it is.
    pub roles_not_changed: Option<Vec<String>>,
}

/// Hides the names.
impl fmt::Debug for Renamed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Renamed({} rules, {} links)", self.rules_changed, self.links_changed)
    }
}

/// What a server says about itself.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerInfo {
    /// The version of the server, for people. Do not decide by it what the server can do.
    pub version: String,
    /// The operations that change the fields or the name of a collection, such as `add_fields` and `rename_field`. It is
    /// empty for a server without them. It can have names that this version does not know.
    pub schema_changes: Vec<String>,
    /// How long the server keeps the key of a write. It is `None` when it has no keys. See
    /// [`Options::write_keys`](crate::Options::write_keys).
    pub key_life: Option<Duration>,
    /// Tells if the server has agent memory, see [`Client::remember`](crate::Client::remember). It does not tell if
    /// this token can use it.
    pub memory: bool,
    /// The most bytes of one request, and of one change in [`Client::load`](crate::Client::load).
    pub request_bytes: Option<usize>,
    /// The most bytes of one load. A program that divides its data must use this number, and not a fixed one: it
    /// depends on the memory of the server.
    pub load_bytes: Option<usize>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the texts of the server.
impl fmt::Debug for ServerInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerInfo({} schema changes)", self.schema_changes.len())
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
    /// The fields that [`Change::add_fields`](crate::Change::add_fields) would add, and which roles of the
    /// database could use them. `None` means "not told": the request has `add_fields`, but the answer has no list of
    /// the fields.
    pub added_fields: Option<Vec<AddedField>>,
    /// The new links that would break queries, see [`SecondLink`]. `None` means "not told", as for `added_fields`.
    pub second_links: Option<Vec<SecondLink>>,
    /// What the renames would do, as [`WriteResult::renamed`].
    pub renamed: Option<Vec<Renamed>>,
    /// A text for a person about a rename: what keeps the old name, because it is outside the database. Do not compare
    /// it, and nor the next two.
    pub outside: Option<String>,
    /// A text for a person: after this write, older versions of HonkDB cannot open the file.
    pub older_versions: Option<String>,
    /// A text for the owner about the risk of [`Change::reuse_names`](crate::Change::reuse_names).
    pub reuse_risk: Option<String>,
    /// The names of the roles of the database that can show something else after this write. Only a token with the role
    /// `admin` gets them. `None` means "not told", and not that there are none.
    pub roles_changed: Option<Vec<String>>,
    /// Is true for an undo that would leave the structure as it is, as [`WriteResult::schema_kept`].
    pub schema_kept: bool,
    /// What the write would do with its notes, as [`WriteResult::notes`].
    pub notes: Option<Vec<SavedNote>>,
    /// The results that the operations on the content of a website would have, as [`WriteResult::content`]. That of
    /// `publish` has the hash of what a person must see first.
    pub content: Option<Vec<Json>>,
    /// The triggers that ran, as JSON.
    pub triggers: Option<Json>,
    /// The members of the answer that this version does not read, as [`WriteResult::other`].
    pub other: BTreeMap<String, Json>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the values, as [`WriteResult`] does.
impl fmt::Debug for DryRunResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DryRunResult({} records, {} more", self.records.len(), self.more)?;
        end_with_names(f, &self.other)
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
    /// The renames of the change, as texts for a person. Only a token with the role `admin` gets them. `None` means "not
    /// told".
    pub renamed: Option<Vec<String>>,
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

/// Tells if `edit` can send a value of this type back as an expected one. It has a file with its name and its size,
/// but the server compares only the hash.
pub(crate) fn can_be_expected(name: &str) -> bool {
    !matches!(Type::of(name), Type::File | Type::Json | Type::Other)
}

pub(crate) fn read_row(raw: Raw<'_>, types: &[Type]) -> Option<Vec<Value>> {
    let mut row = Vec::with_capacity(types.len());
    let is_valid = raw.items(|raw| {
        types.get(row.len()).and_then(|kind| kind.read(raw)).map(|value| row.push(value)).is_some()
    });
    (is_valid && row.len() == types.len()).then_some(row)
}

/// The new fields and the second links. Each one is `None` when the answer does not tell it.
type NewParts = (Option<Vec<AddedField>>, Option<Vec<SecondLink>>);

/// Decides what a missing list means. The server leaves out an empty one, but the stored answer to an earlier request
/// has none of them. After `add_fields`, an answer without the new fields says nothing about the links either.
fn read_new_parts(
    records: &mut RecordReader,
    answer: &Object<'_>,
    is_replayed: bool,
    adds_fields: bool,
) -> Option<NewParts> {
    let fields = records.told(answer.get("added_fields"), RecordReader::added_field)?;
    let links = records.told(answer.get("second_links"), RecordReader::second_link)?;
    if adds_fields && fields.is_none() {
        return Some((None, None));
    }
    let is_empty = !is_replayed;
    Some((fields.or_else(|| is_empty.then(Vec::new)), links.or_else(|| is_empty.then(Vec::new))))
}

/// Reads the answer to a write with these changes.
pub(crate) fn read_write(
    body: &Body,
    request_id: Option<String>,
    sent: Sent,
) -> Option<WriteResult> {
    let answer = json::read_answer(body, &["defaults"])?;
    if !answer.flag("committed")? {
        return None;
    }
    let mut records = RecordReader::new(&answer)?;
    let defaults = match answer.get("defaults") {
        Some(raw) => json::list(Some(raw), sent.changes, |raw| records.defaults(raw))?,
        None => Vec::new(),
    };
    let is_complete = match answer.get("defaults_complete") {
        Some(raw) => raw.text.parse().ok()?,
        None => true,
    };
    let (added_fields, second_links) =
        read_new_parts(&mut records, &answer, body.is_replayed, sent.adds_fields)?;
    let renamed = records.renames(&answer, body.is_replayed, sent)?;
    let schema_kept = answer.optional("schema_kept", Object::flag)?;
    // Only the stored answer to an earlier request can have "0", which means "no id".
    let new_id = |raw: Raw<'_>| {
        let is_none = body.is_replayed && raw.read_text()? == "0";
        if is_none { Some(None) } else { read_id(raw).map(Some) }
    };
    Some(WriteResult {
        inserted_ids: json::list(answer.get("inserted_ids"), sent.changes, new_id)?,
        change: answer.optional("change", Object::count)?,
        defaults,
        are_defaults_cut: !is_complete,
        added_fields,
        second_links,
        renamed,
        schema_kept: schema_kept.or((!body.is_replayed).then_some(false)),
        note: answer.optional("note", Object::text)?,
        notes: memory::read_saved(&answer, sent, body.is_replayed, false)?,
        content: content::read_results(&answer, sent)?,
        triggers: answer.get("triggers").map(Json::from_answer),
        replayed: body.is_replayed,
        other: read_other(body, WRITE_MEMBERS)?,
        request_id,
    })
}

/// Returns the members of an answer that are not in `known`. The caller has read the answer already, so the names
/// are checked.
pub(crate) fn read_other(body: &Body, known: &[&str]) -> Option<BTreeMap<String, Json>> {
    let text = std::str::from_utf8(&body.bytes).ok()?;
    let mut other = BTreeMap::new();
    let is_read = Raw::new(text, &body.clock).members(|name, raw| {
        if known.contains(&&*name) {
            return true;
        }
        if other.len() == MAX_ENTRIES {
            raw.exceed("members", MAX_ENTRIES);
            return false;
        }
        other.insert(name.into_owned(), Json::from_answer(raw)).is_none()
    });
    is_read.then_some(other)
}

/// Reads what the server says about itself. A server without a member of it is an older one.
pub(crate) fn read_info(body: &Body, request_id: Option<String>) -> Option<ServerInfo> {
    let answer = json::read_answer(body, &[])?;
    let text = |raw: Raw<'_>| raw.read_text().map(Cow::into_owned);
    let schema_changes = match answer.get("schema_changes") {
        Some(raw) => json::limited_list(Some(raw), MAX_ENTRIES, "entries", text)?,
        None => Vec::new(),
    };
    let (version, key_life) = (answer.text("version")?, key_life(answer.get("idempotency"))?);
    let memory = answer.optional("memory", Object::flag)?.unwrap_or(false);
    let (mut request_bytes, mut load_bytes) = (None, None);
    if let Some(raw) = answer.get("limits") {
        let limits = json::read_object(raw, &[])?;
        let size = |limits: &Object<'_>, name: &str| limits.count(name)?.try_into().ok();
        request_bytes = limits.optional("request_bytes", size)?;
        load_bytes = limits.optional("load_bytes", size)?;
    }
    Some(ServerInfo {
        version,
        schema_changes,
        key_life,
        memory,
        request_bytes,
        load_bytes,
        request_id,
    })
}

/// Reads how long the server keeps the key of a write, and nothing else. The inner value is `None` when it has no keys.
pub(crate) fn read_key_life(body: &Body) -> Option<Option<Duration>> {
    key_life(json::read_member(body, "idempotency")?)
}

fn key_life(idempotency: Option<Raw<'_>>) -> Option<Option<Duration>> {
    let seconds = match idempotency {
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

pub(crate) fn read_dry_run(
    body: &Body,
    request_id: Option<String>,
    sent: Sent,
) -> Option<DryRunResult> {
    let answer = json::read_answer(body, &["records"])?;
    let mut records = RecordReader::new(&answer)?;
    let (added_fields, second_links) =
        read_new_parts(&mut records, &answer, body.is_replayed, sent.adds_fields)?;
    let renamed = records.renames(&answer, body.is_replayed, sent)?;
    let roles_changed = records.told(answer.get("roles_changed"), RecordReader::name)?;
    let text = |name| answer.optional(name, Object::text);
    Some(DryRunResult {
        records: json::limited_list(answer.get("records"), MAX_ENTRIES, "entries", |raw| {
            records.change(raw)
        })?,
        more: answer.count("more")?,
        added_fields,
        second_links,
        renamed,
        outside: text("outside")?,
        older_versions: text("older_versions")?,
        reuse_risk: text("reuse_risk")?,
        roles_changed,
        schema_kept: answer.optional("schema_kept", Object::flag)?.unwrap_or(false),
        notes: memory::read_saved(&answer, sent, body.is_replayed, true)?,
        content: content::read_results(&answer, sent)?,
        triggers: answer.get("triggers").map(Json::from_answer),
        other: read_other(body, DRY_RUN_MEMBERS)?,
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
pub(crate) enum Type {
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
    pub fn of(name: &str) -> Self {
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
pub(crate) fn read_id(raw: Raw<'_>) -> Option<i64> {
    let text = raw.read_text()?;
    if is_digits(&text) && !text.starts_with('0') { text.parse().ok() } else { None }
}

fn read_file(raw: Raw<'_>) -> Option<FileInfo> {
    let file = json::read_object(raw, &[])?;
    let info = FileInfo {
        name: file.text("name")?,
        media_type: file.text("type")?,
        size: file.count("size")?,
        // An older server does not have it. Another text than a hash is an error, and not "no hash".
        sha256: file.optional("sha256", |file, name| file.text(name)?.parse().ok())?,
    };
    (!info.name.is_empty()).then_some(info)
}

/// Returns the text of a member, which must be there and not empty.
fn name_in(read: &Object<'_>, member: &str) -> Option<String> {
    read.text(member).filter(|name| !name.is_empty())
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

    /// Reads a list that the server can leave out. The inner value is `None` when it did.
    fn told<T>(
        &mut self,
        raw: Option<Raw<'_>>,
        read: fn(&mut Self, Raw<'_>) -> Option<T>,
    ) -> Option<Option<Vec<T>>> {
        let Some(raw) = raw else { return Some(None) };
        let one = |raw: Raw<'_>| if self.take(raw) { read(self, raw) } else { None };
        json::list(Some(raw), usize::MAX, one).map(Some)
    }

    /// Reads what the renames did. Without a list, only an answer to other changes tells that there are none.
    fn renames(
        &mut self,
        answer: &Object<'_>,
        is_replayed: bool,
        sent: Sent,
    ) -> Option<Option<Vec<Renamed>>> {
        let renamed = self.told(answer.get("renamed"), Self::renamed)?;
        let is_none = !is_replayed && !sent.renames;
        Some(renamed.or_else(|| is_none.then(Vec::new)))
    }

    fn renamed(&mut self, raw: Raw<'_>) -> Option<Renamed> {
        let read = json::read_object(raw, &[])?;
        // Null means that the collection itself has another name. A missing member does not tell what has it.
        if !read.has("field") {
            return None;
        }
        Some(Renamed {
            collection: name_in(&read, "collection")?,
            field: read.optional("field", name_in)?,
            to: name_in(&read, "to")?,
            rules_changed: read.count("rules_changed")?,
            links_changed: read.count("links_changed")?,
            rules: self.told(read.get("rules"), Self::name)?,
            roles_not_changed: self.told(read.get("roles_not_changed"), Self::name)?,
        })
    }

    /// Reads one text of a list.
    fn name(&mut self, raw: Raw<'_>) -> Option<String> {
        raw.read_text().map(Cow::into_owned)
    }

    fn added_field(&mut self, raw: Raw<'_>) -> Option<AddedField> {
        let read = json::read_object(raw, &[])?;
        let mut roles = |name| match read.get(name) {
            Some(raw) => self.roles(raw).map(Some),
            None => Some(None),
        };
        Some(AddedField {
            collection: name_in(&read, "collection")?,
            field: name_in(&read, "field")?,
            filled: read.count("filled")?,
            visible_to_roles: roles("visible_to_roles")?,
            writable_by_roles: roles("writable_by_roles")?,
        })
    }

    fn roles(&mut self, raw: Raw<'_>) -> Option<Roles> {
        match raw.text {
            "true" => return Some(Roles::Yes),
            "false" => return Some(Roles::No),
            _ => {}
        }
        self.told(Some(raw), Self::name)?.map(Roles::Names)
    }

    fn second_link(&mut self, raw: Raw<'_>) -> Option<SecondLink> {
        let read = json::read_object(raw, &[])?;
        Some(SecondLink {
            collection: name_in(&read, "collection")?,
            field: name_in(&read, "field")?,
            target: name_in(&read, "target")?,
            use_instead: name_in(&read, "use")?,
        })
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
        let collection = name_in(&read, "collection")?;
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
        let collection = name_in(&read, "collection")?;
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
            renamed: self.told(read.get("renamed"), Self::name)?,
            before: self.state(collection, read.get("before"))?,
            after: self.state(collection, read.get("after"))?,
        })
    }
}
