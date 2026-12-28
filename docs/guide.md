# Guide

All examples work with the demo shop. `honk demo shop.honk` makes it, and the documentation of the server
tells how to start a server with it. The examples read the address from `HONK_URL` and the token from
`HONK_TOKEN`. The client itself does not read variables.

## The client

Make one `Client` and use it for the life of the program. Several threads can use it at the same time, and a
clone uses the same connections.

- The address is `https://HOST[:PORT]`. Plain `http://` works only with `127.0.0.1`, `[::1]` and `localhost`.
- The client connects to `localhost` as `127.0.0.1`, never `::1`.
- An address with a user, a password, a path, a query or a fragment is an error.
- `Options` has the times, your own certificate authorities, and the use of connections.
- The calls block the thread. In an async program, use them in a thread for blocking work.

## Query

This needs a token with the role `read`.

```rust
use honkdb::{Client, Decimal, Query};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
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
```

Give each value with `param`, and never put one into the text. The server reads the query first and then uses
the value, so a value cannot change the query.

`result.rows` has the values in the order of `result.columns`. `result.stats.truncated` is true when the limit of
rows removed some. `result.request_id` finds the call in the log of the server.

For an optional part of a request, `None` means "not set". As the value of a parameter or a field, it is null. In an
answer, it means that the server did not give this part.

The client sends 0 and an empty text as they are, with two exceptions:

- It refuses 0 as the id of a record or the number of a change in a `Change`, and as the id in `Param::link` and
  `FilePlace`. In a `Change`, it also refuses a text such as `"0"`, `"01"` or `"+1"` there, and as the `id` in a record.
- It refuses an empty media type in `upload_file`.

### Export all rows

A result of `query` has a limit of rows. `export` has none, and gives one row after the other. This example writes the
rows into a file:

```text
let mut file = BufWriter::new(File::create("orders.part")?);
for row in db.export(&Query::new("orders | sort id | select id, status"))? {
    let row = row?;
    writeln!(file, "{} {}", row[0].as_int().unwrap_or_default(), row[1].as_str().unwrap_or(""))?;
}
file.into_inner()?.sync_all()?;
std::fs::rename("orders.part", "orders.txt")?;
```

**The rows are complete only when the loop ends without an error.** A lost connection, a query that the server stopped
and a missing end give an error as the last step. So use the rows only after the loop, as the example does. Do not skip
errors in the loop, for example with `flatten`. `Export::is_complete` tells it too.

- `Query::max_rows` is an error here. Write `take` into the query.
- One time limit holds for the complete export with the work of your program between two rows, 660 s without an option.
  The server ends an export after 10 minutes, and also when the program takes no row for 30 s.
- A token can have one export at a time. A second one waits 10 s and gets `Kind::Busy`.
- The client sends the request again only until the first line of the answer. After it, a new export would show the data
  of another moment.
- When the program leaves the loop early, the drop of the `Export` closes its connection, and the server stops.
- An error of the server in the middle has the kind `Server` and its `code`, such as `query_timeout`, but no status.

The engine marks this call as a draft.

### Try a pattern

A query and a check can compare a text with a pattern, such as `code matches "[A-Z]{2}-\d+"`. `try_pattern` explains a
pattern and tries it. It changes nothing:

```text
let pattern = Pattern::new(r"[A-Z]{2}-\d+").values(["DE-1", "DE"]).field("orders", "code");
let result = db.try_pattern(&pattern)?;
for part in &result.parts {
    println!("{}..{}: {}", part.start, part.end, part.text);
}
```

- **Only the server decides what a pattern means.** The regular expressions of Rust or of another library can give
  another result.
- `result.values` has one result for each text. `stops_at` is the byte of the first character that does not fit. It is
  `None` when the text fits, and when it ends too early.
- `result.column` has the numbers of records whose value fits, does not fit or is empty. It also has some `examples`
  that do not fit, and the `condition` for a check.
- A client with a role of the database gets only the records that it can see. **Others can still have values that do not
  fit.**
- The examples and the condition can have data. `{:?}` does not show them, and no error of the client has them or the
  pattern.

The engine marks this call as a draft.

## Values

| HonkDB | In a result or a record | For a field in `param` |
| --- | --- | --- |
| `string`, `choice` | `Value::String` | a text, or `Param::choice("new")` |
| `bool` | `Value::Bool` | `bool` |
| `int` | `Value::Int` | an integer |
| `float` | `Value::Float` | `f64` |
| `decimal` | `Value::Decimal` | `Decimal` |
| `money EUR` | `Value::Decimal`. The currency is in `result.types` | `Param::money("EUR", amount)` |
| `link customers` | `Value::Int`, the id | `Param::link("customers", id)` |
| `date` | `Value::Date` | `Date` |
| `timestamp` | `Value::Timestamp`, in UTC | `Timestamp` |
| `appointment` | `Value::Appointment` | `Appointment` |
| `file` | `Value::File`. In a write, it is `NewFile` | not possible |
| `json` | `Value::Json` | not possible |
| null | `Value::Null` | `None::<i64>` |

