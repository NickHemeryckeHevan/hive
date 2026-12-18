use std::fs;
use std::path::PathBuf;
use std::process::Command;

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
    /// Run a Hive application binary with HIVE_HOST and HIVE_PORT configured
    Run {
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
    /// Print the application's route table (sets HIVE_PRINT_ROUTES=1)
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
        Commands::Run { bin, host, port } => {
            let mut cmd = Command::new("cargo");
            cmd.arg("run");
            if let Some(b) = bin {
                cmd.args(["--bin", &b]);
            }
            cmd.env("HIVE_HOST", host);
            cmd.env("HIVE_PORT", port.to_string());
            let status = cmd.status()?;
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
        Commands::Routes { bin } => {
            let mut cmd = Command::new("cargo");
            cmd.args(["run", "--quiet"]);
            if let Some(b) = bin {
                cmd.args(["--bin", &b]);
            }
            cmd.env("HIVE_PRINT_ROUTES", "1");
            let status = cmd.status()?;
            if !status.success() {
                std::process::exit(status.code().unwrap_or(1));
            }
        }
    }

    Ok(())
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
tracing-subscriber = {{ version = "0.3", features = ["env-filter"] }}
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
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt::init();

    let app = App::new()
        .config(Config::from_env())
        .with(SessionConfig::new("change-me-in-production"))
        .with(Templates::from_dir("templates"))
        .with(StaticFiles::new("/static", "static"))
        .build()?; // routes marked #[get], #[post], … register themselves

    if std::env::var("HIVE_PRINT_ROUTES").is_ok() {
        print!("{}", app.format_routes_table());
        return Ok(());
    }

    let host = std::env::var("HIVE_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port = std::env::var("HIVE_PORT").unwrap_or_else(|_| "5000".into());
    app.serve(format!("{host}:{port}")).await?;
    Ok(())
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

    println!("Created new Hive project at {}", base.display());
    Ok(())
}
