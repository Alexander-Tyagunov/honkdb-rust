//! Other names for fields and collections with a real server. As `server.rs`, these tests need `HONK_BIN`, and a
//! server that has `rename_field` in `schema_changes`. `write_keys_server.rs` has the tests with lost answers.
#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod common;

use common::real::RealServer;
use honkdb::{
    Change, Client, Error, HistoryRequest, Kind, Query, Record, Value, WriteOptions, WriteResult,
};

fn field(name: &str) -> Record {
    Record::from([("name", name.into()), ("type", "string".into())])
}

fn create(name: &str) -> Change {
    Change::operation(
        "create_collection",
        [("collection", name.into()), ("fields", vec![field("phone"), field("mail")].into())],
    )
}

fn write(db: &Client, change: Change) -> Result<WriteResult, Error> {
    db.write(&[change], &WriteOptions::new())
}

/// The status and the code of a write that saves nothing.
fn refusal(db: &Client, change: Change) -> (Option<u16>, String) {
    let error = write(db, change).unwrap_err();
    assert!([Kind::Request, Kind::Auth].contains(&error.kind()), "{error}");
    (error.status(), error.code().unwrap().to_owned())
}

/// A server with one customer, and clients with the roles `admin` and `write`.
fn start(more: &[Change]) -> (RealServer, Client, Client) {
    let server = RealServer::start("new");
    let (admin, writer) = (server.client("admin"), server.client("write"));
    let anna = Record::from([("phone", "1".into()), ("mail", "a".into())]);
    let setup = [&[create("customers"), Change::insert("customers", anna)], more].concat();
    admin.write(&setup, &WriteOptions::new()).unwrap();
    (server, admin, writer)
}

fn code(error: &Error) -> &str {
    error.code().unwrap_or_default()
}

#[test]
#[ignore = "needs HONK_BIN"]
fn a_new_name_keeps_the_records() {
    let (_server, admin, writer) = start(&[]);
    let changes = writer.info().unwrap().schema_changes;
    for name in ["rename_field", "rename_collection"] {
        assert!(changes.iter().any(|other| other == name), "{name}");
    }
    let rename = [
        Change::rename_field("customers", "phone", "mobile"),
        Change::rename_collection("customers", "clients"),
    ];
    let plan = writer.dry_run(&rename, &WriteOptions::new()).unwrap();
    assert!(plan.other.is_empty(), "{plan:?}");
    assert!(plan.outside.is_some() && plan.older_versions.is_some() && plan.reuse_risk.is_none());
    let old = Query::new("customers | select phone");
    writer.query(&old).unwrap();

    let saved = writer.write(&rename, &WriteOptions::new()).unwrap();
    assert!(saved.other.is_empty(), "{saved:?}");
    let shown: Vec<_> = saved
        .renamed
        .as_deref()
        .unwrap()
        .iter()
        .map(|one| {
            assert_eq!(
                (&one.rules, &one.roles_not_changed),
                (&None, &None),
                "only an admin gets names"
            );
            (one.collection.as_str(), one.field.as_deref(), one.to.as_str())
        })
        .collect();
    assert_eq!(shown, [("customers", Some("phone"), "mobile"), ("customers", None, "clients")]);
    assert_eq!(code(&writer.query(&old).unwrap_err()), "unknown_name");
    let rows = writer.query(&Query::new("clients | select mobile")).unwrap().rows;
    assert_eq!(rows, [[Value::from("1")]]);

    // Only the first rename in a file has the text about older versions.
    let next = [Change::rename_field("clients", "mail", "email")];
    let plan = writer.dry_run(&next, &WriteOptions::new()).unwrap();
    assert!(plan.outside.is_some() && plan.older_versions.is_none());

    let last = |db: &Client| {
        let part = HistoryRequest { limit: Some(1), ..HistoryRequest::default() };
        db.history(&part).unwrap().changes.remove(0)
    };
    assert_eq!(last(&admin).renamed.unwrap().len(), 2);
    let entry = last(&writer);
    assert_eq!((entry.renamed, entry.is_schema), (None, true));
}

