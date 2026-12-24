//! Reads some products. Use it with the demo shop.

use lobsterdb::{Client, Decimal, Query};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("LOBSTER_URL")?, &std::env::var("LOBSTER_TOKEN")?)?;
    let least: Decimal = "5.00".parse()?;
    let text = "products | where price > $least | sort -price | select name, price";
    let result = db.query(&Query::new(text).param("least", least))?;
    for record in result.records()? {
        if let (Some(name), Some(price)) = (record.get("name"), record.get("price")) {
            println!("{} {}", name.as_str().unwrap_or("?"), price.as_decimal().unwrap_or_default());
        }
    }
    Ok(())
}
