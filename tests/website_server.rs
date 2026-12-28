//! The content of a website with a real server. As `server.rs`, these tests need `HONK_BIN`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::HashSet;
use std::process::Command;

use common::real::RealServer;
use honkdb::{Change, Client, Json, Kind, Record, Value, WriteOptions};
use serde_json::Value as Read;

const PAGE: &str = concat!(
    r#"{"document":true,"slots":[{"name":"main"}],"settings":[{"name":"title","type":"text"}],"#,
    r#""head":{"title":"title","lang":"en"},"template":[{"slot":"main"}]}"#,
);
const TEXT: &str = concat!(
    r#"{"settings":[{"name":"text","type":"text"}],"#,
    r#""template":[{"tag":"p","children":[{"value":"text"}]}]}"#,
);

fn none() -> WriteOptions {
    WriteOptions::new()
}

fn json(text: &str) -> Value {
    Json::parse(text).unwrap().into()
}

fn read(json: &Json) -> Read {
    serde_json::from_str(json.as_str()).unwrap()
}

fn write(db: &Client, changes: &[Change]) -> Vec<Read> {
    db.write(changes, &none()).unwrap().content.unwrap().iter().map(read).collect()
}

fn ask(db: &Client, question: &str, members: Record) -> Read {
    read(&db.content(question, &members).unwrap().answer)
}

fn types() -> [Change; 2] {
    let set = |name: &str, definition: &str, members: &[(&str, Value)]| {
        let mut args = Record::from([("name", name.into()), ("definition", json(definition))]);
        for (name, value) in members {
            args.insert(*name, value.clone());
        }
        Change::operation("set_type", args)
    };
    [set("page", PAGE, &[]), set("text", TEXT, &[("expected", Value::Null)])]
}

fn page(path: &str, text: &str) -> Change {
    let block = format!(
        r#"{{"type":"page","settings":{{"title":"{path}"}},"slots":{{"main":[{{"type":"text",
        "as":"{path}","settings":{{"text":"{text}"}}}}]}}}}"#
    );
    Change::operation("add_document", [("path", path.into()), ("block", json(&block))])
}

fn set_block(block: i64, seen: i64, name: &str, text: &str) -> Change {
    let settings = Record::from([(name, text.into())]);
    let args = [("block", block.into()), ("seen", seen.into()), ("settings", settings.into())];
    Change::operation("set_block", args)
}

fn publish(documents: &[i64], hash: Option<&str>) -> Change {
    let mut args =
        Record::from([("documents", documents.to_vec().into()), ("expected", Value::Null)]);
    if let Some(hash) = hash {
        args.insert("sha256", hash);
    }
    Change::operation("publish", args)
}

fn hash_of(db: &Client, documents: &[i64]) -> String {
    let tried = db.dry_run(&[publish(documents, None)], &none()).unwrap().content.unwrap();
    read(&tried[0])["sha256"].as_str().unwrap().to_owned()
}

#[test]
#[ignore = "needs HONK_BIN with the content of a website"]
fn a_website_from_its_types_to_its_pages() {
    let server = RealServer::start("new");
    let (admin, writer) = (server.client("admin"), server.client("write"));
    let reader = server.client("read");
    assert_eq!(admin.content("documents", &Record::new()).unwrap_err().kind(), Kind::Request);
    write(&admin, &[Change::operation("create_content", Record::new())]);
    let made =
        write(&admin, &[&types()[..], &[page("index", "Hello"), page("about", "Us")]].concat());
    let block = made[2]["names"]["index"].as_i64().unwrap();
    let outline = ask(&writer, "outline", Record::from([("path", "index".into())]));
    assert!(outline["outline"].as_str().unwrap().contains("Hello"));
    let seen = outline["revision"].as_i64().unwrap();
    write(&writer, &[set_block(block, seen, "text", "Hi & bye")]);
    let old = writer.write(&[set_block(block, seen, "text", "Lost")], &none()).unwrap_err();
    assert_eq!(old.kind(), Kind::RecordChanged);
    let unpublished = reader.content("pages", &Record::new()).unwrap_err();
    assert_eq!(unpublished.code(), Some("record_not_found"));

    let documents = [&made[2], &made[3]].map(|one| one["document"].as_i64().unwrap());
    let ready = [publish(&documents, Some(&hash_of(&writer, &documents)))];
    assert_eq!(writer.write(&ready, &none()).unwrap_err().kind(), Kind::Auth);
    let done = write(&admin, &ready);
    let pages = reader.content("pages", &Record::new()).unwrap();
    assert!(pages.next.is_none());
    let pages = read(&pages.answer);
    assert_eq!(pages["version"], done[0]["version"]);
    assert_eq!(pages["pages"][1]["path"], "index");
    assert!(pages["pages"][1]["html"].as_str().unwrap().contains("<p>Hi &amp; bye</p>"));
    for (question, members) in
        [("nothing", Record::new()), ("pages", Record::from([("paht", "index".into())]))]
    {
        assert_eq!(reader.content(question, &members).unwrap_err().status(), Some(400));
    }

    // The server gives at most 20 blocks that have the words.
    let many: Vec<Change> = (0..45).map(|n| page(&format!("page{n}"), "same words")).collect();
    write(&admin, &many);
    let (mut sizes, mut blocks, mut members) = (Vec::new(), HashSet::new(), Record::new());
    loop {
        members.insert("words", "same words");
        let part = reader.content("find", &members).unwrap();
        let answer = read(&part.answer);
        let found = answer["blocks"].as_array().unwrap();
        sizes.push(found.len());
        blocks.extend(found.iter().map(|block| block["block"].as_i64().unwrap()));
        let Some(next) = part.next else { break };
        members = next;
    }
    assert_eq!((sizes, blocks.len()), (vec![20, 20, 5], 45));
}

#[test]
#[ignore = "needs HONK_BIN with the content of a website and notes about a record"]
fn the_examples_of_the_website_and_of_a_note_work() {
    let server = RealServer::start("demo");
    let token = server.token("admin");
    let admin = Client::new(&server.url(), &token).unwrap();
    let create = ["create_content", "create_memory"].map(|op| Change::operation(op, Record::new()));
    let pages = [page("index", "Hello"), page("about", "Us")];
    write(&admin, &[&create[..], &types()[..], &pages[..]].concat());
    write(&admin, &[publish(&[1, 2], Some(&hash_of(&admin, &[1, 2])))]);
    let draft = ask(&admin, "draft", Record::from([("document", 1.into())]));
    let block = draft["blocks"][0]["id"].as_i64().unwrap();
    write(&admin, &[set_block(block, 1, "title", "Home")]);

    let program = std::env::current_exe().unwrap();
    let mut folders = program.ancestors().map(|folder| folder.join("examples"));
    let folder = folders.find(|folder| folder.join("pages").is_file()).unwrap();
    for (name, expected) in [
        ("pages", "/about true\n/ true\n"),
        ("publish", "index changed\nversion 2\n"),
        (
            "memory_record",
            concat!(
                "Pays each invoice after the first reminder. [\"orders/1\"]\norders/1 start\n",
                "customers/1029 data\na note about\n",
            ),
        ),
    ] {
        let mut command = Command::new(folder.join(name));
        command.env_clear().env("HONK_URL", server.url()).env("HONK_TOKEN", &token);
        let output = command.output().unwrap();
        assert!(output.status.success(), "{name}: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected, "{name}");
    }
}
