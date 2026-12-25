//! `edit`, `try_edit` and `Change::expected` with a server that can also answer in wrong ways.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use common::{CHECK, EMPTY_QUERY, Reply, Request, SAVED, Server};
use lobsterdb::{
    Change, Client, Error, HistoryRequest, Json, Kind, Query, Record, Value, WriteOptions,
    WriteResult,
};

const CHANGED: &str = r#"{"error":{"code":"record_changed","message":"private text","hint":"private hint","position":1}}"#;

/// Makes the answer to the read of record 7. Each field has its name, its type and its JSON.
fn found(fields: &[(&str, &str, &str)]) -> String {
    let all = [&[("id", "int", "\"7\"")][..], fields].concat();
    let quoted = |text: &str| format!("\"{text}\"");
    let columns: Vec<String> = all.iter().map(|field| quoted(field.0)).collect();
    let types: Vec<String> = all.iter().map(|field| quoted(field.1)).collect();
    let values: Vec<&str> = all.iter().map(|field| field.2).collect();
    format!(
        r#"{{"columns":[{}],"types":[{}],"rows":[[{}]],"stats":{{"rows":1,"truncated":false}}}}"#,
        columns.join(","),
        types.join(","),
        values.join(",")
    )
}

fn changed(request: &Request) -> Reply {
    Reply::new(request, 409, "application/json", CHANGED)
}

