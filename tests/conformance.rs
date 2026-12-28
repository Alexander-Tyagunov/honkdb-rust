//! Runs the shared cases of the HTTP API, which are in `conformance/`, with the calls of this client.
//!
//! `conformance/README.md` has the form of a case. The files are a copy, and `conformance/SOURCE` tells from
//! where. Do not change them here.
//!
//! The client shows an answer with its own types, so a test sees less than the bytes of the answer:
//! - It does not see the headers, apart from the name and the hash of a file. The client checks the others itself.
//! - It does not see `state`, the `types` of a write and `detail`, because the client does not give them.
//! - Of `/v1/info`, it sees only `schema_changes`, `memory` and how long the server keeps the key of a write.
//! - An amount is equal to another text of the same number, such as `24.5` and `24.50`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::real::{Person, RealServer};
use common::{Reply, Request, SAVED, Server, TOKEN};
use honkdb::{
    AddedField, Change, Client, Decimal, Error, ExpectedFile, FileHash, FilePlace, HistoryRequest,
    Kind, LoadOptions, NewFile, NewNote, Note, Param, Pattern, PatternResult, Query, QueryResult,
    Recall, RecallStep, Record, Renamed, Roles, SavedNote, Schema, SchemaField, SchemaHistory,
    SecondLink, State, Until, Value, Vector, WriteOptions,
};
use serde_json::value::RawValue;
use serde_json::{Value as Json, json};

/// The version of the cases that this file knows.
const VERSION: &str = "1.26";

/// The header with the key of a write.
const KEY: &str = "Idempotency-Key";

const NO_CALL: &str = "the client has no call for this route or this method";
const OWN_HEADERS: &str = "a caller cannot set or change this header";
const OWN_CHECK: &str =
    "the client makes its own check value. tests/safety.rs and tests/server.rs test it";
const OWN_TOKEN: &str = "the client sends its token only in the usual header";
const NOT_SHOWN: &str = "the client does not give this part of the answer to a caller";
const ALWAYS_TOKEN: &str = "the client always sends a token to this route";
const OWN_JSON: &str = "the client writes the JSON itself, so it cannot send this body";
const OWN_LIMIT: &str = "the client refuses this input before it sends it";
const OWN_TYPE: &str = "the client always sends the type of a decimal or a float in its right form";
/// [`the_client_refuses_these_cases_itself`] sends these, and those with the other reasons that say so.
const OWN_EXPECTED: &str = "the client refuses an `expected` without a field before it sends it";
const OWN_ID: &str = "the client refuses this id before it sends it";
const OWN_FILL: &str = "the client refuses a `fill` that is null before it sends it";
const OWN_HASH: &str = "the client refuses this hash before it sends it";
/// `the_two_parts_of_a_comparison_go_together` in tests/files.rs tests it.
const OWN_COMPARISON: &str =
    "the client always writes both parts of a comparison itself, and only for an upload";
const OWN_BLANK: &str = "the client refuses an empty part of a note or a recall before it sends it";
const OWN_ROWS: &str = "the client refuses `max_rows` for an export before it sends it";
const OWN_VERSION: &str = "the client refuses to delete a note without its version";
const NO_NULL: &str = "a caller leaves a part out, and cannot send null in its place";
const NUMBER_ID: &str = "an id is an integer here, so it cannot have a zero in front";
const NO_KEY: &str = "the client makes its own Idempotency-Key";
const OTHER_CASE: &str = "it looks at the result of a case that the client cannot send";

/// Each case that does not run, with its file and the reason. Each other case runs.
const SKIPPED: &[(&str, &str, &[&str])] = &[
    ("add_fields", NO_KEY, &["add fields: the same request again"]),
    ("add_fields", OWN_FILL, &["add fields: null as the fill"]),
    ("connection", NOT_SHOWN, &["the address of the server"]),
    (
        "connection",
        NO_CALL,
        &[
            "the question of a browser before a request",
            "no such route",
            "the route comes before the host",
            "the host comes before the method",
            "the method comes before the origin",
        ],
    ),
    (
        "connection",
        OWN_HEADERS,
        &[
            "another port of the address",
            "the address of IPv6",
            "localhost with the port",
            "capital letters",
            "a name of the owner",
            "localhost without the port",
            "localhost with another port",
            "localhost with a dot",
            "a part of localhost",
            "a foreign name",
            "a name that starts like the one of the owner",
            "an address with a dot",
            "a wrong port",
            "no host",
            "two hosts",
            "a foreign name in the request line",
            "a web page",
            "a page without an address",
            "health with a foreign name",
            "ready with a foreign name",
            "the origin comes before the token",
        ],
    ),
    ("connection", OWN_JSON, &["the role comes before the body"]),
    (
        "expected",
        OWN_EXPECTED,
        &[
            "old values: no field",
            "old values: no field before a delete",
            "old values: null",
            "old values: null before a delete",
            "old values: null for a missing record",
            "old values: null for a hidden record",
            "old values: null for a visible record",
            "old values: no field in a load",
            "old values: null in a load",
            "old values: no field in a load before a delete",
            "old values: null in a load before a delete",
            "old values: null for a missing record in a load",
            "old values: null for a hidden record in a load",
            "old values: null for a visible record in a load",
        ],
    ),
    ("export", OWN_ROWS, &["export: a member of another call"]),
    ("export", OWN_JSON, &["export: an unknown member"]),
    ("export", ALWAYS_TOKEN, &["export: no token"]),
    (
        "files",
        OWN_COMPARISON,
        &[
            "the header without the part of the address",
            "the header beside a null",
            "the part of the address without the header",
            "the header twice",
            "a hash in the address",
            "a comparison in a download",
        ],
    ),
    ("files", OWN_HASH, &["an empty header", "a hash with capital letters"]),
    (
        "load",
        OWN_JSON,
        &[
            "load: a wrong line in the middle",
            "load: a member two times",
            "load: an unknown member at the start",
            "load: no first line",
            "load: an empty line",
            "load: a line that is too long",
        ],
    ),
    ("labels", NO_KEY, &["no labels in a repeated answer"]),
    ("labels", NOT_SHOWN, &["the server has labels"]),
    (
        "memory",
        OWN_BLANK,
        &[
            "memory: an empty space",
            "memory: a blank space",
            "memory: an empty also",
            "memory: a blank source",
            "memory: an empty space in a recall",
        ],
    ),
    ("memory", OWN_VERSION, &["memory: delete needs the version"]),
    ("memory", NO_NULL, &["memory: null is a missing member"]),
    ("memory", OWN_JSON, &["memory: an unknown member of a recall"]),
    ("pattern", OWN_JSON, &["an unknown member"]),
    ("pattern", ALWAYS_TOKEN, &["no token"]),
    // tests/write_keys.rs and tests/rename_server.rs test these with a key of the client.
    (
        "rename",
        NO_KEY,
        &[
            "rename: the same request again",
            "rename: the write from before, again",
            "rename: another write with its key",
            "rename: the write from before still has its answer",
            "rename: the write from before without the right",
        ],
    ),
    ("repeat", NO_KEY, &["a load with the key", "a load", "the same load again"]),
    (
        "repeat",
        NO_KEY,
        &[
            "a write",
            "the same write again",
            "another write with the key",
            "a dry run does not look for the key",
            "the key of another token",
            "a role gets its answer again",
            "two records of a role",
            "0 is in its place",
            "an error does not use a key",
            "the key after an error",
            "the id is gone from the answer",
            "a key that is too short",
            "a key with another character",
            "two keys",
            "a key for a query",
            "a key without a token",
            "a new key without the right",
            "the old key without the right",
        ],
    ),
    ("repeat", OTHER_CASE, &["it is there one time", "the first one goes away", "a purge"]),
    ("request_check", NO_CALL, &["no such route"]),
    ("request_check", NOT_SHOWN, &["the server supports the check"]),
    (
        "request_check",
        OWN_CHECK,
        &[
            "an export",
            "a read",
            "another value",
            "a foreign host",
            "no token",
            "too short",
            "too long",
            "capital letters",
            "another character",
            "an empty value",
            "two times",
            "the token comes before a wrong value",
            "health",
            "a query",
            "a file",
            "a write",
            "the value is not a key for a safe write",
            "a wrong query",
            "the value gives no right",
            "a body that is too large",
            "a wrong value of a write",
        ],
    ),
    ("request_check", OTHER_CASE, &["the refused write saved nothing"]),
    ("requests", NOT_SHOWN, &["the limits for a client"]),
    (
        "requests",
        OWN_HEADERS,
        &["a length that is too large", "an error with values", "a file without a name"],
    ),
    (
        "requests",
        OWN_JSON,
        &["not JSON", "an unknown member", "a repeated name", "a repeated name deep inside"],
    ),
    (
        "requests",
        OWN_LIMIT,
        &[
            "too deep",
            "a list that is too long",
            "a body that is too large",
            "a file name with a path",
            "a file name with a line break",
        ],
    ),
    (
        "requests",
        "the client writes the address of a file itself, so it cannot send this one",
        &["a file name in the address", "a repeated part of the address"],
    ),
    (
        "requests",
        OWN_ID,
        &[
            "change the id 0",
            "change the id 0 as a number",
            "delete the id 0",
            "purge the id 0",
            "the file of the id 0",
            "store a file in the id 0",
            "look for a link to the id 0",
            "a new record with the id 0",
        ],
    ),
    ("schema", ALWAYS_TOKEN, &["the schema without a token"]),
    ("schema", NO_CALL, &["the schema with another method"]),
    ("tokens", ALWAYS_TOKEN, &["no token"]),
    (
        "tokens",
        OWN_TOKEN,
        &["a token in the address", "a token in a cookie", "another scheme", "two tokens"],
    ),
    (
        "tokens",
        NO_CALL,
        &[
            "write cannot read the metrics",
            "an app cannot sign",
            "write cannot see the users",
            "an admin cannot add a user without a signature",
            "new keys need a signature",
            "a wrong one-time password",
        ],
    ),
    ("tokens", OWN_HEADERS, &["a wrong signature"]),
    (
        "values",
        OWN_TYPE,
        &["a decimal as a number", "a fraction without a type", "an unknown type"],
    ),
    (
        "values",
        OWN_ID,
        &["an id with a zero", "a new id with a zero in front", "an id with a zero in front"],
    ),
    (
        "values",
        NUMBER_ID,
        &[
            "a history of an id with a zero in front",
            "a file of an id with a zero in front",
            "store a file in an id with a zero in front",
        ],
    ),
];

