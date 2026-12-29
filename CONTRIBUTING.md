# Contributing

Bug reports, ideas and pull requests are welcome.

## Branches

| Branch | What it is | Who should use it |
|---|---|---|
| `stable` | The last release. Only changes when a release is made, and every release has a tag. | Everybody |
| `dev` | The next release. Tested, but names and behaviour can still change. | Who wants to try what is coming |
| `experimental` | New ideas. May break, change completely or disappear. | Who wants to think along |

Work moves in one direction: `experimental` → `dev` → `stable`. Open a pull request against `dev`. For something large or uncertain, open an issue first, or use `experimental`.

An urgent fix for a release goes to `stable`, and is then merged back into `dev`.

## Before you open a pull request

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The tests for Postgres only run when `HIVE_TEST_POSTGRES` holds the address of a server; the automatic checks on GitHub always run them.

- Add a test for what you change.
- Add a line to `CHANGELOG.md` under "Unreleased" when users will notice it.
- New parts are optional: put them behind a feature, so a small app stays small.

## Making a release

1. On `dev`: raise the version in `Cargo.toml` (also where the crates name each other), and give "Unreleased" in `CHANGELOG.md` its number and date.
2. Merge `dev` into `stable`.
3. Tag it on `stable`, for example `v0.2.0`, and push the tag. GitHub then runs all checks and makes the release with the text from the changelog.

## License

Hive is under the [MIT License](LICENSE). What you contribute goes under the same license.
