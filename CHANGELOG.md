# Changelog

## Unreleased

- Hive is now under the MIT License: anybody can use it for anything, as long as the copyright notice stays.
- Three branches: `stable`, `dev` and `experimental`. See `CONTRIBUTING.md`.

## 0.1.0 (2026-12-29)

The first release.

- **Core**: Flask-style routes, blueprints, hooks, error pages and request globals on tokio and hyper;
  sessions, templates, static files, uploads, WebSockets, an admin panel and a test client.
- **Safe by default**: `Cors`, `SecurityHeaders`, `RateLimit`, `Compression`, `Health`, `RequestLog`
  and an id for every request.
- **Checked input**: `#[derive(Schema)]` with `#[check(...)]` answers 422 with a problem per field.
- **API docs**: `ApiDocs` gives a page to try every route, OpenAPI, and a typed TypeScript client
  (`hive types`).
- **Data**: `Db` for SQLite and Postgres, with migrations and transactions.
- **Background**: `background(...)`, `#[job]`, `#[every("5m")]`, `#[daily("03:00")]`, and live updates
  with `Events` and `Live`.
- **CLI**: `hive new`, `hive run --debug`, `hive routes`, `hive types`, `hive openapi`.

Good to know: rate limits and `Live` work per server, and a job can run more than once if a server
stops halfway.
