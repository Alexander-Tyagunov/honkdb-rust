//! Publishes the first page of a website. Warning: visitors see it then.
// `serde_json` gives null for a member that is not there.
#![allow(clippy::indexing_slicing)]

use honkdb::{Change, Client, Kind, Record, WriteOptions};
use serde_json::Value;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
    let versions = db.content("versions", &Record::new())?;
    let versions: Value = serde_json::from_str(versions.answer.as_str())?;
    let outline = db.content("outline", &Record::from([("path", "index".into())]))?;
    let outline: Value = serde_json::from_str(outline.answer.as_str())?;
    let mut publish = Record::from([
        ("expected", versions["live"].as_i64().into()),
        ("documents", vec![outline["document"].as_i64()].into()),
    ]);

    let tried = [Change::operation("publish", publish.clone())];
    let tried = db.dry_run(&tried, &WriteOptions::new())?.content.unwrap_or_default();
    let tried: Value = serde_json::from_str(tried.first().ok_or("no result")?.as_str())?;
    for page in tried["changes"].as_array().into_iter().flatten() {
        let text = |name: &str| page[name].as_str().unwrap_or_default();
        println!("{} {}", text("path"), text("change"));
    }
    // Show the changes to a person here. The hash stops the publish when a draft changed since then.
    publish.insert("sha256", tried["sha256"].as_str());
    match db.write(&[Change::operation("publish", publish)], &WriteOptions::new()) {
        Ok(saved) => {
            let done = saved.content.unwrap_or_default();
            let done: Value = serde_json::from_str(done.first().ok_or("no result")?.as_str())?;
            println!("version {}", done["version"]);
        }
        Err(error) if error.kind() == Kind::UnknownOutcome => {
            return Err("Published or not: ask for the versions first.".into());
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
