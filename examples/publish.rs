//! Publishes the first page of a website. Warning: visitors see it then.
// `serde_json` gives null for a member that is not there.
#![allow(clippy::indexing_slicing)]

use honkdb::website::{Publish, Published};
use honkdb::{Client, Kind, Record, WriteOptions};
use serde_json::Value;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
    let versions: Value = db.content("versions", &Record::new())?.answer.read()?;
    let place = Record::from([("path", "index".into())]);
    let outline: Value = db.content("outline", &place)?.answer.read()?;
    let document = outline["document"].as_i64().ok_or("no document")?;
    let publish = Publish::new(versions["live"].as_i64()).documents([document]);

    let tried = db.dry_run(&[publish.clone().into()], &WriteOptions::new())?;
    let tried = tried.content.unwrap_or_default();
    let tried = Published::try_from(tried.first().ok_or("no result")?)?;
    for page in &tried.changes {
        println!("{} {}", page.path, page.change);
    }
    // Show the changes to a person here. The hash stops the publish when a draft changed since then.
    match db.write(&[publish.sha256(tried.sha256).into()], &WriteOptions::new()) {
        Ok(saved) => {
            let done = saved.content.unwrap_or_default();
            let done = Published::try_from(done.first().ok_or("published, without a result")?)?;
            println!("version {}", done.version.ok_or("published, without a version")?);
        }
        Err(error) if error.kind() == Kind::UnknownOutcome => {
            return Err("Published or not: ask for the versions first.".into());
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
