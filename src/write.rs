//! Sends one write, and sends it again with the same key when its answer was lost.

use std::time::Duration;

use crate::answer::{self, WriteResult};
use crate::client::Client;
use crate::error::{Error, Kind};
use crate::json::Body;
use crate::key::WriteKey;
use crate::moment::{Limit, Moment};
use crate::request::Sent;
use crate::transport::{Call, JSON, MAX_ATTEMPTS};

/// How long the client uses an answer of the server about keys.
const SUPPORT_TIME: Duration = Duration::from_secs(600);

/// When the client asked about keys, and what the server said: the time that a key lives, or nothing for "no keys".
pub(crate) type Support = Option<(Moment, Option<Duration>)>;

impl Client {
    /// Saves the changes in `body`. All tries send exactly these bytes, and `limit` holds for all of the work.
    pub(crate) fn save(
        &self,
        op: &'static str,
        body: &str,
        sent: Sent,
        limit: Limit,
    ) -> Result<WriteResult, Error> {
        let call = self.post(op, "/v1/write", body);
        self.save_call(&call, limit, |body, id| answer::read_write(body, id, sent))
    }

    /// Is [`Client::save`] for any write with JSON.
    pub(crate) fn save_call<T>(
        &self,
        call: &Call<'_>,
        limit: Limit,
        read: impl Fn(&Body, Option<String>) -> Option<T>,
    ) -> Result<T, Error> {
        let life = if self.has_write_keys { self.key_life(call.op, limit)? } else { None };
        let Some(life) = life else {
            return self.try_save(call, limit, false, &read).map_err(|(error, _)| error);
        };
        let mut key = self.transport.new_key(call.op, life)?;
        let first = match self.try_save(&call.with_key(&key), limit, false, &read) {
            Ok(saved) => return Ok(saved),
            Err((error, false)) => return Err(error),
            Err((error, true)) => error,
        };
        // Only a good answer, or the one that the write is saved, tells more than the first error. Each other one is
        // about its own try, and says nothing about the first one, which can be saved.
        for attempt in 1..MAX_ATTEMPTS {
            if !self.transport.wait(attempt, Duration::ZERO, limit) {
                break;
            }
            // The server can be another version now. `instance` has no meaning here: it changes with each start,
            // and the keys are in the file.
            let Ok(Some(life)) = self.ask_key_life(call.op, limit) else { break };
            key.shorten(life);
            match self.try_save(&call.with_key(&key), limit, true, &read) {
                Ok(saved) => return Ok(saved),
                Err((error, _)) if error.kind() == Kind::SavedAnswerUnavailable => {
                    return Err(error);
                }
                Err((_, true)) => {}
                Err((_, false)) => break,
            }
        }
        Err(first)
    }

    /// Is [`Client::save`] without a key, also with the option for keys. It never sends the write again.
    pub(crate) fn save_once(
        &self,
        op: &'static str,
        body: &str,
        sent: Sent,
        limit: Limit,
    ) -> Result<WriteResult, Error> {
        let call = self.post(op, "/v1/write", body);
        let read = |body: &Body, id| answer::read_write(body, id, sent);
        self.try_save(&call, limit, false, &read).map_err(|(error, _)| error)
    }

    /// Sends the write one time. An error comes with true when the answer was lost.
    fn try_save<T>(
        &self,
        call: &Call<'_>,
        limit: Limit,
        is_repeat: bool,
        read: &impl Fn(&Body, Option<String>) -> Option<T>,
    ) -> Result<T, (Error, bool)> {
        let answer = self.transport.once(call, limit, is_repeat);
        let answer = answer.map_err(|failure| (failure.error, failure.is_lost))?;
        self.read(call, answer, read).map_err(|error| (error, false))
    }

    /// Returns how long the server keeps a key, or nothing when it has no keys.
    fn key_life(&self, op: &'static str, limit: Limit) -> Result<Option<Duration>, Error> {
        let known = *self.support();
        match known {
            Some((asked, life)) if asked.is_within(SUPPORT_TIME, self.transport.clocks.now()) => {
                Ok(life)
            }
            _ => self.ask_key_life(op, limit),
        }
    }

