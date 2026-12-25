//! The hash of a file: in a query, in a download, and as the expected file of an upload.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::{CHECK, EMPTY_QUERY, Reply, Request, SAVED, Server};
use lobsterdb::{
    Change, Client, Error, ExpectedFile, FileHash, FileInfo, FilePlace, Kind, NewFile, Query,
    Record, Value, WriteOptions,
};

const HASH: &str = "Lobster-File-Sha256";
const EXPECTED: &str = "Lobster-File-Expected";
/// The hash of `abc`, from FIPS 180-2.
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
/// The hash of an empty file.
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn place() -> FilePlace {
    FilePlace::new("things", 1, "scan")
}

fn hash(text: &str) -> FileHash {
    text.parse().unwrap()
}

/// The answer to a download, without a hash.
fn file(request: &Request, content: &str) -> Reply {
    Reply::new(request, 200, "application/octet-stream", content)
        .with("Content-Disposition", "attachment; filename*=UTF-8''secret-name.txt")
}

/// Fails when the text of an error has a hash, or a part of one.
fn assert_hides(error: &Error) {
    let shown = format!("{error} {error:?} {error:#?}").to_lowercase();
    for hidden in [&ABC[..8], &EMPTY[..8], "secret", "private"] {
        assert!(!shown.contains(hidden), "{shown}");
    }
}

/// Each text that is not the hash of a file.
fn wrong_hashes() -> Vec<String> {
    vec![
        String::new(),
        ABC.to_uppercase(),
        ABC[1..].to_owned(),
        format!("{ABC}0"),
        format!("{}g", &ABC[1..]),
        format!("sha256:{ABC}"),
        format!("{ABC}, {ABC}"),
        "null".to_owned(),
        // It has 64 bytes, but not 64 characters.
        "é".repeat(32),
    ]
}

#[test]
fn a_hash_has_one_form() {
    assert_eq!(FileHash::of(b"abc").as_str(), ABC);
    assert_eq!(FileHash::of(b"").as_str(), EMPTY);
    assert_eq!(hash(ABC), FileHash::of(b"abc"));
    for wrong in wrong_hashes().into_iter().chain([format!(" {ABC}"), format!("{ABC}\n")]) {
        let error = wrong.parse::<FileHash>().unwrap_err();
        assert_eq!(error.kind(), Kind::Request, "{wrong}");
        assert_hides(&error);
    }
    let shown = format!("{:?} {:?}", hash(ABC), ExpectedFile::Hash(hash(ABC)));
    assert_eq!(shown, "FileHash Hash(FileHash)");
}

#[test]
fn a_download_has_the_hash_of_its_content() {
    for (content, sum) in [("abc", ABC), ("", EMPTY)] {
        let server = Server::start(move |request| file(request, content).with(HASH, sum));
        let db = server.client();
        for _ in 0..2 {
            let file = db.download_file(&place()).unwrap();
            assert_eq!(file.content, content.as_bytes());
            assert_eq!(file.sha256.as_ref().map(FileHash::as_str), Some(sum));
            assert!(!format!("{file:?}").contains(&sum[..8]));
        }
        assert_eq!(server.connections(), 1, "the new header does not end the connection");
    }
}

#[test]
fn an_older_server_sends_no_hash() {
    let server = Server::start(|request| file(request, "abc"));
    let file = server.client().download_file(&place()).unwrap();
    assert_eq!((file.content.as_slice(), file.sha256), (b"abc".as_slice(), None));
}

#[test]
fn a_content_with_another_hash_is_an_error() {
    let cases = [
        ("a changed byte", "abd", ABC),
        ("a byte less", "ab", ABC),
        ("a byte more", "abcd", ABC),
        ("a wrong hash", "abc", EMPTY),
        ("an empty file with a wrong hash", "", ABC),
    ];
    for (way, content, sum) in cases {
        let server = Server::start(move |request| file(request, content).with(HASH, sum));
        let db = server.client();
        for count in 1..=2 {
            let error = db.download_file(&place()).unwrap_err();
            let seen = (error.kind(), error.code());
            assert_eq!(seen, (Kind::Protocol, Some("file_hash_mismatch")), "{way}: {error}");
            assert_eq!(error.op(), Some("download"));
            assert_hides(&error);
            assert_eq!(server.requests().len(), count, "{way}: it is not repeated");
            assert_eq!(server.connections(), count, "{way}: the connection is not used again");
        }
    }
}

