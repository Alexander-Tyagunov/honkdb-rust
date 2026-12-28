//! What a program sends: queries, changes and their options.

use std::collections::BTreeMap;
use std::fmt;

use crate::content;
use crate::error::Error;
use crate::json::{self, ObjectWriter, Raw};
use crate::memory::NewNote;
use crate::scan::Clock;
use crate::value::{MAX_REQUEST_DEPTH, Record, Value, is_digits, is_plain};
use crate::{Decimal, HistoryRequest};

const MAX_REQUEST: usize = 4 << 20;
const MAX_PARAMS: usize = 1000;
const MAX_LIST_ITEMS: usize = 10_000;

/// A query with its limits.
///
/// ```
/// use honkdb::{Decimal, Query};
///
/// # fn main() -> Result<(), honkdb::Error> {
/// let least: Decimal = "9.90".parse()?;
/// let query = Query::new("products | where price > $least").param("least", least);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Default)]
#[must_use]
pub struct Query {
    text: String,
    params: BTreeMap<String, Param>,
    max_rows: Option<u32>,
    zone: Option<String>,
}

impl Query {
    /// Makes a query from a text in HonkQuery. Never put a value from a user into the text.
    pub fn new(text: impl Into<String>) -> Self {
        Query { text: text.into(), ..Self::default() }
    }

    /// Sets the value for a name in the text: `"status"` is the name for `$status`. The server puts the
    /// value in its place after it has read the text, so a value cannot change the query.
    pub fn param(mut self, name: impl Into<String>, value: impl Into<Param>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    /// Limits the rows of the result. Without this call, the server uses its own limit.
    pub fn max_rows(mut self, rows: u32) -> Self {
        self.max_rows = Some(rows);
        self
    }

    /// Sets the time zone of this query, such as `Europe/Berlin`. Without this call, the server uses that of
    /// the database.
    pub fn zone(mut self, zone: impl Into<String>) -> Self {
        self.zone = Some(zone.into());
        self
    }

    /// Is [`Query::body`] for an export, which has no limit of rows.
    pub(crate) fn export_body(&self) -> Result<String, Error> {
        if self.max_rows.is_some() {
            return Err(Error::refuse(
                "an export has no max_rows, nothing was sent. Write take into the query",
            ));
        }
        self.body()
    }

    pub(crate) fn body(&self) -> Result<String, Error> {
        if self.params.len() > MAX_PARAMS {
            return Err(Error::refuse("a query can have at most 1000 parameters"));
        }
        let mut body = String::new();
        let mut request = ObjectWriter::start(&mut body);
        json::write_text(request.name("query"), &self.text);
        if !self.params.is_empty() {
            let mut params = ObjectWriter::start(request.name("params"));
            for (name, param) in &self.params {
                if !is_plain(name) || name.starts_with('$') {
                    let reason = "the name of a parameter is empty, too long or starts with $";
                    return Err(Error::refuse(reason));
                }
                param.write(params.name(name))?;
            }
            params.end();
        }
        if let Some(rows) = self.max_rows {
            request.name("max_rows").push_str(&rows.to_string());
        }
        if let Some(zone) = &self.zone {
            json::write_text(request.name("zone"), zone);
        }
        request.end();
        check_size(body)
    }
}

/// Hides the text and the values.
impl fmt::Debug for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Query({} bytes, {} params)", self.text.len(), self.params.len())
    }
}

/// The value of a parameter.
///
/// Most values become one with `into`. Use a function of this type for money, a link, a choice and a list,
/// because Rust cannot tell these types.
#[derive(Clone)]
pub struct Param(Kind);

#[derive(Clone)]
enum Kind {
    Value(Value),
    Typed(String, String),
    List(Vec<Param>),
    /// The query gives this error, so that a chain of calls needs no `?` for each value.
    Wrong(&'static str),
}

impl Param {
    /// An amount in a currency such as `EUR`, for a field of the type money.
    pub fn money(currency: &str, amount: Decimal) -> Self {
        if currency.len() != 3 || !currency.bytes().all(|c| c.is_ascii_uppercase()) {
            return Param(Kind::Wrong("a currency has three capital letters, such as EUR"));
        }
        Param(Kind::Typed(format!("money {currency}"), amount.to_string()))
    }

    /// A record of a collection, for a field that links to it.
    pub fn link(collection: &str, id: i64) -> Self {
        if !is_plain(collection) || id <= 0 {
            return Param(Kind::Wrong("a link needs a collection and an id"));
        }
        Param(Kind::Typed(format!("link {collection}"), id.to_string()))
    }

    /// One of the choices of a field. A text works too, when the field tells the type.
    pub fn choice(name: impl Into<String>) -> Self {
        Param(Kind::Typed("choice".to_owned(), name.into()))
    }

