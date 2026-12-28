//! The content of a website: what `content` sends, and how the client reads the answers.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::{CHECK, Reply, Request, Server, TOKEN};
use honkdb::website::{
    AddBlocks, AddDocument, Added, BlockId, Changed, Defined, DeleteBlock, DeleteDocument,
    DeleteSettings, DeleteType, EraseVersion, GoBack, MoveBlock, MoveDocument, NewBlock, Place,
    Publish, Published, RestoreDocument, Restored, SetBlock, SetSettings, SetType, create_content,
};
use honkdb::{Change, Content, Error, Json, Kind, Record, Value, WriteOptions};
use serde_json::{Value as Read, json};

const LONG: i64 = 9_007_199_254_740_993;

fn none() -> WriteOptions {
    WriteOptions::new()
}

fn raw(text: &str) -> Value {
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
    ask("a_later_question", "of", raw("1.50"));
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
        raw(" null "),
        raw(r#"" ""#),
        raw(" [ ] "),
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
        "set_settings",
        "delete_settings",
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
    for op in ["publish", "go_back", "set_type", "delete_type", "set_settings", "delete_settings"] {
        for expected in [Value::Null, 3.into(), "a hash".into()] {
            db.write(&[Change::operation(op, [("expected", expected)])], &none()).unwrap();
        }
    }
    assert_eq!(server.requests().len(), 18);
    // Null for a record is still a comparison that got lost.
    for op in ["update", "delete", "set_block"] {
        let change = Change::operation(op, [("expected", Value::Null)]);
        assert_eq!(db.write(&[change], &none()).unwrap_err().kind(), Kind::Request, "{op}");
    }
}

/// The body of a write with these changes, without the brackets around them.
fn body_of(change: impl Into<Change>) -> String {
    let server = Server::with_json(common::SAVED);
    server.client().write(&[change.into()], &none()).unwrap();
    let body: Read = serde_json::from_str(server.requests()[0].text()).unwrap();
    body["changes"][0].to_string()
}

#[test]
fn each_type_makes_its_operation() {
    let hero = || NewBlock::new("hero").named("top").setting("n", LONG);
    let inner = NewBlock::new("page").settings(json!({"title": "T", "o": {"a": [1.5, null]}}));
    let page = inner.slot("main", [hero()]).slot("main", [NewBlock::new("text")]);
    let id = BlockId::from(4);
    let rows: Vec<(Change, Read)> = vec![
        (create_content(), json!({"op": "create_content"})),
        (
            SetType::new("hero", json!({"settings": []})).into(),
            json!({"op": "set_type", "name": "hero", "definition": {"settings": []}}),
        ),
        (
            SetType::new("hero", json!({})).expected("h").into(),
            json!({"op": "set_type", "name": "hero", "definition": {}, "expected": "h"}),
        ),
        (
            DeleteType::new("hero", "h").into(),
            json!({"op": "delete_type", "name": "hero", "expected": "h"}),
        ),
        (
            SetSettings::new("spacing", json!([{"name": "top"}])).expected("h").into(),
            json!({"op": "set_settings", "name": "spacing", "settings": [{"name": "top"}],
                "expected": "h"}),
        ),
        (
            DeleteSettings::new("spacing", "h").into(),
            json!({"op": "delete_settings", "name": "spacing", "expected": "h"}),
        ),
        (
            AddDocument::new("index", page).named("home").into(),
            json!({"op": "add_document", "path": "index", "as": "home", "block": {
                "type": "page", "settings": {"title": "T", "o": {"a": [1.5, null]}},
                "slots": {"main": [
                    {"type": "hero", "as": "top", "settings": {"n": LONG}}, {"type": "text"}
                ]}
            }}),
        ),
        (
            MoveDocument::new(1, "a", 2).into(),
            json!({"op": "move_document", "document": 1, "path": "a", "seen": 2}),
        ),
        (
            DeleteDocument::new(1, 2).into(),
            json!({"op": "delete_document", "document": 1, "seen": 2}),
        ),
        (
            RestoreDocument::new(1, 3).seen(2).into(),
            json!({"op": "restore_document", "document": 1, "version": 3, "seen": 2}),
        ),
        (
            AddBlocks::new(Place::into_slot(id.clone(), "main"), [hero()]).into(),
            json!({"op": "add_blocks", "at": {"into": 4, "slot": "main"},
                "blocks": [{"type": "hero", "as": "top", "settings": {"n": LONG}}]}),
        ),
        (
            SetBlock::new("top", json!({"a": null})).seen(2).into(),
            json!({"op": "set_block", "block": "top", "settings": {"a": null}, "seen": 2}),
        ),
        (
            MoveBlock::new(4, Place::before("top")).seen(2).into(),
            json!({"op": "move_block", "block": 4, "at": {"before": "top"}, "seen": 2}),
        ),
        (
            MoveBlock::new(4, Place::after(5)).into(),
            json!({"op": "move_block", "block": 4, "at": {"after": 5}}),
        ),
        (DeleteBlock::new(4).seen(2).into(), json!({"op": "delete_block", "block": 4, "seen": 2})),
        (Publish::new(None).into(), json!({"op": "publish", "expected": null})),
        (
            Publish::new(Some(3)).documents([1, 2]).remove([5]).sha256("h").label("May").into(),
            json!({"op": "publish", "expected": 3, "documents": [1, 2], "remove": [5],
                "sha256": "h", "label": "May"}),
        ),
        (GoBack::new(2, 3).into(), json!({"op": "go_back", "version": 2, "expected": 3})),
        (EraseVersion::new(2).into(), json!({"op": "erase_version", "version": 2})),
    ];
    for (change, wanted) in rows {
        let sent: Read = serde_json::from_str(&body_of(change)).unwrap();
        assert_eq!(sent, wanted);
        // The same operation from its JSON.
        let sent: Read =
            serde_json::from_str(&body_of(Change::try_from(wanted.clone()).unwrap())).unwrap();
        assert_eq!(sent, wanted);
    }
}

#[test]
fn settings_that_are_no_object_are_not_sent() {
    let server = Server::with_json(common::SAVED);
    let db = server.client();
    for wrong in [json!(null), json!([]), json!("private"), json!(1)] {
        let block = || NewBlock::new("text").settings(wrong.clone());
        let deep = NewBlock::new("page").slot("main", [NewBlock::new("row"), block()]);
        let changes: [Change; 4] = [
            SetBlock::new(1, wrong.clone()).into(),
            AddBlocks::new(Place::after(1), [NewBlock::new("row"), block()]).into(),
            AddDocument::new("index", deep).into(),
            AddDocument::new("index", block()).into(),
        ];
        for change in changes {
            let error = db.write(&[change], &none()).unwrap_err();
            assert_eq!(error.kind(), Kind::Request);
            assert_hides(&format!("{error} {error:?}"));
        }
    }
    assert!(server.requests().is_empty());
    // An object can also come as a text.
    let sent = body_of(SetBlock::new(1, Json::parse(r#"{"a":1.50}"#).unwrap()));
    assert!(sent.contains(r#""settings":{"a":1.5}"#), "{sent}");
}

#[test]
fn an_operation_from_json_needs_its_name() {
    for wrong in [json!([]), json!("publish"), json!({"private": 1}), json!({"op": 1})] {
        let error = Change::try_from(wrong).unwrap_err();
        assert_eq!(error.kind(), Kind::Request);
        assert_hides(&format!("{error} {error:?}"));
    }
    let mut lost = json!({"op": "update", "collection": "a", "id": 1, "expected": null});
    let server = Server::with_json(common::SAVED);
    let write = |change: &Read| {
        server.client().write(&[Change::try_from(change.clone()).unwrap()], &none())
    };
    assert_eq!(write(&lost).unwrap_err().kind(), Kind::Request);
    lost["expected"] = json!({"n": 1});
    write(&lost).unwrap();
}

#[test]
fn a_value_from_serde_json_keeps_its_numbers() {
    let text = r#"[9223372036854775807,-9223372036854775808,18446744073709551615,0.1,1e300,-0.0]"#;
    let value: Read = serde_json::from_str(text).unwrap();
    let server = Server::with_json(r#"{"pages":[]}"#);
    let db = server.client();
    db.content("pages", &Record::from([("n", value.clone().into())])).unwrap();
    let sent: Read = serde_json::from_str(server.requests()[0].text()).unwrap();
    assert_eq!(sent["n"], value);
    assert_eq!(Json::from(value.clone()).read::<Read>().unwrap(), value);
    // Each number becomes the nearest float.
    let near = Json::parse("[0.10000000000000000555, 5e-324, 1.7976931348623157e308]").unwrap();
    assert_eq!(near.read::<Vec<f64>>().unwrap(), [0.1, 5e-324, f64::MAX]);
    // An answer can have more levels than `serde_json` reads.
    let deep = |lists| {
        let answer = format!(r#"{{"a":{}{}}}"#, "[".repeat(lists), "]".repeat(lists));
        ask(&answer).unwrap().answer
    };
    assert!(deep(126).read::<Read>().is_ok());
    assert_eq!(deep(127).read::<Read>().unwrap_err().kind(), Kind::Protocol);
    let error = Json::parse(r#"{"a":"private"}"#).unwrap().read::<Vec<i64>>().unwrap_err();
    assert_eq!(error.kind(), Kind::Protocol);
    assert_hides(&format!("{error} {error:?}"));
}

#[test]
fn the_results_have_types() {
    let parse = |text: &str| Json::parse(text).unwrap();
    let added = parse(
        r#"{"document":1,"path":"private","revision":2,"blocks":[9007199254740993,4],"names":{"a":4}}"#,
    );
    let added = Added::try_from(&added).unwrap();
    assert_eq!((added.document, added.revision, &added.blocks), (1, 2, &vec![LONG, 4]));
    assert_eq!((added.names["a"], added.other.get("path").is_some()), (4, true));
    assert_hides(&format!("{added:?}"));

    let changed = Changed::try_from(&parse(r#"{"block":4,"revision":2,"changed":true}"#)).unwrap();
    assert_eq!((changed.block, changed.document, changed.revision), (Some(4), None, 2));

    let text = r#"{"document":1,"revision":2,"block_count":7,"media_ids":{"3":9},"deleted_documents":[5]}"#;
    let back = Restored::try_from(&parse(text)).unwrap();
    assert_eq!((back.media_ids[&3], back.deleted_documents), (9, vec![5]));
    let back =
        Restored::try_from(&parse(r#"{"document":1,"revision":2,"block_count":7}"#)).unwrap();
    assert!(back.media_ids.is_empty() && back.deleted_documents.is_empty());

    let kind = Defined::try_from(&parse(r#"{"type":"a","sha256":"h","changed":false}"#)).unwrap();
    assert_eq!((kind.name.as_str(), kind.sha256.as_str(), kind.changed), ("a", "h", false));
    let text = r#"{"settings":"s","sha256":"g","changed":true,
        "types":[{"type":"a","sha256":"h","changed":true}]}"#;
    let shared = Defined::try_from(&parse(text)).unwrap();
    assert_eq!((shared.name.as_str(), &shared.types[0].name[..]), ("s", "a"));
    let wrong = r#"{"settings":"s","sha256":"g","changed":true,"types":[{"type":"a"}]}"#;
    assert!(Defined::try_from(&parse(wrong)).is_err());

    let text = r#"{"sha256":"h","document_count":2,"changes":[
        {"document":1,"path":"b","path_before":"a","change":"changed","changed_blocks":{"count":3}},
        {"document":2,"path":"c","change":"removed","still_in":[1,2]}]}"#;
    let plan = Published::try_from(&parse(text)).unwrap();
    assert_eq!((plan.version, plan.changes.len()), (None, 2));
    assert_eq!(plan.changes[0].path_before.as_deref(), Some("a"));
    assert_eq!(
        (plan.changes[1].change.as_str(), &plan.changes[1].still_in[..]),
        ("removed", &[1, 2][..])
    );
    let back = Published::try_from(&parse(r#"{"version":3,"sha256":"h"}"#)).unwrap();
    assert_eq!((back.version, back.changes.len()), (Some(3), 0));

    for wrong in [
        "[]",
        "null",
        "{}",
        r#"{"document":"private","revision":2,"blocks":[]}"#,
        r#"{"document":1,"revision":2,"blocks":["private"]}"#,
        r#"{"document":1,"revision":2,"blocks":[1],"names":{"private":"x"}}"#,
        r#"{"document":0,"revision":2,"blocks":[1]}"#,
        r#"{"document":1.5,"revision":2,"blocks":[]}"#,
    ] {
        let error = Added::try_from(&parse(wrong)).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{wrong}");
        assert_hides(&format!("{error} {error:?}"));
    }
}