    /// Asks the server, and keeps its answer. It never keeps a failure. It reads only the part about keys, so the
    /// other members of the answer cannot stop a write.
    fn ask_key_life(&self, op: &'static str, limit: Limit) -> Result<Option<Duration>, Error> {
        let asked = self.transport.clocks.now();
        let call = Call { wants: JSON, can_repeat: true, ..self.get(op, "/v1/info") };
        let answer = self
            .transport
            .send_until(&call, limit)
            .and_then(|answer| self.read(&call, answer, |body, _| answer::read_key_life(body)));
        let life = match answer {
            Ok(life) => Ok(life),
            // These come from a server that does not have this route, or not for this token.
            Err(error)
                if matches!(
                    (error.status(), error.kind()),
                    (Some(403), Kind::Auth) | (Some(404), Kind::Request)
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error.nothing_saved()),
        };
        *self.support() = life.as_ref().ok().map(|life| (asked, *life));
        life
    }
}

impl<'a> Call<'a> {
    fn with_key(self, key: &'a WriteKey) -> Self {
        Call { key: Some(key), ..self }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    use rustls::ServerConfig;
    use rustls::crypto::{GetRandomFailed, SecureRandom};
    use rustls::pki_types::PrivateKeyDer;

    use super::*;
    use crate::common::{CHECK, Reply, Request, SAVED, Server, TOKEN};
    use crate::{Change, FilePlace, NewFile, Options, Query, Record, Value, WriteOptions};

    const NONE: Duration = Duration::ZERO;
    const TICK: Duration = Duration::from_micros(1);
    /// Half of the time that the server keeps a key.
    const HALF: Duration = Duration::from_secs(1800);

    /// The time limit of a call in the tests of the keys. It is longer than all other times there.
    const LONG: Duration = Duration::from_secs(7200);
    /// The time limit of a call in the other tests.
    const LIMIT: Duration = Duration::from_secs(40);
    const RECORD: &str = concat!(
        r#"{"columns":["id","n"],"types":["int","int"],"rows":[["7","1"]],"#,
        r#""stats":{"rows":1,"truncated":false}}"#,
    );

    /// How far the steady clock goes ahead, and the clock of the computer goes ahead and back.
    type Move = (Duration, Duration, Duration);

    /// Starts a server with TLS that keeps keys for an hour. The first `lost` writes get no answer.
    fn start(lost: usize) -> (Arc<Server>, Client) {
        start_with(move |request, write| {
            if write <= lost { Reply::nothing(request) } else { Reply::json(request, SAVED) }
        })
    }

    /// `write` gets the number of the write, starting with 1.
    fn start_with(
        write: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static,
    ) -> (Arc<Server>, Client) {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, "Test authority");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let key = KeyPair::generate().unwrap();
        let pem = params.self_signed(&key).unwrap().pem();
        let authority = Issuer::new(params, key);

        let mut params = CertificateParams::new(["127.0.0.1".to_owned()]).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let key = KeyPair::generate().unwrap();
        let certificate = params.signed_by(&key, &authority).unwrap().der().clone();
        let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .unwrap();

        let writes = AtomicUsize::new(0);
        let server = Server::start_with(Some(Arc::new(config)), move |request| {
            match request.path.as_str() {
                "/v1/info" => Reply::json(request, r#"{"idempotency":{"seconds":3600}}"#),
                "/v1/query" => Reply::json(request, RECORD),
                "/v1/write" => write(request, writes.fetch_add(1, Ordering::SeqCst) + 1),
                path => panic!("no test sends {path}"),
            }
        });
        let options = Options::new().root_cas(pem.as_bytes()).unwrap().write_keys(true);
        let options = options.timeout(LONG).unwrap();
        let url = format!("https://{}", server.address);
        (Arc::new(server), Client::with_options(&url, TOKEN, options).unwrap())
    }

    /// The clocks of the client stand still until the server saw a certain step. From then on, they are moved.
    fn move_after(
        db: &Client,
        server: &Arc<Server>,
        is_after: impl Fn(&Server) -> bool + Send + 'static,
        (steady, ahead, back): Move,
    ) {
        let server = Arc::clone(server);
        let before = crate::moment::Clocks::default().now();
        db.transport.clocks.replace(move || {
            if is_after(&server) { before.moved(steady, ahead, back) } else { before }
        });
    }

    fn write(db: &Client) -> Result<WriteResult, Error> {
        db.write(&[Change::delete("things", 1)], &WriteOptions::new())
    }

    fn count(server: &Server, path: &str) -> usize {
        server.requests().iter().filter(|request| request.path == path).count()
    }

    /// The numbers of requests to `/v1/info` and to `/v1/write`.
    fn counts(server: &Server) -> (usize, usize) {
        (count(server, "/v1/info"), count(server, "/v1/write"))
    }

    /// Tells if the connection after the one of the second question is open. Its TLS handshake is perhaps not over.
    fn has_connection_for_repetition(server: &Server) -> bool {
        let requests = server.requests();
        let question = requests.iter().filter(|request| request.path == "/v1/info").nth(1);
        question.is_some_and(|question| server.connections() > question.connection)
    }

    #[test]
    fn a_repetition_is_sent_only_when_both_clocks_are_in_time() {
        type Step = fn(&Server) -> bool;
        let steps: [(&str, Step); 3] = [
            ("in the first try or the wait", |server| count(server, "/v1/write") > 0),
            ("in the question about keys", |server| count(server, "/v1/info") > 1),
            ("in the connection or its handshake", has_connection_for_repetition),
        ];
        let moves: [(&str, Move, bool); 6] = [
            ("both late", (HALF + TICK, HALF + TICK, NONE), false),
            ("the steady clock late", (HALF + TICK, NONE, NONE), false),
            ("the computer slept", (NONE, HALF + TICK, NONE), false),
            ("the clock went back", (NONE, NONE, TICK), false),
            ("both in time", (Duration::from_secs(10), Duration::from_secs(10), NONE), true),
            ("both exactly at the limit", (HALF, HALF, NONE), true),
        ];
        for (step, is_after) in steps {
            for (way, moved, is_sent) in moves {
                let (server, db) = start(1);
                move_after(&db, &server, is_after, moved);
                let result = write(&db);
                assert!(is_after(&server), "{step}: the test did not come to this step");
                if is_sent {
                    assert!(result.is_ok(), "{way} {step}");
                    assert_eq!(counts(&server), (2, 2), "{way} {step}");
                } else {
                    let error = result.unwrap_err();
                    assert_eq!(error.kind(), Kind::UnknownOutcome, "{way} {step}: {error}");
                    assert_eq!(counts(&server), (2, 1), "{way} {step}");
                }
            }
        }
    }

    #[test]
    fn the_age_of_a_key_counts_from_the_first_try() {
        // The second try was in time, and the third one is not.
        let (server, db) = start(2);
        let is_after = |server: &Server| count(server, "/v1/write") > 1;
        move_after(&db, &server, is_after, (NONE, HALF + TICK, NONE));
        assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
        assert_eq!(counts(&server), (3, 2));

        // What passed before the first try has no meaning.
        let (server, db) = start(1);
        let is_after = |server: &Server| count(server, "/v1/info") > 0;
        move_after(&db, &server, is_after, (HALF + TICK, HALF + TICK, NONE));
        write(&db).unwrap();
        assert_eq!(counts(&server), (2, 2));
    }

    #[test]
    fn an_answer_about_keys_is_used_only_when_both_clocks_are_in_time() {
        for (moved, questions) in [
            ((SUPPORT_TIME, SUPPORT_TIME, NONE), 1),
            ((SUPPORT_TIME + TICK, NONE, NONE), 2),
            ((NONE, SUPPORT_TIME + TICK, NONE), 2),
            ((NONE, NONE, TICK), 2),
        ] {
            // The time passes between two writes, or in the question itself.
            let steps: [fn(&Server) -> bool; 2] =
                [|server| count(server, "/v1/write") > 0, |server| count(server, "/v1/info") > 0];
            for is_after in steps {
                let (server, db) = start(0);
                move_after(&db, &server, is_after, moved);
                write(&db).unwrap();
                write(&db).unwrap();
                assert_eq!(counts(&server), (questions, 2), "{moved:?}");
            }
        }
    }

    /// Returns the client with the limit of the other tests, with or without keys.
    fn short(db: &Client, has_write_keys: bool) -> Client {
        let mut db = db.with_timeout(LIMIT).unwrap();
        db.has_write_keys = has_write_keys;
        db
    }

    /// Adds 1 to a field, and tells how many times the function ran.
    fn edit(db: &Client) -> (Result<Option<WriteResult>, Error>, usize) {
        let mut runs = 0;
        let result = db.edit("counters", 7, &["n"], &WriteOptions::new(), |record| {
            runs += 1;
            let n = record.get("n").and_then(Value::as_int).unwrap();
            Record::from([("n", (n + 1).into())])
        });
        (result, runs)
    }

    /// Moves the clocks after the start of a call, before the client does anything else.
    fn after_start() -> impl Fn(&Server) -> bool + Send + 'static {
        let looks = AtomicUsize::new(0);
        move |_| looks.fetch_add(1, Ordering::SeqCst) > 0
    }

