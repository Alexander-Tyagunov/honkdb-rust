//! Sends one call: the check of its answer, the repetition of a read, and the meaning of each failure. `write.rs`
//! repeats a write.

use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustls::crypto::CryptoProvider;
use zeroize::Zeroizing;

use crate::address::{Address, Token};
use crate::conn::{Conn, Connector, Lease, Pool};
use crate::error::{Error, Kind};
use crate::files;
use crate::http::{Broken, Head, Place, RequestHead};
use crate::json::{self, Body};
use crate::key::WriteKey;
use crate::moment::{Clocks, Limit};
use crate::options::Options;
use crate::scan::{Clock, Excess};

const MAX_ERROR_BODY: usize = 64 << 10;
pub(crate) const MAX_ATTEMPTS: u32 = 3;
/// The server asks for 5 s. A wrong value must not hold the caller for long.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);
/// The server stops at 8 MiB for one row.
const MAX_LINE: usize = 9 << 20;
const FIRST_DELAY: Duration = Duration::from_millis(200);
/// With these codes, the contract says that a write saved nothing. A server can have newer codes, and one of them
/// could mean that the write is saved and only its result is missing, as [`ANSWER_UNAVAILABLE`] does.
const NOTHING_SAVED: &[&str] = &[
    "already_used",
    "backup_running",
    "broken_link",
    "busy",
    "check_failed",
    "content_exists",
    "cursor_expired",
    "disk_full",
    "forbidden",
    "id_exists",
    "invalid_input",
    "invalid_query",
    "invalid_request",
    "invalid_value",
    "key_reused",
    "method_not_allowed",
    "name_retired",
    "no_backup_dir",
    "no_content",
    "no_views",
    "not_allowed",
    "not_found",
    "not_unique",
    "note_exists",
    "owner_only",
    "query_timeout",
    "query_too_large",
    "rate_limited",
    "record_changed",
    "record_not_found",
    "request_timeout",
    "request_too_large",
    "required",
    "result_too_large",
    "role_in_use",
    "roles_can_use",
    "same_name",
    "too_many_renames",
    "unauthorized",
    "unknown_name",
    "write_too_large",
    "wrong_host",
    "wrong_signature",
];
/// An earlier try with the same key saved the write.
const ANSWER_UNAVAILABLE: &str = "saved_answer_unavailable";

pub(crate) const JSON: &str = "application/json";
/// One JSON value in each line.
pub(crate) const LINES: &str = "application/x-ndjson";

/// The header that joins an answer to its request.
const CHECK: &str = "honk-request-check";

/// One call, and what the client can do when it fails.
#[derive(Clone, Copy)]
pub(crate) struct Call<'a> {
    pub op: &'static str,
    pub method: &'static str,
    pub path: &'a str,
    /// Is `None` for a request without a body.
    pub body: Option<&'a [u8]>,
    /// The media type of the body, or an empty text.
    pub sends: &'a str,
    pub wants: &'static str,
    /// Is encoded already, or empty.
    pub file_name: &'a str,
    /// The hash of the file that the server must have now, or an empty text. The address says it too.
    pub expected_file: &'a str,
    /// The most bytes of the answer. An answer of [`LINES`] has a limit for each line instead.
    pub max: usize,
    pub limit: Duration,
    /// It changes nothing, so a lost answer is not an unknown outcome.
    pub is_read: bool,
    /// The client can send it again itself.
    pub can_repeat: bool,
    /// That the server is busy is the answer, and not a reason to send the call again.
    pub asks_if_busy: bool,
    /// It needs no token.
    pub is_public: bool,
    /// Makes a second try of a write safe. It is the same one for each try.
    pub key: Option<&'a WriteKey>,
}

/// A complete answer, or the first line of one with [`LINES`]. It holds its connection until the caller has accepted the body.
pub(crate) struct Answer<'a> {
    pub head: Head,
    pub body: Body,
    pub request_id: Option<String>,
    /// Give it back after the body was accepted. Its drop closes the connection.
    pub lease: Lease<'a>,
    /// Is `None` when the answer is complete.
    pub rest: Option<Rest>,
}

