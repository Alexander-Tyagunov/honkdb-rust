//! Sends one write, and sends it again with the same key when its answer was lost.

use std::time::{Duration, Instant};

use crate::answer::{self, WriteResult};
use crate::client::Client;
use crate::error::{Error, Kind};
use crate::key::WriteKey;
use crate::transport::{Call, JSON, MAX_ATTEMPTS};

/// How long the client uses an answer of the server about keys.
const SUPPORT_TIME: Duration = Duration::from_secs(600);

/// What the server said about keys, and when. It has the time that a key lives, or nothing for "no keys".
pub(crate) type Support = Option<(Instant, Option<Duration>)>;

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
            Some((since, life)) if since.elapsed() < SUPPORT_TIME => Ok(life),
            _ => self.ask_key_life(op, end),
        }
    }

    /// Asks the server, and keeps its answer. It never keeps a failure.
    fn ask_key_life(&self, op: &'static str, end: Instant) -> Result<Option<Duration>, Error> {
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
        *self.support() = life.as_ref().ok().map(|life| (Instant::now(), *life));
        life
    }
}

impl<'a> Call<'a> {
    fn with_key(self, key: &'a WriteKey) -> Self {
        Call { key: Some(key), ..self }
    }
}
