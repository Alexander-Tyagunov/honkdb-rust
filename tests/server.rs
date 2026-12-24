//! Tests with a real server. They need the path of the program `lobster` in `LOBSTER_BIN`, and make their
//! own databases in the temporary folder. `scripts/check.sh` runs them.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

use std::fs::{self, File};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use lobsterdb::{
    Appointment, Change, Client, Date, Decimal, FilePlace, HistoryRequest, Json, Kind, NewFile,
    Param, Query, Record, Timestamp, Value, WriteOptions,
};

/// A text that must not come into the log of the server.
const MARK: &str = "mark-4c19";

struct RealServer {
    folder: PathBuf,
    bin: PathBuf,
    process: Child,
    port: u16,
}

impl RealServer {
    /// `command` makes the database: `new` or `demo`.
    fn start(command: &str) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let bin = PathBuf::from(std::env::var_os("LOBSTER_BIN").expect("LOBSTER_BIN is not set"));
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("lobsterdb-rust-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        // This fails when the folder exists, so no other data is in danger.
        fs::create_dir(&folder).unwrap();
        let database = folder.join("test.lobster");
        run(&bin, &[command], &database, &[]);
        // Another program can take the port before the server does. Then the test fails.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let log = File::create(folder.join("log")).unwrap();
        let process = Command::new(&bin)
            .arg("serve")
            .arg(&database)
            .args(["--listen", &format!("127.0.0.1:{port}"), "--backup-dir"])
            .arg(&folder)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let server = RealServer { folder, bin, process, port };
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return server;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("the server did not start: {}", server.log());
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Each call makes a new token.
    fn token(&self, role: &str) -> String {
        let database = self.folder.join("test.lobster");
        let text = run(&self.bin, &["token", "add"], &database, &[role, "--role", role]);
        text.split_whitespace().find(|word| word.starts_with("lob_")).unwrap().to_owned()
    }

    fn client(&self, role: &str) -> Client {
        Client::new(&self.url(), &self.token(role)).unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.folder.join("log")).unwrap()
    }

    fn stop(&mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }
}