/// What comes after the first line of an answer.
pub(crate) struct Rest {
    place: Place,
    /// The next call can use the connection after a good end.
    can_reuse: bool,
    end: Instant,
}

/// The lines after the first one. The drop closes the connection.
pub(crate) struct Lines<'a> {
    op: &'static str,
    transport: &'a Transport,
    lease: Lease<'a>,
    rest: Rest,
}

impl Lines<'_> {
    /// Returns nothing after the last line, when the body ended correctly.
    pub fn next(&mut self) -> Result<Option<Body>, Error> {
        let line = match &mut self.lease.conn {
            Some(conn) => read_line(conn, &mut self.rest.place),
            None => Err(Broken::Closed.into()),
        };
        let line = line.map_err(|problem| self.transport.failure(self.op, problem).0)?;
        Ok(line.map(|bytes| Body { bytes, clock: Clock::until(self.rest.end), is_replayed: false }))
    }

    /// Keeps the connection for the next call. Do this only after a good end.
    pub fn finish(mut self) {
        if self.rest.can_reuse && self.lease.conn.as_mut().is_some_and(|conn| !conn.has_extra()) {
            self.lease.give_back();
        }
    }
}

pub(crate) struct Transport {
    /// The value of the header `Host`.
    host: String,
    token: Token,
    connector: Connector,
    pool: Pool,
    provider: Arc<CryptoProvider>,
    /// For the time limit of a call, and the age of a key and of an answer about keys.
    pub clocks: Clocks,
}

/// Tells when another try can help.
enum Again {
    Never,
    /// Another answer came. A second one of these would not be an accident.
    Once,
    After(Duration),
}

pub(crate) struct Failure {
    pub error: Error,
    again: Again,
    /// The request was sent, and no complete answer to it came, although there was time. Only then can a write
    /// with a key be sent again.
    pub is_lost: bool,
}

impl Failure {
    fn new(error: Error, again: Again) -> Self {
        Failure { error, again, is_lost: false }
    }
}

/// Why the client has no answer that it can use.
enum Problem {
    Broken(Broken),
    WrongCheck,
    /// An answer to an earlier request, or one answer too many.
    Late,
    /// The client refuses the answer for this reason.
    Refused(&'static str),
    /// The body has more than this many bytes.
    TooLarge(usize),
}

impl From<Broken> for Problem {
    fn from(broken: Broken) -> Self {
        Problem::Broken(broken)
    }
}

impl Transport {
    pub fn new(address: Address, token: Token, options: Options) -> Result<Self, Error> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        Ok(Transport {
            host: address.authority(),
            token,
            connector: Connector::new(address, &provider, options.roots, options.connect)?,
            pool: Pool::new(options.reuse),
            provider,
            clocks: Clocks::default(),
        })
    }

    /// Replaces the source of the random numbers, but not that of the TLS connections.
    #[cfg(test)]
    pub fn replace_random(&mut self, secure_random: &'static dyn rustls::crypto::SecureRandom) {
        let provider = CryptoProvider::clone(&self.provider);
        self.provider = Arc::new(CryptoProvider { secure_random, ..provider });
    }

    pub fn close_idle(&self) {
        self.pool.close_idle();
    }

