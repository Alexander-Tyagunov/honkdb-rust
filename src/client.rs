//! The calls of the API.

use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::address::{Address, Token};
use crate::answer::{
    self, Backup, DryRunResult, History, HistoryRequest, QueryResult, WriteResult,
};
use crate::error::{Error, Kind};
use crate::files::{self, File, FilePlace, NewFile};
use crate::json::Body;
use crate::options::{self, Options};
use crate::request::{self, Change, Query, WriteOptions};
use crate::transport::{Answer, Call, JSON, Transport};
use crate::write::Support;

/// The server stops at 16 MiB.
const MAX_ANSWER: usize = 17 << 20;
const MAX_FILE: usize = 25 << 20;
const MAX_STATUS: usize = 1 << 10;
const TEXT: &str = "text/plain";
const BYTES: &str = "application/octet-stream";

/// Talks to one server.
///
/// Make one client and use it for the life of the program. Several threads can use it at the same time. A clone
/// uses the same connections.
#[derive(Clone)]
pub struct Client {
    pub(crate) transport: Arc<Transport>,
    pub(crate) call: Duration,
    file: Duration,
    pub(crate) has_write_keys: bool,
    /// All clones have the same server, so they share its answer.
    support: Arc<Mutex<Support>>,
}

impl Client {
    /// Makes a client with the usual settings. It does not connect yet.
    ///
    /// The address is `https://HOST[:PORT]`, or `http://` with `127.0.0.1`, `[::1]` or `localhost`. The client
    /// connects to `localhost` as `127.0.0.1`, never `::1`.
    pub fn new(address: &str, token: &str) -> Result<Self, Error> {
        Self::with_options(address, token, Options::new())
    }

    /// Makes a client with other settings.
    pub fn with_options(address: &str, token: &str, options: Options) -> Result<Self, Error> {
        let (address, token) = (Address::parse(address)?, Token::new(token)?);
        let (call, file) = (options.call, options.file);
        let has_write_keys = options.write_keys;
        let transport = Arc::new(Transport::new(address, token, options)?);
        Ok(Client { transport, call, file, has_write_keys, support: Arc::default() })
    }

    /// Returns a client with the same connections and another time for each call, for example a shorter one.
    pub fn with_timeout(&self, time: Duration) -> Result<Self, Error> {
        let time = options::more_than_zero(time)?;
        Ok(Client { call: time, file: time, ..self.clone() })
    }

    /// Closes the connections that no call uses. The drop of the last clone does this too.
    pub fn close(&self) {
        self.transport.close_idle();
    }

    /// Returns the collections and their fields as text for people and agents.
    pub fn describe(&self) -> Result<String, Error> {
        let call = Call { can_repeat: true, ..self.get("describe", "/v1/describe") };
        self.read(&call, self.transport.send(&call)?, |body, _| {
            std::str::from_utf8(&body.bytes).ok().map(str::to_owned)
        })
    }

    /// Runs a query.
    pub fn query(&self, query: &Query) -> Result<QueryResult, Error> {
        let body = query.body()?;
        let call =
            Call { is_read: true, can_repeat: true, ..self.post("query", "/v1/query", &body) };
        self.read(&call, self.transport.send(&call)?, answer::read_query)
    }

    /// Saves all changes, or none of them. It returns when they are on the disk.
    ///
    /// An update without [`Change::expected`] replaces the values, also when somebody else changed them a
    /// moment ago. [`Client::edit`] does not.
    pub fn write(&self, changes: &[Change], options: &WriteOptions) -> Result<WriteResult, Error> {
        let limit = self.transport.start(self.call);
        let body = request::write_body(changes, options, false)?;
        self.save("write", &body, changes.len(), limit)
    }

    /// Checks the changes and shows what they would do. It saves nothing.
    pub fn dry_run(
        &self,
        changes: &[Change],
        options: &WriteOptions,
    ) -> Result<DryRunResult, Error> {
        let body = request::write_body(changes, options, true)?;
        let call = Call { is_read: true, ..self.post("dry run", "/v1/write", &body) };
        let answer = self.transport.send(&call)?;
        if !answer::is_dry_run(&answer.body) {
            let error = Error::wrong_answer(call.op, &answer.body);
            return Err(if error.kind() == Kind::Timeout { error } else { error.unknown() });
        }
        self.read(&call, answer, answer::read_dry_run)
    }