    /// A list for `in $name`.
    pub fn list<T: Into<Param>>(values: impl IntoIterator<Item = T>) -> Self {
        Param(Kind::List(values.into_iter().map(Into::into).collect()))
    }

    fn write(&self, out: &mut String) -> Result<(), Error> {
        match &self.0 {
            Kind::List(list) if list.len() > MAX_LIST_ITEMS => {
                Err(Error::refuse("a list can have at most 10,000 values"))
            }
            Kind::List(list) => json::write_list(out, list, |out, param| param.write_one(out)),
            _ => self.write_one(out),
        }
    }

    fn write_one(&self, out: &mut String) -> Result<(), Error> {
        let value = match &self.0 {
            Kind::Value(value) => value,
            Kind::Typed(kind, value) => {
                return write_typed(out, kind, |out| {
                    json::write_text(out, value);
                    Ok(())
                });
            }
            Kind::Wrong(reason) => return Err(Error::refuse(*reason)),
            Kind::List(_) => return Err(Error::refuse("a list cannot be in a list")),
        };
        let kind = match value {
            Value::Null | Value::Bool(_) | Value::Int(_) | Value::String(_) => {
                return value.write(out, 0);
            }
            Value::Float(_) => "float",
            Value::Decimal(_) => "decimal",
            Value::Date(_) => "date",
            Value::Timestamp(_) => "timestamp",
            Value::Appointment(_) => "appointment",
            _ => {
                return Err(Error::refuse(
                    "a parameter cannot be a file, JSON, a list or a record",
                ));
            }
        };
        write_typed(out, kind, |out| value.write(out, 0))
    }
}

fn write_typed(
    out: &mut String,
    kind: &str,
    write: impl FnOnce(&mut String) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut object = ObjectWriter::start(out);
    json::write_text(object.name("type"), kind);
    write(object.name("value"))?;
    object.end();
    Ok(())
}

impl From<Value> for Param {
    fn from(value: Value) -> Self {
        Param(Kind::Value(value))
    }
}

impl<T: Into<Param>> From<Option<T>> for Param {
    fn from(value: Option<T>) -> Self {
        value.map_or(Param(Kind::Value(Value::Null)), Into::into)
    }
}

impl<T: Into<Param>> From<Vec<T>> for Param {
    fn from(list: Vec<T>) -> Self {
        Param::list(list)
    }
}

/// Hides the value.
impl fmt::Debug for Param {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Param")
    }
}

const ADD_FIELDS: &str = "add_fields";
const RENAME_FIELD: &str = "rename_field";
const RENAME_COLLECTION: &str = "rename_collection";
const REUSE_NAMES: &str = "reuse_names";
/// Operations of the client itself. It checks `reuse_names` in them, also when [`Change::operation`] made them.
const OWN_NAMES: &[&str] = &[ADD_FIELDS, RENAME_FIELD, RENAME_COLLECTION];
/// Other operations that can have `reuse_names`.
const OTHER_NAMES: &[&str] = &["create_collection", "set_computed"];
const NO_NAMES: &str = "`reuse_names` must be a list with at least one name, nothing was sent";
/// The error for [`is_empty_vector`].
pub(crate) const EMPTY_VECTOR: &str =
    "a vector needs the name of its model and at least one number, nothing was sent";
/// The member with the label of a new record.
pub(crate) const LABEL: &str = "ref";
const REMEMBER: &str = "remember";
const FORGET: &str = "forget";
/// The operations whose `expected` is a version or a hash, and not the values of a record. Null has a meaning there.
const EXPECTS_NO_RECORD: &[&str] =
    &["publish", "go_back", "set_type", "set_settings", "delete_type", "delete_settings"];
/// The error for [`is_id`] with the record of a note.
pub(crate) const WRONG_RECORD: &str =
    "the record of a note must be an id, more than 0 and without a zero in front";

/// What the reader of an answer must know about the changes of its request.
#[derive(Clone, Copy)]
pub(crate) struct Sent {
    pub changes: usize,
    pub adds_fields: bool,
    pub renames: bool,
    /// The number of the notes to remember.
    pub notes: usize,
    /// An answer that does not tell the notes is a wrong one.
    pub needs_notes: bool,
    /// The number of the operations that have a result in `content`.
    pub content: usize,
}

impl Sent {
    pub fn new(changes: &[Change]) -> Self {
        let has = |ops: &[&str]| changes.iter().any(|change| ops.contains(&change.op.as_str()));
        Sent {
            changes: changes.len(),
            adds_fields: has(&[ADD_FIELDS]),
            notes: changes.iter().filter(|change| change.op == REMEMBER).count(),
            needs_notes: false,
            content: changes
                .iter()
                .filter(|change| content::OPERATIONS.contains(&change.op.as_str()))
                .count(),
            renames: has(&[RENAME_FIELD, RENAME_COLLECTION]),
        }
    }
}

