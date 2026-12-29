# Compatibility

## Server

The client uses version 1 of the HTTP API of HonkDB.

The client needs HonkDB 0.2.0 or later. The first public version is 0.4.0. The server must return the header
`Honk-Request-Check`. Some test builds with the number 0.1.0 also send the header. So the client does not compare
versions: it checks the header of each answer.

Without the right header, each call fails with the code `request_check_failed`, and a write has an unknown outcome.
An old server is not the only possible cause: a proxy can remove the header or mix up answers. No option turns the
check off.

The last complete run of the tests was with this version of HonkDB:

| | |
| --- | --- |
| Commit | `e3293df071407a8ef33d81de34f1b87ef18ac74fa86b739382afa2fae6274286` |
| Version | 0.4.1 |
| SHA-256 of the program for the tests | `0495a0c5b55d3bca280d62d731ebc7be9df2a4d9ac77346b7d58e42dbf0e8c74`, a debug build for Linux |
| Shared cases of the API | 1.29, from the commit `4332b492988cf1ffb2a193590e5095aea196536ab8b3c69ce7508ddfd84cd887` |

`conformance/` has an unchanged copy of the shared cases 1.29 and of `openapi.yaml`, from the commit
`4332b492988cf1ffb2a193590e5095aea196536ab8b3c69ce7508ddfd84cd887`. `tests/conformance.rs` runs 448 of the 620 cases. Six
of them need the signature of a person, and the test sends these without the client. It lists each of the others with
the reason, for example because the client writes the header itself.

### New fields and hashes of files

The engine marks these parts as drafts, so their form can still change. An older server does not have them:

| Part of the client | With an older server |
| --- | --- |
| `Change::add_fields` | the server refuses the write. `schema_changes` of `Client::info` is empty |
| `added_fields` and `second_links` | empty. `None` after `add_fields`, when the answer has no `added_fields` |
| `File::sha256` and `FileInfo::sha256` | `None`, and a download is not compared with a hash |
| `Client::upload_file_expecting` | the server refuses the upload, and saves nothing |
| the hash of a file in `Change::expected` | the server refuses the write |

The client refuses an empty `fill` and a `fill` that is null. A server accepts an empty object there.

`edit` does not work with a field of the type `file`, also when the server gives a hash.

### Other names

The engine marks renames as a draft too. An older server does not have them:

| Part of the client | With an older server |
| --- | --- |
| `Change::rename_field` and `Change::rename_collection` | the server refuses the write. `schema_changes` of `Client::info` does not have them |
| `Change::reuse_names` | the server refuses the write |
| `renamed` | empty. `None` after a rename, when the answer does not have it |
| `WriteResult::schema_kept` | `Some(false)`, also when the structure stays |
| `note`, `outside`, `older_versions`, `reuse_risk` and `roles_changed` | `None` |

The client refuses `reuse_names` without a name, and null in its place, in `add_fields` and in both renames. In
`create_collection` and `set_computed`, the server decides about it when it does not come from `Change::reuse_names`.

### Agent memory

The engine marks agent memory as a draft, so its form can still change. The version in the first table has it. A server
without it refuses the calls, and `ServerInfo::memory` is false.

The client refuses an empty part of a note, null in its place, a vector without a model or a number, and `forget`
without a version, before it sends them. `OWN_BLANK` and `OWN_VERSION` in `tests/conformance.rs` have the names of these
shared cases.

The client also refuses the `record` of a note or a recall that is not an id, an empty list of `ids`, and a blank text in
`cites`.

### Content of a website

The engine marks it as a draft. The version in the first table has `Client::content` and `content` in the results. An
older server refuses the call. A write whose answer does not tell the results has `None` there, and it is saved.

### Export and load

The engine marks both as drafts. The version in the first table has them. The client does not send an export with
`max_rows`, and refuses an empty label of a new record. An answer to a load whose numbers of inserts, updates and
deletes are not those of the request has an unknown outcome.

### Codes that the client does not know

The client says that a write saved nothing only for the codes in the list of `openapi.yaml`. After each other code, the
outcome is unknown, and the client does not send the write again. A test compares the client with this list.

One code of the list means that the write is saved: `saved_answer_unavailable`. The client reports it as
`Kind::SavedAnswerUnavailable` only when it comes with the status 409, for a write that had a key. Otherwise the outcome
is unknown. An older server gives `not_allowed` in its place after a lost answer, and then the outcome is unknown too.