/// Cases that run without their `Idempotency-Key`, because the client makes its own one. Each is the first write with its
/// key, so the answer is the same without it, and later cases need what it saves.
const WITHOUT_KEY: &[(&str, &str)] = &[
    ("labels", "labels with a key"),
    ("add_fields", "add fields: a fill"),
    ("rename", "rename: a field, and a record with the new name"),
    ("rename", "rename: a write before the next renames"),
];

/// Cases that run, but whose answer must be the same as that of a case in [`SKIPPED`]. The rest is checked.
const NOT_COMPARED: &[(&str, &str)] = &[("tokens", "a wrong token")];

const MEMBERS: [&str; 11] = [
    "name", "method", "path", "token", "signed", "json", "parts", "headers", "raw", "times",
    "answer",
];
const ANSWER_MEMBERS: [&str; 8] =
    ["status", "code", "json", "has", "lacks", "headers", "text", "same_as"];

fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance")
}

fn read(name: &str) -> String {
    fs::read_to_string(folder().join(name)).unwrap()
}

fn read_json(name: &str) -> Json {
    serde_json::from_str(&read(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn list(json: &Json) -> &[Json] {
    json.as_array().map_or(&[], Vec::as_slice)
}

fn name(case: &Json) -> &str {
    case["name"].as_str().unwrap()
}

/// The cases of a file that run, in their order. It fails when [`SKIPPED`] does not fit the file.
fn cases_to_run(file: &str, content: &Json) -> Vec<Json> {
    let mut skipped = HashSet::new();
    for (_, _, names) in SKIPPED.iter().filter(|(other, _, _)| *other == file) {
        for name in *names {
            assert!(skipped.insert(*name), "{file}: '{name}' is skipped twice");
        }
    }
    for member in content.as_object().unwrap().keys() {
        assert!(["cases", "options", "other"].contains(&&**member), "{file}: unknown {member}");
    }
    let mut names = HashSet::new();
    let mut to_run = Vec::new();
    for case in list(&content["cases"]) {
        for (object, known) in [(case, &MEMBERS[..]), (&case["answer"], &ANSWER_MEMBERS[..])] {
            for member in object.as_object().unwrap().keys() {
                assert!(known.contains(&&**member), "{file}: {}: unknown {member}", name(case));
            }
        }
        assert!(names.insert(name(case)), "{file}: two cases have the name '{}'", name(case));
        if !skipped.remove(name(case)) {
            assert_ne!(case["raw"], true, "{file}: '{}' must be in SKIPPED", name(case));
            to_run.push(case.clone());
        }
    }
    assert!(!names.is_empty(), "{file} has no cases");
    assert!(skipped.is_empty(), "{file} does not have the cases {skipped:?}");
    to_run
}

/// Makes the value whose JSON is the same again.
fn value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Null,
        Json::Bool(value) => (*value).into(),
        Json::Number(number) => {
            number.as_i64().map_or_else(|| number.as_f64().unwrap().into(), Value::from)
        }
        Json::String(text) => text.as_str().into(),
        Json::Array(list) => Value::List(list.iter().map(value).collect()),
        Json::Object(_) => record(json).into(),
    }
}

fn record(json: &Json) -> Record {
    json.as_object().unwrap().iter().map(|(name, json)| (name.as_str(), value(json))).collect()
}

fn change(json: &Json) -> Change {
    let mut members = record(json);
    let Some(Value::String(op)) = members.remove("op") else { panic!("a change without op") };
    Change::operation(op, members)
}

fn param(json: &Json) -> Param {
    if let Json::Array(list) = json {
        return Param::list(list.iter().map(param));
    }
    if !json.is_object() {
        return value(json).into();
    }
    if json["type"] == "float" {
        return json["value"].as_f64().unwrap().into();
    }
    let text = json["value"].as_str().unwrap();
    match json["type"].as_str().unwrap() {
        "int" => return text.parse::<i64>().unwrap().into(),
        "decimal" => return Value::Decimal(text.parse().unwrap()).into(),
        "date" => return Value::Date(text.parse().unwrap()).into(),
        "timestamp" => return Value::Timestamp(text.parse().unwrap()).into(),
        "appointment" => return Value::Appointment(text.parse().unwrap()).into(),
        _ => {}
    }
    match json["type"].as_str().unwrap().split_once(' ') {
        Some(("money", currency)) => Param::money(currency, text.parse().unwrap()),
        Some(("link", collection)) => Param::link(collection, text.parse().unwrap()),
        _ => panic!("no parameter of the client has the type {}", json["type"]),
    }
}

/// The body of a case that gives its bytes. A part is a text, or a text that is there several times.
fn joined_parts(case: &Json) -> String {
    let part = |part: &Json| match part {
        Json::String(text) => text.clone(),
        _ => {
            let times = part["times"].as_u64().unwrap().try_into().unwrap();
            part["repeat"].as_str().unwrap().repeat(times)
        }
    };
    list(&case["parts"]).iter().map(part).collect()
}

type Members = BTreeMap<String, Box<RawValue>>;

/// Makes a change from its JSON. Each value keeps its text.
fn exact_change(json: &str) -> Change {
    let mut members: Members = serde_json::from_str(json).unwrap();
    let op: String = serde_json::from_str(members.remove("op").unwrap().get()).unwrap();
    Change::operation(op, exact_record(&members))
}

fn exact_record(members: &Members) -> Record {
    let exact = |raw: &RawValue| Value::from(honkdb::Json::parse(raw.get()).unwrap());
    members.iter().map(|(name, raw)| (name.as_str(), exact(raw))).collect()
}

/// Reads the start and the changes of a load, and if it is a dry run.
fn exact_load(body: &str) -> (Vec<Change>, LoadOptions, bool) {
    let mut lines = body.lines();
    let mut head: Members = serde_json::from_str(lines.next().unwrap()).unwrap();
    let is_dry_run = head.remove("dry_run").is_some_and(|raw| raw.get() == "true");
    let mut options = LoadOptions::new();
    if let Some(reason) = head.remove("reason") {
        options = options.reason(serde_json::from_str::<String>(reason.get()).unwrap());
    }
    if let Some(create) = head.remove("create") {
        let members: Members = serde_json::from_str(create.get()).unwrap();
        options = options.create(Change::operation("create_collection", exact_record(&members)));
    }
    assert!(head.is_empty());
    (lines.map(exact_change).collect(), options, is_dry_run)
}

/// Reads the changes from the bytes of a case, and if it is a dry run. Each value keeps its text, such as a number
/// with 309 digits.
fn exact_changes(body: &str) -> (Vec<Change>, bool) {
    let mut body: Members = serde_json::from_str(body).unwrap();
    let changes = body.remove("changes").unwrap();
    let changes: Vec<Box<RawValue>> = serde_json::from_str(changes.get()).unwrap();
    let is_dry_run = body.remove("dry_run").is_some_and(|raw| raw.get() == "true");
    assert!(body.is_empty());
    (changes.iter().map(|change| exact_change(change.get())).collect(), is_dry_run)
}

/// Decodes `%C3%A4` and the like.
fn decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        bytes.extend_from_slice(before.as_bytes());
        bytes.push(u8::from_str_radix(&after[..2], 16).unwrap());
        rest = &after[2..];
    }
    bytes.extend_from_slice(rest.as_bytes());
    String::from_utf8(bytes).unwrap()
}

