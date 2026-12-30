use std::path::Path;

/// Inspects standard project manifests in `repo_root` to suggest a deterministic test command.
pub fn detect_default_test_command(repo_root: &Path) -> Option<String> {
    if repo_root.join("Cargo.toml").is_file() {
        return Some("cargo test".to_string());
    }
    if repo_root.join("package.json").is_file() {
        if let Ok(raw) = std::fs::read_to_string(repo_root.join("package.json")) {
            if raw.contains("\"test\"") && !raw.contains("no test specified") {
                return Some("npm test".to_string());
            }
            if raw.contains("\"build\"") {
                return Some("npm run build".to_string());
            }
        }
    }
    if repo_root.join("pyproject.toml").is_file()
        || repo_root.join("pytest.ini").is_file()
        || repo_root.join("tests").is_dir() && repo_root.join("requirements.txt").is_file()
    {
        return Some("python3 -m unittest discover".to_string());
    }
    if repo_root.join("go.mod").is_file() {
        return Some("go test ./...".to_string());
    }
    if repo_root.join("build.gradle.kts").is_file() || repo_root.join("build.gradle").is_file() {
        if repo_root.join("gradlew").is_file() {
            return Some("./gradlew test".to_string());
        }
        return Some("gradle test".to_string());
    }
    if repo_root.join("pom.xml").is_file() {
        if repo_root.join("mvnw").is_file() {
            return Some("./mvnw test".to_string());
        }
        return Some("mvn test".to_string());
    }
    if repo_root.join("Package.swift").is_file() {
        return Some("swift test".to_string());
    }
    if dir_has_file_extension(repo_root, ".sln") || dir_has_file_extension(repo_root, ".csproj") {
        return Some("dotnet test".to_string());
    }
    if repo_root.join("CMakeLists.txt").is_file() {
        if repo_root.join("build").is_dir() {
            return Some(
                "cmake --build build && ctest --test-dir build --output-on-failure".to_string(),
            );
        }
        return Some(
            "cmake -B build && cmake --build build && ctest --test-dir build --output-on-failure"
                .to_string(),
        );
    }
    if repo_root.join("meson.build").is_file() {
        if repo_root.join("builddir").is_dir() {
            return Some("meson test -C builddir".to_string());
        }
        return Some("meson setup builddir && meson test -C builddir".to_string());
    }
    if repo_root.join("Makefile").is_file() {
        if let Ok(mk) = std::fs::read_to_string(repo_root.join("Makefile")) {
            if mk.contains("\ntest:") || mk.starts_with("test:") {
                return Some("make test".to_string());
            }
        }
    }
    None
}

fn dir_has_file_extension(dir: &Path, dot_ext: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry.path().is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.len() > dot_ext.len() && name.ends_with(dot_ext))
    })
}