    /// Shows who changed what. It needs a token with the role `write`.
    pub fn history(&self, part: &HistoryRequest) -> Result<History, Error> {
        let body = request::history_body(part)?;
        let call =
            Call { is_read: true, can_repeat: true, ..self.post("history", "/v1/history", &body) };
        self.read(&call, self.transport.send(&call)?, |body, id| {
            answer::read_history(body, id, part)
        })
    }

    /// Saves a file in a record that exists. It returns the number of the change in the history. As in
    /// [`WriteResult::change`], `None` does not mean that the file is not saved.
    pub fn upload_file(&self, place: &FilePlace, file: &NewFile) -> Result<Option<i64>, Error> {
        let path = place.path()?;
        file.check_name()?;
        if file.content.len() > MAX_FILE {
            return Err(Error::refuse("a file can have at most 25 MiB"));
        }
        // The server takes the type from the name when it gets this one.
        let sends = file.media_type.as_deref().unwrap_or(BYTES);
        if files::media_type(sends).is_none() {
            return Err(Error::refuse("the media type is not valid"));
        }
        let call = Call {
            method: "PUT",
            body: Some(&file.content),
            sends,
            file_name: &files::percent_encode(&file.name),
            limit: self.file,
            ..self.post("upload", &path, "")
        };
        self.read(&call, self.transport.send(&call)?, |body, _| answer::read_upload(body))
    }

    /// Returns the file of a record in memory. It saves nothing: choose the path yourself, and do not make it
    /// from [`File::name`], which comes from the person who saved the file.
    pub fn download_file(&self, place: &FilePlace) -> Result<File, Error> {
        let path = place.path()?;
        let answer = self.transport.send(&Call {
            wants: BYTES,
            max: MAX_FILE,
            limit: self.file,
            can_repeat: true,
            ..self.get("download", &path)
        })?;
        let name = answer.head.only("content-disposition").and_then(files::download_name);
        let name =
            name.ok_or_else(|| Error::protocol("download", "the answer has no valid file name"))?;
        answer.lease.give_back();
        Ok(File { name, content: answer.body.bytes, request_id: answer.request_id })
    }

    /// Makes a complete copy on the server. It needs a token with the role `admin`.
    pub fn backup(&self) -> Result<Backup, Error> {
        let call = Call { sends: "", ..self.post("backup", "/v1/backup", "") };
        self.read(&call, self.transport.send(&call)?, answer::read_backup)
    }

    /// Succeeds while the server runs. It does not send the token.
    pub fn health(&self) -> Result<(), Error> {
        let call = Call {
            max: MAX_STATUS,
            can_repeat: true,
            is_public: true,
            ..self.get("health", "/healthz")
        };
        self.transport.send(&call).map(|answer| answer.lease.give_back())
    }

    /// Returns true when the server can answer queries. It does not send the token. "Not ready" is an answer, so
    /// the client does not wait for a busy server here.
    pub fn ready(&self) -> Result<bool, Error> {
        let call = Call {
            max: MAX_STATUS,
            can_repeat: true,
            asks_if_busy: true,
            is_public: true,
            ..self.get("ready", "/readyz")
        };
        match self.transport.send(&call) {
            Ok(answer) => {
                answer.lease.give_back();
                Ok(true)
            }
            Err(error) if error.kind() == Kind::Busy => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// A panic cannot leave the answer half changed, so it stays usable.
    pub(crate) fn support(&self) -> MutexGuard<'_, Support> {
        self.support.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the body of an answer. After a write was sent, a defect in the reader must not hide that the
    /// changes can be saved, so a panic is an error too. This is also so when the time ends in the reader. Only
    /// an answer that was accepted keeps its connection.
    pub(crate) fn read<T>(
        &self,
        call: &Call<'_>,
        answer: Answer<'_>,
        read: impl FnOnce(&Body, Option<String>) -> Option<T>,
    ) -> Result<T, Error> {
        let Answer { body, request_id, lease, .. } = answer;
        let result = panic::catch_unwind(AssertUnwindSafe(|| read(&body, request_id)));
        let error = match result {
            Ok(Some(value)) => {
                lease.give_back();
                return Ok(value);
            }
            Ok(None) => Error::wrong_answer(call.op, &body),
            Err(_) => Error::protocol(call.op, "the client failed with the answer"),
        };
        Err(if call.is_read { error } else { error.unknown() })
    }

    /// A read without a body, whose answer is a text.
    pub(crate) fn get<'a>(&self, op: &'static str, path: &'a str) -> Call<'a> {
        Call {
            op,
            method: "GET",
            path,
            body: None,
            sends: "",
            wants: TEXT,
            file_name: "",
            max: MAX_ANSWER,
            limit: self.call,
            is_read: true,
            can_repeat: false,
            asks_if_busy: false,
            is_public: false,
            key: None,
        }
    }

    /// A write with JSON, whose answer is JSON.
    pub(crate) fn post<'a>(&self, op: &'static str, path: &'a str, body: &'a str) -> Call<'a> {
        let body = Some(body.as_bytes());
        Call {
            method: "POST",
            body,
            sends: JSON,
            wants: JSON,
            is_read: false,
            ..self.get(op, path)
        }
    }
}

