//! `edit`: reads fields of a record, lets a function choose new values, and writes them only when nobody
//! changed the fields that it read.

use std::collections::HashSet;
use std::time::Duration;

use crate::answer::{self, Found, WriteResult};
use crate::client::Client;
use crate::error::{Error, Kind};
use crate::moment::Limit;
use crate::request::{self, Change, Query, Sent, WriteOptions};
use crate::transport::Call;
use crate::value::Record;

const OP: &str = "edit";
const MAX_RUNS: u32 = 5;
/// The longest wait before the second run. It doubles before each later one.
const FIRST_WAIT: Duration = Duration::from_millis(20);
/// The most bytes of a name in the engine.
const MAX_NAME: usize = 100;

// These rules are the same in each client. They are for the query that `query` makes, and for no other one.
/// In the place of a field, the query language reads these words in another way, in capital letters too. Other
/// words, such as `And`, can be the name of a field there.
const FIELD_WORDS: &[&str] = &["false", "not", "null", "true"];
/// A query cannot start with these words, in capital letters too.
const COLLECTION_WORDS: &[&str] = &["from", "select"];
/// It is not a field. `ID` can be one.
const ID: &str = "id";

impl Client {
    /// Changes one record without the loss of a change that somebody else makes at the same time. It is the
    /// first choice to change a record.
    ///
    /// It reads the fields, gives them to the function, and writes the fields that the function returns. The
    /// server saves them only when all fields that were read are still the same. When one is not, `edit` reads
    /// the record again and runs the function again.
    ///
    /// **The function can run up to 5 times**, so it must only calculate. It must not send mail, charge money or
    /// do another thing outside the database.
    ///
    /// The function can return only fields from the list. When it returns an empty record, nothing is written,
    /// and the result is `None`. The time limit of a call holds for all runs together, with the time of the
    /// function, which the client cannot stop.
    ///
    /// ```no_run
    /// # use lobsterdb::{Client, Record, WriteOptions};
    /// # fn pay(db: &Client) -> Result<(), lobsterdb::Error> {
    /// db.edit("bills", 7, &["status", "total"], &WriteOptions::new(), |_| {
    ///     Record::from([("status", "paid".into())])
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Errors that are special here:
    ///
    /// - [`Kind::RecordChanged`]: somebody else changed the record in each of the 5 runs. Nothing was saved.
    /// - The code `record_not_found`: there is no such record, or the token cannot see it.
    /// - [`Kind::UnknownOutcome`]: the answer to the write was lost. The function does not run again.
    /// - [`Kind::SavedAnswerUnavailable`]: the change is saved, but its answer cannot be shown. The function does not
    ///   run again.
    ///
    /// Fields with the type `file` or `json` do not work here: the call ends before the function runs. For a file, use
    /// [`Client::upload_file_expecting`], or an update with [`Change::expected`].
    pub fn edit(
        &self,
        collection: &str,
        id: i64,
        fields: &[&str],
        options: &WriteOptions,
        mut function: impl FnMut(&Record) -> Record,
    ) -> Result<Option<WriteResult>, Error> {
        self.try_edit(collection, id, fields, options, |record| Ok(function(record)))
    }