    /// Sends a call, and sends a read again after a failure that can go away. One limit holds for all of it.
    pub fn send(&self, call: &Call<'_>) -> Result<Answer<'_>, Error> {
        self.send_until(call, self.start(call.limit))
    }

    /// Starts the time limit of a call.
    pub fn start(&self, most: Duration) -> Limit {
        Limit::new(self.clocks.now(), most)
    }

    /// Is [`Transport::send`] for a call that is a part of a longer one, whose limit holds. That of the call has no
    /// meaning.
    pub fn send_until(&self, call: &Call<'_>, limit: Limit) -> Result<Answer<'_>, Error> {
        let mut had_wrong_answer = false;
        let mut attempt = 1;
        loop {
            let failure = match self.once(call, limit, had_wrong_answer) {
                Ok(answer) => return Ok(answer),
                Err(failure) => failure,
            };
            let least = match failure.again {
                Again::After(least) => least,
                Again::Once if !had_wrong_answer => {
                    had_wrong_answer = true;
                    Duration::ZERO
                }
                Again::Once | Again::Never => return Err(failure.error),
            };
            if !call.can_repeat || attempt == MAX_ATTEMPTS || !self.wait(attempt, least, limit) {
                return Err(failure.error);
            }
            attempt += 1;
        }
    }

    /// Waits before the next attempt. It returns false at once when there is no time for that.
    pub fn wait(&self, attempt: u32, least: Duration, limit: Limit) -> bool {
        let delay = least + self.random_delay(attempt);
        let is_in_time = limit.left(self.clocks.now()) > delay;
        if is_in_time {
            thread::sleep(delay);
        }
        is_in_time
    }

    /// Many clients of one busy server must not come back at the same moment.
    fn random_delay(&self, attempt: u32) -> Duration {
        self.random_part(FIRST_DELAY * (1 << attempt))
    }

    /// Returns a random time from 0 to `most`.
    pub fn random_part(&self, most: Duration) -> Duration {
        let mut bytes = [0; 2];
        // Without a random number, the delay is only less good.
        let _ = self.provider.secure_random.fill(&mut bytes);
        most * u32::from(u16::from_le_bytes(bytes)) / u32::from(u16::MAX)
    }

    /// Makes the value that only the answer to this request has.
    fn new_check(&self) -> Option<String> {
        let mut bytes = [0; 16];
        self.provider.secure_random.fill(&mut bytes).ok()?;
        Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// Makes the key for one write, whose first try starts after this. Without a random number, nothing is sent.
    pub fn new_key(&self, op: &'static str, life: Duration) -> Result<WriteKey, Error> {
        let mut bytes = Zeroizing::new([0_u8; 16]);
        match self.provider.secure_random.fill(&mut *bytes) {
            Ok(()) => Ok(WriteKey::new(&bytes, life, self.clocks.now())),
            Err(_) => Err(no_random(op)),
        }
    }

    /// Sends a call one time. After a wrong or lost answer, it must be on a new connection.
    pub fn once(
        &self,
        call: &Call<'_>,
        limit: Limit,
        must_be_new: bool,
    ) -> Result<Answer<'_>, Failure> {
        let not_sent = |broken| {
            let (error, again) = self.failure(call.op, Problem::Broken(broken));
            Failure::new(error.not_sent(), again)
        };
        let Some(check) = self.new_check() else {
            return Err(Failure::new(no_random(call.op), Again::Never));
        };
        let head = self.head(call, &check).map_err(|error| Failure::new(error, Again::Never))?;
        let mut lease = self.pool.take(limit.end).map_err(|error| not_sent(Broken::Io(error)))?;
        let (mut conn, is_reused) = match lease.conn.take().filter(|_| !must_be_new) {
            Some(conn) => (conn, true),
            None => (self.connector.connect(limit.end).map_err(not_sent)?, false),
        };
        // The computer can sleep in each step before this one. So each try is checked here, and the next step sends.
        let now = self.clocks.now();
        let too_late = if limit.left(now).is_zero() {
            Some("the time is over")
        } else if must_be_new && call.key.is_some_and(|key| !key.can_repeat(now)) {
            Some("it is too late to send the write again")
        } else {
            None
        };
        if let Some(reason) = too_late {
            let error = Error::new(Kind::Timeout, call.op, reason).not_sent();
            return Err(Failure::new(error, Again::Never));
        }

        // From here on, the server can have a part of the request. So no failure says that nothing was sent,
        // also when the first byte failed.
        let sent = conn.send(limit.end, &head, call.body.unwrap_or_default());
        drop(head);
        let is_sent = sent.is_ok();
        // A server can refuse a request before it has read all of it. Its answer tells more than the failure.
        let mut has_check = false;
        let received = match (receive(call, &mut conn, &check, &mut has_check), sent) {
            (Err(Problem::Broken(Broken::Closed | Broken::Io(_))), Err(error)) => {
                Err(Problem::Broken(Broken::Io(error)))
            }
            (Ok((.., None)), _) if is_reused && conn.has_extra() => Err(Problem::Late),
            (received, _) => received,
        };
        let (head, body, request_id, place) = received.map_err(|problem| {
            let is_lost = match &problem {
                Problem::Broken(Broken::Closed) => true,
                Problem::Broken(Broken::Io(error)) => !is_timeout(error),
                // Without the check, it is perhaps not the answer to this request.
                _ => !has_check,
            };
            let (error, again) = self.failure(call.op, problem);
            Failure { error: if call.is_read { error } else { error.unknown() }, again, is_lost }
        })?;
        let can_reuse = is_sent && !head.is_last();
        let rest = place.map(|place| Rest { place, can_reuse, end: limit.end });
        if rest.is_some() || (can_reuse && !conn.has_extra()) {
            lease.conn = Some(conn);
        }
        // The server keeps an answer only for a key, so without one the header is wrong and counts for nothing.
        let is_replayed = call.key.is_some() && head.only("honk-replayed") == Some("yes");
        // The work on the answer has only the time that is left.
        let body = Body { bytes: body, clock: Clock::until(limit.end), is_replayed };
        let answer = Answer { head, body, request_id, lease, rest };
        if answer.head.status == 200 { Ok(answer) } else { Err(refused(call, answer)) }
    }

    /// Goes on with an answer after its first line.
    pub fn lines<'a>(&'a self, op: &'static str, lease: Lease<'a>, rest: Rest) -> Lines<'a> {
        Lines { op, transport: self, lease, rest }
    }

