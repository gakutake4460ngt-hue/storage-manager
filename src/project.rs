use crate::scanner::{Entry, EntryKind};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct ProjectSummary {
    pub node_id: usize,
    pub root: PathBuf,
    pub ecosystem: String,
    pub frameworks: Vec<String>,
    pub markers: Vec<String>,
    pub size: u64,
    pub share: f64,
    pub artifact_size: u64,
    pub artifact_ratio: f64,
}

pub fn detect_projects(nodes: &[Entry], total_size: u64) -> Vec<ProjectSummary> {
    let mut projects = Vec::new();
    let mut stack = vec![0_usize];

    while let Some(node_id) = stack.pop() {
        let node = &nodes[node_id];
        let prune_children =
            node_id != 0 && node.kind == EntryKind::Directory && is_artifact_directory(&node.name);

        if node.kind == EntryKind::Directory {
            if let Some((ecosystem, frameworks, markers)) = detect_profile(node, nodes) {
                let artifact_size = artifact_size(nodes, node_id);
                projects.push(ProjectSummary {
                    node_id,
                    root: node.path.clone(),
                    ecosystem,
                    frameworks,
                    markers,
                    size: node.size,
                    share: ratio(node.size, total_size),
                    artifact_size,
                    artifact_ratio: ratio(artifact_size, node.size),
                });
            }

            if !prune_children {
                stack.extend(
                    node.children
                        .iter()
                        .copied()
                        .filter(|child_id| nodes[*child_id].kind == EntryKind::Directory),
                );
            }
        }
    }

    projects.sort_unstable_by(|left, right| {
        right
            .size
            .cmp(&left.size)
            .then_with(|| left.root.cmp(&right.root))
    });
    projects
}

fn ratio(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 / total as f64
    }
}

#[derive(Default)]
struct ManifestNames {
    package_json: bool,
    cargo_toml: bool,
    go_mod: bool,
    pyproject_toml: bool,
    requirements_txt: bool,
    gemfile: bool,
    composer_json: bool,
    pom_xml: bool,
    build_gradle: bool,
    build_gradle_kts: bool,
    pubspec_yaml: bool,
    package_swift: bool,
    csharp_project: Option<String>,
}

