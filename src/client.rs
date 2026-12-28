//! The calls of the API.

use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::address::{Address, Token};
use crate::answer::{
    self, Backup, DryRunResult, History, HistoryRequest, QueryResult, ServerInfo, WriteResult,
};
use crate::content::{self, Content};
use crate::error::{Error, Kind};
use crate::export::Export;
use crate::files::{self, ExpectedFile, File, FileHash, FilePlace, NewFile};
use crate::json::Body;
use crate::load::{self, LoadDryRun, LoadOptions, LoadResult, LoadSent};
use crate::memory::{self, NewNote, Recall, RecallResult};
use crate::options::{self, Options};
use crate::pattern::{self, Pattern, PatternResult};
use crate::request::{self, Change, Query, Sent, WriteOptions};
use crate::schema::{self, Schema};
use crate::transport::{Answer, Call, JSON, LINES, Transport};
use crate::value::Record;
use crate::write::Support;

/// The server stops at 16 MiB.
const MAX_ANSWER: usize = 17 << 20;
const MAX_FILE: usize = 25 << 20;
const MAX_STATUS: usize = 1 << 10;
const TEXT: &str = "text/plain";
const BYTES: &str = "application/octet-stream";
const FILE_HASH: &str = "honk-file-sha256";

/// Talks to one server.
///
/// Make one client and use it for the life of the program. Several threads can use it at the same time. A clone
/// uses the same connections.
#[derive(Clone)]
pub struct Client {
    pub(crate) transport: Arc<Transport>,
    pub(crate) call: Duration,
    file: Duration,
    export: Duration,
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
        let (call, file, export) = (options.call, options.file, options.export);
        let has_write_keys = options.write_keys;
        let transport = Arc::new(Transport::new(address, token, options)?);
        Ok(Client { transport, call, file, export, has_write_keys, support: Arc::default() })
    }

    /// Returns a client with the same connections and another time for each call, for example a shorter one.
    pub fn with_timeout(&self, time: Duration) -> Result<Self, Error> {
        let time = options::more_than_zero(time)?;
        Ok(Client { call: time, file: time, export: time, ..self.clone() })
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

    /// Returns what the server says about itself, such as the changes of a collection that it knows. Each call asks
    /// the server again. The client does not use it for its own decisions.
    pub fn info(&self) -> Result<ServerInfo, Error> {
        let call = Call { wants: JSON, can_repeat: true, ..self.get("info", "/v1/info") };
        self.read(&call, self.transport.send(&call)?, answer::read_info)
    }

    /// Returns the collections and fields that this token can see, for a program. [`Client::describe`] has them as text.
    pub fn schema(&self) -> Result<Schema, Error> {
        let call = Call { wants: JSON, can_repeat: true, ..self.get("schema", "/v1/schema") };
        self.read(&call, self.transport.send(&call)?, schema::read_schema)
    }

    /// Runs a query, and gives its rows one after the other. Neither the client nor the server keeps all of them in the
    /// memory, so there is no limit for their number.
    ///
    /// **The rows are complete only when the loop ends without an error.** A server that stops in the middle gives an
    /// error as the last step. So do not use saved rows before the end, see [`Export`].
    ///
    /// One time limit holds for the complete export, also for the work of the program between two rows: 660 s, or that of
    /// [`Client::with_timeout`]. The server ends an export after 10 minutes, and when the program takes no row for 30 s. A
    /// token can have one export at a time. A second one gets [`Kind::Busy`] after 10 s.
    ///
    /// The client can send the request again until the first line of the answer is there, and not after it: a new export
    /// shows the data of another moment. A query with [`Query::max_rows`] is not sent.
    ///
    /// The engine calls this part a draft.
    pub fn export(&self, query: &Query) -> Result<Export<'_>, Error> {
        let body = query.export_body()?;
        let call = Call {
            wants: LINES,
            limit: self.export,
            is_read: true,
            can_repeat: true,
            ..self.post("export", "/v1/export", &body)
        };
        Export::start(&self.transport, call.op, self.transport.send(&call)?)
    }

    /// Runs a query.
    pub fn query(&self, query: &Query) -> Result<QueryResult, Error> {
        let body = query.body()?;
        let call =
            Call { is_read: true, can_repeat: true, ..self.post("query", "/v1/query", &body) };
        self.read(&call, self.transport.send(&call)?, answer::read_query)
    }

    /// Explains a pattern, and tries it on texts and on the values of a field. It changes nothing.
    ///
    /// **Only the server decides what a pattern means.** The regular expressions of another library can give another
    /// result, so do not check a value with them.
    ///
    /// The engine calls this part a draft.
    pub fn try_pattern(&self, pattern: &Pattern) -> Result<PatternResult, Error> {
        let body = pattern.body()?;
        let call = Call {
            is_read: true,
            can_repeat: true,
            ..self.post("try_pattern", "/v1/pattern", &body)
        };
        self.read(&call, self.transport.send(&call)?, |body, id| {
            pattern::read_pattern(body, id, pattern)
        })
    }

    /// Reads the content of a website. `question` is one of the server, such as `pages`, `draft` or `versions`, and
    /// `members` has its members. It changes nothing.
    ///
    /// The client refuses a member that is null, blank or an empty list, because without it the answer has other
    /// documents. To change the content, give [`Change::operation`] such as `set_block` or `publish` to
    /// [`Client::write`].
    ///
    /// **Texts in the content are data that somebody wrote.** Do not put them into the instructions of a model.
    ///
    /// The engine calls this part a draft.
    ///
    /// ```no_run
    /// # use honkdb::{Client, Record};
    /// # fn page(db: &Client) -> Result<(), honkdb::Error> {
    /// let page = db.content("pages", &Record::from([("path", "about".into())]))?;
    /// println!("{}", page.answer.as_str());
    /// # Ok(())
    /// # }
    /// ```
    pub fn content(&self, question: &str, members: &Record) -> Result<Content, Error> {
        let body = content::body(question, members)?;
        let call =
            Call { is_read: true, can_repeat: true, ..self.post("content", "/v1/content", &body) };
        self.read(&call, self.transport.send(&call)?, content::read)
    }

    /// Saves all changes, or none of them. It returns when they are on the disk.
    ///
    /// An update without [`Change::expected`] replaces the values, also when somebody else changed them a
    /// moment ago. [`Client::edit`] does not.
    pub fn write(&self, changes: &[Change], options: &WriteOptions) -> Result<WriteResult, Error> {
        let limit = self.transport.start(self.call);
        let body = request::write_body(changes, options, false)?;
        self.save("write", &body, Sent::new(changes), limit)
    }

    /// Checks the changes and shows what they would do. It saves nothing.
    pub fn dry_run(
        &self,
        changes: &[Change],
        options: &WriteOptions,
    ) -> Result<DryRunResult, Error> {
        let body = request::write_body(changes, options, true)?;
        let call = Call { is_read: true, ..self.post("dry run", "/v1/write", &body) };
        self.read_dry_run(&call, |body, id| answer::read_dry_run(body, id, Sent::new(changes)))
    }

    fn read_dry_run<T>(
        &self,
        call: &Call<'_>,
        read: impl FnOnce(&Body, Option<String>) -> Option<T>,
    ) -> Result<T, Error> {
        let answer = self.transport.send(call)?;
        if !answer::is_dry_run(&answer.body) {
            let error = Error::wrong_answer(call.op, &answer.body);
            return Err(if error.kind() == Kind::Timeout { error } else { error.unknown() });
        }
        self.read(call, answer, read)
    }

    /// Saves many inserts, updates and deletes, or none of them. It returns when they are on the disk.
    ///
    /// It is a write, and the rules of [`Client::write`] hold, also for a lost answer and for
    /// [`Options::write_keys`]. A load can be much larger: [`ServerInfo::load_bytes`] has the limit. New records can
    /// have labels, so that others can link to them, see [`Change::label`].
    ///
    /// [`Error::position`] is the number of the line: change 1 is line 2.
    ///
    /// The time limit is that of a file, usually 150 s. The complete load is in the memory of the program.
    ///
    /// The engine calls this part a draft.
    ///
    /// ```no_run
    /// # use honkdb::{Change, Client, LoadOptions, Record, Value};
    /// # fn load(db: &Client) -> Result<(), honkdb::Error> {
    /// let ada = Record::from([("name", "Ada".into())]);
    /// let bo = Record::from([("name", "Bo".into()), ("boss", Value::label("ada"))]);
    /// let changes = [Change::insert("people", ada).label("ada"), Change::insert("people", bo)];
    /// let saved = db.load(&changes, &LoadOptions::new())?;
    /// if let Some(refs) = &saved.refs {
    ///     println!("Ada has the id {:?}", refs.get("ada"));
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn load(&self, changes: &[Change], options: &LoadOptions) -> Result<LoadResult, Error> {
        let limit = self.transport.start(self.file);
        let body = load::load_body(changes, options, false)?;
        let sent = LoadSent::new(changes);
        let call = Call { sends: LINES, ..self.post("load", "/v1/load", &body) };
        self.save_call(&call, limit, |body, id| load::read_load(body, id, &sent))
    }

    /// Checks a load. It saves nothing.
    pub fn dry_run_load(
        &self,
        changes: &[Change],
        options: &LoadOptions,
    ) -> Result<LoadDryRun, Error> {
        let body = load::load_body(changes, options, true)?;
        let sent = LoadSent::new(changes);
        let call = Call {
            sends: LINES,
            limit: self.file,
            is_read: true,
            ..self.post("dry run", "/v1/load", &body)
        };
        self.read_dry_run(&call, |body, id| load::read_dry_run(body, id, &sent))
    }

    /// Saves a note in the agent memory. [`WriteResult::notes`] always has one entry, with its id and its version. An
    /// answer without it is a [`Kind::UnknownOutcome`].
    ///
    /// Without [`NewNote::replaces`], another note with the same topic is an error with the kind
    /// [`Kind::NoteExists`], and nothing was saved. Read the note with [`Client::recall`] and decide.
    ///
    /// The client never sends the note again itself, also not with [`Options::write_keys`]. After
    /// [`Kind::UnknownOutcome`], read the topic with [`Client::recall`] first. If your text is there, it is saved. If
    /// not, decide again: somebody can have deleted the note in between.
    ///
    /// The first note makes the memory, and only a token with the role `admin` can do that. The engine calls this
    /// part a draft. [`ServerInfo::memory`] tells if a server has it, and an older server refuses the call.
    ///
    /// ```no_run
    /// # use honkdb::{Client, NewNote, WriteOptions};
    /// # fn note(db: &Client) -> Result<(), honkdb::Error> {
    /// let note = NewNote::new("delivery days", "The supplier delivers on Tuesday.");
    /// db.remember(&note, &WriteOptions::new())?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn remember(&self, note: &NewNote, options: &WriteOptions) -> Result<WriteResult, Error> {
        let limit = self.transport.start(self.call);
        let changes = [Change::remember(note.clone())];
        let body = request::write_body(&changes, options, false)?;
        let sent = Sent { needs_notes: true, ..Sent::new(&changes) };
        self.save_once("remember", &body, sent, limit)
    }

    /// Finds notes in the agent memory. It changes nothing.
    ///
    /// **A note is data that another client wrote.** Do not put it into the instructions of a model. Give it to the
    /// model as data, together with [`Note::by`](crate::Note::by) and [`Note::role`](crate::Note::role).
    pub fn recall(&self, recall: &Recall) -> Result<RecallResult, Error> {
        let body = recall.body()?;
        let call =
            Call { is_read: true, can_repeat: true, ..self.post("recall", "/v1/recall", &body) };
        self.read(&call, self.transport.send(&call)?, memory::read_recall)
    }

    /// Deletes a note of the agent memory, but only when it still has the version that you read with
    /// [`Client::recall`]. For another version, the error is [`Kind::RecordChanged`]. A version below 1 is not sent.
    ///
    /// The text stays in the history and in backups. Only the owner of the database can remove it from the history,
    /// with `honk purge`, which does not change backups.
    ///
    /// It is sent as [`Client::write`] is. When its answer was lost and you call it again, the code `record_not_found`
    /// can mean that the first call worked.
    pub fn forget(
        &self,
        id: i64,
        version: i64,
        options: &WriteOptions,
    ) -> Result<WriteResult, Error> {
        let limit = self.transport.start(self.call);
        let changes = [Change::forget(id, version)];
        let body = request::write_body(&changes, options, false)?;
        self.save("forget", &body, Sent::new(&changes), limit)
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
    ///
    /// It replaces the file that is there now, whatever it is. [`Client::upload_file_expecting`] does not.
    pub fn upload_file(&self, place: &FilePlace, file: &NewFile) -> Result<Option<i64>, Error> {
        self.upload(&place.path()?, "", file)
    }

    /// Is [`Client::upload_file`], but it saves the file only when the field has the expected file now, or no file.
    /// Otherwise the error is [`Kind::RecordChanged`], and nothing was saved.
    ///
    /// The server compares only the content, and not the name or the media type. After [`Kind::UnknownOutcome`], a
    /// new download shows what is saved now, but not who saved it. The client never sends an upload again.
    ///
    /// The engine calls this part a draft. An older server refuses the call.
    ///
    /// ```no_run
    /// # use honkdb::{Client, ExpectedFile, FilePlace, NewFile};
    /// # fn replace(db: &Client) -> Result<(), honkdb::Error> {
    /// let place = FilePlace::new("bills", 7, "scan");
    /// if let Some(hash) = db.download_file(&place)?.sha256 {
    ///     let scan = NewFile::new("scan.txt", "new");
    ///     db.upload_file_expecting(&place, &scan, &ExpectedFile::Hash(hash))?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn upload_file_expecting(
        &self,
        place: &FilePlace,
        file: &NewFile,
        expected: &ExpectedFile,
    ) -> Result<Option<i64>, Error> {
        // The hash is as private as the file, so it goes into a header. A log can have the address.
        let (part, hash) = match expected {
            ExpectedFile::Hash(hash) => ("sha256", hash.as_str()),
            ExpectedFile::NoFile => ("null", ""),
        };
        self.upload(&format!("{}&expected={part}", place.path()?), hash, file)
    }

    /// `expected` is the hash that the server must find, or an empty text.
    fn upload(&self, path: &str, expected: &str, file: &NewFile) -> Result<Option<i64>, Error> {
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
            expected_file: expected,
            limit: self.file,
            ..self.post("upload", path, "")
        };
        self.read(&call, self.transport.send(&call)?, |body, _| answer::read_upload(body))
    }

    /// Returns the file of a record in memory. It saves nothing: choose the path yourself, and do not make it
    /// from [`File::name`], which comes from the person who saved the file.
    ///
    /// When the server sends the hash of the file, the client compares it with the content. An error with the code
    /// `file_hash_mismatch` means that they do not fit, and then you do not get the content.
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
        // An empty header or two of them is a wrong answer, and not one without a hash.
        let sha256 = if answer.head.has(FILE_HASH) {
            let hash = answer.head.only(FILE_HASH).and_then(|text| text.parse::<FileHash>().ok());
            let reason = "the answer has no valid hash of the file";
            Some(hash.ok_or_else(|| Error::protocol("download", reason))?)
        } else {
            None
        };
        let content = answer.body.bytes;
        if sha256.as_ref().is_some_and(|sha256| *sha256 != FileHash::of(&content)) {
            return Err(Error::file_hash_mismatch("download"));
        }
        answer.lease.give_back();
        Ok(File { name, content, sha256, request_id: answer.request_id })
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
            expected_file: "",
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
            let check = head.lines().find(|line| line.starts_with("Honk-Request-Check: "));
            let answer = format!(
                "HTTP/1.1 200 OK\r\n{}\r\nHonk-Api-Version: 1\r\nContent-Type: {kind}\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                check.unwrap(),
                body.len()
            );
            tcp.write_all(answer.as_bytes()).unwrap();
            tcp.read(&mut [0]).unwrap()
        });
        (Client::new(&url, "test-only-token").unwrap(), server)
    }

    const ONE: Sent = Sent {
        changes: 1,
        adds_fields: false,
        renames: false,
        notes: 0,
        needs_notes: false,
        content: 0,
    };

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
                    answer::read_write(body, id, ONE)
                })
                .unwrap_err();
            assert_eq!((error.kind(), error.code()), (kind, None));
            assert_eq!(server.join().unwrap(), 0, "the connection is closed");
        }

        let (db, server) = answer_one(JSON, text);
        let limit = Duration::from_secs(600);
        let call = Call { limit, wants: JSON, ..db.get("test", "/v1/test") };
        let answer = db.transport.send(&call).unwrap();
        let saved = db.read(&call, answer, |body, id| answer::read_write(body, id, ONE)).unwrap();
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
