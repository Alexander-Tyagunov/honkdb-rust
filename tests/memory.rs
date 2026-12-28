//! Agent memory: what `remember`, `recall` and `forget` send, and how the client reads the answers.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{CHECK, Reply, Request, SAVED, Server, TOKEN};
use honkdb::{
    Change, Client, Date, Decimal, DryRunResult, Error, Json, Kind, NewNote, Options, Recall,
    RecallResult, RecallStep, Record, Timestamp, Until, Value, Vector, WriteOptions, WriteResult,
};

const KEY: &str = "Idempotency-Key";
/// It is in each text of a note that the client must not show.
const MARK: &str = "private";
/// The members that each note has.
const NOTE: [(&str, &str); 8] = [
    ("id", r#""12""#),
    ("topic", r#""private topic""#),
    ("text", r#""private text""#),
    ("by", r#""private-name""#),
    ("role", r#""write""#),
    ("version", "3"),
    ("created", r#""2026-12-01T08:00:00Z""#),
    ("updated", r#""2026-12-02T08:00:00.5Z""#),
];
/// What a write tells about one note.
const ONE: &str = r#"[{"id":"12","version":1,"changed":true}]"#;

fn none() -> WriteOptions {
    WriteOptions::new()
}

fn note() -> NewNote {
    NewNote::new("delivery days", "On Tuesday.")
}

/// The answer to a write with these notes, or without the member.
fn saved(notes: Option<&str>) -> String {
    notes.map_or(SAVED.to_owned(), |notes| {
        format!(r#"{{"committed":true,"inserted_ids":[],"change":7,"notes":{notes}}}"#)
    })
}

/// The answer to a dry run with these notes, or without the member.
fn planned(notes: Option<&str>) -> String {
    let notes = notes.map_or(String::new(), |notes| format!(r#","notes":{notes}"#));
    format!(r#"{{"committed":false,"dry_run":true,"records":[],"more":0{notes}}}"#)
}

fn note_with(members: &[(&str, &str)]) -> String {
    let members: Vec<String> =
        members.iter().map(|(name, value)| format!(r#""{name}":{value}"#)).collect();
    format!("{{{}}}", members.join(","))
}

/// The answer to a recall with these notes.
fn recalled(notes: &str) -> String {
    format!(r#"{{"notes":[{notes}],"more":0,"from_others":0}}"#)
}

fn write(answer: &str, changes: &[Change]) -> Result<WriteResult, Error> {
    Server::with_json(answer).client().write(changes, &none())
}

fn dry_run(answer: &str, changes: &[Change]) -> Result<DryRunResult, Error> {
    Server::with_json(answer).client().dry_run(changes, &none())
}

fn recall(answer: &str) -> Result<RecallResult, Error> {
    Server::with_json(answer).client().recall(&Recall::new())
}

fn hides(shown: &str) {
    assert!(!shown.contains(MARK) && !shown.contains(TOKEN), "{shown}");
}

fn assert_hides(error: &Error) {
    hides(&format!("{error} {error:?} {error:#?}"));
}

/// A server that keeps keys for an hour. `write` answers the writes and gets their number, starting with 1.
fn with_keys(write: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> Server {
    let writes = AtomicUsize::new(0);
    Server::start(move |request| match request.path.as_str() {
        "/v1/info" => Reply::json(request, r#"{"version":"0","idempotency":{"seconds":3600}}"#),
        "/v1/write" => write(request, writes.fetch_add(1, Ordering::SeqCst) + 1),
        path => panic!("no test asks for {path}"),
    })
}

fn key_client(server: &Server) -> Client {
    server.client_with(Options::new().write_keys(true))
}

fn writes(server: &Server) -> Vec<Request> {
    server.requests().into_iter().filter(|request| request.path == "/v1/write").collect()
}

/// Ways in which an answer can be lost.
const LOST: [fn(&Request) -> Reply; 5] = [
    Reply::nothing,
    |request| Reply::raw(request, &Reply::json(request, saved(Some(ONE))).bytes()[..60]),
    |request| {
        let bytes = Reply::json(request, saved(Some(ONE))).bytes();
        Reply::raw(request, &bytes[..bytes.len() - 1])
    },
    |request| Reply::json(request, saved(Some(ONE))).without(CHECK),
    |request| Reply::raw(request, "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\n\r\nbad"),
];

#[test]
fn each_call_sends_exactly_these_bytes() {
    let server = Server::start(|request| match request.path.as_str() {
        "/v1/recall" => Reply::json(request, recalled("")),
        _ if request.text().contains("dry_run") => Reply::json(request, planned(Some(ONE))),
        _ if request.text().contains("remember") => Reply::json(request, saved(Some(ONE))),
        _ => Reply::json(request, SAVED),
    });
    let db = server.client();
    let reason = WriteOptions::new().reason("why");
    let moment = "2027-06-30T10:00:00Z".parse::<Timestamp>().unwrap();
    let all = note()
        .also("shipping")
        .about("suppliers")
        .space("shop")
        .source("a call")
        .pinned(true)
        .until(Date::new(2027, 6, 30).unwrap())
        .replaces(2);
    db.remember(&note(), &none()).unwrap();
    db.remember(&all, &reason).unwrap();
    db.remember(&note().until(moment).pinned(false), &none()).unwrap();
    // The server decides about empty texts.
    db.remember(&NewNote::new("", "").replaces(1), &none()).unwrap();
    db.forget(7, 1, &none()).unwrap();
    db.forget(i64::MAX, i64::MAX, &reason).unwrap();
    let create = Change::operation("create_memory", Record::new());
    db.write(&[create, Change::remember(note()), Change::forget(7, 1)], &none()).unwrap();
    db.dry_run(&[Change::remember(note())], &none()).unwrap();
    db.recall(&Recall::new()).unwrap();
    let ask = Recall::new()
        .text("when")
        .topic("delivery days")
        .about("suppliers")
        .space("shop")
        .pinned(true)
        .from_others(true)
        .limit(50)
        .max_bytes(32_000);
    db.recall(&ask).unwrap();
    // The server decides about the limits too.
    let ask = Recall::new().text("a").pinned(false).from_others(false).limit(0).max_bytes(u32::MAX);
    db.recall(&ask).unwrap();

    let simple = r#"{"op":"remember","text":"On Tuesday.","topic":"delivery days"}"#;
    let expected = [
        ("/v1/write", format!(r#"{{"changes":[{simple}]}}"#)),
        (
            "/v1/write",
            concat!(
                r#"{"changes":[{"op":"remember","about":"suppliers","also":"shipping","pinned":true,"#,
                r#""replaces":2,"source":"a call","space":"shop","text":"On Tuesday.","#,
                r#""topic":"delivery days","until":"2027-06-30"}],"reason":"why"}"#,
            )
            .to_owned(),
        ),
        (
            "/v1/write",
            concat!(
                r#"{"changes":[{"op":"remember","pinned":false,"text":"On Tuesday.","#,
                r#""topic":"delivery days","until":"2027-06-30T10:00:00Z"}]}"#,
            )
            .to_owned(),
        ),
        (
            "/v1/write",
            r#"{"changes":[{"op":"remember","replaces":1,"text":"","topic":""}]}"#.to_owned(),
        ),
        ("/v1/write", r#"{"changes":[{"op":"forget","id":"7","version":1}]}"#.to_owned()),
        (
            "/v1/write",
            concat!(
                r#"{"changes":[{"op":"forget","id":"9223372036854775807","#,
                r#""version":9223372036854775807}],"reason":"why"}"#,
            )
            .to_owned(),
        ),
        (
            "/v1/write",
            format!(
                r#"{{"changes":[{{"op":"create_memory"}},{simple},{}]}}"#,
                r#"{"op":"forget","id":"7","version":1}"#
            ),
        ),
        ("/v1/write", format!(r#"{{"changes":[{simple}],"dry_run":true}}"#)),
        ("/v1/recall", "{}".to_owned()),
        (
            "/v1/recall",
            concat!(
                r#"{"about":"suppliers","from_others":true,"limit":50,"max_bytes":32000,"#,
                r#""pinned":true,"space":"shop","text":"when","topic":"delivery days"}"#,
            )
            .to_owned(),
        ),
        (
            "/v1/recall",
            r#"{"from_others":false,"limit":0,"max_bytes":4294967295,"pinned":false,"text":"a"}"#
                .to_owned(),
        ),
    ];
    let requests = server.requests();
    // The client asks the server nothing before a call.
    assert_eq!(requests.len(), expected.len());
    let mut checks = HashSet::new();
    for (request, (path, body)) in requests.iter().zip(expected) {
        assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", path));
        assert_eq!(request.text(), body);
        assert_eq!(request.header("Content-Type"), Some("application/json"));
        assert_eq!(request.header(KEY), None);
        assert!(checks.insert(request.header(CHECK).unwrap()), "each request has its own check");
    }
}

#[test]
fn a_wrong_id_is_not_sent() {
    let server = Server::with_json(SAVED);
    let db = server.client();
    for id in [0, -1, i64::MIN] {
        let error = db.forget(id, 1, &none()).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{id}");
        let error = db.write(&[Change::forget(id, 1)], &none()).unwrap_err();
        assert_eq!(error.kind(), Kind::Request, "{id}");
    }
    // These belong to other operations.
    for change in [
        Change::remember(note()).expected(Record::from([("text", "a".into())])),
        Change::forget(1, 1).fill(Record::from([("text", "a".into())])),
    ] {
        assert_eq!(db.write(&[change], &none()).unwrap_err().kind(), Kind::Request);
    }
    assert_eq!(server.connections(), 0);
}

#[test]
fn a_wrong_version_is_not_sent() {
    let server = Server::with_json(SAVED);
    let plain = server.client();
    let with_keys = key_client(&server);
    let check = |error: Error, words: &str, way: &str| {
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{way}: {error}");
        assert!(error.to_string().contains(words), "{way}: {error}");
        assert_hides(&error);
    };
    let of_forget = "version must be the number that recall gave. Read the note again with recall";
    let of_replaces =
        "replaces must be the version that recall gave. Read the note again with recall";
    let raw = |op: &str, member: &str, value: Option<Value>| {
        let mut args = match op {
            "forget" => Record::from([("id", "7".into())]),
            _ => Record::from([("topic", "private topic".into()), ("text", "private text".into())]),
        };
        if let Some(value) = value {
            args.insert(member, value);
        }
        Change::operation(op, args)
    };
    let in_a_write = |change: Change, words: &str, way: &str| {
        let changes = [Change::delete("things", 1), change];
        for db in [&plain, &with_keys] {
            check(db.write(&changes, &none()).unwrap_err(), words, way);
            check(db.dry_run(&changes, &none()).unwrap_err(), words, way);
        }
    };
    for version in [0, -1, i64::MIN] {
        let way = version.to_string();
        let replace = NewNote::new("private topic", "private text").replaces(version);
        for db in [&plain, &with_keys] {
            check(db.forget(7, version, &none()).unwrap_err(), of_forget, &way);
            check(db.remember(&replace, &none()).unwrap_err(), of_replaces, &way);
        }
        in_a_write(Change::forget(7, version), of_forget, &way);
        in_a_write(Change::remember(replace), of_replaces, &way);
    }
    let json = |text: &str| Value::from(Json::parse(text).unwrap());
    let wrong = [
        ("null", Value::Null),
        ("a text", "1".into()),
        ("a private text", "private".into()),
        ("true", true.into()),
        ("0", 0.into()),
        ("-1", (-1).into()),
        ("a float", 1.0.into()),
        ("a decimal, which goes out as a text", "1".parse::<Decimal>().unwrap().into()),
        ("a list", vec![1].into()),
        ("null as JSON", json("null")),
        ("a text as JSON", json(r#""1""#)),
        ("a fraction as JSON", json("1.0")),
        ("an exponent as JSON", json("1e0")),
        ("too large", json("9223372036854775808")),
    ];
    for (way, value) in wrong {
        in_a_write(raw("forget", "version", Some(value.clone())), of_forget, way);
        in_a_write(raw("remember", "replaces", Some(value)), of_replaces, way);
    }
    in_a_write(raw("forget", "version", None), of_forget, "no version");
    in_a_write(raw("forget", "Version", Some(1.into())), of_forget, "another name");
    assert_eq!(server.connections(), 0);

    // The server reads such a value as "left out", and a note without its space is for everybody.
    let of_part = "an optional part of the note is empty or null";
    for part in [
        "also", "about", "space", "source", "pinned", "until", "links", "vector", "record", "cites",
    ] {
        in_a_write(raw("remember", part, Some(Value::Null)), of_part, part);
        in_a_write(raw("remember", part, Some(json(" null "))), of_part, part);
    }
    for blank in ["", " \n"] {
        let new = NewNote::new("private topic", "private text");
        for lost in [
            new.clone().also(blank),
            new.clone().about(blank),
            new.clone().space(blank),
            new.clone().source(blank),
        ] {
            check(plain.remember(&lost, &none()).unwrap_err(), of_part, blank);
            in_a_write(Change::remember(lost), of_part, blank);
        }
        in_a_write(raw("remember", "space", Some(json("\"\""))), of_part, blank);
    }
    assert_eq!(server.connections(), 0);

    // A recall without its filter would give other notes than the program wants.
    for blank in ["", " \n"] {
        let ask = Recall::new;
        for lost in [ask().text(blank), ask().topic(blank), ask().about(blank), ask().space(blank)]
        {
            check(plain.recall(&lost).unwrap_err(), "a text of the recall is empty", blank);
        }
    }
    assert_eq!(server.connections(), 0);

    // These are right, and `replaces` can be missing.
    plain.write(&[raw("forget", "version", Some(1.into()))], &none()).unwrap();
    plain.write(&[raw("forget", "version", Some(json("3")))], &none()).unwrap();
    plain.write(&[raw("remember", "replaces", Some(3.into()))], &none()).unwrap();
    plain.write(&[raw("remember", "replaces", None)], &none()).unwrap();
    assert_eq!(server.requests().len(), 4);
}

#[test]
fn a_write_tells_its_notes_in_their_order() {
    let changes = [
        Change::remember(note()),
        Change::delete("things", 1),
        // This is the same operation, without its own function.
        Change::operation("remember", [("topic", "a".into()), ("text", "b".into())]),
    ];
    let two = concat!(
        r#"[{"id":"12","version":1,"changed":true,"later":{"a":1}},"#,
        r#"{"id":"9223372036854775807","version":4,"changed":false}]"#,
    );
    let result = write(&saved(Some(two)), &changes).unwrap();
    let notes = result.notes.as_deref().unwrap();
    let seen: Vec<_> = notes.iter().map(|note| (note.id, note.version, note.changed)).collect();
    assert_eq!(seen, [(Some(12), 1, true), (Some(i64::MAX), 4, false)]);
    assert_eq!(format!("{:?}", notes[0]), "SavedNote(id 12, version 1, changed: true)");
    assert!(result.other.is_empty(), "the client reads this member");
    assert_eq!(result.change, Some(7));

    // Without a note there is nothing to tell. With one, a missing member is not an empty list.
    let delete = [Change::delete("things", 1)];
    assert_eq!(write(&saved(None), &delete).unwrap().notes, Some(Vec::new()));
    assert_eq!(dry_run(&planned(None), &delete).unwrap().notes, Some(Vec::new()));
    assert_eq!(write(&saved(None), &changes).unwrap().notes, None);
    assert_eq!(write(&saved(Some("null")), &changes).unwrap().notes, None);
    assert_eq!(dry_run(&planned(None), &changes).unwrap().notes, None);
}

#[test]
fn only_a_dry_run_can_leave_out_the_id_of_a_note() {
    let changes = [Change::remember(note())];
    for new in [r#"[{"id":null,"version":1,"changed":true}]"#, r#"[{"version":1,"changed":true}]"#]
    {
        let plan = dry_run(&planned(Some(new)), &changes).unwrap();
        let [planned_note] = plan.notes.as_deref().unwrap() else { panic!("there is not one") };
        assert_eq!((planned_note.id, planned_note.version), (None, 1));
        assert_eq!(format!("{planned_note:?}"), "SavedNote(version 1, changed: true)");
        let error = write(&saved(Some(new)), &changes).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome);
    }
    let plan = dry_run(&planned(Some(ONE)), &changes).unwrap();
    assert_eq!(plan.notes.unwrap()[0].id, Some(12));
}

#[test]
fn wrong_notes_of_a_write_are_a_wrong_answer() {
    let changes = [Change::remember(note())];
    for wrong in [
        "{}",
        "1",
        "[]",
        "[1]",
        r#"[{"id":"0","version":1,"changed":true}]"#,
        r#"[{"id":"01","version":1,"changed":true}]"#,
        r#"[{"id":"-1","version":1,"changed":true}]"#,
        r#"[{"id":"private","version":1,"changed":true}]"#,
        r#"[{"id":12,"version":1,"changed":true}]"#,
        r#"[{"id":"12","changed":true}]"#,
        r#"[{"id":"12","version":"1","changed":true}]"#,
        r#"[{"id":"12","version":-1,"changed":true}]"#,
        r#"[{"id":"12","version":1}]"#,
        r#"[{"id":"12","version":1,"changed":"private"}]"#,
        r#"[{"id":"12","version":1,"Changed":true,"changed":true}]"#,
        // Only the position tells which note is which.
        r#"[{"id":"12","version":1,"changed":true},{"id":"13","version":1,"changed":true}]"#,
    ] {
        let error = write(&saved(Some(wrong)), &changes).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{wrong}");
        assert_hides(&error);
        let server = Server::with_json(saved(Some(wrong)));
        let error = server.client().remember(&note(), &none()).unwrap_err();
        assert_eq!((error.kind(), error.op()), (Kind::UnknownOutcome, Some("remember")), "{wrong}");
        assert_eq!(server.requests().len(), 1, "{wrong}");
        // A dry run saves nothing, so its outcome is not unknown.
        let error = dry_run(&planned(Some(wrong)), &changes).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{wrong}");
        assert_hides(&error);
    }
    // Nothing of an answer with a name twice counts, so it does not tell either that it is one to a dry run.
    let twice = Some(r#"[{"id":"12","id":"13","version":1,"changed":true}]"#);
    let of_write = write(&saved(twice), &changes).unwrap_err();
    let of_dry_run = dry_run(&planned(twice), &changes).unwrap_err();
    for error in [of_write, of_dry_run] {
        assert_eq!((error.kind(), error.code()), (Kind::UnknownOutcome, Some("repeated_name")));
        assert_hides(&error);
    }
    // A note that nobody sent.
    assert!(write(&saved(Some(ONE)), &[Change::delete("things", 1)]).is_err());
}

#[test]
fn a_repeated_answer_does_not_tell_the_notes() {
    let server = with_keys(|request, write| match write {
        1 => Reply::nothing(request),
        _ => Reply::json(request, SAVED).with("Honk-Replayed", "yes"),
    });
    let changes = [Change::remember(note()), Change::delete("things", 1)];
    let result = key_client(&server).write(&changes, &none()).unwrap();
    assert!(result.replayed);
    assert_eq!(result.notes, None);
    let sent = writes(&server);
    assert_eq!(sent.len(), 2);
    assert!(sent[0].header(KEY).is_some());
    assert_eq!((sent[0].header(KEY), &sent[0].body), (sent[1].header(KEY), &sent[1].body));

    // It is the same for a write without a note.
    let server = Server::replaying(SAVED, &["yes"]);
    let result = server.client_with_keys().write(&[Change::delete("things", 1)], &none()).unwrap();
    assert_eq!(result.notes, None);
}

#[test]
fn an_answer_to_remember_without_its_note_is_an_unknown_outcome() {
    for write_keys in [false, true] {
        for values in [&["yes"][..], &[]] {
            for notes in [None, Some("null"), Some("[]")] {
                let server = Server::replaying(saved(notes), values);
                let db = server.client_with(Options::new().write_keys(write_keys));
                let error = db.remember(&note(), &none()).unwrap_err();
                assert_eq!((error.kind(), error.op()), (Kind::UnknownOutcome, Some("remember")));
                assert_hides(&error);
                assert_eq!(server.requests().len(), 1, "it is not sent again");
            }
        }
    }
    // With its note, the answer is right, but it is not a repeated one.
    let server = Server::replaying(saved(Some(ONE)), &["yes"]);
    let result = server.client_with_keys().remember(&note(), &none()).unwrap();
    assert_eq!((result.replayed, result.notes.unwrap()[0].id), (false, Some(12)));
}

#[test]
fn remember_has_no_key_and_is_sent_only_one_time() {
    let server = with_keys(|request, _| Reply::json(request, saved(Some(ONE))));
    let db = key_client(&server);
    let result = db.remember(&note(), &none()).unwrap();
    assert_eq!(result.notes.unwrap()[0].id, Some(12));
    assert_eq!(server.requests().len(), 1, "it does not ask the server about keys");
    // A general write has a key, also with a note in it. Then the client knows that the server has keys.
    db.write(&[Change::remember(note())], &none()).unwrap();
    db.remember(&note(), &none()).unwrap();
    let has_key: Vec<bool> =
        writes(&server).iter().map(|request| request.header(KEY).is_some()).collect();
    assert_eq!(has_key, [false, true, false]);

    for lose in LOST {
        for write_keys in [false, true] {
            let server = with_keys(move |request, _| lose(request));
            let db = server.client_with(Options::new().write_keys(write_keys));
            let error = db.remember(&note(), &none()).unwrap_err();
            assert_eq!((error.kind(), error.op()), (Kind::UnknownOutcome, Some("remember")));
            assert_hides(&error);
            let requests = server.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].header(KEY), None);
        }
    }
    // A busy server saved nothing, but the program decides about a second call.
    let server =
        with_keys(|request, _| Reply::error(request, 503, "busy").with("Retry-After", "0"));
    let error = key_client(&server).remember(&note(), &none()).unwrap_err();
    assert_eq!((error.kind(), server.requests().len()), (Kind::Busy, 1));
}

#[test]
fn a_reused_connection_that_breaks_gets_no_second_note() {
    for write_keys in [false, true] {
        let server = Server::start(|request| match request.path.as_str() {
            "/v1/recall" => Reply::json(request, recalled("")),
            _ => Reply::nothing(request),
        });
        let db = server.client_with(Options::new().write_keys(write_keys));
        db.recall(&Recall::new()).unwrap();
        let error = db.remember(&note(), &none()).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome);
        let requests = server.requests();
        assert_eq!(requests.len(), 2, "exactly one request has the note");
        assert_eq!(requests[0].connection, requests[1].connection);
    }
}

#[test]
fn forget_follows_the_rules_of_a_write() {
    for lose in LOST {
        let server = with_keys(move |request, _| lose(request));
        let error = server.client().forget(7, 3, &none()).unwrap_err();
        assert_eq!((error.kind(), error.op()), (Kind::UnknownOutcome, Some("forget")));
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].header(KEY), None);

        let server = with_keys(move |request, write| match write {
            1 => lose(request),
            _ => Reply::json(request, SAVED).with("Honk-Replayed", "yes"),
        });
        assert!(key_client(&server).forget(7, 3, &none()).unwrap().replayed);
        let sent = writes(&server);
        assert_eq!(sent.len(), 2);
        assert!(sent[0].header(KEY).is_some());
        assert_eq!(sent[0].header(KEY), sent[1].header(KEY));
    }
    for (status, code, kind) in
        [(404, "record_not_found", Kind::Request), (409, "record_changed", Kind::RecordChanged)]
    {
        let server = Server::start(move |request| Reply::error(request, status, code));
        let error = server.client().forget(7, 3, &none()).unwrap_err();
        assert_eq!((error.kind(), error.code()), (kind, Some(code)));
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn another_note_with_the_topic_has_its_own_kind() {
    let body = concat!(
        r#"{"error":{"code":"note_exists","message":"private text","#,
        r#""hint":"private topic","position":1}}"#,
    );
    let server = Server::start(move |request| Reply::new(request, 409, "application/json", body));
    let db = server.client();
    let changes = [Change::remember(note())];
    for (error, op) in [
        (db.remember(&note(), &none()).unwrap_err(), "remember"),
        (db.write(&changes, &none()).unwrap_err(), "write"),
        (db.dry_run(&changes, &none()).unwrap_err(), "dry run"),
    ] {
        assert_eq!((error.kind(), error.code()), (Kind::NoteExists, Some("note_exists")));
        assert_eq!((error.op(), error.status()), (Some(op), Some(409)));
        assert_eq!((error.server_message(), error.server_hint()), (None, None));
        assert_eq!(error.position(), Some(1));
        let shown = error.to_string();
        assert!(shown.contains("nothing was saved"), "{shown}");
        assert!(shown.contains("The note is not in this error"), "{shown}");
        assert_hides(&error);
    }
    assert_eq!(server.requests().len(), 3, "the client neither reads the note nor sends again");

    // Only this status has the meaning.
    let server = Server::start(|request| Reply::error(request, 400, "note_exists"));
    assert_eq!(server.client().remember(&note(), &none()).unwrap_err().kind(), Kind::Request);
}

#[test]
fn a_later_answer_does_not_tell_what_happened_to_a_lost_write() {
    for code in ["note_exists", "record_changed"] {
        let server = with_keys(move |request, write| match write {
            1 => Reply::nothing(request),
            _ => Reply::error(request, 409, code),
        });
        let changes = [Change::remember(note())];
        let error = key_client(&server).write(&changes, &none()).unwrap_err();
        assert_eq!((error.kind(), error.code()), (Kind::UnknownOutcome, None), "{code}");
        assert_eq!(writes(&server).len(), 2, "{code}");
    }
}

#[test]
fn recall_reads_the_notes() {
    let more = [
        ("also", r#""private words""#),
        ("about", r#""private_things""#),
        ("space", r#""private space""#),
        ("source", r#""private source""#),
        ("pinned", "true"),
        ("until", r#""2027-06-30""#),
        ("later", r#"{"private":[1]}"#),
    ];
    let notes = format!("{},{}", note_with(&[&NOTE[..], &more[..]].concat()), note_with(&NOTE));
    let answer = format!(r#"{{"notes":[{notes}],"more":2,"from_others":1,"later":"private"}}"#);
    let result = recall(&answer).unwrap();
    assert_eq!((result.more, result.from_others), (2, 1));
    assert!(result.request_id.is_some());
    let [first, second] = &result.notes[..] else { panic!("there are not two") };
    assert_eq!((first.id, first.version), (12, 3));
    assert_eq!((first.topic.as_str(), first.text.as_str()), ("private topic", "private text"));
    assert_eq!((first.by.as_str(), first.role.as_str()), ("private-name", "write"));
    assert_eq!(first.created.to_string(), "2026-12-01T08:00:00Z");
    assert_eq!(first.updated.to_string(), "2026-12-02T08:00:00.5Z");
    assert_eq!(first.also.as_deref(), Some("private words"));
    assert_eq!(first.about.as_deref(), Some("private_things"));
    assert_eq!(first.space.as_deref(), Some("private space"));
    assert_eq!(first.source.as_deref(), Some("private source"));
    assert!(first.pinned);
    assert_eq!(first.until, Some(Until::Date(Date::new(2027, 6, 30).unwrap())));
    assert_eq!((&second.also, &second.about, &second.space), (&None, &None, &None));
    assert_eq!((&second.source, second.pinned, second.until), (&None, false, None));
    assert_eq!(format!("{second:?}"), r#"Note(id 12, version 3, role "write")"#);
    assert_eq!(format!("{result:?}"), "RecallResult(2 notes, 2 more)");

    let until = [&NOTE[..], &[("until", r#""2027-06-30T10:00:00Z""#)]].concat();
    let result = recall(&recalled(&note_with(&until))).unwrap();
    assert!(matches!(result.notes[0].until, Some(Until::Timestamp(_))));
    assert!(recall(&recalled("")).unwrap().notes.is_empty());
}

fn assert_wrong_recall(answer: &str) {
    let error = recall(answer).unwrap_err();
    assert_eq!((error.kind(), error.op()), (Kind::Protocol, Some("recall")), "{answer}");
    assert_hides(&error);
}

#[test]
fn a_note_without_one_of_its_parts_is_a_wrong_answer() {
    for (index, (name, _)) in NOTE.into_iter().enumerate() {
        let mut members = NOTE.to_vec();
        members.remove(index);
        assert_wrong_recall(&recalled(&note_with(&members)));
        for wrong in ["null", "[]", "true"] {
            members.push((name, wrong));
            assert_wrong_recall(&recalled(&note_with(&members)));
            members.pop();
        }
    }
    for id in [r#""0""#, r#""01""#, r#""private""#, "12"] {
        let members = [&NOTE[1..], &[("id", id)]].concat();
        assert_wrong_recall(&recalled(&note_with(&members)));
    }
    for member in [
        ("also", "1"),
        ("about", "{}"),
        ("space", "[]"),
        ("source", "false"),
        ("pinned", r#""private""#),
        ("until", r#""private""#),
        // Another program could read these in another way.
        ("Topic", r#""private""#),
        ("text", r#""private twice""#),
    ] {
        let members = [&NOTE[..], &[member]].concat();
        assert_wrong_recall(&recalled(&note_with(&members)));
    }
    for answer in [
        "{}",
        r#"{"more":0,"from_others":0}"#,
        r#"{"notes":[],"from_others":0}"#,
        r#"{"notes":[],"more":0}"#,
        r#"{"notes":{},"more":0,"from_others":0}"#,
        r#"{"notes":["private"],"more":0,"from_others":0}"#,
        r#"{"notes":[],"more":-1,"from_others":0}"#,
        r#"{"notes":[],"more":0,"from_others":"private"}"#,
    ] {
        assert_wrong_recall(answer);
    }
}

#[test]
fn recall_is_repeated_as_a_read() {
    let lost: [fn(&Request) -> Reply; 3] = [
        Reply::nothing,
        |request| Reply::json(request, recalled("")).without(CHECK),
        |request| Reply::error(request, 503, "busy").with("Retry-After", "0"),
    ];
    for lose in lost {
        let server = Server::start(move |request| match request.number {
            1 => lose(request),
            _ => Reply::json(request, recalled("")),
        });
        key_client(&server).recall(&Recall::new().text("days")).unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].body, requests[1].body);
        assert_ne!(requests[0].header(CHECK), requests[1].header(CHECK));
        assert!(requests.iter().all(|request| request.header(KEY).is_none()));
    }
    let server = Server::start(Reply::nothing);
    let error = server.client().recall(&Recall::new()).unwrap_err();
    // It changes nothing, so its outcome is never unknown.
    assert_eq!((error.kind(), server.requests().len()), (Kind::Connection, 3));
    for (status, code, kind) in [
        (400, "invalid_request", Kind::Request),
        (403, "not_allowed", Kind::Auth),
        (500, "internal", Kind::Server),
    ] {
        let server = Server::start(move |request| Reply::error(request, status, code));
        let error = server.client().recall(&Recall::new()).unwrap_err();
        assert_eq!((error.kind(), error.code()), (kind, Some(code)));
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn no_summary_and_no_error_shows_a_note() {
    let new = NewNote::new("private topic", "private text")
        .also("private words")
        .about("private_things")
        .space("private space")
        .source("private source");
    let ask = Recall::new()
        .text("private text")
        .topic("private topic")
        .about("private_things")
        .space("private space");
    let changes = [Change::remember(new.clone())];
    let result = recall(&recalled(&note_with(&NOTE))).unwrap();
    let until = Until::from(Date::new(2027, 6, 30).unwrap());
    hides(&format!("{new:#?}{ask:#?}{changes:?}{result:?}{result:#?}{:?}", result.notes));
    assert_eq!(format!("{new:?} {ask:?} {until:?}"), "NewNote Recall Until");

    let replies: [fn(&Request) -> Reply; 5] = [
        Reply::nothing,
        |request| Reply::json(request, r#"{"private text":"private topic"}"#),
        |request| Reply::json(request, "private text"),
        |request| Reply::error(request, 409, "note_exists"),
        |request| Reply::error(request, 400, "invalid_request"),
    ];
    for reply in replies {
        let server = Server::start(reply);
        let db = server.client();
        assert_hides(&db.remember(&new, &none()).unwrap_err());
        assert_hides(&db.write(&changes, &none()).unwrap_err());
        assert_hides(&db.dry_run(&changes, &none()).unwrap_err());
        assert_hides(&db.recall(&ask).unwrap_err());
    }
    // The client makes these errors before it sends.
    let server = Server::with_json(SAVED);
    let large = NewNote::new("private topic", "private".repeat(1 << 20));
    assert_hides(&server.client().remember(&large, &none()).unwrap_err());
    let large = Recall::new().text("private".repeat(1 << 20));
    assert_hides(&server.client().recall(&large).unwrap_err());
    assert_eq!(server.connections(), 0);
}

#[test]
fn a_server_tells_if_it_has_memory() {
    let info =
        |more: &str| Server::with_json(format!(r#"{{"version":"0"{more}}}"#)).client().info();
    assert!(info(r#","memory":true"#).unwrap().memory);
    for no in ["", r#","memory":false"#, r#","memory":null"#] {
        assert!(!info(no).unwrap().memory, "{no}");
    }
    assert_eq!(info(r#","memory":"private""#).unwrap_err().kind(), Kind::Protocol);
}

#[test]
fn links_and_vectors_send_exactly_these_bytes() {
    let server = Server::start(|request| match request.path.as_str() {
        "/v1/recall" => Reply::json(request, recalled("")),
        _ => Reply::json(request, saved(Some(ONE))),
    });
    let db = server.client();
    let vector = || Vector::new("my-model", [0.12, -0.5]);
    db.remember(&note().links([7, i64::MAX]).vector(vector()), &none()).unwrap();
    // The server decides about the number of links.
    db.remember(&note().links([]).vector(Vector::new("m", [0.0])), &none()).unwrap();
    db.recall(&Recall::new().text("when").vector(vector())).unwrap();
    // Numbers of 32 bits go out as the same numbers of 64 bits.
    db.recall(&Recall::new().vector(Vector::new("m", [0.1_f32, 2.0]))).unwrap();
    let bodies: Vec<String> =
        server.requests().iter().map(|request| request.text().to_owned()).collect();
    let expected = [
        concat!(
            r#"{"changes":[{"op":"remember","links":["7","9223372036854775807"],"#,
            r#""text":"On Tuesday.","topic":"delivery days","#,
            r#""vector":{"model":"my-model","values":[0.12,-0.5]}}]}"#,
        ),
        concat!(
            r#"{"changes":[{"op":"remember","links":[],"text":"On Tuesday.","#,
            r#""topic":"delivery days","vector":{"model":"m","values":[0.0]}}]}"#,
        ),
        r#"{"text":"when","vector":{"model":"my-model","values":[0.12,-0.5]}}"#,
        r#"{"vector":{"model":"m","values":[0.10000000149011612,2.0]}}"#,
    ];
    assert_eq!(bodies, expected);
}

#[test]
fn each_number_of_a_vector_can_be_read_again_exactly() {
    let values = [
        0.0,
        -0.0,
        0.1,
        0.30000000000000004,
        1.0 / 3.0,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        1e21,
        -1e-7,
    ];
    let server = Server::with_json(recalled(""));
    server.client().recall(&Recall::new().vector(Vector::new("m", values))).unwrap();
    let requests = server.requests();
    let (_, sent) = requests[0].text().split_once(r#""values":["#).unwrap();
    let sent = sent.strip_suffix("]}}").unwrap().split(',');
    let sent: Vec<u64> = sent.map(|text| text.parse::<f64>().unwrap().to_bits()).collect();
    assert_eq!(sent, values.map(f64::to_bits));
}

#[test]
fn wrong_links_and_vectors_are_not_sent() {
    let server = Server::with_json(SAVED);
    let db = server.client();
    for id in [0, -1, i64::MIN] {
        let error = db.remember(&note().links([7, id]), &none()).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{id}");
    }
    let args = [("topic", "a".into()), ("text", "b".into()), ("links", vec!["7", "01"].into())];
    let raw = Change::operation("remember", args);
    assert_eq!(db.write(&[raw], &none()).unwrap_err().kind(), Kind::Request);
    for vector in [Vector::new("private-model", Vec::<f64>::new()), Vector::new(" ", [0.25])] {
        let new = note().vector(vector.clone());
        for error in [
            db.remember(&new, &none()).unwrap_err(),
            db.write(&[Change::remember(new.clone())], &none()).unwrap_err(),
            db.dry_run(&[Change::remember(new.clone())], &none()).unwrap_err(),
            db.recall(&Recall::new().vector(vector.clone())).unwrap_err(),
        ] {
            assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{error}");
            assert_hides(&error);
        }
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let vector = Vector::new("private-model", [0.25, value]);
        let new = note().vector(vector.clone());
        for error in [
            db.remember(&new, &none()).unwrap_err(),
            db.write(&[Change::remember(new.clone())], &none()).unwrap_err(),
            db.dry_run(&[Change::remember(new.clone())], &none()).unwrap_err(),
            db.recall(&Recall::new().vector(vector.clone())).unwrap_err(),
        ] {
            assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{value}: {error}");
            assert!(error.to_string().contains("finite"), "{value}: {error}");
            assert!(!error.to_string().contains("0.25"), "{value}: {error}");
            assert_hides(&error);
        }
    }
    assert_eq!(server.connections(), 0);
}

#[test]
fn recall_reads_the_links_of_a_note() {
    let links = |links: &str| {
        let members = [&NOTE[..], &[("links", links)]].concat();
        recall(&recalled(&note_with(&members)))
    };
    let found = links(r#"["7","9223372036854775807"]"#).unwrap();
    assert_eq!(found.notes[0].links, [7, i64::MAX]);
    assert!(links("[]").unwrap().notes[0].links.is_empty());
    assert!(recall(&recalled(&note_with(&NOTE))).unwrap().notes[0].links.is_empty());
    for wrong in [r#""7""#, "[7]", r#"["0"]"#, r#"["07"]"#, r#"["private"]"#, "[null]", "{}"] {
        let error = links(wrong).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{wrong}");
        assert_hides(&error);
    }
}

#[test]
fn the_record_and_the_citations_send_exactly_these_bytes() {
    let server = Server::start(|request| match request.path.as_str() {
        "/v1/recall" => Reply::json(request, recalled("")),
        _ => Reply::json(request, saved(Some(ONE))),
    });
    let db = server.client();
    let new = note().about("customers").record(i64::MAX).cites(["orders/17"]);
    db.remember(&new, &none()).unwrap();
    db.remember(&note().cites(Vec::<String>::new()), &none()).unwrap();
    db.recall(&Recall::new().about("orders").record(7).ids([1, 2]).steps(true)).unwrap();
    // The server decides about a record without its collection.
    db.recall(&Recall::new().record(7).steps(false)).unwrap();
    let bodies: Vec<String> =
        server.requests().iter().map(|request| request.text().to_owned()).collect();
    let expected = [
        concat!(
            r#"{"changes":[{"op":"remember","about":"customers","cites":["orders/17"],"#,
            r#""record":9223372036854775807,"text":"On Tuesday.","topic":"delivery days"}]}"#,
        ),
        r#"{"changes":[{"op":"remember","cites":[],"text":"On Tuesday.","topic":"delivery days"}]}"#,
        r#"{"about":"orders","ids":[1,2],"record":7,"steps":true}"#,
        r#"{"record":7,"steps":false}"#,
    ];
    assert_eq!(bodies, expected);
}

#[test]
fn a_wrong_record_or_citation_is_not_sent() {
    let server = Server::with_json(SAVED);
    let db = server.client();
    let refused = |result: Result<(), Error>, way: &str| {
        let error = result.unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{way}: {error}");
        assert_hides(&error);
    };
    for id in [0, -1, i64::MIN] {
        let way = id.to_string();
        refused(db.remember(&note().record(id), &none()).map(drop), &way);
        refused(db.recall(&Recall::new().about("a").record(id)).map(drop), &way);
        refused(db.recall(&Recall::new().ids([1, id])).map(drop), &way);
    }
    refused(db.recall(&Recall::new().ids([])).map(drop), "no ids");
    for blank in ["", " \n"] {
        refused(db.remember(&note().cites(["orders/17", blank]), &none()).map(drop), blank);
    }
    let json = |text: &str| Value::from(Json::parse(text).unwrap());
    let raw = |member: &str, value: Value| {
        let args = [("topic", "a".into()), ("text", "b".into()), (member, value)];
        Change::operation("remember", args)
    };
    for value in [
        "".into(),
        "01".into(),
        "orders/17".into(),
        "9223372036854775808".into(),
        true.into(),
        1.0.into(),
        vec![1].into(),
        Record::new().into(),
        json("null"),
        json("1e0"),
    ] {
        let way = format!("the record {value:?}");
        refused(db.write(&[raw("record", value.clone())], &none()).map(drop), &way);
        refused(db.dry_run(&[raw("record", value)], &none()).map(drop), &way);
    }
    for value in [
        "orders/17".into(),
        vec![1].into(),
        vec![Some("a/1"), None].into(),
        Record::new().into(),
        json("null"),
        json(r#"["a/1",""]"#),
        json(r#"{"a":"a/1"}"#),
    ] {
        let way = format!("the citations {value:?}");
        refused(db.write(&[raw("cites", value)], &none()).map(drop), &way);
    }
    assert_eq!(server.connections(), 0);
    for (member, value) in
        [("record", json("3")), ("record", "3".into()), ("cites", json(r#" ["a/1"]"#))]
    {
        db.write(&[raw(member, value)], &none()).unwrap();
    }
}

#[test]
fn recall_reads_the_record_and_the_citations_of_a_note() {
    let with =
        |members: &[(&str, &str)]| recall(&recalled(&note_with(&[&NOTE[..], members].concat())));
    let found = with(&[("record", r#""8""#), ("cites", r#"["orders/17"]"#)]).unwrap();
    assert_eq!(found.notes[0].record, Some(8));
    assert_eq!(found.notes[0].cites, ["orders/17"]);
    let found = with(&[]).unwrap();
    assert_eq!((found.notes[0].record, found.notes[0].cites.len()), (None, 0));
    for (member, wrong) in [
        ("record", r#""0""#),
        ("record", "8"),
        ("record", "null"),
        ("record", r#""private/7""#),
        ("cites", "null"),
        ("cites", r#""private/7""#),
        ("cites", "[1]"),
    ] {
        let error = with(&[(member, wrong)]).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{member}: {wrong}");
        assert_hides(&error);
    }
}

#[test]
fn recall_reads_its_steps() {
    let with = |steps: &str| {
        recall(&format!(r#"{{"notes":[],"more":0,"from_others":0,"steps":{steps}}}"#))
    };
    let start = r#"{"record":"private/17","by":"start"}"#;
    let found = with(&format!(
        "[{start},{},{},{}]",
        r#"{"record":"customers/3","by":"data","from":0}"#,
        r#"{"note":"9007199254740993","by":"words","from":1,"score":4.21}"#,
        r#"{"note":"5","by":"a later way","score":0,"new":1}"#,
    ))
    .unwrap();
    type Seen<'a> = (Option<i64>, Option<&'a str>, &'a str, Option<usize>, Option<f64>);
    fn see(step: &RecallStep) -> Seen<'_> {
        (step.note, step.record.as_deref(), &step.by, step.from, step.score)
    }
    let seen: Vec<Seen<'_>> = found.steps.iter().map(see).collect();
    let expected = [
        (None, Some("private/17"), "start", None, None),
        (None, Some("customers/3"), "data", Some(0), None),
        (Some(9_007_199_254_740_993), None, "words", Some(1), Some(4.21)),
        (Some(5), None, "a later way", None, Some(0.0)),
    ];
    assert_eq!(seen, expected);
    hides(&format!("{:?}{found:?}", found.steps));
    // The server leaves out an empty list.
    assert!(recall(&recalled("")).unwrap().steps.is_empty());
    for wrong in [
        "null",
        "1",
        r#"{"by":"start"}"#,
        r#"{"record":"private/1"}"#,
        r#"{"record":"a/1","note":"1","by":"x"}"#,
        r#"{"record":1,"by":"x"}"#,
        r#"{"record":"","by":"x"}"#,
        r#"{"record":null,"note":"1","by":"x"}"#,
        r#"{"note":1,"by":"x"}"#,
        r#"{"note":"0","by":"x"}"#,
        r#"{"record":"a/1","by":null}"#,
        r#"{"record":"a/1","by":"x","score":"1"}"#,
        r#"{"record":"a/1","by":"x","score":null}"#,
        r#"{"record":"a/1","by":"x","score":1e999}"#,
        // A program follows the steps back, so this must come to an end.
        r#"{"record":"a/1","by":"x","from":1}"#,
        r#"{"record":"a/1","by":"x","from":2}"#,
        r#"{"record":"a/1","by":"x","from":-1}"#,
        r#"{"record":"a/1","by":"x","from":"0"}"#,
        r#"{"record":"a/1","by":"x","from":null}"#,
        r#"{"record":"a/1","by":"x","from":0.0}"#,
    ] {
        let error = with(&format!("[{start},{wrong}]")).unwrap_err();
        assert_eq!((error.kind(), error.op()), (Kind::Protocol, Some("recall")), "{wrong}");
        assert_hides(&error);
    }
    assert!(with("null").is_err() && with("{}").is_err());
}

#[test]
fn no_summary_and_no_error_shows_a_vector() {
    let vector = Vector::new("private-model", [0.8125, -0.5]);
    assert_eq!(format!("{vector:?} {vector:#?}"), "Vector(2 numbers) Vector(2 numbers)");
    let new = note().vector(vector.clone());
    let ask = Recall::new().vector(vector);
    let changes = [Change::remember(new.clone())];
    let shown = format!("{new:?}{ask:?}{changes:?}");
    hides(&shown);
    assert!(!shown.contains("0.8125"), "{shown}");
    let replies: [fn(&Request) -> Reply; 3] = [
        Reply::nothing,
        |request| Reply::json(request, "private 0.8125"),
        |request| Reply::error(request, 400, "invalid_request"),
    ];
    for reply in replies {
        let server = Server::start(reply);
        let db = server.client();
        for error in [
            db.remember(&new, &none()).unwrap_err(),
            db.write(&changes, &none()).unwrap_err(),
            db.recall(&ask).unwrap_err(),
        ] {
            assert_hides(&error);
            assert!(!format!("{error}{error:?}").contains("0.8125"));
        }
    }
}