fn header<'a>(case: &'a Json, name: &str) -> Option<&'a str> {
    list(&case["headers"]).iter().find(|header| header[0] == name)?[1].as_str()
}

/// The parts of the address of a file.
fn members_of(path: &str) -> BTreeMap<&str, &str> {
    let (_, members) = path.split_once('?').unwrap_or((path, ""));
    members.split('&').filter(|part| !part.is_empty()).map(|p| p.split_once('=').unwrap()).collect()
}

/// Sends a case with the call of the client for it, and gives the answer in the form of the API. A case that
/// the client cannot send fails here, so nobody can forget it in [`SKIPPED`].
fn send(db: &Client, case: &Json) -> Result<Json, Error> {
    let path = case["path"].as_str().unwrap();
    let route = path.split('?').next().unwrap();
    let method = case["method"].as_str().unwrap_or("POST");
    let body = &case["json"];
    let only = |known: &[&str]| {
        for member in body.as_object().unwrap().keys() {
            assert!(known.contains(&&**member), "{}: no call has {member}", name(case));
        }
    };
    let mut members = members_of(path);
    let expected = members.remove("expected");
    let place = || {
        assert_eq!(members.len(), 3, "{path}");
        FilePlace::new(members["collection"], members["id"].parse().unwrap(), members["field"])
    };
    match (method, route) {
        ("GET", "/v1/info") => {
            let info = db.info()?;
            let seconds = info.key_life.map(|life| life.as_secs());
            let idempotency = seconds.map(|seconds| json!({ "seconds": seconds }));
            let mut shown =
                json!({ "schema_changes": info.schema_changes, "idempotency": idempotency });
            if info.memory {
                shown["memory"] = true.into();
            }
            Ok(shown)
        }
        ("POST", "/v1/query") => {
            only(&["max_rows", "params", "query", "zone"]);
            let mut query = Query::new(body["query"].as_str().unwrap());
            for (name, json) in body["params"].as_object().into_iter().flatten() {
                query = query.param(name, param(json));
            }
            if let Some(rows) = body["max_rows"].as_u64() {
                query = query.max_rows(rows.try_into().unwrap());
            }
            if let Some(zone) = body["zone"].as_str() {
                query = query.zone(zone);
            }
            db.query(&query).map(|result| shown_result(&result))
        }
        ("GET", "/v1/schema") => db.schema().map(|schema| shown_schema(&schema)),
        ("POST", "/v1/export") => {
            only(&["max_rows", "params", "query"]);
            let mut query = Query::new(body["query"].as_str().unwrap());
            for (name, json) in body["params"].as_object().into_iter().flatten() {
                query = query.param(name, param(json));
            }
            if let Some(rows) = body["max_rows"].as_u64() {
                query = query.max_rows(rows.try_into().unwrap());
            }
            let mut export = db.export(&query)?;
            let mut text =
                format!("{}\n", json!({ "columns": export.columns(), "types": export.types() }));
            let mut count = 0;
            for row in export.by_ref() {
                let row: Vec<String> = row?.iter().map(exported).collect();
                text.push_str(&format!("[{}]\n", row.join(",")));
                count += 1;
            }
            assert!(export.is_complete());
            text.push_str(&format!("{{\"end\":true,\"rows\":{count}}}\n"));
            Ok(json!({ "text": text }))
        }
        ("POST", "/v1/load") => {
            let (changes, options, is_dry_run) = exact_load(&joined_parts(case));
            if is_dry_run {
                let result = db.dry_run_load(&changes, &options)?;
                assert!(result.other.is_empty() && result.roles_changed.is_none());
                return Ok(json!({
                    "committed": false,
                    "dry_run": true,
                    "inserted": result.inserted,
                    "updated": result.updated,
                    "deleted": result.deleted,
                }));
            }
            let result = db.load(&changes, &options)?;
            assert!(result.other.is_empty() && !result.replayed);
            let mut shown = shown_change(result.change);
            shown["inserted"] = result.inserted.into();
            shown["updated"] = result.updated.into();
            shown["deleted"] = result.deleted.into();
            let refs = result.refs.unwrap();
            if !refs.is_empty() {
                let ids = refs.iter().map(|(label, id)| (label.clone(), id.to_string().into()));
                shown["refs"] = Json::Object(ids.collect());
            }
            Ok(shown)
        }
        ("POST", "/v1/write") if case.get("parts").is_some() => {
            let (changes, is_dry_run) = exact_changes(&joined_parts(case));
            if is_dry_run {
                let result = db.dry_run(&changes, &WriteOptions::new())?;
                return Ok(json!({ "committed": false, "dry_run": true, "more": result.more }));
            }
            let result = db.write(&changes, &WriteOptions::new())?;
            Ok(shown_change(result.change))
        }
        ("POST", "/v1/write") => {
            only(&["changes", "dry_run", "reason"]);
            let changes: Vec<Change> = list(&body["changes"]).iter().map(change).collect();
            let mut options = WriteOptions::new();
            if let Some(reason) = body.get("reason") {
                options = options.reason(reason.as_str().unwrap());
            }
            if body["dry_run"] == true {
                let result = db.dry_run(&changes, &options)?;
                let records = result.records.iter().map(|record| {
                    let mut shown = json!({
                        "collection": record.collection,
                        "before": shown_state(&record.before),
                        "after": shown_state(&record.after),
                    });
                    if let Some(id) = record.id {
                        shown["id"] = id.to_string().into();
                    }
                    shown
                });
                let mut shown = json!({
                    "committed": false,
                    "dry_run": true,
                    "records": records.collect::<Vec<_>>(),
                    "more": result.more,
                });
                show_schema(
                    &mut shown,
                    result.added_fields.as_deref().unwrap(),
                    result.second_links.as_deref().unwrap(),
                );
                show_renamed(&mut shown, result.renamed.as_deref().unwrap());
                for (member, text) in [
                    ("outside", &result.outside),
                    ("older_versions", &result.older_versions),
                    ("reuse_risk", &result.reuse_risk),
                ] {
                    if let Some(text) = text {
                        shown[member] = text.as_str().into();
                    }
                }
                if let Some(roles) = &result.roles_changed {
                    shown["roles_changed"] = json!(roles);
                }
                assert!(!result.schema_kept);
                show_notes(&mut shown, result.notes.as_deref().unwrap());
                assert!(result.other.is_empty(), "{}: {result:?}", name(case));
                return Ok(shown);
            }
            let result = db.write(&changes, &options)?;
            // The server writes "0" for a new record without an id.
            let shown_id = |id: &Option<i64>| id.unwrap_or(0).to_string();
            let ids: Vec<String> = result.inserted_ids.iter().map(shown_id).collect();
            let mut shown = shown_change(result.change);
            shown["inserted_ids"] = ids.into();
            if !result.defaults.is_empty() {
                let defaults = result.defaults.iter().map(|defaults| {
                    json!({
                        "collection": defaults.collection,
                        "id": defaults.id.to_string(),
                        "record": shown_record(&defaults.record),
                    })
                });
                shown["defaults"] = defaults.collect();
            }
            // Only a repeated answer does not tell them, and no case that runs has one.
            show_schema(&mut shown, &result.added_fields.unwrap(), &result.second_links.unwrap());
            show_renamed(&mut shown, &result.renamed.unwrap());
            assert_eq!((result.replayed, result.schema_kept), (false, Some(false)));
            if let Some(note) = result.note {
                shown["note"] = note.into();
            }
            show_notes(&mut shown, &result.notes.unwrap());
            assert!(
                result.other.is_empty(),
                "{}: new members {:?}",
                name(case),
                result.other.keys()
            );
            Ok(shown)
        }
        ("POST", "/v1/recall") => {
            let result = db.recall(&recall(case))?;
            let mut shown = json!({
                "notes": result.notes.iter().map(shown_note).collect::<Json>(),
                "more": result.more,
                "from_others": result.from_others,
            });
            // The server leaves out an empty list.
            if !result.steps.is_empty() {
                shown["steps"] = result.steps.iter().map(shown_step).collect();
            }
            Ok(shown)
        }
        ("POST", "/v1/pattern") => {
            only(&["column", "pattern", "values"]);
            let mut pattern = Pattern::new(body["pattern"].as_str().unwrap());
            if body.get("values").is_some() {
                let texts = list(&body["values"]).iter().map(|text| text.as_str().unwrap());
                pattern = pattern.values(texts);
            }
            if let Some(column) = body.get("column") {
                let name = |member: &str| column[member].as_str().unwrap().to_owned();
                pattern = pattern.field(name("collection"), name("field"));
            }
            db.try_pattern(&pattern).map(|result| shown_pattern(&result))
        }
        ("POST", "/v1/history") => {
            only(&["collection", "id", "limit"]);
            let part = HistoryRequest {
                collection: body["collection"].as_str().map(str::to_owned),
                id: body["id"].as_str().map(|id| id.parse().unwrap()),
                limit: body["limit"].as_u64().map(|limit| limit.try_into().unwrap()),
                ..HistoryRequest::default()
            };
            let history = db.history(&part)?;
            let changes = history.changes.iter().map(|entry| {
                let mut shown = json!({
                    "change": entry.change,
                    "before": shown_state(&entry.before),
                    "after": shown_state(&entry.after),
                });
                if let Some(by) = &entry.by {
                    shown["by"] = by.as_str().into();
                }
                if entry.is_schema {
                    shown["schema"] = true.into();
                }
                if let Some(renamed) = &entry.renamed {
                    shown["renamed"] = json!(renamed);
                }
                shown
            });
            Ok(json!({ "changes": changes.collect::<Json>(), "more": history.more }))
        }
        ("GET", "/v1/file") => {
            assert_eq!(expected, None, "{}: no call has this", name(case));
            let file = db.download_file(&place())?;
            Ok(json!({
                "name": file.name,
                "text": String::from_utf8(file.content).unwrap(),
                "sha256": file.sha256.as_ref().map(FileHash::as_str),
            }))
        }
        ("PUT", "/v1/file") => {
            let file_name = decode(header(case, "Honk-File-Name").unwrap());
            let mut file = NewFile::new(file_name, joined_parts(case));
            file.media_type = header(case, "Content-Type").map(str::to_owned);
            let expected = match expected {
                None => return db.upload_file(&place(), &file).map(shown_change),
                Some("null") => ExpectedFile::NoFile,
                Some(part) => {
                    assert_eq!(part, "sha256", "{}: no call has this", name(case));
                    ExpectedFile::Hash(header(case, "Honk-File-Expected").unwrap().parse()?)
                }
            };
            db.upload_file_expecting(&place(), &file, &expected).map(shown_change)
        }
        ("POST", "/v1/backup") => db.backup().map(|backup| json!({ "records": backup.records })),
        _ => panic!("{}: the client has no call for {method} {route}", name(case)),
    }
}

