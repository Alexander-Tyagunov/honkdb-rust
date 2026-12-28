# Changes

## 0.1.0

- The first version of the client: `describe`, `query`, `write`, `dry_run`, `history`, `upload_file`,
  `download_file`, `backup`, `health` and `ready`.
- `edit` and `try_edit` change a record without the loss of a change that somebody else makes at the same time.
- `Change::expected` for an update or a delete, and the kind of error `RecordChanged`. It needs at
  least one field.
- The time limit of a call also covers the check of the JSON in the answer.
- The time limit of a call also ends when the clock of the computer says so, for example after a sleep. The client
  checks this directly before it sends.
- An answer can have 131 levels, so each value that the server can store can be read.
- An answer that goes over a limit of the client has the code `answer_too_large`.
- `inserted_ids` has `None` only for an answer with `Honk-Replayed: yes`, and `WriteResult::replayed` is true for it.
- `Options::write_keys` gives each `write` and each run of `edit` its own key, so that the client can safely send it
  again after a lost answer. It is off without the option.
- `Change::add_fields` adds fields to a collection that exists, with `fill` and `roles_can_use`. The results of `write`
  and `dry_run` have `added_fields` and `second_links`, with `None` for "not told". The kind of error
  `RolesCanUse` tells that a person must decide first.
- `File` and `FileInfo` have `sha256`. A download with another hash than the one of the server is an error with the code
  `file_hash_mismatch`.
- `upload_file_expecting` saves a file only when the field has the expected file or no file. `Change::expected` accepts
  the hash of a file.
- `info` tells the version of the server and which changes of a collection it knows.
- `WriteResult` and `DryRunResult` have `other`, with the members of an answer that this version does not read.
- `Change::rename_field` and `Change::rename_collection` give another name, and `Change::reuse_names` permits an old one
  again. The results of `write` and `dry_run` have `renamed`, and a dry run has the texts `outside`, `older_versions`
  and `reuse_risk`.
- The kind of error `SavedAnswerUnavailable` tells that a write with a key is saved, but its answer cannot be shown.
- `WriteResult` has `note`, a text for a person who erases data, and `schema_kept` for an undo. `DryRunResult` has
  `roles_changed` and `schema_kept`, and an entry of the history has `renamed`.
- After an error with a code that this version does not know, the outcome of a write is unknown.
- `remember`, `recall` and `forget` for the agent memory, which is a draft. The
  results of `write` and `dry_run` have `notes`, `info` has `memory`, and the kind of error `NoteExists` tells that
  another note has the topic.
- `schema` gives the collections and fields as types.
- `export` gives all rows of a query, one after the other, and an error when some are missing.
- `load` and `dry_run_load` send many changes in one transaction, with labels for links between new records. `info` has
  the limits `request_bytes` and `load_bytes`.
- `try_pattern` explains a pattern, and tries it on texts and on the values of a field.
- Notes of the agent memory can have `links` to other notes, and `Vector` finds notes with the numbers of your own
  model.
- The client knows the codes `already_used`, `role_in_use` and `wrong_signature` of HonkDB. A write with one of them
  saved nothing.
- `content` reads the content of a website, which is a draft in HonkDB. `write` and `dry_run` take its operations, and
  their results have `content`. Before, the client refused a null `expected` of `publish`, `go_back` and `set_type`.
- The module `website` has a type for each operation on the content of a website, and for its result.
- `Value`, `Record`, `Json` and `Change` take a `serde_json::Value`, and `Json::read` makes a type of your program from
  an answer. So nothing goes through a text that your program makes.
- The client knows the operations `set_settings` and `delete_settings`, and the codes `no_content` and `content_exists`.
  Before, it refused the `expected` of `delete_type`.
- A note can be about one record, with `about` and `record`, and name its proof in `cites`. `Recall` has `record`,
  `ids` and `steps`, and `steps` of the answer tells how the server came to each note.
