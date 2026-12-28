//! The values of records and results.

use std::collections::BTreeMap;
use std::collections::btree_map;
use std::fmt;
use std::str::FromStr;

use crate::error::Error;
use crate::files::{FileHash, FileInfo, NewFile};
use crate::json::{self, Raw};
use crate::scan::{Clock, Names};
use crate::time::{Appointment, Date, Timestamp};

/// The limit of the server for the levels of a request.
pub(crate) const MAX_REQUEST_DEPTH: usize = 64;
const MAX_NAME: usize = 255;

/// An exact number with at most 29 digits before the point and 9 after it.
///
/// Two equal numbers are equal with `==`: `1.50` is the same as `1.5`.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Decimal {
    /// The shortest text, and empty for 0.
    text: String,
}

impl Decimal {
    /// The shortest exact text, such as `-12.5`.
    pub fn as_str(&self) -> &str {
        if self.text.is_empty() { "0" } else { &self.text }
    }
}

impl FromStr for Decimal {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let (digits, sign) = text.strip_prefix('-').map_or((text, ""), |digits| (digits, "-"));
        let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
        if !is_digits(whole) || !is_digits(part) || whole.len() > 29 || part.len() > 9 {
            return Err(Error::refuse(
                "a decimal has at most 29 digits before the point and 9 after it",
            ));
        }
        let (whole, part) = (whole.trim_start_matches('0'), part.trim_end_matches('0'));
        let whole_or_zero = if whole.is_empty() { "0" } else { whole };
        let text = match (whole, part) {
            ("", "") => String::new(),
            (_, "") => format!("{sign}{whole}"),
            _ => format!("{sign}{whole_or_zero}.{part}"),
        };
        Ok(Decimal { text })
    }
}

impl From<i64> for Decimal {
    fn from(number: i64) -> Self {
        Decimal { text: if number == 0 { String::new() } else { number.to_string() } }
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Hides the value.
impl fmt::Debug for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Decimal")
    }
}

/// A JSON text. The crate keeps each character of it, so no number loses digits.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Json(String);

impl Json {
    /// Checks a text to send it. It fails for a text that is not JSON, that has more than 64 levels, that
    /// has an object with a name twice, or a name with only one half of a character, such as `\ud800`.
    pub fn parse(text: impl Into<String>) -> Result<Self, Error> {
        let text = text.into();
        if !json::is_valid(&text, MAX_REQUEST_DEPTH) {
            return Err(Error::refuse("the text is not valid JSON, or it has too many levels"));
        }
        let names = Raw::new(&text, &Clock::unlimited()).check_names();
        match names {
            Some(Names::Good) => Ok(Json(text)),
            Some(Names::Repeated) => Err(Error::refuse("an object in the JSON has a name twice")),
            _ => Err(Error::refuse("a name in the JSON is not a valid text")),
        }
    }

    /// Keeps a part of an answer, which is valid JSON already.
    pub(crate) fn from_answer(raw: Raw<'_>) -> Self {
        Json(raw.text.to_owned())
    }

    /// The JSON text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Reads the JSON into a type of your own, or into a [`serde_json::Value`].
    ///
    /// The type decides how exact a number is. A [`serde_json::Value`] keeps each integer of an `i64` or a `u64`, and
    /// makes the nearest `f64` of each other number. The error has no part of the JSON.
    ///
    /// `serde_json` reads at most 127 levels of lists and objects, but an answer can have 131. A deeper one is an error
    /// here, and [`Json::as_str`] still has its text.
    ///
    /// ```
    /// use honkdb::Json;
    ///
    /// # fn main() -> Result<(), honkdb::Error> {
    /// let json = Json::parse(r#"{"live": 3}"#)?;
    /// let answer: serde_json::Value = json.read()?;
    /// assert_eq!(answer["live"], 3);
    /// # Ok(())
    /// # }
    /// ```
    pub fn read<'a, T: serde::Deserialize<'a>>(&'a self) -> Result<T, Error> {
        serde_json::from_str(&self.0)
            .map_err(|_| Error::protocol("read", "the JSON does not fit the type of the program"))
    }
}

/// Keeps the order of the members, when your `serde_json` keeps it.
impl From<serde_json::Value> for Json {
    fn from(value: serde_json::Value) -> Self {
        Json(value.to_string())
    }
}

/// Hides the text.
impl fmt::Debug for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Json({} bytes)", self.0.len())
    }
}