/// One operation of a write.
#[derive(Clone)]
#[must_use]
pub struct Change {
    op: String,
    args: Record,
    /// A write gives this error, so that a chain of calls needs no `?`.
    wrong: Option<&'static str>,
}

impl Change {
    /// Adds a record.
    pub fn insert(collection: &str, record: Record) -> Self {
        Self::operation("insert", [("collection", collection.into()), ("record", record.into())])
    }

    /// Gives the new record of [`Change::insert`] a label, so that later changes of the same load can link to it with
    /// [`Value::label`]. Only [`Client::load`](crate::Client::load) can have labels: the server refuses them in a write.
    ///
    /// A label has 1 to 64 letters, digits, `_` and `-`, and each one is there only once. The server checks it.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.args.insert(LABEL, label.into());
        self
    }

    /// Changes the given fields of a record. It replaces their values, whatever they are now, unless you add
    /// [`Change::expected`]. [`Client::edit`](crate::Client::edit) does both steps for you.
    pub fn update(collection: &str, id: i64, record: Record) -> Self {
        let args =
            [("collection", collection.into()), ("id", id.into()), ("record", record.into())];
        Self::operation("update", args)
    }

    /// Removes a record.
    pub fn delete(collection: &str, id: i64) -> Self {
        Self::operation("delete", [("collection", collection.into()), ("id", id.into())])
    }

    /// Saves an update or a delete only when the record still has these values. Otherwise the write saves
    /// nothing, and the error is [`Kind::RecordChanged`](crate::Kind::RecordChanged).
    ///
    /// Give values that you read before, of at least one field. With an empty record, the write is an error and
    /// nothing is sent. [`Value::Null`] for a field means that the field was empty.
    ///
    /// The server compares only these fields, and it refuses a computed field and one with the type `json`. For a
    /// file, give its [`FileHash`](crate::FileHash), or `Null` for no file. An older server refuses a file
    /// here. Do not send the same change again after `RecordChanged`: read the record again first.
    ///
    /// The hash in an answer is `None` when the server did not tell it. As a value, `None` becomes null, which means
    /// "no file". So check for `None` first.
    ///
    /// ```
    /// use honkdb::{Change, Record};
    ///
    /// let pay = Change::update("bills", 7, Record::from([("status", "paid".into())]))
    ///     .expected(Record::from([("status", "sent".into())]));
    /// ```
    pub fn expected(mut self, values: Record) -> Self {
        if !matches!(self.op.as_str(), "update" | "delete") {
            self.wrong = Some("only an update or a delete can have expected values");
        }
        self.args.insert("expected", values);
        self
    }

    /// Adds fields to a collection that exists. Each field has the form of `create_collection`: a `name`, a `type`,
    /// and rules such as `default`.
    ///
    /// The records that exist get null in the new fields, also when a field has a `default`. [`Change::fill`] gives
    /// them values. A role of the database that can use the collection can use its new fields at once. So the server
    /// refuses the write when there is such a role, with [`Kind::RolesCanUse`](crate::Kind::RolesCanUse), until a
    /// person said yes: see [`Change::roles_can_use`].
    ///
    /// The engine calls this operation a draft. A server that has it says `add_fields` in
    /// [`ServerInfo::schema_changes`](crate::ServerInfo::schema_changes).
    ///
    /// ```no_run
    /// # use honkdb::{Change, Client, Record, WriteOptions};
    /// # fn add(db: &Client) -> Result<(), honkdb::Error> {
    /// let country = Record::from([("name", "country".into()), ("type", "string".into())]);
    /// let add = Change::add_fields("bills", vec![country])
    ///     .fill(Record::from([("country", "DE".into())]));
    /// let plan = db.dry_run(&[add], &WriteOptions::new())?;
    /// match &plan.added_fields {
    ///     Some(fields) => println!("{} new fields", fields.len()),
    ///     None => println!("the server did not tell the new fields"),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn add_fields(collection: &str, fields: Vec<Record>) -> Self {
        Self::operation(ADD_FIELDS, [("collection", collection.into()), ("fields", fields.into())])
    }

    /// Gives the records that exist a value for the new fields of [`Change::add_fields`]. The client refuses an empty
    /// record, and the server refuses [`Value::Null`] and fields with the type `json` or `file`.
    pub fn fill(mut self, values: Record) -> Self {
        if self.op != ADD_FIELDS {
            self.wrong = Some("only add_fields can have a fill");
        }
        self.args.insert("fill", values);
        self
    }

    /// Tells the server that a person agreed that roles of the database can use the new fields of
    /// [`Change::add_fields`].
    ///
    /// Do a dry run first, and show a person `visible_to_roles` and `writable_by_roles` of each field. The client
    /// never sets this option itself.
    pub fn roles_can_use(mut self, has_agreed: bool) -> Self {
        if self.op != ADD_FIELDS {
            self.wrong = Some("only add_fields can have roles_can_use");
        }
        self.args.insert("roles_can_use", has_agreed);
        self
    }

    /// Gives a stored or a computed field another name. No record changes, and the server writes the new name into the
    /// links, unique groups and saved rules of the database.
    ///
    /// **Everything outside the database keeps the old name**: programs, queries, imports and charts. They fail with the
    /// code `unknown_name` afterwards. After the first rename, older versions of HonkDB cannot open the file. So do a
    /// dry run first, and show a person [`DryRunResult::outside`](crate::DryRunResult::outside) and
    /// [`DryRunResult::older_versions`](crate::DryRunResult::older_versions).
    ///
    /// No undo takes a rename back: send a second one with the old name. A name that another field had before is refused
    /// with the code `name_retired`. Then take another name.
    ///
    /// The engine calls this operation a draft. A server that has it says `rename_field` in
    /// [`ServerInfo::schema_changes`](crate::ServerInfo::schema_changes).
    ///
    /// ```no_run
    /// # use honkdb::{Change, Client, WriteOptions};
    /// # fn rename(db: &Client) -> Result<(), honkdb::Error> {
    /// let rename = [Change::rename_field("customers", "phone", "mobile")];
    /// let plan = db.dry_run(&rename, &WriteOptions::new())?;
    /// for text in plan.outside.iter().chain(&plan.older_versions) {
    ///     println!("{text}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn rename_field(collection: &str, field: &str, to: &str) -> Self {
        let args = [("collection", collection.into()), ("field", field.into()), ("to", to.into())];
        Self::operation(RENAME_FIELD, args)
    }

    /// Gives a collection another name. The rest is as for [`Change::rename_field`]. A later change of the same write
    /// must use the new name.
    pub fn rename_collection(collection: &str, to: &str) -> Self {
        let args = [("collection", collection.into()), ("to", to.into())];
        Self::operation(RENAME_COLLECTION, args)
    }

    /// Permits names that another field or collection had before a rename or a removal. Only a token with the role
    /// `admin` can send it, and the client refuses an empty list.
    ///
    /// **A program that still uses the old name then reads and writes other data, without an error.** So the owner of
    /// the database decides this, and not a program. The client never sets this option itself. Another name is better.
    ///
    /// The operations `add_fields`, `rename_field`, `rename_collection`, `create_collection` and `set_computed` can
    /// have it.
    pub fn reuse_names<T: Into<String>>(mut self, names: impl IntoIterator<Item = T>) -> Self {
        let names: Vec<Value> = names.into_iter().map(|name| Value::from(name.into())).collect();
        if ![OWN_NAMES, OTHER_NAMES].concat().contains(&self.op.as_str()) {
            self.wrong = Some("this operation cannot have reuse_names");
        } else if names.is_empty() {
            self.wrong = Some(NO_NAMES);
        }
        self.args.insert(REUSE_NAMES, Value::List(names));
        self
    }

    /// Saves a note in the agent memory, together with the other changes of the write. For one note alone, use
    /// [`Client::remember`](crate::Client::remember), which tells more.
    ///
    /// Here the rules of [`Client::write`](crate::Client::write) hold. So with
    /// [`Options::write_keys`](crate::Options::write_keys), the client can send the write again.
    pub fn remember(note: NewNote) -> Self {
        Self::operation(REMEMBER, note.args)
    }

    /// Deletes a note of the agent memory, but only when it still has this version. See
    /// [`Client::forget`](crate::Client::forget).
    pub fn forget(id: i64, version: i64) -> Self {
        Self::operation(FORGET, [("id", id.to_string().into()), ("version", version.into())])
    }

    /// Takes back an earlier change.
    pub fn undo(change: i64) -> Self {
        Self::operation("undo", [("change", change.into())])
    }

    /// Is any other operation of the server, such as `create_collection`, with its members.
    pub fn operation(op: impl Into<String>, args: impl Into<Record>) -> Self {
        Change { op: op.into(), args: args.into(), wrong: None }
    }

    /// Sets a member.
    pub(crate) fn set(&mut self, name: &str, value: impl Into<Value>) {
        self.args.insert(name, value);
    }

    /// Makes the write an error when there is a reason.
    pub(crate) fn or_wrong(mut self, reason: Option<&'static str>) -> Self {
        self.wrong = self.wrong.or(reason);
        self
    }

    /// Returns the name of the operation.
    pub(crate) fn op(&self) -> &str {
        &self.op
    }

    /// Returns the label of a new record, if it has one that is a text.
    pub(crate) fn sent_label(&self) -> Option<String> {
        let mut raw = String::new();
        self.args.get(LABEL)?.write(&mut raw, 0).ok()?;
        let clock = Clock::unlimited();
        Raw::new(&raw, &clock).read_text().map(Into::into)
    }

    pub(crate) fn write(&self, out: &mut String) -> Result<(), Error> {
        if self.op.is_empty() {
            return Err(Error::refuse("it has no operation"));
        }
        let mut object = ObjectWriter::start(out);
        json::write_text(object.name("op"), &self.op);
        self.write_members(object)
    }

    /// Writes the operation without its name.
    pub(crate) fn write_without_op(&self, out: &mut String) -> Result<(), Error> {
        self.write_members(ObjectWriter::start(out))
    }

    fn write_members(&self, mut object: ObjectWriter<'_>) -> Result<(), Error> {
        if let Some(reason) = self.wrong {
            return Err(Error::refuse(reason));
        }
        self.check_version()?;
        for (name, value) in &self.args {
            if name == "op" {
                return Err(Error::refuse("a member cannot have the name op"));
            }
            if name == LABEL && self.op == "insert" && is_blank(value) {
                return Err(Error::refuse("the label of a new record is empty, nothing was sent"));
            }
            let expects_record = !EXPECTS_NO_RECORD.contains(&self.op.as_str());
            if name == "expected" && expects_record && !has_fields(value) {
                return Err(Error::refuse(
                    "`expected` must be an object with at least one field, nothing was sent",
                ));
            }
            if name == "fill" && self.op == ADD_FIELDS && !has_fields(value) {
                return Err(Error::refuse(
                    "`fill` must be an object with at least one field, nothing was sent",
                ));
            }
            if name == REUSE_NAMES && OWN_NAMES.contains(&self.op.as_str()) && !has_items(value) {
                return Err(Error::refuse(NO_NAMES));
            }
            let number = match (name.as_str(), value) {
                ("id" | "change", _) => Some(value),
                ("record" | "expected", Value::Record(fields)) => fields.get("id"),
                _ => None,
            };
            let has_wrong_link = match (name.as_str(), value) {
                ("links", Value::List(ids)) => {
                    self.op == REMEMBER && ids.iter().any(is_wrong_number)
                }
                _ => false,
            };
            if has_wrong_link {
                return Err(Error::refuse(
                    "the id of a linked note must be more than 0, without a sign or a zero in front",
                ));
            }
            if number.is_some_and(is_wrong_number) {
                return Err(Error::refuse(
                    "the number of a record or a change must be more than 0, without a sign or a zero in front",
                ));
            }
            value.write(object.name(name), 0)?;
        }
        object.end();
        Ok(())
    }

    /// Without a version, the server would delete each version of a note. So `forget` always needs one, also as an
    /// [`Change::operation`]. A `remember` can leave out `replaces`, but a wrong one is an error too.
    fn check_version(&self) -> Result<(), Error> {
        if self.op == FORGET && !self.args.get("version").is_some_and(is_version) {
            return Err(Error::refuse(
                "version must be the number that recall gave. Read the note again with recall",
            ));
        }
        if self.op == REMEMBER && self.args.get("replaces").is_some_and(|value| !is_version(value))
        {
            return Err(Error::refuse(
                "replaces must be the version that recall gave. Read the note again with recall",
            ));
        }
        let is_lost = |(name, value): (&String, &Value)| {
            !["topic", "text"].contains(&name.as_str()) && is_blank(value)
        };
        if self.op == REMEMBER && self.args.iter().any(is_lost) {
            return Err(Error::refuse(
                "an optional part of the note is empty or null, nothing was sent. Leave it out if you do not want it",
            ));
        }
        if self.op == REMEMBER && self.args.get("vector").is_some_and(is_empty_vector) {
            return Err(Error::refuse(EMPTY_VECTOR));
        }
        if self.op == REMEMBER && self.args.get("record").is_some_and(|value| !is_id(value)) {
            return Err(Error::refuse(WRONG_RECORD));
        }
        if self.op == REMEMBER && self.args.get("cites").is_some_and(|value| !has_only_texts(value))
        {
            return Err(Error::refuse(
                "`cites` must be a list of records such as orders/17, nothing was sent",
            ));
        }
        Ok(())
    }
}