    fn head(&self, call: &Call<'_>, check: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
        let mut headers = vec![
            ("User-Agent", "honkdb-rust"),
            ("Accept", call.wants),
            ("Honk-Request-Check", check),
        ];
        if !call.sends.is_empty() {
            headers.push(("Content-Type", call.sends));
        }
        if let Some(key) = call.key {
            headers.push(("Idempotency-Key", key.secret()));
        }
        if !call.file_name.is_empty() {
            headers.push(("Honk-File-Name", call.file_name));
        }
        if !call.expected_file.is_empty() {
            headers.push(("Honk-File-Expected", call.expected_file));
        }
        RequestHead {
            method: call.method,
            path: call.path,
            host: &self.host,
            token: (!call.is_public).then_some(&self.token),
            headers: &headers,
            length: call.body.map(<[u8]>::len),
        }
        .write()
    }

    /// Makes the error for a missing or wrong answer.
    fn failure(&self, op: &'static str, problem: Problem) -> (Error, Again) {
        if matches!(problem, Problem::WrongCheck | Problem::Late) {
            // The other connections are perhaps wrong in the same way.
            self.close_idle();
        }
        let (kind, reason, again) = match problem {
            Problem::WrongCheck => {
                return (Error::wrong_check(op), Again::Once);
            }
            Problem::TooLarge(limit) => {
                let error = Error::too_large(op, Excess { what: "bytes", limit });
                return (error, Again::Never);
            }
            Problem::Late => (Kind::Connection, "an answer to another request came", Again::Once),
            Problem::Refused(reason) => (Kind::Protocol, reason, Again::Never),
            Problem::Broken(Broken::Malformed) => {
                (Kind::Protocol, "the answer does not have the form of the server", Again::Never)
            }
            Problem::Broken(Broken::TooLarge) => {
                (Kind::Protocol, "the answer is too large", Again::Never)
            }
            Problem::Broken(Broken::Closed) => {
                (Kind::Connection, "the connection failed", Again::After(Duration::ZERO))
            }
            Problem::Broken(Broken::Io(error)) => lost(&error),
        };
        (Error::new(kind, op, reason), again)
    }
}

fn no_random(op: &'static str) -> Error {
    Error::new(Kind::Connection, op, "the system gives no random numbers").not_sent()
}

