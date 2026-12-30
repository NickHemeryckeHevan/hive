mod database;
mod front;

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
        /// Use Postgres instead of a SQLite file, with a compose.yaml that starts it for you
        #[arg(long)]
        postgres: bool,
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
        /// With --debug: keep this TypeScript file up to date with the API, e.g. web/src/api.ts
        #[arg(long, requires = "debug")]
        types: Option<PathBuf>,
    },
    /// Write a TypeScript client for the API of the app in this folder (needs `ApiDocs`)
    Types {
        /// Where to write it, e.g. web/src/api.ts
        file: PathBuf,
        /// Write nothing, but fail if the file is out of date: for CI
        #[arg(long)]
        check: bool,
        /// Cargo binary target name (optional)
        #[arg(long)]
        bin: Option<String>,
    },
    /// Write the OpenAPI description of the app in this folder (needs `ApiDocs`)
    Openapi {
        /// Where to write it, e.g. openapi.json
        file: PathBuf,
        /// Cargo binary target name (optional)
        #[arg(long)]
        bin: Option<String>,
    },
    /// The admin panel
    Admin {
        #[command(subcommand)]
        command: AdminCommands,
    },
    /// Backups that the plugin of that name made
    Backup {
        #[command(subcommand)]
        command: BackupCommands,
    },
    /// Print the routes of the app in this folder
    Routes {
        /// Cargo binary target name (optional)
        #[arg(long)]
        bin: Option<String>,
    },
}

#[derive(Subcommand)]
enum AdminCommands {
    /// Tell which frontend this project has, and put the panel in it with --write
    Front {
        /// Folder of the project
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Where the panel lives, the same as `Admin::at`
        #[arg(long, default_value = "/admin")]
        url: String,
        /// Write the files
        #[arg(long)]
        write: bool,
        /// Replace files that exist already
        #[arg(long, requires = "write")]
        force: bool,
    },
}

#[derive(Subcommand)]
enum BackupCommands {
    /// Look whether the password fits and nothing is missing, without writing anything
    Check { file: PathBuf },
    /// Put everything from a backup in a new folder
    Open { file: PathBuf, folder: PathBuf },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::New {
            name,
            dir,
            postgres,
        } => scaffold_project(&name, dir, postgres)?,
        Commands::Run {
            debug,
            bin,
            host,
            port,
            types,
        } => {
            let mut envs = dot_env(Path::new(".env"))?;
            envs.push(("HIVE_HOST".into(), host));
            envs.push(("HIVE_PORT".into(), port.to_string()));
            if let Some(file) = types {
                let file = std::path::absolute(file)?;
                envs.push(("HIVE_TYPES_FILE".into(), file.display().to_string()));
            }
            if debug {
                envs.push(("HIVE_DEBUG".into(), "1".into()));
                let has_key = envs.iter().any(|(name, _)| name == "HIVE_SECRET_KEY");
                if !has_key && std::env::var_os("HIVE_SECRET_KEY").is_none() {
                    // The same key for every restart, so you stay logged in.
                    let key = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
                    envs.push(("HIVE_SECRET_KEY".into(), key));
                }
                run_and_watch(bin.as_deref(), &envs)?;
            } else {
                exit_like(cargo("run", bin.as_deref()).envs(envs).status()?);
            }
        }
        Commands::Admin {
            command:
                AdminCommands::Front {
                    dir,
                    url,
                    write,
                    force,
                },
        } => print!("{}", front::front(&dir, &url, write, force)?),
        Commands::Backup { command } => match command {
            BackupCommands::Check { file } => {
                let files = hive_extras::check_backup(&file, &backup_password()?)
                    .map_err(|why| why.to_string())?;
                println!("This backup is whole: {files} files.");
            }
            BackupCommands::Open { file, folder } => {
                let files = hive_extras::open_backup(&file, &folder, &backup_password()?)
                    .map_err(|why| why.to_string())?;
                println!("{files} files are in {}.", folder.display());
                println!("Databases are in `databases`, the rest where it was, in `files`.");
            }
        },
        Commands::Routes { bin } => {
            // The app only starts up to its routes; DEBUG spares it a missing secret key.
            let envs = [("HIVE_PRINT_ROUTES", "1"), ("HIVE_DEBUG", "1")];
            let mut cmd = cargo("run", bin.as_deref());
            exit_like(cmd.arg("--quiet").envs(envs).status()?);
        }
        Commands::Types { file, check, bin } => {
            let new = ask_app("types", bin.as_deref())?;
            let same = fs::read_to_string(&file).is_ok_and(|old| old == new);
            if check && !same {
                let file = file.display();
                return Err(format!("{file} is out of date: run `hive types {file}`").into());
            }
            if !same {
                fs::write(&file, new)?;
                println!("Wrote {}", file.display());
            }
        }
        Commands::Openapi { file, bin } => {
            fs::write(&file, ask_app("openapi", bin.as_deref())?)?;
            println!("Wrote {}", file.display());
        }
    }

    Ok(())
}