/// Reads one operation with its name in `op`, as the API has it. A write checks the rest.
///
/// ```
/// use honkdb::Change;
/// use serde_json::json;
///
/// # fn main() -> Result<(), honkdb::Error> {
/// let change = Change::try_from(json!({ "op": "delete", "collection": "bills", "id": 7 }))?;
/// # Ok(())
/// # }
/// ```
impl TryFrom<serde_json::Value> for Change {
    type Error = Error;

    fn try_from(value: serde_json::Value) -> Result<Self, Error> {
        let mut args = Record::try_from(value)?;
        match args.remove("op") {
            Some(Value::String(op)) => Ok(Change::operation(op, args)),
            _ => Err(Error::refuse("the operation needs its name in `op`")),
        }
    }
}

/// Tells if a value is null or a text without a visible character. The server reads both in a note as "left out", so a
/// note that lost its space this way would be for everybody.
pub(crate) fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Json(json) => serde_json::from_str::<Option<String>>(json.as_str())
            .is_ok_and(|text| text.is_none_or(|text| text.trim().is_empty())),
        _ => false,
    }
}

/// Tells if a value is a vector without a model or without a number, which finds nothing.
pub(crate) fn is_empty_vector(value: &Value) -> bool {
    let Value::Record(vector) = value else { return false };
    let has_no_values = matches!(vector.get("values"), Some(Value::List(all)) if all.is_empty());
    has_no_values || vector.get("model").is_some_and(is_blank)
}