/// Shows neither the address nor the token.
impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Client")
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};

    use super::*;

    /// Answers one request without a body. The thread returns 0 when the client closes the connection, and it
    /// fails when the connection stays open.
    fn answer_one(kind: &'static str, body: String) -> (Client, JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                tcp.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            let check = head.lines().find(|line| line.starts_with("Lobster-Request-Check: "));
            let answer = format!(
                "HTTP/1.1 200 OK\r\n{}\r\nLobster-Api-Version: 1\r\nContent-Type: {kind}\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                check.unwrap(),
                body.len()
            );
            tcp.write_all(answer.as_bytes()).unwrap();
            tcp.read(&mut [0]).unwrap()
        });
        (Client::new(&url, "test-only-token").unwrap(), server)
    }

    #[test]
    fn the_time_of_a_call_also_ends_in_the_reader() {
        // The answer comes in time, and the reader starts when the time is over.
        let limit = Duration::from_secs(3);
        let (open, close) = ("[".repeat(120), "]".repeat(120));
        let values = "{\"a\":1},".repeat(200_000);
        let text = format!(
            r#"{{"committed":true,"inserted_ids":[],"change":7,"new":{open}{values}1{close}}}"#
        );
        for (is_read, kind) in [(true, Kind::Timeout), (false, Kind::UnknownOutcome)] {
            let (db, server) = answer_one(JSON, text.clone());
            let call = Call { is_read, limit, wants: JSON, ..db.get("test", "/v1/test") };
            let answer = db.transport.send(&call).unwrap();
            let error = db
                .read(&call, answer, |body, id| {
                    thread::sleep(limit);
                    answer::read_write(body, id, 1)
                })
                .unwrap_err();
            assert_eq!((error.kind(), error.code()), (kind, None));
            assert_eq!(server.join().unwrap(), 0, "the connection is closed");
        }

        let (db, server) = answer_one(JSON, text);
        let limit = Duration::from_secs(600);
        let call = Call { limit, wants: JSON, ..db.get("test", "/v1/test") };
        let answer = db.transport.send(&call).unwrap();
        let saved = db.read(&call, answer, |body, id| answer::read_write(body, id, 1)).unwrap();
        assert_eq!(saved.change, Some(7), "the same answer is good when there is time");
        drop(db);
        assert_eq!(server.join().unwrap(), 0);
    }

    #[test]
    fn a_refusal_or_a_panic_of_the_reader_closes_the_connection() {
        type Reader = fn(&Body, Option<String>) -> Option<()>;
        let readers: [Reader; 2] = [|_, _| None, |_, _| panic!("a defect in the reader")];
        for reader in readers {
            let (db, server) = answer_one(TEXT, "ok".to_owned());
            let call = Call { is_read: false, ..db.get("test", "/readyz") };
            let answer = db.transport.send(&call).unwrap();
            let error = db.read(&call, answer, reader).unwrap_err();
            assert_eq!(error.kind(), Kind::UnknownOutcome);
            assert_eq!(
                server.join().unwrap(),
                0,
                "the connection is closed while the client lives"
            );
        }
    }
}
