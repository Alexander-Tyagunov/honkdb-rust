//! Lost, late and wrong answers: what the client repeats, what it reports, and what it never shows.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::{CHECK, EMPTY_QUERY, Random, Reply, Request, SAVED, Server, TOKEN};
use lobsterdb::{
    Change, Client, Error, FilePlace, HistoryRequest, Kind, NewFile, Options, Query, Record, Value,
    WriteOptions,
};

fn query(db: &Client) -> Result<(), Error> {
    db.query(&Query::new("things")).map(drop)
}

fn write(db: &Client) -> Result<(), Error> {
    db.write(&[Change::delete("things", 1)], &WriteOptions::new()).map(drop)
}

/// The right answer to a call.
fn good(request: &Request) -> Reply {
    let body = if request.path == "/v1/write" { SAVED } else { EMPTY_QUERY };
    Reply::json(request, body)
}

/// Fails when the text of an error has something that it must not have.
fn check_text(error: &Error) {
    let text = format!("{error}{error:?}{error:#?}");
    for hidden in [TOKEN, "private", "Bearer", "127.0.0.1"] {
        assert!(!text.contains(hidden), "{text}");
    }
}

#[test]
fn a_lost_read_is_repeated_on_a_new_connection() {
    let server = Server::start(|request| match request.number {
        1 | 2 => Reply::nothing(request),
        _ => good(request),
    });
    query(&server.client()).unwrap();
    assert_eq!((server.requests().len(), server.connections()), (3, 3));

    let server = Server::start(Reply::nothing);
    let error = query(&server.client()).unwrap_err();
    assert_eq!(error.kind(), Kind::Connection);
    assert_eq!(server.requests().len(), 3, "the client stops after three attempts");
}

#[test]
fn a_lost_write_is_an_unknown_outcome() {
    let cut = |request: &Request| {
        let bytes = good(request).bytes();
        Reply::raw(request, &bytes[..bytes.len() - 1])
    };
    let replies: [fn(&Request) -> Reply; 2] = [Reply::nothing, cut];
    for reply in replies {
        let server = Server::start(reply);
        let db = server.client();
        let place = FilePlace::new("things", 1, "scan");
        for error in [
            write(&db).unwrap_err(),
            db.upload_file(&place, &NewFile::new("a.txt", "a")).unwrap_err(),
            db.backup().unwrap_err(),
        ] {
            assert_eq!(error.kind(), Kind::UnknownOutcome);
            check_text(&error);
        }
        assert_eq!(server.requests().len(), 3, "no write is repeated");
    }
}

#[test]
fn a_write_without_a_server_is_not_an_unknown_outcome() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let error = write(&Client::new(&url, TOKEN).unwrap()).unwrap_err();
    assert_eq!(error.kind(), Kind::Connection);
    assert!(error.to_string().ends_with("nothing was sent"), "{error}");
    check_text(&error);
}

