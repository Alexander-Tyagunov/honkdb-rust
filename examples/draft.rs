//! Adds a page to the drafts of a website. Visitors do not see it before a publish.

use honkdb::website::{AddDocument, Added, NewBlock, SetBlock};
use honkdb::{Change, Client, WriteOptions};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
    let text = NewBlock::new("text").named("top").settings(json!({ "text": "Bread" }));
    let page = NewBlock::new("page").setting("title", "Bakery").slot("main", [text]);
    let changes: [Change; 2] = [
        AddDocument::new("bakery", page).into(),
        // The name of the block is only for this write.
        SetBlock::new("top", json!({ "text": "Fresh bread" })).into(),
    ];
    let saved = db.write(&changes, &WriteOptions::new())?;
    let results = saved.content.unwrap_or_default();
    let added = Added::try_from(results.first().ok_or("saved, without a result")?)?;
    println!("a page with {} blocks", added.blocks.len());
    Ok(())
}
