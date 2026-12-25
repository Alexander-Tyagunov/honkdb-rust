//! New fields, and files with their hashes, with a real server. As `server.rs`, these tests need `LOBSTER_BIN`, and
//! a server that has `add_fields` in `schema_changes`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::real::{RealServer, forward};
use common::{Reply, Server};
use lobsterdb::{
    Change, Client, Error, ExpectedFile, FileHash, FilePlace, Kind, NewFile, Options, Query,
    Record, Roles, Value, WriteOptions,
};

fn field(name: &str, kind: &str) -> Record {
    Record::from([("name", name.into()), ("type", kind.into())])
}

fn create(name: &str, fields: Vec<Record>) -> Change {
    Change::operation("create_collection", [("collection", name.into()), ("fields", fields.into())])
}

/// A proxy that forwards each request, but loses the answer to the first one with this method and path.
fn losing(server: &RealServer, method: &'static str, path: &'static str) -> Server {
    let address = server.url().strip_prefix("http://").unwrap().to_owned();
    let is_first = std::sync::atomic::AtomicBool::new(true);
    Server::start(move |request| {
        let answer = forward(request, &address);
        let is_one = request.method == method && request.path.starts_with(path);
        if is_one && is_first.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Reply::nothing(request);
        }
        Reply::raw(request, answer)
    })
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn new_fields_and_the_roles_that_can_use_them() {
    let server = RealServer::start("new");
    let (admin, writer) = (server.client("admin"), server.client("write"));
    let none = WriteOptions::new();
    let own = Record::from([
        ("name", "own".into()),
        ("rule", "read products; write orders where owner = me()".into()),
    ]);
    let setup = [
        create("products", vec![field("name", "string")]),
        create("orders", vec![field("owner", "string"), field("product", "link products")]),
        create("notes", vec![field("text", "string")]),
        Change::insert("products", Record::from([("name", "Desk".into())])),
        Change::insert("orders", Record::from([("owner", "anna".into()), ("product", 1.into())])),
        Change::insert("notes", Record::from([("text", "a".into())])),
        Change::operation("set_roles", [("roles", vec![own].into())]),
    ];
    admin.write(&setup, &none).unwrap();
    // The role must be there before its token.
    let anna = Client::new(&server.url(), &server.named_token("anna", "own")).unwrap();

    let info = writer.info().unwrap();
    assert!(info.schema_changes.iter().any(|name| name == "add_fields"));
    assert!(info.key_life.is_some());

    let country = || {
        Change::add_fields("orders", vec![field("country", "string")])
            .fill(Record::from([("country", "DE".into())]))
    };
    let own = Some(Roles::Names(vec!["own".to_owned()]));
    let roles = |db: &Client, change: Change| {
        let plan = db.dry_run(&[change], &none).unwrap();
        assert!(plan.other.is_empty(), "{plan:?}");
        let [added] = plan.added_fields.as_deref().unwrap() else {
            panic!("there is not one field")
        };
        (added.visible_to_roles.clone(), added.writable_by_roles.clone())
    };
    assert_eq!(roles(&admin, country()), (own.clone(), own.clone()));
    assert_eq!(roles(&writer, country()), (Some(Roles::Yes), Some(Roles::Yes)));
    let note = |collection: &str| Change::add_fields(collection, vec![field("note", "string")]);
    assert_eq!(roles(&admin, note("products")), (own, Some(Roles::Names(Vec::new()))));
    assert_eq!(roles(&writer, note("products")), (Some(Roles::Yes), Some(Roles::No)));
    assert_eq!(roles(&writer, note("notes")), (Some(Roles::No), Some(Roles::No)));

    let query = Query::new("orders | select country");
    for change in [country(), country().roles_can_use(false)] {
        let error = writer.write(&[change], &none).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::RolesCanUse, Some(409)));
        assert_eq!(writer.query(&query).unwrap_err().code(), Some("unknown_name"));
    }
    let saved = writer.write(&[country().roles_can_use(true)], &none).unwrap();
    let [added] = saved.added_fields.as_deref().unwrap() else { panic!("there is not one field") };
    assert_eq!((added.field.as_str(), added.filled), ("country", 1));
    assert_eq!((&added.visible_to_roles, &added.writable_by_roles), (&None, &None));
    assert_eq!(saved.second_links, Some(Vec::new()));
    assert_eq!(anna.query(&query).unwrap().rows, [[Value::from("DE")]]);
    let empty = Change::add_fields("orders", vec![field("empty", "string")]).roles_can_use(true);
    writer.write(&[empty], &none).unwrap();
    let rows = writer.query(&Query::new("orders | select empty")).unwrap().rows;
    assert_eq!(rows, [[Value::Null]]);

    // The server gets this null and refuses it.
    let null = Change::add_fields("notes", vec![field("b", "string")])
        .fill(Record::from([("b", Value::Null)]));
    assert_eq!(writer.write(&[null], &none).unwrap_err().code(), Some("invalid_value"));

    let find = |condition: &str| {
        writer.query(&Query::new(format!("products | where {condition} | select id")))
    };
    assert_eq!(find("has(orders)").unwrap().rows.len(), 1);
    let gift = Change::add_fields("orders", vec![field("gift", "link products")]);
    let saved = writer.write(&[gift.roles_can_use(true)], &none).unwrap();
    let [link] = saved.second_links.as_deref().unwrap() else { panic!("there is not one link") };
    assert_eq!((link.field.as_str(), link.target.as_str()), ("gift", "products"));
    assert_eq!(find("has(orders)").unwrap_err().kind(), Kind::Request);
    assert_eq!(find(&link.use_instead).unwrap().rows.len(), 1);
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_repeated_answer_does_not_tell_the_new_fields() {
    let server = RealServer::start("new");
    let token = server.token("admin");
    let direct = Client::new(&server.url(), &token).unwrap();
    direct.write(&[create("notes", vec![field("a", "string")])], &WriteOptions::new()).unwrap();
    let proxy = losing(&server, "POST", "/v1/write");
    let db = Client::with_options(&proxy.url(), &token, Options::new().write_keys(true)).unwrap();
    let add = Change::add_fields("notes", vec![field("b", "string")]);
    let saved = db.write(&[add], &WriteOptions::new()).unwrap();
    assert!(saved.replayed);
    assert_eq!((saved.added_fields, saved.second_links), (None, None));
    // But the field is there.
    direct.query(&Query::new("notes | select b")).unwrap();
}

