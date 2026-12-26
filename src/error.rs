//! The one error type, and what a program can do about each kind of it.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

use crate::json::{self, Body};
use crate::scan::{Excess, Names};

/// Some test builds with the number 0.1.0 send the header too, so the client checks the header and not the version.
const WRONG_CHECK: &str = "the server did not return the header Lobster-Request-Check correctly. This client \
    needs LobsterDB 0.2.0 or later. A proxy or a mixed-up answer can be \
    the cause too";

/// The code for an answer that goes over a limit of this client. The server has `result_too_large` for its own.
const TOO_LARGE: &str = "answer_too_large";
/// How to get a smaller answer, for the calls that can have one.
const ASK_FOR_FEWER: &str = ". Ask for fewer rows, fields or entries.";
/// What is known after an error of a write whose code this version does not know.
const NOT_CLEAR: &str = "the server refused the call or could not show its result. Look at the data before you \
    send it again";
const ROLES_CAN_USE: &str = "roles of the database would see or write the new field, and nothing was saved. A dry \
    run shows which roles. A person decides if they can use the field";
const ANSWER_UNAVAILABLE: &str =
    "the write is saved, but its answer cannot be shown. Do not send it again";
const NOTE_EXISTS: &str = "another note with this topic is there, and nothing was saved. The note is not in this \
    error. Read it with recall before you decide to replace it";
/// Takes its place after a write was sent.
const LOOK_FIRST: &str = ". The write can be saved. Look at the data before you send it again.";

/// What a program can do about an [`Error`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// An option, the address or the token is not valid.
    Config,
    /// There is no connection, or it broke.
    Connection,
    /// There was no answer in time.
    Timeout,
    /// The server does not accept the token, or its role does not permit the call.
    Auth,
    /// The client or the server refused the input. Nothing was saved.
    Request,
    /// The record does not have the values from [`Change::expected`](crate::Change::expected) any more.
    /// Nothing was saved. Read the record again before you decide on a new change.
    ///
    /// An upload with [`ExpectedFile`](crate::ExpectedFile) has it when another file is there now.
    RecordChanged,
    /// Roles of the database would see or write a field that
    /// [`Change::add_fields`](crate::Change::add_fields) adds. Nothing was saved. A dry run tells which roles. A
    /// person decides if they can use the field, and not the program.
    RolesCanUse,
    /// The write **is saved**, but the server cannot show its answer. Do not send it again. An earlier try of the same
    /// write saved it, and since then the token lost a right that the answer needs. This comes only with
    /// [`Options::write_keys`](crate::Options::write_keys).
    SavedAnswerUnavailable,
    /// The agent memory has another note with this topic, and the write did not say that it replaces it. Nothing was
    /// saved. The note is not in the error: read it with [`Client::recall`](crate::Client::recall), decide, and then
    /// use [`NewNote::replaces`](crate::NewNote::replaces).
    NoteExists,
    /// The server has no place for the call now.
    Busy,
    /// The server failed.
    Server,
    /// The answer is not one of a LobsterDB server, is cut, is too large, or belongs to another request.
    Protocol,
    /// A write was sent, but there is no clear answer, or its error has a code that this version does not know.
    /// It can be saved. Look at the data before you send
    /// it again. The client itself sends it again only with
    /// [`Options::write_keys`](crate::Options::write_keys), and this error can come after that too.
    UnknownOutcome,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Config => "config",
            Kind::Connection => "connection",
            Kind::Timeout => "timeout",
            Kind::Auth => "auth",
            Kind::Request => "request",
            Kind::RecordChanged => "record changed",
            Kind::RolesCanUse => "roles can use",
            Kind::SavedAnswerUnavailable => "saved, answer unavailable",
            Kind::NoteExists => "note exists",
            Kind::Busy => "busy",
            Kind::Server => "server",
            Kind::Protocol => "protocol",
            Kind::UnknownOutcome => "unknown outcome",
        }
    }
}

/// Each error of this crate.
///
/// Its text has the operation, the status, the code and a fixed reason of this crate. It never has a value,
/// a token, an address or a text of the server.
#[derive(Clone)]
pub struct Error(Box<Parts>);

#[derive(Clone)]
struct Parts {
    kind: Kind,
    op: &'static str,
    status: Option<u16>,
    code: String,
    request_id: Option<String>,
    reason: Cow<'static, str>,
    server: ServerText,
}

#[derive(Clone, Default)]
struct ServerText {
    message: Option<String>,
    hint: Option<String>,
    span: Option<Range<usize>>,
    position: Option<usize>,
}

impl Error {
    pub(crate) fn new(kind: Kind, op: &'static str, reason: impl Into<Cow<'static, str>>) -> Self {
        Error(Box::new(Parts {
            kind,
            op,
            status: None,
            code: String::new(),
            request_id: None,
            reason: reason.into(),
            server: ServerText::default(),
        }))
    }

    /// The input is wrong, and nothing was sent.
    pub(crate) fn refuse(reason: impl Into<Cow<'static, str>>) -> Self {
        Self::new(Kind::Request, "", reason)
    }