    /// Is [`Client::edit`] with a function that can fail. An error of the function ends the call: nothing is
    /// written, and the function does not run again, whatever the error is.
    ///
    /// ```no_run
    /// # use lobsterdb::{Client, Record, Value, WriteOptions};
    /// # fn sell(db: &Client) -> Result<(), Box<dyn std::error::Error>> {
    /// db.try_edit("products", 1, &["stock"], &WriteOptions::new(), |product| {
    ///     let stock = product.get("stock").and_then(Value::as_int).unwrap_or(0);
    ///     if stock == 0 {
    ///         return Err("nothing is left".into());
    ///     }
    ///     Ok::<_, Box<dyn std::error::Error>>(Record::from([("stock", (stock - 1).into())]))
    /// })?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn try_edit<E: From<Error>>(
        &self,
        collection: &str,
        id: i64,
        fields: &[&str],
        options: &WriteOptions,
        mut function: impl FnMut(&Record) -> Result<Record, E>,
    ) -> Result<Option<WriteResult>, E> {
        let limit = self.transport.start(self.call);
        let query = query(collection, id, fields)?.body()?;
        let mut run = 1;
        loop {
            // The connection of the read is free before the function runs. So a panic of the function harms
            // nothing, and the function can use the client.
            let found = self.read_fields(&query, id, fields, limit)?;
            let record = function(&found.record)?;
            if record.is_empty() {
                return Ok(None);
            }
            if record.iter().any(|(name, _)| !fields.contains(&name.as_str())) {
                let reason = "the function returned a field that is not in the list";
                return Err(Error::refuse(reason).into());
            }
            let change = Change::update(collection, id, record).expected(found.originals);
            match self.write_fields(change, options, limit) {
                Ok(saved) => return Ok(Some(saved)),
                // Only a certain answer to the first try of a write has this kind, so nothing was saved.
                Err(error) if error.kind() == Kind::RecordChanged && run < MAX_RUNS => {}
                Err(error) => return Err(error.into()),
            }
            self.wait_after(run, limit)?;
            run += 1;
        }
    }

    fn read_fields(
        &self,
        body: &str,
        id: i64,
        fields: &[&str],
        limit: Limit,
    ) -> Result<Found, Error> {
        self.time_left(limit)?;
        let call = Call { is_read: true, can_repeat: true, ..self.post(OP, "/v1/query", body) };
        let found = self
            .transport
            .send_until(&call, limit)
            .and_then(|answer| {
                self.read(&call, answer, |body, _| answer::read_fields(body, id, fields))
            })
            .map_err(Error::nothing_saved)?
            .ok_or_else(|| Error::record_not_found(OP))?;
        match found.types.iter().position(|name| !answer::can_be_expected(name)) {
            Some(index) => Err(Error::refuse(format!(
                "field {} has the type file or json, or one that this version does not know",
                index + 1
            ))),
            None => Ok(found),
        }
    }

    fn write_fields(
        &self,
        change: Change,
        options: &WriteOptions,
        limit: Limit,
    ) -> Result<WriteResult, Error> {
        let changes = [change];
        let body = request::write_body(&changes, options, false)?;
        self.time_left(limit)?;
        // An earlier run can have sent a write, so "nothing was sent" is not enough.
        self.save(OP, &body, Sent::new(&changes), limit).map_err(Error::nothing_saved)
    }

    /// Two clients that met one time must not meet again.
    fn wait_after(&self, run: u32, limit: Limit) -> Result<(), Error> {
        let wait = self.transport.random_part(FIRST_WAIT * (1 << (run - 1)));
        if wait >= self.time_left(limit)? {
            return Err(out_of_time());
        }
        std::thread::sleep(wait);
        Ok(())
    }

    fn time_left(&self, limit: Limit) -> Result<Duration, Error> {
        let left = limit.left(self.transport.clocks.now());
        if left.is_zero() { Err(out_of_time()) } else { Ok(left) }
    }
}

fn out_of_time() -> Error {
    Error::new(Kind::Timeout, OP, "the time is over").nothing_saved()
}

/// Makes the query for the fields. The names go into its text, so they are checked before.
fn query(collection: &str, id: i64, fields: &[&str]) -> Result<Query, Error> {
    if !is_name(collection, COLLECTION_WORDS) {
        return Err(Error::refuse("the collection does not have a valid name"));
    }
    if id <= 0 {
        return Err(Error::refuse("the id of a record must be more than 0"));
    }
    if fields.is_empty() {
        return Err(Error::refuse("the list of fields is empty"));
    }
    let mut names = HashSet::new();
    for (index, name) in fields.iter().enumerate() {
        let problem = if *name == ID || !is_name(name, FIELD_WORDS) {
            "does not have a valid name, or it is a word of the query language"
        } else if !names.insert(name) {
            "is in the list twice"
        } else {
            continue;
        };
        return Err(Error::refuse(format!("field {} {problem}", index + 1)));
    }
    let text = format!("{collection} | where id = $id | select id, {}", fields.join(", "));
    Ok(Query::new(text).param("id", id))
}

