//! Patterns: what one means, and which values fit it. The server decides about both.

use std::fmt;

use crate::answer::{MAX_ENTRIES, read_id};
use crate::error::Error;
use crate::json::{self, Body, Object, ObjectWriter, Raw};
use crate::request;

/// A pattern to try with [`Client::try_pattern`](crate::Client::try_pattern).
///
/// The server checks the pattern. It has a limit of 1,000 bytes for it, and of 20 texts with 64 KiB together.
///
/// ```
/// use lobsterdb::Pattern;
///
/// let pattern = Pattern::new(r"[A-Z]{2}-\d+").values(["DE-1", "DE"]).field("orders", "code");
/// ```
#[derive(Clone)]
#[must_use]
pub struct Pattern {
    pattern: String,
    values: Option<Vec<String>>,
    column: Option<(String, String)>,
}

impl Pattern {
    /// Makes a request that only explains the pattern.
    pub fn new(pattern: impl Into<String>) -> Self {
        Pattern { pattern: pattern.into(), values: None, column: None }
    }

    /// Tries the pattern on these texts. [`PatternResult::values`] has one result for each, in their order.
    pub fn values<T: Into<String>>(mut self, values: impl IntoIterator<Item = T>) -> Self {
        self.values = Some(values.into_iter().map(Into::into).collect());
        self
    }

    /// Tries the pattern on all values of a field with the type `string` or `choice`, see [`PatternResult::column`]. An
    /// empty name is not sent.
    pub fn field(mut self, collection: impl Into<String>, field: impl Into<String>) -> Self {
        self.column = Some((collection.into(), field.into()));
        self
    }

    pub(crate) fn body(&self) -> Result<String, Error> {
        let mut body = String::new();
        let mut request = ObjectWriter::start(&mut body);
        json::write_text(request.name("pattern"), &self.pattern);
        if let Some(values) = &self.values {
            let out = request.name("values");
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                json::write_text(out, value);
            }
            out.push(']');
        }
        if let Some((collection, field)) = &self.column {
            if collection.trim().is_empty() || field.trim().is_empty() {
                return Err(Error::refuse(
                    "the name of the collection or of the field is empty, nothing was sent",
                ));
            }
            let mut column = ObjectWriter::start(request.name("column"));
            json::write_text(column.name("collection"), collection);
            json::write_text(column.name("field"), field);
            column.end();
        }
        request.end();
        request::check_size(body)
    }
}

/// Hides the pattern, the texts and the names.
impl fmt::Debug for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pattern({} texts)", self.values.as_ref().map_or(0, Vec::len))
    }
}

/// The answer to [`Client::try_pattern`](crate::Client::try_pattern).
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PatternResult {
    /// What each part of the pattern means.
    pub parts: Vec<PatternPart>,
    /// One result for each text of [`Pattern::values`], in their order.
    pub values: Vec<PatternFit>,
    /// The result for the field. It is `None` only without [`Pattern::field`].
    pub column: Option<PatternColumn>,
    /// Finds the call in the log of the server.
    pub request_id: Option<String>,
}

/// Hides the texts.
impl fmt::Debug for PatternResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PatternResult({} parts, {} texts)", self.parts.len(), self.values.len())
    }
}

/// One part of a pattern. `start` and `end` are always places where the text of the pattern can be cut.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PatternPart {
    /// The first byte of the part in the pattern.
    pub start: usize,
    /// The byte after the part.
    pub end: usize,
    /// How deep the part is inside others. 0 is the outer level.
    pub level: usize,
    /// The explanation, for a person.
    pub text: String,
}

/// Hides the explanation, which has parts of the pattern.
impl fmt::Debug for PatternPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PatternPart({}..{}, level {})", self.start, self.end, self.level)
    }
}

/// Tells if a text fits a pattern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PatternFit {
    /// Is true when the complete text has the form of the pattern.
    pub fits: bool,
    /// The byte of the first character that does not fit. It is `None` when the text fits, and when it ends too early.
    pub stops_at: Option<usize>,
}