    pub(crate) fn config(reason: &'static str) -> Self {
        Self::new(Kind::Config, "", reason)
    }

    pub(crate) fn protocol(op: &'static str, reason: &'static str) -> Self {
        Self::new(Kind::Protocol, op, reason)
    }

    /// The answer does not belong to the request, or the server does not know the check.
    pub(crate) fn wrong_check(op: &'static str) -> Self {
        let mut error = Self::protocol(op, WRONG_CHECK);
        error.0.code = "request_check_failed".to_owned();
        error
    }

    /// The answer goes over a limit of this client. The text has only the limit, and nothing of the answer.
    pub(crate) fn too_large(op: &'static str, excess: Excess) -> Self {
        let Excess { what, limit } = excess;
        let end = if matches!(op, "query" | "history" | "edit" | "dry run" | "recall") {
            ASK_FOR_FEWER
        } else {
            ""
        };
        let limit = grouped(limit);
        let reason = format!("the answer has too many {what} for this client (limit {limit}){end}");
        let mut error = Self::new(Kind::Protocol, op, reason);
        error.0.code = TOO_LARGE.to_owned();
        error
    }

    /// The answer to a call is not valid, or the time was over before the client had read it.
    pub(crate) fn wrong_answer(op: &'static str, body: &Body) -> Self {
        // The names have no meaning here: the JSON value of a user can have a name twice.
        if let Some(excess) = body.clock.excess().filter(|_| !body.clock.is_over()) {
            return Self::too_large(op, excess);
        }
        let names = json::wrong_names(body);
        if body.clock.is_over() {
            return Self::new(Kind::Timeout, op, "the time was over before the answer was read");
        }
        let mut error = Self::protocol(op, "the answer is not one of a LobsterDB server");
        let (code, reason) = match names {
            Some(Names::Repeated) => ("repeated_name", "a name is there twice in the answer"),
            Some(Names::Invalid) => ("invalid_text", "a name in the answer is not a valid text"),
            Some(Names::Good) | None => return error,
        };
        error.0.code = code.to_owned();
        error.0.reason = Cow::Borrowed(reason);
        error
    }

    pub(crate) fn with_status(mut self, status: u16, request_id: Option<String>) -> Self {
        self.0.status = Some(status);
        self.0.request_id = request_id;
        self
    }

