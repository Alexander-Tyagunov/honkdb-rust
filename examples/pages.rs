//! Shows the addresses of a website. Use it with a database that has published pages.
// `serde_json` gives null for a member that is not there.
#![allow(clippy::indexing_slicing)]

use honkdb::{Client, Record};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
    let mut members = Record::new();
    loop {
        let part = db.content("pages", &members)?;
        let answer: serde_json::Value = serde_json::from_str(part.answer.as_str())?;
        for page in answer["pages"].as_array().into_iter().flatten() {
            let address = page["address"].as_str().unwrap_or_default();
            println!("{address} {}", page["html"].is_string());
        }
        let Some(next) = part.next else { return Ok(()) };
        members = next;
        // All parts must be of one version, also when somebody publishes in between.
        members.insert("version", answer["version"].as_i64());
    }
}