/// Answers the first read with n = 1, the second one with n = 2, and so on. `write` gets the number of the
/// write, starting with 1.
fn counter(write: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> Server {
    let (reads, writes) = (AtomicUsize::new(0), AtomicUsize::new(0));
    Server::start(move |request| match request.path.as_str() {
        "/v1/query" => {
            let n = format!("\"{}\"", reads.fetch_add(1, Ordering::SeqCst) + 1);
            Reply::json(request, found(&[("n", "int", &n)]))
        }
        "/v1/write" => write(request, writes.fetch_add(1, Ordering::SeqCst) + 1),
        path => panic!("no test asks for {path}"),
    })
}

fn sent(server: &Server, path: &str) -> Vec<String> {
    let requests = server.requests();
    requests.iter().filter(|r| r.path == path).map(|r| r.text().to_owned()).collect()
}

fn add_one(record: &Record) -> Record {
    let n = record.get("n").and_then(Value::as_int).unwrap();
    Record::from([("n", (n + 1).into())])
}

/// Adds 1 to `n`, and tells how many times the function ran.
fn count_up(db: &Client) -> (Result<Option<WriteResult>, Error>, usize) {
    let mut runs = 0;
    let result = db.edit("counters", 7, &["n"], &WriteOptions::new(), |record| {
        runs += 1;
        add_one(record)
    });
    (result, runs)
}

/// Neither text of an error has a text of the server or a value.
fn assert_hides(error: &Error, values: &[&str]) {
    let source = std::error::Error::source(error).map(|source| format!("{source} {source:?}"));
    let shown = format!("{error} {error:?} {error:#?} {}", source.unwrap_or_default());
    for value in values.iter().chain(&["private"]) {
        assert!(!shown.contains(value), "{shown}");
    }
}

#[test]
fn edit_sends_back_the_exact_text_that_it_read() {
    // No value has the form in which this client writes it itself.
    let fields = [
        ("a", "decimal", r#""12345678901234567890.1000""#),
        ("b", "money EUR", r#""\u0032\u0034.50""#),
        ("c", "float", "1.10e+1"),
        ("d", "float", "0.1000000000000000055511151231257827"),
        ("e", "float", "-0.0"),
        ("f", "timestamp", r#""2026-01-02T03:04:05.600Z""#),
        ("g", "string", r#""\u00e9\/ é""#),
        ("h", "link customers", "\"3\""),
        ("i", "choice", "null"),
        ("j", "bool", "true"),
        ("k", "date", "\"2026-01-31\""),
        ("l", "appointment", "\"2027-05-03T09:00:00[Europe/Paris]\""),
    ];
    let server = Server::start(move |request| match request.path.as_str() {
        "/v1/query" => Reply::json(request, found(&fields)),
        _ => Reply::json(request, SAVED),
    });
    let names = fields.map(|(name, ..)| name);
    let options = WriteOptions::new().reason("test");
    let saved = server.client().edit("bills", 7, &names, &options, |record| {
        assert_eq!(record.len(), fields.len());
        // The function gets the shortest text of the number, and the server gets the one that it sent.
        assert_eq!(record.get("b").unwrap().as_decimal().unwrap().as_str(), "24.5");
        assert_eq!(record.get("h"), Some(&Value::Int(3)));
        assert_eq!(record.get("id"), None);
        Record::from([("j", false.into())])
    });
    assert_eq!(saved.unwrap().unwrap().change, Some(7));

    let expected: Vec<String> =
        fields.iter().map(|(name, _, json)| format!("\"{name}\":{json}")).collect();
    let write = format!(
        r#"{{"changes":[{{"op":"update","collection":"bills","expected":{{{}}},"id":7,"record":{{"j":false}}}}],"reason":"test"}}"#,
        expected.join(",")
    );
    assert_eq!(sent(&server, "/v1/write"), [write]);
    let query = format!(
        r#"{{"query":"bills | where id = $id | select id, {}","params":{{"id":7}}}}"#,
        names.join(", ")
    );
    assert_eq!(sent(&server, "/v1/query"), [query]);
}

#[test]
fn a_changed_record_is_read_again() {
    let server = counter(|request, write| match write {
        1 | 2 => changed(request),
        _ => Reply::json(request, SAVED),
    });
    let (result, runs) = count_up(&server.client());
    assert!(result.unwrap().is_some());
    assert_eq!(runs, 3);
    let writes = sent(&server, "/v1/write");
    assert_eq!(writes.len(), 3);
    for (index, write) in writes.iter().enumerate() {
        let (old, new) = (index + 1, index + 2);
        assert!(write.contains(&format!(r#""expected":{{"n":"{old}"}}"#)), "{write}");
        assert!(write.contains(&format!(r#""record":{{"n":{new}}}"#)), "{write}");
    }
}

#[test]
fn edit_stops_after_five_runs() {
    let server = counter(|request, _| changed(request));
    let (result, runs) = count_up(&server.client());
    let error = result.unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::RecordChanged, Some("record_changed")));
    assert_eq!((error.status(), error.position()), (Some(409), Some(1)));
    assert_eq!((error.server_message(), error.server_hint()), (None, None));
    assert!(error.request_id().is_some());
    assert_hides(&error, &["counters"]);
    assert_eq!(runs, 5);
    assert_eq!(sent(&server, "/v1/query").len(), 5);
    assert_eq!(sent(&server, "/v1/write").len(), 5);
}

#[test]
fn a_lost_answer_to_the_write_never_runs_the_function_again() {
    type Lose = fn(&Request) -> Reply;
    let ways: [(&str, Lose); 7] = [
        ("no answer", Reply::nothing),
        ("half an answer", |request| {
            let bytes = changed(request).bytes();
            Reply::raw(request, &bytes[..bytes.len() - 5])
        }),
        ("no check", |request| changed(request).without(CHECK)),
        ("another check", |request| {
            changed(request).without(CHECK).with(CHECK, "0123456789abcdef0123456789abcdef")
        }),
        ("a name two times", |request| {
            let body = CHANGED.replace(r#""position":1"#, r#""code":"record_changed""#);
            Reply::new(request, 409, "application/json", body)
        }),
        ("a failure of the server", |request| Reply::error(request, 500, "record_changed")),
        ("a code of a newer server", |request| Reply::error(request, 409, "a_code_of_later")),
    ];
    for (way, lose) in ways {
        // A second write would get a certain record_changed, which says nothing about the first one.
        let server = counter(move |request, write| match write {
            1 => lose(request),
            _ => changed(request),
        });
        let (result, runs) = count_up(&server.client());
        let error = result.unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{way}: {error}");
        assert_hides(&error, &["counters"]);
        assert_eq!((runs, sent(&server, "/v1/write").len()), (1, 1), "{way}");
        assert_eq!(sent(&server, "/v1/query").len(), 1, "{way}");
    }
}

#[test]
fn a_lost_answer_in_a_later_run_stops_too() {
    let server = counter(|request, write| match write {
        2 => Reply::nothing(request),
        _ => changed(request),
    });
    let (result, runs) = count_up(&server.client());
    assert_eq!((result.unwrap_err().kind(), runs), (Kind::UnknownOutcome, 2));
    assert_eq!(sent(&server, "/v1/write").len(), 2);
}

#[test]
fn another_refusal_of_the_write_does_not_run_the_function_again() {
    let refusals = [
        (503, "busy", Kind::Busy),
        (429, "rate_limited", Kind::Busy),
        (403, "not_allowed", Kind::Auth),
        (404, "record_not_found", Kind::Request),
        (400, "record_changed", Kind::Request),
        (409, "not_unique", Kind::Request),
    ];
    for (status, code, kind) in refusals {
        let server =
            counter(move |request, _| Reply::error(request, status, code).with("Retry-After", "0"));
        let (result, runs) = count_up(&server.client());
        assert_eq!((result.unwrap_err().kind(), runs), (kind, 1), "{status} {code}");
        assert_eq!(sent(&server, "/v1/write").len(), 1, "{status} {code}");
    }
}

#[test]
fn a_lost_answer_to_the_read_saves_nothing() {
    let server = Server::start(Reply::nothing);
    let (result, runs) = count_up(&server.client());
    let error = result.unwrap_err();
    assert_eq!((error.kind(), error.op(), runs), (Kind::Connection, Some("edit"), 0));
    assert!(error.to_string().ends_with("and nothing was saved"), "{error}");
    assert!(sent(&server, "/v1/write").is_empty());
}

#[test]
fn a_read_without_a_row_is_a_missing_record() {
    let body = EMPTY_QUERY
        .replace(r#""columns":[]"#, r#""columns":["id","n"]"#)
        .replace(r#""types":[]"#, r#""types":["int","int"]"#);
    let server = Server::with_json(body);
    let (result, runs) = count_up(&server.client());
    let error = result.unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Request, Some("record_not_found")));
    assert_eq!((error.status(), runs), (None, 0));
}

#[test]
fn the_function_does_not_run_with_another_record() {
    let good = found(&[("n", "int", "\"1\"")]);
    let wrong = [
        ("another id", good.replace("\"7\"", "\"8\"")),
        ("an id with a zero", good.replace("\"7\"", "\"07\"")),
        ("no id", good.replace("\"7\"", "null")),
        ("another field", good.replace("\"n\"", "\"m\"")),
        ("a field in capital letters", good.replace("\"n\"", "\"N\"")),
        ("an id in capital letters", good.replace("\"id\"", "\"ID\"")),
        ("another order", good.replace(r#"["id","n"]"#, r#"["n","id"]"#)),
        ("one field", good.replace(r#"["id","n"]"#, r#"["id"]"#)),
        ("a cut result", good.replace("false", "true")),
        (
            "two records",
            good.replace(r#"[["7","1"]]"#, r#"[["7","1"],["7","1"]]"#)
                .replace(r#""rows":1"#, r#""rows":2"#),
        ),
    ];
    for (name, body) in wrong {
        assert_ne!(body, good, "{name}");
        let server = Server::with_json(body);
        let (result, runs) = count_up(&server.client());
        assert_eq!((result.unwrap_err().kind(), runs), (Kind::Protocol, 0), "{name}");
        assert!(sent(&server, "/v1/write").is_empty(), "{name}");
    }
}

#[test]
fn wrong_names_and_ids_are_refused_before_the_read() {
    let server = counter(|request, _| Reply::json(request, SAVED));
    let db = server.client();
    let refuse = |collection: &str, id: i64, fields: &[&str]| {
        let result = db.edit(collection, id, fields, &WriteOptions::new(), |_| panic!("it ran"));
        let error = result.unwrap_err();
        assert_eq!(
            (error.kind(), error.status()),
            (Kind::Request, None),
            "{collection} {fields:?}"
        );
        assert_hides(&error, &["mark"]);
    };
    // The unit tests of the client have all rules for names.
    for name in ["", "1mark", "mark.b", "mark = b", "mark\u{a0}", &"mark".repeat(26)] {
        refuse(name, 7, &["n"]);
        refuse("counters", 7, &["n", name]);
    }
    for word in ["id", "not", "True"] {
        refuse("counters", 7, &[word]);
        refuse("counters", 7, &["n", word]);
        refuse("counters", 7, &[word, "n"]);
    }
    refuse("Select", 7, &["n"]);
    refuse("counters", 7, &[]);
    refuse("counters", 7, &["n", "m", "n"]);
    refuse("counters", 0, &["n"]);
    refuse("counters", -1, &["n"]);
    assert!(server.requests().is_empty());
}

#[test]
fn a_field_can_have_the_name_of_a_stage() {
    let server = Server::start(|request| match request.path.as_str() {
        "/v1/query" => {
            let fields = [("from", "string", "\"a\""), ("größe_2", "string", "\"b\"")];
            Reply::json(request, found(&fields))
        }
        _ => Reply::json(request, SAVED),
    });
    let saved =
        server.client().edit("mails", 7, &["from", "größe_2"], &WriteOptions::new(), |record| {
            Record::from([("from", record.get("größe_2").unwrap().clone())])
        });
    assert!(saved.unwrap().is_some());
}

#[test]
fn some_types_are_refused_before_the_function_runs() {
    let types = [
        ("file", r#"{"name":"a.txt","type":"text/plain","size":1}"#),
        (
            "file",
            r#"{"name":"a.txt","type":"text/plain","size":0,"sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}"#,
        ),
        ("file", "null"),
        ("json", "[1.0]"),
        ("json", "null"),
        ("vector 3", "[1,2,3]"),
        ("vector 3", "null"),
    ];
    for (kind, json) in types {
        let body = found(&[("a", "int", "\"1\""), ("b", kind, json)]);
        let server = Server::with_json(body);
        let fields = ["a", "b"];
        let result =
            server.client().edit("things", 7, &fields, &WriteOptions::new(), |_| panic!("it ran"));
        let error = result.unwrap_err();
        assert_eq!(error.kind(), Kind::Request, "{kind} {json}");
        assert!(error.to_string().contains("field 2"), "{error}");
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn the_function_decides_what_is_written() {
    let server = counter(|request, _| Reply::json(request, SAVED));
    let db = server.client();
    let none = WriteOptions::new();
    assert_eq!(db.edit("counters", 7, &["n"], &none, |_| Record::new()).unwrap(), None);
    for name in ["mark", "N", "id", "n "] {
        let error = db
            .edit("counters", 7, &["n"], &none, |_| {
                Record::from([("n", 1.into()), (name, "mark-value".into())])
            })
            .unwrap_err();
        assert_eq!(error.kind(), Kind::Request);
        assert_hides(&error, &["mark"]);
    }
    assert!(sent(&server, "/v1/write").is_empty());
}

#[derive(Debug)]
enum Problem {
    Empty,
    Database(Error),
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Problem::Database(error)
    }
}

#[test]
fn an_error_of_the_function_ends_the_call() {
    let server = counter(|request, _| changed(request));
    let db = server.client();
    let none = WriteOptions::new();
    let result = db.try_edit("counters", 7, &["n"], &none, |_| Err(Problem::Empty));
    assert!(matches!(result, Err(Problem::Empty)));
    assert!(sent(&server, "/v1/write").is_empty());

    // The same kind of error from another call does not count as an answer to the write of this one.
    let mut runs = 0;
    let result = db.try_edit("counters", 7, &["n"], &none, |record| {
        runs += 1;
        let other = Change::delete("others", 1).expected(Record::from([("n", 1.into())]));
        db.write(&[other], &none)?;
        Ok::<_, Problem>(add_one(record))
    });
    let Err(Problem::Database(error)) = result else { panic!("it has no error of the client") };
    assert_eq!((error.kind(), error.op(), runs), (Kind::RecordChanged, Some("write"), 1));
    assert_eq!(sent(&server, "/v1/write").len(), 1);

    // An error of `try_edit` itself comes in the type of the caller too.
    let result =
        db.try_edit("counters", 7, &["n"], &none, |record| Ok::<_, Problem>(add_one(record)));
    let Err(Problem::Database(error)) = result else { panic!("it has no error of the client") };
    assert_eq!((error.kind(), error.op()), (Kind::RecordChanged, Some("edit")));
}

#[test]
fn a_panic_of_the_function_harms_nothing() {
    let server = counter(|request, _| Reply::json(request, SAVED));
    let db = server.client();
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        db.edit("counters", 7, &["n"], &WriteOptions::new(), |_| panic!("a defect"))
    }));
    assert_eq!(result.unwrap_err().downcast_ref::<&str>(), Some(&"a defect"));
    assert!(sent(&server, "/v1/write").is_empty());
    let (result, runs) = count_up(&db);
    assert!(result.unwrap().is_some());
    assert_eq!(runs, 1);
    // The connection of the read was free before the panic, and it still works.
    assert_eq!(server.connections(), 1);
}

#[test]
fn the_function_can_use_the_client() {
    let server = counter(|request, _| Reply::json(request, SAVED));
    let db = server.client();
    let saved = db.edit("counters", 7, &["n"], &WriteOptions::new(), |record| {
        assert_eq!(db.query(&Query::new("counters")).unwrap().rows.len(), 1);
        add_one(record)
    });
    assert!(saved.unwrap().is_some());
    assert_eq!(server.connections(), 1);
}

#[test]
fn one_time_limit_holds_for_all_runs() {
    let server = counter(|request, _| changed(request));
    let db = server.client().with_timeout(Duration::from_millis(1000)).unwrap();
    let mut runs = 0;
    let result = db.edit("counters", 7, &["n"], &WriteOptions::new(), |record| {
        runs += 1;
        thread::sleep(Duration::from_millis(400));
        add_one(record)
    });
    let error = result.unwrap_err();
    // The time ends in the third run, after two certain answers.
    assert_eq!((error.kind(), runs), (Kind::Timeout, 3), "{error}");
    assert!(error.to_string().ends_with("nothing was saved"), "{error}");
    assert_eq!(sent(&server, "/v1/write").len(), 2);
}

#[test]
fn no_write_starts_after_the_time_limit() {
    let server = counter(|request, _| Reply::json(request, SAVED));
    let db = server.client().with_timeout(Duration::from_millis(200)).unwrap();
    let result = db.edit("counters", 7, &["n"], &WriteOptions::new(), |record| {
        thread::sleep(Duration::from_millis(300));
        add_one(record)
    });
    let error = result.unwrap_err();
    assert_eq!((error.kind(), error.op()), (Kind::Timeout, Some("edit")));
    assert!(error.to_string().ends_with("nothing was saved"), "{error}");
    assert!(sent(&server, "/v1/write").is_empty());
}

#[test]
fn an_update_and_a_delete_can_have_expected_values() {
    let server = Server::start(changed);
    let db = server.client();
    let old = || Record::from([("status", "mark-old".into()), ("note", Value::Null)]);
    let new = Record::from([("status", "mark-new".into())]);
    let update = Change::update("bills", 7, new).expected(old());
    let delete = Change::delete("bills", 7).expected(old());
    assert!(!format!("{update:?}").contains("mark"));
    for change in [update, delete] {
        let error = db.write(&[change], &WriteOptions::new()).unwrap_err();
        assert_eq!((error.kind(), error.position()), (Kind::RecordChanged, Some(1)));
        assert_eq!((error.op(), error.server_message()), (Some("write"), None));
        assert_hides(&error, &["mark"]);
    }
    let expected = r#""expected":{"note":null,"status":"mark-old"},"id":7"#;
    assert_eq!(
        sent(&server, "/v1/write"),
        [
            format!(
                r#"{{"changes":[{{"op":"update","collection":"bills",{expected},"record":{{"status":"mark-new"}}}}]}}"#
            ),
            format!(r#"{{"changes":[{{"op":"delete","collection":"bills",{expected}}}]}}"#),
        ]
    );
}

#[test]
fn a_dry_run_tells_that_a_record_changed() {
    let server = Server::start(changed);
    let change = Change::delete("bills", 7).expected(Record::from([("n", 1.into())]));
    let error = server.client().dry_run(&[change], &WriteOptions::new()).unwrap_err();
    assert_eq!(error.kind(), Kind::RecordChanged);
}

#[test]
fn another_change_cannot_have_expected_values() {
    let server = Server::with_json(SAVED);
    for change in [Change::insert("bills", Record::new()), Change::undo(3)] {
        let change = change.expected(Record::from([("status", "mark".into())]));
        let error = server.client().write(&[change], &WriteOptions::new()).unwrap_err();
        assert_eq!(error.kind(), Kind::Request);
        assert_hides(&error, &["mark"]);
    }
    assert!(server.requests().is_empty());
}

/// An update or another operation with any value as `expected`.
fn operation(op: &str, expected: Value) -> Change {
    let members = [("collection", "bills".into()), ("id", 7.into()), ("expected", expected)];
    Change::operation(op, members)
}

fn json(text: &str) -> Value {
    Json::parse(text).unwrap().into()
}

#[test]
fn expected_values_need_at_least_one_field() {
    let server = Server::with_json(SAVED);
    let (db, none) = (server.client(), WriteOptions::new());
    let new = || Record::from([("status", "mark-new".into())]);
    let old = || Record::from([("status", "mark-old".into())]);
    let mut writes = vec![
        vec![Change::update("bills", 7, new()).expected(Record::new())],
        vec![Change::delete("bills", 7).expected(Record::new())],
        // One wrong change stops all of them.
        vec![
            Change::update("bills", 7, new()).expected(old()),
            Change::delete("bills", 8).expected(Record::new()),
        ],
        vec![
            Change::update("bills", 7, new()).expected(old()),
            operation("delete", json("{ }")),
            Change::delete("bills", 9),
        ],
    ];
    let texts =
        ["{}", "{ }", " {\n\t} ", "null", " null ", "[]", "[{\"a\":1}]", "\"mark\"", "7", "true"];
    let mut values: Vec<Value> = texts.into_iter().map(json).collect();
    values.extend([
        Record::new().into(),
        Value::Null,
        Value::List(Vec::new()),
        vec![old()].into(),
        "mark".into(),
        7.into(),
        true.into(),
    ]);
    for value in values {
        writes.push(vec![operation("update", value.clone())]);
        writes.push(vec![operation("delete", value)]);
    }
    for (index, changes) in writes.iter().enumerate() {
        for error in
            [db.write(changes, &none).unwrap_err(), db.dry_run(changes, &none).unwrap_err()]
        {
            assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{index}: {error}");
            let text = error.to_string();
            assert!(text.contains("`expected`") && text.contains("at least one field"), "{text}");
            assert!(text.ends_with("nothing was sent"), "{text}");
            assert_hides(&error, &["mark"]);
        }
    }
    assert!(server.requests().is_empty());
}

#[test]
fn null_is_an_expected_value_of_a_field() {
    let server = Server::with_json(SAVED);
    let null = || Record::from([("note", Value::Null)]);
    let changes = [
        Change::delete("bills", 7).expected(null()),
        operation("delete", null().into()),
        operation("delete", json(r#"{"note":null}"#)),
    ];
    for change in changes {
        server.client().write(&[change], &WriteOptions::new()).unwrap();
    }
    let sent = sent(&server, "/v1/write");
    assert_eq!(sent.len(), 3);
    assert!(sent.iter().all(|body| body.contains(r#""expected":{"note":null}"#)), "{sent:?}");
}

#[test]
fn names_that_differ_in_capital_letters_are_two_fields() {
    let values = r#"{"ID":"3","TYPES":"a","Total":"1","total":"2"}"#;
    let types = r#""types":{"bills":{"ID":"int","TYPES":"string","Total":"int","total":"int"}}"#;
    let body = values.to_owned();
    let server = Server::start(move |request| {
        let state = format!(r#""before":{body},"after":{body}"#);
        let answer = match request.path.as_str() {
            "/v1/query" => found(&[
                ("ID", "int", "\"3\""),
                ("TYPES", "string", "\"a\""),
                ("Total", "int", "\"1\""),
                ("total", "int", "\"2\""),
            ]),
            "/v1/history" => format!(
                r#"{{{types},"changes":[{{"change":1,"at":"2026-01-02T03:04:05Z","records":1,"schema":false,{state}}}],"more":0}}"#
            ),
            _ if request.text().contains("dry_run") => format!(
                r#"{{"committed":false,"dry_run":true,{types},"records":[{{"collection":"bills","id":"7",{state}}}],"more":0}}"#
            ),
            _ => format!(
                r#"{{"committed":true,"inserted_ids":["7"],"change":1,{types},"defaults":[{{"collection":"bills","id":"7","record":{body}}}]}}"#
            ),
        };
        Reply::json(request, answer)
    });
    let db = server.client();
    let none = WriteOptions::new();
    let check = |record: &Record| {
        assert_eq!(record.len(), 4);
        assert_eq!(record.get("ID"), Some(&Value::Int(3)));
        assert_eq!(record.get("TYPES"), Some(&Value::String("a".to_owned())));
        assert_eq!(record.get("Total"), Some(&Value::Int(1)));
        assert_eq!(record.get("total"), Some(&Value::Int(2)));
    };
    let saved = db.edit("bills", 7, &["ID", "TYPES", "Total", "total"], &none, |record| {
        check(record);
        Record::from([("Total", 5.into()), ("total", 6.into())])
    });
    check(&saved.unwrap().unwrap().defaults[0].record);
    let write = sent(&server, "/v1/write").remove(0);
    assert!(write.contains(&format!(r#""expected":{values}"#)), "{write}");
    assert!(write.contains(r#""record":{"Total":5,"total":6}"#), "{write}");

    let dry = db.dry_run(&[Change::delete("bills", 7)], &none).unwrap();
    check(dry.records[0].before.record.as_ref().unwrap());
    let part =
        HistoryRequest { collection: Some("bills".to_owned()), id: Some(7), ..Default::default() };
    check(db.history(&part).unwrap().changes[0].after.record.as_ref().unwrap());
}