fn detect_profile(node: &Entry, nodes: &[Entry]) -> Option<(String, Vec<String>, Vec<String>)> {
    let mut seen = ManifestNames::default();
    for child_id in &node.children {
        let Some(child) = nodes.get(*child_id) else {
            continue;
        };
        if child.kind == EntryKind::Directory {
            continue;
        }
        match child.name.as_str() {
            "package.json" => seen.package_json = true,
            "Cargo.toml" => seen.cargo_toml = true,
            "go.mod" => seen.go_mod = true,
            "pyproject.toml" => seen.pyproject_toml = true,
            "requirements.txt" => seen.requirements_txt = true,
            "Gemfile" => seen.gemfile = true,
            "composer.json" => seen.composer_json = true,
            "pom.xml" => seen.pom_xml = true,
            "build.gradle" => seen.build_gradle = true,
            "build.gradle.kts" => seen.build_gradle_kts = true,
            "pubspec.yaml" => seen.pubspec_yaml = true,
            "Package.swift" => seen.package_swift = true,
            name if name.ends_with(".csproj") && seen.csharp_project.is_none() => {
                seen.csharp_project = Some(child.name.clone());
            }
            _ => {}
        }
    }

    let mut ecosystems = BTreeSet::new();
    let mut frameworks = BTreeSet::new();
    let mut markers = Vec::new();

    if seen.package_json {
        ecosystems.insert("Node.js");
        markers.push("package.json".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("package.json")) {
            frameworks.extend(package_frameworks(&content));
        }
    }

    if seen.cargo_toml {
        ecosystems.insert("Rust");
        markers.push("Cargo.toml".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("Cargo.toml")) {
            frameworks.extend(cargo_frameworks(&content));
        }
    }

    if seen.go_mod {
        ecosystems.insert("Go");
        markers.push("go.mod".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("go.mod")) {
            frameworks.extend(go_frameworks(&content));
        }
    }

    let mut python_content = String::new();
    if seen.pyproject_toml {
        ecosystems.insert("Python");
        markers.push("pyproject.toml".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("pyproject.toml")) {
            python_content.push_str(&content);
        }
    }
    if seen.requirements_txt {
        ecosystems.insert("Python");
        markers.push("requirements.txt".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("requirements.txt")) {
            python_content.push('\n');
            python_content.push_str(&content);
        }
    }
    if !python_content.is_empty() {
        frameworks.extend(python_frameworks(&python_content));
    }

    if seen.gemfile {
        ecosystems.insert("Ruby");
        markers.push("Gemfile".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("Gemfile")) {
            frameworks.extend(gemfile_frameworks(&content));
        }
    }

    if seen.composer_json {
        ecosystems.insert("PHP");
        markers.push("composer.json".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("composer.json")) {
            frameworks.extend(composer_frameworks(&content));
        }
    }

    if seen.pom_xml {
        ecosystems.insert("JVM");
        markers.push("pom.xml".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("pom.xml")) {
            frameworks.extend(jvm_frameworks(&content));
        }
    }

    if seen.build_gradle || seen.build_gradle_kts {
        ecosystems.insert("JVM");
        let marker = if seen.build_gradle_kts {
            "build.gradle.kts"
        } else {
            "build.gradle"
        };
        markers.push(marker.to_string());
        if let Ok(content) = fs::read_to_string(node.path.join(marker)) {
            frameworks.extend(jvm_frameworks(&content));
        }
    }

    if seen.pubspec_yaml {
        ecosystems.insert("Dart");
        markers.push("pubspec.yaml".to_string());
        if let Ok(content) = fs::read_to_string(node.path.join("pubspec.yaml"))
            && (content.contains("flutter:") || content.contains("flutter_"))
        {
            frameworks.insert("Flutter".to_string());
        }
    }

    if seen.package_swift {
        ecosystems.insert("Swift");
        markers.push("Package.swift".to_string());
    }

    if let Some(project_file) = seen.csharp_project {
        ecosystems.insert(".NET");
        markers.push(project_file.clone());
        if let Ok(content) = fs::read_to_string(node.path.join(project_file)) {
            frameworks.extend(dotnet_frameworks(&content));
        }
    }

    if ecosystems.is_empty() {
        return None;
    }

    Some((
        ecosystems.into_iter().collect::<Vec<_>>().join(" + "),
        frameworks.into_iter().collect(),
        markers,
    ))
}

fn package_frameworks(content: &str) -> BTreeSet<String> {
    let mut frameworks = BTreeSet::new();
    let Ok(value) = serde_json::from_str::<Value>(content) else {
        return frameworks;
    };

    for section in ["dependencies", "devDependencies", "peerDependencies"] {
        let Some(dependencies) = value.get(section).and_then(Value::as_object) else {
            continue;
        };
        for name in dependencies.keys() {
            let framework = match name.as_str() {
                "next" => Some("Next.js"),
                "react" | "react-dom" => Some("React"),
                "vue" => Some("Vue"),
                "@angular/core" => Some("Angular"),
                "svelte" => Some("Svelte"),
                "nuxt" => Some("Nuxt"),
                "astro" => Some("Astro"),
                "solid-js" => Some("Solid"),
                "express" => Some("Express"),
                "fastify" => Some("Fastify"),
                "@nestjs/core" => Some("NestJS"),
                "electron" => Some("Electron"),
                "react-native" => Some("React Native"),
                "@remix-run/node" | "@remix-run/react" => Some("Remix"),
                "vite" => Some("Vite"),
                _ => None,
            };
            if let Some(framework) = framework {
                frameworks.insert(framework.to_string());
            }
        }
    }

    frameworks
}

fn cargo_frameworks(content: &str) -> BTreeSet<String> {
    contains_frameworks(
        content,
        &[
            ("axum", "Axum"),
            ("actix-web", "Actix Web"),
            ("rocket", "Rocket"),
            ("tauri", "Tauri"),
            ("bevy", "Bevy"),
            ("ratatui", "Ratatui"),
            ("egui", "egui"),
            ("tokio", "Tokio"),
        ],
    )
}

fn go_frameworks(content: &str) -> BTreeSet<String> {
    contains_frameworks(
        content,
        &[
            ("github.com/gin-gonic/gin", "Gin"),
            ("github.com/labstack/echo", "Echo"),
            ("github.com/gofiber/fiber", "Fiber"),
            ("github.com/gorilla/mux", "Gorilla"),
            ("go-zero", "go-zero"),
        ],
    )
}

