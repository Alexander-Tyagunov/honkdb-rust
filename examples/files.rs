//! Saves a file in a record and reads it again. It makes the collection `documents`, so it works one time
//! with a database.

use std::fs::OpenOptions;
use std::io::Write;

use lobsterdb::{Change, Client, FilePlace, NewFile, Record, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("LOBSTER_URL")?, &std::env::var("LOBSTER_TOKEN")?)?;
    let title = Record::from([("name", "title".into()), ("type", "string".into())]);
    let scan = Record::from([("name", "scan".into()), ("type", "file".into())]);
    let documents = Change::operation(
        "create_collection",
        [("collection", "documents".into()), ("fields", vec![title, scan].into())],
    );
    let march = NewFile::new("march.txt", "24.50 EUR\n");
    let bill = Record::from([("title", "Bill of March".into()), ("scan", march.into())]);
    let changes = [documents, Change::insert("documents", bill)];
    let saved = db.write(&changes, &WriteOptions::new())?;
    let id = saved.inserted_ids.first().copied().flatten().ok_or("the server gave no id")?;

    let file = db.download_file(&FilePlace::new("documents", id, "scan"))?;
    // The path is ours, not the name of the file. create_new does not replace a file that exists.
    OpenOptions::new().write(true).create_new(true).open("bill.txt")?.write_all(&file.content)?;
    Ok(())
}
