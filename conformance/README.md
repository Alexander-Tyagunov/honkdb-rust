# Conformance tests of the HTTP API

These files have requests, and the answers that [the contract](../../docs/api/README.md) wants. A test in
Rust, `crates/honk-cli/tests/conformance.rs`, starts a real `honk serve` for each file and checks all
cases. The tests of an SDK can read the same files.

```bash
cargo test -p honk-cli --test conformance
```

## A copy for an SDK

The repository of an SDK keeps a copy of this folder, and does not load it from the network in its tests.

- [VERSION](VERSION) has two numbers. The first is the version of the API, as in `Honk-Api-Version` and `openapi.yaml`. The second
  grows with each change of a file here.
- [SHA256SUMS](SHA256SUMS) has the SHA-256 of each other file.

To take a version, select a commit of HonkDB and use its complete hash. A branch can change:

```bash
git -C ../HonkDB archive COMMIT tests/conformance | tar -x
```

1. Replace the complete old folder, so that no removed file stays.
2. Write the hash of the commit in a file beside the folder, for example `tests/conformance.commit`. The sums show a damaged or changed copy.
   Only the hash shows where it comes from.
3. In the tests of the SDK, compare the sums first, and stop when one is different:

```bash
cd tests/conformance && shasum -a 256 -c SHA256SUMS
```

4. Test against a server of the same commit or a later one with the same first number in `VERSION`. Do not change a file in the copy: change it here.
5. Keep the line ends. In `.gitattributes`, write `tests/conformance/* text eol=lf`.

After a change here, raise the second number in `VERSION` and write the sums again. A test looks at both:

```bash
cd tests/conformance && shasum -a 256 README.md VERSION *.*json > SHA256SUMS
```

## The list of the parts

[parts.ndjson](parts.ndjson) says which part of HonkDB has which feature. Each line is one JSON object:

| `kind` | `name` | The other members |
| --- | --- | --- |
| `operation` | an `op` of `/v1/write` | `desktop`, `web`: the server of the web app permits it, `mcp`, `sdk` |
| `address` | a path of the server | `sdk` |
| `word` | a stage, a function or an operator of HonkQuery | `desktop`, `web`: the editor suggests it. `mcp`: the help of the tool `query` has it |
| `answer` | `/v1/info` or `/v1/schema` | `members`: the path of each member of the answer |

A part has one of these states:

- `yes`: it has the feature.
- `raw`, only for `sdk`: a program can send the operation as an object, and the SDK has no function for it.
- `no: REASON`: it does not have the feature on purpose.
- `later: REASON`: the feature is missing. A release has no such line without the approval of the owner.

`crates/honk-cli/src/serve/tests/parts.rs` compares the list with the code. An operation, an address, a word or a member
without a line stops the tests, and also a `yes` that the code does not have. Write the line in the commit that adds the feature.

The tests here cannot see an SDK. In its own tests, an SDK has a table with its function for each operation and address. The names in
the table must be the ones with `"sdk": "yes"`. Thus a new copy of this folder shows what the SDK must add.

A published frame refuses an answer with an unknown member. Change the frames before you add one, and release both together.

## The language

[language.json](language.json) has queries in HonkQuery. **The same query gives the same columns, types, rows and place of an error on each path.**
More tests run its cases: `remote.rs` with `honk query` on a file and over `ssh://`, `mcp.rs` with the tool `query`, `web/tests/language.rs` with the web
app, and `tests/language.rs` in `honk-app` with the desktop app, which has no parameters and no zone for a query. An SDK runs them with its own function
for a query. Add a case here when you change the language.

Only the `message` of an error can be different: the one of the server has no value, because programs write it to a log.

## Before the cases

[setup.json](setup.json) is the start of each file: `options` for `honk serve`, the `changes` that the
owner of the file makes before the server starts, with `honk schema apply`, `tokens` with their roles, `people` with the names of the tokens
that belong to a person, and `knowledge` with the right of a token to the notes of agents. A person joins with a one-time password. A file can add its own `options`. A file with
`other` needs a second server: its database gets these changes too, and **each case must give the same answer
on both**. That shows that hidden data changes nothing. Do not compare `Date`, `Honk-Request-Id` and the `version` of
`/v1/schema`: for a token with a role of the database, each server has another version.

The server needs `--memory 512` or more, or a computer or container with 732 MiB. With less, its largest request is smaller, and the
case "the limits for a client" fails.

## A case

The cases of a file run in their order on one database.

| Member | |
| --- | --- |
| `name` | one time in a file |
| `method`, `path` | without a method, it is `POST` |
| `token` | a name from `tokens`. Without it, the request has no `Authorization` |
| `json` | the body |
| `parts` | the body as text, from strings and `{"repeat": "x", "times": 9}`. For bodies that a JSON library does not write |
| `headers` | a list of names and values. `$PORT` and `$TOKEN(name)` in a value or in the path get replaced. A `Host` here replaces the one of the client, and `null` leaves it out |
| `signed` | `true` when the person of the token signs the request, see [the contract](../../docs/api/README.md#a-signature). An SDK that cannot sign makes the same change with `honk schema apply` on another path, or leaves the file out from here |
| `raw` | `true` when a usual HTTP library cannot send this request. An SDK leaves the case out |
| `times` | send it this many times, and look at the last answer |
| `answer` | what must come back |

| Member of `answer` | |
| --- | --- |
| `status`, `code` | the status, and `error.code` |
| `json` | the complete body |
| `has` | a part of the body: an object can have more members, but a list must be complete |
| `lacks` | members that must be missing, for example `stats.plan` |
| `headers` | a value, `$text` for each value, or `null` when the header must be missing |
| `text` | the complete body when it is not JSON |
| `same_as` | the name of an earlier case with the same status, headers and body, apart from `Date`, `Honk-Request-Id` and the id that the client sent |

In `json` and `has`, `"$count"` is each JSON number without a fraction from 0, `"$text"` is each string that is
not empty, and `"$any"` is each value.

Each answer must also have the headers of the contract, and each error only the members of the contract.
