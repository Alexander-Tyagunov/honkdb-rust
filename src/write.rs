//! Sends one write, and sends it again with the same key when its answer was lost.

use std::time::{Duration, Instant};

use crate::answer::{self, WriteResult};
use crate::client::Client;
use crate::error::{Error, Kind};
use crate::key::WriteKey;
use crate::moment::Moment;
use crate::transport::{Call, JSON, MAX_ATTEMPTS};

/// How long the client uses an answer of the server about keys.
const SUPPORT_TIME: Duration = Duration::from_secs(600);

/// When the client asked about keys, and what the server said: the time that a key lives, or nothing for "no keys".
pub(crate) type Support = Option<(Moment, Option<Duration>)>;

impl Client {
    /// Saves the changes in `body`. All tries send exactly these bytes, and all of the work ends at `end`.
    pub(crate) fn save(
        &self,
        op: &'static str,
        body: &str,
        changes: usize,
        end: Instant,
    ) -> Result<WriteResult, Error> {
        let call = self.post(op, "/v1/write", body);
        let life = if self.has_write_keys { self.key_life(op, end)? } else { None };
        let Some(life) = life else {
            return self.try_save(&call, changes, end, false).map_err(|(error, _)| error);
        };
        let mut key = self.transport.new_key(op, life)?;
        let first = match self.try_save(&call.with_key(&key), changes, end, false) {
            Ok(saved) => return Ok(saved),
            Err((error, false)) => return Err(error),
            Err((error, true)) => error,
        };
        // Only a good answer tells more than the first error. Each other one is about its own try, and says
        // nothing about the first one, which can be saved.
        for attempt in 1..MAX_ATTEMPTS {
            if !self.transport.wait(attempt, Duration::ZERO, end) {
                break;
            }
            // The server can be another version now. `instance` has no meaning here: it changes with each start,
            // and the keys are in the file.
            let Ok(Some(life)) = self.ask_key_life(op, end) else { break };
            key.shorten(life);
            match self.try_save(&call.with_key(&key), changes, end, true) {
                Ok(saved) => return Ok(saved),
                Err((_, true)) => {}
                Err((_, false)) => break,
            }
        }
        Err(first)
    }

    /// Sends the write one time. An error comes with true when the answer was lost.
    fn try_save(
        &self,
        call: &Call<'_>,
        changes: usize,
        end: Instant,
        is_repeat: bool,
    ) -> Result<WriteResult, (Error, bool)> {
        let sent = self.transport.once(call, end, is_repeat);
        let answer = sent.map_err(|failure| (failure.error, failure.is_lost))?;
        self.read(call, answer, |body, id| answer::read_write(body, id, changes))
            .map_err(|error| (error, false))
    }

    /// Returns how long the server keeps a key, or nothing when it has no keys.
    fn key_life(&self, op: &'static str, end: Instant) -> Result<Option<Duration>, Error> {
        let known = *self.support();
        match known {
            Some((asked, life)) if asked.is_within(SUPPORT_TIME, self.transport.clocks.now()) => {
                Ok(life)
            }
            _ => self.ask_key_life(op, end),
        }
    }

    /// Asks the server, and keeps its answer. It never keeps a failure.
    fn ask_key_life(&self, op: &'static str, end: Instant) -> Result<Option<Duration>, Error> {
        let asked = self.transport.clocks.now();
        let call = Call { wants: JSON, can_repeat: true, ..self.get(op, "/v1/info") };
        let answer = self
            .transport
            .send_until(&call, end)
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
    use rustls::pki_types::PrivateKeyDer;

    use super::*;
    use crate::common::{Reply, SAVED, Server, TOKEN};
    use crate::{Change, Options, WriteOptions};

    const NONE: Duration = Duration::ZERO;
    const TICK: Duration = Duration::from_micros(1);
    /// Half of the time that the server keeps a key.
    const HALF: Duration = Duration::from_secs(1800);

    /// How far the steady clock goes ahead, and the clock of the computer goes ahead and back.
    type Move = (Duration, Duration, Duration);

    /// Starts a server with TLS that keeps keys for an hour. The first `lost` writes get no answer.
    fn start(lost: usize) -> (Arc<Server>, Client) {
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
            if request.path == "/v1/info" {
                return Reply::json(request, r#"{"idempotency":{"seconds":3600}}"#);
            }
            assert_eq!(request.path, "/v1/write");
            if writes.fetch_add(1, Ordering::SeqCst) < lost {
                Reply::nothing(request)
            } else {
                Reply::json(request, SAVED)
            }
        });
        let options = Options::new().root_cas(pem.as_bytes()).unwrap().write_keys(true);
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
}
