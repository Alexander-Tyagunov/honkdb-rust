//! The client for a HonkDB server.
//!
//! ```no_run
//! use honkdb::{Client, Query};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let db = Client::new("https://db.example.com", &std::env::var("HONK_TOKEN")?)?;
//! let result = db.query(&Query::new("orders | sort -total | take 10"))?;
//! println!("{} orders", result.rows.len());
//! # Ok(())
//! # }
//! ```
//!
//! The client repeats a read after a broken connection or a busy server. When the
//! answer to a write is lost, the error is [`Kind::UnknownOutcome`]. The client repeats a write only with
//! [`Options::write_keys`].
//!
//! To change a record, start with [`Client::edit`]: it does not overwrite a change of somebody else.
//!
//! It connects only to the given address, uses no proxy, follows no redirect and always checks the
//! certificate. Plain http works only for this computer.
//!
//! Each type with data shows only a summary with `{:?}`, so a log cannot show the data by accident.
//!
//! This crate talks to a server. The crate `honk-core` is another thing: it opens the file of a database
//! itself, in your own process.

// A test can stop at the first surprise.
#![cfg_attr(
    test,
    allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)
)]

// The tests in the crate use the same small server as those outside, which know the crate by its name.
#[cfg(test)]
extern crate self as honkdb;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

mod address;
mod answer;
mod client;
mod conn;
mod content;
mod edit;
mod error;
mod export;
mod files;
mod http;
mod json;
mod key;
mod load;
mod memory;
mod moment;
mod options;
mod pattern;
mod request;
mod scan;
mod schema;
mod time;
mod transport;
mod value;
pub mod website;
mod write;

pub use answer::{
    AddedField, Backup, Defaults, DryRunResult, History, HistoryEntry, HistoryRequest, QueryResult,
    RecordChange, Renamed, Roles, SecondLink, ServerInfo, State, Stats, WriteResult,
};
pub use client::Client;
pub use content::Content;
pub use error::{Error, Kind};
pub use export::Export;
pub use files::{ExpectedFile, File, FileHash, FileInfo, FilePlace, NewFile};
pub use load::{LoadDryRun, LoadOptions, LoadResult};
pub use memory::{NewNote, Note, Recall, RecallResult, RecallStep, SavedNote, Until, Vector};
pub use options::Options;
pub use pattern::{Pattern, PatternColumn, PatternExample, PatternFit, PatternPart, PatternResult};
pub use request::{Change, Param, Query, WriteOptions};
pub use schema::{
    Schema, SchemaCaller, SchemaCheck, SchemaCollection, SchemaComputed, SchemaField, SchemaHistory,
};
pub use time::{Appointment, Date, Timestamp};
pub use value::{Decimal, Json, Record, Value};