impl Drop for RealServer {
    fn drop(&mut self) {
        // The test can have stopped the server already.
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn run(bin: &Path, before: &[&str], database: &Path, after: &[&str]) -> String {
    let mut command = Command::new(bin);
    let output = command.args(before).arg(database).args(after).env_clear().output().unwrap();
    assert!(output.status.success(), "{before:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn collection(name: &str, fields: &[(&str, &str)]) -> Change {
    let field = |(name, kind): &(&str, &str)| {
        Record::from([("name", (*name).into()), ("type", (*kind).into())])
    };
    let fields: Vec<Record> = fields.iter().map(field).collect();
    Change::operation("create_collection", [("collection", name.into()), ("fields", fields.into())])
}

fn products() -> Change {
    let fields = [
        ("name", "string"),
        ("price", "decimal"),
        ("manual", "file"),
        ("n", "int"),
        ("day", "date"),
        ("at", "timestamp"),
        ("meet", "appointment"),
        ("more", "json"),
        ("weight", "float"),
        ("ok", "bool"),
    ];
    collection("products", &fields)
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn all_calls_work() {
    let mut server = RealServer::start("new");
    let db = server.client("admin");
    let none = WriteOptions::new();
    db.health().unwrap();
    assert!(db.ready().unwrap());
    db.write(&[products()], &none).unwrap();

    let price: Decimal = "12345678901234567890.123456789".parse().unwrap();
    let record = Record::from([
        ("name", format!("{MARK}\"' | $x é\n").into()),
        ("price", price.clone().into()),
        ("n", i64::MAX.into()),
        ("day", Date::new(2026, 1, 31).unwrap().into()),
        ("at", "2026-01-02T03:04:05.678901Z".parse::<Timestamp>().unwrap().into()),
        ("meet", Appointment::new("2027-05-03T09:00:00", "Europe/Paris").into()),
        ("more", Json::parse(r#"{"a":[1.00000000000000000001,null]}"#).unwrap().into()),
        ("weight", 0.1.into()),
        ("ok", true.into()),
    ]);
    let insert = [Change::insert("products", record.clone())];
    let dry = db.dry_run(&insert, &none).unwrap();
    assert_eq!((dry.records.len(), dry.records[0].before.record.is_none()), (1, true));
    let saved = db.write(&insert, &WriteOptions::new().reason("test")).unwrap();
    assert_eq!(saved.inserted_ids, [1]);
    let fields = "name, price, n, day, at, meet, more, weight, ok";
    let query = Query::new(format!("products | select {fields}")).max_rows(5).zone("Europe/Berlin");
    assert!(db.query(&query).unwrap().records().unwrap() == [record.clone()]);

    let query =
        Query::new("products | where name = $name and price = $price and n in $list | select id")
            .param("name", record.get("name").unwrap().clone())
            .param("price", price)
            .param("list", vec![i64::MAX, 1]);
    assert_eq!(db.query(&query).unwrap().rows, [[Value::Int(1)]]);

    let content = b"lobster\0".repeat(1 << 17);
    let place = FilePlace::new("products", 1, "manual");
    assert!(db.upload_file(&place, &NewFile::new("a & b é.txt", content.clone())).unwrap() > 0);
    let file = db.download_file(&place).unwrap();
    assert!(file.name == "a & b é.txt" && file.content == content);
    let result = db.query(&Query::new("products | select manual")).unwrap();
    let Value::File(info) = &result.rows[0][0] else { panic!("it is not a file") };
    assert_eq!(info.size, 1 << 20);

    let history = db.history(&HistoryRequest::default()).unwrap();
    assert_eq!(
        (history.changes[1].reason.as_str(), history.changes[1].by.as_str()),
        ("test", "admin")
    );
    let part = HistoryRequest { change: saved.change, ..Default::default() };
    assert_eq!(db.history(&part).unwrap().records[0].collection, "products");
    let part = HistoryRequest { collection: "products".to_owned(), id: 1, ..Default::default() };
    let history = db.history(&part).unwrap();
    assert_eq!(history.changes.len(), 2);
    let first = history.changes[1].after.record.as_ref().unwrap();
    assert_eq!(first.get("price"), record.get("price"));
    assert!(db.describe().unwrap().contains("products"));
    assert_eq!(db.backup().unwrap().records, 1);

    // The connection is older than the time that the server permits, and nothing breaks.
    for _ in 0..2 {
        thread::sleep(Duration::from_millis(5500));
        db.write(&[Change::insert("products", Record::from([("n", 1.into())]))], &none).unwrap();
    }

    let error =
        db.query(&Query::new(format!("products | where name = \"{MARK}\" | nothing"))).unwrap_err();
    assert_eq!(error.kind(), Kind::Request);
    assert!(error.span().is_some() && !error.server_message().is_empty());
    assert!(!format!("{error:?}").contains(MARK));
    let delete = [Change::delete("products", 2)];
    assert_eq!(server.client("read").write(&delete, &none).unwrap_err().kind(), Kind::Auth);
    let stranger = Client::new(&server.url(), "lob_not_a_token").unwrap();
    assert_eq!(stranger.describe().unwrap_err().kind(), Kind::Auth);

    server.stop();
    let error = db.write(&delete, &none).unwrap_err();
    assert_eq!(error.kind(), Kind::Connection);
    let log = server.log();
    assert!(!log.contains(MARK) && !log.contains("lob_"));
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn a_value_cannot_change_a_query() {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let price: Decimal = "9.90".parse().unwrap();
    let attacks = [
        "\" | take 0",
        "x\" or 1 = 1",
        "\" or name != \"",
        "$name",
        "$other",
        "a\" | select name\n# ",
        "\\",
        "\\\"",
        "') --",
        "\0",
        "",
    ];
    let mut changes = vec![
        collection("customers", &[("name", "string")]),
        collection(
            "orders",
            &[("name", "string"), ("total", "money EUR"), ("customer", "link customers")],
        ),
        Change::insert("customers", Record::from([("name", "a".into())])),
    ];
    changes.extend(attacks.map(|name| {
        let fields =
            [("name", name.into()), ("total", price.clone().into()), ("customer", 1.into())];
        Change::insert("orders", fields.into())
    }));
    db.write(&changes, &WriteOptions::new()).unwrap();
    let count = |filter: &str, value: Param| {
        let text = format!("orders | where {filter} | select id");
        db.query(&Query::new(text).param("name", value)).map(|result| result.rows.len())
    };
    for name in attacks {
        assert_eq!(count("name = $name", name.into()).unwrap(), 1, "{name:?}");
        assert_eq!(count("name = $name", format!("{name}?").into()).unwrap(), 0, "{name:?}");
    }
    let money = |currency: &str| Param::money(currency, price.clone());
    assert_eq!(count("name in $name", Param::list(attacks[..3].to_vec())).unwrap(), 3);
    assert_eq!(count("total = $name", money("EUR")).unwrap(), attacks.len());
    assert_eq!(count("customer = $name", Param::link("customers", 1)).unwrap(), attacks.len());
    assert_eq!(count("customer != $name", Param::link("customers", 7)).unwrap(), attacks.len());
    for (filter, value) in
        [("total = $name", money("USD")), ("customer = $name", Param::link("orders", 1))]
    {
        let error = count(filter, value).unwrap_err();
        assert_eq!((error.kind(), error.code()), (Kind::Request, Some("invalid_value")));
        assert!(error.request_id().is_some());
    }
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn many_threads_can_use_one_client() {
    let server = RealServer::start("new");
    let db = server.client("write");
    server.client("admin").write(&[products()], &WriteOptions::new()).unwrap();
    thread::scope(|scope| {
        for n in 0..16_i64 {
            let db = &db;
            scope.spawn(move || {
                let insert = Change::insert("products", Record::from([("n", n.into())]));
                let saved = db.write(&[insert], &WriteOptions::new()).unwrap();
                let query = Query::new("products | where id = $id | select n");
                let result = db.query(&query.param("id", saved.inserted_ids[0])).unwrap();
                assert_eq!(result.rows, [[Value::Int(n)]]);
            });
        }
    });
}

#[test]
#[ignore = "needs LOBSTER_BIN"]
fn the_examples_work() {
    let server = RealServer::start("demo");
    let token = server.token("admin");
    // Cargo builds the examples before the tests, in the folder beside that of this program.
    let program = std::env::current_exe().unwrap();
    let folder = program.parent().unwrap().parent().unwrap().join("examples");
    let run = |name: &str| {
        let output = Command::new(folder.join(name))
            .current_dir(&server.folder)
            .env_clear()
            .env("LOBSTER_URL", server.url())
            .env("LOBSTER_TOKEN", &token)
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(run("query").lines().count() > 1);
    assert!(run("write").contains("1 new records"));
    run("files");
    assert_eq!(fs::read_to_string(server.folder.join("bill.txt")).unwrap(), "24.50 EUR\n");
}
