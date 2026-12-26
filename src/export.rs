//! The rows of an export, which come while the server runs the query.

use std::borrow::Cow;
use std::fmt;
use std::iter::FusedIterator;

use crate::answer::{self, MAX_COLUMNS, Type};
use crate::error::{Error, Kind};
use crate::json::{self, Body, Raw};
use crate::transport::{Answer, Lines, Transport};
use crate::value::Value;

/// The rows of [`Client::export`](crate::Client::export), one after the other. A row has one value for each column, as in
/// [`QueryResult::rows`](crate::QueryResult::rows).
///
/// **The rows are complete only when the loop ends without an error.** A lost connection, a query that the server
/// stopped and a missing end give an error as the last step. So write the rows to a temporary file, and give it its
/// name after the loop.
///
/// ```no_run
/// # use lobsterdb::{Client, Query};
/// # fn export(db: &Client) -> Result<(), lobsterdb::Error> {
/// let mut count = 0;
/// for row in db.export(&Query::new("orders | sort id"))? {
///     let row = row?;
///     count += row.len();
/// }
/// // Only now, all rows are there.
/// println!("{count} values");
/// # Ok(())
/// # }
/// ```
///
/// The drop of an export that did not end closes its connection, and the server stops the query.
#[must_use = "an export gives its rows only in a loop"]
pub struct Export<'a> {
    columns: Vec<String>,
    types: Vec<String>,
    request_id: Option<String>,
    readers: Vec<Type>,
    op: &'static str,
    count: i64,
    /// Is `None` after the end and after an error.
    lines: Option<Lines<'a>>,
    is_complete: bool,
}

impl<'a> Export<'a> {
    pub(crate) fn start(
        transport: &'a Transport,
        op: &'static str,
        answer: Answer<'a>,
    ) -> Result<Self, Error> {
        let Answer { body, request_id, lease, rest, .. } = answer;
        let (columns, types) = read_columns(&body).ok_or_else(|| Error::wrong_answer(op, &body))?;
        let rest = rest.ok_or_else(|| Error::wrong_answer(op, &body))?;
        Ok(Export {
            readers: types.iter().map(|name| Type::of(name)).collect(),
            columns,
            types,
            request_id,
            op,
            count: 0,
            lines: Some(transport.lines(op, lease, rest)),
            is_complete: false,
        })
    }

    /// The names of the columns.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The type of each column, such as `int` or `link customers`.
    pub fn types(&self) -> &[String] {
        &self.types
    }

    /// Finds the call in the log of the server.
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// Tells if all rows came. It is false before the end of the loop, and also after an error.
    pub fn is_complete(&self) -> bool {
        self.is_complete
    }

    /// Reads the next row, or nothing at the right end.
    fn read(&self, lines: &mut Lines<'_>) -> Result<Option<Vec<Value>>, Error> {
        let no_end = || Error::protocol(self.op, "the export has no end, so rows are missing");
        let body = lines.next()?.ok_or_else(no_end)?;
        let wrong = || Error::wrong_answer(self.op, &body);
        if body.bytes.starts_with(b"[") {
            let row = json::read_json(&body).and_then(|raw| answer::read_row(raw, &self.readers));
            return row.map(Some).ok_or_else(wrong);
        }
        let last = json::read_answer(&body, &[]).ok_or_else(wrong)?;
        if last.has("error") {
            let error = Error::new(Kind::Server, self.op, "the server stopped the export");
            let mut error = error.with_request_id(self.request_id.clone());
            error.add_details(&body);
            return Err(if error.code().is_some() { error } else { wrong() });
        }
        if last.flag("end") != Some(true) {
            return Err(wrong());
        }
        if last.count("rows") != Some(self.count) {
            return Err(Error::protocol(
                self.op,
                "the export has another number of rows than it says",
            ));
        }
        match lines.next()? {
            Some(_) => Err(Error::protocol(self.op, "the export goes on after its end")),
            None => Ok(None),
        }
    }
}

impl Iterator for Export<'_> {
    type Item = Result<Vec<Value>, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut lines = self.lines.take()?;
        match self.read(&mut lines) {
            Ok(Some(row)) => {
                self.count += 1;
                self.lines = Some(lines);
                Some(Ok(row))
            }
            Ok(None) => {
                self.is_complete = true;
                lines.finish();
                None
            }
            // The drop of the lines closes the connection.
            Err(error) => Some(Err(error)),
        }
    }
}

impl FusedIterator for Export<'_> {}

/// Hides the names of the columns.
impl fmt::Debug for Export<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (columns, rows) = (self.columns.len(), self.count);
        write!(
            f,
            "Export({columns} columns, {rows} rows until now, complete: {})",
            self.is_complete
        )
    }
}

fn read_columns(body: &Body) -> Option<(Vec<String>, Vec<String>)> {
    let head = json::read_answer(body, &[])?;
    let text = |raw: Raw<'_>| raw.read_text().map(Cow::into_owned);
    let texts = |name| json::limited_list(head.get(name), MAX_COLUMNS, "columns", text);
    let (columns, types) = (texts("columns")?, texts("types")?);
    (columns.len() == types.len()).then_some((columns, types))
}
