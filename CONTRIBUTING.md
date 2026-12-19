# Contributing to autocxx

Patches and bug reports are welcome. There are a few guidelines to follow.

## Getting started

Clone with `--recursive`. The engine builds a patched copy of `bindgen` from a
submodule, so a checkout without submodules does not compile.
`cargo test --workspace` runs the main test suite.

The [contributing chapter](https://autocxx.dev/contributing.html) of the manual
describes the code layout, where to start reading, how to get diagnostics out
of a failing test and how releases are made.

<!-- ANCHOR: rules -->
## Licensing

There is no contributor licence agreement. You keep the copyright in what you
write; opening a pull request offers that work under the terms autocxx's own
code carries, Apache-2.0 or MIT.

## Code reviews

All submissions, including submissions by project members, require review. We
use GitHub pull requests for this purpose. Consult
[GitHub Help](https://help.github.com/articles/about-pull-requests/) for more
information on using pull requests.

## Tests

A bug fix comes with a test that fails without it; a new feature comes with
tests covering it. Documentation, comments and pure refactors don't need new
tests.

## Use of AI

Use whatever tooling you like, AI assistance included; contributions are judged
on the result. You are the author of what you submit: you must understand the
change, be able to defend it in review and have run the tests yourself. The
same standard applies to project members. AI slop is rejected: pull requests
their submitter cannot explain and bug reports with no way to reproduce the
problem are closed without further investigation.
<!-- ANCHOR_END: rules -->

## Reporting bugs

The most useful bug report is a pull request adding a failing test.
[Reporting bugs](https://autocxx.dev/reporting_bugs.html) explains how to write
one, and what to send when that isn't possible.

## Community guidelines

This project has a [code of conduct](CODE_OF_CONDUCT.md).
