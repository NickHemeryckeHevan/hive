//! The plugins for the site itself: cookies, privacy, pictures, languages, the calendar, mail and the
//! newsletter. In a whole app, through their addresses, on SQLite and, with HIVE_TEST_POSTGRES, on
//! Postgres.

mod common;

use std::sync::{Arc, Mutex};

use hive::hive_admin::{Consent, Ctx, Event, Head, Need, Plugin, PluginInfo};
use hive::hive_extras::{
    Calendar, Cookies, Images, Letter, Mail, Newsletter, Privacy, Tables, Translations,
};
use hive::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use common::{add, app, databases, folder, get, in_text, run, switch_on, try_out};

#[get("/")]
async fn home() -> Html<&'static str> {
    Html("<!doctype html><html><head><title>Ferns</title></head><body>Hi</body></html>")
}

/// Loads something from elsewhere, and says something happened.
struct Counter;

impl Plugin for Counter {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("counter", "Counter").try_out()
    }

    fn needs(&self) -> Vec<Need> {
        vec![Need::LoadsInBrowser("count.example".into())]
    }

    fn head(&self, _settings: &hive::hive_admin::Settings, head: &mut Head) {
        head.needs(Consent::Statistics)
            .script_with("https://count.example/count.js", &[("data-site", "7")]);
    }

    fn events(&self) -> Vec<Event> {
        vec![Event::new("counter.full", "The counter is full")]
    }

    async fn try_out(&self, ctx: &Ctx) -> Result<String, HttpError> {
        ctx.emit("counter.full", &json!({ "count": 7 }));
        Ok("Done".to_string())
    }
}

#[tokio::test]
async fn cookies_and_privacy() {
    let admin = Admin::new()
        .plugin(Cookies::new())
        .plugin(Privacy::new())
        .plugin(Counter);
    let c = app(admin, |app| app).await;
    assert!(
        !c.get("/").send().await.text().contains("/_p/"),
        "both are off"
    );
    assert_eq!(get(&c, "/_p/privacy/overview.json").await.0, 404);
    assert_eq!(switch_on(&c, "counter", json!({})).await.0, 200);
    let own = json!({ "name": "<Fern> & co", "email": "hi@a.example", "keeps": "Orders | the taxes | 7 years" });
    assert_eq!(switch_on(&c, "privacy", own).await.0, 200);
    let (_, screen) = get(&c, "/admin/api/screens/privacy").await;
    assert!(
        screen.to_string().contains("The cookie banner is off"),
        "{screen}"
    );

    let wrong = json!({ "page": "javascript:alert(1)" });
    assert_eq!(switch_on(&c, "cookie", wrong).await.0, 422);
    let own =
        json!({ "title": "A <question>", "page": "/_p/privacy/page", "place": "In the corner" });
    let (status, said) = switch_on(&c, "cookie", own).await;
    assert_eq!(status, 200, "{said}");
    let html = c.get("/").send().await.text();
    assert!(
        html.contains("/_p/cookie/cookies.js") && html.contains("/_p/cookie/cookies.css"),
        "{html}"
    );
    assert!(!html.contains("count.example"), "only after a yes: {html}");
    let (_, all) = get(&c, "/_p/browser.json").await;
    let text = all.to_string();
    assert!(
        text.contains("A <question>")
            && text.contains("count.example")
            && text.contains("data-site")
            && text.contains("corner"),
        "{text}"
    );
    c.get("/_p/cookie/cookies.js")
        .send()
        .await
        .assert_status(200);

    let page = c.get("/_p/privacy/page").send().await.text();
    assert!(
        page.contains("&lt;Fern&gt; &amp; co")
            && page.contains("<b>Orders</b>: the taxes (kept for 7 years)"),
        "{page}"
    );
    assert!(
        page.contains("count.example</b>: Counter, only if you agreed"),
        "{page}"
    );
}

