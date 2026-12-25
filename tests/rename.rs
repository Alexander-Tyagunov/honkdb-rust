//! Other names for fields and collections, and what a write tells about them, about an undo and about erased data.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::{Reply, SAVED, Server};
use lobsterdb::{
    Change, DryRunResult, Error, HistoryRequest, Json as RawJson, Kind, Record, Value,
    WriteOptions, WriteResult,
};
use serde_json::{Value as Json, json};

const DRY: &str = r#"{"committed":false,"dry_run":true,"types":{},"records":[],"more":0}"#;
const FIELD: &str = r#"{"collection":"private","field":"private-old","to":"private-new","rules_changed":2,"links_changed":1}"#;

fn field() -> Change {
    Change::rename_field("customers", "phone", "mobile")
}

fn collection() -> Change {
    Change::rename_collection("customers", "clients")
}

fn other() -> Change {
    Change::delete("bills", 1)
}

/// Adds members to the start of an answer.
fn with(answer: &str, members: &str) -> String {
    if members.is_empty() {
        return answer.to_owned();
    }
    answer.replacen('{', &format!("{{{members},"), 1)
}

fn write(changes: &[Change], members: &str) -> Result<WriteResult, Error> {
    let server = Server::with_json(with(SAVED, members));
    let result = server.client().write(changes, &WriteOptions::new());
    assert_eq!(server.requests().len(), 1);
    result
}

fn dry_run(changes: &[Change], members: &str) -> Result<DryRunResult, Error> {
    Server::with_json(with(DRY, members)).client().dry_run(changes, &WriteOptions::new())
}

fn repeated(change: Change, members: &str) -> WriteResult {
    let answer = with(SAVED, members);
    let server = Server::start(move |request| {
        Reply::json(request, answer.clone()).with("Lobster-Replayed", "yes")
    });
    let result = server.client().write(&[change], &WriteOptions::new()).unwrap();
    assert!(result.replayed);
    result
}

#[test]
fn a_rename_sends_only_what_the_program_sets() {
    let server = Server::with_json(SAVED);
    let db = server.client();
    let of_field = json!({ "op": "rename_field", "collection": "customers", "field": "phone", "to": "mobile" });
    let of_collection =
        json!({ "op": "rename_collection", "collection": "customers", "to": "clients" });
    let add = Change::add_fields("bills", vec![Record::from([("name", "a".into())])]);
    let of_fields =
        json!({ "op": "add_fields", "collection": "bills", "fields": [{ "name": "a" }] });
    for (change, wanted) in [(field(), of_field), (collection(), of_collection), (add, of_fields)] {
        for names in [None, Some(vec!["phone", "old"])] {
            let mut wanted = wanted.clone();
            let mut change = change.clone();
            if let Some(names) = names {
                wanted["reuse_names"] = json!(names);
                change = change.reuse_names(names);
            }
            db.write(&[change], &WriteOptions::new()).unwrap();
            let body: Json =
                serde_json::from_slice(&server.requests().last().unwrap().body).unwrap();
            assert_eq!(body, json!({ "changes": [wanted] }));
        }
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 6);
    assert!(requests.iter().all(|request| request.path == "/v1/write"), "the client asks nothing");
}

