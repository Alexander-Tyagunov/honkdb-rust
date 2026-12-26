//! Loads, with an imitation of the server.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;

use common::{Reply, Server};
use lobsterdb::{Change, Error, Json, Kind, LoadOptions, LoadResult, Record, Value};

const INFO: &str = r#"{"version":"0","idempotency":{"seconds":3600}}"#;

fn insert(name: &str) -> Change {
    Change::insert("things", Record::from([("name", name.into())]))
}

/// Two inserts with labels, an update and a delete.
fn changes() -> Vec<Change> {
    let link = Record::from([("name", "private".into()), ("boss", Value::label("a"))]);
    vec![
        insert("private").label("a"),
        Change::insert("things", link).label("b-2"),
        Change::update("things", 7, Record::from([("name", Value::Null)])),
        Change::delete("things", 8),
    ]
}

fn answer(more: &str) -> String {
    format!(r#"{{"committed":true,"inserted":2,"updated":1,"deleted":1{more}}}"#)
}

fn ask(changes: &[Change], answer: impl Into<String>) -> Result<LoadResult, Error> {
    Server::with_json(answer).client().load(changes, &LoadOptions::new())
}

fn create() -> Change {
    let fields = vec![Record::from([("name", "name".into()), ("type", "string".into())])];
    Change::operation(
        "create_collection",
        [("collection", "people".into()), ("fields", fields.into())],
    )
}

#[test]
fn each_change_is_one_line() {
    let server = Server::with_json(answer(r#","refs":{"a":"1","b-2":"2"}"#));
    let options = LoadOptions::new().reason("why\n").create(create().reuse_names(["old"]));
    let saved = server.client().load(&changes(), &options).unwrap();
    assert_eq!((saved.inserted, saved.updated, saved.deleted), (2, 1, 1));
    let request = &server.requests()[0];
    let expected = concat!(
        r#"{"reason":"why\n","create":{"collection":"people","fields":[{"name":"name","type":"string"}],"reuse_names":["old"]}}"#,
        "\n",
        r#"{"op":"insert","collection":"things","record":{"name":"private"},"ref":"a"}"#,
        "\n",
        r#"{"op":"insert","collection":"things","record":{"boss":{"ref":"a"},"name":"private"},"ref":"b-2"}"#,
        "\n",
        r#"{"op":"update","collection":"things","id":7,"record":{"name":null}}"#,
        "\n",
        r#"{"op":"delete","collection":"things","id":8}"#,
        "\n",
    );
    let json = |text: &str| -> Vec<serde_json::Value> {
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    };
    assert_eq!(json(request.text()), json(expected));
    assert!(request.text().ends_with("}\n"));
    assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/v1/load"));
    assert_eq!(request.header("Content-Type"), Some("application/x-ndjson"));
    assert_eq!(request.header("Idempotency-Key"), None);
}

#[test]
fn json_of_the_program_cannot_start_a_line() {
    let wild =
        "{\"a\":\r\n1,\n\"b\":\"x\\ny\"}\n{\"op\":\"delete\",\"collection\":\"things\",\"id\":1}";
    assert!(Json::parse(wild).is_err(), "two values are not JSON");
    let json = Json::parse("[\n1\r,\n{\"a\":\n\"x\\n\u{2028}y\"\r\n}\n]").unwrap();
    let options = LoadOptions::new().create(Change::operation(
        "create_collection",
        [("collection", "things".into()), ("fields", Json::parse("[\n]").unwrap().into())],
    ));
    let server = Server::with_json(r#"{"committed":true,"inserted":1,"updated":0,"deleted":0}"#);
    let record = Record::from([("data", json.into())]);
    server.client().load(&[Change::insert("things", record)], &options).unwrap();
    let requests = server.requests();
    let text = requests[0].text();
    assert_eq!(text.matches('\n').count(), 2, "{text}");
    assert!(!text.contains('\r'));
    assert!(text.contains("\"x\\n\u{2028}y\""), "the text of a value is the same: {text}");
}

#[test]
fn a_wrong_load_is_not_sent() {
    let server = Server::with_json(answer(""));
    let db = server.client();
    let none = LoadOptions::new();
    let refused = |changes: &[Change], options: &LoadOptions, text: &str| {
        for error in
            [db.load(changes, options).unwrap_err(), db.dry_run_load(changes, options).unwrap_err()]
        {
            assert_eq!((error.kind(), error.status()), (Kind::Request, None));
            assert!(error.to_string().contains(text), "{error}");
            assert!(!format!("{error} {error:?}").contains("private"));
        }
    };
    refused(&[insert("a"), insert("private").label("")], &none, "change 2");
    refused(&[insert("private").label(" ")], &none, "label");
    let null = Record::from([("collection", "things".into()), ("ref", Value::Null)]);
    refused(&[Change::operation("insert", null)], &none, "label");
    // The same rules as for a write.
    refused(&[Change::update("things", 0, Record::new())], &none, "change 1");
    refused(&[Change::delete("things", 1).expected(Record::new())], &none, "expected");
    refused(&[], &LoadOptions::new().create(insert("private")), "create_collection");
    let no_names: [&str; 0] = [];
    refused(&[], &LoadOptions::new().create(create().reuse_names(no_names)), "reuse_names");
    assert!(server.requests().is_empty());
}

#[test]
fn labels_get_their_ids() {
    let refs = |more: &str| ask(&changes(), answer(more)).unwrap().refs;
    let ids = |all: &[(&str, i64)]| -> Option<BTreeMap<String, i64>> {
        Some(all.iter().map(|(label, id)| ((*label).to_owned(), *id)).collect())
    };
    assert_eq!(refs(r#","refs":{"a":"1","b-2":"2"}"#), ids(&[("a", 1), ("b-2", 2)]));
    // The token cannot read the other record.
    assert_eq!(refs(r#","refs":{"a":"1"}"#), ids(&[("a", 1)]));
    assert_eq!(refs(r#","refs":{}"#), ids(&[]));
    // Not told.
    assert_eq!(refs(r#","refs_complete":false"#), None);
    assert_eq!(refs(""), None);
    // A load without labels.
    let saved = ask(
        &[insert("a")],
        r#"{"committed":true,"inserted":1,"updated":0,"deleted":0,"change":9}"#,
    );
    let saved = saved.unwrap();
    assert_eq!((saved.refs, saved.change, saved.replayed), (ids(&[]), Some(9), false));
}

#[test]
fn a_wrong_answer_has_an_unknown_outcome() {
    for wrong in [
        String::new(),
        "{}".to_owned(),
        answer("").replace("true", "false"),
        answer(r#","dry_run":true"#),
        answer("").replace(r#""inserted":2"#, r#""inserted":1"#),
        answer("").replace(r#""updated":1"#, r#""updated":2"#),
        answer("").replace(r#""deleted":1"#, r#""deleted":0"#),
        answer("").replace(r#","deleted":1"#, ""),
        answer(r#","refs":{"a":"1","private":"2"}"#),
        answer(r#","refs":{"a":"0"}"#),
        answer(r#","refs":{"a":1}"#),
        answer(r#","refs":{"a":"1","a":"1"}"#),
        answer(r#","refs":[]"#),
        answer(r#","refs_complete":"no""#),
        answer(r#","change":-1"#),
    ] {
        let error = ask(&changes(), wrong.clone()).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{wrong}");
        assert!(!format!("{error} {error:?}").contains("private"));
    }
}

#[test]
fn a_dry_run_saves_nothing() {
    let good = r#"{"committed":false,"dry_run":true,"inserted":2,"updated":1,"deleted":1,"roles_changed":["private"],"new":1}"#;
    let server = Server::with_json(good);
    // A dry run never has a key.
    let result = server.client_with_keys().dry_run_load(&changes(), &LoadOptions::new()).unwrap();
    assert_eq!((result.inserted, result.updated, result.deleted), (2, 1, 1));
    assert_eq!(result.roles_changed, Some(vec!["private".to_owned()]));
    assert_eq!(result.other.len(), 1);
    assert!(!format!("{result:?}").contains("private"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].text().starts_with("{\"dry_run\":true}\n"));
    assert_eq!(requests[0].header("Idempotency-Key"), None);
    for (wrong, kind) in [
        (answer(""), Kind::UnknownOutcome),
        (good.replace(r#""dry_run":true,"#, ""), Kind::UnknownOutcome),
        (good.replace(r#""inserted":2"#, r#""inserted":3"#), Kind::Protocol),
    ] {
        let db = Server::with_json(wrong.clone());
        let error = db.client().dry_run_load(&changes(), &LoadOptions::new()).unwrap_err();
        assert_eq!(error.kind(), kind, "{wrong}");
    }
}

#[test]
fn a_lost_answer_is_sent_again_only_with_a_key() {
    let start = || {
        Server::start(|request| match (request.path.as_str(), request.number) {
            ("/v1/info", _) => Reply::json(request, INFO),
            (_, 1 | 2) => Reply::nothing(request),
            _ => Reply::json(request, answer(r#","refs_complete":false"#))
                .with("Lobster-Replayed", "yes"),
        })
    };
    let server = start();
    let error = server.client().load(&changes(), &LoadOptions::new()).unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome);
    assert_eq!(server.requests().len(), 1);

    let server = start();
    let saved = server.client_with_keys().load(&changes(), &LoadOptions::new()).unwrap();
    assert!(saved.replayed && saved.refs.is_none());
    let requests = server.requests();
    let loads: Vec<_> = requests.iter().filter(|request| request.path == "/v1/load").collect();
    assert_eq!(loads.len(), 2);
    assert_eq!(loads[0].body, loads[1].body);
    let key = |index: usize| loads[index].header("Idempotency-Key");
    assert!(key(0).is_some() && key(0) == key(1));
}

#[test]
fn an_error_has_the_number_of_the_line() {
    let body = r#"{"error":{"code":"invalid_value","message":"private","position":3}}"#;
    let server = Server::start(move |request| Reply::new(request, 400, "application/json", body));
    let error = server.client().load(&changes(), &LoadOptions::new()).unwrap_err();
    assert_eq!((error.kind(), error.position()), (Kind::Request, Some(3)));
    assert!(!format!("{error} {error:?}").contains("private"));
}

#[test]
fn a_summary_hides_labels_and_names() {
    let saved = ask(&changes(), answer(r#","refs":{"a":"1"},"new":"private""#)).unwrap();
    let options = LoadOptions::new().reason("private").create(create());
    let shown = format!("{saved:?} {options:?} {:?}", changes());
    assert!(shown.contains("2 inserted, 1 updated, 1 deleted") && shown.contains("new"), "{shown}");
    assert!(!shown.contains("private") && !shown.contains("b-2"), "{shown}");
}
