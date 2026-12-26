//! Exports and loads with a real server. As `server.rs`, these tests need `LOBSTER_BIN`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::real::{RealServer, losing};
use lobsterdb::{Change, Client, Json, Kind, LoadOptions, Options, Query, Record, Value};

const COUNT: usize = 30_000;

fn field(name: &str, kind: &str) -> Record {
    Record::from([("name", name.into()), ("type", kind.into())])
}

fn people() -> LoadOptions {
    let fields = vec![field("name", "string"), field("boss", "link people"), field("data", "json")];
    LoadOptions::new().create(Change::operation(
        "create_collection",
        [("collection", "people".into()), ("fields", fields.into())],
    ))
}

fn person(name: &str) -> Change {
    Change::insert("people", Record::from([("name", name.into())]))
}

fn count(db: &Client) -> usize {
    db.query(&Query::new("people | select id")).unwrap().rows.len()
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn many_records_go_in_and_come_out_again() {
    let server = RealServer::start("new");
    let db = server.client("write");
    // About a half of the load that this server takes, which depends on its memory.
    let text = "a".repeat(db.info().unwrap().load_bytes.unwrap() / COUNT / 2);
    let changes: Vec<Change> = (0..COUNT)
        .map(|index| {
            let mut record = Record::from([("name", format!("{index} {text}").into())]);
            if index > 0 {
                record.insert("boss", Value::label(format!("p{}", index - 1)));
            }
            Change::insert("people", record).label(format!("p{index}"))
        })
        .collect();
    assert_eq!(db.dry_run_load(&changes, &people()).unwrap().inserted, COUNT);
    let saved = db.load(&changes, &people()).unwrap();
    let refs = saved.refs.unwrap();
    assert_eq!((saved.inserted, refs.len()), (COUNT, COUNT));

    let export = db.export(&Query::new("people | sort id | select id, name, boss")).unwrap();
    let mut size = 0;
    for (index, row) in export.enumerate() {
        let row = row.unwrap();
        assert_eq!(row[0].as_int(), Some(refs[&format!("p{index}")]));
        let name = row[1].as_str().unwrap();
        assert!(name.starts_with(&format!("{index} ")));
        assert_eq!(row[2].as_int(), (index > 0).then(|| refs[&format!("p{}", index - 1)]));
        size = index + 1;
    }
    assert_eq!(size, COUNT);

    // An export that stops early gives its place at the server back.
    for _ in 0..5 {
        let mut export = db.export(&Query::new("people")).unwrap();
        export.next().unwrap().unwrap();
    }
    assert_eq!(db.export(&Query::new("people | take 3")).unwrap().map(Result::unwrap).count(), 3);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_line_break_in_json_is_no_new_line() {
    let server = RealServer::start("new");
    let db = server.client("write");
    let json = Json::parse("{\n\"a\":\r\n[1.50,\n\"x\\ny\"]\n}").unwrap();
    let record = Record::from([("name", "a\nb".into()), ("data", json.into())]);
    let saved = db.load(&[Change::insert("people", record)], &people()).unwrap();
    assert_eq!(saved.inserted, 1);
    let rows: Vec<_> = db.export(&Query::new("people | select name, data")).unwrap().collect();
    let [Ok(row)] = rows.as_slice() else { panic!("there is not one row") };
    assert_eq!(row[0].as_str(), Some("a\nb"));
    let Value::Json(json) = &row[1] else { panic!("the value is not JSON") };
    assert!(json.as_str().contains("1.50") && json.as_str().contains("x\\ny"));
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_load_that_is_too_large_saves_nothing() {
    let server = RealServer::start("new");
    let db = server.client("write");
    db.load(&[person("a")], &people()).unwrap();
    let most = db.info().unwrap().load_bytes.unwrap();
    let text = "a".repeat(1 << 20);
    let changes = vec![person(&text); (most >> 20) + 1];
    match db.load(&changes, &LoadOptions::new()) {
        // The client itself refuses more than any server takes.
        Err(error) if error.status().is_none() => {
            assert_eq!(error.kind(), Kind::Request, "{error}")
        }
        Err(error) => assert_eq!(error.code(), Some("request_too_large"), "{error}"),
        Ok(_) => panic!("the load is too large"),
    }
    assert_eq!(count(&db), 1);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_lost_answer_saves_a_load_one_time() {
    let server = RealServer::start("new");
    let token = server.token("write");
    let direct = Client::new(&server.url(), &token).unwrap();
    direct.load(&[], &people()).unwrap();
    for (has_keys, records) in [(true, 1), (false, 2)] {
        let proxy = losing(&server, "POST", "/v1/load");
        let options = Options::new().write_keys(has_keys);
        let db = Client::with_options(&proxy.url(), &token, options).unwrap();
        let result = db.load(&[person("a").label("a")], &LoadOptions::new());
        if has_keys {
            let saved = result.unwrap();
            assert!(saved.replayed && saved.refs.is_none());
        } else {
            assert_eq!(result.unwrap_err().kind(), Kind::UnknownOutcome);
        }
        assert_eq!(count(&direct), records);
    }
}
