//! Saves a note about one customer, and finds it from an order. Use it with the demo shop and a memory.

use honkdb::{Client, NewNote, Query, Recall, Value, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
    let first = Query::new("orders | sort id | take 1 | select id, customer");
    let result = db.query(&first)?;
    let ids: Vec<i64> = result.rows.iter().flatten().filter_map(Value::as_int).collect();
    let [order, customer] = ids[..] else { return Err("there is no order".into()) };
    let note = NewNote::new("habit", "Pays each invoice after the first reminder.")
        .about("customers")
        .record(customer)
        .cites([format!("orders/{order}")]);
    db.remember(&note, &WriteOptions::new())?;

    // An agent that works on the order finds the note about its customer, without a word of it.
    let found = db.recall(&Recall::new().about("orders").record(order).limit(1).steps(true))?;
    for note in &found.notes {
        println!("{} {:?}", note.text, note.cites);
    }
    for step in &found.steps {
        println!("{} {}", step.record.as_deref().unwrap_or("a note"), step.by);
    }
    Ok(())
}
