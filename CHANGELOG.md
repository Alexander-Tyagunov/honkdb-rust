# Changes

## Unreleased

- The first version of the client: `describe`, `query`, `write`, `dry_run`, `history`, `upload_file`,
  `download_file`, `backup`, `health` and `ready`.
- `edit` and `try_edit` change a record without the loss of a change that somebody else makes at the same time.
- `Change::expected` for an update or a delete, and the kind of error `RecordChanged`.