/// A server with one file in record 1 of `things`, and a token.
fn with_file(content: &str) -> (RealServer, String) {
    let server = RealServer::start("new");
    let token = server.token("admin");
    let db = Client::new(&server.url(), &token).unwrap();
    let record = Record::from([("scan", NewFile::new("a.txt", content).into()), ("n", 1.into())]);
    let changes = [
        create("things", vec![field("scan", "file"), field("n", "int")]),
        Change::insert("things", record),
    ];
    db.write(&changes, &WriteOptions::new()).unwrap();
    (server, token)
}

fn place() -> FilePlace {
    FilePlace::new("things", 1, "scan")
}

fn expected(content: &str) -> ExpectedFile {
    ExpectedFile::Hash(FileHash::of(content.as_bytes()))
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn an_upload_replaces_only_the_expected_file() {
    let (server, token) = with_file("one");
    let db = Client::new(&server.url(), &token).unwrap();
    let hash_in_query = || {
        let result = db.query(&Query::new("things | where id = 1 | select scan")).unwrap();
        match &result.rows[0][0] {
            Value::File(file) => file.sha256.clone(),
            _ => None,
        }
    };
    let upload = |name: &str, content: &str, expected: &ExpectedFile| -> Result<(), Error> {
        db.upload_file_expecting(&place(), &NewFile::new(name, content), expected).map(drop)
    };
    let has = |name: &str, content: &str| {
        let file = db.download_file(&place()).unwrap();
        assert_eq!((file.name.as_str(), file.content.as_slice()), (name, content.as_bytes()));
        assert_eq!(file.sha256, Some(FileHash::of(content.as_bytes())));
        assert_eq!(hash_in_query(), file.sha256);
    };
    has("a.txt", "one");
    for wrong in [expected("other"), expected(""), ExpectedFile::NoFile] {
        assert_eq!(upload("b.txt", "two", &wrong).unwrap_err().kind(), Kind::RecordChanged);
    }
    has("a.txt", "one");
    upload("b.txt", "", &expected("one")).unwrap();
    // This is an empty file, and not "no file".
    has("b.txt", "");
    assert_eq!(
        upload("c.txt", "x", &ExpectedFile::NoFile).unwrap_err().kind(),
        Kind::RecordChanged
    );
    // Only the content counts, so another name in between is not found.
    db.upload_file(&place(), &NewFile::new("d.txt", "")).unwrap();
    upload("e.txt", "three", &expected("")).unwrap();
    has("e.txt", "three");
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_lost_upload_is_not_sent_again() {
    let (server, token) = with_file("one");
    let proxy = losing(&server, "PUT", "/v1/file");
    let db = Client::new(&proxy.url(), &token).unwrap();
    let error = db
        .upload_file_expecting(&place(), &NewFile::new("b.txt", "two"), &expected("one"))
        .unwrap_err();
    assert_eq!(error.kind(), Kind::UnknownOutcome);
    let uploads = proxy.requests().iter().filter(|request| request.method == "PUT").count();
    assert_eq!(uploads, 1);
    // The hash tells what is there now.
    let file = db.download_file(&place()).unwrap();
    assert_eq!(file.sha256, Some(FileHash::of(b"two")));
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn an_update_and_a_delete_can_expect_a_file() {
    let (server, token) = with_file("one");
    let db = Client::new(&server.url(), &token).unwrap();
    let none = WriteOptions::new();
    let scan = |value: Value| Record::from([("scan", value)]);
    let hash = |content: &str| scan(FileHash::of(content.as_bytes()).into());
    let remove = || Change::update("things", 1, scan(Value::Null));
    let delete = || Change::delete("things", 1);
    for wrong in [
        remove().expected(hash("two")),
        remove().expected(scan(Value::Null)),
        delete().expected(hash("two")),
        delete().expected(scan(Value::Null)),
    ] {
        let error = db.write(&[wrong], &none).unwrap_err();
        assert_eq!((error.kind(), error.position()), (Kind::RecordChanged, Some(1)));
    }
    // A file is not a value for `edit`, and nothing is written.
    let error = db.edit("things", 1, &["scan"], &none, |_| panic!("it ran")).unwrap_err();
    assert_eq!((error.kind(), error.status()), (Kind::Request, None));
    assert_eq!(db.download_file(&place()).unwrap().content, b"one");

    db.write(&[remove().expected(hash("one"))], &none).unwrap();
    let new = NewFile::new("c.txt", "three");
    db.upload_file_expecting(&place(), &new, &ExpectedFile::NoFile).unwrap();
    db.write(&[delete().expected(hash("three"))], &none).unwrap();
    assert!(db.query(&Query::new("things")).unwrap().rows.is_empty());
}