/// Refuses each name that could change the query: `customer.name` would read a field of another record. The
/// server decides about the letters outside ASCII.
fn is_name(name: &str, words: &[&str]) -> bool {
    let is_right = |c: char| match c {
        '_' => true,
        _ if c.is_ascii() => c.is_ascii_alphanumeric(),
        _ => !c.is_whitespace() && !c.is_control(),
    };
    (1..=MAX_NAME).contains(&name.len())
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(is_right)
        && !words.iter().any(|word| name.eq_ignore_ascii_case(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_change_the_query() {
        let is_field = |name: &str| query("bills", 7, &[name]).is_ok();
        let is_collection = |name: &str| query(name, 7, &["n"]).is_ok();
        let good = [
            "n",
            "_",
            "_1",
            "Total",
            "ID",
            "Id",
            "And",
            "In",
            "in",
            "or",
            "desc",
            "contains",
            "starts_with",
            "where",
            "nothing",
            "größe",
            "数量",
            "😀",
        ];
        for name in good {
            assert!(is_field(name) && is_collection(name), "{name:?}");
        }
        for c in (0..=0x7f_u8).map(char::from) {
            let is_right = c.is_ascii_alphanumeric() || c == '_';
            assert_eq!(is_field(&format!("a{c}b")), is_right, "{c:?}");
            assert_eq!(is_collection(&format!("a{c}b")), is_right, "{c:?}");
            assert_eq!(is_field(&format!("{c}b")), is_right && !c.is_ascii_digit(), "{c:?}");
        }
        // White space and control characters outside ASCII.
        for c in [
            '\u{80}', '\u{85}', '\u{9f}', '\u{a0}', '\u{1680}', '\u{2003}', '\u{2028}', '\u{202f}',
            '\u{3000}',
        ] {
            for name in [format!("a{c}b"), format!("{c}b"), format!("a{c}")] {
                assert!(!is_field(&name) && !is_collection(&name), "{name:?}");
            }
        }
        for name in ["", "customer.name", "a = b", "a, b", "a|take 1", "$a", "1a", "9"] {
            assert!(!is_field(name) && !is_collection(name), "{name:?}");
        }
    }

    #[test]
    fn the_limit_of_a_name_counts_bytes() {
        // These have 1, 2, 3 and 4 bytes for each letter.
        for letter in ["a", "é", "数", "😀"] {
            let size = letter.len();
            for (bytes, is_right) in [(100, true), (101, false), (102, false), (104, false)] {
                let name = "a".repeat(bytes % size) + &letter.repeat(bytes / size);
                assert_eq!(name.len(), bytes);
                assert_eq!(query("bills", 7, &[&name]).is_ok(), is_right, "{letter} {bytes}");
                assert_eq!(query(&name, 7, &["n"]).is_ok(), is_right, "{letter} {bytes}");
            }
        }
    }

    #[test]
    fn some_words_cannot_be_names() {
        for word in ["not", "true", "false", "null", "NOT", "True", "fAlse", "nulL"] {
            assert!(query("bills", 7, &[word]).is_err(), "{word}");
            assert!(query("bills", 7, &["n", word]).is_err(), "{word}");
            assert!(query(word, 7, &["n"]).is_ok(), "{word}");
        }
        for word in ["select", "from", "SELECT", "From"] {
            assert!(query(word, 7, &["n"]).is_err(), "{word}");
            assert!(query("bills", 7, &[word]).is_ok(), "{word}");
        }
        assert!(query("bills", 7, &["id"]).is_err());
        assert!(query("id", 7, &["n"]).is_ok());
        assert!(query("bills", 7, &["ID", "Total", "total"]).is_ok());
        assert!(query("bills", 7, &["total", "ID", "total"]).is_err());
    }
}