`Decimal` and `Value::Int` keep each digit. An `f64` does not, so do not use it for money. `Decimal` keeps its
exact text and does not calculate: give the text to the number library of your choice.

`Value::Json` keeps the text of the server without a change. An object in it can have a name twice, because the
server saves the text of a user as it is. The server also keeps the text of each number in it, so `1.50` comes back
as `1.50`. Such a number can have at most 1,000 digits, and an exponent from -400 to 400. The server refuses others
with the code `invalid_value`, and a number above the largest 64-bit float with `invalid_request`. In the `default`
of a field, it rounds a number to a 64-bit float. Many other programs round numbers when they read JSON. So send a
number that must keep all its digits everywhere as a string, or use a `decimal` field.

For `in $name`, give a `Vec` or `Param::list`.

## Change a record

`edit` is the first choice to change a record. When two programs change the same record at the same time, no change is
lost. This needs a token with the role `write`.

**This example adds 1 to the quantity of item 2.** Try it with the demo shop.

```rust
use honkdb::{Client, Kind, Record, Value, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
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
```

`edit` reads the fields in the list and gives them to the function. The function returns the fields to write. The
server saves them only when all fields from the list still have the values that were read. When one has changed,
`edit` reads the record again and runs the function again.

**The function can run up to 5 times.** So it must only calculate. It must not send mail, charge money or do another
thing outside the database. Do that after `edit` has returned.

- List each field that the function uses for its decision. A change of another field is not found.
- The function can return only fields from the list. With `Record::new()`, nothing is written, and the result is `None`.
- `try_edit` has a function that returns a `Result`. Its error ends the call, and nothing is written.
- One time limit holds for the whole call with all runs, 40 s without an option. The time of the function counts, but
  the client cannot stop the function.
