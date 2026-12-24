# Compatibility

## Server

The client uses version 1 of the HTTP API of LobsterDB.

It needs LobsterDB 0.1.0 or later, because the server must return the header `Lobster-Request-Check`. LobsterDB 0.1.0
is not released yet. Builds from before the release report the version 0.1.0 too, but not all of them return the
header. So the client does not compare versions: it checks the header of each answer.

Without the right header, each call fails with the code `request_check_failed`, and a write has an unknown outcome.
An old build is not the only possible cause: a proxy can remove the header or mix up answers. No option turns the
check off.

Tested commits of LobsterDB: none yet. The tests have not run yet.

The tests are written for this version of LobsterDB:

| | |
| --- | --- |
| Commit | `53f76d83ab85d01c16a49db8d714403e9bb116c5e588160e3fbdf5682c4ffc3b` |
| SHA-256 of the program for the tests | `48b01141a5dfc5f192bc94d3e83e5b9fb0977408311e7bf2be663444f2faa1b6` |
| Shared cases of the API | 1.1, from the same commit |

`conformance/` has an unchanged copy of these cases and of `openapi.yaml`. `tests/conformance.rs` runs 98 of the 219
cases. It lists each of the others with the reason, in most cases because the client has no call for the route.

The server at this commit rounds a number with many digits inside a `json` value, so the test
`a_json_number_keeps_each_digit` does not run.

### `edit` needs a later server

The server at this commit does not read each float exactly. So it can answer `record_changed` although nobody changed
the record, when a field with the type `float` is in the list of `edit` or in `Change::expected`. Nothing is overwritten
then, but the change is not saved. Use `edit` with a server that reads floats exactly. The test
`the_server_finds_its_own_floats_equal` shows if a server does.

### From a later version of the API

These rules for ids come from a later version of the API than the commit above, and the shared cases do not have them:

- In `inserted_ids` of a write, `"0"` means "no id". The server uses it for a write that is repeated with its
  idempotency key, for a new record that the token can no longer read, and for a record whose values were removed for
  ever. `WriteResult::inserted_ids` has `None` for it. The other ids keep their places, and the write is saved all the
  same. This client sends no idempotency key.
- In each other place of an answer, `"0"` is not an id, and the answer is wrong. This is also so for a link.
- An id in an answer has no zero in front, so an answer with `"01"` is wrong.
- `defaults` can leave out a new record.

A result can have 0 in a column of the type `int`, also when the column has the name `id`.

The client also refuses a wrong id in a `Change` before it sends it. So the shared case "an id with a zero" does not
run.

## Rust

| | Version |
| --- | --- |
| To use the client | 1.85 or later |
| To run its tests | 1.88 or later |

The build also needs a C compiler, for `aws-lc-rs`.

The tests need a newer Rust than the client, because of `rcgen` and `time`. A program that uses the client does not get
these two crates.

## Tested

On 2026-12-24, `scripts/check.sh` passed on macOS with an ARM processor, Rust 1.88.0 and the server above. This includes
the tests with a real server, the shared cases that this client can run, and the examples.

Not tested:

- `edit`, `try_edit` and `Change::expected`, which are newer than this run
- Rust 1.85
- Linux and Windows

## Differences from the Go client

This part does not cover `edit` and `Change::expected` yet. The other calls and the rules are the same. These parts differ:

| | Go | Rust |
| --- | --- | --- |
| End a call early | with a `context` | only with a time limit |
| Close connections that wait | after some time | with the next call, `close` or the drop of the client |
| `Decimal` | also gives a fraction for calculations | gives the exact text |
| A date that does not exist | an error when it is sent | cannot be made |
| A timestamp in an answer with more than microseconds | keeps nanoseconds | an error |
| A damaged certificate beside a good one in the PEM text | is ignored | an error |

### Values that are not set

Go uses 0 or an empty text for "not set". Rust uses `None`, or a function that you do not call. This is a difference
in form.

In a request, Rust sends 0 and an empty text, and the server decides what they mean. For example, it refuses a history
with the limit 0. Go does not send them:

| Go | Rust | Not set |
| --- | --- | --- |
| `Query.MaxRows` | `Query::max_rows` | the limit of the server |
| `Query.Zone` | `Query::zone` | the time zone of the database |
| `WriteOptions.Reason` | `WriteOptions::reason` | no reason |
| `HistoryRequest.Collection`, `ID` | `HistoryRequest::collection`, `id` | not only one record |
| `HistoryRequest.Change` | `HistoryRequest::change` | not only one change |
| `HistoryRequest.Before` | `HistoryRequest::before` | from the newest change |
| `HistoryRequest.Limit` | `HistoryRequest::limit` | the limit of the server |
| `NewFile.Type` | `NewFile::media_type` | the server takes the type from the name |

`upload_file` sends the media type as a header, so there the client itself refuses an empty one. It also refuses a
negative number in `HistoryRequest`.

In an answer, Rust gives `None` for a part that the server left out. Go gives 0 or an empty text:

| Go | Rust |
| --- | --- |
| `WriteResult.Change`, the number from `UploadFile` | `WriteResult::change`, the number from `upload_file` |
| `Stats.Plan`, `Scanned`, `Elapsed` | `Stats::plan`, `scanned`, `elapsed` |
| `HistoryEntry.By`, `Reason`, `Undoes` | `HistoryEntry::by`, `reason`, `undoes` |
| `RequestID` of each result | `request_id` of each result |
| each part of an error, such as `Op`, `Status` and `Code` | the same part, such as `Error::op`, `status` and `code` |

When a number is missing that the server must send, such as `more`, Go gives 0, and Rust gives an error.

Neither client has calls for `/v1/info`, the schema, load, export, metrics, pages and MCP.
