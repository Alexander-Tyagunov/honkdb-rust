//! `Options::write_keys`: when the client sends a write again, what it sends, and what it reports.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::{CHECK, EMPTY_QUERY, Reply, Request, SAVED, Server, TOKEN};
use lobsterdb::{
    Change, Client, Error, FilePlace, Kind, NewFile, Options, Query, Record, Value, WriteOptions,
    WriteResult,
};

const KEY: &str = "Idempotency-Key";
const RECORD: &str = concat!(
    r#"{"columns":["id","n"],"types":["int","int"],"rows":[["7","1"]],"#,
    r#""stats":{"rows":1,"truncated":false}}"#,
);

type Answer = fn(&Request) -> Reply;

/// What `/v1/info` says. `idempotency` is JSON. Each answer has another `instance`, as after a new start.
fn info(request: &Request, idempotency: &str) -> Reply {
    let instance = format!("{:032x}", request.number);
    let body = format!(
        r#"{{"name":"lobsterdb","version":"0.2.0","api":"1","instance":"{instance}",
        "token":{{"name":"test","role":"write","database_role":null,"can":null,"last_day":null}},
        "idempotency":{idempotency},"request_check":true,"limits":{{"rows":100000}}}}"#
    );
    Reply::json(request, body)
}

fn hour(request: &Request) -> Reply {
    info(request, r#"{"seconds":3600}"#)
}

fn saved(request: &Request) -> Reply {
    Reply::json(request, SAVED)
}

/// The answer that the server kept. `ids` is JSON.
fn kept(request: &Request, ids: &str) -> Reply {
    let body = format!(
        r#"{{"committed":true,"inserted_ids":{ids},"change":7,"defaults_complete":false}}"#
    );
    Reply::json(request, body).with("Lobster-Replayed", "yes")
}

/// Both functions get the number of their request, starting with 1.
fn start_with(
    info: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static,
    write: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static,
) -> Server {
    let (infos, writes) = (AtomicUsize::new(0), AtomicUsize::new(0));
    Server::start(move |request| match request.path.as_str() {
        "/v1/info" => info(request, infos.fetch_add(1, Ordering::SeqCst) + 1),
        "/v1/write" => write(request, writes.fetch_add(1, Ordering::SeqCst) + 1),
        "/v1/query" => Reply::json(request, RECORD),
        path => panic!("no test asks for {path}"),
    })
}

/// A server that keeps keys for an hour.
fn start(write: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> Server {
    start_with(|request, _| hour(request), write)
}

fn client(server: &Server) -> Client {
    server.client_with(Options::new().write_keys(true))
}

fn write(db: &Client) -> Result<WriteResult, Error> {
    let insert = |n: i64| Change::insert("things", Record::from([("n", n.into())]));
    db.write(&[insert(1), insert(2)], &WriteOptions::new())
}

/// Adds the number of the run to `n`, and tells how many times the function ran.
fn edit(db: &Client) -> (Result<Option<WriteResult>, Error>, i64) {
    let mut runs = 0;
    let result = db.edit("counters", 7, &["n"], &WriteOptions::new(), |record| {
        runs += 1;
        let n = record.get("n").and_then(Value::as_int).unwrap();
        Record::from([("n", (n + runs).into())])
    });
    (result, runs)
}

fn requests(server: &Server, path: &str) -> Vec<Request> {
    server.requests().into_iter().filter(|request| request.path == path).collect()
}

/// The numbers of requests to `/v1/info` and to `/v1/write`.
fn counts(server: &Server) -> (usize, usize) {
    (requests(server, "/v1/info").len(), requests(server, "/v1/write").len())
}

/// Fails when an error has the token, a key or a text of the server.
fn assert_hides(server: &Server, error: &Error) {
    let shown = format!("{error}{error:?}{error:#?}");
    assert!(!shown.contains(TOKEN) && !shown.contains("private"), "{shown}");
    for request in requests(server, "/v1/write") {
        assert!(!request.header(KEY).is_some_and(|key| shown.contains(key)), "{shown}");
    }
}

/// Fails when an error is not an unknown outcome, or has a part of a later answer.
fn assert_unknown(server: &Server, error: &Error, way: &str) {
    assert_eq!(error.kind(), Kind::UnknownOutcome, "{way}: {error}");
    assert_eq!((error.status(), error.request_id()), (None, None), "{way}");
    assert_eq!((error.server_message(), error.server_hint()), (None, None), "{way}");
    assert_hides(server, error);
}

/// Each way in which an answer can be lost.
const LOST: [(&str, Answer); 11] = [
    ("no answer", Reply::nothing),
    ("half a head", |request| Reply::raw(request, &saved(request).bytes()[..40])),
    ("a cut answer", |request| {
        let bytes = saved(request).bytes();
        Reply::raw(request, &bytes[..bytes.len() - 1])
    }),
    ("a cut error", |request| {
        let bytes = Reply::error(request, 409, "not_unique").bytes();
        Reply::raw(request, &bytes[..bytes.len() - 1])
    }),
    ("a proxy", |request| {
        Reply::raw(request, "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 3\r\n\r\nbad")
    }),
    ("another form", |request| Reply::raw(request, "HTTP/1.0 504 Gateway Timeout\r\n\r\n")),
    ("no check", |request| saved(request).without(CHECK)),
    ("another check", |request| saved(request).without(CHECK).with(CHECK, &"0".repeat(32))),
    ("two checks", |request| saved(request).with(CHECK, request.header(CHECK).unwrap())),
    ("an error without the check", |request| {
        Reply::error(request, 409, "record_changed").without(CHECK)
    }),
    ("busy without the check", |request| {
        Reply::error(request, 503, "busy").without(CHECK).with("Retry-After", "9")
    }),
];

#[test]
fn a_write_has_no_key_without_the_option() {
    for (way, lose) in LOST {
        let server = start(move |request, _| lose(request));
        for db in [server.client(), server.client_with(Options::new().write_keys(false))] {
            assert_unknown(&server, &write(&db).unwrap_err(), way);
            assert_unknown(&server, &edit(&db).0.unwrap_err(), way);
        }
        assert_eq!(counts(&server), (0, 4), "{way}");
        assert!(server.requests().iter().all(|request| request.header(KEY).is_none()), "{way}");
    }
}

#[test]
fn a_lost_answer_is_asked_for_again_with_the_same_key_and_body() {
    for (way, lose) in LOST {
        let server = start(move |request, write| match write {
            1 | 2 => lose(request),
            _ => kept(request, r#"["0","12"]"#),
        });
        let result = write(&client(&server)).unwrap();
        assert!(result.replayed && result.defaults.is_empty(), "{way}");
        assert_eq!(result.inserted_ids, [None, Some(12)], "{way}");
        assert_eq!(result.change, Some(7), "{way}");

        // The client asks the server about keys again before each repetition.
        let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
        let pair = ["/v1/info", "/v1/write"];
        assert_eq!(paths, [pair, pair, pair].concat(), "{way}");
        let writes = requests(&server, "/v1/write");
        assert!(writes[0].header(KEY).is_some(), "{way}");
        for request in &writes {
            assert_eq!(request.header(KEY), writes[0].header(KEY), "{way}");
            assert_eq!(request.body, writes[0].body, "{way}");
            assert_eq!(request.header("Authorization"), writes[0].header("Authorization"));
        }
        let checks: HashSet<_> = writes.iter().map(|request| request.header(CHECK)).collect();
        assert_eq!(checks.len(), 3, "{way}: each try has its own check");
        let connections: HashSet<_> = writes.iter().map(|request| request.connection).collect();
        assert_eq!(connections.len(), 3, "{way}: each try has its own connection");
    }
}

#[test]
fn a_repetition_can_be_the_first_one_that_saves() {
    let server = start(|request, write| match write {
        1 => Reply::nothing(request),
        _ => saved(request),
    });
    assert!(!write(&client(&server)).unwrap().replayed);
    assert_eq!(counts(&server), (2, 2));
}

#[test]
fn each_write_has_its_own_key_and_other_calls_have_none() {
    let server = Server::start(|request| match request.path.as_str() {
        "/v1/info" => hour(request),
        "/v1/write" if !request.text().contains("dry_run") => saved(request),
        "/v1/query" => Reply::json(request, EMPTY_QUERY),
        _ => Reply::nothing(request),
    });
    let db = client(&server);
    let (changes, none) = ([Change::delete("things", 1)], WriteOptions::new());
    let place = FilePlace::new("things", 1, "scan");
    db.dry_run(&changes, &none).unwrap_err();
    db.upload_file(&place, &NewFile::new("a.txt", "a")).unwrap_err();
    db.backup().unwrap_err();
    let others = server.requests();
    assert_eq!(others.len(), 3, "no other call asks for keys or is repeated");
    assert!(others.iter().all(|request| request.header(KEY).is_none()));

    for _ in 0..50 {
        db.write(&changes, &none).unwrap();
    }
    let mut keys = HashSet::new();
    // The first one is the dry run.
    for request in &requests(&server, "/v1/write")[1..] {
        let key = request.header(KEY).unwrap().to_owned();
        assert_eq!(key.len(), 22);
        assert!(key.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)));
        keys.insert(key);
    }
    assert_eq!((keys.len(), counts(&server).0), (50, 1));
}

#[test]
fn a_complete_answer_is_never_asked_for_again() {
    // These tell that nothing was saved.
    let refusals = [
        (409, "key_reused", Kind::Request),
        (409, "record_changed", Kind::RecordChanged),
        (409, "roles_can_use", Kind::RolesCanUse),
        (400, "same_name", Kind::Request),
        (403, "owner_only", Kind::Auth),
        (409, "name_retired", Kind::Request),
        (422, "too_many_renames", Kind::Request),
        (409, "note_exists", Kind::NoteExists),
        (400, "invalid_request", Kind::Request),
        (403, "not_allowed", Kind::Auth),
        (429, "rate_limited", Kind::Busy),
        (503, "busy", Kind::Busy),
        (507, "disk_full", Kind::Server),
        // The API does not promise it for this one.
        (500, "internal", Kind::UnknownOutcome),
        // The client does not know what this one means.
        (409, "a_code_of_later", Kind::UnknownOutcome),
    ];
    for (status, code, kind) in refusals {
        let server =
            start(move |request, _| Reply::error(request, status, code).with("Retry-After", "0"));
        let error = write(&client(&server)).unwrap_err();
        assert_eq!((error.kind(), error.code()), (kind, Some(code)), "{error}");
        assert_eq!((error.status(), counts(&server)), (Some(status), (1, 1)), "{code}");
        assert_hides(&server, &error);
    }

    let others: [(&str, Answer); 7] = [
        ("too many bytes", |request| Reply::json(request, " ".repeat((17 << 20) + 1))),
        ("too many levels", |request| Reply::json(request, "[".repeat(132) + &"]".repeat(132))),
        ("no code", |request| Reply::new(request, 409, "application/json", "{}")),
        ("a wrong body", |request| Reply::json(request, r#"{"committed":false}"#)),
        ("a name two times", |request| {
            Reply::json(request, r#"{"committed":true,"committed":true}"#)
        }),
        ("another API", |request| saved(request).without("Lobster-Api-Version")),
        ("a redirect", |request| {
            Reply::new(request, 307, "text/plain", "").with("Location", "/v1/write")
        }),
    ];
    for (way, answer) in others {
        let server = start(move |request, _| answer(request));
        let error = write(&client(&server)).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{way}: {error}");
        assert_eq!(counts(&server), (1, 1), "{way}");
        assert_hides(&server, &error);
    }
}

#[test]
fn after_a_lost_answer_only_a_good_one_helps() {
    let answers: [(&str, Answer); 18] = [
        ("the same name", |request| Reply::error(request, 400, "same_name")),
        ("only the owner", |request| Reply::error(request, 403, "owner_only")),
        ("an old name", |request| Reply::error(request, 409, "name_retired")),
        ("many renames", |request| Reply::error(request, 422, "too_many_renames")),
        ("changed", |request| Reply::error(request, 409, "record_changed")),
        ("a used key", |request| Reply::error(request, 409, "key_reused")),
        ("roles", |request| Reply::error(request, 409, "roles_can_use")),
        ("another note", |request| Reply::error(request, 409, "note_exists")),
        ("a new code", |request| Reply::error(request, 409, "a_code_of_later")),
        ("the token ended", |request| Reply::error(request, 401, "unauthorized")),
        ("no right", |request| Reply::error(request, 403, "not_allowed")),
        ("wrong input", |request| Reply::error(request, 400, "invalid_request")),
        ("busy", |request| Reply::error(request, 503, "busy").with("Retry-After", "0")),
        ("a full disk", |request| Reply::error(request, 507, "disk_full")),
        ("a failure", |request| Reply::error(request, 500, "internal")),
        ("a wrong body", |request| Reply::json(request, r#"{"committed":false}"#)),
        ("a name two times", |request| {
            Reply::json(request, r#"{"committed":true,"committed":true}"#)
        }),
        ("a redirect", |request| Reply::new(request, 307, "text/plain", "")),
    ];
    for (way, answer) in answers {
        let server = start(move |request, write| match write {
            1 => Reply::nothing(request),
            _ => answer(request),
        });
        let error = write(&client(&server)).unwrap_err();
        assert_unknown(&server, &error, way);
        assert_eq!((error.op(), error.code()), (Some("write"), None), "{way}");
        assert_eq!(counts(&server), (2, 2), "{way}: no third try after a complete answer");
    }
}

/// The answer for a write that an earlier try saved.
fn unavailable(request: &Request) -> Reply {
    unavailable_with(request, 409)
}

fn unavailable_with(request: &Request, status: u16) -> Reply {
    let body = r#"{"error":{"code":"saved_answer_unavailable","message":"private text","hint":"private"}}"#;
    Reply::new(request, status, "application/json", body)
}

/// Fails when an error does not say clearly that the write is saved.
fn assert_saved(server: &Server, error: &Error, way: &str) {
    assert_eq!(error.kind(), Kind::SavedAnswerUnavailable, "{way}: {error}");
    let seen = (error.status(), error.code());
    assert_eq!(seen, (Some(409), Some("saved_answer_unavailable")), "{way}");
    assert_eq!((error.server_message(), error.server_hint()), (None, None), "{way}");
    let shown = error.to_string();
    assert!(shown.contains("the write is saved") && shown.contains("Do not send it"), "{shown}");
    assert!(!shown.contains("nothing was"), "{shown}");
    assert_hides(server, error);
}

#[test]
fn a_saved_write_without_its_answer_is_not_an_unknown_outcome() {
    for (way, lose) in LOST {
        for lost in 1..=2 {
            let server = start(
                move |request, write| {
                    if write <= lost { lose(request) } else { unavailable(request) }
                },
            );
            let error = write(&client(&server)).unwrap_err();
            assert_saved(&server, &error, way);
            assert_eq!(error.op(), Some("write"));
            // Nothing comes after it, and never another key.
            assert_eq!(counts(&server), (lost + 1, lost + 1), "{way}");
            let writes = requests(&server, "/v1/write");
            assert!(writes.iter().all(|one| one.header(KEY) == writes[0].header(KEY)), "{way}");
        }
    }
    // A server can say it at once.
    let server = start(|request, _| unavailable(request));
    assert_saved(&server, &write(&client(&server)).unwrap_err(), "at once");
    assert_eq!(counts(&server), (1, 1));
}

#[test]
fn edit_does_not_run_again_when_its_change_is_saved() {
    let server = start(|request, write| match write {
        1 => Reply::nothing(request),
        _ => unavailable(request),
    });
    let (result, runs) = edit(&client(&server));
    let error = result.unwrap_err();
    assert_saved(&server, &error, "edit");
    assert_eq!((error.op(), runs), (Some("edit"), 1));
    assert_eq!((requests(&server, "/v1/query").len(), counts(&server)), (1, (2, 2)));
}

#[test]
fn only_a_409_to_a_write_with_a_key_says_that_it_is_saved() {
    // Another status, no check or no key: the client does not know what this means.
    for status in [400, 403, 404, 422, 500, 503, 507] {
        let server =
            start(move |request, _| unavailable_with(request, status).with("Retry-After", "0"));
        let error = write(&client(&server)).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::UnknownOutcome, Some(status)), "{error}");
        assert_eq!(counts(&server), (1, 1), "{status}");
        assert_hides(&server, &error);

        let server = start(move |request, write| match write {
            1 => Reply::nothing(request),
            _ => unavailable_with(request, status),
        });
        assert_unknown(&server, &write(&client(&server)).unwrap_err(), "another status later");
        assert_eq!(counts(&server), (2, 2), "{status}");
    }
    let server = start(|request, _| unavailable(request).without(CHECK));
    assert_unknown(&server, &write(&client(&server)).unwrap_err(), "no check");
    let server = start(|request, _| unavailable(request));
    assert_eq!(write(&server.client()).unwrap_err().kind(), Kind::UnknownOutcome);
    let place = FilePlace::new("things", 1, "scan");
    let error = client(&server).upload_file(&place, &NewFile::new("a.txt", "a")).unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome);

    // A read saves nothing.
    let server = Server::start(unavailable);
    let error = client(&server).query(&Query::new("things")).unwrap_err();
    assert_eq!((error.kind(), error.status()), (Kind::Request, Some(409)));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn the_client_stops_after_three_tries() {
    for (way, lose) in LOST {
        let server = start(move |request, _| lose(request));
        let error = write(&client(&server)).unwrap_err();
        assert_unknown(&server, &error, way);
        assert_eq!(counts(&server), (3, 3), "{way}");
    }
}

#[test]
fn questions_about_keys_do_not_count_as_tries() {
    // Each question needs two requests.
    let server = start_with(
        |request, info| if info % 2 == 1 { Reply::nothing(request) } else { hour(request) },
        |request, write| if write < 3 { Reply::nothing(request) } else { saved(request) },
    );
    write(&client(&server)).unwrap();
    assert_eq!(counts(&server), (6, 3));
}

#[test]
fn a_server_without_keys_gets_no_key_and_no_second_try() {
    let answers: [(&str, Answer); 7] = [
        ("null", |request| info(request, "null")),
        ("no time", |request| info(request, "{}")),
        ("the time null", |request| info(request, r#"{"seconds":null}"#)),
        ("the time 0", |request| info(request, r#"{"seconds":0}"#)),
        ("no member", |request| Reply::json(request, r#"{"name":"lobsterdb"}"#)),
        ("no route", |request| Reply::error(request, 404, "not_found")),
        ("no right", |request| Reply::error(request, 403, "forbidden")),
    ];
    for (way, answer) in answers {
        let server = start_with(
            move |request, _| answer(request),
            |request, write| if write == 1 { saved(request) } else { Reply::nothing(request) },
        );
        let db = client(&server);
        write(&db).unwrap();
        assert_unknown(&server, &write(&db).unwrap_err(), way);
        assert_eq!(counts(&server), (1, 2), "{way}: the answer is kept");
        assert!(server.requests().iter().all(|request| request.header(KEY).is_none()), "{way}");
    }
}

#[test]
fn only_the_part_about_keys_decides_how_a_write_is_sent() {
    for strange in [
        r#""schema_changes":"add_fields""#,
        r#""schema_changes":[1,null]"#,
        r#""schema_changes":[],"schema_changes":["add_fields"]"#,
        r#""Schema_Changes":{}"#,
        r#""version":1"#,
        r#""token":{"name":"a","name":"b"}"#,
        r#""limits":null,"later":[{}]"#,
    ] {
        let answer = format!(r#"{{{strange},"idempotency":{{"seconds":3600}}}}"#);
        let server = start_with(
            move |request, _| Reply::json(request, answer.clone()),
            |request, write| if write == 1 { Reply::nothing(request) } else { kept(request, "[]") },
        );
        let db = client(&server);
        assert!(write(&db).unwrap().replayed, "{strange}");
        let writes = requests(&server, "/v1/write");
        assert_eq!(writes.len(), 2, "{strange}");
        assert!(writes[0].header(KEY).is_some(), "{strange}");
        assert_eq!(writes[0].header(KEY), writes[1].header(KEY), "{strange}");
        assert_eq!(writes[0].body, writes[1].body, "{strange}");
        if strange.contains("chema") {
            // Only this call reads the rest.
            assert_eq!(db.info().unwrap_err().kind(), Kind::Protocol, "{strange}");
        }
    }
}

#[test]
fn nothing_is_sent_when_the_question_about_keys_fails() {
    let answers: [(&str, Answer, Kind); 11] = [
        ("no answer", Reply::nothing, Kind::Connection),
        ("a failure", |request| Reply::error(request, 500, "internal"), Kind::Server),
        ("a wrong token", |request| Reply::error(request, 401, "unauthorized"), Kind::Auth),
        ("busy", |request| Reply::error(request, 503, "busy"), Kind::Busy),
        ("no JSON", |request| Reply::json(request, "{"), Kind::Protocol),
        ("another type", |request| info(request, "3600"), Kind::Protocol),
        ("a wrong time", |request| info(request, r#"{"seconds":-1}"#), Kind::Protocol),
        (
            "two times",
            |request| info(request, r#"{"seconds":3600},"idempotency":null"#),
            Kind::Protocol,
        ),
        (
            "another form of the name",
            |request| Reply::json(request, r#"{"Idempotency":{"seconds":3600}}"#),
            Kind::Protocol,
        ),
        ("no check", |request| hour(request).without(CHECK), Kind::Protocol),
        // Without the check, it does not tell that the route is missing.
        (
            "no route and no check",
            |request| Reply::error(request, 404, "not_found").without(CHECK),
            Kind::Protocol,
        ),
    ];
    for (way, answer, kind) in answers {
        let is_broken = Arc::new(AtomicBool::new(true));
        let shared = Arc::clone(&is_broken);
        let server = start_with(
            move |request, _| {
                if shared.load(Ordering::SeqCst) { answer(request) } else { hour(request) }
            },
            |request, _| saved(request),
        );
        let db = client(&server);
        for (error, op) in [(write(&db).unwrap_err(), "write"), (edit(&db).0.unwrap_err(), "edit")]
        {
            assert_eq!((error.kind(), error.op()), (kind, Some(op)), "{way}: {error}");
            assert_hides(&server, &error);
        }
        assert_eq!(counts(&server).1, 0, "{way}");

        // A failure is not kept.
        is_broken.store(false, Ordering::SeqCst);
        write(&db).unwrap();
        assert!(requests(&server, "/v1/write")[0].header(KEY).is_some(), "{way}");
    }
}

#[test]
fn there_is_no_repetition_when_the_server_has_no_keys_any_more() {
    let answers: [(&str, Answer); 6] = [
        ("null", |request| info(request, "null")),
        ("no route", |request| Reply::error(request, 404, "not_found")),
        ("a failure", |request| Reply::error(request, 500, "internal")),
        ("a wrong token", |request| Reply::error(request, 401, "unauthorized")),
        ("no answer", Reply::nothing),
        ("no check", |request| hour(request).without(CHECK)),
    ];
    for (way, answer) in answers {
        let server = start_with(
            move |request, info| if info == 1 { hour(request) } else { answer(request) },
            |request, _| Reply::nothing(request),
        );
        let error = write(&client(&server)).unwrap_err();
        assert_unknown(&server, &error, way);
        assert_eq!((error.code(), counts(&server).1), (None, 1), "{way}");
    }
}

#[test]
fn all_clones_share_what_the_server_said() {
    let server = start(|request, _| saved(request));
    let db = client(&server);
    let short = db.with_timeout(Duration::from_secs(10)).unwrap();
    for db in [&db, &db.clone(), &short] {
        write(db).unwrap();
    }
    assert_eq!(counts(&server), (1, 3));
    assert!(requests(&server, "/v1/write").iter().all(|request| request.header(KEY).is_some()));
}

#[test]
fn a_slow_answer_is_not_asked_for_again() {
    let (limit, slow) = (Duration::from_millis(600), Duration::from_secs(3));
    let server = start(move |request, _| saved(request).after(slow));
    let begin = Instant::now();
    let error = write(&client(&server).with_timeout(limit).unwrap()).unwrap_err();
    assert!(begin.elapsed() < slow, "one limit holds for all of the call");
    assert_unknown(&server, &error, "slow");
    assert_eq!(counts(&server), (1, 1));

    // The question about keys is a part of the call too.
    let server =
        start_with(move |request, _| hour(request).after(slow), |request, _| saved(request));
    let begin = Instant::now();
    let error = write(&client(&server).with_timeout(limit).unwrap()).unwrap_err();
    assert!(begin.elapsed() < slow);
    assert_eq!(error.kind(), Kind::Timeout, "{error}");
    assert!(error.to_string().ends_with("nothing was saved"), "{error}");
    assert_eq!(counts(&server).1, 0);
}

#[test]
fn no_try_starts_late_in_the_time_of_the_key() {
    // Half of a second is over before the first answer is lost. The shorter time holds.
    let late = Duration::from_millis(700);
    for (first, second) in [(1, 1), (1, 3600), (3600, 1)] {
        let server = start_with(
            move |request, count| {
                let seconds = if count == 1 { first } else { second };
                info(request, &format!(r#"{{"seconds":{seconds}}}"#))
            },
            move |request, _| Reply::nothing(request).after(late),
        );
        let error = write(&client(&server)).unwrap_err();
        assert_unknown(&server, &error, "late");
        assert_eq!(counts(&server), (2, 1), "{first} {second}");
    }
}

#[test]
fn edit_repeats_only_its_write() {
    let server = start(|request, write| match write {
        1 => Reply::error(request, 409, "record_changed"),
        2 => Reply::nothing(request),
        _ => kept(request, "[]"),
    });
    let (result, runs) = edit(&client(&server));
    assert!(result.unwrap().unwrap().replayed);
    assert_eq!((runs, requests(&server, "/v1/query").len()), (2, 2));
    let writes = requests(&server, "/v1/write");
    assert_eq!(writes.len(), 3);
    // The second run is another write.
    assert_ne!(writes[0].header(KEY), writes[1].header(KEY));
    assert_ne!(writes[0].body, writes[1].body);
    assert_eq!(writes[1].header(KEY), writes[2].header(KEY));
    assert_eq!(writes[1].body, writes[2].body);
}

#[test]
fn a_changed_record_after_a_lost_answer_ends_edit() {
    let server = start(|request, write| match write {
        1 => Reply::nothing(request),
        _ => Reply::error(request, 409, "record_changed"),
    });
    let (result, runs) = edit(&client(&server));
    let error = result.unwrap_err();
    assert_unknown(&server, &error, "changed");
    assert_eq!((error.op(), error.code(), runs), (Some("edit"), None, 1));
    assert_eq!((requests(&server, "/v1/query").len(), counts(&server)), (1, (2, 2)));
}

#[test]
fn only_one_right_header_marks_a_kept_answer() {
    let cases: [(&'static [&'static str], bool); 5] = [
        (&["yes"], true),
        (&[], false),
        (&["no"], false),
        (&["Yes"], false),
        (&["yes", "yes"], false),
    ];
    for (values, expected) in cases {
        let server = start(move |request, _| {
            values.iter().fold(saved(request), |reply, value| reply.with("Lobster-Replayed", value))
        });
        assert_eq!(write(&client(&server)).unwrap().replayed, expected, "{values:?}");
        // Without a key, the server cannot have kept an answer.
        assert!(!write(&server.client()).unwrap().replayed, "{values:?}");
    }
}
