# Changelog

## Unreleased

- Hive is now under the MIT License: anybody can use it for anything, as long as the copyright notice stays.
- Three branches: `stable`, `dev` and `experimental`. See `CONTRIBUTING.md`.
- **Admin panel, new look**: the first screen has a cell for everything there is to manage, with a
  badge for what waits (`#[admin(icon = "…", group = "…", waiting("status", "new"))]`, `Admin::cell`).
  The lists and forms keep their addresses.
- **Fronts**: the panel as a component for React, Vue, Svelte and Angular, on a JSON API
  (`Admin::front`, `hive admin front --write`).
- **Plugins**: a store in the panel to switch features on, with settings that can be put back, jobs,
  warnings, public addresses, events and a search for what is kept about a person (`Admin::plugin`,
  `Plugin`). Hive brings `Redirects`, `Maintenance` and, with the feature `admin-webhook`, `Webhook`.
  `Admin::full_rights` says who may change them.
- **Plugins that people upload** (feature `admin-uploads`, `Admin::uploads`): a `.wasm` file that runs in a
  sandbox, and only after someone with full rights saw what it asks for and said yes. The new crate
  `hive-plugin` is for making one; `examples/uploaded-plugin` is an example.
- **Undo**, a plugin: a button after everything people add, change or delete in the panel, and a history of
  who did what. Your own `AdminStore` can say how an item comes back (`add`, `comes_back`, `put_back`).
- **Logging in with Google or Microsoft** (feature `admin-sign-in`), a plugin with a list of who may come in.
- **Hexashop** (feature `shop`): a small shop as a plugin, with products, stock, orders, VAT, discount codes and
  payments by Mollie, Stripe, bank transfer or at the counter, on SQLite or Postgres. `web/hexashop.ts` is the
  cart for any frontend.
- **Forms, SEO and backups** (features `forms`, `seo` and `backup`, in the new crate `hive-extras`): forms that people make in
  the panel, design there, and put on a page of any frontend with one tag, also in a layout of their own; a sitemap, descriptions and a daily check of every page; and locked backups of SQLite and folders, also to S3.
  `hive backup open` opens one.
- **Nine more plugins** in `hive-extras`, each a feature of its own: a cookie question (`cookies`), a privacy overview (`privacy`), smaller
  pictures (`images`), translations (`languages`), a calendar (`calendar`), mail and a newsletter (`mail`, `newsletter`), a test copy
  of the site (`test-copy`), and looking in the database (`tables`).
- **Staging** (feature `staging`): clients comment on a site that isn't live yet, with a picture of the page, and each comment is a
  ticket on a board that shows who works on what, and since when.
- **Cache** (features `cache` and `redis`): `cache().get_or(…)`, in memory or in Redis, also for sessions.
- **MongoDB** (feature `mongodb`), with the official driver, and `MongoTable` for the panel.
- `hive new --postgres`: a project on Postgres, with a `compose.yaml` that starts it.
- `Db::look`: answers a question in SQL that a person typed, and can't change anything.
- `Head::script_with`: a script with data that it reads, such as `data-site`.
- `Screen::page` and `Plugin::on_panel`: a plugin can show a page of its own in the panel, in every front.
- `Plugin::page_head`: tags for the `<head>` of one page. `Head::property` is for `og:` tags.
- `#[admin(no_add)]`: people can change and delete items in the panel, but not add one.
- The pages of the panel have a stricter `Content-Security-Policy`.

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
