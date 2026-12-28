//! The content of a website with a real server. As `server.rs`, these tests need `HONK_BIN`.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use std::collections::HashSet;
use std::process::Command;

use common::real::RealServer;
use honkdb::website::{
    AddBlocks, AddDocument, Added, Changed, Defined, DeleteBlock, DeleteDocument, DeleteSettings,
    DeleteType, EraseVersion, GoBack, MoveBlock, MoveDocument, NewBlock, Place, Publish, Published,
    RestoreDocument, Restored, SetBlock, SetSettings, SetType, create_content,
};
use honkdb::{Change, Client, Json, Kind, Record, Value, WriteOptions};
use serde_json::{Value as Read, json as object};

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

fn one<T: for<'a> TryFrom<&'a Json, Error = honkdb::Error>>(db: &Client, change: Change) -> T {
    let saved = db.write(&[change], &none()).unwrap().content.unwrap();
    assert_eq!(saved.len(), 1);
    T::try_from(&saved[0]).unwrap()
}

fn plan(db: &Client, publish: &Publish) -> Published {
    let tried = db.dry_run(&[publish.clone().into()], &none()).unwrap().content.unwrap();
    Published::try_from(&tried[0]).unwrap()
}

fn go_live(db: &Client, publish: Publish) -> i64 {
    let hash = plan(db, &publish).sha256;
    one::<Published>(db, publish.sha256(hash).into()).version.unwrap()
}

#[test]
#[ignore = "needs HONK_BIN with the second version of the content of a website"]
fn the_types_of_the_website_work() {
    let server = RealServer::start("new");
    let db = server.client("admin");
    let error = db.content("documents", &Record::new()).unwrap_err();
    assert_eq!((error.status(), error.code()), (Some(404), Some("no_content")));
    db.write(&[create_content()], &none()).unwrap();
    let error = db.write(&[create_content()], &none()).unwrap_err();
    assert_eq!((error.kind(), error.code()), (Kind::Request, Some("content_exists")));

    let spacing = object!([{"name": "space", "type": "number"}]);
    let shared: Defined = one(&db, SetSettings::new("spacing", spacing).into());
    let page: Defined = one(&db, SetType::new("page", json(PAGE)).into());
    assert!(shared.changed && page.changed);
    let text = object!({
        "use": ["spacing"],
        "settings": [
            {"name": "text", "type": "text"},
            {"name": "next", "type": "document"},
            {"name": "button", "type": "group", "items": [{"name": "label", "type": "text"}]}
        ],
        "template": [{"tag": "p", "children": [{"value": "text"}]}]
    });
    let text: Defined = one(&db, SetType::new("text", text).into());

    // The first page links to the second one, which has no id yet.
    let about = NewBlock::new("page").setting("title", "About");
    let hello = NewBlock::new("text").named("hello").settings(object!({
        "text": "Hello", "space": 1.5, "next": "about", "button": {"label": "More"}
    }));
    let index = NewBlock::new("page").setting("title", "Home").slot("main", [hello]);
    let changes = [
        AddDocument::new("about", about).named("about").into(),
        AddDocument::new("index", index).into(),
    ];
    let made = db.write(&changes, &none()).unwrap().content.unwrap();
    let [about, index] = [&made[0], &made[1]].map(|entry| Added::try_from(entry).unwrap());
    assert_eq!((about.blocks.len(), index.blocks.len()), (1, 2));
    let hello = index.names["hello"];
    assert_eq!(index.blocks[1], hello);
    let block = ask(&db, "block", Record::from([("block", hello.into())]));
    assert_eq!(block["settings"]["button"]["label"], "More");
    assert_eq!(block["settings"]["next"], about.document);

    let both = [index.document, about.document];
    let first = plan(&db, &Publish::new(None).documents(both));
    assert_eq!((first.version, first.changes.len()), (None, 2));
    assert!(first.changes.iter().all(|page| page.change == "new"));
    let first = go_live(&db, Publish::new(None).documents(both).label("first"));

    let set = SetBlock::new(hello, object!({"text": "Bye", "next": null})).seen(index.revision);
    let set: Changed = one(&db, set.into());
    assert_eq!((set.block, set.document), (Some(hello), None));
    let more = AddBlocks::new(Place::after(hello), [NewBlock::new("text"), NewBlock::new("text")]);
    let more: Added = one(&db, more.into());
    assert_eq!((more.document, more.blocks.len()), (index.document, 2));
    let seen = |block: i64| {
        let block = ask(&db, "block", Record::from([("block", block.into())]));
        block["revision"].as_i64().unwrap()
    };
    let last = more.blocks[1];
    let moved = MoveBlock::new(last, Place::before(hello)).seen(seen(last));
    assert_eq!(one::<Changed>(&db, moved.into()).block, Some(last));
    let gone = DeleteBlock::new(last).seen(seen(last));
    assert_eq!(one::<Changed>(&db, gone.into()).block, Some(last));

    let leave = Publish::new(Some(first)).documents([index.document]).remove([about.document]);
    let changes = plan(&db, &leave).changes;
    let removed = changes.iter().find(|page| page.document == about.document).unwrap();
    assert_eq!((removed.change.as_str(), &removed.still_in), ("removed", &vec![first]));
    let second = go_live(&db, leave);

    let moved = MoveDocument::new(about.document, "team", about.revision);
    let moved: Changed = one(&db, moved.into());
    assert_eq!(moved.document, Some(about.document));
    let gone: Changed = one(&db, DeleteDocument::new(about.document, moved.revision).into());
    assert!(gone.revision > moved.revision);
    let document = ask(&db, "outline", Record::from([("path", "index".into())]));
    let back =
        RestoreDocument::new(index.document, first).seen(document["revision"].as_i64().unwrap());
    let back: Restored = one(&db, back.into());
    assert_eq!(back.deleted_documents, [about.document]);
    let back: Restored = one(&db, RestoreDocument::new(about.document, first).into());
    assert!(back.media_ids.is_empty() && back.deleted_documents.is_empty());

    assert_eq!(one::<Published>(&db, GoBack::new(first, second).into()).version, Some(first));
    db.write(&[EraseVersion::new(second).into()], &none()).unwrap();

    let error = db.write(&[DeleteType::new("text", text.sha256).into()], &none()).unwrap_err();
    assert_eq!(error.kind(), Kind::Request);
    let error = db.write(&[DeleteSettings::new("spacing", shared.sha256.as_str()).into()], &none());
    assert_eq!(error.unwrap_err().kind(), Kind::Request);
    let spacing = object!([{"name": "space", "type": "number"}, {"name": "more", "type": "text"}]);
    let change = SetSettings::new("spacing", spacing).expected(shared.sha256);
    let shared: Defined = one(&db, change.into());
    assert_eq!((shared.types.len(), &shared.types[0].name[..]), (1, "text"));
    assert!(shared.types[0].changed);
    let free: Defined =
        one(&db, SetSettings::new("free", object!([{"name": "a", "type": "text"}])).into());
    db.write(&[DeleteSettings::new("free", free.sha256).into()], &none()).unwrap();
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
        ("draft", "a page with 2 blocks\n"),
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
