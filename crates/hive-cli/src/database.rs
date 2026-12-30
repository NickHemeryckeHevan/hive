//! What differs in a new project with SQLite or Postgres.

/// What the container needs for its database.
pub const SQLITE_IN_DOCKER: &str = "\
# SQLite keeps its file here: mount a volume, or set DATABASE_URL to a Postgres address.
RUN mkdir /data && chown nobody /data
USER nobody
ENV DATABASE_URL=sqlite:/data/app.db
# Also needs HIVE_SECRET_KEY when it runs: docker run -e HIVE_SECRET_KEY=... -v app-data:/data";
pub const POSTGRES_IN_DOCKER: &str = "\
USER nobody
# Needs DATABASE_URL and HIVE_SECRET_KEY when it runs; compose.yaml gives both.";

pub const COMPOSE: &str = include_str!("../template/compose.yaml");

/// `.env` with passwords of its own for this copy of the project. It is never committed.
pub fn env() -> String {
    let secret = || uuid::Uuid::new_v4().simple().to_string();
    let (password, key) = (secret(), secret() + &secret());
    format!(
        "DATABASE_URL=postgres://app:{password}@127.0.0.1:5432/app\n\
         # For compose.yaml\nPOSTGRES_PASSWORD={password}\nHIVE_SECRET_KEY={key}\n"
    )
}

const NEW_DATABASE: &str = r#"    /// A new database for one test, next to the one in DATABASE_URL or .env.
    async fn new_database() -> Db {
        let env = std::fs::read_to_string(".env").unwrap_or_default();
        let mut lines = env.lines();
        let own = lines.find_map(|line| line.strip_prefix("DATABASE_URL="));
        let url = std::env::var("DATABASE_URL").ok();
        let url = url.or(own.map(str::to_string)).expect("DATABASE_URL");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let name = format!("test_{}", now.unwrap().as_nanos());
        let make = format!("CREATE DATABASE {name}");
        let made = Db::open(&url).run(&make, params![]).await;
        made.expect("start the database first: docker compose up -d db");
        Db::open(format!("{}/{name}", url.rsplit_once('/').unwrap().0))
    }

"#;

/// The template with a test that uses Postgres. SQLite has databases in memory, and Postgres hasn't.
pub fn main_rs(template: &str) -> String {
    template
        .replacen(
            "    #[tokio::test]\n",
            &format!("{NEW_DATABASE}    #[tokio::test]\n"),
            1,
        )
        .replacen("Db::memory()", "new_database().await", 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_still_fits() {
        let new = main_rs(include_str!("../template/main.rs"));
        assert!(!new.contains("Db::memory()"));
        assert_eq!(new.matches("new_database()").count(), 2);
    }
}
