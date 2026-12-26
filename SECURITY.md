# Security

## Report a problem

Open a private report with **Security > Report a vulnerability** on the GitHub page of this repository. Please do
not open a public issue. Do not add a real token or real data.

There is no release yet, so only the newest commit gets corrections.

## What the client protects

The [guide](docs/guide.md#connections-and-safety) has the rules for connections, TLS and the token, and also what the
client cannot do. In short:

- An answer can come from an attacker. The client limits its size, its levels, the number of its values and
  the time to read it, and a wrong answer is an error, not a panic. The crate forbids `unsafe` code of its own.
- The token goes only to the given address, and over plain http only to this computer. It is in no error, no summary
  and no log. The client writes no log. The library that checks the certificate can report its errors through the
  crate `log`, but it never gets the token.
- A write without a clear answer is an own kind of error. The client itself sends a write again only with
  `Options::write_keys`, and then with the same random key, so that the server saves it only once. The key is in no
  error, no summary and no log.

- The hash of a file is as private as the file. It is in no error and no summary, and an upload sends it in a header and
  not in the address, because a proxy can write addresses to its log.

The name and the content of a file, and all values, come from the persons who saved them. Check them before you use
them as a path, a command or HTML.

A note of the agent memory is data that another client wrote. Do not put it into the instructions of a model. The client
shows no text of a note in an error or a summary.
