//! A load: many changes in one request, with one change in each line.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use crate::answer::{self, MAX_ENTRIES};
use crate::error::Error;
use crate::json::{self, Body, Object, ObjectWriter};
use crate::request::{self, Change};
use crate::value::Json;

/// No server takes more.
const MAX_LOAD: usize = 256 << 20;
/// The members that [`read_load`] and [`read_dry_run`] read.
const MEMBERS: &[&str] = &[
    "change",
    "committed",
    "deleted",
    "dry_run",
    "inserted",
    "refs",
    "refs_complete",
    "roles_changed",
    "updated",
];

/// The optional parts of [`Client::load`](crate::Client::load).
#[derive(Clone, Default)]
#[must_use]
pub struct LoadOptions {
    reason: Option<String>,
    create: Option<Change>,
}

impl LoadOptions {
    /// Makes options without a reason and without a new collection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells others in the history why the change was made.
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// Makes a new collection first, in the same transaction. The change must be the operation `create_collection`, and
    /// the load fails when the collection is there already.
    ///
    /// ```
    /// use lobsterdb::{Change, LoadOptions, Record, Value};
    ///
    /// let name = Record::from([("name", "name".into()), ("type", "string".into())]);
    /// let people = Change::operation(
    ///     "create_collection",
    ///     [("collection", "people".into()), ("fields", Value::from(vec![name]))],
    /// );
    /// let options = LoadOptions::new().create(people);
    /// ```
    pub fn create(mut self, collection: Change) -> Self {
        self.create = Some(collection);
        self
    }
}

/// Hides the reason and the names.
impl fmt::Debug for LoadOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LoadOptions")
    }
}

/// The answer to a load that is on the disk.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadResult {
    /// The number in the history, as [`WriteResult::change`](crate::WriteResult::change).
    pub change: Option<i64>,
    /// The number of new records.
    pub inserted: usize,
    /// The number of updates.
    pub updated: usize,
    /// The number of deletes.
    pub deleted: usize,
    /// The id for each label of [`Change::label`]. A label that is missing here belongs to a record that is saved, but
    /// that the token cannot read.
    ///
    /// `None` means "not told". This is so when `replayed` is true and the load has labels. Then: **The whole load is
    /// saved. Do not send it again.** You can find the ids only through a field that has a different value for each
    /// record.
    pub refs: Option<BTreeMap<String, i64>>,
    /// Is true when this is the answer to an earlier try of the same load, as
    /// [`WriteResult::replayed`](crate::WriteResult::replayed).
    pub replayed: bool,
    /// The members of the answer that this version does not read, as
    /// [`WriteResult::other`](crate::WriteResult::other).
    pub other: BTreeMap<String, Json>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the labels.
impl fmt::Debug for LoadResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_counts(f, "LoadResult", [self.inserted, self.updated, self.deleted])?;
        answer::end_with_names(f, &self.other)
    }
}

/// What a load would do.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadDryRun {
    /// The number of new records.
    pub inserted: usize,
    /// The number of updates.
    pub updated: usize,
    /// The number of deletes.
    pub deleted: usize,
    /// The names of the roles of the database that can show something else after a load with a new collection. Only a
    /// token with the role `admin` gets them. `None` means "not told", and not that there are none.
    pub roles_changed: Option<Vec<String>>,
    /// The members of the answer that this version does not read, as
    /// [`WriteResult::other`](crate::WriteResult::other).
    pub other: BTreeMap<String, Json>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the names of the roles.
impl fmt::Debug for LoadDryRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_counts(f, "LoadDryRun", [self.inserted, self.updated, self.deleted])?;
        answer::end_with_names(f, &self.other)
    }
}

/// Writes the start of a summary.
fn write_counts(f: &mut fmt::Formatter<'_>, name: &str, counts: [usize; 3]) -> fmt::Result {
    let [inserted, updated, deleted] = counts;
    write!(f, "{name}({inserted} inserted, {updated} updated, {deleted} deleted")
}

/// What the reader of an answer must know about the load.
pub(crate) struct LoadSent {
    /// The numbers of inserts, updates and deletes.
    counts: [usize; 3],
    labels: HashSet<String>,
}

