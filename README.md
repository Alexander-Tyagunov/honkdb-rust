# LobsterDB for Rust

A client for a [LobsterDB](https://github.com/Alexander-Tyagunov/LobsterDB) server. It has blocking calls and
needs no async runtime.

There is no release yet, and the names can change until then. The crate is not on crates.io.

This crate talks to a server over HTTP. The crate `lobster-core` is another thing: it opens the file of a
database itself, in your own process. Use this crate when several programs or computers share the data.

## Example

Make a token with the role `read`. Put it into the variable `LOBSTER_TOKEN` from your secret store, and the
address of the server into `LOBSTER_URL`. The client itself does not read variables.

```rust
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
```

To change a record, start with [`edit`](docs/guide.md#change-a-record). It does not overwrite a change that
somebody else makes at the same time.

## Build

The build needs a C compiler, because the TLS library `aws-lc-rs` has parts in C. TLS offers a post-quantum key exchange
and uses it when the server supports it.

## Documents

- [The guide](docs/guide.md): queries, values, changes, new fields, files, errors, connections
- [Compatibility](COMPATIBILITY.md): servers, versions of Rust, and what is not tested
- [Security](SECURITY.md): how to report a problem
- [Changes](CHANGELOG.md)

## Tests

`scripts/check.sh` runs all checks. It needs Rust 1.88 or later and the path of the program `lobster`. It loads
nothing from the network, so get the crates first:

```bash
cargo fetch --locked
scripts/check.sh ../LobsterDB/target/release/lobster
```

## License

[Apache 2.0](LICENSE)