/// Not an argument: other people on a server can see those, and shells remember them.
fn backup_password() -> io::Result<String> {
    if let Ok(password) = std::env::var("HIVE_BACKUP_PASSWORD") {
        return Ok(password);
    }
    eprint!("Password of the backup (it is shown while you type): ");
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Start the app only to answer a question (`App::command`).
fn ask_app(question: &str, bin: Option<&str>) -> Result<String, Box<dyn std::error::Error>> {
    let out = std::env::temp_dir().join(format!("hive-{}", uuid::Uuid::new_v4()));
    let status = cargo("run", bin)
        .arg("--quiet")
        .envs(dot_env(Path::new(".env"))?)
        .env("HIVE_COMMAND", question)
        .env("HIVE_COMMAND_OUT", &out)
        .env("HIVE_DEBUG", "1")
        .status()?;
    let answer = fs::read_to_string(&out);
    let _ = fs::remove_file(&out);
    exit_like(status);
    Ok(answer.map_err(|_| "the app gave no answer: does `main` end with `.run(...)`?")?)
}

/// The settings in `.env`, for development. What is set already wins.
fn dot_env(file: &Path) -> io::Result<Vec<(String, String)>> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    Ok(read_env(&text)
        .into_iter()
        .filter(|(name, _)| std::env::var_os(name).is_none())
        .collect())
}

/// Lines like `NAME=value`, `export NAME="value"` and `# a comment`.
fn read_env(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_prefix("export ").unwrap_or(line).split_once('='))
        .map(|(name, value)| {
            let value = value.trim();
            let quoted = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q));
            // Without quotes ` #` starts a comment.
            let plain = value.split(" #").next().unwrap_or(value).trim_end();
            (name.trim().to_string(), quoted.unwrap_or(plain).to_string())
        })
        .filter(|(name, _)| !name.is_empty())
        .collect()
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
fn run_and_watch(bin: Option<&str>, envs: &[(String, String)]) -> io::Result<()> {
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

/// Changes whenever a `.rs`, `.toml` or `.sql` file below `dir` is edited, added or removed.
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
            } else if [".rs", ".toml", ".sql"]
                .iter()
                .any(|end| name.ends_with(end))
            {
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

fn scaffold_project(
    name: &str,
    dir: Option<PathBuf>,
    postgres: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let base = dir.unwrap_or_else(|| PathBuf::from(".")).join(name);
    if base.exists() {
        return Err(format!("destination '{}' already exists", base.display()).into());
    }

    fs::create_dir_all(base.join("src"))?;
    fs::create_dir_all(base.join("templates"))?;
    fs::create_dir_all(base.join("static"))?;
    fs::create_dir_all(base.join("migrations"))?;

    let cargo_toml = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[dependencies]
hive = {{ git = "https://github.com/NickHemeryckeHevan/hive", tag = "v{version}", features = [{databases}, "jobs"] }}
serde = {{ version = "1", features = ["derive"] }}
tokio = {{ version = "1", features = ["full"] }}
"#,
        version = env!("CARGO_PKG_VERSION"),
        databases = if postgres {
            r#""postgres""#
        } else {
            r#""sqlite""#
        },
    );

    let main_rs = include_str!("../template/main.rs");
    let main_rs = match postgres {
        true => database::main_rs(main_rs),
        false => main_rs.to_string(),
    };

    let id = match postgres {
        true => "BIGINT GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY",
        false => "INTEGER PRIMARY KEY",
    };
    let migration = format!(
        "CREATE TABLE tasks (\n  id {id},\n  title TEXT NOT NULL,\n  done BOOLEAN NOT NULL DEFAULT FALSE\n);\n"
    );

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
    <p>Powered by Hive. Try your API at <a href="/docs/">/docs/</a>.</p>
    <ul>
      {% for task in tasks %}<li>{{ task.title }}{% if task.done %} (done){% endif %}</li>
      {% else %}<li>No tasks yet</li>{% endfor %}
    </ul>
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
{database}
ENV HIVE_HOST=0.0.0.0
ENV HIVE_PORT=5000
EXPOSE 5000
ENTRYPOINT ["/usr/local/bin/{name}"]
"#,
        database = match postgres {
            true => database::POSTGRES_IN_DOCKER,
            false => database::SQLITE_IN_DOCKER,
        },
    );

    fs::write(base.join("Cargo.toml"), cargo_toml)?;
    fs::write(base.join("src/main.rs"), main_rs)?;
    fs::write(base.join("templates/index.html"), index_html)?;
    fs::write(base.join("static/style.css"), style_css)?;
    fs::write(base.join("Dockerfile"), dockerfile)?;
    fs::write(base.join("migrations/001-tasks.sql"), migration)?;
    let mut env = "DATABASE_URL=sqlite:data/app.db\n".to_string();
    if postgres {
        fs::write(base.join("compose.yaml"), database::COMPOSE)?;
        env = database::env();
    }
    fs::write(base.join(".env"), env)?;
    fs::write(base.join(".gitignore"), "/target\n/data\n.env\n")?;
    fs::write(base.join(".dockerignore"), "target\ndata\n.git\n.env\n")?;

    println!("Created {0}\n\n  cd {0}", base.display());
    if postgres {
        println!("  docker compose up -d db    # Postgres; also with podman");
    }
    println!("  hive run --debug\n");
    if postgres {
        println!("Everything together, as on a server: docker compose up --build\n");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_files() {
        let text =
            "# a comment\nA=1\nexport B=\"two words\" \nC=x # why\nD='#1'\n\nnonsense\nE=a=b\n";
        let read = read_env(text);
        let read: Vec<(&str, &str)> = read.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(
            read,
            [
                ("A", "1"),
                ("B", "two words"),
                ("C", "x"),
                ("D", "#1"),
                ("E", "a=b")
            ]
        );
    }
}