/// The JSON of a value in an export. A case has the exact text of a `json` value.
fn exported(value: &Value) -> String {
    match value {
        Value::Json(json) => json.as_str().to_owned(),
        Value::Decimal(value) => json!(value.as_str()).to_string(),
        value => shown_value(value).to_string(),
    }
}

/// Compares two exports. An amount can have another text of the same number.
fn same_export(wanted: &str, got: &str) -> bool {
    let same_value = |(wanted, got): (&Json, &Json)| {
        let number = |json: &Json| json.as_str()?.parse::<Decimal>().ok();
        wanted.is_string()
            && (wanted == got || number(wanted).is_some_and(|n| Some(n) == number(got)))
    };
    let same_line = |(wanted, got): (&str, &str)| {
        let read = |line: &str| serde_json::from_str::<Vec<Json>>(line).unwrap_or_default();
        let (values, others) = (read(wanted), read(got));
        let is_row = !values.is_empty() && values.len() == others.len();
        wanted == got || (is_row && values.iter().zip(&others).all(same_value))
    };
    wanted.lines().count() == got.lines().count() && wanted.lines().zip(got.lines()).all(same_line)
}

fn shown_schema(schema: &Schema) -> Json {
    let caller = &schema.caller;
    let mut shown = json!({
        "version": schema.version,
        "zone": schema.zone,
        "caller": { "name": caller.name, "role": caller.role, "database_role": caller.database_role },
    });
    if caller.can_remember {
        shown["caller"]["can_remember"] = true.into();
    }
    match schema.history {
        None => {}
        Some(SchemaHistory::Off) => shown["history"] = Json::Null,
        Some(SchemaHistory::Days(days)) => shown["history"] = json!({ "days": days }),
        Some(SchemaHistory::Forever) => shown["history"] = json!({ "days": null }),
        Some(_) => panic!("the client has a new form of the history"),
    }
    let collections = schema.collections.iter().map(|one| {
        let computed = one.computed.iter().map(
            |field| json!({ "name": field.name, "type": field.kind, "expression": field.expression }),
        );
        let checks = one.checks.iter().map(|check| {
            let mut shown = json!({ "condition": check.condition });
            if let Some(message) = &check.message {
                shown["message"] = message.as_str().into();
            }
            shown
        });
        let mut shown = json!({
            "name": one.name,
            "access": one.access,
            "is_filtered": one.is_filtered,
            "count": one.count,
            "fields": one.fields.iter().map(shown_field).collect::<Json>(),
            "computed": computed.collect::<Json>(),
            "checks": checks.collect::<Json>(),
            "unique_together": one.unique_together,
        });
        if one.memory {
            shown["memory"] = true.into();
        }
        shown
    });
    shown["collections"] = collections.collect();
    shown
}

fn shown_field(field: &SchemaField) -> Json {
    let mut shown = json!({
        "name": field.name,
        "type": field.kind,
        "indexed": field.indexed,
        "required": field.required,
        "unique": field.unique,
    });
    if !field.choices.is_empty() {
        shown["choices"] = json!(field.choices);
    }
    if let Some(default) = &field.default {
        shown["default"] = serde_json::from_str(default.as_str()).unwrap();
    }
    for (member, text) in [("default_expression", &field.default_expression), ("auto", &field.auto)]
    {
        if let Some(text) = text {
            shown[member] = text.as_str().into();
        }
    }
    shown
}

/// Adds what a write or a dry run tells about new fields. The server leaves out an empty list.
fn show_schema(shown: &mut Json, added: &[AddedField], links: &[SecondLink]) {
    let shown_roles = |roles: &Roles| match roles {
        Roles::Names(names) => json!(names),
        Roles::Yes => true.into(),
        Roles::No => false.into(),
        _ => panic!("the client has a new form of the roles"),
    };
    if !added.is_empty() {
        let added = added.iter().map(|field| {
            let mut shown = json!({
                "collection": field.collection,
                "field": field.field,
                "filled": field.filled,
            });
            for (member, roles) in [
                ("visible_to_roles", &field.visible_to_roles),
                ("writable_by_roles", &field.writable_by_roles),
            ] {
                if let Some(roles) = roles {
                    shown[member] = shown_roles(roles);
                }
            }
            shown
        });
        shown["added_fields"] = added.collect();
    }
    if !links.is_empty() {
        let links = links.iter().map(|link| {
            json!({
                "collection": link.collection,
                "field": link.field,
                "target": link.target,
                "use": link.use_instead,
            })
        });
        shown["second_links"] = links.collect();
    }
}

