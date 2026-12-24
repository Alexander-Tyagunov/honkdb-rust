//! `edit` and `Change::expected` with a real server and several clients at the same moment. As `server.rs`, these
//! tests need `LOBSTER_BIN`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Barrier, Mutex};
use std::thread;
use std::time::Duration;

use common::real::RealServer;
use common::{Random, Reply, Request, Server};
use lobsterdb::{
    Appointment, Change, Client, Date, Decimal, Error, Kind, Options, Query, Record, Timestamp,
    Value, WriteOptions,
};

const CLIENTS: usize = 4;

/// Makes a collection with one record.
fn collection(name: &str, fields: &[(&str, &str)], record: Record) -> [Change; 2] {
    let field = |(name, kind): &(&str, &str)| {
        Record::from([("name", (*name).into()), ("type", (*kind).into())])
    };
    let fields: Vec<Record> = fields.iter().map(field).collect();
    let args = [("collection", name.into()), ("fields", fields.into())];
    [Change::operation("create_collection", args), Change::insert(name, record)]
}

fn numbers(a: i64, b: i64) -> Record {
    Record::from([("a", a.into()), ("b", b.into())])
}

/// A server with the numbers `a` and `b` in record 1 of `counters`, and a token for it.
fn start() -> (RealServer, String) {
    let server = RealServer::start("new");
    let token = server.token("admin");
    let db = Client::new(&server.url(), &token).unwrap();
    let changes = collection("counters", &[("a", "int"), ("b", "int")], numbers(0, 0));
    db.write(&changes, &WriteOptions::new()).unwrap();
    (server, token)
}

fn now(db: &Client) -> (i64, i64) {
    let result = db.query(&Query::new("counters | where id = 1 | select a, b")).unwrap();
    (result.rows[0][0].as_int().unwrap(), result.rows[0][1].as_int().unwrap())
}

fn add_one(record: &Record) -> Record {
    Record::from([("a", (record.get("a").and_then(Value::as_int).unwrap() + 1).into())])
}

