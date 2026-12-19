# Contributing

Thank you for your interest in SalTyDB.

SalTyDB is offered under the GNU Affero General Public License, version 3, and under a
commercial license ([COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md)). To keep both possible, a
contribution can be accepted only on the following terms.

## Contributor terms

By submitting a contribution (code, documentation, tests or any other material) to this
project, you agree that:

1. The contribution is your original work, or you otherwise have the right to submit it on
   these terms, and it does not knowingly include material under a license that conflicts with
   them.
2. You grant Tyler Salminen, and anyone who later holds the copyright in SalTyDB, a perpetual,
   worldwide, non-exclusive, royalty-free, irrevocable license to use, copy, modify, distribute,
   sublicense and relicense your contribution, under the GNU Affero General Public License and
   under any other terms, including commercial licenses.
3. You grant the same persons a perpetual, worldwide, non-exclusive, royalty-free, irrevocable
   license under any patents you hold that your contribution would otherwise infringe, to make,
   use, sell and distribute it as part of SalTyDB.
4. You keep the copyright in your contribution and may use it in any other way you choose.
5. If your employer has rights to what you create, you have its permission to contribute on
   these terms.

To accept these terms, post a comment on your pull request with this line on its own:

```
I have read CONTRIBUTING.md and agree to its contributor terms.
```

A check on every pull request waits for that comment from the pull request's author, and a pull
request is merged only once it has passed.

## How to contribute

* Open an issue to discuss a change before a large pull request.
* Keep changes focused; include tests for behavior you change.
* `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` must pass,
  and the test suites with them (`docs/testing.md`).
