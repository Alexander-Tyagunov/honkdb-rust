//! What each call sends, and how the client reads the answer.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::time::Duration;

use common::{EMPTY_QUERY, Reply, SAVED, Server, TOKEN};
use lobsterdb::{
    Change, Date, Decimal, Error, FilePlace, HistoryRequest, Json, Kind, NewFile, Query, Record,
    Value, WriteOptions,
};

/// Makes the answer to a query with one row.
fn row(types: &str, values: &str) -> String {
    let count = types.split(',').count();
    let columns: Vec<String> = (0..count).map(|n| format!("\"c{n}\"")).collect();
    format!(
        r#"{{"columns":[{}],"types":[{types}],"rows":[[{values}]],"stats":{{"plan":"scan","rows":1,"scanned":3,"truncated":true,"elapsed_us":1500}}}}"#,
        columns.join(",")
    )
}

/// Reads one value of this type.
fn read(kind: &str, value: &str) -> Result<Value, Error> {
    let server = Server::with_json(row(&format!("\"{kind}\""), value));
    server.client().query(&Query::new("things")).map(|mut result| result.rows.remove(0).remove(0))
}

fn insert() -> Vec<Change> {
    vec![Change::insert("things", Record::from([("name", "Cup".into())]))]
}

#[test]
fn each_call_sends_its_request() {
    let server = Server::start(|request| match request.path.split('?').next().unwrap() {
        "/v1/describe" => Reply::new(request, 200, "text/plain; charset=utf-8", "products"),
        "/v1/query" => Reply::json(request, EMPTY_QUERY),
        "/v1/write" if request.text().contains("dry_run") => {
            Reply::json(request, r#"{"dry_run":true,"records":[],"more":2}"#)
        }
        "/v1/history" => Reply::json(request, r#"{"changes":[],"more":0}"#),
        "/v1/backup" => Reply::json(request, r#"{"file":"copy.lobster","records":4}"#),
        "/v1/file" if request.method == "GET" => {
            Reply::new(request, 200, "application/octet-stream", [0, 255])
                .with("Content-Disposition", "attachment; filename*=UTF-8''a%20b.txt")
        }
        "/healthz" | "/readyz" => Reply::new(request, 200, "text/plain", "ok"),
        _ => Reply::json(request, SAVED),
    });
    let db = server.client();
    let place = FilePlace::new("my things", 3, "scan/é");
    assert_eq!(db.describe().unwrap(), "products");
    assert!(db.query(&Query::new("things")).unwrap().rows.is_empty());
    assert_eq!(db.write(&insert(), &WriteOptions::new()).unwrap().change, Some(7));
    assert_eq!(db.dry_run(&insert(), &WriteOptions::new()).unwrap().more, 2);
    assert!(db.history(&HistoryRequest::default()).unwrap().changes.is_empty());
    let mut upload = NewFile::new("é \r.txt", "abc");
    assert_eq!(db.upload_file(&place, &upload).unwrap_err().kind(), Kind::Request);
    upload.name = "é b.txt".to_owned();
    assert_eq!(db.upload_file(&place, &upload).unwrap(), Some(7));
    let file = db.download_file(&place).unwrap();
    assert_eq!((file.name.as_str(), file.content.as_slice()), ("a b.txt", [0, 255].as_slice()));
    assert_eq!(db.backup().unwrap().records, 4);
    db.health().unwrap();
    assert!(db.ready().unwrap());

    let insert = r#""changes":[{"op":"insert","collection":"things","record":{"name":"Cup"}}]"#;
    let file = "/v1/file?collection=my%20things&field=scan%2F%C3%A9&id=3";
    let expected = [
        ("GET", "/v1/describe", String::new()),
        ("POST", "/v1/query", r#"{"query":"things"}"#.to_owned()),
        ("POST", "/v1/write", format!("{{{insert}}}")),
        ("POST", "/v1/write", format!("{{{insert},\"dry_run\":true}}")),
        ("POST", "/v1/history", "{}".to_owned()),
        ("PUT", file, "abc".to_owned()),
        ("GET", file, String::new()),
        ("POST", "/v1/backup", String::new()),
        ("GET", "/healthz", String::new()),
        ("GET", "/readyz", String::new()),
    ];
    let requests = server.requests();
    assert_eq!(requests.len(), expected.len());
    for (request, (method, path, body)) in requests.iter().zip(expected) {
        assert_eq!((request.method.as_str(), request.path.as_str()), (method, path));
        assert_eq!(request.text(), body, "{path}");
        assert_eq!(request.header("Host"), Some(server.address.to_string().as_str()));
        let is_public = path == "/healthz" || path == "/readyz";
        let token = (!is_public).then(|| format!("Bearer {TOKEN}"));
        assert_eq!(request.header("Authorization"), token.as_deref(), "{path}");
        assert_eq!(request.header("Content-Length").is_some(), method != "GET", "{path}");
        assert_eq!(request.header("Transfer-Encoding"), None);
        let kind = match (method, path) {
            ("PUT", _) => Some("application/octet-stream"),
            ("GET", _) | (_, "/v1/backup") => None,
            _ => Some("application/json"),
        };
        assert_eq!(request.header("Content-Type"), kind, "{path}");
    }
    assert_eq!(requests[5].header("Lobster-File-Name"), Some("%C3%A9%20b.txt"));
    assert_eq!(server.connections(), 1, "all calls can use one connection");
}

#[test]
fn a_result_keeps_each_digit() {
    let types = r#""int","link things","float","decimal","money EUR","bool","string","choice","date","json","file","int""#;
    let values = concat!(
        r#""-9223372036854775808","9223372036854775807",0.1,"#,
        r#""-12345678901234567890123456789.123456789","1.50",true,"a\u0000\"é","paid","#,
        r#""2024-02-29",{"n": 1.00000000000000000001, "n": 2},"#,
        r#"{"name":"a.txt","type":"text/plain","size":9007199254740993},null"#,
    );
    let server = Server::with_json(row(types, values));
    let result = server.client().query(&Query::new("things")).unwrap();
    let row = &result.rows[0];
    let exact = |text: &str| Value::Decimal(text.parse::<Decimal>().unwrap());
    assert_eq!(row[0], Value::Int(i64::MIN));
    assert_eq!(row[1], Value::Int(i64::MAX));
    assert_eq!(row[2], Value::Float(0.1));
    assert_eq!(row[3], exact("-12345678901234567890123456789.123456789"));
    assert_eq!(row[4], exact("1.5"));
    assert_eq!(row[5], Value::Bool(true));
    assert_eq!(row[6], Value::from("a\0\"é"));
    assert_eq!(row[7], Value::from("paid"));
    assert_eq!(row[8], Value::from(Date::new(2024, 2, 29).unwrap()));
    let Value::Json(json) = &row[9] else { panic!("it is not JSON") };
    assert_eq!(json.as_str(), r#"{"n": 1.00000000000000000001, "n": 2}"#);
    let Value::File(file) = &row[10] else { panic!("it is not a file") };
    assert_eq!(file.size, 9_007_199_254_740_993);
    assert_eq!(row[11], Value::Null);
    assert_eq!(result.stats.plan.as_deref(), Some("scan"));
    assert_eq!((result.stats.scanned, result.stats.truncated), (Some(3), true));
    assert_eq!(result.stats.elapsed, Some(Duration::from_micros(1500)));
    assert_eq!(result.request_id, Some(format!("{:032x}", 1)));
    assert_eq!(result.records().unwrap()[0].get("c4"), Some(&exact("1.50")));
}

#[test]
fn a_value_of_another_form_is_refused() {
    for (kind, value) in [
        ("int", "1"),
        ("int", "\"9223372036854775808\""),
        ("int", "\"+1\""),
        ("int", "\"1.0\""),
        ("link things", "\"0\""),
        ("float", "1e999"),
        ("float", "\"1\""),
        ("decimal", "1.5"),
        ("decimal", "\"1e5\""),
        ("decimal", "\"0.1234567891\""),
        ("bool", "1"),
        ("string", "1"),
        ("string", "\"\\ud800\""),
        ("date", "\"2023-02-29\""),
        ("timestamp", "\"yesterday\""),
        ("file", "{\"name\":\"a\",\"size\":-1}"),
    ] {
        assert_eq!(read(kind, value).unwrap_err().kind(), Kind::Protocol, "{kind} {value}");
    }
    assert!(matches!(read("a type of later", "[1,{\"a\":2}]"), Ok(Value::Json(_))));
}

#[test]
fn a_result_of_another_form_is_refused() {
    let good = row("\"int\"", "\"1\"");
    for (from, to) in [
        ("\"rows\":1", "\"rows\":2"),
        ("\"rows\":1", "\"rows\":-1"),
        ("\"rows\":1", "\"rows\":100001"),
        ("[[\"1\"]]", "[[\"1\",\"2\"]]"),
        ("[[\"1\"]]", "[[]]"),
        ("[\"int\"]", "[]"),
        ("\"truncated\":true,", ""),
        ("{\"columns\"", "[{\"columns\""),
        ("1500}}", "1500}} {}"),
        ("1500}}", "1500}"),
    ] {
        let text = good.replacen(from, to, 1);
        assert_ne!(text, good);
        let error = Server::with_json(text).client().query(&Query::new("things")).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{to}");
    }
}

#[test]
fn an_answer_can_have_131_levels() {
    // The values of a row are in 3 levels of the answer, and an unknown member is in 1.
    let lists = |count: usize| "[".repeat(count) + &"]".repeat(count);
    let objects = |count: usize| "{\"a\":".repeat(count) + "1" + &"}".repeat(count);
    let check = move || {
        for make in [&lists as &dyn Fn(usize) -> String, &objects] {
            for kind in ["json", "a type of later"] {
                let value = make(128);
                let Value::Json(json) = read(kind, &value).unwrap() else { panic!("no JSON") };
                assert_eq!(json.as_str(), value);
                assert_eq!(read(kind, &make(129)).unwrap_err().kind(), Kind::Protocol);
            }
            let write = |levels: usize| {
                let text = SAVED.replacen('{', &format!("{{\"new\":{},", make(levels)), 1);
                Server::with_json(text).client().write(&insert(), &WriteOptions::new())
            };
            assert_eq!(write(130).unwrap().change, Some(7));
            assert_eq!(write(131).unwrap_err().kind(), Kind::UnknownOutcome);
            // Many more levels must not end the program.
            assert_eq!(write(1_000_000).unwrap_err().kind(), Kind::UnknownOutcome);
        }
    };
    // This is the usual stack of a thread. A main thread often has more.
    std::thread::Builder::new().stack_size(2 << 20).spawn(check).unwrap().join().unwrap();
}

const FEWER: &str = "Ask for fewer rows, fields or entries.";

/// Checks the complete text, so that nothing of the answer can be in it.
fn check_too_large(error: &Error, start: &str, what: &str, limit: &str, end: &str) {
    assert_eq!(error.code(), Some("answer_too_large"), "{what}: {error}");
    let text = format!(
        "lobsterdb: {start}, code answer_too_large: the answer has too many {what} for this client (limit {limit}){}{end}",
        if end.is_empty() { "" } else { ". " }
    );
    assert_eq!(error.to_string(), text);
}

#[test]
fn a_result_over_a_limit_of_the_client_has_its_own_code() {
    let send = |columns: usize, rows: usize| {
        let (names, types) = (vec!["\"c\""; columns].join(","), vec!["\"int\""; columns].join(","));
        let text = format!(
            r#"{{"columns":[{names}],"types":[{types}],"rows":[],"stats":{{"rows":{rows},"truncated":false}}}}"#
        );
        let server = Server::with_json(text);
        let error = server.client().query(&Query::new("things")).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol);
        assert_eq!(server.requests().len(), 1, "the call is not repeated");
        error
    };
    for (columns, rows, what, limit) in [
        (1, 100_001, "rows", "100,000"),
        (41, 100_000, "values", "4,000,000"),
        (10_001, 1, "columns", "10,000"),
    ] {
        check_too_large(&send(columns, rows), "protocol: query", what, limit, FEWER);
    }
    // These are at the limits. The answer is wrong only because its rows are missing.
    for (columns, rows) in [(1, 100_000), (40, 100_000), (10_000, 1)] {
        assert_eq!(send(columns, rows).code(), None, "{columns} {rows}");
    }

    // The server has its own limit, and its code stays as it is.
    let server = Server::start(|request| Reply::error(request, 422, "result_too_large"));
    let error = server.client().query(&Query::new("things")).unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Request, Some("result_too_large")));
}

#[test]
fn too_many_entries_or_values_of_records_have_the_same_code() {
    let entry = r#"{"change":1,"at":"2026-01-31T09:00:00Z","records":1}"#;
    let history = |count: usize| {
        let text = format!(r#"{{"changes":[{}],"more":0}}"#, vec![entry; count].join(","));
        Server::with_json(text).client().history(&HistoryRequest::default())
    };
    assert_eq!(history(10_000).unwrap().changes.len(), 10_000);
    let error = history(10_001).unwrap_err();
    check_too_large(&error, "protocol: history", "entries", "10,000", FEWER);

    // Each record has 1000 values.
    let fields: Vec<String> = (0..1000).map(|n| format!("\"f{n}\":1")).collect();
    let record =
        format!(r#"{{"collection":"things","before":null,"after":{{{}}}}}"#, fields.join(","));
    let dry_run = |count: usize| {
        let records = vec![record.as_str(); count].join(",");
        let text = format!(r#"{{"dry_run":true,"records":[{records}],"more":0}}"#);
        Server::with_json(text).client().dry_run(&insert(), &WriteOptions::new())
    };
    assert_eq!(dry_run(1000).unwrap().records.len(), 1000);
    let error = dry_run(1001).unwrap_err();
    check_too_large(&error, "protocol: dry run", "values", "1,000,000", FEWER);
}

#[test]
fn an_answer_with_too_many_bytes_or_levels_has_the_same_code() {
    const LOOK: &str = "The write can be saved. Look at the data before you send it again.";
    let levels = format!("{{\"private\":{}{}}}", "[".repeat(131), "]".repeat(131));
    for (text, what, limit) in
        [(" ".repeat((17 << 20) + 1), "bytes", "17,825,792"), (levels, "levels", "131")]
    {
        let server = Server::with_json(text);
        let db = server.client();
        let error = db.query(&Query::new("things")).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol);
        check_too_large(&error, "protocol: query", what, limit, FEWER);
        let error = db.write(&insert(), &WriteOptions::new()).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome);
        check_too_large(&error, "unknown outcome: write", what, limit, LOOK);
        assert_eq!(server.requests().len(), 2, "no call is repeated");
    }

    let server = Server::start(|request| {
        Reply::new(request, 200, "application/octet-stream", vec![0; (25 << 20) + 1])
    });
    let error = server.client().download_file(&FilePlace::new("things", 1, "scan")).unwrap_err();
    check_too_large(&error, "protocol: download", "bytes", "26,214,400", "");
}

#[test]
fn a_name_that_is_there_twice_is_found_among_many() {
    let names: String = (0..100_000).map(|n| format!("\"n{n}\":[],")).collect();
    for (last, code) in [("other", None), ("n0", Some("repeated_name"))] {
        let text = SAVED.replacen('{', &format!("{{\"new\":{{{names}\"{last}\":1}},"), 1);
        let result = Server::with_json(text).client().write(&insert(), &WriteOptions::new());
        assert_eq!(result.as_ref().err().and_then(Error::code), code);
        assert_eq!(result.is_ok(), code.is_none());
    }
}

#[test]
fn a_name_that_is_there_twice_is_an_error() {
    // Only the JSON value of a user can have such a name.
    assert!(read("json", "{\"a\":1,\"a\":2}").is_ok());
    let good = row("\"int\"", "\"1\"");
    for (from, to) in [
        ("{\"columns\"", "{\"columns\":[],\"columns\""),
        // The names are compared after their escapes.
        ("{\"columns\"", "{\"c\\u006flumns\":[],\"columns\""),
        // The client does not know these names.
        ("{\"columns\"", "{\"new\":1,\"new\":2,\"columns\""),
        ("{\"columns\"", "{\"new\":{\"a\":[{\"b\":1,\"\\u0062\":2}]},\"columns\""),
        ("\"plan\":\"scan\"", "\"plan\":\"scan\",\"pl\\u0061n\":\"x\""),
    ] {
        let text = good.replacen(from, to, 1);
        assert_ne!(text, good);
        let error = Server::with_json(text).client().query(&Query::new("things")).unwrap_err();
        assert_eq!((error.kind(), error.code()), (Kind::Protocol, Some("repeated_name")), "{to}");
    }
    let file = read("file", r#"{"name":"a","n\u0061me":"b","size":1}"#).unwrap_err();
    assert_eq!(file.code(), Some("repeated_name"));
    let later = read("a type of later", r#"{"a":1,"a":2}"#).unwrap_err();
    assert_eq!(later.code(), Some("repeated_name"));

    for text in [
        r#"{"committed":true,"inserted_ids":[],"change":7,"change":8}"#,
        r#"{"committed":true,"inserted_ids":[],"change":7,"new":[{"a":1,"\u0061":1}]}"#,
        r#"{"committed":true,"inserted_ids":[],"change":7,"triggers":{"a":1,"a":2}}"#,
        r#"{"committed":true,"inserted_ids":["1"],"change":7,"defaults":[{"collection":"a","id":"1","id":"2","record":{}}]}"#,
        r#"{"committed":true,"inserted_ids":["1"],"change":7,"defaults":[{"collection":"a","id":"1","record":{"b":1,"b":2}}]}"#,
    ] {
        let server = Server::with_json(text);
        let error = server.client().write(&insert(), &WriteOptions::new()).unwrap_err();
        let expected = (Kind::UnknownOutcome, Some("repeated_name"));
        assert_eq!((error.kind(), error.code()), expected, "{text}");
        assert_eq!(server.requests().len(), 1);
    }
}

#[test]
fn a_name_that_is_not_a_text_has_its_own_code() {
    for member in [r#""\ud800":1"#, r#""new":[{"a\udc00":1,"a\udc00":2}]"#] {
        let add = |text: &str| text.replacen('{', &format!("{{{member},"), 1);
        let error =
            Server::with_json(add(EMPTY_QUERY)).client().query(&Query::new("things")).unwrap_err();
        assert_eq!(
            (error.kind(), error.code()),
            (Kind::Protocol, Some("invalid_text")),
            "{member}"
        );
        let server = Server::with_json(add(SAVED));
        let error = server.client().write(&insert(), &WriteOptions::new()).unwrap_err();
        let expected = (Kind::UnknownOutcome, Some("invalid_text"));
        assert_eq!((error.kind(), error.code()), expected, "{member}");
        assert_eq!(server.requests().len(), 1);
    }

    let refused = |text: &str| Json::parse(text).unwrap_err().to_string();
    assert!(refused(r#"{"\ud800":1}"#).contains("not a valid text"));
    assert!(refused(r#"{"a":1,"a":2}"#).contains("a name twice"));
}

#[test]
fn a_known_name_with_other_letters_is_an_error() {
    for name in ["Committed", "COMMITTED", "commi\\u0074Ted", "in\\u017Ferted_ids"] {
        let text = SAVED.replacen('{', &format!("{{\"{name}\":false,"), 1);
        let error =
            Server::with_json(text).client().write(&insert(), &WriteOptions::new()).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{name}");
    }
    let text = SAVED.replacen('{', r#"{"Unknown":1,"unknown":2,"#, 1);
    assert!(Server::with_json(text).client().write(&insert(), &WriteOptions::new()).is_ok());
}

#[test]
fn the_names_of_a_user_can_have_any_form() {
    let text = concat!(
        r#"{"dry_run":true,"types":{"Things":{"Id":"int","id":"string","code":"json"}},"#,
        r#""records":[{"collection":"Things","after":{"Id":"5","id":"x","code":{"a":1,"a":2}}},"#,
        r#"{"collection":"Things","id":"2","before":"purged"}],"more":0}"#,
    );
    let server = Server::with_json(text);
    let result = server.client().dry_run(&insert(), &WriteOptions::new()).unwrap();
    let [added, removed] = result.records.as_slice() else { panic!("there are not two records") };
    let record = added.after.record.as_ref().unwrap();
    assert_eq!((added.id, removed.id), (None, Some(2)));
    assert_eq!(record.get("Id"), Some(&Value::Int(5)));
    assert_eq!(record.get("id"), Some(&Value::from("x")));
    let Some(Value::Json(json)) = record.get("code") else { panic!("it is not JSON") };
    assert_eq!(json.as_str(), r#"{"a":1,"a":2}"#);
    assert!(removed.before.is_purged && removed.before.record.is_none());
}

#[test]
fn a_write_gives_the_defaults_of_the_server() {
    let text = concat!(
        r#"{"committed":true,"inserted_ids":["9"],"change":3,"defaults_complete":false,"#,
        r#""types":{"things":{"price":"decimal"}},"triggers":[{"n":1.10}],"#,
        r#""defaults":[{"collection":"things","id":"9","record":{"price":"0.30"}}]}"#,
    );
    let result = Server::with_json(text).client().write(&insert(), &WriteOptions::new()).unwrap();
    assert_eq!((result.inserted_ids.as_slice(), result.change), ([Some(9)].as_slice(), Some(3)));
    assert_eq!(result.defaults[0].id, 9);
    assert!(result.are_defaults_cut);
    assert_eq!(result.triggers.unwrap().as_str(), r#"[{"n":1.10}]"#);
    let price = result.defaults[0].record.get("price");
    assert_eq!(price, Some(&Value::Decimal("0.3".parse().unwrap())));
}

/// Texts that are never the id of a record.
const WRONG_IDS: [&str; 9] = [
    r#""00""#,
    r#""01""#,
    r#""-0""#,
    r#""-1""#,
    r#""+1""#,
    r#""""#,
    r#"" 1""#,
    "1",
    // One more than the largest one.
    r#""9223372036854775808""#,
];

#[test]
fn a_new_record_can_have_no_id() {
    let three = [insert(), insert(), insert()].concat();
    let write_with = |headers: &'static [&'static str], ids: &str, defaults: &str| {
        let text = format!(
            r#"{{"committed":true,"inserted_ids":["7",{ids},"9223372036854775807"],"change":3,"types":{{"things":{{"on":"link orders"}}}},"defaults":[{defaults}]}}"#
        );
        let server = Server::start(move |request| {
            let reply = Reply::json(request, text.clone());
            headers.iter().fold(reply, |reply, value| reply.with("Lobster-Replayed", value))
        });
        let result = server.client().write(&three, &WriteOptions::new());
        assert_eq!(server.requests().len(), 1);
        result
    };
    let write = |ids: &str, defaults: &str| write_with(&["yes"], ids, defaults);
    // The server can leave out the defaults of a new record.
    let last = r#"{"collection":"things","id":"9223372036854775807","record":{"id":"5","on":"6"}}"#;
    let saved = write(r#""0""#, last).unwrap();
    assert_eq!(saved.inserted_ids, [Some(7), None, Some(i64::MAX)]);
    let [defaults] = saved.defaults.as_slice() else { panic!("there is not one record") };
    assert_eq!(defaults.id, i64::MAX);
    assert_eq!(defaults.record.get("on"), Some(&Value::Int(6)));

    // Only the stored answer to an earlier request can have "0".
    let others: [&[&str]; 7] =
        [&[], &["yes", "yes"], &["yes", "no"], &["no"], &["Yes"], &["1"], &[""]];
    for headers in others {
        assert!(write_with(headers, r#""8""#, last).is_ok(), "{headers:?}");
        let error = write_with(headers, r#""0""#, last).unwrap_err();
        assert_eq!(error.kind(), Kind::UnknownOutcome, "{headers:?}");
    }

    // The answer is wrong, but the write was sent.
    for wrong in WRONG_IDS {
        assert_eq!(write(wrong, "").unwrap_err().kind(), Kind::UnknownOutcome, "{wrong}");
    }
    // Only the list of the new ids can have "0".
    for wrong in WRONG_IDS.into_iter().chain([r#""0""#]) {
        for right in [r#""9223372036854775807""#, r#""5""#, r#""6""#] {
            let error = write(r#""8""#, &last.replacen(right, wrong, 1)).unwrap_err();
            assert_eq!(error.kind(), Kind::UnknownOutcome, "{wrong} for {right}");
        }
    }
}

#[test]
fn a_wrong_id_in_the_answer_to_a_read_is_an_error() {
    let dry = concat!(
        r#"{"dry_run":true,"types":{"things":{"on":"link orders"}},"more":0,"#,
        r#""records":[{"collection":"things","id":"4","after":{"id":"5","on":"6"}}]}"#,
    );
    let history = concat!(
        r#"{"change":4,"at":"2026-01-02T03:04:05Z","records":1,"more":0,"#,
        r#""types":{"things":{"id":"int","on":"link orders"}},"#,
        r#""states":[{"collection":"things","id":"4","before":{"id":"5","on":"6"}}]}"#,
    );
    let ask = |name: &str, text: String| -> Result<(), Error> {
        let db = Server::with_json(text);
        let db = db.client();
        let part = HistoryRequest { change: Some(4), ..Default::default() };
        match name {
            "dry run" => db.dry_run(&insert(), &WriteOptions::new()).map(drop),
            "history" => db.history(&part).map(drop),
            _ => db.query(&Query::new("things")).map(drop),
        }
    };
    let query = row(r#""link orders""#, r#""5""#);
    for (name, text, ids) in [
        ("dry run", dry, &[r#""4""#, r#""5""#, r#""6""#][..]),
        ("history", history, &[r#""4""#, r#""5""#, r#""6""#][..]),
        ("query", query.as_str(), &[r#""5""#][..]),
    ] {
        ask(name, text.to_owned()).unwrap();
        for wrong in WRONG_IDS.into_iter().chain([r#""0""#]) {
            for right in ids {
                let error = ask(name, text.replacen(right, wrong, 1)).unwrap_err();
                assert_eq!(error.kind(), Kind::Protocol, "{name}: {wrong} for {right}");
            }
        }
    }

    // An integer of a result can be 0, also in a column with the name id.
    let text = row(r#""int""#, r#""0""#).replacen("\"c0\"", "\"id\"", 1);
    let result = Server::with_json(text).client().query(&Query::new("things")).unwrap();
    assert_eq!((result.columns[0].as_str(), &result.rows[0][0]), ("id", &Value::Int(0)));
}

#[test]
fn a_history_has_its_records() {
    let entry =
        r#""change":4,"at":"2026-01-02T03:04:05.000006Z","by":"ann","reason":"why","records":1"#;
    let one = format!(
        r#"{{"types":{{"things":{{"n":"int"}}}},"more":0,"changes":[{{{entry},"before":{{"n":"1"}},"after":"purged"}}]}}"#
    );
    let part =
        HistoryRequest { collection: Some("things".to_owned()), id: Some(5), ..Default::default() };
    let history = Server::with_json(one).client().history(&part).unwrap();
    let change = &history.changes[0];
    assert_eq!((change.change, change.undoes), (4, None));
    assert_eq!((change.by.as_deref(), change.reason.as_deref()), (Some("ann"), Some("why")));
    assert_eq!(change.at.to_string(), "2026-01-02T03:04:05.000006Z");
    assert_eq!(change.before.record.as_ref().unwrap().get("n"), Some(&Value::Int(1)));
    assert!(change.after.is_purged);

    let all = format!(
        r#"{{{entry},"more":3,"states":[{{"collection":"things","id":"5","after":{{"id":"5"}}}}]}}"#
    );
    let part = HistoryRequest { change: Some(4), ..Default::default() };
    let history = Server::with_json(all).client().history(&part).unwrap();
    assert_eq!((history.changes.len(), history.records[0].id, history.more), (1, Some(5), 3));
}

#[test]
fn a_member_that_the_server_leaves_out_is_none() {
    let query = r#"{"columns":[],"types":[],"rows":[],"stats":{"rows":0,"truncated":false}}"#;
    let stats = Server::with_json(query).client().query(&Query::new("things")).unwrap().stats;
    assert_eq!((stats.plan, stats.scanned, stats.elapsed), (None, None, None));

    let server = Server::with_json(r#"{"committed":true,"inserted_ids":[]}"#);
    let db = server.client();
    assert_eq!(db.write(&insert(), &WriteOptions::new()).unwrap().change, None);
    let place = FilePlace::new("things", 1, "scan");
    assert_eq!(db.upload_file(&place, &NewFile::new("a.txt", "")).unwrap(), None);

    let entry = r#""change":4,"at":"2026-01-02T03:04:05Z","records":1"#;
    let list = format!(r#"{{"changes":[{{{entry}}}],"more":0}}"#);
    let history = Server::with_json(&*list).client().history(&HistoryRequest::default()).unwrap();
    let change = &history.changes[0];
    assert_eq!((&change.by, &change.reason, change.undoes), (&None, &None, None));

    // A member that must be there, and one of another type, are errors and not 0.
    for (from, to) in [
        (r#","more":0"#, ""),
        (r#","records":1"#, ""),
        (r#""records":1"#, r#""records":1,"by":1"#),
        (r#""records":1"#, r#""records":1,"undoes":"1""#),
    ] {
        let text = list.replacen(from, to, 1);
        assert_ne!(text, list);
        let result = Server::with_json(text).client().history(&HistoryRequest::default());
        assert_eq!(result.unwrap_err().kind(), Kind::Protocol, "{from} {to}");
    }
}

#[test]
fn wrong_input_is_not_sent() {
    let server = Server::with_json(SAVED);
    let db = server.client();
    let place = FilePlace::new("things", 1, "scan");
    let mut wrong_type = NewFile::new("a.txt", "");
    wrong_type.media_type = Some("text/plain\r\nX: y".to_owned());
    let mut no_type = NewFile::new("a.txt", "");
    no_type.media_type = Some(String::new());
    let large = NewFile::new("a.txt", vec![0; (25 << 20) + 1]);
    for error in [
        db.query(&Query::new("things").param("a", f64::NAN)).unwrap_err(),
        db.write(&[Change::delete("things", 0)], &WriteOptions::new()).unwrap_err(),
        db.upload_file(&place, &wrong_type).unwrap_err(),
        db.upload_file(&place, &no_type).unwrap_err(),
        db.upload_file(&place, &large).unwrap_err(),
        db.upload_file(&place, &NewFile::new("../a", "")).unwrap_err(),
        db.download_file(&FilePlace::new("things", 0, "scan")).unwrap_err(),
    ] {
        assert_eq!((error.kind(), error.op(), error.status()), (Kind::Request, None, None));
    }
    assert_eq!(server.connections(), 0);
}