/// One value of a record, a result or a request.
///
/// | Type of the server | Value |
/// | --- | --- |
/// | `int`, `link` | [`Value::Int`] |
/// | `float` | [`Value::Float`], which is not exact |
/// | `decimal`, `money` | [`Value::Decimal`] |
/// | `bool` | [`Value::Bool`] |
/// | `string`, `choice` | [`Value::String`] |
/// | `date` | [`Value::Date`] |
/// | `timestamp` | [`Value::Timestamp`] |
/// | `appointment` | [`Value::Appointment`] |
/// | `file` | [`Value::File`] in an answer, [`Value::NewFile`] in a request |
/// | `json`, and a type that this version does not know | [`Value::Json`] |
#[derive(Clone, Default, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// No value. It has no type.
    #[default]
    Null,
    /// True or false.
    Bool(bool),
    /// An integer, or the id of a record.
    Int(i64),
    /// A number that is not exact. Use [`Decimal`] for money.
    Float(f64),
    /// An exact number.
    Decimal(Decimal),
    /// A text, or the name of a choice.
    String(String),
    /// A day.
    Date(Date),
    /// A moment.
    Timestamp(Timestamp),
    /// A local time with its zone.
    Appointment(Appointment),
    /// A file that is in the database. A request cannot have it.
    File(FileInfo),
    /// A file to save. An answer never has it.
    NewFile(NewFile),
    /// A JSON text.
    Json(Json),
    /// A list, for the members of [`Change::operation`](crate::Change::operation).
    List(Vec<Value>),
    /// An object, for the members of [`Change::operation`](crate::Change::operation).
    Record(Record),
}

impl Value {
    /// A link to the record that has this label in the same load, see [`Change::label`](crate::Change::label).
    pub fn label(label: impl Into<String>) -> Self {
        Value::Record(Record::from([(crate::request::LABEL, label.into().into())]))
    }

    /// The integer or the id, or nothing for another type.
    pub fn as_int(&self) -> Option<i64> {
        if let Value::Int(value) = self { Some(*value) } else { None }
    }

    /// The text or the name of the choice, or nothing for another type.
    pub fn as_str(&self) -> Option<&str> {
        if let Value::String(value) = self { Some(value) } else { None }
    }

    /// The exact number, or nothing for another type.
    pub fn as_decimal(&self) -> Option<Decimal> {
        if let Value::Decimal(value) = self { Some(value.clone()) } else { None }
    }

    /// Returns the members of an object, and nothing for another value.
    pub(crate) fn into_members(self) -> Option<Record> {
        match self {
            Value::Record(record) => Some(record),
            Value::Json(json) => {
                let mut members = Record::new();
                let clock = Clock::unlimited();
                let is_object = Raw::new(json.as_str(), &clock).members(|name, value| {
                    members.insert(name, Json::from_answer(value));
                    true
                });
                is_object.then_some(members)
            }
            _ => None,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Decimal(_) => "decimal",
            Value::String(_) => "string",
            Value::Date(_) => "date",
            Value::Timestamp(_) => "timestamp",
            Value::Appointment(_) => "appointment",
            Value::File(_) => "file",
            Value::NewFile(_) => "new file",
            Value::Json(_) => "json",
            Value::List(_) => "list",
            Value::Record(_) => "record",
        }
    }

    /// Writes the value for a request. An error never has the value.
    pub(crate) fn write(&self, out: &mut String, depth: usize) -> Result<(), Error> {
        if depth > MAX_REQUEST_DEPTH {
            return Err(Error::refuse("a value has too many levels"));
        }
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Value::Int(value) => out.push_str(&value.to_string()),
            // This is the shortest text that gives the same number again, and it is always JSON.
            Value::Float(value) if value.is_finite() => out.push_str(&format!("{value:?}")),
            Value::Float(_) => return Err(Error::refuse("a float must be finite")),
            // The server reads a JSON number as a float, which loses digits.
            Value::Decimal(value) => json::write_text(out, value.as_str()),
            Value::String(value) => json::write_text(out, value),
            Value::Date(value) => json::write_text(out, &value.to_string()),
            Value::Timestamp(value) => json::write_text(out, &value.to_string()),
            Value::Appointment(value) => json::write_text(out, &value.to_string()),
            Value::File(_) => {
                return Err(Error::refuse("a FileInfo describes a saved file. Send a NewFile"));
            }
            Value::NewFile(value) => value.write(out)?,
            Value::Json(value) => out.push_str(value.as_str()),
            Value::List(list) => {
                json::write_list(out, list, |out, value| value.write(out, depth + 1))?;
            }
            Value::Record(record) => {
                let mut object = json::ObjectWriter::start(out);
                for (name, value) in record {
                    value.write(object.name(name), depth + 1)?;
                }
                object.end();
            }
        }
        Ok(())
    }
}

/// Shows only the type.
impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Value({})", self.type_name())
    }
}

/// Makes a value from each type that can be one.
macro_rules! values {
    ($($type:ty => |$name:ident| $value:expr),* $(,)?) => {$(
        impl From<$type> for Value {
            fn from($name: $type) -> Self {
                $value
            }
        }

        impl From<$type> for crate::Param {
            fn from($name: $type) -> Self {
                crate::Param::from($value)
            }
        }
    )*};
}

