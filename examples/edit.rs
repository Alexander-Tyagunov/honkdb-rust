//! Adds 1 to the quantity of item 2. Use it with the demo shop.

use lobsterdb::{Client, Kind, Record, Value, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("LOBSTER_URL")?, &std::env::var("LOBSTER_TOKEN")?)?;
    let options = WriteOptions::new().reason("one more");
    let result = db.edit("items", 2, &["quantity"], &options, |item| {
        // This can run up to 5 times, so it only calculates.
        match item.get("quantity").and_then(Value::as_int) {
            Some(quantity) => Record::from([("quantity", (quantity + 1).into())]),
            None => Record::new(),
        }
    });
    match result {
        Ok(Some(_)) => println!("The quantity is saved."),
        Ok(None) => println!("The item has no quantity, so nothing was written."),
        Err(error) if error.kind() == Kind::UnknownOutcome => {
            return Err("The change can be saved or not. Look before you try again.".into());
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
