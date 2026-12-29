# hive-extras

Three plugins for the [admin panel of Hive](https://github.com/NickHemeryckeHevan/hive#admin-panel): **forms** that people make
themselves, **SEO**, and **backups**. Each is a feature of `hive`, so what you don't choose isn't in your program:

```toml
hive = { …, features = ["sqlite", "forms", "seo", "backup"] }
```

```rust
use hive::hive_extras::{Backup, Forms, Seo, SitePage};
use hive::prelude::*;

fn panel(db: Db) -> Admin {
    let admin = Admin::new()
        .plugin(Seo::new().pages(|| async {
            // The pages that your app makes itself.
            Ok(vec![SitePage::new("/articles/7").changed("2026-12-29")])
        }))
        .plugin(
            Backup::new("data/backups") // in Docker on a volume
                .database(db.clone())
                .files("data/uploads")
                .files("data/admin-plugins.json"),
        );
    Forms::new(db).panel(admin)
}
# panel(Db::memory());
```

People switch them on in the panel, under Plugins. `cargo run -p hive-extras --example site` shows all three.

## Forms

People write a form in the panel, one question per line, and read the answers there:

```text
Your name
Email (email)
Phone (phone, optional)
What is it about? (choice): An order, Something else
Message (long)
You may use this to answer me (yes)
```

There are `text`, `long`, `email`, `phone`, `number`, `date`, `choice`, `several` and `yes`. The server checks every
answer.

### On a page

One script and one tag, the same in React, Vue, Svelte, Angular and plain HTML:

```html
<script type="module" src="/_p/form/form.js"></script>
<form data-hive="contact"></form>
```

Left empty, it shows the form as people designed it in the panel, under **Form design**: move and add things, put them
side by side, choose how a question looks (buttons, cards, stars, a slider, a switch…), and style the button, the inputs,
the labels and the form itself. What they save is on the site at once, without a new build.

With something in it, the form is a container and everything between the tags is up to you:

```html
<form data-hive="contact">
  <h2>Ask us anything</h2>
  <div class="two-columns">
    <div data-field="email" data-input-class="my-input"></div>
    <label>Who are you? <input name="your-name" class="my-input"></label>
  </div>
  <p data-problem="your-name"></p>
  <div data-rest></div>
  <p data-said></p>
  <button class="my-button">Send</button>
</form>
```

| In the container | What it does |
| --- | --- |
| `<div data-field="email">` | A whole question: label, input and what is wrong. `data-look="buttons"` and `data-hint` choose how; `data-label-class`, `data-input-class` and `data-problem-class` give its parts your classes in place of ours |
| `<input name="email">` | That question, drawn by you or by a component you have. It only has to end up as an input with that name |
| `<p data-problem="email">` | What is wrong with that question |
| `<div data-rest>` | Every question without a place, so a new one in the panel is never missing |
| `<p data-said>` | How the sending goes |

The colours and sizes of the panel also work on these parts. In CSS they are variables: `--form-button-fill`, `--form-input-round`.
After sending, the form fires `hive:sent`, for a goal in your statistics. For texts in another language, or to start a form yourself, import
`connect` from the script, or copy [`web/form.ts`](https://github.com/NickHemeryckeHevan/hive/blob/dev/crates/hive-extras/web/form.ts).

- With Vite, write `<script type="module" src="/_p/form/form.js" vite-ignore>` in your `index.html`, and send `/_p` to your app while
  developing (`server.proxy`).
- CSS that people write in the panel only works inside the form and can't load anything.

Or use the addresses yourself:

| Address | What |
| --- | --- |
| `GET /_p/form/form?key=contact` | the questions and the design |
| `POST /_p/form/send?key=contact` | `{ "your-name": "Rosa", … }`; a 422 names each question with a problem |

- **It sends no mail.** It says `form.sent` to the other plugins, such as the webhook, with which form it was and
  not what someone wrote.
- **Privacy**: each form says how many days answers stay; older ones are erased every hour. "Find a person" in the panel finds
  and erases them by email address, if the form asks for one with `(email)`.
- **Spam**: a hidden question that only programs fill in, and ten answers per minute per visitor. That stops the simple
  ones.
- Files can't be sent with a form.

## SEO

- `/sitemap.xml` and `/robots.txt`. They take the place of your own while the plugin is on.
- A description and a picture for each page, for search engines, chats and social media, and the one address of a page. They go in
  the pages that Hive sends; what a frontend draws later in the browser doesn't change them.
- One switch keeps a site that isn't ready out of search engines.
- Every day it looks at each page, as a visitor who is not logged in: broken links, slow pages, missing titles and
  descriptions, pictures without a text. The screen says what to do.

It looks at 500 pages and 2,000 other links at most, and doesn't follow links to other sites. A page that is only drawn in the browser looks
empty to it, as it does to some search engines.

## Backups

Every day or week it puts the databases and folders you named in one file, reads that file back to see that it is whole, and
throws the oldest away. Fill in a storage service that works with S3 to keep them somewhere else as well; without it they are gone when
the disk of the server breaks, and the panel says so.

The file is locked with a password (Argon2id and XChaCha20-Poly1305). **Without that password nobody can open it, so keep it outside
the server too.** To open one, on any computer:

```bash
hive backup check backup-2026-12-29-031500.hive
hive backup open backup-2026-12-29-031500.hive restored
```

It asks for the password, or reads `HIVE_BACKUP_PASSWORD`. It writes to a new folder and never over what you have: stop the app, put the
files back in their place, and start it again.

- **Only SQLite.** For Postgres, use the backups of your host or `pg_dump`.
- What your app reads from the environment, such as `HIVE_SECRET_KEY`, is not in it.
- A backup of more than 1 GB is not sent to the storage service, and sending one takes as much memory as the file is large.
- Several servers each make their own.
