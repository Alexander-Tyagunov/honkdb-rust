//! `Client::schema`, with an imitation of the server. `conformance.rs` compares it with a real one.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::{Reply, Server};
use lobsterdb::{Error, Kind, Schema, SchemaHistory};
use serde_json::{Value as Json, json};

fn good() -> Json {
    json!({
        "version": "v1",
        "zone": "UTC",
        "history": { "days": 90 },
        "caller": { "name": "private", "role": "write", "database_role": null, "can_remember": true },
        "collections": [{
            "name": "private",
            "access": "write",
            "is_filtered": false,
            "count": 3,
            "fields": [
                { "name": "private", "type": "date", "indexed": true, "required": false, "unique": true,
                  "default": "today()" },
                { "name": "state", "type": "choice", "indexed": false, "required": true, "unique": false,
                  "choices": ["a", "b"], "default_expression": "private", "auto": "private" },
            ],
            "computed": [{ "name": "private", "type": "int", "expression": "private" }],
            "checks": [{ "condition": "private" }, { "condition": "a", "message": "private" }],
            "unique_together": [["private", "state"]],
        }],
    })
}

fn ask(answer: &Json) -> Result<Schema, Error> {
    Server::with_json(answer.to_string()).client().schema()
}

#[test]
fn each_part_is_there() {
    let schema = ask(&good()).unwrap();
    assert_eq!((schema.version.as_str(), schema.zone.as_str()), ("v1", "UTC"));
    assert_eq!(schema.history, Some(SchemaHistory::Days(90)));
    assert!(schema.caller.can_remember && schema.caller.database_role.is_none());
    let [collection] = schema.collections.as_slice() else { panic!("there is not one collection") };
    assert_eq!((collection.access.as_str(), collection.count), ("write", Some(3)));
    assert!(!collection.memory && !collection.is_filtered);
    let [date, state] = collection.fields.as_slice() else { panic!("there are not two fields") };
    assert_eq!(date.default.as_ref().unwrap().as_str(), r#""today()""#);
    assert!(date.indexed && date.unique && !date.required && date.choices.is_empty());
    assert_eq!((state.choices.len(), state.default.is_none()), (2, true));
    assert!(state.default_expression.is_some() && state.auto.is_some());
    assert_eq!(collection.computed[0].kind, "int");
    assert_eq!((collection.checks.len(), collection.checks[0].message.is_none()), (2, true));
    assert_eq!(collection.unique_together[0][1], "state");
    let shown = format!(
        "{schema:?} {:?} {collection:?} {date:?} {:?} {:?}",
        schema.caller, collection.computed, collection.checks
    );
    assert!(!shown.contains("private"), "{shown}");
}

#[test]
fn the_history_has_three_forms_and_can_be_missing() {
    let history = |value: Option<Json>| {
        let mut answer = good();
        match value {
            Some(value) => answer["history"] = value,
            None => drop(answer.as_object_mut().unwrap().remove("history")),
        }
        ask(&answer).map(|schema| schema.history)
    };
    assert_eq!(history(None).unwrap(), None);
    assert_eq!(history(Some(Json::Null)).unwrap(), Some(SchemaHistory::Off));
    assert_eq!(history(Some(json!({ "days": null }))).unwrap(), Some(SchemaHistory::Forever));
    assert_eq!(history(Some(json!({}))).unwrap_err().kind(), Kind::Protocol);
    assert_eq!(history(Some(json!({ "days": "9" }))).unwrap_err().kind(), Kind::Protocol);
}

/// Returns the answer without one member.
fn without(place: &str, member: &str) -> Json {
    let mut answer = good();
    let object = answer.pointer_mut(place).unwrap().as_object_mut().unwrap();
    assert!(object.remove(member).is_some(), "{place} has no {member}");
    answer
}

#[test]
fn a_missing_part_is_an_error_when_the_contract_needs_it() {
    let field = "/collections/0/fields/0";
    for (place, members) in [
        ("", &["version", "zone", "caller", "collections"][..]),
        ("/caller", &["name", "role"]),
        ("/collections/0", &["name", "access", "is_filtered", "count", "fields", "computed"]),
        (field, &["name", "type", "indexed", "required", "unique"]),
        ("/collections/0/computed/0", &["name", "type", "expression"]),
        ("/collections/0/checks/0", &["condition"]),
    ] {
        for member in members {
            let error = ask(&without(place, member)).expect_err(member);
            assert_eq!(error.kind(), Kind::Protocol, "{place} {member}");
            assert!(!format!("{error} {error:?}").contains("private"));
        }
    }
    for (place, member) in [
        ("/caller", "can_remember"),
        ("/collections/0", "checks"),
        ("/collections/0", "unique_together"),
        (field, "default"),
    ] {
        ask(&without(place, member)).unwrap();
    }
}

#[test]
fn a_hidden_number_is_not_zero() {
    let mut answer = good();
    answer["collections"][0]["count"] = Json::Null;
    assert_eq!(ask(&answer).unwrap_err().kind(), Kind::Protocol);
    answer["collections"][0]["is_filtered"] = true.into();
    assert_eq!(ask(&answer).unwrap().collections[0].count, None);
}

#[test]
fn unknown_parts_are_no_error_and_repeated_names_are_one() {
    let mut answer = good();
    answer["new"] = 1.into();
    answer["collections"][0]["new"] = 1.into();
    answer["collections"][0]["access"] = "append".into();
    assert_eq!(ask(&answer).unwrap().collections[0].access, "append");
    let text = good()
        .to_string()
        .replace(r#""is_filtered":false"#, r#""is_filtered":false,"is_filtered":true"#);
    let error = Server::with_json(text).client().schema().unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Protocol, Some("repeated_name")));
}

#[test]
fn a_schema_is_read_again_after_a_lost_answer() {
    let server = Server::start(|request| {
        if request.number == 1 {
            Reply::nothing(request)
        } else {
            Reply::json(request, good().to_string())
        }
    });
    server.client().schema().unwrap();
    let requests = server.requests();
    assert_eq!((requests.len(), requests[1].path.as_str()), (2, "/v1/schema"));
    assert_eq!(requests[1].method, "GET");
}

#[test]
fn the_limits_of_the_server_are_in_the_info() {
    let info =
        |more: &str| Server::with_json(format!(r#"{{"version":"0"{more}}}"#)).client().info();
    let read =
        info(r#","limits":{"request_bytes":4194304,"load_bytes":67108864,"rows":1}"#).unwrap();
    assert_eq!((read.request_bytes, read.load_bytes), (Some(4_194_304), Some(67_108_864)));
    let read = info("").unwrap();
    assert_eq!((read.request_bytes, read.load_bytes), (None, None));
    assert!(info(r#","limits":{"load_bytes":"private"}"#).is_err());
}