/// Sends both changes at the same moment, each with its own client.
fn race(clients: &[Client; 2], changes: [Change; 2]) -> [Result<(), Error>; 2] {
    let barrier = Barrier::new(2);
    let [first, second] = changes;
    let write = |db: &Client, change: Change| {
        barrier.wait();
        db.write(&[change], &WriteOptions::new()).map(drop)
    };
    thread::scope(|scope| {
        let first = scope.spawn(|| write(&clients[0], first));
        let second = write(&clients[1], second);
        [first.join().unwrap(), second]
    })
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn one_of_two_clients_wins_each_time() {
    let (server, token) = start();
    let clients = [(); 2].map(|()| Client::new(&server.url(), &token).unwrap());
    for round in 0..200 {
        let (a, _) = now(&clients[0]);
        // Each client writes its own number, so the result tells which one it was.
        let change = |new: i64| {
            Change::update("counters", 1, Record::from([("a", new.into())]))
                .expected(Record::from([("a", a.into())]))
        };
        let new = [a + 1, a + 2];
        let results = race(&clients, new.map(change));
        let winner = match &results {
            [Ok(()), Err(error)] if error.kind() == Kind::RecordChanged => new[0],
            [Err(error), Ok(())] if error.kind() == Kind::RecordChanged => new[1],
            _ => panic!("round {round}: {results:?}"),
        };
        assert_eq!(now(&clients[0]).0, winner, "round {round}");
    }
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn without_expected_values_the_last_client_wins() {
    let (server, token) = start();
    let clients = [(); 2].map(|()| Client::new(&server.url(), &token).unwrap());
    for round in 0..50 {
        let new = [round * 2 + 1, round * 2 + 2];
        let change = |new: i64| Change::update("counters", 1, Record::from([("a", new.into())]));
        let results = race(&clients, new.map(change));
        assert!(results.iter().all(Result::is_ok), "round {round}: {results:?}");
        assert!(new.contains(&now(&clients[0]).0), "round {round}");
    }
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn changes_of_different_fields_both_stay() {
    let (server, token) = start();
    let clients = [(); 2].map(|()| Client::new(&server.url(), &token).unwrap());
    for round in 1..=50_i64 {
        let change =
            |field: &str| Change::update("counters", 1, Record::from([(field, round.into())]));
        let results = race(&clients, ["a", "b"].map(change));
        assert!(results.iter().all(Result::is_ok), "round {round}: {results:?}");
        assert_eq!(now(&clients[0]), (round, round));
    }
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn no_addition_is_lost() {
    const ADDITIONS: i64 = 100;
    let (server, token) = start();
    let runs = AtomicI64::new(0);
    thread::scope(|scope| {
        for _ in 0..CLIENTS {
            scope.spawn(|| {
                let db = Client::new(&server.url(), &token).unwrap();
                let mut done = 0;
                while done < ADDITIONS {
                    let result = db.edit("counters", 1, &["a"], &WriteOptions::new(), |record| {
                        runs.fetch_add(1, Ordering::Relaxed);
                        add_one(record)
                    });
                    match result {
                        Ok(saved) => {
                            assert!(saved.is_some());
                            done += 1;
                        }
                        // All five runs met another client. Nothing was saved.
                        Err(error) => assert_eq!(error.kind(), Kind::RecordChanged, "{error}"),
                    }
                }
            });
        }
    });
    let all = CLIENTS as i64 * ADDITIONS;
    assert_eq!(now(&Client::new(&server.url(), &token).unwrap()), (all, 0));
    assert!(
        runs.load(Ordering::Relaxed) > all,
        "the clients never met, so this test shows nothing"
    );
}

/// Sends a request to the real server, and gives the bytes of its answer.
fn forward(request: &Request, address: &str) -> Vec<u8> {
    let mut head = format!("{} {} HTTP/1.1\r\n", request.method, request.path);
    for (name, value) in &request.headers {
        if !["host", "connection"].contains(&name.to_lowercase().as_str()) {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str(&format!("Host: {address}\r\nConnection: close\r\n\r\n"));
    let mut tcp = TcpStream::connect(address).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    tcp.write_all(&[head.as_bytes(), &request.body].concat()).unwrap();
    let mut answer = Vec::new();
    tcp.read_to_end(&mut answer).unwrap();
    answer
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn cut_connections_give_no_wrong_success() {
    const CALLS: usize = 100;
    let (server, token) = start();
    let address = server.url().strip_prefix("http://").unwrap().to_owned();
    let random = Mutex::new(Random(0x4c0b_57e2_d1a5_9e37));
    // It loses some requests before the server gets them, and some answers after the server saved the change.
    let proxy = Server::start(move |request| {
        let way = random.lock().unwrap().next(10);
        if way == 0 {
            return Reply::nothing(request);
        }
        let answer = forward(request, &address);
        match way {
            1 => Reply::nothing(request),
            2 => Reply::raw(request, &answer[..answer.len() / 2]),
            _ => Reply::raw(request, answer),
        }
    });
    let (saved, unknown) = (AtomicI64::new(0), AtomicI64::new(0));
    thread::scope(|scope| {
        for _ in 0..CLIENTS {
            scope.spawn(|| {
                let options = Options::new().reuse_connections(false);
                let db = Client::with_options(&proxy.url(), &token, options).unwrap();
                for _ in 0..CALLS {
                    match db.edit("counters", 1, &["a"], &WriteOptions::new(), add_one) {
                        Ok(_) => saved.fetch_add(1, Ordering::Relaxed),
                        Err(error) if error.kind() == Kind::UnknownOutcome => {
                            unknown.fetch_add(1, Ordering::Relaxed)
                        }
                        // The read was lost three times, or all five runs met another client.
                        Err(error) => {
                            let clear = [Kind::RecordChanged, Kind::Connection, Kind::Protocol];
                            assert!(clear.contains(&error.kind()), "{error}");
                            0
                        }
                    };
                }
            });
        }
    });
    let (saved, unknown) = (saved.into_inner(), unknown.into_inner());
    let (a, _) = now(&Client::new(&server.url(), &token).unwrap());
    assert!((saved..=saved + unknown).contains(&a), "{a} with {saved} saved, {unknown} unknown");
    assert!(saved > 0 && unknown > 0 && a > saved, "no answer was lost after a change was saved");
}

/// Edits only `n`, with all other fields as the expected values, and tells how many times the function ran.
fn runs_with(kind: &str, value: Value) -> usize {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let record = Record::from([("value", value), ("n", 1.into())]);
    let changes = collection("things", &[("value", kind), ("n", "int")], record);
    db.write(&changes, &WriteOptions::new()).unwrap();
    let mut runs = 0;
    let saved = db.edit("things", 1, &["value", "n"], &WriteOptions::new(), |_| {
        runs += 1;
        Record::from([("n", 2.into())])
    });
    assert!(saved.unwrap_or_else(|error| panic!("{kind}: {error}")).is_some());
    runs
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn the_server_finds_its_own_values_equal() {
    let values: [(&str, Value); 12] = [
        ("decimal", "12345678901234567890.123456789".parse::<Decimal>().unwrap().into()),
        ("decimal", "24.00".parse::<Decimal>().unwrap().into()),
        ("money EUR", "24.50".parse::<Decimal>().unwrap().into()),
        ("int", i64::MIN.into()),
        ("bool", false.into()),
        ("string", "\"' | $x é\n\u{1f980}".into()),
        ("string", "".into()),
        ("string", Value::Null),
        ("float", Value::Null),
        ("date", Date::new(2026, 1, 31).unwrap().into()),
        ("timestamp", "2026-01-02T03:04:05.678901Z".parse::<Timestamp>().unwrap().into()),
        ("appointment", Appointment::new("2027-05-03T09:00:00", "Europe/Paris").into()),
    ];
    for (kind, value) in values {
        assert_eq!(runs_with(kind, value), 1, "{kind}");
    }
}

/// `edit` needs a server that reads each float exactly. COMPATIBILITY.md tells more.
#[test]
#[ignore = "needs LOBSTER_BIN"]
fn the_server_finds_its_own_floats_equal() {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let changes = collection("things", &[("f", "float"), ("n", "int")], Record::new());
    db.write(&changes, &WriteOptions::new()).unwrap();
    let mut floats = vec![0.1, -0.0, 1e300, 5e-324, f64::MAX, f64::MIN_POSITIVE, 1.0 / 3.0, 1e16];
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    while floats.len() < 500 {
        random.next(1);
        floats.extend(Some(f64::from_bits(random.0)).filter(|float| float.is_finite()));
    }
    for float in floats {
        let set = Change::update("things", 1, Record::from([("f", float.into())]));
        db.write(&[set], &WriteOptions::new()).unwrap();
        let mut runs = 0;
        let saved = db.edit("things", 1, &["f", "n"], &WriteOptions::new(), |record| {
            runs += 1;
            assert_eq!(record.get("f"), Some(&Value::Float(float)));
            Record::from([("n", 1.into())])
        });
        assert!(saved.is_ok_and(|saved| saved.is_some()) && runs == 1, "{float:e}");
    }
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn some_records_and_fields_cannot_be_edited() {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let none = WriteOptions::new();
    let fields = [("n", "int"), ("more", "json"), ("scan", "file")];
    db.write(&collection("things", &fields, Record::from([("n", 1.into())])), &none).unwrap();
    let edit = |id: i64, field: &str| {
        db.edit("things", id, &[field], &none, |_| panic!("it ran")).unwrap_err()
    };
    let error = edit(2, "n");
    assert_eq!((error.kind(), error.code()), (Kind::Request, Some("record_not_found")));
    for field in ["more", "scan"] {
        assert_eq!(edit(1, field).kind(), Kind::Request);
    }
    assert_eq!(edit(1, "nothing").code(), Some("unknown_name"));
    assert_eq!(db.edit("things", 1, &["n"], &none, |_| Record::new()).unwrap(), None);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_field_can_have_the_name_of_a_word() {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let none = WriteOptions::new();
    // The server refuses to make a field with the name `desc`, but not `Desc`.
    let names = ["And", "In", "ID", "Total", "total", "Desc", "from", "where", "Größe"];
    let fields = names.map(|name| (name, "string"));
    let record = Record::from(names.map(|name| (name, format!("old {name}").into())));
    db.write(&collection("things", &fields, record), &none).unwrap();
    for name in names {
        let saved = db.edit("things", 1, &[name], &none, |record| {
            assert_eq!(record.get(name).unwrap().as_str(), Some(&*format!("old {name}")));
            Record::from([(name, format!("new {name}").into())])
        });
        assert!(saved.unwrap().is_some(), "{name}");
    }
    let saved = db.edit("things", 1, &names, &none, |record| {
        for name in names {
            assert_eq!(record.get(name).unwrap().as_str(), Some(&*format!("new {name}")));
        }
        Record::new()
    });
    assert_eq!(saved.unwrap(), None);
    let error = db.write(&collection("others", &[("desc", "string")], Record::new()), &none);
    assert_eq!(error.unwrap_err().kind(), Kind::Request);
}

/// Shows that the client refuses these names for a reason.
#[test]
#[ignore = "needs LOBSTER_BIN"]
fn the_server_reads_the_refused_words_in_another_way() {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let none = WriteOptions::new();
    let is_read = |collection: &str, field: &str| {
        let text = format!("{collection} | where id = $id | select id, {field}");
        let result = db.query(&Query::new(text).param("id", 1));
        result.is_ok_and(|result| {
            result.columns == ["id", field]
                && result.rows == [[Value::Int(1), Value::String("mark".to_owned())]]
        })
    };
    let names = ["Not", "True", "False", "Null", "NOT", "TRUE", "FALSE", "NULL", "plain"];
    let fields = names.map(|name| (name, "string"));
    let record = || Record::from(names.map(|name| (name, "mark".into())));
    db.write(&collection("things", &fields, record()), &none).unwrap();
    for name in names {
        assert_eq!(is_read("things", name), name == "plain", "{name}");
    }
    // Without a check of the characters, this would read `plain` under another name.
    assert!(!is_read("things", "x = plain"));
    for name in ["select", "from", "Select", "FROM", "where"] {
        db.write(&collection(name, &fields, record()), &none).unwrap();
        assert_eq!(is_read(name, "plain"), name == "where", "{name}");
    }
}