/// Tells if the JSON of a value is a number that can be the version of a note. A text is not one.
fn is_version(value: &Value) -> bool {
    let mut raw = String::new();
    // A value that has no JSON is not a version.
    if value.write(&mut raw, 0).is_err() {
        return false;
    }
    let raw = raw.trim();
    is_digits(raw) && !raw.starts_with('0') && raw.parse::<i64>().is_ok()
}

/// Tells if the JSON of a value is the id of a record, as a number or as a text.
pub(crate) fn is_id(value: &Value) -> bool {
    let mut raw = String::new();
    if value.write(&mut raw, 0).is_err() {
        return false;
    }
    let clock = Clock::unlimited();
    let text = Raw::new(&raw, &clock).read_text();
    let id = text.as_deref().unwrap_or(raw.trim());
    is_digits(id) && !id.starts_with('0') && id.parse::<i64>().is_ok()
}

/// Tells if the JSON of a value is a list whose items are texts with a visible character. The list can be empty.
fn has_only_texts(value: &Value) -> bool {
    let mut raw = String::new();
    if value.write(&mut raw, 0).is_err() {
        return false;
    }
    let clock = Clock::unlimited();
    let is_text = |raw: Raw<'_>| raw.read_text().is_some_and(|text| !text.trim().is_empty());
    Raw::new(&raw, &clock).items(is_text)
}