/// Adds what a write or a dry run tells about renames. The server leaves out an empty list.
fn show_renamed(shown: &mut Json, renamed: &[Renamed]) {
    if renamed.is_empty() {
        return;
    }
    let renamed = renamed.iter().map(|one| {
        let mut shown = json!({
            "collection": one.collection,
            "field": one.field,
            "to": one.to,
            "rules_changed": one.rules_changed,
            "links_changed": one.links_changed,
        });
        for (member, names) in
            [("rules", &one.rules), ("roles_not_changed", &one.roles_not_changed)]
        {
            if let Some(names) = names {
                shown[member] = json!(names);
            }
        }
        shown
    });
    shown["renamed"] = renamed.collect();
}

/// Makes the call for the body of a case. It fails for a member or a type that the client cannot send. Such a case
/// belongs into [`SKIPPED`].
fn recall(case: &Json) -> Recall {
    let mut recall = Recall::new();
    for (member, value) in case["json"].as_object().unwrap() {
        let text = || value.as_str().unwrap();
        let is_true = || value.as_bool().unwrap();
        let number = || u32::try_from(value.as_u64().unwrap()).unwrap();
        let id = |id: &Json| id.as_i64().or_else(|| id.as_str()?.parse().ok()).unwrap();
        recall = match &**member {
            "text" => recall.text(text()),
            "topic" => recall.topic(text()),
            "about" => recall.about(text()),
            "space" => recall.space(text()),
            "pinned" => recall.pinned(is_true()),
            "from_others" => recall.from_others(is_true()),
            "limit" => recall.limit(number()),
            "record" => recall.record(id(value)),
            "ids" => recall.ids(list(value).iter().map(id)),
            "steps" => recall.steps(is_true()),
            "max_bytes" => recall.max_bytes(number()),
            "vector" => {
                let values = list(&value["values"]).iter().map(|value| value.as_f64().unwrap());
                recall.vector(Vector::new(value["model"].as_str().unwrap(), values))
            }
            _ => panic!("{}: no call has {member}", name(case)),
        };
    }
    recall
}

/// Adds what a write or a dry run tells about its notes. The server leaves out an empty list.
fn show_notes(shown: &mut Json, notes: &[SavedNote]) {
    if notes.is_empty() {
        return;
    }
    let notes = notes.iter().map(|note| {
        let id = note.id.map(|id| id.to_string());
        json!({ "id": id, "version": note.version, "changed": note.changed })
    });
    shown["notes"] = notes.collect();
}

fn shown_step(step: &RecallStep) -> Json {
    let mut shown = json!({ "by": step.by });
    if let Some(note) = step.note {
        shown["note"] = note.to_string().into();
    }
    if let Some(record) = &step.record {
        shown["record"] = record.as_str().into();
    }
    if let Some(from) = step.from {
        shown["from"] = from.into();
    }
    if let Some(score) = step.score {
        shown["score"] = score.into();
    }
    shown
}

fn shown_note(note: &Note) -> Json {
    let mut shown = json!({
        "id": note.id.to_string(),
        "topic": note.topic,
        "text": note.text,
        "by": note.by,
        "role": note.role,
        "version": note.version,
        "created": note.created.to_string(),
        "updated": note.updated.to_string(),
    });
    for (member, text) in [
        ("also", &note.also),
        ("about", &note.about),
        ("space", &note.space),
        ("source", &note.source),
    ] {
        if let Some(text) = text {
            shown[member] = text.as_str().into();
        }
    }
    if note.pinned {
        shown["pinned"] = true.into();
    }
    if let Some(until) = note.until {
        shown["until"] = match until {
            Until::Date(date) => date.to_string().into(),
            Until::Timestamp(timestamp) => timestamp.to_string().into(),
            _ => panic!("the client has a new form of the end of a note"),
        };
    }
    if !note.links.is_empty() {
        shown["links"] = note.links.iter().map(i64::to_string).collect::<Vec<_>>().into();
    }
    if let Some(record) = note.record {
        shown["record"] = record.to_string().into();
    }
    if !note.cites.is_empty() {
        shown["cites"] = note.cites.clone().into();
    }
    shown
}

fn shown_change(change: Option<i64>) -> Json {
    let mut shown = json!({ "committed": true });
    if let Some(change) = change {
        shown["change"] = change.into();
    }
    shown
}

fn shown_value(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(value) => (*value).into(),
        Value::Int(value) => value.to_string().into(),
        Value::Float(value) => (*value).into(),
        // `fits` compares the number, and not its text.
        Value::Decimal(value) => json!({ "$decimal": value.as_str() }),
        Value::String(value) => value.as_str().into(),
        Value::Date(value) => value.to_string().into(),
        Value::Timestamp(value) => value.to_string().into(),
        Value::Appointment(value) => value.to_string().into(),
        Value::Json(value) => serde_json::from_str(value.as_str()).unwrap(),
        Value::File(file) => json!({
            "name": file.name,
            "type": file.media_type,
            "size": file.size,
            "sha256": file.sha256.as_ref().map(FileHash::as_str),
        }),
        _ => panic!("a case has a type that this file does not show yet: {value:?}"),
    }
}

fn shown_pattern(result: &PatternResult) -> Json {
    let fit = |fits: bool, stops_at: Option<usize>| {
        let mut shown = json!({ "fits": fits });
        if let Some(at) = stops_at {
            shown["stops_at"] = at.into();
        }
        shown
    };
    let parts = result.parts.iter().map(
        |part| json!({ "start": part.start, "end": part.end, "level": part.level, "text": part.text }),
    );
    let mut shown = json!({
        "parts": parts.collect::<Json>(),
        "values": result.values.iter().map(|one| fit(one.fits, one.stops_at)).collect::<Json>(),
    });
    if let Some(column) = &result.column {
        let examples = column.examples.iter().map(|one| {
            let mut shown = fit(one.fits, one.stops_at);
            shown["id"] = one.id.to_string().into();
            shown["value"] = one.value.as_str().into();
            shown["cut"] = one.cut.into();
            shown
        });
        shown["column"] = json!({
            "fits": column.fits,
            "breaks": column.breaks,
            "empty": column.empty,
            "examples": examples.collect::<Json>(),
            "condition": column.condition,
        });
    }
    shown
}

fn shown_record(record: &Record) -> Json {
    Json::Object(record.iter().map(|(name, value)| (name.clone(), shown_value(value))).collect())
}

fn shown_state(state: &State) -> Json {
    assert!(!state.is_purged);
    state.record.as_ref().map_or(Json::Null, shown_record)
}

fn shown_result(result: &QueryResult) -> Json {
    let rows = result.rows.iter().map(|row| row.iter().map(shown_value).collect::<Json>());
    let stats = &result.stats;
    let mut shown = json!({ "rows": stats.rows, "truncated": stats.truncated });
    if let Some(plan) = &stats.plan {
        shown["plan"] = plan.as_str().into();
    }
    if let Some(scanned) = stats.scanned {
        shown["scanned"] = scanned.into();
    }
    if let Some(elapsed) = stats.elapsed {
        shown["elapsed_us"] = u64::try_from(elapsed.as_micros()).unwrap().into();
    }
    json!({
        "columns": result.columns,
        "types": result.types,
        "rows": rows.collect::<Json>(),
        "stats": shown,
    })
}

/// What a program sees of an answer.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    status: u16,
    body: Json,
}

fn see(case: &Json, result: Result<Json, Error>) -> Seen {
    let error = match result {
        Ok(body) => return Seen { status: 200, body },
        Err(error) => error,
    };
    let own = [
        ("record_changed", Kind::RecordChanged),
        ("roles_can_use", Kind::RolesCanUse),
        ("note_exists", Kind::NoteExists),
    ];
    let is_own = own.iter().any(|(_, kind)| *kind == error.kind());
    let is_clear = is_own || [Kind::Auth, Kind::Request, Kind::Busy].contains(&error.kind());
    assert!(is_clear, "{}: {error}", name(case));
    for (code, kind) in own {
        assert_eq!(error.kind() == kind, error.code() == Some(code), "{}", name(case));
    }
    let status = error.status().unwrap_or_else(|| panic!("{}: {error}", name(case)));
    let mut shown = json!({ "code": error.code(), "message": error.server_message() });
    if let Some(hint) = error.server_hint() {
        shown["hint"] = hint.into();
    }
    if let Some(span) = error.span() {
        shown["start"] = span.start.into();
        shown["end"] = span.end.into();
    }
    if let Some(position) = error.position() {
        shown["position"] = position.into();
    }
    Seen { status, body: json!({ "error": shown }) }
}