impl LoadSent {
    pub fn new(changes: &[Change]) -> Self {
        let count = |op: &str| changes.iter().filter(|change| change.op() == op).count();
        LoadSent {
            counts: ["insert", "update", "delete"].map(count),
            labels: changes.iter().filter_map(Change::sent_label).collect(),
        }
    }
}

pub(crate) fn load_body(
    changes: &[Change],
    options: &LoadOptions,
    is_dry_run: bool,
) -> Result<String, Error> {
    let mut head = String::new();
    let mut start = ObjectWriter::start(&mut head);
    if is_dry_run {
        start.name("dry_run").push_str("true");
    }
    if let Some(reason) = &options.reason {
        json::write_text(start.name("reason"), reason);
    }
    if let Some(create) = &options.create {
        if create.op() != "create_collection" {
            return Err(Error::refuse(
                "a load can only create a collection first, with create_collection",
            ));
        }
        create.write_without_op(start.name("create"))?;
    }
    start.end();
    let mut body = String::new();
    add_line(&mut body, head)?;
    for (index, change) in changes.iter().enumerate() {
        let mut line = String::new();
        change
            .write(&mut line)
            .and_then(|()| add_line(&mut body, line))
            .map_err(|error| Error::refuse(format!("change {}: {}", index + 1, error.reason())))?;
    }
    Ok(body)
}

/// Adds one JSON value as one line.
fn add_line(body: &mut String, line: String) -> Result<(), Error> {
    let mut line = request::check_size(line)?;
    // JSON has a line break only between its parts, and only a `Json` value of the program can bring one here. It must
    // not start a new line, which would be another change.
    if line.contains(['\n', '\r']) {
        line = line.replace(['\n', '\r'], " ");
    }
    if body.len() + line.len() >= MAX_LOAD {
        return Err(Error::refuse("a load can have at most 256 MiB"));
    }
    body.push_str(&line);
    body.push('\n');
    Ok(())
}

/// Reads the numbers of the changes. They must be those that were sent.
fn read_counts(answer: &Object<'_>, sent: &LoadSent) -> Option<[usize; 3]> {
    let count = |name| answer.count(name)?.try_into().ok();
    let counts = [count("inserted")?, count("updated")?, count("deleted")?];
    (counts == sent.counts).then_some(counts)
}

pub(crate) fn read_load(
    body: &Body,
    request_id: Option<String>,
    sent: &LoadSent,
) -> Option<LoadResult> {
    let answer = json::read_answer(body, &[])?;
    if !answer.flag("committed")? || answer.get("dry_run").is_some() {
        return None;
    }
    let [inserted, updated, deleted] = read_counts(&answer, sent)?;
    let is_told = answer.optional("refs_complete", Object::flag)?.unwrap_or(true);
    let mut refs = BTreeMap::new();
    let refs = match answer.get("refs") {
        Some(raw) => {
            let is_valid = raw.members(|label, raw| {
                let id = answer::read_id(raw).filter(|_| sent.labels.contains(&*label));
                id.is_some_and(|id| refs.insert(label.into_owned(), id).is_none())
            });
            if !is_valid {
                return None;
            }
            Some(refs)
        }
        None => sent.labels.is_empty().then_some(refs),
    };
    Some(LoadResult {
        change: answer.optional("change", Object::count)?,
        inserted,
        updated,
        deleted,
        refs: refs.filter(|_| is_told),
        replayed: body.is_replayed,
        other: answer::read_other(body, MEMBERS)?,
        request_id,
    })
}

pub(crate) fn read_dry_run(
    body: &Body,
    request_id: Option<String>,
    sent: &LoadSent,
) -> Option<LoadDryRun> {
    let answer = json::read_answer(body, &[])?;
    let [inserted, updated, deleted] = read_counts(&answer, sent)?;
    let roles = |answer: &Object<'_>, name: &str| {
        json::limited_list(answer.get(name), MAX_ENTRIES, "entries", |raw| {
            raw.read_text().map(Into::into)
        })
    };
    Some(LoadDryRun {
        inserted,
        updated,
        deleted,
        roles_changed: answer.optional("roles_changed", roles)?,
        other: answer::read_other(body, MEMBERS)?,
        request_id,
    })
}