/// Tells if a value is an object with at least one member. The value of the member can be null.
fn has_fields(value: &Value) -> bool {
    match value {
        Value::Record(fields) => !fields.is_empty(),
        Value::Json(json) => {
            let clock = Clock::unlimited();
            let mut has_member = false;
            Raw::new(json.as_str(), &clock).members(|_, _| {
                has_member = true;
                true
            });
            has_member
        }
        _ => false,
    }
}

/// Tells if a value is a list with at least one item.
pub(crate) fn has_items(value: &Value) -> bool {
    match value {
        Value::List(list) => !list.is_empty(),
        Value::Json(json) => {
            let clock = Clock::unlimited();
            let mut has_item = false;
            Raw::new(json.as_str(), &clock).items(|_| {
                has_item = true;
                true
            });
            has_item
        }
        _ => false,
    }
}

/// Tells if a value cannot be the number of a record or a change, because it is 0 or starts with a zero or a
/// sign. It looks at the JSON, so a text, a [`Decimal`] and a [`Json`](crate::Json) have the same rule as an
/// integer.
fn is_wrong_number(value: &Value) -> bool {
    let mut raw = String::new();
    // A value that has no JSON gets its own error.
    if value.write(&mut raw, 0).is_err() {
        return false;
    }
    let clock = Clock::unlimited();
    let text = Raw::new(&raw, &clock).read_text();
    text.as_deref().unwrap_or(raw.trim()).starts_with(['0', '+', '-'])
}

/// Hides the values.
impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Change")
    }
}

/// The optional parts of a write.
#[derive(Clone, Default)]
#[must_use]
pub struct WriteOptions {
    reason: Option<String>,
}

impl WriteOptions {
    /// Makes options without a reason.
    pub fn new() -> Self {
        Self::default()
    }

    /// Tells others in the history why the change was made.
    pub fn reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// Hides the reason.
impl fmt::Debug for WriteOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WriteOptions")
    }
}

