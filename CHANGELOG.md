# Changes

## Unreleased

- The first version of the client: `describe`, `query`, `write`, `dry_run`, `history`, `upload_file`,
  `download_file`, `backup`, `health` and `ready`.
- `edit` and `try_edit` change a record without the loss of a change that somebody else makes at the same time.
- `Change::expected` for an update or a delete, and the kind of error `RecordChanged`. It needs at
  least one field.
- The time limit of a call also covers the check of the JSON in the answer.
- An answer can have 131 levels, so each value that the server can store can be read.
- An answer that goes over a limit of the client has the code `answer_too_large`.
- `inserted_ids` has `None` only for an answer with `Lobster-Replayed: yes`.