#[test]
fn a_write_does_not_use_a_connection_that_the_server_closed() {
    let server = Server::start(|request| good(request).then_close());
    let db = server.client();
    for _ in 0..3 {
        write(&db).unwrap();
        // The end of the connection needs a moment to arrive.
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(server.connections(), 3);
}

#[test]
fn only_a_clear_error_tells_that_a_write_saved_nothing() {
    for (status, code, for_read, for_write) in [
        (400, "invalid_request", Kind::Request, Kind::Request),
        (401, "unauthorized", Kind::Auth, Kind::Auth),
        (403, "forbidden", Kind::Auth, Kind::Auth),
        (408, "request_timeout", Kind::Timeout, Kind::Timeout),
        (409, "not_unique", Kind::Request, Kind::Request),
        (409, "note_exists", Kind::NoteExists, Kind::NoteExists),
        (409, "in_progress", Kind::Request, Kind::UnknownOutcome),
        (429, "rate_limited", Kind::Busy, Kind::Busy),
        (500, "internal", Kind::Server, Kind::UnknownOutcome),
        (503, "busy", Kind::Busy, Kind::Busy),
        (507, "disk_full", Kind::Server, Kind::Server),
        // A code of a newer server can mean that the write is saved, and only its result is missing.
        (400, "a_code_of_later", Kind::Request, Kind::UnknownOutcome),
        (403, "a_code_of_later", Kind::Auth, Kind::UnknownOutcome),
        (408, "a_code_of_later", Kind::Timeout, Kind::UnknownOutcome),
        (409, "a_code_of_later", Kind::Request, Kind::UnknownOutcome),
        (429, "a_code_of_later", Kind::Busy, Kind::UnknownOutcome),
        (503, "a_code_of_later", Kind::Busy, Kind::UnknownOutcome),
        (409, "", Kind::Request, Kind::UnknownOutcome),
        (409, "Not Unique", Kind::Request, Kind::UnknownOutcome),
        (301, "moved", Kind::Protocol, Kind::UnknownOutcome),
        (204, "empty", Kind::Protocol, Kind::UnknownOutcome),
        (100, "go_on", Kind::Protocol, Kind::UnknownOutcome),
    ] {
        let server = Server::start(move |request| Reply::error(request, status, code));
        let db = server.client();
        let (read, write) = (query(&db).unwrap_err(), write(&db).unwrap_err());
        assert_eq!((read.kind(), write.kind()), (for_read, for_write), "{status} {code}");
        assert_eq!(server.requests().len(), 2, "without Retry-After, nothing is repeated");
        check_text(&read);
        check_text(&write);
    }
}

#[test]
fn the_text_of_the_server_is_only_in_its_own_place() {
    let body = r#"{"error":{"code":"bad_query","message":"private text","hint":"private hint","start":2,"end":5,"position":1}}"#;
    let server = Server::start(move |request| Reply::new(request, 400, "application/json", body));
    let error = query(&server.client()).unwrap_err();
    assert_eq!((error.code(), error.status()), (Some("bad_query"), Some(400)));
    assert_eq!(error.op(), Some("query"));
    assert_eq!(error.server_message(), Some("private text"));
    assert_eq!(error.server_hint(), Some("private hint"));
    assert_eq!((error.span(), error.position()), (Some(2..5), Some(1)));
    assert_eq!(error.request_id(), Some(format!("{:032x}", 1).as_str()));
    check_text(&error);
}

#[test]
fn a_name_with_two_meanings_does_not_tell_that_nothing_was_saved() {
    for (names, code) in [
        (r#""code":"in_progress","Code":"not_unique""#, None),
        (r#""code":"not_unique","CODE":"in_progress""#, None),
        (r#""code":"in_progress","code":"not_unique""#, Some("repeated_name")),
        (r#""code":"not_unique","\u0063ode":"in_progress""#, Some("repeated_name")),
        (r#""code":"not_unique","new":{"a":1,"\u0061":2}"#, Some("repeated_name")),
        (r#""code":"not_unique","new":{"\ud800":1}"#, Some("invalid_text")),
    ] {
        let body = format!("{{\"error\":{{{names}}}}}");
        let server =
            Server::start(move |request| Reply::new(request, 409, "application/json", &*body));
        let error = write(&server.client()).unwrap_err();
        assert_eq!((error.kind(), error.code()), (Kind::UnknownOutcome, code), "{names}");
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn a_busy_server_gets_a_read_again_after_its_time() {
    let server = Server::start(|request| match request.number {
        1 => Reply::error(request, 503, "busy").with("Retry-After", "1"),
        _ => good(request),
    });
    let start = Instant::now();
    query(&server.client()).unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(server.requests().len(), 2);

    let server = Server::start(|request| {
        Reply::error(request, 429, "rate_limited").with("Retry-After", "0")
    });
    let db = server.client();
    assert_eq!(write(&db).unwrap_err().kind(), Kind::Busy);
    assert_eq!(server.requests().len(), 1, "a write is not repeated");
    assert!(!db.ready().unwrap_or(true));
    assert_eq!(server.requests().len(), 2, "not ready is an answer");
    assert_eq!(query(&db).unwrap_err().kind(), Kind::Busy);
    assert_eq!(server.requests().len(), 5);
}

#[test]
fn a_repetition_does_not_go_over_the_time_of_the_call() {
    let server =
        Server::start(|request| Reply::error(request, 503, "busy").with("Retry-After", "9"));
    let db = server.client().with_timeout(Duration::from_secs(2)).unwrap();
    let start = Instant::now();
    assert_eq!(query(&db).unwrap_err().kind(), Kind::Busy);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(server.requests().len(), 1);
}

/// Each way in which the check of an answer can be wrong.
fn wrong_checks() -> [fn(&Request, Reply) -> Reply; 5] {
    [
        |_, reply| reply.without(CHECK),
        |_, reply| reply.without(CHECK).with(CHECK, &"0".repeat(32)),
        |_, reply| reply.without(CHECK).with(CHECK, ""),
        |request, reply| {
            let check = request.header(CHECK).unwrap().to_uppercase();
            reply.without(CHECK).with(CHECK, &format!("{check}0"))
        },
        // The same value twice is wrong too.
        |request, reply| reply.with(CHECK, request.header(CHECK).unwrap()),
    ]
}

#[test]
fn an_answer_without_the_right_check_is_not_used() {
    for wrong in wrong_checks() {
        // An error and a busy server without the check mean no more than a good answer without it.
        let replies: [fn(&Request) -> Reply; 4] = [
            good,
            |request| Reply::error(request, 409, "not_unique"),
            |request| Reply::error(request, 503, "busy").with("Retry-After", "9"),
            |request| Reply::error(request, 429, "rate_limited").with("Retry-After", "9"),
        ];
        for reply in replies {
            let server = Server::start(move |request| wrong(request, reply(request)));
            let db = server.client();
            let start = Instant::now();
            let read = query(&db).unwrap_err();
            assert!(start.elapsed() < Duration::from_secs(5), "Retry-After has no meaning");
            assert_eq!(read.kind(), Kind::Protocol);
            assert_eq!(server.requests().len(), 2, "a read is repeated one time");
            assert_eq!(server.connections(), 2, "the connection is not used again");
            let write = write(&db).unwrap_err();
            assert_eq!(write.kind(), Kind::UnknownOutcome);
            assert_eq!(server.requests().len(), 3, "a write is not repeated");
            for error in [read, write] {
                assert_eq!(error.code(), Some("request_check_failed"));
                assert_eq!((error.status(), error.request_id()), (None, None));
                assert_eq!((error.server_message(), error.server_hint()), (None, None));
                let text = error.to_string();
                assert!(
                    text.contains(CHECK) && text.contains("LobsterDB 0.2.0 or later"),
                    "{text}"
                );
                check_text(&error);
            }
        }
    }
}

#[test]
fn a_read_gets_the_right_answer_after_a_wrong_one() {
    let server = Server::start(|request| match request.number {
        1 => good(request).without(CHECK),
        _ => good(request),
    });
    query(&server.client()).unwrap();
    assert_eq!((server.requests().len(), server.connections()), (2, 2));
}

#[test]
fn a_repetition_after_a_wrong_check_does_not_take_a_waiting_connection() {
    // The delay before the repetition is random. In most rounds, the other connection waits before its end.
    for _ in 0..5 {
        let is_wrong_sent = AtomicBool::new(false);
        let server = Server::start(move |request| {
            if request.text().contains("slow") {
                while !is_wrong_sent.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(1));
                }
                // The client closes its waiting connections first. This one comes back after that.
                return good(request).after(Duration::from_millis(50));
            }
            let is_first = !is_wrong_sent.swap(true, Ordering::SeqCst);
            if is_first { good(request).without(CHECK) } else { good(request) }
        });
        let db = server.client();
        thread::scope(|scope| {
            let slow = scope.spawn(|| db.query(&Query::new("slow")).map(drop));
            while server.requests().is_empty() {
                thread::sleep(Duration::from_millis(1));
            }
            query(&db).unwrap();
            slow.join().unwrap().unwrap();
        });
        assert_eq!((server.requests().len(), server.connections()), (3, 3));
    }
}

#[test]
fn a_malformed_answer_tells_more_than_a_failed_send() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // Only two connections: a repeated read would take the one of the write.
    let server = thread::spawn(move || {
        for tcp in listener.incoming().take(2) {
            let mut tcp = tcp.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                tcp.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            tcp.write_all(b"HTTP/1.1 200 OK\nX: 1\r\n\r\n").unwrap();
            // The body is not read, so the end of this connection breaks the send.
        }
    });
    let db = Client::new(&url, TOKEN).unwrap();
    let text = "a".repeat(4_000_000);
    let read = db.query(&Query::new("things").param("text", text.as_str())).map(drop).unwrap_err();
    assert_eq!(read.kind(), Kind::Protocol);
    let changes = [Change::insert("things", Record::from([("text", text.into())]))];
    let write = db.write(&changes, &WriteOptions::new()).unwrap_err();
    assert_eq!(write.kind(), Kind::UnknownOutcome);
    server.join().unwrap();
}

#[test]
fn a_large_answer_with_many_levels_is_read_quickly() {
    let (open, close) = ("[".repeat(120), "]".repeat(120));
    let values = "{\"a\":[1,\"b\"]},".repeat(1_100_000);
    let text = EMPTY_QUERY.replacen('{', &format!("{{\"new\":{open}{values}1{close},"), 1);
    assert!(text.len() > 14 << 20);
    let db = Server::with_json(text);
    // The limit is far more than the client needs, also without optimization on a slow computer.
    let db = db.client().with_timeout(Duration::from_secs(30)).unwrap();
    query(&db).unwrap();
}

#[test]
fn each_attempt_has_a_new_check() {
    let server = Server::start(|request| match request.number % 3 {
        0 => good(request),
        _ => Reply::error(request, 503, "busy").with("Retry-After", "0"),
    });
    let db = server.client();
    for _ in 0..3 {
        query(&db).unwrap();
    }
    let requests = server.requests();
    let checks: HashSet<&str> =
        requests.iter().map(|request| request.header(CHECK).unwrap()).collect();
    assert_eq!((requests.len(), checks.len()), (9, 9));
    for check in checks {
        assert_eq!(check.len(), 32);
        assert!(check.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')), "{check}");
    }
}

#[test]
fn the_public_calls_check_their_answers_too() {
    let server =
        Server::start(|request| Reply::new(request, 200, "text/plain", "ok").without(CHECK));
    let db = server.client();
    for error in [db.health().unwrap_err(), db.ready().unwrap_err()] {
        assert_eq!((error.kind(), error.code()), (Kind::Protocol, Some("request_check_failed")));
    }
}

#[test]
fn an_answer_too_many_is_not_given_to_the_next_call() {
    let server = Server::start(|request| {
        let bytes = good(request).bytes();
        // The connection stays open, so only its extra bytes can tell.
        Reply::raw(request, [bytes.clone(), bytes].concat()).then_stay()
    });
    let db = server.client();
    for _ in 0..3 {
        query(&db).unwrap();
    }
    assert_eq!(server.connections(), 3);
}

#[test]
fn an_answer_with_the_id_of_an_earlier_one_is_refused() {
    let server = Server::start(|request| {
        good(request).without("Lobster-Request-Id").with("Lobster-Request-Id", &"a".repeat(32))
    });
    let db = server.client();
    write(&db).unwrap();
    assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn a_redirect_is_not_followed() {
    let other = Server::start(good);
    let url = format!("{}/v1/query", other.url());
    for status in [301, 302, 303, 307, 308] {
        let url = url.clone();
        let server = Server::start(move |request| {
            Reply::new(request, status, "", "").with("Location", &url)
        });
        let db = server.client();
        assert_eq!(query(&db).unwrap_err().kind(), Kind::Protocol);
        assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
        assert_eq!(server.requests().len(), 2);
    }
    assert_eq!(other.connections(), 0);
}

#[test]
fn an_answer_that_does_not_come_from_the_api_is_refused() {
    let changes: [fn(Reply) -> Reply; 6] = [
        |reply| reply.without("Lobster-Api-Version"),
        |reply| reply.without("Lobster-Api-Version").with("Lobster-Api-Version", "2"),
        |reply| reply.with("Lobster-Api-Version", "1"),
        |reply| reply.without("Content-Type"),
        |reply| reply.without("Content-Type").with("Content-Type", "text/html"),
        |reply| reply.with("Content-Encoding", "gzip"),
    ];
    for change in changes {
        let server = Server::start(move |request| change(good(request)));
        let db = server.client();
        assert_eq!(query(&db).unwrap_err().kind(), Kind::Protocol);
        assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
        assert_eq!(server.requests().len(), 2);
    }
}

#[test]
fn a_wrong_frame_is_refused() {
    let changes: [fn(Reply) -> Reply; 6] = [
        |reply| reply.with("Content-Length", "1").with("Transfer-Encoding", "chunked"),
        |reply| reply.with("Content-Length", "1").with("Content-Length", "1"),
        |reply| reply.with("Content-Length", "+1"),
        |reply| reply.with("Transfer-Encoding", "gzip"),
        // The client must not wait for these bytes, and not make room for them.
        |reply| reply.with("Content-Length", "999999999999"),
        |reply| reply.with("X", &"y".repeat(40_000)),
    ];
    for change in changes {
        let server = Server::start(move |request| change(good(request)));
        let db = server.client();
        let start = Instant::now();
        assert_eq!(query(&db).unwrap_err().kind(), Kind::Protocol);
        assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(server.requests().len(), 2, "a wrong frame is not repeated");
    }
}

#[test]
fn an_error_with_a_wrong_frame_tells_nothing() {
    type Case = (fn(&Request, Reply) -> Reply, Option<&'static str>);
    let changes: [Case; 4] = [
        (|_, reply| reply.with("Content-Length", "1").with("Content-Length", "1"), None),
        (|_, reply| reply.with("Transfer-Encoding", "gzip"), None),
        // This is over the limit of the client for an error.
        (|_, reply| reply.with("Content-Length", "70000"), Some("answer_too_large")),
        // Without a length, only the end of the connection would end the answer.
        (
            |request, reply| {
                let text = String::from_utf8(reply.bytes()).unwrap();
                Reply::raw(request, text.replacen("Content-Length", "X", 1))
            },
            None,
        ),
    ];
    for (change, code) in changes {
        let server =
            Server::start(move |request| change(request, Reply::error(request, 409, "not_unique")));
        let db = server.client();
        for (error, kind) in [
            (query(&db).unwrap_err(), Kind::Protocol),
            (write(&db).unwrap_err(), Kind::UnknownOutcome),
        ] {
            assert_eq!((error.kind(), error.status(), error.code()), (kind, None, code));
        }
        assert_eq!((server.requests().len(), server.connections()), (2, 2));
    }
}

#[test]
fn a_connection_with_a_wrong_answer_is_not_used_again() {
    let server = Server::with_json("{}");
    let db = server.client();
    assert_eq!(query(&db).unwrap_err().kind(), Kind::Protocol);
    assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
    let dry = db.dry_run(&[Change::delete("things", 1)], &WriteOptions::new()).unwrap_err();
    assert_eq!(dry.kind(), Kind::UnknownOutcome);
    assert_eq!((server.requests().len(), server.connections()), (3, 3));
    server.wait_until_free();
}

#[test]
fn a_slow_server_does_not_make_the_call_longer() {
    let slow = |request: &Request| good(request).in_pieces(1, Duration::from_millis(20));
    let server = Server::start(slow);
    let options = Options::new().timeout(Duration::from_millis(400)).unwrap();
    let db = server.client_with(options);
    let start = Instant::now();
    assert_eq!(query(&db).unwrap_err().kind(), Kind::Timeout);
    assert_eq!(write(&db).unwrap_err().kind(), Kind::UnknownOutcome);
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}

#[test]
fn a_server_that_does_not_read_does_not_make_the_call_longer() {
    // Nobody accepts the connection, so the system keeps only a part of the body.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // A busy computer needs a part of this time to make the large body.
    let options = Options::new().timeout(Duration::from_secs(3)).unwrap();
    let db = Client::with_options(&url, TOKEN, options).unwrap();
    let record = Record::from([("text", "a".repeat(4_000_000).into())]);
    let start = Instant::now();
    let error = db.write(&[Change::insert("things", record)], &WriteOptions::new()).unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome, "{error}, {:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(6), "{:?}", start.elapsed());
}

#[test]
fn a_dry_run_without_its_mark_can_be_a_write() {
    for body in [
        SAVED,
        r#"{"records":[],"more":0}"#,
        r#"{"dry_run":false,"records":[],"more":0}"#,
        r#"{"dry_run":true,"committed":true,"records":[],"more":0}"#,
    ] {
        let server = Server::with_json(body);
        let changes = [Change::delete("things", 1)];
        let error = server.client().dry_run(&changes, &WriteOptions::new()).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{body}");
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn a_connection_can_be_for_one_call_only() {
    let server = Server::start(good);
    let db = server.client_with(Options::new().reuse_connections(false));
    for _ in 0..3 {
        query(&db).unwrap();
    }
    assert_eq!(server.connections(), 3);
    server.wait_until_free();
}

#[test]
fn many_calls_get_their_own_answers() {
    let random = Mutex::new(Random(0x2545_F491_4F6C_DD1D));
    let server = Server::start(move |request| {
        // The answer has the query of its request.
        let text = request.text().strip_prefix("{\"query\":").unwrap().strip_suffix('}').unwrap();
        let body = format!(
            r#"{{"columns":["a"],"types":["string"],"rows":[[{text}]],"stats":{{"rows":1,"truncated":false}}}}"#
        );
        let mut random = random.lock().unwrap();
        let (size, pause) = (random.next(200) + 1, random.next(300) as u64);
        Reply::json(request, body).in_pieces(size, Duration::from_micros(pause))
    });
    let db = Arc::new(server.client());
    let threads: Vec<_> = (0..100)
        .map(|thread| {
            let db = Arc::clone(&db);
            thread::spawn(move || {
                for call in 0..10 {
                    let text = format!("{thread}-{call}-{}", "x".repeat(thread * 7));
                    let result = db.query(&Query::new(text.as_str())).unwrap();
                    assert_eq!(result.rows, [[Value::from(text)]]);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(server.requests().len(), 1000);
    assert!(server.connections() <= 64, "{}", server.connections());
    db.close();
    server.wait_until_free();
    // The client can still be used.
    db.query(&Query::new("again")).unwrap();
    drop(db);
    server.wait_until_free();
}

#[test]
fn plain_http_is_only_for_this_computer() {
    for url in ["http://db.example.com", "http://10.0.0.1:7600", "http://localhost.example.com"] {
        let error = Client::new(url, TOKEN).unwrap_err();
        assert_eq!(error.kind(), Kind::Config);
        check_text(&error);
    }
    let error = Client::new("https://ann:private@db.example.com", TOKEN).unwrap_err();
    check_text(&error);
    for token in ["", "private\r\nX: y", "private token", "privaté"] {
        let error = Client::new("https://db.example.com", token).unwrap_err();
        assert_eq!(error.kind(), Kind::Config);
        check_text(&error);
    }
}

#[test]
fn no_summary_shows_data() {
    let server = Server::with_json(concat!(
        r#"{"columns":["private"],"types":["string"],"rows":[["private"]],"#,
        r#""stats":{"plan":"private","rows":1,"truncated":false}}"#,
    ));
    let db = server.client();
    let ask = Query::new("private").param("private", "private").zone("private");
    let result = db.query(&ask).unwrap();
    let record = Record::from([("private", "private".into())]);
    let change = Change::insert("private", record.clone());
    let options = WriteOptions::new().reason("private");
    let place = FilePlace::new("private", 1, "private");
    let part = HistoryRequest { collection: Some("private".to_owned()), ..Default::default() };
    let file = NewFile::new("private", "private");
    let text = format!(
        "{db:?}{:?}{ask:?}{result:?}{record:?}{change:?}{options:?}{place:?}{part:?}{file:?}{:?}",
        Options::new(),
        result.stats,
    );
    assert!(!text.contains("private") && !text.contains(TOKEN), "{text}");
    assert!(!text.contains("127.0.0.1"), "{text}");
}

/// The other test runs this one in a new process, because the variables belong to the whole process.
#[test]
#[ignore = "only for proxy_variables_have_no_effect"]
fn call_with_proxy_variables() {
    if let Ok(url) = std::env::var("LOBSTER_TEST_URL") {
        query(&Client::new(&url, TOKEN).unwrap()).unwrap();
    }
}

#[test]
fn proxy_variables_have_no_effect() {
    let server = Server::start(good);
    let proxy = Server::start(good);
    let names =
        ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"];
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "call_with_proxy_variables"])
        .env_clear()
        .envs(names.map(|name| (name, proxy.url())))
        .env("LOBSTER_TEST_URL", server.url())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    assert_eq!((server.requests().len(), proxy.connections()), (1, 0));
}