/// The first kind is what some systems give for the limit of a socket.
fn is_timeout(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// The text of another library can have a part of the answer or of the certificate, so it is not used.
fn lost(error: &io::Error) -> (Kind, &'static str, Again) {
    use rustls::CertificateError::{NotValidForName, NotValidForNameContext};
    if let Some(error) = error.get_ref().and_then(|error| error.downcast_ref::<rustls::Error>()) {
        let reason = match error {
            rustls::Error::InvalidCertificate(NotValidForName | NotValidForNameContext { .. }) => {
                "the certificate of the server is for another name"
            }
            rustls::Error::InvalidCertificate(_) => "the certificate of the server is not valid",
            _ => "the TLS connection failed",
        };
        return (Kind::Connection, reason, Again::Never);
    }
    let again = Again::After(Duration::ZERO);
    match error.kind() {
        _ if is_timeout(error) => (Kind::Timeout, "there is no answer in time", again),
        io::ErrorKind::ConnectionRefused => {
            (Kind::Connection, "no server listens at the address", again)
        }
        _ => (Kind::Connection, "the connection failed", again),
    }
}

/// The head, the body, the request ID, and the place after the first line of an answer with [`LINES`].
type Received = (Head, Vec<u8>, Option<String>, Option<Place>);

/// Reads the complete answer to a request: its head, its body and its request ID. Of a good answer with [`LINES`], it
/// reads only the first line, and also returns the place after it.
///
/// The check comes first: before it, nothing of the answer has a meaning, not even its status. `has_check` tells
/// if the answer had the right one, also when the rest of it is wrong.
fn receive(
    call: &Call<'_>,
    conn: &mut Conn,
    check: &str,
    has_check: &mut bool,
) -> Result<Received, Problem> {
    let head = conn.read_head()?;
    if head.only(CHECK) != Some(check) {
        return Err(Problem::WrongCheck);
    }
    *has_check = true;
    let request_id = read_request_id(&head);
    if request_id.is_some() && request_id == conn.last_id {
        return Err(Problem::Late);
    }
    conn.last_id.clone_from(&request_id);
    if head.only("honk-api-version") != Some("1") {
        return Err(Problem::Refused("the answer does not come from the API of HonkDB"));
    }
    let max = match head.status {
        200 => {
            let kind = head.only("content-type").and_then(files::media_type);
            if kind.as_deref() != Some(call.wants) || head.has("content-encoding") {
                return Err(Problem::Refused("the answer is not one of a HonkDB server"));
            }
            call.max
        }
        400.. => MAX_ERROR_BODY,
        // Also a redirect: the client follows none.
        _ => return Err(Problem::Refused("the answer has a status that the server does not use")),
    };
    // An error with a wrong frame is no better than another answer with one.
    let length = head.length.ok_or(Problem::Refused("the answer has no length"))?;
    if head.status == 200 && call.wants == LINES {
        let mut place = Place::start(length);
        let line = read_line(conn, &mut place)?.ok_or(Broken::Malformed)?;
        return Ok((head, line, request_id, Some(place)));
    }
    let body = conn.read_body(length, max).map_err(|broken| match broken {
        Broken::TooLarge => Problem::TooLarge(max),
        broken => broken.into(),
    })?;
    Ok((head, body, request_id, None))
}

fn read_line(conn: &mut Conn, place: &mut Place) -> Result<Option<Vec<u8>>, Problem> {
    conn.read_line(place, MAX_LINE).map_err(|broken| match broken {
        Broken::TooLarge => Problem::TooLarge(MAX_LINE),
        broken => broken.into(),
    })
}

/// Returns nothing for a text of another form, because it can come into a log.
fn read_request_id(head: &Head) -> Option<String> {
    let is_id =
        |id: &&str| id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    head.only("honk-request-id").filter(is_id).map(str::to_owned)
}

/// Makes the error for a status from 400 on.
fn refused(call: &Call<'_>, answer: Answer<'_>) -> Failure {
    let status = answer.head.status;
    let finish = |error: Error| error.with_status(status, answer.request_id.clone());
    let mut error =
        finish(Error::new(kind_of(status), call.op, "the answer has no valid error of the API"));
    error.add_details(&answer.body);
    if json::wrong_names(&answer.body).is_some() || answer.body.clock.is_over() {
        // Its meaning is not clear, so it does not tell that a write saved nothing.
        let error = finish(Error::wrong_answer(call.op, &answer.body));
        let error = if call.is_read { error } else { error.unknown() };
        return Failure::new(error, Again::Never);
    }
    if status == 409 && error.code() == Some("record_changed") {
        error = error.record_changed();
    }
    if status == 409 && error.code() == Some("roles_can_use") {
        error = error.roles_can_use();
    }
    if status == 409 && error.code() == Some("note_exists") {
        error = error.note_exists();
    }
    // Without a key, no earlier try can be the one that the server means. Then it is a code without a clear meaning.
    if status == 409 && error.code() == Some(ANSWER_UNAVAILABLE) && call.key.is_some() {
        answer.lease.give_back();
        return Failure::new(error.saved_answer_unavailable(), Again::Never);
    }
    // Only an answer with a code that the client knows tells that a write saved nothing.
    let has_code = error.code().is_some();
    let saved_nothing = matches!(status, 400..=499 | 503 | 507)
        && error.code().is_some_and(|code| NOTHING_SAVED.contains(&code));
    if has_code {
        answer.lease.give_back();
    }
    if !call.is_read && !saved_nothing {
        let error = if has_code { error.not_clear() } else { error.unknown() };
        return Failure::new(error, Again::Never);
    }
    let seconds =
        answer.head.only("retry-after").filter(|text| text.bytes().all(|c| c.is_ascii_digit()));
    let again = match (status, seconds.and_then(|text| text.parse().ok())) {
        (429 | 503, Some(seconds)) if has_code && !call.asks_if_busy => {
            Again::After(Duration::from_secs(seconds).min(MAX_RETRY_AFTER))
        }
        _ => Again::Never,
    };
    Failure::new(error, again)
}

fn kind_of(status: u16) -> Kind {
    match status {
        401 | 403 => Kind::Auth,
        408 => Kind::Timeout,
        429 | 503 => Kind::Busy,
        500.. => Kind::Server,
        _ => Kind::Request,
    }
}

#[cfg(test)]
mod tests {
    use rustls::crypto::{GetRandomFailed, SecureRandom};

    use super::*;

    #[derive(Debug)]
    struct NoRandom;

    impl SecureRandom for NoRandom {
        fn fill(&self, _: &mut [u8]) -> Result<(), GetRandomFailed> {
            Err(GetRandomFailed)
        }
    }

    /// `conformance/SOURCE` tells the commit of this list. The contract says that only a 500 can have saved a write,
    /// and that one other code always means that it is saved.
    #[test]
    fn the_client_knows_each_code_of_the_contract_and_no_other_one() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/conformance/openapi.yaml");
        let contract = std::fs::read_to_string(path).unwrap();
        let (_, lines) = contract.split_once(" x-known-codes:\n").unwrap();
        let mut wanted = Vec::new();
        for line in lines.lines().take_while(|line| line.trim_start().starts_with('"')) {
            let (status, codes) = line.trim().split_once(": [").unwrap();
            let codes = codes.trim_end_matches(']').split(", ");
            if status == "\"500\"" {
                assert!(codes.eq(["internal"]));
            } else {
                wanted.extend(codes);
            }
        }
        let count = wanted.len();
        wanted.retain(|code| *code != ANSWER_UNAVAILABLE);
        assert_eq!(wanted.len(), count - 1);
        wanted.sort_unstable();
        assert_eq!(NOTHING_SAVED, wanted);
    }

    #[test]
    fn a_key_needs_random_numbers() {
        let address = Address::parse("http://127.0.0.1:1").unwrap();
        let token = Token::new("test-only-token").unwrap();
        let mut transport = Transport::new(address, token, Options::new()).unwrap();
        let life = Duration::from_secs(3600);
        assert!(transport.new_key("write", life).is_ok());
        transport.replace_random(&NoRandom);
        let error = transport.new_key("write", life).err().unwrap();
        assert_eq!(error.kind(), Kind::Connection);
        assert!(error.to_string().ends_with("nothing was sent"), "{error}");
    }
}
