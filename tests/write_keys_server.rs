//! `Options::write_keys` with a real server that loses answers and starts again. As `server.rs`, these tests need
//! `LOBSTER_BIN`. Each one compares the number of saved records with what the program was told.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use common::real::{RealServer, forward};
use common::{Random, Reply, Request, Server};
use lobsterdb::{Change, Client, Error, Kind, Options, Query, Record, WriteOptions, WriteResult};

/// Starts a server with an empty collection. It gives a token too.
fn start() -> (RealServer, String) {
    let server = RealServer::start("new");
    let field = Record::from([("name", "n".into()), ("type", "int".into())]);
    let create = Change::operation(
        "create_collection",
        [("collection", "things".into()), ("fields", vec![field].into())],
    );
    let token = server.token("admin");
    let db = Client::new(&server.url(), &token).unwrap();
    db.write(&[create], &WriteOptions::new()).unwrap();
    (server, token)
}

fn address(server: &RealServer) -> String {
    server.url().strip_prefix("http://").unwrap().to_owned()
}

fn client(proxy: &Server, token: &str) -> Client {
    Client::with_options(&proxy.url(), token, Options::new().write_keys(true)).unwrap()
}

fn insert(db: &Client, n: i64) -> Result<WriteResult, Error> {
    db.write(&[Change::insert("things", Record::from([("n", n.into())]))], &WriteOptions::new())
}

/// Reads all numbers directly from the server.
fn numbers(url: &str, token: &str) -> Vec<i64> {
    let result = Client::new(url, token).unwrap().query(&Query::new("things | select n")).unwrap();
    assert!(!result.stats.truncated);
    result.rows.iter().map(|row| row[0].as_int().unwrap()).collect()
}

/// A proxy that lets `first` answer the first write. It forwards all other requests.
fn proxy(
    address: String,
    first: impl Fn(&Request, &str) -> Reply + Send + Sync + 'static,
) -> Server {
    let is_first = AtomicBool::new(true);
    Server::start(move |request| {
        if request.path == "/v1/write" && is_first.swap(false, Ordering::SeqCst) {
            return first(request, &address);
        }
        Reply::raw(request, forward(request, &address))
    })
}

fn assert_saved(answer: &[u8]) {
    assert!(answer.starts_with(b"HTTP/1.1 200 "), "the server did not save the first try");
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_write_is_saved_once_when_the_server_stops_before_its_answer() {
    let (server, token) = start();
    let (url, address) = (server.url(), address(&server));
    let shared = Arc::new(Mutex::new(server));
    let for_proxy = Arc::clone(&shared);
    let proxy = proxy(address, move |request, address| {
        assert_saved(&forward(request, address));
        let mut server = for_proxy.lock().unwrap();
        server.stop();
        server.start_again();
        Reply::nothing(request)
    });
    let saved = insert(&client(&proxy, &token), 1).unwrap();
    assert!(saved.replayed && saved.inserted_ids[0].is_some());
    assert_eq!(numbers(&url, &token), [1]);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_write_is_saved_once_when_the_server_starts_again_between_two_tries() {
    let (server, token) = start();
    let (url, address) = (server.url(), address(&server));
    let shared = Arc::new(Mutex::new(server));
    let for_proxy = Arc::clone(&shared);
    // The first try never comes to the server.
    let proxy = proxy(address, move |request, _| {
        let mut server = for_proxy.lock().unwrap();
        server.stop();
        server.start_again();
        Reply::nothing(request)
    });
    let saved = insert(&client(&proxy, &token), 1).unwrap();
    assert!(!saved.replayed && saved.inserted_ids[0].is_some());
    assert_eq!(numbers(&url, &token), [1]);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_server_that_does_not_come_back_gives_an_unknown_outcome() {
    let (server, token) = start();
    let address = address(&server);
    let is_gone = AtomicBool::new(false);
    let proxy = Server::start(move |request| {
        if is_gone.load(Ordering::SeqCst) {
            return Reply::nothing(request);
        }
        let answer = forward(request, &address);
        if request.path == "/v1/write" {
            assert_saved(&answer);
            is_gone.store(true, Ordering::SeqCst);
            return Reply::nothing(request);
        }
        Reply::raw(request, answer)
    });
    let error = insert(&client(&proxy, &token), 1).unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome, "{error}");
    assert_eq!(numbers(&server.url(), &token), [1], "it was saved, and no answer said so");
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_write_is_saved_once_when_a_proxy_fails_after_it() {
    let (server, token) = start();
    let proxy = proxy(address(&server), |request, address| {
        assert_saved(&forward(request, address));
        Reply::raw(request, "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
    });
    assert!(insert(&client(&proxy, &token), 1).unwrap().replayed);
    assert_eq!(numbers(&server.url(), &token), [1]);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn two_programs_with_one_token_do_not_mix_their_writes() {
    const WRITES: i64 = 100;
    let (server, token) = start();
    let address = address(&server);
    let random = Mutex::new(Random(0x7a11_52c6_90de_3b0f));
    // It loses some writes before the server gets them, and some answers after the server saved the change.
    let proxy = Server::start(move |request| {
        let way = random.lock().unwrap().next(10);
        let is_write = request.path == "/v1/write";
        if is_write && way == 0 {
            return Reply::nothing(request);
        }
        let answer = forward(request, &address);
        if is_write && way < 3 { Reply::nothing(request) } else { Reply::raw(request, answer) }
    });
    let (good, unknown) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
    let replayed = AtomicUsize::new(0);
    thread::scope(|scope| {
        for program in 0..2 {
            let db = client(&proxy, &token);
            let (good, unknown, replayed) = (&good, &unknown, &replayed);
            scope.spawn(move || {
                for n in program * WRITES..(program + 1) * WRITES {
                    match insert(&db, n) {
                        Ok(saved) => {
                            good.lock().unwrap().push(n);
                            replayed.fetch_add(usize::from(saved.replayed), Ordering::Relaxed);
                        }
                        Err(error) => {
                            assert_eq!(error.kind(), Kind::UnknownOutcome, "{error}");
                            unknown.lock().unwrap().push(n);
                        }
                    }
                }
            });
        }
    });
    let (good, unknown) = (good.into_inner().unwrap(), unknown.into_inner().unwrap());
    let found = numbers(&server.url(), &token);
    for n in 0..2 * WRITES {
        let count = found.iter().filter(|other| **other == n).count();
        if good.contains(&n) {
            assert_eq!(count, 1, "the program was told that {n} is saved");
        } else {
            assert!(unknown.contains(&n) && count <= 1, "{n} is there {count} times");
        }
    }
    assert!(replayed.into_inner() > 0, "no answer was lost after a change was saved");
}
