//! Changes some records. Warning: it changes product 1 and deletes item 1. Use it with the demo shop.

use lobsterdb::{Change, Client, Decimal, Kind, Record, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("LOBSTER_URL")?, &std::env::var("LOBSTER_TOKEN")?)?;
    let price: Decimal = "24.50".parse()?;
    let changes = [
        Change::insert(
            "products",
            Record::from([("name", "Lamp".into()), ("price", price.clone().into())]),
        ),
        Change::update("products", 1, Record::from([("price", price.into())])),
        Change::delete("items", 1),
    ];
    let options = WriteOptions::new().reason("new prices");
    let preview = db.dry_run(&changes, &options)?;
    println!("{} records would change", preview.records.len());
    match db.write(&changes, &options) {
        Ok(saved) => println!("{} new records", saved.inserted_ids.len()),
        Err(error) if error.kind() == Kind::UnknownOutcome => {
            return Err("The changes can be saved or not. Look before you send them again.".into());
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