#[test]
fn wrong_names_to_use_again_are_not_sent() {
    let server = Server::with_json(SAVED);
    let none: [&str; 0] = [];
    let raw = |op: &str, value: Value| Change::operation(op, [("reuse_names", value)]);
    let mut wrong = vec![
        field().reuse_names(none),
        collection().reuse_names(none),
        Change::operation("create_collection", Record::new()).reuse_names(none),
        other().reuse_names(["a"]),
        Change::undo(7).reuse_names(["a"]),
    ];
    for op in ["add_fields", "rename_field", "rename_collection"] {
        let json = |text: &str| Value::from(RawJson::parse(text).unwrap());
        for value in [
            Value::Null,
            "a".into(),
            true.into(),
            Value::List(Vec::new()),
            json(" [ ] "),
            json("null"),
            json(r#"{"a":1}"#),
        ] {
            wrong.push(raw(op, value));
        }
    }
    for change in wrong {
        let error = server.client().write(&[change], &WriteOptions::new()).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{error}");
    }
    assert_eq!(server.connections(), 0);

    // The server looks at the operations that the client does not know, and at the names.
    for change in [
        raw("create_collection", Value::Null),
        raw("set_computed", Value::List(Vec::new())),
        raw("rename_field", RawJson::parse("[1]").unwrap().into()),
        Change::operation("create_collection", Record::new()).reuse_names(["a"]),
        Change::operation("set_computed", Record::new()).reuse_names(["a"]),
    ] {
        server.client().write(&[change], &WriteOptions::new()).unwrap();
    }
}

#[test]
fn a_write_and_a_dry_run_tell_the_new_names() {
    let whole = r#"{"collection":"private","field":null,"to":"private-new","rules_changed":1,"links_changed":0,"rules":["private rule"],"roles_not_changed":["private role"]}"#;
    let members = format!(r#""renamed":[{FIELD},{whole}]"#);
    let changes = [field(), collection()];
    let saved = write(&changes, &members).unwrap();
    let plan = dry_run(&changes, &members).unwrap();
    assert_eq!(saved.renamed, plan.renamed);
    assert!(saved.other.is_empty() && plan.other.is_empty());
    let [first, second] = saved.renamed.as_deref().unwrap() else { panic!("there are not two") };
    assert_eq!((first.collection.as_str(), first.to.as_str()), ("private", "private-new"));
    assert_eq!(first.field.as_deref(), Some("private-old"));
    assert_eq!((first.rules_changed, first.links_changed), (2, 1));
    // Not told, which is not the same as "none".
    assert_eq!((&first.rules, &first.roles_not_changed), (&None, &None));
    assert_eq!(second.field, None);
    assert_eq!(second.rules.as_deref(), Some(&["private rule".to_owned()][..]));
    assert_eq!(second.roles_not_changed.as_deref(), Some(&["private role".to_owned()][..]));
    let shown = format!("{first:?} {second:?} {saved:?} {plan:?}");
    assert!(shown.starts_with("Renamed(2 rules, 1 links) Renamed(1 rules, 0 links)"), "{shown}");
    assert!(!shown.contains("private"), "{shown}");
}

#[test]
fn new_names_that_the_answer_leaves_out_are_not_told() {
    let count = |changes: &[Change], members: &str| {
        let saved = write(changes, members).unwrap().renamed.map(|all| all.len());
        let plan = dry_run(changes, members).unwrap().renamed.map(|all| all.len());
        assert_eq!(saved, plan);
        saved
    };
    let raw = Change::operation("rename_field", [("to", "a".into())]);
    for changes in [vec![field()], vec![collection()], vec![raw], vec![other(), field(), other()]] {
        for missing in ["", r#""renamed":null"#] {
            assert_eq!(count(&changes, missing), None, "{missing}");
        }
        assert_eq!(count(&changes, r#""renamed":[]"#), Some(0));
        assert_eq!(count(&changes, &format!(r#""renamed":[{FIELD}]"#)), Some(1));
    }
    assert_eq!(count(&[other()], ""), Some(0));
    // The renames say nothing about new fields.
    let saved = write(&[field()], "").unwrap();
    assert_eq!((saved.added_fields, saved.second_links), (Some(Vec::new()), Some(Vec::new())));

    for change in [field(), other()] {
        let result = repeated(change, "");
        assert_eq!((result.renamed, result.schema_kept), (None, None));
    }
}

#[test]
fn texts_for_a_person_come_to_the_program_and_into_no_log() {
    let purge = Change::operation("purge", [("collection", "bills".into()), ("id", 1.into())]);
    let note = r#""note":"private: make a new backup""#;
    let saved = write(std::slice::from_ref(&purge), note).unwrap();
    // The program needs it after a lost answer too.
    for result in [saved, repeated(purge.clone(), note)] {
        assert_eq!(result.note.as_deref(), Some("private: make a new backup"));
        assert!(result.other.is_empty());
        assert_eq!(format!("{result:?}"), "WriteResult(0 new records)");
    }
    assert_eq!(write(&[purge], "").unwrap().note, None);

    let texts = r#""outside":"private 1","older_versions":"private 2","reuse_risk":"private 3","roles_changed":["private"]"#;
    let plan = dry_run(&[field()], texts).unwrap();
    assert_eq!(plan.outside.as_deref(), Some("private 1"));
    assert_eq!(plan.older_versions.as_deref(), Some("private 2"));
    assert_eq!(plan.reuse_risk.as_deref(), Some("private 3"));
    assert_eq!(plan.roles_changed.as_deref(), Some(&["private".to_owned()][..]));
    assert!(plan.other.is_empty());
    assert_eq!(format!("{plan:?}"), "DryRunResult(0 records, 0 more)");
    let plan = dry_run(&[field()], "").unwrap();
    let texts = (plan.outside, plan.older_versions, plan.reuse_risk, plan.roles_changed);
    assert_eq!(texts, (None, None, None, None));
}

#[test]
fn an_undo_tells_that_the_structure_stays() {
    let kept = r#""schema_kept":true"#;
    let undo = || [Change::undo(7)];
    assert_eq!(write(&undo(), kept).unwrap().schema_kept, Some(true));
    assert!(dry_run(&undo(), kept).unwrap().schema_kept);
    assert_eq!(write(&undo(), "").unwrap().schema_kept, Some(false));
    assert!(!dry_run(&undo(), "").unwrap().schema_kept);
    assert_eq!(repeated(Change::undo(7), "").schema_kept, None);
}

#[test]
fn wrong_new_names_are_a_wrong_answer() {
    let line = |from: &str, to: &str| {
        assert!(FIELD.contains(from), "{from}");
        format!(r#""renamed":[{}]"#, FIELD.replacen(from, to, 1))
    };
    let both = [
        r#""renamed":{}"#.to_owned(),
        r#""renamed":[1]"#.to_owned(),
        r#""renamed":["private"]"#.to_owned(),
        line(r#""collection":"private""#, r#""collection":"""#),
        line(r#""field":"private-old","#, ""),
        line(r#""private-old""#, "1"),
        line(r#""private-old""#, r#""""#),
        line(r#""to":"private-new","#, ""),
        line(":2", ":-1"),
        line(":1", r#":"1""#),
        line("{", r#"{"rules":[1],"#),
        line("{", r#"{"rules":"private","#),
        line("{", r#"{"roles_not_changed":true,"#),
        r#""schema_kept":"private""#.to_owned(),
    ];
    let hides = |error: &Error| {
        let shown = format!("{error} {error:?} {error:#?}");
        assert!(!shown.contains("private"), "{shown}");
    };
    let only_write = [r#""note":1"#, r#""note":["private"]"#];
    let only_dry_run = [
        r#""outside":["private"]"#,
        r#""older_versions":1"#,
        r#""reuse_risk":true"#,
        r#""roles_changed":"private""#,
        r#""roles_changed":[1]"#,
    ];
    for wrong in both.iter().map(String::as_str).chain(only_write) {
        let error = write(&[field()], wrong).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{wrong}");
        hides(&error);
    }
    for wrong in both.iter().map(String::as_str).chain(only_dry_run) {
        let error = dry_run(&[field()], wrong).unwrap_err();
        hides(&error);
    }
}

#[test]
fn the_history_tells_the_renames() {
    let read = |renamed: &str| {
        let entry = format!(
            r#"{{"change":7,"at":"2026-01-02T03:04:05Z","records":0,"schema":true{renamed}}}"#
        );
        let answer = format!(r#"{{"changes":[{entry}],"more":0,"types":{{}}}}"#);
        let history = Server::with_json(answer).client().history(&HistoryRequest::default());
        history.map(|mut history| history.changes.remove(0))
    };
    let entry = read(r#","renamed":["private a to b"]"#).unwrap();
    assert_eq!(entry.renamed.as_deref(), Some(&["private a to b".to_owned()][..]));
    assert_eq!(format!("{entry:?}"), "HistoryEntry(7)");
    // Another token than `admin` sees only that the structure changed.
    let entry = read("").unwrap();
    assert_eq!((entry.renamed, entry.is_schema), (None, true));
    assert_eq!(read(r#","renamed":"private""#).unwrap_err().kind(), Kind::Protocol);
}

#[test]
fn the_error_for_an_old_name_does_not_tell_how_to_use_it_again() {
    let body =
        r#"{"error":{"code":"name_retired","message":"private","hint":"private: reuse_names"}}"#;
    let server = Server::start(move |request| Reply::new(request, 409, "application/json", body));
    let error = server.client().write(&[field()], &WriteOptions::new()).unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Request, Some("name_retired")));
    let shown = format!("{error} {error:?}");
    assert!(!shown.contains("private") && !shown.contains("reuse"), "{shown}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "the client does not send it again");
    assert!(!requests[0].text().contains("reuse_names"));
}
