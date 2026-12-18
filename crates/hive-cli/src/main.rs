use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::Duration;
use std::{fs, io};

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "hive",
    version,
    about = "Hive CLI — Flask-inspired async Rust backend framework"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Scaffold a new Hive project with Cargo Chef Dockerfile, templates, and static assets
    New {
        /// Name of the new project directory / crate
        name: String,
        /// Optional parent directory (defaults to current directory)
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Run the app in this folder
    Run {
        /// For development: restart when code changes, reload templates, show error details
        #[arg(long)]
        debug: bool,
        /// Cargo binary target name (optional)
        #[arg(long)]
        bin: Option<String>,
        /// Bind host address
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        /// Bind port
        #[arg(long, default_value_t = 5000)]
        port: u16,
    },
    /// Print the routes of the app in this folder
    Routes {
        /// Cargo binary target name (optional)
        #[arg(long)]
        bin: Option<String>,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::New { name, dir } => scaffold_project(&name, dir)?,
        Commands::Run {
            debug,
            bin,
            host,
            port,
        } => {
            let mut envs = vec![("HIVE_HOST", host), ("HIVE_PORT", port.to_string())];
            if debug {
                envs.push(("HIVE_DEBUG", "1".to_string()));
                if std::env::var_os("HIVE_SECRET_KEY").is_none() {
                    // The same key for every restart, so you stay logged in.
                    let key = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
                    envs.push(("HIVE_SECRET_KEY", key));
                }
                run_and_watch(bin.as_deref(), &envs)?;
            } else {
                exit_like(cargo("run", bin.as_deref()).envs(envs).status()?);
            }
        }
        Commands::Routes { bin } => {
            // The app only starts up to its routes; DEBUG spares it a missing secret key.
            let envs = [("HIVE_PRINT_ROUTES", "1"), ("HIVE_DEBUG", "1")];
            let mut cmd = cargo("run", bin.as_deref());
            exit_like(cmd.arg("--quiet").envs(envs).status()?);
        }
    }

    Ok(())
}

fn cargo(command: &str, bin: Option<&str>) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.arg(command);
    if let Some(bin) = bin {
        cmd.args(["--bin", bin]);
    }
    cmd
}

fn exit_like(status: ExitStatus) {
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
}

/// Build and run, again after every change. If the new code doesn't compile, the version that
/// runs keeps running.
fn run_and_watch(bin: Option<&str>, envs: &[(&str, String)]) -> io::Result<()> {
    let mut app: Option<Child> = None;
    let mut seen = None;
    loop {
        let sources = fingerprint(Path::new("."))?;
        if seen != Some(sources) {
            if seen.is_some() {
                eprintln!("hive: code changed, building");
            }
            seen = Some(sources);
            if cargo("build", bin).arg("--quiet").status()?.success() {
                if let Some(mut old) = app.take() {
                    let _ = old.kill();
                    old.wait()?;
                }
                let mut cmd = cargo("run", bin);
                cmd.arg("--quiet").envs(envs.iter().cloned());
                app = Some(cmd.spawn()?);
            } else {
                eprintln!("hive: that doesn't build; waiting for a change");
            }
        }
        if let Some(status) = app.as_mut().map(Child::try_wait).transpose()?.flatten() {
            eprintln!("hive: the app stopped ({status}); waiting for a change");
            app = None;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// Changes whenever a `.rs` or `.toml` file below `dir` is edited, added or removed.
fn fingerprint(dir: &Path) -> io::Result<u64> {
    fn walk(dir: &Path, sum: &mut u64) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let (path, name) = (entry.path(), entry.file_name());
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if name != "target" && name != "node_modules" && !name.starts_with('.') {
                    walk(&path, sum)?;
                }
            } else if name.ends_with(".rs") || name.ends_with(".toml") {
                let mut hash = DefaultHasher::new();
                path.hash(&mut hash);
                // An editor may be replacing the file right now; then look again next time.
                if let Ok(changed) = entry.metadata().and_then(|m| m.modified()) {
                    changed.hash(&mut hash);
                }
                // A sum, as folders are not listed in a fixed order.
                *sum = sum.wrapping_add(hash.finish());
            }
        }
        Ok(())
    }
    let mut sum = 0;
    walk(dir, &mut sum)?;
    Ok(sum)
}

fn scaffold_project(name: &str, dir: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let base = dir.unwrap_or_else(|| PathBuf::from(".")).join(name);
    if base.exists() {
        return Err(format!("destination '{}' already exists", base.display()).into());
    }

    fs::create_dir_all(base.join("src"))?;
    fs::create_dir_all(base.join("templates"))?;
    fs::create_dir_all(base.join("static"))?;

    let cargo_toml = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[dependencies]
hive = {{ git = "https://github.com/NickHemeryckeHevan/hive" }}
serde = {{ version = "1", features = ["derive"] }}
tokio = {{ version = "1", features = ["full"] }}
"#
    );

    let main_rs = r#"use hive::prelude::*;

#[get("/")]
async fn index() -> Reply {
    render_template!("index.html", title = "Welcome to Hive")
}

#[get("/hello/<name>")]
async fn hello(name: String) -> Reply {
    format!("Hello, {name}!")
}

#[tokio::main]
async fn main() -> Result<(), HiveError> {
    // Routes marked #[get], #[post], ... register themselves.
    App::new()
        .with(SessionConfig::default()) // signed with HIVE_SECRET_KEY
        .with(Templates::from_dir("templates"))
        .with(StaticFiles::new("/static", "static"))
        .run("127.0.0.1:5000")
        .await
}
"#;

    let index_html = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>{{ title }}</title>
  <link rel="stylesheet" href="{{ url_for('static', filename='style.css') }}">
</head>
<body>
  <main>
    <h1>{{ title }}</h1>
    <p>Powered by Hive (Rust + Tokio + Hyper).</p>
  </main>
</body>
</html>
"#;

    let style_css =
        "body { font-family: system-ui, sans-serif; margin: 2rem auto; max-width: 48rem; }\n";

    let dockerfile = format!(
        r#"FROM lukemathwalker/cargo-chef:latest-rust-1-bookworm AS chef
WORKDIR /app

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json
COPY . .
RUN cargo build --release --bin {name}

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/{name} /usr/local/bin/{name}
COPY --from=builder /app/templates /app/templates
COPY --from=builder /app/static /app/static
USER nobody
# Also needs HIVE_SECRET_KEY when it runs: docker run -e HIVE_SECRET_KEY=...
ENV HIVE_HOST=0.0.0.0
ENV HIVE_PORT=5000
EXPOSE 5000
ENTRYPOINT ["/usr/local/bin/{name}"]
"#
    );

    fs::write(base.join("Cargo.toml"), cargo_toml)?;
    fs::write(base.join("src/main.rs"), main_rs)?;
    fs::write(base.join("templates/index.html"), index_html)?;
    fs::write(base.join("static/style.css"), style_css)?;
    fs::write(base.join("Dockerfile"), dockerfile)?;
    fs::write(base.join(".gitignore"), "/target\n.env\n")?;
    fs::write(base.join(".dockerignore"), "target\n.git\n.env\n")?;

    println!(
        "Created {0}\n\n  cd {0}\n  hive run --debug\n",
        base.display()
    );
    Ok(())
}
