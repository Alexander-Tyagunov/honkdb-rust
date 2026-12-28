//! Agent memory with a real server. As `server.rs`, these tests need `HONK_BIN`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::real::{RealServer, losing};
use honkdb::{
    Change, Client, Kind, NewNote, Options, Query, Recall, Record, SavedNote, Vector, WriteOptions,
    WriteResult,
};

fn none() -> WriteOptions {
    WriteOptions::new()
}

fn note(text: &str) -> NewNote {
    NewNote::new("delivery days", text)
}

/// The only note of a write.
fn one(result: &WriteResult) -> SavedNote {
    let [note] = result.notes.as_deref().unwrap() else { panic!("there is not one note") };
    *note
}

/// A server with a memory, and the token that made it.
fn start() -> (RealServer, String) {
    let server = RealServer::start("new");
    let token = server.token("admin");
    let create = Change::operation("create_memory", Record::new());
    Client::new(&server.url(), &token).unwrap().write(&[create], &none()).unwrap();
    (server, token)
}

#[test]
#[ignore = "needs HONK_BIN"]
fn only_admin_makes_the_memory() {
    let server = RealServer::start("new");
    let (admin, writer) = (server.client("admin"), server.client("write"));
    assert!(writer.info().unwrap().memory);
    let error = writer.remember(&note("On Tuesday."), &none()).unwrap_err();
    assert_eq!((error.status(), error.code()), (Some(403), Some("not_allowed")));
    assert!(one(&admin.remember(&note("On Tuesday."), &none()).unwrap()).changed);
    let other = NewNote::new("opening hours", "From 9 to 5.");
    assert!(one(&writer.remember(&other, &none()).unwrap()).changed);
}

#[test]
#[ignore = "needs HONK_BIN"]
fn the_life_of_a_note() {
    let (server, token) = start();
    let db = Client::new(&server.url(), &token).unwrap();
    let remember = |note: &NewNote| db.remember(note, &none());
    let first = one(&remember(&note("On Tuesday.").source("a call")).unwrap());
    assert!(first.changed);
    let id = first.id.unwrap();
    let again = one(&remember(&note("On Tuesday.").source("a call")).unwrap());
    assert_eq!((again.id, again.version, again.changed), (Some(id), first.version, false));
    assert_eq!(remember(&note("On Friday.")).unwrap_err().kind(), Kind::NoteExists);

    let replace = note("On Friday.").replaces(first.version);
    let second = one(&remember(&replace).unwrap());
    assert!(second.changed && second.id == Some(id) && second.version > first.version);
    assert!(!one(&remember(&replace).unwrap()).changed, "the same note a second time");
    let old = note("On Monday.").replaces(first.version);
    assert_eq!(remember(&old).unwrap_err().kind(), Kind::RecordChanged);

    let found = db.recall(&Recall::new().topic("delivery days")).unwrap();
    let [read] = &found.notes[..] else { panic!("there is not one note") };
    assert_eq!((read.id, read.version, read.text.as_str()), (id, second.version, "On Friday."));
    // The name of the token is that of its role.
    assert_eq!((read.by.as_str(), read.role.as_str()), ("admin", "admin"));

    let forget = |version: i64| db.forget(id, version, &none());
    assert_eq!(forget(first.version).unwrap_err().kind(), Kind::RecordChanged);
    forget(second.version).unwrap();
    assert_eq!(forget(second.version).unwrap_err().code(), Some("record_not_found"));
    assert_eq!(remember(&replace).unwrap_err().code(), Some("record_not_found"));
    assert!(one(&remember(&note("On Friday.")).unwrap()).changed);
}

#[test]
#[ignore = "needs HONK_BIN"]
fn after_a_lost_answer_recall_shows_the_note() {
    let (server, token) = start();
    let proxy = losing(&server, "POST", "/v1/write");
    let options = Options::new().write_keys(true);
    let db = Client::with_options(&proxy.url(), &token, options).unwrap();
    let error = db.remember(&note("On Tuesday."), &none()).unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome);
    assert_eq!(proxy.requests().len(), 1);
    let found = db.recall(&Recall::new().topic("delivery days")).unwrap();
    assert_eq!((found.notes.len(), found.notes[0].text.as_str()), (1, "On Tuesday."));
}

#[test]
#[ignore = "needs HONK_BIN"]
fn a_repeated_write_does_not_tell_its_notes() {
    let (server, token) = start();
    let proxy = losing(&server, "POST", "/v1/write");
    let options = Options::new().write_keys(true);
    let db = Client::with_options(&proxy.url(), &token, options).unwrap();
    let saved = db.write(&[Change::remember(note("On Tuesday."))], &none()).unwrap();
    assert!(saved.replayed);
    assert_eq!(saved.notes, None);
    assert_eq!(db.recall(&Recall::new().topic("delivery days")).unwrap().notes.len(), 1);
}

#[test]
#[ignore = "needs HONK_BIN"]
fn a_dry_run_does_not_tell_a_new_id() {
    let (server, token) = start();
    let db = Client::new(&server.url(), &token).unwrap();
    let plan = db.dry_run(&[Change::remember(note("On Tuesday."))], &none()).unwrap();
    let [planned] = plan.notes.as_deref().unwrap() else { panic!("there is not one note") };
    assert!(planned.id.is_none() && planned.changed);
    assert!(db.recall(&Recall::new()).unwrap().notes.is_empty());
}