#[tokio::test]
async fn pictures_get_smaller() {
    let (pictures, copies) = (folder(), folder());
    let picture = image::RgbImage::from_fn(1200, 800, |x, y| {
        image::Rgb([(x / 5) as u8, (y / 4) as u8, ((x * y) % 97) as u8])
    });
    picture.save(pictures.join("a fern.jpg")).unwrap();
    std::fs::write(pictures.join("broken.jpg"), "no picture").unwrap();
    std::fs::write(pictures.join("notes.txt"), "secret").unwrap();
    let images = Images::new(&copies).folder("/uploads", &pictures);
    let files = StaticFiles::new("/uploads", &pictures);
    let c = app(Admin::new().plugin(images), |app| app.with(files)).await;
    let ask = async |path: &str, accept: &str| {
        let r = c.get(path).header("accept", accept).send().await;
        (
            r.status().as_u16(),
            r.header("content-type").unwrap_or("").to_string(),
            r.bytes().to_vec(),
        )
    };
    let webp = "image/avif,image/webp,*/*";
    let (_, _, original) = ask("/uploads/a%20fern.jpg", webp).await;
    assert_eq!(switch_on(&c, "images", json!({})).await.0, 200);

    let (status, kind, small) = ask("/uploads/a%20fern.jpg", webp).await;
    assert_eq!((status, kind.as_str()), (200, "image/webp"));
    assert!(
        small.len() < original.len(),
        "{} < {}",
        small.len(),
        original.len()
    );
    let (_, _, smaller) = ask("/uploads/a%20fern.jpg?w=320", webp).await;
    assert!(smaller.len() < small.len() / 2);
    let vary = c
        .get("/uploads/a%20fern.jpg")
        .header("accept", webp)
        .send()
        .await;
    assert!(
        vary.header("vary")
            .unwrap()
            .to_lowercase()
            .contains("accept")
    );

    // Who can't read it, and what is no picture.
    let (_, kind, same) = ask("/uploads/a%20fern.jpg", "image/jpeg").await;
    assert_eq!((kind.as_str(), same.len()), ("image/jpeg", original.len()));
    assert_eq!(ask("/uploads/broken.jpg", webp).await.2, b"no picture");
    assert_eq!(ask("/uploads/none.jpg", webp).await.0, 404);
    let outside = ask("/uploads/..%2f..%2fetc%2fpasswd.jpg", webp).await.0;
    assert!(outside == 404 || outside == 400, "{outside}");
}

#[get("/hello")]
async fn hello(texts: State<Translations>) -> String {
    texts.get("home.title")
}

#[get("/<language>/page")]
async fn in_language(language: String) -> Html<String> {
    let title = state::<Translations>().get("home.title");
    Html(format!(
        "<html><head><title>{language}</title></head><body>{title}</body></html>"
    ))
}