values! {
    bool => |v| Value::Bool(v),
    i8 => |v| Value::Int(v.into()),
    i16 => |v| Value::Int(v.into()),
    i32 => |v| Value::Int(v.into()),
    i64 => |v| Value::Int(v),
    u8 => |v| Value::Int(v.into()),
    u16 => |v| Value::Int(v.into()),
    u32 => |v| Value::Int(v.into()),
    f32 => |v| Value::Float(v.into()),
    f64 => |v| Value::Float(v),
    Decimal => |v| Value::Decimal(v),
    &str => |v| Value::String(v.to_owned()),
    String => |v| Value::String(v),
    Date => |v| Value::Date(v),
    Timestamp => |v| Value::Timestamp(v),
    Appointment => |v| Value::Appointment(v),
}

impl From<NewFile> for Value {
    fn from(file: NewFile) -> Self {
        Value::NewFile(file)
    }
}

/// Is for [`Change::expected`](crate::Change::expected), where the hash stands for the file.
impl From<FileHash> for Value {
    fn from(hash: FileHash) -> Self {
        Value::String(hash.into_text())
    }
}

/// Keeps each digit of a number that the [`serde_json::Value`] has.
impl From<serde_json::Value> for Value {
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Value::Null,
            serde_json::Value::Bool(value) => Value::Bool(value),
            serde_json::Value::Number(number) => {
                number.as_i64().map_or_else(|| Value::Json(Json(number.to_string())), Value::Int)
            }
            serde_json::Value::String(text) => Value::String(text),
            serde_json::Value::Array(list) => list.into(),
            serde_json::Value::Object(members) => Value::Record(members.into()),
        }
    }
}

impl From<serde_json::Map<String, serde_json::Value>> for Record {
    fn from(members: serde_json::Map<String, serde_json::Value>) -> Self {
        members.into_iter().map(|(name, value)| (name, value.into())).collect()
    }
}

/// It fails for anything else than an object.
impl TryFrom<serde_json::Value> for Record {
    type Error = Error;

    fn try_from(value: serde_json::Value) -> Result<Self, Error> {
        match value {
            serde_json::Value::Object(members) => Ok(members.into()),
            _ => Err(Error::refuse("the value is not a JSON object")),
        }
    }
}

impl From<Json> for Value {
    fn from(json: Json) -> Self {
        Value::Json(json)
    }
}

impl From<Record> for Value {
    fn from(record: Record) -> Self {
        Value::Record(record)
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Self {
        value.map_or(Value::Null, Into::into)
    }
}

impl<T: Into<Value>> From<Vec<T>> for Value {
    fn from(list: Vec<T>) -> Self {
        Value::List(list.into_iter().map(Into::into).collect())
    }
}

/// The fields of a record, or the members of an object.
///
/// ```
/// use honkdb::Record;
///
/// let product = Record::from([("name", "Cup".into()), ("stock", 12.into())]);
/// assert_eq!(product.len(), 2);
/// ```
#[derive(Clone, Default, PartialEq)]
pub struct Record(BTreeMap<String, Value>);

impl Record {
    /// Makes an empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets a field, and returns its earlier value.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<Value>) -> Option<Value> {
        self.0.insert(name.into(), value.into())
    }

    /// Returns the value of a field. A field without a value is [`Value::Null`].
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }

    /// Removes a field, and returns its value.
    pub fn remove(&mut self, name: &str) -> Option<Value> {
        self.0.remove(name)
    }

    /// The number of the fields.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Is true for a record without fields.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Gives each field with its value, in the order of the names.
    pub fn iter(&self) -> btree_map::Iter<'_, String, Value> {
        self.0.iter()
    }
}

impl<N: Into<String>, const COUNT: usize> From<[(N, Value); COUNT]> for Record {
    fn from(fields: [(N, Value); COUNT]) -> Self {
        fields.into_iter().collect()
    }
}

impl<N: Into<String>> FromIterator<(N, Value)> for Record {
    fn from_iter<I: IntoIterator<Item = (N, Value)>>(fields: I) -> Self {
        Record(fields.into_iter().map(|(name, value)| (name.into(), value)).collect())
    }
}

impl Extend<(String, Value)> for Record {
    fn extend<I: IntoIterator<Item = (String, Value)>>(&mut self, fields: I) {
        self.0.extend(fields);
    }
}

impl<'a> IntoIterator for &'a Record {
    type Item = (&'a String, &'a Value);
    type IntoIter = btree_map::Iter<'a, String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl IntoIterator for Record {
    type Item = (String, Value);
    type IntoIter = btree_map::IntoIter<String, Value>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// Hides the names and the values.
impl fmt::Debug for Record {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Record({} fields)", self.0.len())
    }
}

pub(crate) fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit())
}

/// Accepts a name of 1 to 255 bytes without control characters.
pub(crate) fn is_plain(text: &str) -> bool {
    (1..=MAX_NAME).contains(&text.len()) && !text.chars().any(char::is_control)
}
