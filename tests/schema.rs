//! New fields of a collection, what a write tells about them, and what a server says about itself.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::time::Duration;

use common::{CHECK, Reply, SAVED, Server};
use lobsterdb::{
    Change, DryRunResult, Error, Kind, Record, Roles, ServerInfo, Value, WriteOptions, WriteResult,
};
use serde_json::{Value as Json, json};

const DRY: &str = r#"{"committed":false,"dry_run":true,"types":{},"records":[],"more":0}"#;

fn field(name: &str) -> Record {
    Record::from([("name", name.into()), ("type", "string".into())])
}

fn add() -> Change {
    Change::add_fields("bills", vec![field("country")])
}

fn names(roles: &[&str]) -> Option<Roles> {
    Some(Roles::Names(roles.iter().map(|&name| name.to_owned()).collect()))
}

/// Adds members to the start of an answer.
fn with(answer: &str, members: &str) -> String {
    answer.replacen('{', &format!("{{{members},"), 1)
}

fn write(answer: impl Into<String>) -> Result<WriteResult, Error> {
    let server = Server::with_json(answer);
    let result = server.client().write(&[add()], &WriteOptions::new());
    assert_eq!(server.requests().len(), 1);
    result
}

fn dry_run(answer: impl Into<String>) -> Result<DryRunResult, Error> {
    Server::with_json(answer).client().dry_run(&[add()], &WriteOptions::new())
}

/// Fails when the text of an error has something of the answer.
fn assert_hides(error: &Error) {
    let shown = format!("{error} {error:?} {error:#?}");
    assert!(!shown.contains("private"), "{shown}");
}

#[test]
fn add_fields_sends_only_what_the_program_sets() {
    let server = Server::start(|request| {
        let is_dry_run = request.text().contains("dry_run");
        Reply::json(request, if is_dry_run { DRY } else { SAVED })
    });
    let db = server.client();
    let fill = || Record::from([("country", "DE".into())]);
    let with_null = Record::from([("country", Value::Null)]);
    let fields = json!([{ "name": "country", "type": "string" }]);
    let cases = [
        (add(), json!({})),
        (add().fill(fill()), json!({ "fill": { "country": "DE" } })),
        // The server refuses this null, so it must see it.
        (add().fill(with_null), json!({ "fill": { "country": null } })),
        (add().roles_can_use(false), json!({ "roles_can_use": false })),
        (
            add().fill(fill()).roles_can_use(true),
            json!({ "fill": { "country": "DE" }, "roles_can_use": true }),
        ),
        (
            Change::operation(
                "add_fields",
                [("collection", "bills".into()), ("fields", vec![field("country")].into())],
            ),
            json!({}),
        ),
    ];
    for (change, more) in cases {
        let count = server.requests().len();
        let changes = [change];
        db.write(&changes, &WriteOptions::new()).unwrap();
        db.dry_run(&changes, &WriteOptions::new()).unwrap();
        let mut wanted = json!({ "op": "add_fields", "collection": "bills", "fields": fields });
        for (name, value) in more.as_object().unwrap() {
            wanted[name] = value.clone();
        }
        let requests = server.requests();
        assert_eq!(requests.len(), count + 2);
        for request in &requests[count..] {
            assert_eq!(request.path, "/v1/write", "the client asks the server nothing before it");
            let body: Json = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(body["changes"], json!([wanted]));
            let is_set = more.get("roles_can_use").is_some();
            assert_eq!(request.text().contains("roles_can_use"), is_set);
        }
    }
}

#[test]
fn a_wrong_fill_is_not_sent() {
    let server = Server::with_json(SAVED);
    let raw = |fill: Value| {
        let field = field("country");
        Change::operation(
            "add_fields",
            [("collection", "bills".into()), ("fields", vec![field].into()), ("fill", fill)],
        )
    };
    for change in [
        add().fill(Record::new()),
        raw(Record::new().into()),
        raw(Value::Null),
        raw("DE".into()),
        raw(Value::List(Vec::new())),
        // These are options of add_fields.
        Change::delete("bills", 1).fill(Record::from([("country", "DE".into())])),
        Change::delete("bills", 1).roles_can_use(true),
    ] {
        let error = server.client().write(&[change], &WriteOptions::new()).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::Request, None), "{error}");
    }
    assert_eq!(server.connections(), 0);
}