#[tokio::test]
async fn texts_in_another_language() {
    for db in databases().await {
        let texts = Translations::new(db.clone())
            .language("en", "English")
            .language("nl", "Nederlands")
            .texts([("home.title", "Welcome"), ("home.more", "Read <more>")]);
        let admin = Admin::new().plugin(texts.clone());
        let c = app(admin, |app| app.state(texts)).await;
        let site = json!({ "site": "https://a.example" });
        assert_eq!(switch_on(&c, "text", site).await.0, 200);
        let page = c.get("/admin/_tool/text/texts").send().await.text();
        assert!(
            page.contains("Read &lt;more&gt;") && !page.contains("<more>"),
            "{page}"
        );

        let save = async |language: &str, key: &str, text: &str| {
            let path = format!("/admin/_tool/text/texts?language={language}");
            c.post(&path).form(&[(key, text)]).send().await
        };
        assert!(
            save("nl", "home.title", "Welkom")
                .await
                .text()
                .contains("1 text was saved")
        );
        save("nl", "nothing", "x").await.assert_status(404);
        let say = async |path: &str, language: &str| {
            c.get(path)
                .header("accept-language", language)
                .send()
                .await
                .text()
        };
        assert_eq!(say("/hello", "nl-BE,nl;q=0.9").await, "Welkom");
        assert_eq!(say("/hello", "fr").await, "Welcome");
        let html = say("/nl/page", "en").await;
        assert!(html.contains("Welkom"), "the address says it");
        assert!(
            html.contains(r#"href="https://a.example/en/page" hreflang="en""#),
            "{html}"
        );

        assert_eq!(say("/hello?language=nl", "en").await, "Welkom");
        assert_eq!(say("/hello", "en").await, "Welkom", "it is remembered");
        let (_, all) = get(&c, "/_p/text/texts.json").await;
        assert_eq!(all["language"], "nl");
        assert_eq!(
            all["texts"],
            json!({ "home.title": "Welkom", "home.more": "Read <more>" })
        );
        // Empty: the first language again.
        save("nl", "home.title", " ").await.assert_status(200);
        assert_eq!(say("/hello", "nl").await, "Welcome");
    }
}

#[tokio::test]
async fn what_is_planned() {
    for db in databases().await {
        let c = app(Calendar::new(db).panel(Admin::new()), |app| app).await;
        let (status, wrong) = switch_on(&c, "calendar", json!({ "zone": "Brussels" })).await;
        assert_eq!(status, 422, "{wrong}");
        assert_eq!(
            switch_on(&c, "calendar", json!({ "name": "Open, days" }))
                .await
                .0,
            200
        );
        let model = get(&c, "/admin/api/models").await.1;
        let slug = model["models"][0]["slug"].as_str().unwrap().to_string();
        let event = |title: &str, repeats: &str, shown: bool| {
            json!({ "title": title, "starts": "2027-03-22T20:00", "ends": "2027-03-22T22:30", "place": "Hall; 2",
                    "about": "", "link": "/open", "repeats": repeats, "until": "2027-04-05", "shown": shown })
        };
        let (status, said) = add(&c, &slug, event("Workshop", "every week", true)).await;
        assert!(status < 300, "{said}");
        assert!(add(&c, &slug, event("Not yet", "never", false)).await.0 < 300);
        let mut wrong = event("Wrong", "never", true);
        wrong["ends"] = json!("2027-03-01T10:00");
        assert_eq!(add(&c, &slug, wrong).await.0, 422);

        let (status, all) = get(&c, "/_p/calendar/events.json?from=2027-03-23&to=2027-04-30").await;
        assert_eq!(status, 200, "{all}");
        let starts: Vec<_> = all["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["starts"].as_str().unwrap())
            .collect();
        assert_eq!(starts, ["2027-03-29T20:00", "2027-04-05T20:00"]);
        assert_eq!(all["events"][0]["ends"], "2027-03-29T22:30");
        assert_eq!(
            get(&c, "/_p/calendar/events.json?from=2020-01-01&to=2030-01-01")
                .await
                .0,
            400
        );
        assert_eq!(get(&c, "/_p/calendar/events.json?from=x").await.0, 400);

        let r = c.get("/_p/calendar/calendar.ics").send().await;
        assert!(
            r.header("content-type")
                .unwrap()
                .starts_with("text/calendar")
        );
        let text = r.text();
        assert!(text.contains("X-WR-CALNAME:Open\\, days\r\n"), "{text}");
        // Summer time starts between these two, and it stays eight in the evening there.
        assert!(
            text.contains("DTSTART:20270322T190000Z") && text.contains("DTSTART:20270329T180000Z"),
            "{text}"
        );
        assert!(
            text.contains("LOCATION:Hall\\; 2") && !text.contains("Not yet"),
            "{text}"
        );
        c.get("/_p/calendar/calendar.js")
            .send()
            .await
            .assert_status(200);

        // Away and back.
        let items = format!("/admin/api/models/{slug}/item?id=1");
        c.delete(&items).send().await.assert_status(200);
        assert_eq!(
            get(&c, "/_p/calendar/events.json?from=2027-03-23&to=2027-04-30")
                .await
                .1["events"],
            json!([])
        );
    }
}

/// A mail server that writes down what it gets. It has no safe connection, so it has to be on this
/// computer.
async fn mail_server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (got, all) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    let _: &Arc<Mutex<Vec<String>>> = &got;
    let _: &Arc<Mutex<Vec<String>>> = &all;
    let keep = Arc::clone(&all);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let keep = Arc::clone(&keep);
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let _ = write.write_all(b"220 test\r\n").await;
                let (mut mail, mut in_mail) = (String::new(), false);
                while let Ok(Some(line)) = lines.next_line().await {
                    let answer = if in_mail {
                        if line != "." {
                            mail.push_str(&line);
                            mail.push('\n');
                            continue;
                        }
                        in_mail = false;
                        keep.lock().unwrap().push(std::mem::take(&mut mail));
                        "250 ok"
                    } else if line.starts_with("RCPT") && line.contains("nobody@") {
                        "550 no such person"
                    } else if line == "DATA" {
                        in_mail = true;
                        "354 go"
                    } else if line == "QUIT" {
                        "221 bye"
                    } else {
                        "250 ok"
                    };
                    let _ = write.write_all(format!("{answer}\r\n").as_bytes()).await;
                }
            });
        }
    });
    (port, all)
}