pub(crate) fn write_body(
    changes: &[Change],
    options: &WriteOptions,
    is_dry_run: bool,
) -> Result<String, Error> {
    let mut body = String::new();
    let mut request = ObjectWriter::start(&mut body);
    json::write_list(
        request.name("changes"),
        changes.iter().enumerate(),
        |out, (index, change)| {
            change
                .write(out)
                .map_err(|error| Error::refuse(format!("change {}: {}", index + 1, error.reason())))
        },
    )?;
    if is_dry_run {
        request.name("dry_run").push_str("true");
    }
    if let Some(reason) = &options.reason {
        json::write_text(request.name("reason"), reason);
    }
    request.end();
    check_size(body)
}

pub(crate) fn history_body(part: &HistoryRequest) -> Result<String, Error> {
    let mut body = String::new();
    let mut request = ObjectWriter::start(&mut body);
    if let Some(collection) = &part.collection {
        json::write_text(request.name("collection"), collection);
    }
    let numbers = [
        ("id", part.id),
        ("change", part.change),
        ("before", part.before),
        ("limit", part.limit.map(i64::from)),
    ];
    for (name, number) in numbers {
        let Some(number) = number else { continue };
        if number < 0 {
            return Err(Error::refuse("a number of a history request must not be negative"));
        }
        // The server refuses 0 itself, so a wrong number never means "not set".
        request.name(name).push_str(&number.to_string());
    }
    request.end();
    check_size(body)
}