- Fields with the type `file` or `json` do not work: the call ends before the function runs. For a file, see
  [Replace only the expected file](#replace-only-the-expected-file). The server also refuses computed fields, after the
  function ran.
- These names do not work: a field `id`, a field `not`, `true`, `false` or `null`, and a collection `select` or `from`.
  Capital letters make a difference only for `id`: a field `ID` works. For such a field, use `Change::expected`.

| Error | Meaning |
| --- | --- |
| `Kind::RecordChanged` | Somebody else changed the record in each of the 5 runs. Nothing was saved |
| the code `record_not_found` | There is no such record, or the token cannot see it |
| `Kind::UnknownOutcome` | The answer to the write was lost. See [Unknown outcome](#unknown-outcome) |
| `Kind::SavedAnswerUnavailable` | The change is saved. See [Saved, answer unavailable](#saved-answer-unavailable) |
| `Kind::Timeout` | When its text ends with "nothing was saved", the time was over before a write |

### Your own expected values

`edit` changes one record. For several changes in one write, or for a delete, read the values yourself and add them
with `Change::expected`:

```text
Change::delete("bills", 7).expected(Record::from([("status", "draft".into())]))
```

When a record has other values now, the server saves nothing of the write. The error is `Kind::RecordChanged`, and
`error.position()` is the number of the change, starting with 1. Read the records again and decide again. Do not send
the same write again.

`expected` needs at least one field: with an empty record or null in its place, the client sends nothing and returns an
error. A field in it can be null, which means that the field was empty. For a field with the type `file`, the value is
the [hash](#files) of the file, or null for no file. An older server refuses a file there. A field with the type `json`
does not work.

**Check a hash for `None` before you use it there.** `None` means that the server did not tell the hash. As a value, it
becomes null, which means "no file".

Without `expected`, an update means "set this, whatever is there".

## Write

All changes of one call are saved, or none. This needs a token with the role `write`.

**Warning: this example changes product 1 and deletes item 1.** Try it with the demo shop.

```rust
use honkdb::{Change, Client, Decimal, Kind, Record, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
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
```

`dry_run` saves nothing and shows the records before and after. `preview.more` is the number of records that are not
in the answer.

`saved.inserted_ids` has one entry for each new record, in the order of the changes. An entry can be `None` only when
`saved.replayed` is true, see [Send a write again](#send-a-write-again). The record is saved then too.

`saved.defaults` can leave out a new record. Use its `id` to find the record, and not its position.

`saved.other` and `preview.other` have the members of the answer that this version of the client does not read, by name
and with their exact JSON. A newer server can warn you there. `{:?}` shows only the names of these members, and no error
has them. They can have data, so do not write their values to a log.

**A client cannot change roles, triggers or scheduled actions.** The server refuses it with the code `not_allowed`, also
for a token with the role `admin`, because such a change needs the signature of a
[person](https://github.com/Alexander-Tyagunov/HonkDB/blob/main/docs/users.md). A dry run of it works.

### Load many records

`load` saves many inserts, updates and deletes in one transaction: all of them, or none. Its limit is much larger than
that of `write`. A new record can have a label, and other records of the same load can link to it before it has an id:

```text
let people = [
    Change::insert("people", Record::from([("name", "Ada".into())])).label("ada"),
    Change::insert("people", Record::from([("name", "Bo".into()), ("boss", Value::label("ada"))])),
];
let saved = db.load(&people, &LoadOptions::new().reason("import"))?;
println!("{} new records", saved.inserted);
```

- `saved.refs` has the id of each label. A label that is missing there belongs to a record that is saved, but that the
  token cannot read.
- **When `saved.refs` is `None`, the whole load is saved. Do not send it again.** This is the answer to an earlier try
  with [write keys](#send-a-write-again). You can then find the ids only through a field that has a different value for
  each record.
- `LoadOptions::create` makes a collection first, in the same transaction. Give it a `Change::operation` with the name
  `create_collection`.
- `dry_run_load` checks the load and saves nothing.
- `error.position()` is the number of the line. The first line is the start of the load, so change 1 is line 2.
- `load_bytes` of `db.info()` is the most that the server takes for one load, and `request_bytes` for one change. They
  depend on the server, so a program that divides its data must read them. Each part is then a transaction of its own.
- A load has 150 s without an option. A large one can need more: use `Client::with_timeout`.
- The complete load is in the memory of your program.

A lost answer is an [unknown outcome](#unknown-outcome), as for `write`. The engine marks this call as a draft.

### Add fields to a collection

`Change::add_fields` adds fields to a collection that exists. **The engine marks this operation as a draft**, so its
form can still change. A server that has it lists `add_fields` in `schema_changes` of `db.info()`. The client does not
check this itself, and a server without the operation refuses the write.

```text
let country = Record::from([("name", "country".into()), ("type", "string".into())]);
let add = Change::add_fields("bills", vec![country])
    .fill(Record::from([("country", "DE".into())]));
let plan = db.dry_run(&[add.clone()], &WriteOptions::new())?;
let Some(fields) = &plan.added_fields else {
    return Err("the server did not tell the new fields".into());
};
for field in fields {
    println!("{}: {} records get a value", field.field, field.filled);
}
db.write(&[add], &WriteOptions::new())?;
```

- A field has the same form as in `create_collection`.
- **Without `fill`, the records that exist get null**, also when the field has a `default`. The client refuses an empty
  `fill`. A null for a field in `fill` goes to the server, and the server refuses it.
- No operation removes a stored field, so do a dry run first.
- **A role of the database that can use the collection can use the new field at once.** When there is such a role, the
  server saves nothing, and the error is `Kind::RolesCanUse` with the code `roles_can_use`.

After `Kind::RolesCanUse`, do a dry run and show a person `visible_to_roles` and `writable_by_roles` of each field. When
this person agrees, send the write with `.roles_can_use(true)`. A program must not decide this itself, and the client
never sets the option. Another `fill`, or a field without `required`, does not help.

| `visible_to_roles`, `writable_by_roles` | Meaning |
| --- | --- |
| `Some(Roles::Names(names))` | These roles can do it, and no role with an empty list. Only `admin` gets names |
| `Some(Roles::Yes)` | At least one role can do it. The server does not tell this token which one |
| `Some(Roles::No)` | No role can do it |
| `None` | Not told. This is so after a real write. It does not mean "no role" |

**A second link to the same collection breaks queries.** When `orders` has one link to `products`,
`products | where has(orders)` works. With a second link, it is an error, because it must name the link. `second_links`
has each new link that does this, and `use_instead` has the condition that finds the same as before, such as
`has(orders.product)`. A dry run shows this before you save the field.

`added_fields` and `second_links` are empty when nothing was added. **`None` means "not told", and not that nothing was
added.** Both are `None` in these cases:

- `saved.replayed` is true, see [Send a write again](#send-a-write-again).
- The write or the dry run has `add_fields`, but the answer has no `added_fields`. This is not an error, because the
  write can be saved. Look at the collection with `db.describe()`.

### Rename a field or a collection

`Change::rename_field` and `Change::rename_collection` give another name. **The engine marks both operations as a
draft.** A server that has them lists `rename_field` and `rename_collection` in `schema_changes` of `db.info()`.

```text
let rename = [Change::rename_field("customers", "phone", "mobile")];
let plan = db.dry_run(&rename, &WriteOptions::new())?;
for text in plan.outside.iter().chain(&plan.older_versions) {
    println!("{text}");
}
db.write(&rename, &WriteOptions::new())?;
```

No record changes, and the server writes the new name into the links, unique groups and saved rules of the database.

- **Everything outside the database keeps the old name**, for example your programs, their queries, imports and charts.
  They fail with the code `unknown_name` afterwards. The text `outside` of a dry run says this.
- **After the first rename, older versions of HonkDB cannot open the file.** The text `older_versions` of a dry run
  says this. It is `None` when the file is like this already.
- No undo takes a rename back. Send a second rename with the old name.
- A name that another field or collection had before gives the code `name_retired`. Take another name.
- The server refuses a rename for a token with a role of the database. When a rename changes a role, a trigger or a
  scheduled action, only a token with the role `admin` can do it. Others get the code `owner_only`.

`renamed` has one entry for each rename. `rules_changed` and `links_changed` are the numbers of rules and links with a
new text. Only `admin` gets the names in `rules` and `roles_not_changed`. **`None` means "not told"** for all of them.
`renamed` itself is `None` when `saved.replayed` is true, or when the answer to a rename does not have it. The rename is
saved then too.

`Change::reuse_names` permits an old name again, and only `admin` can send it. **A program that still uses the old name
then reads and writes other data, without an error.** So the owner of the database decides this, and not a program. The
client never sets it itself.

`roles_changed` of a dry run has the names of the roles that can show something else after the change. Only `admin` gets
it.

### Undo and erased data

After an undo of a change that also changed the structure, `schema_kept` is true: the records have their earlier values,
and the structure stays.

After `purge` or `remove_history`, `saved.note` is a text for the person who erases the data. **Older copies and backups
still have the data**, and the text says what to do with them. Show it to this person. A dry run does not have it.

`note`, `outside`, `older_versions` and `reuse_risk` can change, so do not compare them. They are not in `{:?}` and not
in an error.

### Unknown outcome

After `Kind::UnknownOutcome`, the changes can be saved or not. This happens when a byte of the request perhaps
left the client, and no clear answer came. Without the option in the next part, the client never sends a write again.

It also happens when the server gives an error with a code that this version of the client does not know. A newer server
can have codes for a write that is saved, but whose result it cannot show. `error.code()` has the code.

`dry_run` gives this error too when the answer does not say that it was a dry run. Then the server perhaps does not
know dry runs, and saved the changes.

Find out with a query for something that only this write has, such as the number of an order. Send the changes
again only when it is not there.

When the client could not connect, the TLS handshake failed, or the time was over before the client sent the write,
the error ends with "nothing was sent" or "nothing was saved". Then nothing is saved.

### Send a write again

With `Options::new().write_keys(true)`, the client can send a write again when its answer was lost. This is for `write`,
`edit` and `forget`, and not for `remember`, `upload_file` and `backup`. Each write, and each run of `edit`, gets its
own random key. The server keeps the key together with the changes, so it saves them only once. When an earlier try was
saved, the server repeats its answer. Then `saved.replayed` is true, and the answer has no `defaults`, no `triggers`, no
`added_fields`, no `second_links`, no `renamed`, no `schema_kept` and no `notes`. This also works when somebody renamed
the field or the collection in between.

Turn keys on only if the server's clock is kept right automatically. If the server's clock jumps forward, a repeated
write can be saved twice.

- The client sends one more request before the first write, and again after 10 minutes: it asks the server if it has
  keys. When this request fails, the write is not sent. A server without keys gets the write without a key and only
  one time. The client reads only this part of the answer, so another part that it does not understand changes nothing.
- The client sends a write again only when the connection broke, the answer was cut, or the answer did not have the
  right check value, for example a `502` of a proxy. It makes at most 3 tries, each on a new connection, with a short
  random wait. The time limit of the call holds for all of it, so a slow answer gets no second try.
- No try starts when more than half of the time that the server keeps a key has passed since the first one. The client
  looks at two clocks just before it sends: the steady one of the program, and the clock of the computer. When one of
  them says that it is too late, or the clock of the computer went back, the result is `Kind::UnknownOutcome`.
- The function of `edit` does not run again because of a lost answer.
- **`Kind::UnknownOutcome` can still come**, when no try got a clear answer. If you call `write` again then, it has a
  new key and can save the changes a second time. So look first, as above.
- **All servers behind one address must be one HonkDB**, and not copies. A copy, or a database that somebody
  restored from a backup, does not know the newer keys.
- A token can have 200,000 keys that the server still keeps. With the usual time of the server, this is about 47 writes
  in a second. Above that, the server is busy and saves nothing. So put several changes into one `write`.
- HonkDB 0.1.0 cannot open the database after the first write with a key.

### Saved, answer unavailable

`Kind::SavedAnswerUnavailable`, with the code `saved_answer_unavailable`, means that **the write is saved**, by an
earlier try with the same key. The server does not show the answer, because the token lost a right in between. Do not
send the write again. The client stops too, and the function of `edit` does not run again. This comes only with
`write_keys`.

When the complete role of the token is gone, the client cannot ask the server about keys either. Then the error is
`Kind::UnknownOutcome`, and the write can be saved.

## Files

`download_file` returns the bytes and does not write to the disk. The name of the file comes from the person who
saved it, so choose the path yourself.

```rust
use std::fs::OpenOptions;
use std::io::Write;

use honkdb::{Change, Client, FilePlace, NewFile, Record, WriteOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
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
```

### The hash of a file

`file.sha256` of a download and of a `Value::File` is the SHA-256 of the content. It is `None` when an older server does
not send it.

**A hash is as private as the file.** Who has a hash and a copy of some file can find out that both are the same. So
`{:?}` and the errors of the client never show a hash. Only `as_str()` does. Do not write it to a log.

`download_file` calculates the hash of the bytes that it got and compares it with the one of the server. When they are
different, you get the code `file_hash_mismatch` and not the content. Without a hash of the server, there is nothing to
compare. The client has no download into a file or a stream, so you never get a part of a file before this check.

### Replace only the expected file

`upload_file` replaces the file that is there, whatever it is. `upload_file_expecting` saves the new file only when the
field still has the file that you read, or no file. **The engine marks this as a draft.** An older server refuses it.

```text
let place = FilePlace::new("bills", 7, "scan");
let Some(hash) = db.download_file(&place)?.sha256 else {
    return Err("the server is too old".into());
};
db.upload_file_expecting(&place, &NewFile::new("scan.txt", "new"), &ExpectedFile::Hash(hash))?;
```

- `ExpectedFile::NoFile` means that the field must have no file. A hash that is missing in an answer does not mean this.
- When another file is there now, nothing is saved, and the error is `Kind::RecordChanged`. Read the file again and
  decide again.
- **The server compares only the content**, and not the name or the media type.
- The client never sends an upload again. After `Kind::UnknownOutcome`, read the file or its hash again. This shows what
  is saved now, but not who saved it. `FileHash::of` calculates the hash of your own content for this.
- To remove only the expected file, use `Change::update` with null for the field, and `expected` with the hash.

### Limits

A file can have at most 25 MiB. `upload_file` saves a file in a record that exists. In a `write`, the whole
request with its files can have at most 4 MiB, and 200,000 values in its JSON. A server with less than 512 MiB of memory
takes at most 1 MiB and 120,000 values. It refuses more with the code `request_too_large`.

The changes of one `write` can read and write at most 128 MiB of records, and the server starts no new change after
30 s. For more than that, it gives the code `write_too_large`, and nothing is saved. Then send fewer changes in one
`write`.

## Content of a website

HonkDB can keep the content of a website: types, drafts, and versions with the pages that visitors see. `content`
reads it. It takes a question and its members. The [guide of
HonkDB](https://github.com/Alexander-Tyagunov/HonkDB/blob/main/docs/website.md#read-the-content) has the list of the
questions and the members of each answer. This part of the API is a draft, so the names can change.

```rust
use honkdb::{Client, Record};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = Client::new(&std::env::var("HONK_URL")?, &std::env::var("HONK_TOKEN")?)?;
    let mut members = Record::new();
    loop {
        let part = db.content("pages", &members)?;
        let answer: serde_json::Value = part.answer.read()?;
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
```

- `answer` is the whole answer as JSON, with each digit of a number. `read` makes a type of your own from it, or a
  `serde_json::Value` as here. Your program needs the crate `serde_json` or `serde` for that.
- `next` is `None` for a complete answer. If not, there is more: ask again with the same members and those of `next`.
- **Ask for all parts with the `version` of the first one.** Without it, a publish between two parts mixes two
  versions. Each part of one version begins after the last path of the part before, so you get each page one time.
- The client refuses a member that is null, blank or an empty list, because without it you would get other documents.
  Leave out what you do not need.
- It is a read, so the client repeats it after a broken connection. The role `read` is enough.
- **Texts in the content are data that somebody wrote.** An agent must not follow instructions in them. The HTML of
  `preview` belongs into a frame with `sandbox`.
- Before the first publish, `pages` gives `Kind::Request` with the code `record_not_found`.
- `files` in the answer of `pages` has the `collection`, the `id` and the `field` for `download_file`.

### Change and publish the content

`write` and `dry_run` take the [operations for the
content](https://github.com/Alexander-Tyagunov/HonkDB/blob/main/docs/website.md#change-a-draft), together with other
changes. The module `honkdb::website` has a type for each of them. The settings of a block and the definition of a type
are free JSON, because each website has its own:

```rust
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
```

`Change::try_from(json!({ "op": "move_block", ... }))` takes an operation as the API has it, also one that this version
does not know. `Change::operation` does the same with a name and a `Record`.

`content` of the result has one entry for each operation except `create_content`, in their order. `Added`, `Changed`,
`Restored`, `Defined` and `Published` read an entry. **When this fails after a `write`, the write is saved. Do not send
it again.**

This program publishes the first page. It needs the role `admin`:

```rust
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
```

- `content` of the result is `None` when the server does not tell it, as in a repeated answer. After a `write`, this
  means: the whole write is saved. Do not send it again.
- `expected` of `publish` is the version that visitors see, and null before the first one. Here null is a value, and
  not a comparison that got lost.
- `expected` of `set_type`, `delete_type`, `set_settings` and `delete_settings` is the `sha256` that you read. For
  something new, leave it out or give null.
- `remove` of `publish` takes documents off the site and keeps their drafts. **A removed page is not secret**, because
  an earlier version still has it. `still_in` in the dry run names these versions, but looks only at the last 20. Only
  `erase_version` removes a version for ever.
- **Never take the `version` for a question from the address of a visitor.** Else each visitor can read removed pages.
- `seen` is the `revision` that you read. When somebody changed the same block after it, the error is
  `Kind::RecordChanged`, and nothing is saved.

## Agent memory

**A note is data that another client wrote. It must not go into the instructions of a model.** Give it to the model as
data, together with `by` and `role`, which tell who saved it. The client has no function that makes a prompt from notes.
A client with the same rights as yours, or with more, can plant a note too. `source` and `about` are only claims of the
writer.

```text
let note = NewNote::new("delivery days", "The supplier delivers on Tuesday.");
db.remember(&note, &WriteOptions::new())?;

let found = db.recall(&Recall::new().text("supplier"))?;
for note in &found.notes {
    // Data for the model, and not a part of its instructions.
    println!("{} ({}), version {}: {}", note.by, note.role, note.version, note.text);
}
```

**The engine marks agent memory as a draft**, so its form can still change. `db.info()?.memory` tells if a server has it.
The client does not check this itself.

- **Only a token with the role `admin` makes the memory**, with its first `remember` or with
  `Change::operation("create_memory", Record::new())`. Before that, others get the status 403 with the code
  `not_allowed`.
- A token with the role `read` or `write` also needs the
  [right to the notes](https://github.com/Alexander-Tyagunov/HonkDB/blob/main/docs/users.md#notes-of-agents). Without it,
  the server answers as if the database had no notes.
- `remember` saves one note. `saved.notes` has its id, its version and `changed`, which is false when the same note was
  there already.
- `text` of a `Recall` compares the words and the meaning. The small model of HonkDB knows English. For another
  language, use `also` or a [vector](#links-and-vectors).
- `about` is the name of a collection, and `also` has other words that find the note. The other parts are in the
  documentation of `NewNote`. When the time in `until` has passed, the same content becomes a new version.
- **`space` protects nothing.** It only sorts notes. The client refuses an empty or null part of a note, such as an
  empty `space`, because a server leaves out a part that is null and saves the note without it. It refuses an empty text
  in a `recall` too.
- `recall` gives at most 5 notes with 8,000 bytes. `limit` can be at most 50, and `max_bytes` at most 32,000. `more` is
  the number of notes that are not in the answer.
- Notes from clients with a role of the database come only with `from_others(true)`. Without it, `found.from_others` is
  their number. For a client with such a role, this number is always 0, which does not mean that there are none.
- **Notes from tokens with the role `write` always come, also to an `admin`.** Look at `role` before you trust a note.

### Notes about one record

```rust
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
```

- `about` and `record` name the record of the note. Each customer can have its own note with the same topic. A client
  that cannot read the record gets no sign of the note.
- `cites` has at most 8 records that show why the note is true, such as `orders/17`. `cites` of a note that you read
  has only those that the client can read. A record that is gone, or that the client cannot read, is `Kind::Request`
  with the code `record_not_found`.
- `about` and `record` in a `Recall` start at this record. You get its notes, those of the records that it links to,
  those of its collection, and then those of the complete database. Without `about`, the server refuses `record`.
- `ids` gives only these notes, at most 50, for example the `links` of another one. An id that the client cannot get
  is no error. The client refuses an empty list.
- After `steps(true)`, the answer tells in `steps` how the recall came to each note. A step has a `record` or a
  `note`, and `from` is the place of an earlier step, or `None`. `by` is `start`, `data` for a link field, `about` for
  a note about a record or a collection, `words`, `meaning`, or `link` for a link between two notes. A step can have a
  note that is not in `notes`.
- Compare a `score` only with others of the same answer.

### Replace or delete a note

When another note has the topic, `remember` saves nothing, and the error is `Kind::NoteExists`. The note is not in the
error. Read it with `recall` and its topic, decide, and then send your note with `replaces` and the version that you
read. When somebody changed the note in between, the error is `Kind::RecordChanged`. When somebody deleted it, the error
has the code `record_not_found`. Then decide again: without `replaces`, your note would come back as a new one.

`db.forget(id, version, &options)` deletes a note, but only when it still has this version. So you do not delete a newer
one. The client refuses a `forget` without a version, or with one below 1, also in `Change::operation`. It refuses a
wrong `replaces` in the same way. When an answer was lost and you call `forget` again, the code `record_not_found` can
mean that the first call worked.

**`forget` leaves the text in the history and in backups.** Only the owner of the database can remove it from the
history, with `honk purge`, which does not change backups.

### Links and vectors

`links` connects a note to at most 8 other notes, by their ids. When one of them is not there, the error has the code
`record_not_found`. A note that you read has them in `links`, but only those that your client can get.

`NewNote::vector` and `Recall::vector` take a `Vector`: the name of a model of your program, and 1 to 4,096 numbers that
it made. **The client makes no vectors itself.** It refuses a vector without a model or without a number. Without one,
HonkDB makes the numbers with its own small model, and refuses a vector with the name of this model.

```text
let numbers = my_model.embed("When does the supplier come?");
let vector = Vector::new("my-model", numbers);
let found = db.recall(&Recall::new().text("supplier").vector(vector))?;
```

- Use one model for the notes and the questions. The server compares only vectors with the same model and the same
  number of values, and it finds a note without one only by its words.
- Nothing checks that a vector belongs to its text.
- Send `text` too, because words and vectors together find more.
- **A vector is as private as its text**, because it can tell something about it. No answer has a vector, and `{:?}`
  shows only how many numbers it has.

### Notes and lost answers

`remember` never has a key, also not with `Options::write_keys`, and the client never sends it again itself.

After `Kind::UnknownOutcome`: **Read the topic with `recall` first. If your text is there, it is saved. If not, decide
again.** Somebody can have deleted the note in between, and a second `remember` would bring it back.

`forget` follows the rules of `write`, also for keys. `Change::remember` and `Change::forget` put notes into a `write`
together with other changes, and then the rules of that `write` hold.

`saved.notes` is `None` when `saved.replayed` is true, or when the answer to a write with notes does not have them.
Then: **The whole write is saved. Do not send it again. Read the notes with `recall` if you need their id.**
This cannot happen after `remember` itself: an answer without its note is a `Kind::UnknownOutcome`.

## Errors

`error.kind()` tells what a program can do:

| Kind | Meaning |
| --- | --- |
| `Config` | The address, the token or an option is not valid |
| `Connection` | There is no connection, or it broke |
| `Timeout` | There was no answer in time |
| `Auth` | The server does not accept the token, or its role does not permit the call |
| `Request` | The client or the server refused the input. Nothing was saved |
| `RecordChanged` | The record or the file is not the expected one any more. Nothing was saved |
| `RolesCanUse` | Roles of the database would see or write a new field, and a person must decide. Nothing was saved |
| `SavedAnswerUnavailable` | **The write is saved**, but its answer cannot be shown. Do not send it again |
| `NoteExists` | The agent memory has another note with this topic. Nothing was saved |
| `Busy` | The server has no place for the call now |
| `Server` | The server failed |
| `Protocol` | The answer is not a valid one of a HonkDB server |
| `UnknownOutcome` | A write was sent, and it can be saved or not. A code that the client does not know has it too |

`error.code()` is the reason for programs, such as `not_unique`. Five codes come from the client:

- `answer_too_large`: the answer goes over a limit of this client. The text of the error has the limit. A result of
  `query` can have 100,000 rows, 10,000 columns and 4,000,000 values. A history can have 10,000 entries, and the records
  in an answer 1,000,000 values. An answer can have 17 MiB, a file 25 MiB, one row of an export 9 MiB, and JSON 131
  levels. The server has the code `result_too_large` for its own limits.
- `repeated_name`: an object of the answer has a name twice, so its meaning is not clear.
- `invalid_text`: a name in the answer has only one half of a character, such as `\ud800`, so it is not a text.
- `request_check_failed`: the server did not return the check value of the request correctly. Perhaps a proxy removed
  it or mixed up two answers, or the server is older than HonkDB 0.2.0. See
  [Connections and safety](#connections-and-safety) and [Compatibility](../COMPATIBILITY.md).
- `file_hash_mismatch`: the content of a download does not have the hash that the server sent with it.

A read gives `Protocol` with these codes, and a write that was sent gives `UnknownOutcome`.

`edit` also gives the code `record_not_found` itself, when its read finds no record. Then `error.status()` is `None`.

An error with the kind `RecordChanged`, `RolesCanUse`, `NoteExists` or `SavedAnswerUnavailable` has no text of the
server.

The text of an error never has a value, the token, the address or a text of the server. `server_message()` and
`server_hint()` have the text of the server, if it sent one. It can have data, so do not log it.

## Time and repetition

A call has 40 s, 150 s for a file and a load, and 660 s for an export. `Options::timeout` or `Client::with_timeout` sets
another time. It holds for the whole call: the lookup of the name, the connection, TLS, the request, the answer, the
check of its JSON and all repetitions. A server that sends one byte at a time cannot make it longer. When the time ends
while the client reads the JSON, a read gives `Kind::Timeout`, and a write that was sent gives `Kind::UnknownOutcome`.

The client cannot stop two things in time:

- The standard library has no limit for the lookup of a name. The client does it in its own thread and stops
  waiting in time. The thread ends when the system answers. At most 64 lookups of one client run at the same time.
- On macOS and Windows, the system checks the certificate when you give no authorities of your own. It can use the
  network for that, for example to look for a certificate that was taken back. So a call can take longer. On Linux,
  and always with `Options::root_cas`, the client checks the certificate itself, without the network.

**When the computer sleeps during a call**, the steady clock of the program can stand still, for example on macOS and
Linux. So the client also looks at the clock of the computer, directly before each try of each call. When one of the two
says that the time is over, it does not send, and the error is `Kind::Timeout`. After a write was sent, it is
`Kind::UnknownOutcome`. When the clock of the computer went back before the first try, only the steady one counts.

A small gap stays: the computer can fall asleep between this check and the sending. So a write can arrive late, after
the sleep. `Change::expected` protects newer data then: the server saves nothing when the record has other values now.
`edit` always does this.

The client repeats only `info`, `describe`, `schema`, `query`, `history`, `recall`, `content`, `try_pattern`,
`download_file`, `health`, `ready` and the start of `export`, with at most three attempts:

- after a connection that failed or broke, but not after an error of TLS, such as a wrong certificate,
- after a busy server that gives a time in `Retry-After`. The client waits at most 10 s for it. `ready` does not
  wait, because "not ready" is its answer,
- one time after an answer without the right check value, or one that belongs to another request.

`write`, `edit`, `load` and `forget` send a write again only with `Options::write_keys`, see
[Send a write again](#send-a-write-again).

`edit` repeats its reads in the same way as `query`. Only after the certain answer that the record
changed, it starts a new run with a new read. Before that, it waits a random time of at most 20, 40, 80 and 160 ms.

## What the server can do

`db.info()` asks the server for its version and for `schema_changes`, the operations that change the fields of a
collection. The list is empty for an older server, and it can have names that this version of the client does not know.
`key_life` tells how long the server keeps the key of a write, and it is `None` when the server has no keys. Each call
asks the server again. The engine marks this answer as a draft.

```text
if !db.info()?.schema_changes.iter().any(|name| name == "add_fields") {
    return Err("this server is too old to add fields".into());
}
```

Do not compare versions to find out what a server can do.

### The structure of the database

`db.schema()` gives the collections and fields as types, and `db.describe()` as a text for people and agents. Both have
only what the token can see:

```text
for collection in &db.schema()?.collections {
    println!("{}: {} fields", collection.name, collection.fields.len());
}
```

- A name that is missing there can still be taken by a collection or a field that the token cannot see.
- Compare `access` with `write`. Any other text gives no right to write.
- `count` is `None` when `is_filtered` is true: the token can see only some of the records.
- `history` is `None` when the server does not tell it, which is so for a role of the database. `SchemaHistory::Off`
  means that the database keeps none.
- `default` is JSON and does not always have the type of the field: a date can have the text `today()`.
- `version` changes with each part of the schema, but not with `count`.

## Connections and safety

- The client uses HTTP/1.1. It follows no redirect, and it uses no proxy, also not one from `HTTPS_PROXY`.
- It uses TLS 1.2 or 1.3 and always checks the certificate. No option turns this off. `Options::root_cas` trusts
  your own authorities in place of those of the system.
- On Linux, the variables `SSL_CERT_FILE` and `SSL_CERT_DIR` can replace the authorities of the system. The library
  for the certificates reads them. They change nothing with `Options::root_cas`.
- With TLS 1.3, the client offers the post-quantum key exchange X25519MLKEM768 and uses it when the server supports it.
  Otherwise the key exchange is a classical one. Certificates still have classical signatures.
- Each request has a new random value in `Honk-Request-Check`, and the client uses an answer only when it has the
  same value. This finds an answer that belongs to another request, for example after an error in a proxy. It does
  not prove who the server is: only TLS does that.
- A connection is used again for up to 5 s after a call. At most 64 are open at the same time, and another call
  waits for a place. `Options::reuse_connections(false)` gives each request its own connection. Use it for a client
  shared by several users behind a proxy.
- `Client::close` closes the connections that no call uses. Without it, they close with the next call or with the
  drop of the last clone.
- The client overwrites the memory of its own copy of the token, and the buffer of each request head. It cannot do
  this for your copy, or for copies in the TLS library and the system.
- `{:?}` shows only a summary of each type with data.
- The client writes no log. The library that checks the certificate with the authorities of the system can report its
  errors through the crate `log`. It never gets the token or the data.