    /// The connection is open, and its TLS handshake is perhaps not over.
    fn in_connect(server: &Server) -> bool {
        server.connections() > 0
    }

    #[test]
    fn nothing_is_sent_after_the_time_of_a_call_on_either_clock() {
        type Action = fn(&Client) -> Error;
        let calls: [(&str, Action, &str); 6] = [
            ("write", |db| write(db).unwrap_err(), "nothing was sent"),
            ("edit", |db| edit(db).0.unwrap_err(), "nothing was saved"),
            (
                "upload",
                |db| {
                    let place = FilePlace::new("things", 1, "scan");
                    db.upload_file(&place, &NewFile::new("a.txt", "a")).unwrap_err()
                },
                "nothing was sent",
            ),
            ("backup", |db| db.backup().unwrap_err(), "nothing was sent"),
            (
                "dry run",
                |db| {
                    let changes = [Change::delete("things", 1)];
                    db.dry_run(&changes, &WriteOptions::new()).unwrap_err()
                },
                "nothing was sent",
            ),
            ("query", |db| db.query(&Query::new("things")).unwrap_err(), "nothing was sent"),
        ];
        // In the first one, the computer slept.
        let moves = [(NONE, LIMIT, NONE), (LIMIT, NONE, NONE), (LIMIT, LIMIT, NONE)];
        for (name, send, text) in calls {
            for has_keys in [true, false] {
                for moved in moves {
                    for is_in_connect in [false, true] {
                        let (server, db) = start(0);
                        if is_in_connect {
                            move_after(&db, &server, in_connect, moved);
                        } else {
                            move_after(&db, &server, after_start(), moved);
                        }
                        let error = send(&short(&db, has_keys));
                        let way = format!("{name} {has_keys} {moved:?} {is_in_connect}");
                        assert_eq!(error.kind(), Kind::Timeout, "{way}: {error}");
                        assert!(error.to_string().contains(text), "{way}: {error}");
                        assert!(server.requests().is_empty(), "{way}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_write_is_not_sent_when_the_time_ends_in_the_question_about_keys() {
        let (server, db) = start(0);
        let is_after = |server: &Server| count(server, "/v1/info") > 0;
        move_after(&db, &server, is_after, (NONE, LIMIT, NONE));
        let error = write(&short(&db, true)).unwrap_err();
        assert_eq!(error.kind(), Kind::Timeout, "{error}");
        assert!(error.to_string().ends_with("nothing was sent"), "{error}");
        assert_eq!(counts(&server), (1, 0));
    }

    #[test]
    fn a_first_try_is_sent_in_time_and_when_the_clock_went_back() {
        let early = LIMIT - TICK;
        for moved in [(NONE, NONE, HALF), (early, NONE, HALF), (early, early, NONE)] {
            for has_keys in [true, false] {
                for is_in_connect in [false, true] {
                    let (server, db) = start(0);
                    if is_in_connect {
                        move_after(&db, &server, in_connect, moved);
                    } else {
                        move_after(&db, &server, after_start(), moved);
                    }
                    write(&short(&db, has_keys)).unwrap();
                    assert_eq!(counts(&server), (usize::from(has_keys), 1), "{moved:?}");
                }
            }
        }
    }

    #[test]
    fn a_repetition_must_also_be_in_the_time_of_the_call() {
        type Step = fn(&Server) -> bool;
        let steps: [(Step, usize); 3] = [
            (|server| count(server, "/v1/write") > 0, 1),
            (|server| count(server, "/v1/info") > 1, 2),
            (has_connection_for_repetition, 2),
        ];
        for (is_after, questions) in steps {
            for moved in [(NONE, LIMIT, NONE), (LIMIT, NONE, NONE)] {
                let (server, db) = start(1);
                move_after(&db, &server, is_after, moved);
                let error = write(&short(&db, true)).unwrap_err();
                assert_eq!(error.kind(), Kind::UnknownOutcome, "{questions} {moved:?}: {error}");
                assert_eq!(counts(&server), (questions, 1), "{moved:?}");
            }
        }
    }

    /// Gives real random numbers, but fails one time.
    #[derive(Debug)]
    struct FailsOnce {
        uses: AtomicUsize,
        /// The number of the use that fails, starting with 1.
        at: usize,
    }

    impl SecureRandom for FailsOnce {
        fn fill(&self, bytes: &mut [u8]) -> Result<(), GetRandomFailed> {
            if self.uses.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
                return Err(GetRandomFailed);
            }
            rustls::crypto::aws_lc_rs::default_provider().secure_random.fill(bytes)
        }
    }

    /// Starts a server whose first answer to a write has no check value, so the first error has a code of its own.
    fn start_without_check() -> (Arc<Server>, Client) {
        start_with(|request, write| {
            let reply = Reply::json(request, SAVED);
            if write == 1 { reply.without(CHECK) } else { reply }
        })
    }

    /// Fails when the error is not the one of the first try.
    fn assert_first_error(error: &Error, way: &str) {
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{way}: {error}");
        assert_eq!(error.code(), Some("request_check_failed"), "{way}: {error}");
        assert!(!error.to_string().contains("nothing was"), "{way}: {error}");
    }

    #[test]
    fn a_repetition_without_a_random_number_ends_with_the_first_error() {
        // A write uses random numbers for the check of the question, the key, the check of the first try, the wait,
        // the check of the second question, and the check of the repetition.
        for (at, way, requests) in [
            (4, "the wait", (2, 2)),
            (5, "the second question", (1, 1)),
            (6, "the repetition", (2, 1)),
        ] {
            let (server, mut db) = start_without_check();
            let random: &FailsOnce =
                Box::leak(Box::new(FailsOnce { uses: AtomicUsize::new(0), at }));
            Arc::get_mut(&mut db.transport).unwrap().replace_random(random);
            let result = write(&db);
            assert_eq!(counts(&server), requests, "{way}");
            if at == 4 {
                // The wait needs no good random number.
                assert!(result.is_ok(), "{way}");
                assert_eq!(random.uses.load(Ordering::SeqCst), 6, "{way}");
            } else {
                assert_first_error(&result.unwrap_err(), way);
                assert_eq!(random.uses.load(Ordering::SeqCst), at, "nothing comes after {way}");
            }
        }
    }

    #[test]
    fn a_repetition_without_a_connection_ends_with_the_first_error() {
        // The first connection is for the first try, and the second one for the second question.
        type Break = fn(&Server);
        let ways: [(&str, Break, usize); 2] = [
            ("the connection", |server| server.refuse_after(2), 2),
            ("the handshake", |server| server.break_handshakes_after(2), 3),
        ];
        for (way, break_it, connections) in ways {
            let (server, db) = start_without_check();
            break_it(&server);
            assert_first_error(&write(&db).unwrap_err(), way);
            assert_eq!(counts(&server), (2, 1), "{way}");
            assert_eq!(server.connections(), connections, "{way}");
            assert_eq!(server.handshakes().len(), 2, "{way}");
        }
    }

    #[test]
    fn edit_ends_between_two_runs_when_the_time_is_over() {
        // The time ends after the refused write, or in the read of the second run.
        type Step = fn(&Server) -> bool;
        let steps: [(Step, usize); 2] = [
            (|server| count(server, "/v1/write") > 0, 1),
            (|server| count(server, "/v1/query") > 1, 2),
        ];
        for (is_after, reads) in steps {
            for has_keys in [true, false] {
                let (server, db) =
                    start_with(|request, _| Reply::error(request, 409, "record_changed"));
                move_after(&db, &server, is_after, (NONE, LIMIT, NONE));
                let (result, runs) = edit(&short(&db, has_keys));
                let error = result.unwrap_err();
                assert_eq!(error.kind(), Kind::Timeout, "{error}");
                assert!(error.to_string().ends_with("nothing was saved"), "{error}");
                assert_eq!((runs, count(&server, "/v1/query")), (reads, reads));
                assert_eq!(counts(&server), (usize::from(has_keys), 1));
            }
        }
    }
}