pub(crate) fn check_size(body: String) -> Result<String, Error> {
    if body.len() > MAX_REQUEST {
        return Err(Error::refuse("a request can have at most 4 MiB"));
    }
    if !json::is_valid(&body, MAX_REQUEST_DEPTH) {
        return Err(Error::refuse("a value has too many levels"));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Appointment, Date, FileInfo, Json, NewFile, Timestamp};

    #[test]
    fn a_query_keeps_each_digit() {
        let query = Query::new("a\"\n")
            .param("big", i64::MIN)
            .param("day", Date::new(2024, 2, 29).unwrap())
            .param("exact", "12345678901234567890123456789.123456789".parse::<Decimal>().unwrap())
            .param("float", 0.1)
            .param("list", vec![1_i64, 2])
            .param("money", Param::money("EUR", "1.50".parse().unwrap()))
            .param("none", None::<i64>)
            .param("on", Param::link("orders", i64::MAX))
            .param("state", Param::choice("paid"))
            .param("when", Appointment::new("2027-05-03T09:00", "Europe/Paris"))
            .max_rows(5)
            .zone("UTC");
        let expected = concat!(
            r#"{"query":"a\"\n","params":{"big":-9223372036854775808,"#,
            r#""day":{"type":"date","value":"2024-02-29"},"#,
            r#""exact":{"type":"decimal","value":"12345678901234567890123456789.123456789"},"#,
            r#""float":{"type":"float","value":0.1},"list":[1,2],"#,
            r#""money":{"type":"money EUR","value":"1.5"},"none":null,"#,
            r#""on":{"type":"link orders","value":"9223372036854775807"},"#,
            r#""state":{"type":"choice","value":"paid"},"#,
            r#""when":{"type":"appointment","value":"2027-05-03T09:00:00[Europe/Paris]"}},"#,
            r#""max_rows":5,"zone":"UTC"}"#,
        );
        assert_eq!(query.body().unwrap(), expected);
    }

    #[test]
    fn a_write_has_each_type_of_value() {
        let mut file = NewFile::new("a.txt", "abc");
        file.media_type = Some("text/plain".to_owned());
        let record = Record::from([
            ("a", Json::parse("{\"x\": 1.0000000000000000001}").unwrap().into()),
            ("b", file.into()),
            ("c", Timestamp::from_unix_micros(1).unwrap().into()),
            ("d", 1e300.into()),
            ("e", vec![true].into()),
        ]);
        let changes = [Change::insert("things", record), Change::undo(7)];
        let options = WriteOptions::new().reason("why");
        let expected = concat!(
            r#"{"changes":[{"op":"insert","collection":"things","record":{"a":{"x": 1.0000000000000000001},"#,
            r#""b":{"name":"a.txt","type":"text/plain","content":"YWJj"},"c":"1970-01-01T00:00:00.000001Z","#,
            r#""d":1e300,"e":[true]}},{"op":"undo","change":7}],"dry_run":true,"reason":"why"}"#,
        );
        assert_eq!(write_body(&changes, &options, true).unwrap(), expected);
    }

    #[test]
    fn wrong_input_is_refused_without_its_value() {
        let one = |value: Value| Change::insert("things", Record::from([("secret", value)]));
        let deep = (0..70).fold(Value::Null, |value, _| Value::List(vec![value]));
        let info = FileInfo {
            name: "secret".to_owned(),
            media_type: String::new(),
            size: 1,
            sha256: None,
        };
        for change in [
            one(f64::NAN.into()),
            one(f64::INFINITY.into()),
            one(deep),
            one(Value::File(info)),
            one(NewFile::new("secret\u{202e}txt.exe", "").into()),
            one("secret".repeat(1 << 20).into()),
            Change::update("things", 0, Record::new()),
            Change::delete("things", -1),
            Change::undo(0),
            Change::operation("", Record::new()),
            Change::operation("purge", [("op", "secret".into())]),
        ] {
            let error = write_body(&[change], &WriteOptions::new(), false).unwrap_err();
            assert_eq!(error.kind(), crate::Kind::Request);
            assert!(!format!("{error}{error:?}").contains("secret"), "{error}");
        }
        for param in [
            Param::money("eur", Decimal::default()),
            Param::link("", 1),
            Param::link("a", 0),
            Param::list([Param::list([1])]),
            Param::list(vec![0; 10_001]),
            Param::from(Value::List(Vec::new())),
        ] {
            assert!(Query::new("").param("a", param).body().is_err());
        }
        for name in ["", "$a", "a\n"] {
            assert!(Query::new("").param(name, 1).body().is_err());
        }
        let many = (0..1001).fold(Query::new(""), |query, n| query.param(format!("p{n}"), n));
        assert!(many.body().is_err());
        assert!(history_body(&HistoryRequest { id: Some(-1), ..Default::default() }).is_err());
    }

    #[test]
    fn a_wrong_number_of_a_record_is_not_sent() {
        let json = |text: &str| Value::from(Json::parse(text).unwrap());
        let decimal = |text: &str| Value::from(text.parse::<Decimal>().unwrap());
        let write = |op: &str, args: Record| {
            write_body(&[Change::operation(op, args)], &WriteOptions::new(), false)
        };
        let in_record = |member: &str, id: Value| {
            write("update", Record::from([(member, Record::from([("id", id)]).into())]))
        };
        for wrong in [
            0.into(),
            (-1).into(),
            "0".into(),
            "00".into(),
            "01".into(),
            "+1".into(),
            "-0".into(),
            "-1".into(),
            decimal("0"),
            decimal("-1"),
            0.0.into(),
            json(" 0"),
            json("-1"),
            json(" \"01\""),
            json("\"\\u0030\""),
        ] {
            for result in [
                write("purge", Record::from([("id", wrong.clone())])),
                write("undo", Record::from([("change", wrong.clone())])),
                in_record("record", wrong.clone()),
                in_record("expected", wrong.clone()),
            ] {
                assert_eq!(result.unwrap_err().kind(), crate::Kind::Request);
            }
            // The client does not know the type of another field, so the server decides.
            let other = Record::from([("name", wrong)]);
            assert!(write_body(&[Change::insert("a", other)], &WriteOptions::new(), false).is_ok());
        }
        for right in [1.into(), "1".into(), "10".into(), i64::MAX.into(), json("7"), Value::Null] {
            assert!(write("purge", Record::from([("id", right.clone())])).is_ok());
            assert!(in_record("record", right).is_ok());
        }
    }

    #[test]
    fn zero_and_an_empty_text_are_values() {
        assert_eq!(Query::new("a").body().unwrap(), r#"{"query":"a"}"#);
        let query = Query::new("a").max_rows(0).zone("");
        assert_eq!(query.body().unwrap(), r#"{"query":"a","max_rows":0,"zone":""}"#);

        assert_eq!(history_body(&HistoryRequest::default()).unwrap(), "{}");
        let part = HistoryRequest {
            collection: Some(String::new()),
            id: Some(0),
            change: Some(0),
            before: Some(0),
            limit: Some(0),
        };
        let expected = r#"{"collection":"","id":0,"change":0,"before":0,"limit":0}"#;
        assert_eq!(history_body(&part).unwrap(), expected);

        let write = |options: WriteOptions, file: &NewFile| {
            let record = Record::from([("scan", file.clone().into())]);
            write_body(&[Change::insert("a", record)], &options, false).unwrap()
        };
        let mut file = NewFile::new("a.txt", "");
        let text = write(WriteOptions::new(), &file);
        assert!(!text.contains("reason") && !text.contains("type"), "{text}");
        file.media_type = Some(String::new());
        let text = write(WriteOptions::new().reason(""), &file);
        assert!(text.contains(r#""reason":"""#) && text.contains(r#""type":"""#), "{text}");
    }
}
