//! `hive admin front`: which frontend a project has, and the files that put the panel in it.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Files as (path in the project, text).
type Files = Vec<(&'static str, &'static str)>;

macro_rules! web {
    ($($file:literal),* $(,)?) => {
        [$((
            concat!("src/hive-admin/", $file),
            include_str!(concat!("../../hive-admin/web/", $file)),
        )),*]
    };
}

const CORE: [(&str, &str); 8] = web![
    "core/admin.css",
    "core/admin.ts",
    "core/api.ts",
    "core/cells.css",
    "core/icons.json",
    "core/icons.ts",
    "core/index.ts",
    "core/types.ts",
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    React,
    Vue,
    Svelte,
    Angular,
}

impl Kind {
    /// The one in `dependencies` or `devDependencies`.
    fn of(package: &Value) -> Option<Self> {
        let has = |name: &str| {
            ["dependencies", "devDependencies"]
                .iter()
                .any(|list| package[list].get(name).is_some())
        };
        let known = [
            ("@angular/core", Self::Angular),
            ("svelte", Self::Svelte),
            ("vue", Self::Vue),
            ("react", Self::React),
        ];
        known
            .into_iter()
            .find_map(|(name, kind)| has(name).then_some(kind))
    }

    fn name(self) -> &'static str {
        match self {
            Self::React => "React",
            Self::Vue => "Vue",
            Self::Svelte => "Svelte",
            Self::Angular => "Angular",
        }
    }

    fn files(self) -> Files {
        let mut files = CORE.to_vec();
        match self {
            Self::React => {
                files.extend(web!["react/index.tsx"]);
                files.push(("src/admin.tsx", include_str!("../template/front/react.tsx")));
            }
            Self::Vue => {
                files.extend(web![
                    "vue/DataTable.vue",
                    "vue/Field.vue",
                    "vue/FindPerson.vue",
                    "vue/HiveAdmin.vue",
                    "vue/Icon.vue",
                    "vue/Items.vue",
                    "vue/Messages.vue",
                    "vue/Page.vue",
                    "vue/PluginHead.vue",
                    "vue/UploadPart.vue",
                    "vue/index.ts",
                    "vue/start.ts",
                ]);
                files.push(("src/admin.ts", include_str!("../template/front/vue.ts")));
            }
            Self::Svelte => {
                files.extend(web![
                    "svelte/DataTable.svelte",
                    "svelte/Field.svelte",
                    "svelte/FindPerson.svelte",
                    "svelte/HiveAdmin.svelte",
                    "svelte/Icon.svelte",
                    "svelte/Items.svelte",
                    "svelte/Messages.svelte",
                    "svelte/Page.svelte",
                    "svelte/PluginHead.svelte",
                    "svelte/UploadPart.svelte",
                    "svelte/index.ts",
                ]);
                files.push(("src/admin.ts", include_str!("../template/front/svelte.ts")));
            }
            Self::Angular => {
                files.extend(web![
                    "angular/field.ts",
                    "angular/hive-admin.ts",
                    "angular/index.ts",
                    "angular/items.ts",
                    "angular/own.ts",
                    "angular/parts.ts",
                    "angular/plugins.ts",
                ]);
                files.push(("src/admin.ts", include_str!("../template/front/angular.ts")));
                let page = include_str!("../template/front/angular.html");
                files.push(("src/admin.html", page));
                // Angular builds with its own tool, not with Vite.
                return files;
            }
        }
        files.push(("admin.html", include_str!("../template/front/admin.html")));
        let config = include_str!("../template/front/vite.admin.config.ts");
        files.push(("vite.admin.config.ts", config));
        files
    }

    /// Fill in what differs per project.
    fn fill(self, text: &str, url: &str) -> String {
        let (plugin, call, entry) = match self {
            Self::React => ("react from '@vitejs/plugin-react'", "react()", "admin.tsx"),
            Self::Vue => ("vue from '@vitejs/plugin-vue'", "vue()", "admin.ts"),
            Self::Svelte => {
                let plugin = "{ svelte } from '@sveltejs/vite-plugin-svelte'";
                (plugin, "svelte()", "admin.ts")
            }
            Self::Angular => ("", "", ""),
        };
        text.replace("%plugin%", plugin)
            .replace("%call%", call)
            .replace("%entry%", entry)
            .replace("%url%", url)
    }

    /// For `scripts` in package.json.
    fn script(self) -> &'static str {
        match self {
            Self::Angular => r#""build:admin": "ng build --configuration admin""#,
            _ => r#""build:admin": "vite build --config vite.admin.config.ts""#,
        }
    }
}

/// The folder with the package.json: `dir` itself, or a usual place for a frontend below it.
fn find_package(dir: &Path) -> Option<PathBuf> {
    ["", "web", "frontend", "client", "ui", "app"]
        .iter()
        .map(|below| dir.join(below))
        .find(|folder| folder.join("package.json").is_file())
}

