//! Exports, with an imitation of the server.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{CHECK, EMPTY_QUERY, Reply, Request, Server};
use lobsterdb::{Client, Error, Kind, Query, Value};

const LINES: &str = "application/x-ndjson";
const HEAD: &str = r#"{"columns":["id","name"],"types":["int","string"]}"#;
const GOOD: &str = "{\"columns\":[\"id\",\"name\"],\"types\":[\"int\",\"string\"]}\n[\"1\",\"private\"]\n[\"2\",null]\n{\"end\":true,\"rows\":2}\n";

fn reply(request: &Request, body: &str) -> Reply {
    Reply::new(request, 200, LINES, body)
}

/// The bytes of an answer in chunks of this size.
fn chunked(request: &Request, body: &str, size: usize) -> Vec<u8> {
    let head = reply(request, "").with("Transfer-Encoding", "chunked").bytes();
    let mut bytes = head;
    for chunk in body.as_bytes().chunks(size) {
        bytes.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        bytes.extend_from_slice(chunk);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(b"0\r\n\r\n");
    bytes
}

/// Reads until the end or the error, and returns the number of rows before it.
fn read(db: &Client) -> (usize, Result<(), Error>) {
    let mut export = match db.export(&Query::new("things")) {
        Ok(export) => export,
        Err(error) => return (0, Err(error)),
    };
    let mut count = 0;
    while let Some(row) = export.next() {
        assert!(!export.is_complete());
        match row {
            Ok(row) => {
                assert_eq!(row.len(), 2);
                count += 1;
            }
            Err(error) => {
                assert!(!export.is_complete() && export.next().is_none());
                return (count, Err(error));
            }
        }
    }
    assert!(export.is_complete() && export.next().is_none());
    (count, Ok(()))
}

fn ask(body: impl Into<String>) -> (usize, Result<(), Error>) {
    let body = body.into();
    read(&Server::start(move |request| reply(request, &body)).client())
}

#[test]
fn all_rows_come_with_their_types() {
    let server = Server::start(|request| reply(request, GOOD));
    let db = server.client();
    let query = Query::new("things | where id > $least").param("least", 0).zone("UTC");
    let mut export = db.export(&query).unwrap();
    assert_eq!((export.columns().len(), export.types()[0].as_str()), (2, "int"));
    assert_eq!(export.request_id(), Some(format!("{:032x}", 1).as_str()));
    assert_eq!(export.next().unwrap().unwrap(), [Value::Int(1), "private".into()]);
    assert_eq!(export.next().unwrap().unwrap(), [Value::Int(2), Value::Null]);
    assert!(!export.is_complete());
    assert!(export.next().is_none() && export.is_complete());
    let shown = format!("{export:?}");
    assert_eq!(shown, "Export(2 columns, 2 rows until now, complete: true)");
    let request = &server.requests()[0];
    let expected = r#"{"query":"things | where id > $least","params":{"least":0},"zone":"UTC"}"#;
    assert_eq!((request.path.as_str(), request.text()), ("/v1/export", expected));
    assert_eq!(request.header("Accept"), Some(LINES));
    // The connection is free again.
    assert_eq!(read(&db).0, 2);
    assert_eq!(server.connections(), 1);
}

#[test]
fn max_rows_is_not_sent() {
    let server = Server::start(|request| reply(request, GOOD));
    let error = server.client().export(&Query::new("private").max_rows(1)).unwrap_err();
    assert_eq!((error.kind(), error.status()), (Kind::Request, None));
    assert!(server.requests().is_empty());
}

#[test]
fn each_cut_of_the_answer_is_an_error() {
    // The end of the connection comes after each number of bytes, with a length and in chunks.
    let lines: Vec<usize> = GOOD.match_indices('\n').map(|(at, _)| at + 1).collect();
    for is_chunked in [false, true] {
        let size = AtomicUsize::new(0);
        let server = Server::start(move |request| {
            let bytes =
                if is_chunked { chunked(request, GOOD, 7) } else { reply(request, GOOD).bytes() };
            // The answers that have all of the first line come only one time.
            let cut = size.fetch_add(1, Ordering::SeqCst);
            let start = bytes.windows(4).position(|part| part == b"\r\n\r\n").unwrap() + 4;
            let first = if is_chunked { start + 100 } else { start + HEAD.len() + 1 };
            Reply::raw(request, &bytes[..(first + cut).min(bytes.len())])
        });
        let db = server.client();
        let total = GOOD.len() - HEAD.len() - 1;
        let (mut cuts, mut most) = (0, 0);
        loop {
            let (count, result) = read(&db);
            if result.is_ok() {
                assert_eq!(count, 2);
                break;
            }
            let error = result.unwrap_err();
            assert_eq!((error.kind(), error.status()), (Kind::Connection, None), "{cuts}: {error}");
            if !is_chunked {
                let sent = HEAD.len() + 1 + cuts;
                let whole = lines.iter().filter(|end| **end <= sent).count() - 1;
                assert_eq!(count, whole.min(2), "{cuts}");
            }
            assert!(count >= most, "{cuts}");
            (cuts, most) = (cuts + 1, count);
        }
        assert!(cuts >= total, "{cuts}");
        assert_eq!(server.requests().len(), cuts + 1, "nothing is sent again after the first line");
    }
}

#[test]
fn a_wrong_answer_is_an_error() {
    let end = r#"{"end":true,"rows":1}"#;
    let row = r#"["1","private"]"#;
    for (rows, body) in [
        // The end.
        (1, format!("{HEAD}\n{row}\n")),
        (1, format!("{HEAD}\n{row}\n{end}")),
        (0, format!("{HEAD}\n{end}\n")),
        (1, format!("{HEAD}\n{row}\n{{\"end\":true,\"rows\":0}}\n")),
        (2, format!("{HEAD}\n{row}\n{row}\n{end}\n")),
        (1, format!("{HEAD}\n{row}\n{{\"end\":true}}\n")),
        (1, format!("{HEAD}\n{row}\n{{\"end\":false,\"rows\":1}}\n")),
        (1, format!("{HEAD}\n{row}\n{{\"end\":true,\"end\":true,\"rows\":1}}\n")),
        (1, format!("{HEAD}\n{row}\n{{\"End\":true,\"rows\":1}}\n")),
        (1, format!("{HEAD}\n{row}\n{{}}\n")),
        (1, format!("{HEAD}\n{row}\n{end}\n{row}\n")),
        (1, format!("{HEAD}\n{row}\n{end}\n{end}\n")),
        (1, format!("{HEAD}\n{row}\n{end}\n\n")),
        (1, format!("{HEAD}\n{row}\n{end}\n ")),
        // The rows.
        (0, format!("{HEAD}\n\n{row}\n{end}\n")),
        (0, format!("{HEAD}\n{row}{row}\n{end}\n")),
        (0, format!("{HEAD}\n [\"1\",\"private\"]\n{end}\n")),
        (0, format!("{HEAD}\n[\"1\"]\n{end}\n")),
        (0, format!("{HEAD}\n[\"1\",\"private\",null]\n{end}\n")),
        (0, format!("{HEAD}\n[1,\"private\"]\n{end}\n")),
        (0, format!("{HEAD}\n[\"1\",\"private\"\n{end}\n")),
        (0, format!("{HEAD}\nprivate\n{end}\n")),
        (0, format!("{HEAD}\n{HEAD}\n{end}\n")),
        // The start.
        (0, String::new()),
        (0, "\n".to_owned()),
        (0, HEAD.to_owned()),
        (0, format!("{row}\n{end}\n")),
        (0, format!("{end}\n")),
        (0, "{\"columns\":[\"private\"],\"types\":[]}\n{\"end\":true,\"rows\":0}\n".to_owned()),
        (0, "{\"columns\":[\"private\"]}\n{\"end\":true,\"rows\":0}\n".to_owned()),
        (0, EMPTY_QUERY.to_owned()),
    ] {
        let (count, result) = ask(body.clone());
        let error = result.expect_err(&body);
        assert_eq!((count, error.kind()), (rows, Kind::Protocol), "{body}: {error}");
        assert!(!format!("{error} {error:?}").contains("private"), "{error:?}");
    }
    // Another type of the answer is not an export.
    let server = Server::start(|request| Reply::json(request, GOOD));
    assert_eq!(read(&server.client()).1.unwrap_err().kind(), Kind::Protocol);
}

#[test]
fn an_error_line_gives_the_error_of_the_server() {
    let line = r#"{"error":{"code":"query_timeout","message":"private text","hint":"take fewer"}}"#;
    let (count, result) = ask(format!("{HEAD}\n[\"1\",null]\n{line}\n"));
    let error = result.unwrap_err();
    assert_eq!((count, error.kind(), error.code()), (1, Kind::Server, Some("query_timeout")));
    assert_eq!((error.status(), error.server_hint()), (None, Some("take fewer")));
    assert!(error.request_id().is_some());
    assert!(!format!("{error} {error:?}").contains("private"));
    // An error that is not clear is a wrong answer.
    for line in [
        r#"{"error":null}"#,
        r#"{"error":{"message":"private"}}"#,
        r#"{"error":{"code":"a_code","code":"b_code"}}"#,
    ] {
        let (_, result) = ask(format!("{HEAD}\n{line}\n"));
        assert_eq!(result.unwrap_err().kind(), Kind::Protocol, "{line}");
    }
}

#[test]
fn an_export_that_ends_early_closes_its_connection() {
    let server = Server::start(|request| {
        if request.path == "/v1/export" {
            reply(request, GOOD)
        } else {
            Reply::json(request, EMPTY_QUERY)
        }
    });
    let db = server.client();
    let mut export = db.export(&Query::new("things")).unwrap();
    export.next().unwrap().unwrap();
    // Another call works at the same time, and gets no line of the export.
    db.query(&Query::new("things")).unwrap();
    assert_eq!(server.connections(), 2);
    drop(export);
    db.query(&Query::new("things")).unwrap();
    assert_eq!(server.connections(), 2);
    drop(db);
    server.wait_until_free();

    // The same after an error.
    let server = Server::start(|request| reply(request, &format!("{HEAD}\nprivate\n{HEAD}\n")));
    let db = server.client();
    for _ in 0..2 {
        assert!(read(&db).1.is_err());
    }
    assert_eq!(server.connections(), 2);
}

#[test]
fn extra_bytes_after_an_export_close_its_connection() {
    let server = Server::start(|request| {
        let bytes = [reply(request, GOOD).bytes(), reply(request, GOOD).bytes()].concat();
        Reply::raw(request, bytes).then_stay()
    });
    let db = server.client();
    for connections in 1..=2 {
        assert!(read(&db).1.is_ok());
        assert_eq!(server.connections(), connections);
    }
}

#[test]
fn a_request_is_sent_again_only_before_the_first_line() {
    // Each of these comes one time, and then the right answer.
    let first: [fn(&Request) -> Reply; 4] = [
        Reply::nothing,
        |request| reply(request, GOOD).without(CHECK),
        |request| Reply::error(request, 503, "busy").with("Retry-After", "0"),
        |request| {
            let bytes = reply(request, GOOD).bytes();
            Reply::raw(request, &bytes[..bytes.len() - GOOD.len() + HEAD.len() / 2])
        },
    ];
    for first in first {
        let server =
            Server::start(
                move |request| {
                    if request.number == 1 { first(request) } else { reply(request, GOOD) }
                },
            );
        let (count, result) = read(&server.client());
        assert!(result.is_ok());
        assert_eq!((count, server.requests().len()), (2, 2));
    }
    let server = Server::start(|request| Reply::error(request, 400, "invalid_query"));
    let error = read(&server.client()).1.unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Request, Some("invalid_query")));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn one_time_limit_holds_for_all_rows() {
    // Each byte comes in time, but all of them together do not.
    let server = Server::start(|request| {
        let body = format!("{HEAD}\n{}", "[\"1\",null]\n".repeat(1000));
        reply(request, &body).in_pieces(300, Duration::from_millis(100))
    });
    let db = server.client().with_timeout(Duration::from_millis(700)).unwrap();
    let start = std::time::Instant::now();
    let (count, result) = read(&db);
    assert_eq!(result.unwrap_err().kind(), Kind::Timeout);
    assert!(count > 0 && start.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_line_has_a_limit_and_the_export_has_none() {
    let row = |size: usize| format!("[\"1\",\"{}\"]\n", "a".repeat(size));
    // More bytes than another answer can have.
    let body = format!("{HEAD}\n{}{{\"end\":true,\"rows\":5}}\n", row(5 << 20).repeat(5));
    let server = Server::start(move |request| {
        Reply::raw(request, chunked(request, &body, 1 << 20)).then_stay()
    });
    let (count, result) = read(&server.client());
    assert!(result.is_ok());
    assert_eq!(count, 5);
    let (count, result) = ask(format!("{HEAD}\n{}", row(9 << 20)));
    let error = result.unwrap_err();
    assert_eq!((count, error.kind(), error.code()), (0, Kind::Protocol, Some("answer_too_large")));
}
