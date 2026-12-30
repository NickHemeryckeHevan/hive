# hive-extras

Plugins for the [admin panel of Hive](https://github.com/NickHemeryckeHevan/hive#admin-panel). Each is a feature of `hive`, so what
you don't choose isn't in your program:

| Plugin | Feature | What it does |
| --- | --- | --- |
| [`Forms`](#forms) | `forms` | Forms that people make and design in the panel, with the answers |
| [`Seo`](#seo) | `seo` | A sitemap, descriptions, and a daily look for broken links and slow pages |
| [`Backup`](#backups) | `backup` | Locked backups, here and at a storage service |
| [`Cookies`](#cookies-and-privacy) | `cookies` | Asks before something is loaded that needs consent |
| [`Privacy`](#cookies-and-privacy) | `privacy` | What the site does with data about people, and a page about it |
| [`Images`](#pictures) | `images` | Sends pictures as smaller WebP copies |
| [`Translations`](#translations) | `languages` | Change and translate the texts of the site |
| [`Calendar`](#calendar) | `calendar` | What is planned, on a page and in people's own calendar |
| [`Mail`](#mail-and-newsletter) | `mail` | Sends mail by your own mail server |
| [`Newsletter`](#mail-and-newsletter) | `newsletter` | People sign up, and you write to them from the panel |
| [`TestCopy`](#a-test-copy) | `test-copy` | A second copy of the site to try things in |
| [`Staging`](#staging) | `staging` | Clients comment on a site that isn't live yet, with a picture, and you see it on a board |
| [`Tables`](#tables) | `tables` | Look in the database, and ask it questions in SQL |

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

People switch them on in the panel, under Plugins. `cargo run -p hive-extras --example site` shows them.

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

## Cookies and privacy

`Admin::new().plugin(Cookies::new())` shows a small question on the site as soon as a plugin that is on loads something that needs
consent, and not before. "No" is as easy as "Yes". For what your own pages load, write `data-src` in place of `src`:

```html
<script data-consent="statistics" data-src="https://stats.example/count.js"></script>
<a href="#" data-cookies>Change my cookies</a>
```

`Privacy::new()` lists in the panel what every plugin that is on does with data about people. From that, and from what you write in
its settings, it makes a page for visitors at `/_p/privacy/page`. It doesn't know what your own code keeps, and it is no legal advice.

## Pictures

```rust
use hive::hive_extras::Images;
use hive::prelude::*;

fn panel() -> Admin {
    // First the folder for the copies, which can be thrown away at any time.
    Admin::new().plugin(Images::new("data/images").folder("/uploads", "data/uploads"))
}
# panel();
```

JPEG and PNG pictures in that folder now go out as WebP, not wider than needed, and without what the camera wrote in them, such
as the place. The address stays the same; `/uploads/fern.jpg?w=640` gives a smaller one. The originals never change. **Only name
folders that every visitor may see.**

## Translations

```rust
use hive::hive_extras::Translations;
use hive::prelude::*;

#[get("/")]
async fn home() -> String {
    state::<Translations>().get("home.title")
}

fn app(db: Db) -> App {
    let texts = Translations::new(db)
        .language("en", "English") // the first one is what you write in your code
        .language("nl", "Nederlands")
        .text("home.title", "Welcome");
    App::new().with(Admin::new().plugin(texts.clone())).state(texts)
}
# app(Db::memory());
```

People change and translate those texts in the panel, and it is on the site at once. A frontend gets them with
`<script type="module" src="/_p/text/text.js"></script>` and `<h1 data-text="home.title">`.

## Calendar

`Calendar::new(db).panel(Admin::new())` adds a list of events to the panel. On any page:

```html
<script type="module" src="/_p/calendar/calendar.js"></script>
<div data-hive-calendar></div>
<div data-hive-calendar="month"></div>
```

People can add it to the calendar on their phone with `/_p/calendar/calendar.ics`, and it stays up to date there.

## Mail and newsletter

```rust
use hive::hive_extras::{Letter, Mail, Newsletter};
use hive::prelude::*;

#[post("/order")]
async fn order() -> Reply {
    let letter = Letter::new("ada@example.com", "Your order").text("It is on its way.");
    state::<Mail>().send(letter).await?;
    Ok("Thank you".into_response())
}

fn app(db: Db) -> App {
    let mail = Mail::new();
    let admin = Admin::new().plugin(mail.clone());
    App::new()
        .with(Newsletter::new(db, mail.clone()).panel(admin))
        .state(mail)
}
# app(Db::memory());
```

People fill in a mail server (SMTP) in the panel. It can also tell you when something happens, such as `form.sent`.

To sign up for the newsletter, a page needs no script:

```html
<form method="post" action="/_p/letter/join">
  <input name="email" type="email" aria-label="Email" required>
  <button>Sign up</button>
</form>
```

- Someone only gets it after pressing a button in a first mail, and every newsletter has a link to stop.
- It is sent bit by bit, as fast as your mail provider allows, and goes on where it was after a restart.
- It doesn't count who opens it or what they click.
- Whether mail ends up as spam depends on your domain: set up SPF, DKIM and DMARC at your provider.

## A test copy

```rust
use hive::hive_extras::TestCopy;
use hive::prelude::*;

fn panel(db: Db) -> Admin {
    Admin::new().plugin(
        TestCopy::new("data/test") // where the copy is kept
            .database(db)
            .files("data/uploads") // copied
            .reads("static")       // the same files, as nobody changes them
            .env("PAYMENT_KEY", ""), // other settings than the real site has
    )
}
# panel(Db::memory());
```

One button starts the same program next to the real one, with a copy of its data, at a port of its own. In it, plugins that send
something or cost money are off, the secrets of the panel are left out, and only people who log in to the panel can see it. In your own
code, `is_test_copy()` says where you are. It works with SQLite, on a server where the app may start programs.

## Staging

For a site that isn't live yet. Your client sees something, presses "Comment", takes a picture of the page, marks what they
mean and writes it down. In the panel it is a ticket on a board, so everybody sees who works on what, and since when.

```rust
use hive::hive_extras::Staging;
use hive::prelude::*;

fn panel(db: Db) -> Admin {
    Admin::new().plugin(Staging::new(db))
}
# panel(Db::memory());
```

Switch it on under Plugins, and make a link for each person under Staging, "Who may comment". The link opens the site and
shows the button. Without a link, people don't see the site at all. You can switch that off. `/health` always answers, and
search engines are told to stay away.

The board has four columns: To do, Doing, To check and Done. Drag a ticket, or press Start: from then on it is yours. "Who and
when" shows what each person works on, and the last 14 days. In "To check" the client gets two buttons on the site: "This is good"
and "Not yet". Your notes stay in the panel, unless you tick "The client sees this".

The browser asks people before it gives a picture of the tab. Where it can't make one, such as on a phone, they choose a picture.

### From your own frontend

On pages that Hive sends, the button is there by itself. A frontend at another address needs one line:

```html
<script src="https://staging.example.com/_p/staging/button.js" defer></script>
```

Fill in that address in the plugin's settings, so the links go there, and allow it: `app.with(Cors::allow("https://www.example.com"))`.
People who aren't logged in and have no link don't see the button. Hive can't close a site that it doesn't send itself.

Want your own button? Switch "Show the button on every page" off, load the same file, and give your button `data-hive-staging`, or call
`hiveStaging.open()`. `await hiveStaging.shoot()` gives a picture, and `await hiveStaging.send({ text, picture })` sends a comment.

Or use no script of ours, only the address:

```js
await fetch('/_p/staging/comment', {
  method: 'POST',
  headers: { 'content-type': 'application/json' },
  body: JSON.stringify({ text: 'This button should be green', page: location.pathname }),
}) // { "number": 12 }
```

| Address | What it does |
| --- | --- |
| `GET /_p/staging/me` | Who is here: `{ "name": "Anna" }`, or `null` |
| `GET /_p/staging/comments?page=/shop` | The comments on a page, with your answers |
| `POST /_p/staging/comment` | A new one: `text`, and if you like `page`, `picture` (a `data:` address of a PNG, JPEG or WebP, at most 8 MB), `area` (`x`, `y`, `w`, `h`, from 0 to 1) and `element` |
| `POST /_p/staging/answer` | `{ "number": 12, "good": true }`, or `false` with a `text` |

At another address, send what comes after `?review=` in the link along as `Authorization: Bearer …`. Our script does that by itself.

Your code can listen to `staging.comment` and `staging.moved`, for example with the `Webhook` plugin. What is done is deleted after 90 days, or
as many as you choose.

Use it on the database of the staging server itself. A [test copy](#a-test-copy) is made new each time, and then the comments in it are gone.

## Tables

`Admin::new().plugin(Tables::new(db))` shows the tables of SQLite or Postgres in the panel: search, sort, ask a question in SQL and
save the answer for a spreadsheet. **Only people with full rights can use it.**

- It only reads, and the database itself guards that. `Tables::new(db).may_change()` adds a separate button that changes data.
- With the feature `mongodb`, `.mongo(mongo)` adds the collections of MongoDB, or `Tables::of_mongo(mongo)` shows only those. They can only
  be read.
- It shows everything in the database, also what your app keeps secret, such as password hashes.
- A question takes at most 15 seconds. On Postgres, some functions can do more than read if the user of your app is a superuser, so
  don't give it such a user.