### Writes that are sent again

`Options::write_keys` needs a server that gives a time in `idempotency` of `/v1/info`. The client reads this before the
first write and again after 10 minutes. Another server gets each write without a key and only one time.

The API at the commit above permits a second try of a write with a key, also when the answer has no right
`Honk-Request-Check`: on a new connection, with the same key and the same bytes, with a new check value, and before
the time of the key ends. The client does it in this way, and only in the first half of that time. It reports an unknown
outcome when no try gets a good answer or the answer that the write is saved. A write without a key gets no second try.

HonkDB 0.1.0 cannot open a database after the first write with a key.

### Numbers in a `json` value

The server keeps the text of each number, with at most 1,000 digits and an exponent from -400 to 400. Some earlier
builds keep only whole numbers from -2^63 to 2^64 - 1 exactly, and round each other number to a 64-bit float. The test
`a_json_number_keeps_each_digit` shows what a server does.

### Floats and `edit` with an older server

An older server does not read each float exactly. So it can answer `record_changed` although nobody changed the
record, when a field with the type `float` is in the list of `edit` or in `Change::expected`. Nothing is overwritten
then, but the change is not saved. The test `the_server_finds_its_own_floats_equal` shows if a server reads floats
exactly.

### Ids

- In `inserted_ids` of a write, `"0"` means "no id", and `WriteResult::inserted_ids` has `None` for it. The other ids
  keep their places. The server uses it only when it repeats the answer to a write with an `Idempotency-Key`. The
  answer then has the header `Honk-Replayed: yes`, and `WriteResult::replayed` is true. Without this header, or with
  it twice, `"0"` is wrong here too.
- In each other place of an answer, `"0"` is not an id, and the answer is wrong. This is also so for a link.
- An id in an answer has no zero in front, so an answer with `"01"` is wrong.
- `defaults` can leave out a new record.

A wrong answer to a write that was sent gives an unknown outcome.

A result can have 0 in a column of the type `int`, also when the column has the name `id`.

The client refuses the id 0 and an id with a zero in front before it sends them, also in `Param::link` and `FilePlace`.
Only a `HistoryRequest` can have the id 0, and the server finds nothing for it. So 11 shared cases do not run with a
server. `OWN_ID` in `tests/conformance.rs` has their names, and a test shows that the client refuses each of them.

The client does not look for an id inside a `Json` object that you pass to `Change::operation` as `record` or
`expected`. The server checks it.

### Expected values

The client refuses an `expected` without a field, and null in its place, before it sends it. So 7 shared cases do
not run with a server. `OWN_EXPECTED` in `tests/conformance.rs` has their names, and the same test shows that the
client refuses each of them.

### Levels

The server can store a `json` value with 125 levels, and an answer has it inside its own lists and objects. The client
reads an answer with at most 131 levels. A request can have at most 64, which is the limit of the server.

## Rust

| | Version |
| --- | --- |
| To use the client | 1.85 or later |
| To run its tests | 1.88 or later |

The build also needs a C compiler, for `aws-lc-rs`.

The tests need a newer Rust than the client, because of `rcgen` and `time`. A program that uses the client does not get
these two crates.

## Tested

On 2026-12-28, all tests passed on Linux with an x86-64 processor, with Rust 1.97.0 and the version of HonkDB in the
first table. This included the tests with a real server, the shared cases that this client can run, and the examples.
The version before [agent memory](#agent-memory), which has [other names](#other-names), also passed `scripts/check.sh`
on macOS with an ARM processor and Rust 1.88.0, with HonkDB at the commit
`f64fd026909e30c5711dd6b1e92c1af4191413b7594e523552e15187ab6cf766`.

Not tested:

- [New fields and hashes of files](#new-fields-and-hashes-of-files) with an older server. The tests use an imitation
- [Agent memory](#agent-memory) on macOS
- HonkDB 0.2.0 and 0.3.0, which were never public
- Rust 1.85
- Windows

## Differences from the Go client

This part does not cover `edit`, `Change::expected`, `Options::write_keys`, new fields, hashes of files, other names
and `Client::info` yet. The other calls and the rules are the same. These parts differ:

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

This client has no public calls for metrics, pages and MCP.
