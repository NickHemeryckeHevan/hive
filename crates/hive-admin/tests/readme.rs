//! The plugin of the README works, and is the same there.

use std::collections::BTreeSet;
use std::sync::Mutex;

use hive::hive_admin::{Ctx, Event, Found, Need, Plugin, PluginInfo, Route, Setting};
use hive::prelude::*;

#[derive(Default)]
struct Newsletter(Mutex<BTreeSet<String>>); // yours would keep them in a database

impl Plugin for Newsletter {
    fn info(&self) -> PluginInfo {
        PluginInfo::new("newsletter", "Newsletter")
            .about("Collects email addresses.")
            .setting(Setting::number("most", "At most").min(1.0).default("1000"))
    }
    fn needs(&self) -> Vec<Need> {
        vec![Need::ReadsPeople]
    }
    fn events(&self) -> Vec<Event> {
        vec![Event::new("newsletter.joined", "Someone signed up")]
    }
    fn routes(&self) -> Vec<Route> {
        vec![Route::post("join").per_minute(5)] // POST /_p/newsletter/join
    }
    async fn on_route(&self, ctx: &Ctx, _path: &str, req: Request) -> Reply {
        let email: String = req.json().await?;
        let mut all = self.0.lock().unwrap();
        if all.len() as f64 >= ctx.number("most").unwrap_or(1000.0) {
            abort!(409, "The list is full");
        }
        ctx.emit("newsletter.joined", &email);
        all.insert(email);
        Ok("Welcome!".into_response())
    }
    async fn find_person(&self, _ctx: &Ctx, email: &str) -> Result<Vec<Found>, HttpError> {
        let found = self.0.lock().unwrap().contains(email);
        Ok(Vec::from_iter(found.then(|| {
            Found::new("Newsletter", json!({ "email": email }))
        })))
    }
    async fn erase_person(&self, _ctx: &Ctx, email: &str) -> Result<usize, HttpError> {
        Ok(self.0.lock().unwrap().remove(email).into())
    }
}

#[tokio::test]
async fn the_plugin_of_the_readme() {
    let code = include_str!("readme.rs").replace("\r\n", "\n");
    let start = code.find("use std::").unwrap();
    let end = code.find("\n#[tokio::test]").unwrap();
    let readme = include_str!("../../../README.md").replace("\r\n", "\n");
    assert!(
        readme.contains(&code[start..end]),
        "README.md has another version"
    );

    let file = std::env::temp_dir().join(format!("hive_admin_readme_{}", std::process::id()));
    let config = Config::new()
        .set("SECRET_KEY", "k")
        .set("ADMIN_PASSWORD", "hunter2")
        .set("ADMIN_PLUGINS_FILE", file.display().to_string());
    let app = App::new()
        .manual_routes()
        .config(config)
        .with(SessionConfig::default())
        .with(Admin::new().plugin(Newsletter::default()));
    let c = TestClient::from_app(app);
    let login = [("name", "admin"), ("password", "hunter2")];
    c.post("/admin/login")
        .form(&login)
        .send()
        .await
        .assert_status(303);
    let settings = [("most", "1")];
    let url = "/admin/_plugins/newsletter";
    c.post(url).form(&settings).send().await.assert_status(303);
    c.post(url)
        .form(&[("_on", "true")])
        .send()
        .await
        .assert_status(303);
    let join = async |email: &str| c.post("/_p/newsletter/join").json(&email).send().await;
    assert_eq!(join("a@b.example").await.text(), "Welcome!");
    join("c@d.example").await.assert_status(409);
    let person = [("email", "a@b.example")];
    let page = c.post("/admin/_person").form(&person).send().await.text();
    assert!(page.contains("Newsletter: Newsletter"), "{page}");
    let _ = std::fs::remove_file(file);
}