/// What to tell. With `write` the files are put in the project; those that exist already stop it,
/// before anything is written, unless `force`.
pub fn front(dir: &Path, url: &str, write: bool, force: bool) -> Result<String, Box<dyn Error>> {
    let url = format!("/{}", url.trim_matches('/'));
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_/".contains(c);
    if url == "/" || !url.chars().all(fine) {
        return Err(format!("`{url}` can't be the address of the panel; try /admin").into());
    }
    let none = "The static panel needs no build step and works as it is:\n\n  Admin::new()\n";
    let Some(folder) = find_package(dir) else {
        return Ok(format!("No package.json found. {none}"));
    };
    let shown = folder.join("package.json");
    let package: Value = serde_json::from_str(&fs::read_to_string(&shown)?)
        .map_err(|e| format!("{} is not valid JSON: {e}", shown.display()))?;
    let Some(kind) = Kind::of(&package) else {
        let shown = shown.display();
        return Ok(format!(
            "No frontend that the panel knows in {shown}. {none}"
        ));
    };
    let mut out = format!("Found {} in {}.\n", kind.name(), shown.display());
    if !write {
        out.push_str("\nTo put the panel in it, run this again with --write.\n");
        out.push_str("Without that you have the static panel, which needs no build step.\n");
        return Ok(out);
    }

    let files = kind.files();
    let there: Vec<String> = files
        .iter()
        .map(|(path, _)| folder.join(path))
        .filter(|path| path.exists())
        .map(|path| format!("  {}", path.display()))
        .collect();
    if !there.is_empty() && !force {
        let there = there.join("\n");
        return Err(format!("these files exist already; --force replaces them:\n{there}").into());
    }
    for (path, text) in &files {
        let to = folder.join(path);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        // The panel itself is copied as it is.
        if path.starts_with("src/hive-admin/") {
            fs::write(to, text)?;
        } else {
            fs::write(to, kind.fill(text, &url))?;
        }
    }
    let at = if url == "/admin" {
        "Admin::new()".to_string()
    } else {
        format!("Admin::at(\"{url}\")")
    };
    let page = folder
        .strip_prefix(dir)
        .unwrap_or(&folder)
        .join("dist-admin/admin.html");
    let more = match kind {
        Kind::Angular => {
            let config = kind.fill(include_str!("../template/front/angular.json"), &url);
            let config = config.trim_end().replace('\n', "\n  ");
            format!("\n\nAdd to \"configurations\" of \"build\" in angular.json:\n\n  {config}")
        }
        _ => String::new(),
    };
    out.push_str(&format!(
        "Wrote {} files.\n\nAdd to \"scripts\" in {}:\n\n  {}{more}\n\nAnd in your app:\n\n  {at}.front(Front::app(\"{}\"))\n\nThen run `npm run build:admin`. Keep dist-admin out of git.\n",
        files.len(),
        shown.display(),
        kind.script(),
        page.display(),
    ));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Project(PathBuf);

    impl Project {
        fn new(name: &str, package: &str) -> Self {
            let id = std::process::id();
            let dir = std::env::temp_dir().join(format!("hive_cli_front_{name}_{id}"));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("web")).unwrap();
            if !package.is_empty() {
                fs::write(dir.join("web/package.json"), package).unwrap();
            }
            Self(dir)
        }

        fn run(&self, write: bool, force: bool) -> Result<String, String> {
            front(&self.0, "/office", write, force).map_err(|e| e.to_string())
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.0.join("web").join(path)).unwrap()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn it_tells_which_frontend_it_finds() {
        for (name, package, says) in [
            ("none", "", "No package.json found"),
            (
                "other",
                r#"{"dependencies":{"lodash":"4"}}"#,
                "No frontend that",
            ),
            ("react", r#"{"dependencies":{"react":"19"}}"#, "Found React"),
            ("vue", r#"{"devDependencies":{"vue":"3"}}"#, "Found Vue"),
            (
                "svelte",
                r#"{"devDependencies":{"svelte":"5"}}"#,
                "Found Svelte",
            ),
            (
                "angular",
                r#"{"dependencies":{"@angular/core":"22"}}"#,
                "Found Angular",
            ),
        ] {
            let project = Project::new(name, package);
            assert!(project.run(false, false).unwrap().contains(says), "{name}");
            assert!(!project.0.join("web/src").exists(), "only looks");
        }
        let broken = Project::new("broken", "{");
        assert!(
            broken
                .run(false, false)
                .unwrap_err()
                .contains("not valid JSON")
        );
        assert!(front(Path::new("."), "/a'b", false, false).is_err());
    }

    #[test]
    fn it_writes_the_files_once() {
        let project = Project::new("write", r#"{"dependencies":{"react":"19"}}"#);
        let said = project.run(true, false).unwrap();
        assert!(
            said.contains(r#"Admin::at("/office").front(Front::app("web/dist-admin/admin.html"))"#)
        );
        assert!(
            project
                .read("vite.admin.config.ts")
                .contains("base: '/office/'")
        );
        assert!(project.read("src/admin.tsx").contains("url=\"/office\""));
        assert!(!project.read("admin.html").contains('%'));
        project.read("src/hive-admin/react/index.tsx");

        fs::write(project.0.join("web/src/admin.tsx"), "mine").unwrap();
        fs::remove_file(project.0.join("web/admin.html")).unwrap();
        let error = project.run(true, false).unwrap_err();
        assert!(error.contains("admin.tsx") && error.contains("--force"));
        assert_eq!(project.read("src/admin.tsx"), "mine");
        assert!(!project.0.join("web/admin.html").exists(), "all or nothing");
        project.run(true, true).unwrap();
        assert!(project.read("src/admin.tsx").contains("HiveAdmin"));
    }

    /// A file that is added to a front must also be added here.
    #[test]
    fn no_file_of_a_front_is_forgotten() {
        let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../hive-admin/web");
        for (kind, name) in [
            (Kind::React, "react"),
            (Kind::Vue, "vue"),
            (Kind::Svelte, "svelte"),
            (Kind::Angular, "angular"),
        ] {
            let files = kind.files();
            // Only used to make cells.css.
            let tools = ["cells.ts", "geometry.ts"];
            for folder in ["core", name] {
                for file in fs::read_dir(web.join(folder)).unwrap() {
                    let file = file.unwrap().file_name().into_string().unwrap();
                    let path = format!("src/hive-admin/{folder}/{file}");
                    let known = files.iter().any(|(there, _)| *there == path);
                    assert!(known || tools.contains(&file.as_str()), "{path}");
                }
            }
        }
    }
}