/// What the values of a field have to do with a pattern.
///
/// A client with a role of the database gets only the records that it can see. **Others can still have values that do
/// not fit**, also when `breaks` is 0.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PatternColumn {
    /// The number of records whose value fits.
    pub fits: i64,
    /// The number of records whose value does not fit.
    pub breaks: i64,
    /// The number of records without a value.
    pub empty: i64,
    /// The first records whose value does not fit. The server gives at most 20.
    pub examples: Vec<PatternExample>,
    /// The condition for a check with this pattern.
    pub condition: String,
}

/// Hides the values and the condition.
impl fmt::Debug for PatternColumn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let PatternColumn { fits, breaks, empty, .. } = self;
        write!(f, "PatternColumn({fits} fit, {breaks} do not fit, {empty} empty)")
    }
}

/// A record whose value does not fit a pattern.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PatternExample {
    /// The id of the record.
    pub id: i64,
    /// The value, or only its start.
    pub value: String,
    /// Is true when `value` is only the start.
    pub cut: bool,
    /// Is false here, as the value does not fit.
    pub fits: bool,
    /// As in [`PatternFit::stops_at`], for the complete value. So the place can be after the end of a `value` that is
    /// cut.
    pub stops_at: Option<usize>,
}

/// Hides the value.
impl fmt::Debug for PatternExample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PatternExample(id {})", self.id)
    }
}

/// Reads the answer to this request. A program can cut its texts at the places in the answer, so a place that is not in
/// the text, or inside of a character, is a wrong answer.
pub(crate) fn read_pattern(
    body: &Body,
    request_id: Option<String>,
    sent: &Pattern,
) -> Option<PatternResult> {
    let answer = json::read_answer(body, &[])?;
    let read_part = |raw| {
        let read = json::read_object(raw, &[])?;
        let (start, end) = (place(&read, "start")?, place(&read, "end")?);
        // `get` gives nothing for a wrong place.
        sent.pattern.get(start..end)?;
        Some(PatternPart { start, end, level: place(&read, "level")?, text: read.text("text")? })
    };
    let parts = json::limited_list(answer.get("parts"), MAX_ENTRIES, "entries", read_part)?;
    let mut texts = sent.values.iter().flatten();
    let values = json::list(answer.get("values"), usize::MAX, |raw| {
        let text = texts.next()?;
        let fit = read_fit(&json::read_object(raw, &[])?)?;
        fit.stops_at.is_none_or(|at| text.is_char_boundary(at)).then_some(fit)
    })?;
    let column = match answer.get("column") {
        Some(raw) => Some(read_column(raw)?),
        None => None,
    };
    // There is one result for each text, and one for the field when the request has it.
    let is_complete = texts.next().is_none() && column.is_some() == sent.column.is_some();
    is_complete.then_some(PatternResult { parts, values, column, request_id })
}

fn read_column(raw: Raw<'_>) -> Option<PatternColumn> {
    let read = json::read_object(raw, &[])?;
    Some(PatternColumn {
        fits: read.count("fits")?,
        breaks: read.count("breaks")?,
        empty: read.count("empty")?,
        examples: json::limited_list(read.get("examples"), MAX_ENTRIES, "entries", |raw| {
            let read = json::read_object(raw, &[])?;
            let PatternFit { fits, stops_at } = read_fit(&read)?;
            let (value, cut) = (read.text("value")?, read.flag("cut")?);
            Some(PatternExample { id: read_id(read.get("id")?)?, value, cut, fits, stops_at })
        })?,
        condition: read.text("condition")?,
    })
}

fn read_fit(read: &Object<'_>) -> Option<PatternFit> {
    Some(PatternFit { fits: read.flag("fits")?, stops_at: read.optional("stops_at", place)? })
}

/// Reads a number of bytes.
fn place(read: &Object<'_>, name: &str) -> Option<usize> {
    read.count(name)?.try_into().ok()
}