#[test]
fn a_cut_download_is_a_lost_answer() {
    let server = Server::start(|request| {
        let bytes = file(request, "abc").with(HASH, ABC).bytes();
        Reply::raw(request, &bytes[..bytes.len() - 1])
    });
    let error = server.client().download_file(&place()).unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Connection, None));
    assert_eq!(server.requests().len(), 3, "a read is repeated");
    assert_hides(&error);
}

#[test]
fn a_wrong_header_does_not_mean_that_there_is_no_hash() {
    let mut ways: Vec<Vec<String>> = wrong_hashes().into_iter().map(|text| vec![text]).collect();
    // Two of them are wrong, also when they are the same.
    ways.push(vec![ABC.to_owned(), ABC.to_owned()]);
    ways.push(vec![ABC.to_owned(), EMPTY.to_owned()]);
    ways.push(vec![ABC.to_owned(), String::new()]);
    for values in ways {
        let sent = values.clone();
        let server = Server::start(move |request| {
            sent.iter().fold(file(request, "abc"), |reply, value| reply.with(HASH, value))
        });
        let error = server.client().download_file(&place()).unwrap_err();
        assert_eq!((error.kind(), error.code()), (Kind::Protocol, None), "{values:?}: {error}");
        assert_hides(&error);
    }
}

#[test]
fn the_hash_of_an_unchecked_answer_is_not_used() {
    let server = Server::start(|request| file(request, "abd").with(HASH, ABC).without(CHECK));
    let error = server.client().download_file(&place()).unwrap_err();
    assert_eq!(error.code(), Some("request_check_failed"));
}

