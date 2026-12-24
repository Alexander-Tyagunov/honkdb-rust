# Compatibility

## Server

The client uses version 1 of the HTTP API of LobsterDB.

It needs a server that supports the header `Lobster-Request-Check`. With another server, each call fails with the
code `request_check_failed`, and a write has an unknown outcome. The text of the error names this header. No option
turns this off.

Tested commits of LobsterDB: none yet.

## Rust

| | Version |
| --- | --- |
| To use the client | 1.85 or later |
| To run its tests | 1.88 or later, because of `rcgen` |

## Not tested

- A real server. The tests for it are in `tests/server.rs`.
- Rust 1.85
- Linux and Windows
- The shared test cases of the API

## Differences from the Go client

The calls and the rules are the same. These parts differ:

| | Go | Rust |
| --- | --- | --- |
| End a call early | with a `context` | only with a time limit |
| Close connections that wait | after some time | with the next call, `close` or the drop of the client |
| `Decimal` | also gives a fraction for calculations | gives the exact text |
| A date that does not exist | an error when it is sent | cannot be made |
| A timestamp in an answer with more than microseconds | keeps nanoseconds | an error |
| A damaged certificate beside a good one in the PEM text | is ignored | an error |

Neither client has calls for `/v1/info`, the schema, load, export, metrics, pages and MCP.