#[test]
#[ignore = "needs HONK_BIN"]
fn notes_of_others_come_only_when_the_program_asks() {
    let (server, token) = start();
    let db = Client::new(&server.url(), &token).unwrap();
    server.set_role("own", "write memories");
    // The role must be there before its token.
    let anna = Client::new(&server.url(), &server.named_token("anna", "own")).unwrap();
    anna.remember(&note("On Tuesday."), &none()).unwrap();
    // A token with the role "write" is not one of the others, although "admin" has more rights.
    let hours = NewNote::new("opening hours", "From 9 to 5.");
    server.client("write").remember(&hours, &none()).unwrap();

    let found = db.recall(&Recall::new()).unwrap();
    assert_eq!((found.notes.len(), found.from_others), (1, 1));
    assert_eq!(found.notes[0].role, "write");
    let ask = Recall::new().topic("delivery days").from_others(true);
    let found = db.recall(&ask).unwrap();
    assert_eq!((found.notes.len(), found.from_others), (1, 0));
    assert_eq!((found.notes[0].by.as_str(), found.notes[0].role.as_str()), ("anna", "own"));
    // For a client with a role, 0 does not mean that there are none.
    assert_eq!(anna.recall(&Recall::new()).unwrap().from_others, 0);
}

#[test]
#[ignore = "needs HONK_BIN with links of notes"]
fn a_note_links_to_another_one() {
    let (server, token) = start();
    let db = Client::new(&server.url(), &token).unwrap();
    let first = one(&db.remember(&note("On Tuesday."), &none()).unwrap()).id.unwrap();
    let second = NewNote::new("supplier", "It has a new address.");
    let missing = db.remember(&second.clone().links([first + 1000]), &none()).unwrap_err();
    assert_eq!((missing.status(), missing.code()), (Some(404), Some("record_not_found")));
    db.remember(&second.links([first]), &none()).unwrap();
    let found = db.recall(&Recall::new().topic("supplier")).unwrap();
    assert_eq!(found.notes[0].links, [first]);
}

#[test]
#[ignore = "needs HONK_BIN with vectors of notes"]
fn a_vector_finds_a_note() {
    let (server, token) = start();
    let db = Client::new(&server.url(), &token).unwrap();
    let near = note("On Tuesday.").vector(Vector::new("test-model", [1.0, 0.0]));
    let far = NewNote::new("supplier", "It has a new address.")
        .vector(Vector::new("test-model", [-1.0, 0.0]));
    db.write(&[Change::remember(far), Change::remember(near)], &none()).unwrap();
    let ask = Recall::new().vector(Vector::new("test-model", [0.9, 0.1]));
    let found = db.recall(&ask).unwrap();
    assert_eq!(found.notes[0].topic, "delivery days");
}

#[test]
#[ignore = "needs HONK_BIN with notes about a record"]
fn a_recall_from_a_record_finds_the_note_of_another_one() {
    let server = RealServer::start("demo");
    let admin = server.client("admin");
    admin.write(&[Change::operation("create_memory", Record::new())], &none()).unwrap();
    let db = server.client("write");
    let first = Query::new("orders | sort id | take 1 | select id, customer");
    let row = db.query(&first).unwrap().rows.remove(0);
    let (order, customer) = (row[0].as_int().unwrap(), row[1].as_int().unwrap());
    let place = format!("orders/{order}");
    let habit = NewNote::new("habit", "Pays late.").about("customers");
    let general = NewNote::new("habit", "Most pay on time.").about("customers");
    let habit = habit.record(customer).cites([place.as_str()]);
    let habit = one(&db.remember(&habit, &none()).unwrap()).id.unwrap();
    // The note about all of them can have the same topic.
    let general = one(&db.remember(&general, &none()).unwrap()).id.unwrap();

    let found = db.recall(&Recall::new().about("orders").record(order).steps(true)).unwrap();
    let read = &found.notes[0];
    assert_eq!((read.id, read.record), (habit, Some(customer)));
    assert_eq!(read.cites, [place.as_str()]);
    let [start, data, about, ..] = &found.steps[..] else { panic!("there are not three steps") };
    assert_eq!((start.record.as_deref(), start.from), (Some(place.as_str()), None));
    assert_eq!((data.record.clone(), data.from), (Some(format!("customers/{customer}")), Some(0)));
    assert_eq!((about.note, about.from), (Some(habit), Some(1)));

    let found = db.recall(&Recall::new().ids([general, 999])).unwrap();
    assert_eq!(found.notes.iter().map(|note| note.id).collect::<Vec<_>>(), [general]);
    let alone = db.recall(&Recall::new().record(order)).unwrap_err();
    assert_eq!(alone.code(), Some("invalid_value"));
    let missing = db.remember(&note("a").cites(["orders/999999"]), &none()).unwrap_err();
    assert_eq!(missing.code(), Some("record_not_found"));
}