/// Reads a file from the answer to a query. `member` is the last member of the file.
fn read(member: &str) -> Result<FileInfo, Error> {
    let value = format!(r#"{{"name":"secret.txt","type":"text/plain","size":3{member}}}"#);
    let body = EMPTY_QUERY
        .replace(r#""columns":[]"#, r#""columns":["scan"]"#)
        .replace(r#""types":[]"#, r#""types":["file"]"#)
        .replace(r#""rows":[]"#, &format!(r#""rows":[[{value}]]"#))
        .replace(r#""rows":0"#, r#""rows":1"#);
    let mut result = Server::with_json(body).client().query(&Query::new("things"))?;
    let shown = format!("{result:?} {:?}", result.rows[0][0]);
    assert!(!shown.contains(&ABC[..8]) && !shown.contains("secret"), "{shown}");
    let Value::File(file) = result.rows.remove(0).remove(0) else { panic!("it is not a file") };
    Ok(file)
}

#[test]
fn a_file_in_a_result_has_its_hash() {
    let file = read(&format!(r#","sha256":"{ABC}""#)).unwrap();
    assert_eq!((file.size, file.sha256.as_ref().map(FileHash::as_str)), (3, Some(ABC)));
    assert_eq!(format!("{file:?}"), "FileInfo(3 bytes)");
    // An older server does not send it.
    for member in ["", r#","sha256":null"#] {
        assert_eq!(read(member).unwrap().sha256, None);
    }
    let texts = wrong_hashes().into_iter().map(|text| format!("\"{text}\""));
    for wrong in texts.chain(["1".to_owned(), "true".to_owned(), format!("[\"{ABC}\"]")]) {
        let error = read(&format!(r#","sha256":{wrong}"#)).unwrap_err();
        assert_eq!(error.kind(), Kind::Protocol, "{wrong}");
        assert_hides(&error);
    }
    let twice = format!(r#","sha256":"{ABC}","sha256":"{ABC}""#);
    assert_eq!(read(&twice).unwrap_err().code(), Some("repeated_name"));
}

fn upload(db: &Client, expected: &ExpectedFile) -> Result<Option<i64>, Error> {
    db.upload_file_expecting(&place(), &NewFile::new("a.txt", "new"), expected)
}

#[test]
fn the_two_parts_of_a_comparison_go_together() {
    const PATH: &str = "/v1/file?collection=things&field=scan&id=1";
    let server = Server::with_json(SAVED);
    let db = server.client();
    assert_eq!(upload(&db, &ExpectedFile::Hash(hash(ABC))).unwrap(), Some(7));
    assert_eq!(upload(&db, &ExpectedFile::NoFile).unwrap(), Some(7));
    // Without a comparison, the request is the same as before.
    assert_eq!(db.upload_file(&place(), &NewFile::new("a.txt", "new")).unwrap(), Some(7));
    let expected = [
        (format!("{PATH}&expected=sha256"), Some(ABC)),
        (format!("{PATH}&expected=null"), None),
        (PATH.to_owned(), None),
    ];
    let requests = server.requests();
    assert_eq!(requests.len(), expected.len());
    for (request, (path, header)) in requests.iter().zip(expected) {
        assert_eq!((request.method.as_str(), &request.path), ("PUT", &path));
        assert_eq!(request.header(EXPECTED), header, "{path}");
        assert_eq!(request.header("Lobster-File-Name"), Some("a.txt"));
        assert_eq!(request.text(), "new");
    }

    let reads = Server::start(|request| file(request, "abc"));
    reads.client().download_file(&place()).unwrap();
    let request = &reads.requests()[0];
    assert_eq!((request.path.as_str(), request.header(EXPECTED)), (PATH, None));
}

#[test]
fn an_upload_with_a_comparison_is_sent_one_time() {
    type Lose = fn(&Request) -> Reply;
    let ways: [(&str, Lose); 6] = [
        ("no answer", Reply::nothing),
        ("a cut answer", |request| {
            let bytes = Reply::json(request, SAVED).bytes();
            Reply::raw(request, &bytes[..bytes.len() - 1])
        }),
        ("a cut error", |request| {
            let bytes = Reply::error(request, 409, "record_changed").bytes();
            Reply::raw(request, &bytes[..bytes.len() - 1])
        }),
        ("no check", |request| Reply::error(request, 409, "record_changed").without(CHECK)),
        ("a failure", |request| Reply::error(request, 500, "internal")),
        ("a code of a newer server", |request| Reply::error(request, 409, "a_code_of_later")),
    ];
    for (way, lose) in ways {
        for expected in [ExpectedFile::Hash(hash(ABC)), ExpectedFile::NoFile] {
            let server = Server::start(lose);
            let error = upload(&server.client(), &expected).unwrap_err();
            assert_eq!(error.kind(), Kind::UnknownOutcome, "{way}: {error}");
            assert_eq!(server.requests().len(), 1, "{way}");
            assert_hides(&error);
        }
    }
}

#[test]
fn another_file_is_a_certain_refusal() {
    let server = Server::start(|request| Reply::error(request, 409, "record_changed"));
    for expected in [ExpectedFile::Hash(hash(ABC)), ExpectedFile::NoFile] {
        let error = upload(&server.client(), &expected).unwrap_err();
        assert_eq!((error.kind(), error.status()), (Kind::RecordChanged, Some(409)));
        assert_eq!((error.code(), error.op()), (Some("record_changed"), Some("upload")));
        assert_eq!((error.server_message(), error.server_hint()), (None, None));
        assert_hides(&error);
    }
    assert_eq!(server.requests().len(), 2, "nothing is sent again");
}

#[test]
fn a_change_can_expect_a_file() {
    let server = Server::with_json(SAVED);
    let no_scan = || Record::from([("scan", Value::Null)]);
    let changes = [
        Change::update("things", 1, no_scan()).expected(Record::from([("scan", hash(ABC).into())])),
        Change::delete("things", 2).expected(no_scan()),
    ];
    server.client().write(&changes, &WriteOptions::new()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&server.requests()[0].body).unwrap();
    assert_eq!(body["changes"][0]["expected"], serde_json::json!({ "scan": ABC }));
    assert_eq!(body["changes"][1]["expected"], serde_json::json!({ "scan": null }));
    assert!(!format!("{changes:?}").contains(&ABC[..8]));
}