/// Compares with the marks `$count`, `$text` and `$any`. With `is_part`, objects can have more members.
fn fits(wanted: &Json, got: &Json, is_part: bool) -> bool {
    match (wanted, got) {
        (Json::String(mark), _) if mark == "$any" => true,
        (Json::String(mark), _) if mark == "$count" => got.is_u64(),
        (Json::String(mark), _) if mark == "$text" => {
            got.as_str().is_some_and(|text| !text.is_empty())
        }
        (Json::String(text), Json::Object(got)) => {
            let number = |text: &str| text.parse::<Decimal>().ok();
            let got = got.get("$decimal").and_then(Json::as_str).and_then(number);
            got.is_some() && got == number(text)
        }
        (Json::Object(wanted), Json::Object(got)) => {
            let one = |(name, wanted): (&String, &Json)| {
                got.get(name).is_some_and(|got| fits(wanted, got, is_part))
            };
            (is_part || wanted.len() == got.len()) && wanted.iter().all(one)
        }
        (Json::Array(wanted), Json::Array(got)) => {
            wanted.len() == got.len() && wanted.iter().zip(got).all(|(a, b)| fits(a, b, is_part))
        }
        _ => wanted == got,
    }
}

/// What is wrong with the answer.
fn problems(case: &Json, got: &Seen) -> Vec<String> {
    let mut wanted = case["answer"].clone();
    for part in ["json", "has"] {
        // The client does not give these members to its caller.
        let hidden = if case["path"] == "/v1/query" { "state" } else { "types" };
        if let Some(part) = wanted.get_mut(part).and_then(Json::as_object_mut) {
            part.remove(hidden);
        }
    }
    let mut found = Vec::new();
    let mut check = |is_right: bool, what: &str| {
        if !is_right {
            found.push(what.to_owned());
        }
    };
    check(wanted["status"] == got.status, "status");
    let code = &got.body["error"]["code"];
    check(wanted.get("code").is_none_or(|wanted| wanted == code), "code");
    check(wanted.get("json").is_none_or(|wanted| fits(wanted, &got.body, false)), "json");
    check(wanted.get("has").is_none_or(|wanted| fits(wanted, &got.body, true)), "has");
    let is_same = |wanted: &Json| match (case["path"].as_str(), wanted.as_str()) {
        (Some("/v1/export"), Some(wanted)) => {
            got.body["text"].as_str().is_some_and(|got| same_export(wanted, got))
        }
        _ => *wanted == got.body["text"],
    };
    check(wanted.get("text").is_none_or(is_same), "text");
    for path in list(&wanted["lacks"]) {
        let path = format!("/{}", path.as_str().unwrap().replace('.', "/"));
        check(got.body.pointer(&path).is_none(), &format!("it has {path}"));
    }
    for (header, wanted) in wanted["headers"].as_object().into_iter().flatten() {
        match &**header {
            "content-disposition" => {
                let (_, name) = wanted.as_str().unwrap().split_once("UTF-8''").unwrap();
                check(got.body["name"] == decode(name), "the name of the file");
            }
            "honk-file-sha256" => check(got.body["sha256"] == *wanted, "the hash of the file"),
            // The client refuses a file with another type.
            "content-type" => {
                let kinds = ["application/octet-stream", "application/x-ndjson"];
                check(kinds.contains(&wanted.as_str().unwrap()), "header content-type");
            }
            // This one is only for browsers.
            "content-security-policy" => {}
            // Without a key, no answer is a repeated one. `send` checks it.
            "honk-replayed" => check(wanted.is_null(), "header honk-replayed"),
            // The client waits for this time itself, when the call has enough of it.
            "retry-after" => check(got.status == 429, "header retry-after"),
            _ => panic!("{}: this file does not know the header {header}", name(case)),
        }
    }
    found
}