    pub(crate) fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.0.request_id = request_id;
        self
    }

    /// Makes the error of a write that was sent. It keeps the rest, such as the status.
    pub(crate) fn unknown(mut self) -> Self {
        self.0.kind = Kind::UnknownOutcome;
        if self.0.code == TOO_LARGE {
            let reason = self.0.reason.strip_suffix(ASK_FOR_FEWER).unwrap_or(&self.0.reason);
            self.0.reason = Cow::Owned(format!("{reason}{LOOK_FIRST}"));
        }
        self
    }

    /// Tells that the call reached no server, so nothing can be saved.
    pub(crate) fn not_sent(mut self) -> Self {
        self.0.reason.to_mut().push_str(", nothing was sent");
        self
    }

    /// Tells that a call with a write ended before its write. An error of the server says it itself.
    pub(crate) fn nothing_saved(mut self) -> Self {
        const END: &str = ", and nothing was saved";
        let is_from_client = matches!(self.0.kind, Kind::Connection | Kind::Timeout);
        if self.0.code.is_empty() && is_from_client && !self.0.reason.ends_with(END) {
            self.0.reason.to_mut().push_str(END);
        }
        self
    }

    /// Makes the error for other values than the expected ones. It keeps no text of the server, so it cannot
    /// have a value.
    pub(crate) fn record_changed(mut self) -> Self {
        self.0.kind = Kind::RecordChanged;
        (self.0.server.message, self.0.server.hint) = (None, None);
        self
    }

    /// Makes the error for new fields that roles can use. The hint of the server names the option that permits it.
    /// A program must not follow it without a person, so this keeps no text of the server.
    pub(crate) fn roles_can_use(mut self) -> Self {
        self.0.kind = Kind::RolesCanUse;
        self.0.reason = Cow::Borrowed(ROLES_CAN_USE);
        (self.0.server.message, self.0.server.hint) = (None, None);
        self
    }

    /// Makes the error for a write that an earlier try saved. It keeps no text of the server, as the others above.
    pub(crate) fn saved_answer_unavailable(mut self) -> Self {
        self.0.kind = Kind::SavedAnswerUnavailable;
        self.0.reason = Cow::Borrowed(ANSWER_UNAVAILABLE);
        (self.0.server.message, self.0.server.hint) = (None, None);
        self
    }

    /// Makes the error for a topic that has another note. The text of the server can have a part of a note, so this
    /// keeps none.
    pub(crate) fn note_exists(mut self) -> Self {
        self.0.kind = Kind::NoteExists;
        self.0.reason = Cow::Borrowed(NOTE_EXISTS);
        (self.0.server.message, self.0.server.hint) = (None, None);
        self
    }

    /// Makes the error of a write from an answer whose code does not tell if the write is saved.
    pub(crate) fn not_clear(mut self) -> Self {
        self.0.reason = Cow::Borrowed(NOT_CLEAR);
        self.unknown()
    }

    /// The content of a file does not fit the hash that came with it. The text has no part of either.
    pub(crate) fn file_hash_mismatch(op: &'static str) -> Self {
        let reason = "the content does not have the hash that the server sent with it";
        let mut error = Self::protocol(op, reason);
        error.0.code = "file_hash_mismatch".to_owned();
        error
    }

    /// A query gave no record. The server has the same code for a write.
    pub(crate) fn record_not_found(op: &'static str) -> Self {
        let reason = "there is no such record, or the token cannot see it";
        let mut error = Self::new(Kind::Request, op, reason);
        error.0.code = "record_not_found".to_owned();
        error
    }

    /// Reads the error of the API. Without a code it is not one, and nothing changes.
    pub(crate) fn add_details(&mut self, body: &Body) {
        let Some((code, server)) = read_details(body) else { return };
        self.0.code = code;
        self.0.server = server;
        self.0.reason = Cow::Borrowed("");
    }

    pub(crate) fn reason(&self) -> &str {
        &self.0.reason
    }

    /// What a program can do about the error.
    pub fn kind(&self) -> Kind {
        self.0.kind
    }

    /// The call, such as `"query"`. It is `None` when the client refused the input.
    pub fn op(&self) -> Option<&'static str> {
        Some(self.0.op).filter(|op| !op.is_empty())
    }

    /// The HTTP status, when an answer came.
    pub fn status(&self) -> Option<u16> {
        self.0.status
    }

    /// The reason for programs, such as `"not_unique"`. The server can have codes that are not in its
    /// documentation yet.
    ///
    /// Five codes come from this crate. `"answer_too_large"`: the answer goes over a limit of this client, which
    /// is in the text of the error. The server has the code `"result_too_large"` for its own limit.
    /// `"repeated_name"`: an object of the answer has a name twice, so its
    /// meaning is not clear. `"invalid_text"`: a name in the answer has only one half of a character.
    /// `"request_check_failed"`: the answer does not have the value of `Lobster-Request-Check` that the request
    /// had. `"file_hash_mismatch"`: a downloaded file does not have the hash that the server sent with it.
    /// [`Client::edit`](crate::Client::edit) also gives `"record_not_found"` itself, then without a status.
    pub fn code(&self) -> Option<&str> {
        Some(self.0.code.as_str()).filter(|code| !code.is_empty())
    }

    /// Finds the request in the log of the server.
    pub fn request_id(&self) -> Option<&str> {
        self.0.request_id.as_deref()
    }

    /// The text of the server, when it gave one. It can have names of collections, fields and choices, and
    /// names from the request. Do not log it or show it to other persons.
    pub fn server_message(&self) -> Option<&str> {
        self.0.server.message.as_deref()
    }

    /// How to correct the input, when the server tells it. It can have data, as [`Error::server_message`].
    pub fn server_hint(&self) -> Option<&str> {
        self.0.server.hint.as_deref()
    }

    /// The bytes of the text of the query that are wrong. The numbers come from the server: use
    /// `str::get`, which does not panic.
    pub fn span(&self) -> Option<Range<usize>> {
        self.0.server.span.clone()
    }

    /// The number of the change that is the reason, starting with 1. For [`Client::load`](crate::Client::load), it is
    /// the number of the line. Line 1 is the start of the load, so change 1 is line 2.
    pub fn position(&self) -> Option<usize> {
        self.0.server.position
    }
}

fn read_details(body: &Body) -> Option<(String, ServerText)> {
    let answer = json::read_answer(body, &[])?;
    let error = json::read_object(answer.get("error")?, &[])?;
    let code = error.text("code")?;
    let number = |name| error.get(name).and_then(|raw| raw.text.parse::<usize>().ok());
    let span = match (number("start"), number("end")) {
        (Some(start), Some(end)) if start <= end => Some(start..end),
        _ => None,
    };
    is_code(&code).then(|| {
        let position = number("position").filter(|position| *position > 0);
        let (message, hint) = (error.text("message"), error.text("hint"));
        (code, ServerText { message, hint, span, position })
    })
}

/// Writes a number as 4,000,000.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// Accepts only letters and `_`, because the code is in the text of an error.
fn is_code(text: &str) -> bool {
    (1..=40).contains(&text.len()) && text.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts = &self.0;
        write!(f, "lobsterdb: {}", parts.kind.name())?;
        if !parts.op.is_empty() {
            write!(f, ": {}", parts.op)?;
        }
        if let Some(status) = parts.status {
            write!(f, ": status {status}")?;
        }
        if !parts.code.is_empty() {
            write!(f, ", code {}", parts.code)?;
        }
        if !parts.reason.is_empty() {
            write!(f, ": {}", parts.reason)?;
        }
        Ok(())
    }
}

/// Shows the same text as `Display`, so that `unwrap` and `{:?}` cannot show the text of the server.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {}
