//! The content of a website: what `content` sends, and how the client reads the answers.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::{CHECK, Reply, Request, Server, TOKEN};
use honkdb::{Change, Content, Error, Json, Kind, Record, Value, WriteOptions};

const LONG: i64 = 9_007_199_254_740_993;

fn none() -> WriteOptions {
    WriteOptions::new()
}

fn json(text: &str) -> Value {
    Json::parse(text).unwrap().into()
}

fn ask(answer: &str) -> Result<Content, Error> {
    Server::with_json(answer).client().content("pages", &Record::new())
}

fn publish(expected: Value) -> Change {
    Change::operation("publish", [("documents", vec![1].into()), ("expected", expected)])
}

fn assert_hides(shown: &str) {
    assert!(!shown.contains("private") && !shown.contains(TOKEN), "{shown}");
}

#[test]
fn a_question_sends_exactly_these_bytes() {
    let server = Server::with_json(r#"{"pages":[]}"#);
    let db = server.client();
    let answer = db.content("pages", &Record::new()).unwrap();
    assert_eq!((answer.answer.as_str(), &answer.next), (r#"{"pages":[]}"#, &None));
    assert!(answer.request_id.is_some());
    let ask = |question: &str, name: &str, value: Value| {
        db.content(question, &Record::from([(name, value)])).unwrap();
    };
    ask("pages", "version", LONG.into());
    ask("types", "names", vec!["page"].into());
    ask("a_later_question", "of", json("1.50"));
    ask("find", "exact", false.into());
    let expected = [
        r#"{"ask":"pages"}"#,
        r#"{"ask":"pages","version":9007199254740993}"#,
        r#"{"ask":"types","names":["page"]}"#,
        r#"{"ask":"a_later_question","of":1.50}"#,
        r#"{"ask":"find","exact":false}"#,
    ];
    let requests = server.requests();
    assert_eq!(requests.len(), expected.len());
    for (request, body) in requests.iter().zip(expected) {
        assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/v1/content"));
        assert_eq!(request.text(), body);
        assert_eq!(request.header("Idempotency-Key"), None);
    }
}

#[test]
fn a_question_that_lost_a_member_is_not_sent() {
    let server = Server::with_json("{}");
    let db = server.client();
    let refused = |question: &str, members: Record| {
        let error = db.content(question, &members).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{error}");
        assert_hides(&format!("{error}{error:?}"));
    };
    for value in [
        Value::Null,
        "".into(),
        " \n".into(),
        Vec::<Value>::new().into(),
        None::<i64>.into(),
        json(" null "),
        json(r#"" ""#),
        json(" [ ] "),
        f64::NAN.into(),
    ] {
        refused("pages", Record::from([("path", value)]));
    }
    refused("pages", Record::from([("ask", "private".into())]));
    for question in ["", " \n"] {
        refused(question, Record::new());
    }
    refused("find", Record::from([("words", "private".repeat(1 << 20).into())]));
    assert_eq!(server.connections(), 0);
}

#[test]
fn an_answer_keeps_each_digit_and_its_place() {
    let text = concat!(
        r#"{"blocks":[{"id":9007199254740993,"a":[true,null,0.10,12345678901234567890]}],"#,
        r#""next":{"before":9007199254740993,"path":"private"}}"#,
    );
    let server = Server::with_json(text);
    let db = server.client();
    let first = db.content("draft", &Record::from([("document", 1.into())])).unwrap();
    assert_eq!(first.answer.as_str(), text);
    assert_hides(&format!("{first:?}{first:#?}"));
    // The place goes back to the server without a change.
    db.content("draft", &first.next.unwrap()).unwrap();
    let sent = r#"{"ask":"draft","before":9007199254740993,"path":"private"}"#;
    assert_eq!(server.requests()[1].text(), sent);
    assert_eq!(ask(r#"{"next":null}"#).unwrap().next, None);
}

#[test]
fn a_wrong_answer_has_no_content() {
    // With a wrong place, a program would read the first part again and again.
    for wrong in [
        "[]",
        "1",
        "null",
        "private",
        r#"{"next":1}"#,
        r#"{"next":"private"}"#,
        r#"{"next":[]}"#,
        r#"{"next":{}}"#,
        r#"{"next":{"after":null}}"#,
        r#"{"next":false}"#,
        r#"{"Next":{"after":1}}"#,
        r#"{"pages":[],"pages":[]}"#,
        r#"{"pages":[{"a":1,"a":2}]}"#,
    ] {
        let error = ask(wrong).unwrap_err();
        assert_eq!((error.kind(), error.op()), (Kind::Protocol, Some("content")), "{wrong}");
        assert_hides(&format!("{error}{error:?}"));
    }
}

#[test]
fn a_question_is_repeated_as_a_read() {
    let lost: [fn(&Request) -> Reply; 3] = [
        Reply::nothing,
        |request| Reply::json(request, "{}").without(CHECK),
        |request| Reply::error(request, 503, "busy").with("Retry-After", "0"),
    ];
    for lose in lost {
        let server = Server::start(move |request| match request.number {
            1 => lose(request),
            _ => Reply::json(request, "{}"),
        });
        server.client_with_keys().content("pages", &Record::new()).unwrap();
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].body, requests[1].body);
        assert!(requests.iter().all(|request| request.header("Idempotency-Key").is_none()));
    }
    let server = Server::start(Reply::nothing);
    let error = server.client().content("pages", &Record::new()).unwrap_err();
    assert_eq!((error.kind(), server.requests().len()), (Kind::Connection, 3));
}

#[test]
fn a_write_tells_the_results_of_the_content() {
    let one = r#"{"version":1}"#;
    let both = format!("[{one},{one}]");
    let one = format!("[{one}]");
    let first = || publish(Value::Null);
    let other = || Change::delete("a", 1);
    let named = |op: &str| Change::operation(op, Record::new());
    // The number of the results, `None` for "not told", or an error.
    type Row<'a> = (Vec<Change>, &'a str, Result<Option<usize>, ()>);
    let rows: [Row<'_>; 14] = [
        (vec![first(), other()], &one, Ok(Some(1))),
        (vec![first(), first()], &both, Ok(Some(2))),
        (vec![other()], "", Ok(Some(0))),
        (vec![named("create_content")], "", Ok(Some(0))),
        // The write can be saved, so a missing member is not an error.
        (vec![first()], "", Ok(None)),
        (vec![first(), first()], &one, Err(())),
        (vec![first()], &both, Err(())),
        (vec![first()], "[]", Err(())),
        (vec![first()], "[1]", Err(())),
        (vec![first()], "[[]]", Err(())),
        (vec![first()], "null", Err(())),
        (vec![first()], "{}", Err(())),
        (vec![named("later"), first()], &both, Ok(Some(2))),
        (vec![named("later"), first()], &one, Ok(Some(1))),
    ];
    for (changes, results, wanted) in rows {
        let results = match results {
            "" => String::new(),
            _ => format!(r#","content":{results}"#),
        };
        let saved = format!(r#"{{"committed":true,"inserted_ids":[]{results}}}"#);
        let db = Server::with_json(&saved);
        let got = db.client().write(&changes, &none());
        match wanted {
            Ok(count) => {
                let got = got.unwrap();
                assert_eq!(got.content.map(|all| all.len()), count, "{saved}");
                assert!(got.other.is_empty(), "the client reads this member");
            }
            Err(()) => assert_eq!(got.unwrap_err().kind(), Kind::UnknownOutcome, "{saved}"),
        }
        let planned =
            format!(r#"{{"committed":false,"dry_run":true,"more":0,"records":[]{results}}}"#);
        let db = Server::with_json(&planned);
        let got = db.client().dry_run(&changes, &none());
        match wanted {
            Ok(count) => assert_eq!(got.unwrap().content.map(|all| all.len()), count, "{planned}"),
            Err(()) => assert_eq!(got.unwrap_err().kind(), Kind::Protocol, "{planned}"),
        }
    }
    let twice = r#"{"committed":true,"inserted_ids":[],"content":[{"a":1,"a":2}]}"#;
    let error = Server::with_json(twice).client().write(&[first()], &none()).unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::UnknownOutcome, Some("repeated_name")));
}

#[test]
fn each_operation_with_a_result_needs_it() {
    let names = [
        "set_type",
        "delete_type",
        "add_document",
        "move_document",
        "delete_document",
        "restore_document",
        "add_blocks",
        "set_block",
        "move_block",
        "delete_block",
        "publish",
        "go_back",
        "erase_version",
    ];
    let server = Server::with_json(common::SAVED);
    for name in names {
        let change = [Change::operation(name, Record::new())];
        assert_eq!(server.client().write(&change, &none()).unwrap().content, None, "{name}");
    }
}

#[test]
fn expected_of_the_content_can_be_null() {
    let server = Server::with_json(common::SAVED);
    let db = server.client();
    for op in ["publish", "go_back", "set_type"] {
        for expected in [Value::Null, 3.into(), "a hash".into()] {
            db.write(&[Change::operation(op, [("expected", expected)])], &none()).unwrap();
        }
    }
    assert_eq!(server.requests().len(), 9);
    // Null for a record is still a comparison that got lost.
    for op in ["update", "delete", "set_block"] {
        let change = Change::operation(op, [("expected", Value::Null)]);
        assert_eq!(db.write(&[change], &none()).unwrap_err().kind(), Kind::Request, "{op}");
    }
}