/// The answer with a mark in place of the id that the client sent. An error can repeat it.
fn without_id(case: &Json, seen: &Seen) -> Seen {
    let in_body = case["json"].pointer("/changes/0/id").and_then(Json::as_str);
    let mut id = in_body.or_else(|| members_of(case["path"].as_str().unwrap()).get("id").copied());
    let body = joined_parts(case);
    if case["path"] == "/v1/load" {
        let (_, last) = body.rsplit_once(r#""id": ""#).unzip();
        id = last.and_then(|last| last.split('"').next());
    }
    let mut seen = seen.clone();
    if let (Some(id), Some(message)) = (id, seen.body.pointer_mut("/error/message")) {
        // The client drops the message of `record_changed`, `roles_can_use` and `note_exists`.
        let Some(mut text) = message.as_str().map(str::to_owned) else { return seen };
        for word in ["record", "orders"] {
            text = text.replace(&format!("{word} {id}"), &format!("{word} $id"));
        }
        *message = text.into();
    }
    seen
}

/// A server with the data of `setup.json`, and one client for each token. The people can sign.
struct Shop {
    clients: HashMap<String, Client>,
    people: HashMap<String, Person>,
    server: RealServer,
}

impl Shop {
    fn start(options: &[Json], more: &[Json]) -> Self {
        let setup = read_json("setup.json");
        for member in setup.as_object().unwrap().keys() {
            let known = ["changes", "knowledge", "options", "people", "tokens"];
            assert!(known.contains(&&**member), "setup.json: unknown {member}");
        }
        let changes = [list(&setup["changes"]), more].concat().into();
        let server = RealServer::start_after("new", Some(&changes), |serve, _| {
            for option in list(&setup["options"]).iter().chain(options) {
                serve.arg(option.as_str().unwrap());
            }
        });
        let (mut clients, mut people) = (HashMap::new(), HashMap::new());
        for (name, role) in setup["tokens"].as_object().unwrap() {
            let role = role.as_str().unwrap();
            let knowledge = setup["knowledge"][name].as_str().unwrap_or("none");
            let token = if list(&setup["people"]).iter().any(|person| person == name) {
                let person = server.person(name, role, knowledge);
                let token = person.token.clone();
                people.insert(name.clone(), person);
                token
            } else {
                server.add_user(name, role, knowledge, &[])
            };
            clients.insert(name.clone(), Client::new(&server.url(), &token).unwrap());
        }
        Shop { clients, people, server }
    }

    fn send(&self, case: &Json) -> Seen {
        if case["signed"] == true {
            // The client cannot sign, but later cases need the change.
            let person = &self.people[case["token"].as_str().unwrap()];
            let (status, body) = person.send(case["path"].as_str().unwrap(), &case["json"]);
            return Seen { status, body };
        }
        let mut db = match case["token"].as_str() {
            Some(name) => self.clients[name].clone(),
            None => Client::new(&self.server.url(), given_token(case)).unwrap(),
        };
        let times = case["times"].as_u64().unwrap_or(1);
        if times > 1 {
            // The least time in Retry-After is 1 s. So the client gives the answer and does not wait.
            db = db.with_timeout(Duration::from_secs(1)).unwrap();
        }
        for _ in 1..times {
            let _ = send(&db, case);
        }
        see(case, send(&db, case))
    }
}

/// The token in the headers of a case that has no name of a token.
fn given_token(case: &Json) -> &str {
    header(case, "Authorization").unwrap().strip_prefix("Bearer ").unwrap()
}

fn check_file(file: &str) {
    let content = read_json(&format!("{file}.json"));
    let cases = cases_to_run(file, &content);
    if cases.is_empty() {
        return;
    }
    let options = list(&content["options"]);
    let shop = Shop::start(options, &[]);
    // Hidden data must change nothing.
    let other = content.get("other").map(|more| Shop::start(options, list(more)));
    let mut earlier: HashMap<&str, Seen> = HashMap::new();
    let mut failures = Vec::new();
    for case in &cases {
        let got = shop.send(case);
        let mut wrong = problems(case, &got);
        let without_id = without_id(case, &got);
        if let Some(same) = case["answer"]["same_as"].as_str() {
            match earlier.get(same) {
                Some(same) if *same == without_id => {}
                Some(other) => wrong.push(format!("not the same as '{same}': {other:?}")),
                None => assert!(NOT_COMPARED.contains(&(file, name(case))), "no case '{same}'"),
            }
        }
        if let Some(other) = &other {
            let without_version = |mut seen: Seen| {
                // For a role, it is another text on each server.
                if case["path"] == "/v1/schema" {
                    seen.body["version"].take();
                }
                seen
            };
            let second = other.send(case);
            if without_version(second.clone()) != without_version(got.clone()) {
                wrong.push(format!("hidden data changes the answer: {second:?}"));
            }
        }
        if !wrong.is_empty() {
            failures.push(format!("{}: {}\n    {got:?}", name(case), wrong.join("; ")));
        }
        earlier.insert(name(case), without_id);
    }
    assert!(failures.is_empty(), "{file}.json\n{}", failures.join("\n"));
}

macro_rules! files {
    ($($name:ident)*) => {
        const FILES: &[&str] = &[$(stringify!($name)),*];

        $(#[test]
        #[ignore = "needs HONK_BIN"]
        fn $name() {
            check_file(stringify!($name));
        })*
    };
}

files!(
    add_fields connection expected export files hidden hidden_schema labels language load memory pattern rate rename
    repeat request_check requests schema tokens values
);

/// The names of the files in the folder, in the order of the alphabet.
fn names() -> BTreeSet<String> {
    let entries = fs::read_dir(folder()).unwrap();
    entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()
}

fn sha256(name: &str) -> String {
    FileHash::of(&fs::read(folder().join(name)).unwrap()).as_str().to_owned()
}

#[test]
fn the_copy_is_complete_and_unchanged() {
    let source = read("SOURCE");
    let (commit, sums) = source.split_once('\n').unwrap();
    let commit = commit.strip_prefix("commit ").unwrap();
    assert!(commit.len() == 64 && commit.bytes().all(|c| c.is_ascii_hexdigit()), "{commit}");
    let mut found = BTreeSet::from(["SOURCE".to_owned()]);
    for line in sums.lines() {
        let (sum, name) = line.split_once("  ").unwrap();
        assert_eq!(sha256(name), sum, "{name} is not the file from SOURCE");
        assert!(found.insert(name.to_owned()), "{name} is in SOURCE twice");
    }
    assert_eq!(found, names(), "SOURCE must have each file");

    // HonkDB gives the sums of its own folder too. The contract comes from another folder.
    let mut found = BTreeSet::from(["SOURCE", "SHA256SUMS", "openapi.yaml"].map(str::to_owned));
    for line in read("SHA256SUMS").lines() {
        let (sum, name) = line.split_once("  ").unwrap();
        assert_eq!(sha256(name), sum, "{name} is not the file from SHA256SUMS");
        assert!(found.insert(name.to_owned()), "{name} is in SHA256SUMS twice");
    }
    assert_eq!(found, names(), "SHA256SUMS must have each file of its folder");
}

#[test]
fn each_file_and_each_case_is_known() {
    assert_eq!(read("VERSION").trim_end(), VERSION, "look at each new case, then change VERSION");
    let (api, _) = VERSION.split_once('.').unwrap();
    assert!(read("openapi.yaml").contains(&format!("\n  version: \"{api}\"\n")));
    let names = names();
    let files: Vec<&str> = names
        .iter()
        .filter_map(|name| name.strip_suffix(".json"))
        .filter(|name| *name != "setup")
        .collect();
    assert_eq!(files, FILES);
    for (file, _, _) in SKIPPED {
        assert!(FILES.contains(file), "there is no file {file}");
    }
    for file in FILES {
        let cases = cases_to_run(file, &read_json(&format!("{file}.json")));
        for case in cases {
            let same = case["answer"]["same_as"].as_str();
            let is_skipped = same.is_some_and(|same| {
                SKIPPED.iter().any(|(other, _, names)| other == file && names.contains(&same))
            });
            let is_listed = NOT_COMPARED.contains(&(*file, name(&case)));
            assert_eq!(is_skipped, is_listed, "{file}: '{}' and NOT_COMPARED", name(&case));
        }
    }
}

#[test]
fn the_client_refuses_these_cases_itself() {
    let server = Server::start(|request| Reply::json(request, SAVED));
    let is_refused = |reason: &str| {
        [OWN_EXPECTED, OWN_ID, OWN_FILL, OWN_HASH, OWN_BLANK, OWN_ROWS, OWN_VERSION]
            .contains(&reason)
    };
    for (file, _, names) in SKIPPED.iter().filter(|(_, reason, _)| is_refused(reason)) {
        let content = read_json(&format!("{file}.json"));
        for case in list(&content["cases"]).iter().filter(|case| names.contains(&name(case))) {
            let error = send(&server.client(), case).unwrap_err();
            let seen = (error.kind(), error.status());
            assert_eq!(seen, (Kind::Request, None), "{file}: {}", name(case));
        }
    }
    assert!(server.requests().is_empty());
}

/// The client writes its requests itself. This shows that it sends what a case has, without a real server.
#[test]
fn the_client_sends_each_case_as_it_is() {
    let server = Server::start(|request| Reply::error(request, 400, "a_test"));
    let mut count = 0;
    for file in FILES {
        let cases = cases_to_run(file, &read_json(&format!("{file}.json")));
        for case in cases.into_iter().filter(|case| case["signed"] != true) {
            let token = if case["token"].is_string() { TOKEN } else { given_token(&case) };
            let db = Client::new(&server.url(), token).unwrap();
            let error = send(&db, &case).unwrap_err();
            assert_eq!(error.code(), Some("a_test"), "{file}: {}: {error}", name(&case));
            let requests = server.requests();
            count += 1;
            assert_eq!(requests.len(), count, "{file}: {}", name(&case));
            check_request(&case, token, &requests[count - 1]);
            let is_without_key = WITHOUT_KEY.contains(&(*file, name(&case)));
            assert_eq!(is_without_key, header(&case, KEY).is_some(), "{file}: {}", name(&case));
        }
    }
    assert!(count > 0);
}

fn check_request(case: &Json, token: &str, request: &Request) {
    let name = name(case);
    let path = case["path"].as_str().unwrap();
    assert_eq!(request.method, case["method"].as_str().unwrap_or("POST"), "{name}");
    assert_eq!(request.path.split('?').next(), path.split('?').next(), "{name}");
    assert_eq!(members_of(&request.path), members_of(path), "{name}");
    let bearer = format!("Bearer {token}");
    assert_eq!(request.header("Authorization"), Some(bearer.as_str()), "{name}");
    if case.get("json").is_some() {
        let mut body: Json = serde_json::from_slice(&request.body).unwrap();
        if path == "/v1/history" && body["id"].is_i64() {
            // The contract permits both forms of an id, and the client sends a number here.
            body["id"] = body["id"].to_string().into();
        }
        let mut wanted = case["json"].clone();
        let params = wanted.get_mut("params").and_then(Json::as_object_mut);
        for param in params.into_iter().flat_map(|params| params.values_mut()) {
            // The contract permits both forms of a whole number too.
            if param["type"] == "int" {
                *param = param["value"].as_str().unwrap().parse::<i64>().unwrap().into();
            }
            // The client leaves out the zeros at the end of a fraction, which is the same amount.
            if param["type"].as_str().is_some_and(|kind| kind.starts_with("money ")) {
                let amount = param["value"].as_str().unwrap();
                let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
                let fraction = fraction.trim_end_matches('0');
                let dot = if fraction.is_empty() { "" } else { "." };
                param["value"] = format!("{whole}{dot}{fraction}").into();
            }
        }
        if path == "/v1/recall" {
            // The client writes 1 as 1.0 here, which is the same number.
            for json in [&mut body, &mut wanted] {
                let values = json.pointer_mut("/vector/values").and_then(Json::as_array_mut);
                for value in values.into_iter().flatten() {
                    *value = value.as_f64().unwrap().into();
                }
                // The contract permits an id as a number and as a text. The client writes a number.
                let mut ids: Vec<&mut Json> = Vec::new();
                for (member, value) in json.as_object_mut().unwrap() {
                    if member == "record" {
                        ids.push(value);
                    } else if member == "ids" {
                        ids.extend(value.as_array_mut().unwrap());
                    }
                }
                for id in ids {
                    if let Some(number) = id.as_str().and_then(|id| id.parse::<i64>().ok()) {
                        *id = number.into();
                    }
                }
            }
        }
        assert_eq!(body, wanted, "{name}");
    } else if path == "/v1/write" {
        // The client has its own order of the members and no spaces. But it must not shorten a number.
        let (got, wanted) = (request.text(), joined_parts(case));
        let digits = |text: &str| text.bytes().filter(u8::is_ascii_digit).count();
        assert_eq!(digits(got), digits(&wanted), "{name}");
        let json = |text: &str| serde_json::from_str::<Json>(text).unwrap();
        assert_eq!(json(got), json(&wanted), "{name}");
    } else if path == "/v1/load" {
        let lines = |text: &str| -> Vec<Json> {
            text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        };
        assert_eq!(lines(request.text()), lines(&joined_parts(case)), "{name}");
        assert_eq!(request.header("Content-Type"), Some("application/x-ndjson"), "{name}");
    } else {
        assert_eq!(request.text(), joined_parts(case), "{name}");
    }
    for header in list(&case["headers"]) {
        let (header, value) = (header[0].as_str().unwrap(), header[1].as_str());
        let value = value.filter(|_| header != KEY);
        assert_eq!(request.header(header), value, "{name}");
    }
    let expected = "Honk-File-Expected";
    assert_eq!(request.header(expected), header(case, expected), "{name}");
}

/// Each operation of the contract, with its `x-read`. The file has one form, so no YAML parser is necessary.
fn operations() -> BTreeMap<(String, String), bool> {
    let contract = read("openapi.yaml");
    let paths = contract.split_once("\npaths:\n").unwrap().1;
    let mut path = "";
    let mut method = "";
    let mut found = BTreeMap::new();
    let mut count = 0;
    for line in paths.lines().take_while(|line| line.is_empty() || line.starts_with(' ')) {
        let Some(name) = line.trim_start().strip_suffix(':') else {
            if let Some(is_read) = line.strip_prefix("      x-read: ") {
                let key = (method.to_uppercase(), path.to_owned());
                assert!(found.insert(key, is_read.parse().unwrap()).is_none(), "{path} {method}");
            }
            continue;
        };
        match line.len() - line.trim_start().len() {
            2 => path = name,
            4 if name != "parameters" => {
                method = name;
                count += 1;
            }
            _ => {}
        }
    }
    assert_eq!(found.len(), count, "each operation has x-read");
    found
}

#[test]
fn the_client_repeats_exactly_the_reads_of_the_contract() {
    // Operations without a call in this client. A new one in the contract must come here or into the client.
    let no_call = [
        ("GET", "/metrics"),
        ("GET", "/v1/rules"),
        ("GET", "/v1/users"),
        ("GET", "/v1/views"),
        ("POST", "/v1/join"),
        ("POST", "/v1/renew"),
        ("POST", "/v1/sign"),
        ("POST", "/v1/users"),
        ("POST", "/v1/views"),
    ];
    let place = FilePlace::new("things", 1, "scan");
    let changes = [Change::delete("things", 1)];
    let none = WriteOptions::new();
    type Call<'a> = &'a dyn Fn(&Client) -> Result<(), Error>;
    let note = NewNote::new("a", "b");
    let calls: [Call<'_>; 21] = [
        &|db| db.info().map(drop),
        &|db| db.describe().map(drop),
        &|db| db.schema().map(drop),
        &|db| db.query(&Query::new("things")).map(drop),
        &|db| db.export(&Query::new("things")).map(drop),
        &|db| db.load(&changes, &LoadOptions::new()).map(drop),
        &|db| db.dry_run_load(&changes, &LoadOptions::new()).map(drop),
        &|db| db.write(&changes, &none).map(drop),
        &|db| db.dry_run(&changes, &none).map(drop),
        &|db| db.remember(&note, &none).map(drop),
        &|db| db.forget(1, 1, &none).map(drop),
        &|db| db.recall(&Recall::new()).map(drop),
        &|db| db.content("pages", &Record::new()).map(drop),
        &|db| db.try_pattern(&Pattern::new("a")).map(drop),
        &|db| db.history(&HistoryRequest::default()).map(drop),
        &|db| db.upload_file(&place, &NewFile::new("a.txt", "a")).map(drop),
        &|db| {
            let file = NewFile::new("a.txt", "a");
            db.upload_file_expecting(&place, &file, &ExpectedFile::NoFile).map(drop)
        },
        &|db| db.download_file(&place).map(drop),
        &|db| db.backup().map(drop),
        &|db| db.health(),
        &|db| db.ready().map(drop),
    ];
    let without_check = |request: &Request| Reply::json(request, SAVED).without(common::CHECK);
    let failures: [fn(&Request) -> Reply; 2] = [Reply::nothing, without_check];
    let mut contract = operations();
    for (method, path) in no_call {
        let key = (method.to_owned(), path.to_owned());
        assert!(contract.remove(&key).is_some(), "the contract has no {method} {path}");
    }
    for failure in failures {
        let mut found = BTreeMap::new();
        for call in calls {
            let server = Server::start(failure);
            call(&server.client()).unwrap_err();
            let requests = server.requests();
            let path = requests[0].path.split('?').next().unwrap().to_owned();
            let is_repeated = requests.len() > 1;
            let earlier = found.insert((requests[0].method.clone(), path), is_repeated);
            // A write and a dry run have the same path, and the client must repeat neither.
            assert!(earlier.is_none_or(|earlier| earlier == is_repeated));
        }
        assert_eq!(found, contract);
    }
}

/// The codes of the contract with their status. Each line of the list has one status.
fn known_codes() -> Vec<(u16, String)> {
    let contract = read("openapi.yaml");
    let (_, codes) = contract.split_once("\n              x-known-codes:\n").unwrap();
    let lines = codes.lines().take_while(|line| line.starts_with(&" ".repeat(16)));
    let mut found = Vec::new();
    for line in lines {
        let (status, codes) = line.trim().split_once(": [").unwrap();
        let status = status.trim_matches('"').parse().unwrap();
        let codes = codes.strip_suffix(']').unwrap().split(", ");
        found.extend(codes.map(|code| (status, code.to_owned())));
    }
    found
}

/// A test in `src/transport.rs` compares the list of the client with these codes. This one looks at the errors.
#[test]
fn only_a_code_of_the_contract_tells_that_nothing_was_saved() {
    let write = |status: u16, code: String| {
        let server = Server::start(move |request| Reply::error(request, status, &code));
        let changes = [Change::delete("things", 1)];
        let error = server.client().write(&changes, &WriteOptions::new()).unwrap_err();
        assert_eq!(server.requests().len(), 1);
        error.kind()
    };
    let codes = known_codes();
    assert!(codes.len() > 30, "{codes:?}");
    for (status, code) in codes {
        let is_unknown = write(status, code.clone()) == Kind::UnknownOutcome;
        // The second one tells that an earlier try with the same key saved the write. This write has no key.
        let can_be_saved = status == 500 || code == "saved_answer_unavailable";
        assert_eq!(is_unknown, can_be_saved, "{status} {code}");
        let later = format!("{code}_later");
        assert_eq!(write(status, later), Kind::UnknownOutcome, "{status} {code}");
    }
}

/// The operations of a write that have a function here. A program can send each other one with [`Change::operation`].
const OPERATIONS: &[&str] = &[
    "add_fields",
    "delete",
    "forget",
    "insert",
    "remember",
    "rename_collection",
    "rename_field",
    "undo",
    "update",
];

/// The addresses that have a function here.
const ADDRESSES: &[&str] = &[
    "/healthz",
    "/readyz",
    "/v1/backup",
    "/v1/content",
    "/v1/describe",
    "/v1/export",
    "/v1/file",
    "/v1/history",
    "/v1/info",
    "/v1/load",
    "/v1/pattern",
    "/v1/query",
    "/v1/recall",
    "/v1/schema",
    "/v1/write",
];

/// The list of the parts says what each client must have. A new line there stops this test, until the client has it.
#[test]
fn the_client_has_each_part_that_the_list_wants() {
    let mut known: BTreeMap<String, String> = BTreeMap::new();
    for line in read("parts.ndjson").lines() {
        let part: Json = serde_json::from_str(line).unwrap();
        if ["operation", "address"].contains(&part["kind"].as_str().unwrap()) {
            let state = part["sdk"].as_str().unwrap().to_owned();
            assert_eq!(known.insert(name(&part).to_owned(), state), None, "{line}");
        }
    }
    let own: Vec<&str> = [OPERATIONS, ADDRESSES].concat();
    for (part, state) in &known {
        assert!(state != "yes" || own.contains(&part.as_str()), "the client has no {part}");
    }
    for part in own {
        assert!(!known[part].starts_with("no: "), "no client has {part}: {}", known[part]);
    }
}