#[test]
fn a_write_tells_the_new_fields() {
    let result = write(with(
        SAVED,
        r#""added_fields":[{"collection":"bills","field":"country","filled":2}],"second_links":[{"collection":"bills","field":"payer","target":"customers","use":"has(bills.customer)"}]"#,
    ))
    .unwrap();
    let [added] = result.added_fields.as_deref().unwrap() else { panic!("there is not one") };
    assert_eq!(
        (added.collection.as_str(), added.field.as_str(), added.filled),
        ("bills", "country", 2)
    );
    // A real write does not tell the roles, which is not the same as "no role".
    assert_eq!((&added.visible_to_roles, &added.writable_by_roles), (&None, &None));
    let [link] = result.second_links.as_deref().unwrap() else { panic!("there is not one") };
    assert_eq!((link.collection.as_str(), link.field.as_str()), ("bills", "payer"));
    assert_eq!(
        (link.target.as_str(), link.use_instead.as_str()),
        ("customers", "has(bills.customer)")
    );
    assert!(!result.replayed && result.other.is_empty());
    assert_eq!(format!("{added:?} {link:?}"), "AddedField(2 filled) SecondLink");
}

#[test]
fn a_dry_run_tells_the_roles_in_each_form() {
    let read = |visible: &str, writable: &str| {
        let field = format!(
            r#"{{"collection":"bills","field":"country","filled":0,"visible_to_roles":{visible},"writable_by_roles":{writable}}}"#
        );
        dry_run(with(DRY, &format!(r#""added_fields":[{field}]"#)))
            .map(|result| result.added_fields.unwrap().remove(0))
    };
    for (visible, writable, wanted, can_read) in [
        (r#"["anna","own"]"#, "[]", (names(&["anna", "own"]), names(&[])), true),
        ("true", "false", (Some(Roles::Yes), Some(Roles::No)), true),
        ("false", "false", (Some(Roles::No), Some(Roles::No)), false),
    ] {
        let field = read(visible, writable).unwrap();
        assert_eq!(field.visible_to_roles.as_ref().map(Roles::is_any), Some(can_read));
        assert_eq!(field.writable_by_roles.as_ref().map(Roles::is_any), Some(false));
        assert!(!format!("{:?}", field.visible_to_roles).contains("own"));
        assert_eq!((field.visible_to_roles, field.writable_by_roles), wanted);
    }
    // The four states are all different.
    let states = [names(&[]), Some(Roles::Yes), Some(Roles::No), None];
    for (n, state) in states.iter().enumerate() {
        assert_eq!(states.iter().position(|other| other == state), Some(n));
    }
    for wrong in ["\"own\"", "1", "{}", "[1]", "[null]", "\"true\""] {
        assert_eq!(read(wrong, "false").unwrap_err().kind(), Kind::Protocol, "{wrong}");
    }
}

/// What a write and a dry run of these changes tell about the new fields and the second links: the lengths of the
/// lists, or `None` for "not told".
fn told(changes: &[Change], members: &str) -> [(Option<usize>, Option<usize>); 2] {
    let answer = |text: &str| if members.is_empty() { text.into() } else { with(text, members) };
    let options = WriteOptions::new();
    let saved = Server::with_json(answer(SAVED)).client().write(changes, &options).unwrap();
    let plan = Server::with_json(answer(DRY)).client().dry_run(changes, &options).unwrap();
    [
        (saved.added_fields.map(|all| all.len()), saved.second_links.map(|all| all.len())),
        (plan.added_fields.map(|all| all.len()), plan.second_links.map(|all| all.len())),
    ]
}

#[test]
fn new_fields_that_the_answer_leaves_out_are_not_told() {
    let raw = Change::operation(
        "add_fields",
        [("collection", "bills".into()), ("fields", vec![field("country")].into())],
    );
    let other = || Change::delete("bills", 1);
    let fields = r#""added_fields":[{"collection":"bills","field":"country","filled":0}]"#;
    let links = r#""second_links":[{"collection":"bills","field":"payer","target":"customers","use":"has(bills.customer)"}]"#;
    for changes in [vec![add()], vec![raw], vec![other(), add(), other()]] {
        for missing in ["", r#""added_fields":null"#, r#""second_links":[]"#, links] {
            assert_eq!(told(&changes, missing), [(None, None); 2], "{missing}");
        }
        assert_eq!(told(&changes, r#""added_fields":[]"#), [(Some(0), Some(0)); 2]);
        assert_eq!(told(&changes, fields), [(Some(1), Some(0)); 2]);
        assert_eq!(told(&changes, &format!("{fields},{links}")), [(Some(1), Some(1)); 2]);
    }
    // Without add_fields, there is nothing to tell.
    let create = Change::operation("create_collection", [("collection", "add_fields".into())]);
    for changes in [vec![other()], vec![create], vec![]] {
        assert_eq!(told(&changes, ""), [(Some(0), Some(0)); 2]);
    }
}

#[test]
fn a_repeated_answer_does_not_tell_the_new_fields() {
    let server =
        Server::start(|request| Reply::json(request, SAVED).with("Lobster-Replayed", "yes"));
    for change in [add(), Change::delete("bills", 1)] {
        let result = server.client().write(&[change], &WriteOptions::new()).unwrap();
        assert!(result.replayed);
        assert_eq!((result.added_fields, result.second_links), (None, None));
    }
}

#[test]
fn wrong_new_fields_are_a_wrong_answer() {
    for wrong in [
        r#""added_fields":{}"#,
        r#""added_fields":[1]"#,
        r#""added_fields":[{"collection":"private","field":"country"}]"#,
        r#""added_fields":[{"collection":"private","field":"","filled":0}]"#,
        r#""added_fields":[{"collection":"private","field":"country","filled":-1}]"#,
        r#""added_fields":[{"collection":"private","field":"country","filled":"1"}]"#,
        r#""second_links":[{"collection":"private","field":"a","target":"b"}]"#,
        r#""second_links":[{"collection":"private","field":"a","target":"b","use":1}]"#,
    ] {
        let error = write(with(SAVED, wrong)).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{wrong}");
        assert_hides(&error);
        let error = dry_run(with(DRY, wrong)).unwrap_err();
        assert_hides(&error);
    }
}

#[test]
fn members_of_a_newer_server_are_kept() {
    let more = r#""warning":{"text":"private", "n":1.10},"later":null"#;
    let saved = write(with(SAVED, more)).unwrap();
    let plan = dry_run(with(DRY, more)).unwrap();
    for other in [&saved.other, &plan.other] {
        let shown: Vec<_> = other.iter().map(|(name, json)| (&**name, json.as_str())).collect();
        assert_eq!(shown, [("later", "null"), ("warning", r#"{"text":"private", "n":1.10}"#)]);
    }
    assert_eq!(format!("{saved:?}"), r#"WriteResult(0 new records, other: ["later", "warning"])"#);
    let shown = r#"DryRunResult(0 records, 0 more, other: ["later", "warning"])"#;
    assert_eq!(format!("{plan:?}"), shown);
    // Without them, nothing is different.
    assert_eq!(format!("{:?}", write(SAVED).unwrap()), "WriteResult(0 new records)");

    // An error has nothing of them.
    let wrong = with(SAVED, more).replace(r#""change":7"#, r#""change":"7""#);
    let error = write(wrong).unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome);
    assert_hides(&error);
    assert!(!format!("{error} {error:?}").contains("warning"));

    let many = |count: usize| {
        let members: Vec<String> = (0..count).map(|n| format!("\"n{n}\":1")).collect();
        write(with(SAVED, &members.join(",")))
    };
    assert_eq!(many(10_000).unwrap().other.len(), 10_000);
    let error = many(10_001).unwrap_err();
    let seen = (error.kind(), error.code());
    assert_eq!(seen, (Kind::UnknownOutcome, Some("answer_too_large")));
}

#[test]
fn a_field_of_an_unknown_type_keeps_its_value() {
    let more = concat!(
        r#""types":{"bills":{"place":"planet"}},"#,
        r#""defaults":[{"collection":"bills","id":"3","record":{"place":{"x":1.10, "y":[]}}}]"#
    );
    let answer = with(&SAVED.replace(r#""inserted_ids":[]"#, r#""inserted_ids":["3"]"#), more);
    let insert = Change::insert("bills", Record::new());
    let db = Server::with_json(answer);
    let result = db.client().write(&[insert], &WriteOptions::new()).unwrap();
    let Some(Value::Json(json)) = result.defaults[0].record.get("place") else {
        panic!("it is not JSON")
    };
    assert_eq!(json.as_str(), r#"{"x":1.10, "y":[]}"#);
}

#[test]
fn a_person_decides_about_roles() {
    let body = r#"{"error":{"code":"roles_can_use","message":"private text","hint":"private: send \"roles_can_use\": true"}}"#;
    let server = Server::start(move |request| Reply::new(request, 409, "application/json", body));
    let error = server.client().write(&[add()], &WriteOptions::new()).unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::RolesCanUse, Some("roles_can_use")));
    assert_eq!((error.op(), error.status()), (Some("write"), Some(409)));
    // The hint of the server tells how to permit it, and a program must not follow that itself.
    assert_eq!((error.server_message(), error.server_hint()), (None, None));
    let shown = error.to_string();
    assert!(shown.contains("nothing was saved") && shown.contains("person"), "{shown}");
    assert!(!shown.contains("true"), "{shown}");
    assert_hides(&error);
    let requests = server.requests();
    assert_eq!(requests.len(), 1, "the client does not send it again");
    assert!(!requests[0].text().contains("roles_can_use"));

    // Only this status has the meaning.
    let server = Server::start(|request| Reply::error(request, 400, "roles_can_use"));
    let error = server.client().write(&[add()], &WriteOptions::new()).unwrap_err();
    assert_eq!(error.kind(), Kind::Request);
}

#[test]
fn an_unknown_code_does_not_tell_that_nothing_was_saved() {
    let server = Server::start(|request| Reply::error(request, 409, "a_code_of_later"));
    let error = server.client().write(&[add()], &WriteOptions::new()).unwrap_err();
    assert_eq!((error.kind(), error.status()), (Kind::UnknownOutcome, Some(409)));
    assert_eq!(error.code(), Some("a_code_of_later"));
    let shown = error.to_string();
    assert!(shown.contains("could not show its result"), "{shown}");
    assert!(shown.contains("Look at the data") && !shown.contains("nothing was"), "{shown}");
    assert_eq!(server.requests().len(), 1);
}

fn info(answer: &str) -> Result<ServerInfo, Error> {
    Server::with_json(answer).client().info()
}

#[test]
fn a_server_tells_what_it_can_do() {
    let answer = r#"{"name":"lobsterdb","version":"0.2.0","api":"1","schema_changes":["add_fields","later"],"idempotency":{"seconds":3600},"limits":{"new":1}}"#;
    let server = Server::with_json(answer);
    let db = server.client();
    for _ in 0..2 {
        let info = db.info().unwrap();
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.schema_changes, ["add_fields", "later"]);
        assert_eq!(info.key_life, Some(Duration::from_secs(3600)));
        assert!(info.request_id.is_some());
        assert_eq!(format!("{info:?}"), "ServerInfo(2 schema changes)");
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "each call asks the server");
    assert_eq!((requests[0].method.as_str(), requests[0].path.as_str()), ("GET", "/v1/info"));
    assert!(requests[0].header("Authorization").is_some());

    // An older server.
    let old = info(r#"{"version":"0.1.0","idempotency":null}"#).unwrap();
    assert_eq!((old.schema_changes.is_empty(), old.key_life), (true, None));
    for wrong in [
        "{}",
        r#"{"version":1}"#,
        r#"{"version":"private","schema_changes":"add_fields"}"#,
        r#"{"version":"private","schema_changes":[1]}"#,
        r#"{"version":"private","idempotency":1}"#,
        r#"{"version":"private","idempotency":{"seconds":-1}}"#,
    ] {
        let error = info(wrong).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{wrong}");
        assert_hides(&error);
    }

    let server = Server::start(move |request| Reply::json(request, answer).without(CHECK));
    assert_eq!(server.client().info().unwrap_err().code(), Some("request_check_failed"));
}
