<p align="center">
  <a href="https://honkdb.com/sdk/rust"><img src="docs/banner.webp" width="880" alt="HonkDB for Rust, with the HonkDB goose"></a>
</p>

# HonkDB for Rust

<p align="center">
  <a href="https://honkdb.com/sdk/rust"><b>Website</b></a> ·
  <a href="docs/guide.md"><b>Guide</b></a> ·
  <a href="https://honkdb.com/docs/honkquery"><b>Query language</b></a> ·
  <a href="https://github.com/Alexander-Tyagunov/HonkDB"><b>HonkDB</b></a> ·
  <a href="CHANGELOG.md"><b>Changes</b></a> ·
  <a href="SECURITY.md"><b>Security</b></a>
</p>

<p align="center">
  <a href="https://crates.io/crates/honkdb"><img src="https://img.shields.io/crates/v/honkdb?label=crates.io&color=2f8f5b" alt="The version on crates.io"></a>
  <a href="#compatibility"><img src="https://img.shields.io/badge/state-before%201.0-d98a1f" alt="State: before version 1.0"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-Apache%202.0-3f70f2" alt="Licence: Apache 2.0"></a>
  <a href="#compatibility"><img src="https://img.shields.io/badge/Rust-1.85%20or%20later-9c6b43" alt="Rust 1.85 or later"></a>
  <a href="#install"><img src="https://img.shields.io/badge/unsafe-forbidden-262b42" alt="unsafe: forbidden"></a>
</p>

The client connects a Rust program to a [HonkDB](https://honkdb.com) server. It has blocking calls and needs no async
runtime. Many threads can share one client.

The crate `honk-core` is another thing: it opens the file of a database itself, in your own process. Use this client
when several programs or computers share the data.

## Install

```bash
cargo add honkdb
```

The package is on [crates.io](https://crates.io/crates/honkdb). To use the source code instead, get it beside your
project. Then run the second command in the folder of your project:

```bash
git clone https://github.com/Alexander-Tyagunov/honkdb-rust.git
```

```bash
cargo add --path ../honkdb-rust
```

The build needs a C compiler, because the TLS library `aws-lc-rs` has parts in C.

## Start a server

The examples work with the demo shop. Make it with the program `honk` from
[honkdb.com/download](https://honkdb.com/download):

```bash
honk demo shop.honk
```

Make a token that can only read, and put it into the variable `HONK_TOKEN` of this terminal. It is not on the screen and
not in the history of the shell:

```bash
HONK_TOKEN="$(honk user add shop.honk my-app --role read)" && export HONK_TOKEN
```

Start the server in a second terminal:

```bash
honk serve shop.honk
```

## Query

The examples also read the address of the server from a variable:

```bash
export HONK_URL=http://127.0.0.1:7600
```

This prints the name and the price of each product that costs more than 5.00:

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

A `Decimal` keeps each digit of an amount.

## Change a record

`edit` reads the fields that you name, gives them to your function and saves what it returns. When another program
changed one of these fields in the meantime, the client reads them again and runs the function again, so no change gets
lost. This needs a token with the role `write`. **This example changes item 2** of the demo shop.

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

**The function can run up to 5 times.** So it must not send a mail, charge money or do anything else outside the
database. The [guide](docs/guide.md#change-a-record) has the rules.

## What the client can do

| Task | In Rust | Guide |
| --- | --- | --- |
| Ask a query, with values apart from the text | `query` | [Query](docs/guide.md#query) |
| Change a record without a lost change | `edit`, `try_edit` | [Change a record](docs/guide.md#change-a-record) |
| Insert, update and delete in one transaction, or try it first | `write`, `dry_run` | [Write](docs/guide.md#write) |
| Get all rows of a large query | `export` | [Export](docs/guide.md#export-all-rows) |
| Load many records in one transaction | `load`, `dry_run_load` | [Load](docs/guide.md#load-many-records) |
| Save and read files | `upload_file`, `download_file` | [Files](docs/guide.md#files) |
| Add fields to a collection | `Change::add_fields` | [New fields](docs/guide.md#add-fields-to-a-collection) |
| Rename a field or a collection | `Change::rename_field`, `Change::rename_collection` | [New names](docs/guide.md#rename-a-field-or-a-collection) |
| Look at the collections and fields | `schema`, `describe` | [Schema](docs/guide.md#the-structure-of-the-database) |
| Try a regular expression on your data | `try_pattern` | [Patterns](docs/guide.md#try-a-pattern) |
| Keep notes for agents and people | `remember`, `recall`, `forget` | [Memory](docs/guide.md#agent-memory) |
| Read and publish the content of a website | `content`, `write` | [Website content](docs/guide.md#content-of-a-website) |

The server marks some of these parts as drafts, so their form can still change: new fields, renames, loads, exports,
patterns, memory and website content. [COMPATIBILITY.md](COMPATIBILITY.md) says what an older server does with them.

## Keep the token and the data safe

- Give each value with `param`, and never put it into the text of the query.
- For another computer, the address needs `https`. The client always checks the certificate, and no option turns this
  off.
- Use plain http only on the same computer, and start the server before the client. On a computer that other people use,
  don't leave a client running while the server is stopped.
- Give the client a token with the smallest role that is sufficient, and never write the token into code.
- A connection that you saved in the app of HonkDB or with `honk connection` is only for the programs of HonkDB. Make a
  token of its own for your program, so that you can remove one without the other.
- After a lost answer to a write, the change can be saved or not. Look for `Kind::UnknownOutcome`, and look
  at the data before you send it again.
- TLS offers a post-quantum key exchange, and uses it when the server supports it. Certificates still have classical
  signatures.

[SECURITY.md](SECURITY.md) says how to report a problem.

## Compatibility

The client needs Rust 1.85 or later. The tests ran with a newer one, and not yet with 1.85.
[COMPATIBILITY.md](COMPATIBILITY.md) has the versions in the tests, and what is not tested.

The client needs HonkDB 0.2.0 or later. It checks the header `Honk-Request-Check` of each answer, and refuses a server
that does not send it back. The names in the client can change before its version 1.0.

## Documents

- [Guide](docs/guide.md): each call with its rules, limits and errors. A test compares its examples with programs that
  the tests build.
- [honkdb.com/sdk/rust](https://honkdb.com/sdk/rust): the short page, with the command to install a release.
- [The server](https://honkdb.com/docs/server) and [People and apps](https://honkdb.com/docs/users): tokens, roles and TLS.
- [HonkQuery](https://honkdb.com/docs/honkquery): the query language.
- [HTTP API](https://honkdb.com/docs/api): what the client sends.
- The other SDKs: [Python](https://github.com/Alexander-Tyagunov/honkdb-python), [JavaScript and TypeScript](https://github.com/Alexander-Tyagunov/honkdb-js), [Go](https://github.com/Alexander-Tyagunov/honkdb-go), [Java](https://github.com/Alexander-Tyagunov/honkdb-java).

## Tests

This needs Rust 1.88 or later and the program `honk`, which `cargo build --release -p honk-cli` makes in the
repository of HonkDB. The script loads nothing from the network, so get the crates first:

```bash
cargo fetch --locked
scripts/check.sh ../HonkDB/target/release/honk
```

## Licence

[Apache 2.0](LICENSE)