#[get("/order")]
async fn order(mail: State<Mail>) -> Result<&'static str, HttpError> {
    let to = request().arg("to").unwrap_or_default();
    mail.send(Letter::new(to, "Your order").text("It is on its way."))
        .await?;
    Ok("sent")
}

#[tokio::test]
async fn mail_by_a_mail_server() {
    let (port, got) = mail_server().await;
    let mail = Mail::new();
    let admin = Admin::new().plugin(mail.clone()).plugin(Counter);
    let c = app(admin, |app| app.state(mail)).await;
    c.get("/order?to=ada@a.example")
        .send()
        .await
        .assert_status(502);
    let mut settings = json!({ "server": "127.0.0.1", "port": port, "from": "shop@a.example", "name": "Fern shop",
                               "events": "counter.full" });
    assert_eq!(
        switch_on(&c, "mail", settings.clone()).await.0,
        422,
        "who hears about it?"
    );
    settings["tell"] = json!("rosa@a.example");
    let (status, said) = switch_on(&c, "mail", settings).await;
    assert_eq!(status, 200, "{said}");
    assert_eq!(switch_on(&c, "counter", json!({})).await.0, 200);

    c.get("/order?to=ada@a.example")
        .send()
        .await
        .assert_status(200);
    let first = got.lock().unwrap().remove(0);
    assert!(
        first.contains("To: ada@a.example") && first.contains("Subject: Your order"),
        "{first}"
    );
    assert!(
        first.contains("Fern shop") && first.contains("It is on its way."),
        "{first}"
    );
    let r = c.get("/order?to=nobody@a.example").send().await;
    r.assert_status(502);
    assert_eq!(try_out(&c, "mail").await.0, 200);
    assert!(got.lock().unwrap().remove(0).contains("To: rosa@a.example"));
    assert_eq!(try_out(&c, "counter").await.0, 200);
    for _ in 0..100 {
        if !got.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let told = got.lock().unwrap().remove(0);
    assert!(
        told.contains("Subject: The counter is full") && told.contains("count: 7"),
        "{told}"
    );
}

/// What it says after `name`, up to white space.
fn link(mail: &str, name: &str) -> String {
    // Long lines are cut with a `=` at the end.
    let mail = mail.replace("=\r\n", "").replace("=3D", "=");
    let at = mail
        .find(name)
        .unwrap_or_else(|| panic!("no {name} in {mail}"));
    let link = mail[at..]
        .split(['"', '<', '>', ' ', '\r', '\n'])
        .next()
        .unwrap();
    link.to_string()
}

#[tokio::test]
async fn a_newsletter() {
    for db in databases().await {
        type Box = Arc<Mutex<Vec<(String, String)>>>;
        let (sent, broken): (Box, _) = (Box::default(), Arc::new(Mutex::new(false)));
        let (keep, stop) = (Arc::clone(&sent), Arc::clone(&broken));
        let mail = Mail::new().sent_by(move |to, mail| {
            let (keep, stop) = (Arc::clone(&keep), Arc::clone(&stop));
            async move {
                if *stop.lock().unwrap() {
                    return Err("the mail server is asleep".to_string());
                }
                keep.lock()
                    .unwrap()
                    .push((to, String::from_utf8(mail).unwrap()));
                Ok(())
            }
        });
        let admin = Newsletter::new(db.clone(), mail.clone()).panel(Admin::new().plugin(mail));
        let c = app(admin, |app| app).await;
        let settings = json!({ "server": "127.0.0.1", "from": "shop@a.example" });
        assert_eq!(switch_on(&c, "mail", settings).await.0, 200);
        let settings = json!({ "site": "https://a.example/", "sender": "Fern shop\nMain street 1", "test": "rosa@a.example",
                               "per-minute": 2 });
        let (status, said) = switch_on(&c, "letter", settings).await;
        assert_eq!(status, 200, "{said}");

        let join = async |email: &str| {
            let r = c
                .post("/_p/letter/join")
                .json(&json!({ "email": email }))
                .send()
                .await;
            (r.status().as_u16(), r.text())
        };
        let next = async || {
            for _ in 0..200 {
                if let Some(mail) = sent.lock().unwrap().pop() {
                    return mail;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("no mail came");
        };
        let mut byes = Vec::new();
        for name in ["ada", "ben", "cleo"] {
            let (status, said) = join(&format!("{name}@A.example ")).await;
            assert_eq!(status, 200, "{said}");
            let (to, mail) = next().await;
            assert_eq!(to, format!("{name}@a.example"));
            assert_eq!(join(&to).await.1, said, "the same answer");
            assert!(sent.lock().unwrap().is_empty(), "and no second mail");
            let yes = link(&mail, "/_p/letter/yes?token=");
            // A program that opens links doesn't sign anyone up.
            let page = c.get(&yes).send().await.text();
            assert!(
                page.contains("<form method=\"post\"") && page.contains(&to),
                "{page}"
            );
            if name == "cleo" {
                break; // never presses the button
            }
            c.post(&yes).send().await.assert_status(200);
            byes.push(yes.replace("/yes", "/bye"));
        }
        assert_eq!(join("no address").await.0, 400);
        let r = c
            .post("/_p/letter/join")
            .form(&[("email", "bot@a.example"), ("website", "x")])
            .send()
            .await;
        r.assert_status(200);
        assert!(
            sent.lock().unwrap().is_empty(),
            "a program that fills in everything"
        );

        let models = get(&c, "/admin/api/models").await.1;
        let slug = models["models"][0]["slug"].as_str().unwrap().to_string();
        let issue =
            json!({ "subject": "Spring", "text": "# New\n\nA **big** fern: [look](/fern)." });
        let (status, said) = add(&c, &slug, issue.clone()).await;
        assert!(status < 300, "{said}");
        let act = async |what: &str| {
            let r = c
                .post("/admin/_tool/letter/desk")
                .form(&[("do", what), ("id", "1")])
                .send()
                .await;
            r.assert_status(200);
            r.text()
        };
        assert!(
            c.get("/admin/_tool/letter/desk")
                .send()
                .await
                .text()
                .contains("Send to 2 readers")
        );
        act("test").await;
        assert_eq!(next().await.0, "rosa@a.example");
        assert!(act("send").await.contains("It is on its way."));
        assert!(act("send").await.contains("sent already"));

        // It stops when the mail server does, and nobody is skipped or gets it twice.
        *broken.lock().unwrap() = true;
        assert!(
            run(&c, "letter", "send")
                .await
                .1
                .to_string()
                .contains("asleep")
        );
        *broken.lock().unwrap() = false;
        assert!(
            run(&c, "letter", "send")
                .await
                .1
                .to_string()
                .contains("2 sent")
        );
        assert!(
            run(&c, "letter", "send")
                .await
                .1
                .to_string()
                .contains("to everyone")
        );
        assert!(
            run(&c, "letter", "send")
                .await
                .1
                .to_string()
                .contains("Nothing to send")
        );
        let mut all = std::mem::take(&mut *sent.lock().unwrap());
        all.sort();
        assert_eq!(
            all.iter().map(|(to, _)| to.as_str()).collect::<Vec<_>>(),
            ["ada@a.example", "ben@a.example"]
        );
        assert!(
            all[0]
                .1
                .contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click"),
            "{}",
            all[0].1
        );
        assert_eq!(link(&all[0].1, "/_p/letter/bye?token="), byes[0]);
        let item = format!("/admin/api/models/{slug}/item?id=1");
        c.put(&item)
            .json(&json!({ "values": in_text(&issue) }))
            .send()
            .await
            .assert_status(422);

        // Off the list: with a button, or with one press in the mail program.
        assert!(
            c.get(&byes[0])
                .send()
                .await
                .text()
                .contains("<form method=\"post\"")
        );
        let press = c
            .post(&byes[0])
            .form(&[("List-Unsubscribe", "One-Click")])
            .send()
            .await;
        assert!(press.text().contains("off the list"));
        c.post(&byes[0]).send().await.assert_status(200);
        let who = json!({ "email": "ben@a.example" });
        let person = c.post("/admin/api/person").json(&who).send().await.text();
        assert!(person.to_string().contains("joined"), "{person}");
        let r = c
            .post("/admin/api/person/erase")
            .json(&json!({ "email": "ben@a.example" }))
            .send()
            .await;
        r.assert_status(200);
        let left: i64 = db
            .value("SELECT COUNT(*) FROM letter_readers", params![])
            .await
            .unwrap();
        assert_eq!(left, 1, "only the one who never answered");
    }
}

#[tokio::test]
async fn looking_in_the_database() {
    for db in databases().await {
        for sql in [
            "CREATE TABLE ferns (name TEXT, size BIGINT)",
            "INSERT INTO ferns VALUES ('<b>Tree</b>', 9), ('Wall_', 2), ('Walla', NULL)",
        ] {
            db.run(sql, params![]).await.unwrap();
        }
        let admin = Admin::new().plugin(Tables::new(db.clone()));
        let c = app(admin, |app| app).await;
        assert_eq!(switch_on(&c, "table", json!({})).await.0, 200);
        let page = async |path: &str| {
            let r = c.get(format!("/admin/_tool/table/{path}")).send().await;
            r.assert_status(200);
            r.text()
        };
        assert!(page("look").await.contains("<option value=\"ferns\">"));
        let all = page("look?table=ferns&sort=size&down=true").await;
        assert!(
            all.contains("&lt;b&gt;Tree") && !all.contains("<b>Tree"),
            "{all}"
        );
        assert!(
            all.contains("3 rows") && all.contains("aria-sort=\"descending\""),
            "{all}"
        );
        let some = page("look?table=ferns&column=name&q=wall_").await;
        assert!(
            some.contains("1 row<") && some.contains("Wall_") && !some.contains("Walla"),
            "{some}"
        );
        assert!(page("look?table=nothing").await.contains("no such table"));

        let ask = async |what: &str, sql: &str, sure: &str| {
            let form = [("do", what), ("sql", sql), ("sure", sure)];
            let r = c.post("/admin/_tool/table/ask").form(&form).send().await;
            r.assert_status(200);
            r.text()
        };
        assert!(
            ask("ask", "SELECT SUM(size) AS together FROM ferns", "")
                .await
                .contains("<td>11</td>")
        );
        let file = ask("file", "SELECT name, size FROM ferns ORDER BY name", "").await;
        assert!(
            file.contains("name,size\r\n") && file.contains("Walla,\r\n"),
            "{file}"
        );
        assert!(
            ask("ask", "DELETE FROM ferns", "")
                .await
                .contains("role=\"alert\"")
        );
        assert!(
            ask("ask", "SELECT nothing FROM ferns", "")
                .await
                .contains("role=\"alert\"")
        );
        assert!(
            ask("change", "DELETE FROM ferns", "true")
                .await
                .contains("Changing data is off.")
        );

        // An app that lets people change things.
        let admin = Admin::new().plugin(Tables::new(db.clone()).may_change());
        let c = app(admin, |app| app).await;
        assert_eq!(switch_on(&c, "table", json!({})).await.0, 200);
        let ask = async |sql: &str, sure: &str| {
            let form = [("do", "change"), ("sql", sql), ("sure", sure)];
            c.post("/admin/_tool/table/ask")
                .form(&form)
                .send()
                .await
                .text()
        };
        assert!(
            ask("DELETE FROM ferns", "")
                .await
                .contains("Tick that you know")
        );
        assert!(ask("COMMIT", "true").await.contains("Start with one of"));
        assert!(
            ask("DELETE FROM ferns WHERE size = 9", "true")
                .await
                .contains("Done: 1 row changed.")
        );
        let left: i64 = db
            .value("SELECT COUNT(*) FROM ferns", params![])
            .await
            .unwrap();
        assert_eq!(left, 2);
        // Without logging in there is nothing.
        c.clear_cookies();
        let r = c.get("/admin/_tool/table/look?table=ferns").send().await;
        assert!(r.status().as_u16() != 200 && !r.text().contains("Wall"));
    }
}

#[tokio::test]
async fn looking_in_mongodb() {
    let Ok(url) = std::env::var("HIVE_TEST_MONGODB") else {
        return;
    };
    let mongo = Mongo::open(format!("{url}/hive_{}", uuid::Uuid::new_v4().simple()));
    let database = mongo.database().await.unwrap();
    let ferns = database.collection::<hive::hive_mongo::bson::Document>("ferns");
    ferns
        .insert_one(doc! { "name": "<tree>", "price": 12.5 })
        .await
        .unwrap();
    ferns
        .insert_one(doc! { "name": "wall", "sizes": [1, 2] })
        .await
        .unwrap();
    let c = app(Admin::new().plugin(Tables::of_mongo(mongo)), |app| app).await;
    assert_eq!(switch_on(&c, "table", json!({})).await.0, 200);
    let look = async |filter: &str| {
        let query = [("table", "mongodb: ferns"), ("q", filter)];
        let query = serde_urlencoded::to_string(query).unwrap();
        let r = c
            .get(format!("/admin/_tool/table/look?{query}"))
            .send()
            .await;
        r.assert_status(200);
        r.text()
    };
    let all = look("").await;
    assert!(
        all.contains("&lt;tree&gt;") && all.contains("[1,2]") && all.contains("sizes"),
        "{all}"
    );
    let some = look(r#"{ "price": { "$gt": 10 } }"#).await;
    assert!(
        some.contains("&lt;tree&gt;") && !some.contains("<td>wall"),
        "{some}"
    );
    assert!(
        look(r#"{ "$where": "true" }"#)
            .await
            .contains("can&#39;t run code")
            || look(r#"{ "$where": "true" }"#).await.contains("run code")
    );
    assert!(
        look(r#"{ "price": { "$nothing": 1 } }"#)
            .await
            .contains("role=\"alert\"")
    );
    database.drop().await.unwrap();
}