fn python_frameworks(content: &str) -> BTreeSet<String> {
    let lowercase = content.to_lowercase();
    contains_frameworks(
        &lowercase,
        &[
            ("django", "Django"),
            ("flask", "Flask"),
            ("fastapi", "FastAPI"),
            ("sqlalchemy", "SQLAlchemy"),
            ("pyramid", "Pyramid"),
            ("tornado", "Tornado"),
        ],
    )
}

fn gemfile_frameworks(content: &str) -> BTreeSet<String> {
    contains_frameworks(
        content,
        &[
            ("rails", "Rails"),
            ("sinatra", "Sinatra"),
            ("hanami", "Hanami"),
        ],
    )
}

fn composer_frameworks(content: &str) -> BTreeSet<String> {
    let mut frameworks = BTreeSet::new();
    let Ok(value) = serde_json::from_str::<Value>(content) else {
        return frameworks;
    };

    for section in ["require", "require-dev"] {
        let Some(dependencies) = value.get(section).and_then(Value::as_object) else {
            continue;
        };
        for name in dependencies.keys() {
            let framework = match name.as_str() {
                "laravel/framework" => Some("Laravel"),
                "symfony/framework-bundle" => Some("Symfony"),
                "slim/slim" => Some("Slim"),
                _ => None,
            };
            if let Some(framework) = framework {
                frameworks.insert(framework.to_string());
            }
        }
    }

    frameworks
}

fn jvm_frameworks(content: &str) -> BTreeSet<String> {
    contains_frameworks(
        content,
        &[
            ("spring-boot", "Spring Boot"),
            ("quarkus", "Quarkus"),
            ("micronaut", "Micronaut"),
            ("android", "Android"),
            ("compose", "Compose"),
        ],
    )
}

fn dotnet_frameworks(content: &str) -> BTreeSet<String> {
    contains_frameworks(
        content,
        &[
            ("Microsoft.NET.Sdk.Web", "ASP.NET Core"),
            ("Microsoft.Maui", ".NET MAUI"),
            ("Blazor", "Blazor"),
        ],
    )
}

fn contains_frameworks(content: &str, mappings: &[(&str, &str)]) -> BTreeSet<String> {
    mappings
        .iter()
        .filter_map(|(needle, label)| content.contains(needle).then_some((*label).to_string()))
        .collect()
}

fn artifact_size(nodes: &[Entry], project_id: usize) -> u64 {
    let mut total = 0_u64;
    let mut stack = nodes[project_id].children.clone();

    while let Some(node_id) = stack.pop() {
        let node = &nodes[node_id];
        if node.kind == EntryKind::Directory && is_artifact_directory(&node.name) {
            total = total.saturating_add(node.size);
        } else {
            stack.extend(node.children.iter().copied());
        }
    }

    total
}

fn is_artifact_directory(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "dist"
            | "build"
            | "out"
            | ".next"
            | ".nuxt"
            | ".svelte-kit"
            | ".turbo"
            | ".cache"
            | ".venv"
            | "venv"
            | "__pycache__"
            | "vendor"
            | "bin"
            | "obj"
            | ".gradle"
            | "coverage"
            | "DerivedData"
            | "Pods"
            | ".dart_tool"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_frameworks_from_package_json() {
        let content = r##"{
            "dependencies": {
                "next": "15.0.0",
                "react": "19.0.0"
            },
            "devDependencies": {
                "vite": "6.0.0"
            }
        }"##;
        let frameworks = package_frameworks(content);
        assert!(frameworks.contains("Next.js"));
        assert!(frameworks.contains("React"));
        assert!(frameworks.contains("Vite"));
    }

    #[test]
    fn detects_frameworks_from_cargo_toml() {
        let frameworks = cargo_frameworks("[dependencies]\naxum = \"0.8\"\ntokio = \"1\"\n");
        assert!(frameworks.contains("Axum"));
        assert!(frameworks.contains("Tokio"));
    }

    #[test]
    fn generated_artifact_names_are_case_sensitive() {
        assert!(is_artifact_directory("node_modules"));
        assert!(is_artifact_directory("target"));
        assert!(!is_artifact_directory("src"));
    }
}