#[test]
#[ignore = "needs HONK_BIN"]
fn only_the_owner_can_use_an_old_name_again() {
    let (_server, admin, writer) = start(&[]);
    let back = || Change::rename_field("customers", "mobile", "phone");
    write(&writer, Change::rename_field("customers", "phone", "mobile")).unwrap();
    let mail = || Change::rename_field("customers", "mail", "phone");
    let add = || Change::add_fields("customers", vec![field("phone")]);
    for db in [&admin, &writer] {
        for change in [mail(), add()] {
            assert_eq!(refusal(db, change), (Some(409), "name_retired".to_owned()));
        }
    }
    for change in [mail(), add()] {
        let seen = refusal(&writer, change.reuse_names(["phone"]));
        assert_eq!(seen, (Some(403), "owner_only".to_owned()));
    }
    let same = refusal(&writer, Change::rename_field("customers", "mobile", "mobile"));
    assert_eq!(same, (Some(400), "same_name".to_owned()));

    // A field can always have its own old name again.
    write(&writer, back()).unwrap();
    write(&writer, Change::rename_field("customers", "phone", "mobile")).unwrap();
    let add = [add().reuse_names(["phone"])];
    let plan = admin.dry_run(&add, &WriteOptions::new()).unwrap();
    assert!(plan.reuse_risk.is_some() && plan.other.is_empty(), "{plan:?}");
    assert_eq!(plan.added_fields.unwrap().len(), 1);
    admin.write(&add, &WriteOptions::new()).unwrap();
    let rows = admin.query(&Query::new("customers | select phone, mobile")).unwrap().rows;
    assert_eq!(rows, [[Value::Null, "1".into()]]);

    write(&admin, create("others")).unwrap();
    write(&admin, Change::rename_collection("others", "rest")).unwrap();
    assert_eq!(refusal(&admin, create("others")).1, "name_retired");
    write(&admin, create("others").reuse_names(["others"])).unwrap();
}

#[test]
#[ignore = "needs HONK_BIN"]
fn the_owner_sees_the_rules_with_a_new_text() {
    let role =
        |name: &str, rule: &str| Record::from([("name", name.into()), ("rule", rule.into())]);
    let roles = vec![role("own", "read customers where phone = \"1\"")];
    let set = Change::operation("set_roles", [("roles", roles.into())]);
    let (server, admin, writer) = start(&[set]);
    let anna = Client::new(&server.url(), &server.named_token("anna", "own")).unwrap();
    let rename = || Change::rename_field("customers", "phone", "mobile");
    assert_eq!(refusal(&writer, rename()), (Some(403), "owner_only".to_owned()));
    assert_eq!(refusal(&anna, rename()), (Some(403), "not_allowed".to_owned()));
    let saved = write(&admin, rename()).unwrap();
    let [one] = saved.renamed.as_deref().unwrap() else { panic!("there is not one") };
    assert_eq!((one.rules_changed, one.rules.as_ref().map(Vec::len)), (1, Some(1)));
    assert_eq!(one.roles_not_changed, None);
    let rows = anna.query(&Query::new("customers | select mobile")).unwrap().rows;
    assert_eq!(rows, [[Value::from("1")]]);
}

#[test]
#[ignore = "needs HONK_BIN"]
fn an_undo_and_a_purge_tell_what_stays() {
    let (_server, admin, _) = start(&[]);
    let set = Change::update("customers", 1, Record::from([("mail", "b".into())]));
    let change = admin.write(&[set, create("others")], &WriteOptions::new()).unwrap().change;
    let undo = || Change::undo(change.unwrap());
    let plan = admin.dry_run(&[undo()], &WriteOptions::new()).unwrap();
    assert!(plan.schema_kept && plan.other.is_empty(), "{plan:?}");
    let saved = write(&admin, undo()).unwrap();
    assert_eq!(saved.schema_kept, Some(true), "{saved:?}");
    assert!(saved.other.keys().eq(["undone_records"]), "{saved:?}");
    let rows = admin.query(&Query::new("customers | select mail")).unwrap().rows;
    assert_eq!(rows, [[Value::from("a")]]);
    admin.query(&Query::new("others")).unwrap();

    let purge = |id: i64| {
        Change::operation("purge", [("collection", "customers".into()), ("id", id.into())])
    };
    assert!(admin.dry_run(&[purge(1)], &WriteOptions::new()).unwrap().other.is_empty());
    let saved = write(&admin, purge(1)).unwrap();
    assert!(saved.note.is_some_and(|note| note.contains("backup")) && saved.other.is_empty());
}
