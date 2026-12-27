use crate::support::project;
use predicates::prelude::*;

#[test]
fn test_beru_build_warns_on_unsafe_memory_and_strict_fails() {
    let p = project("safety-warn")
        .file(
            "Beru.toml",
            r#"
[package]
name = "safety-warn"
version = "0.1.0"
cxx-std = "c++17"
type = "executable"
"#,
        )
        .file(
            "src/main.cpp",
            r#"
#include <iostream>
int main() {
    int* p = new int(42);
    delete p;
    std::cout << *p << "\n";
    delete p;
    return 0;
}
"#,
        )
        .build();

    // Default mode: warns with Rust-style diagnostics but succeeds
    p.beru("check")
        .assert()
        .success()
        .stderr(predicate::str::contains("E0102"))
        .stderr(predicate::str::contains("E0101"))
        .stderr(predicate::str::contains("W0101"))
        .stderr(predicate::str::contains("--> src/main.cpp:"))
        .stderr(predicate::str::contains("= help:"));

    // Generated toolchain includes memory-safety compiler warning flags
    let tc = std::fs::read_to_string(p.root().join("beru-toolchain.cmake")).unwrap();
    assert!(tc.contains("-Wreturn-local-addr"));
    assert!(tc.contains("/w14172"));

    // --deny-unsafe fails before compiling
    p.beru("check")
        .arg("--deny-unsafe")
        .assert()
        .failure()
        .stderr(predicate::str::contains("memory safety check failed"));

    // --no-safety skips the static analyzer
    p.beru("check")
        .arg("--no-safety")
        .assert()
        .success()
        .stderr(predicate::str::contains("E0101").not());
}

#[test]
fn test_beru_safety_manifest_strict_and_sanitize() {
    let p = project("safety-strict")
        .file(
            "Beru.toml",
            r#"
[package]
name = "safety-strict"
version = "0.1.0"
cxx-std = "c++17"
type = "executable"

[safety]
strict = true
ignore = ["W0101", "W0106"]
"#,
        )
        .file(
            "src/main.cpp",
            r#"
int main() {
    int* p = new int(1);
    return 0;
}
"#,
        )
        .build();

    // W0101 ignored in [safety], so strict check succeeds cleanly
    p.beru("check")
        .assert()
        .success()
        .stderr(predicate::str::contains("W0101").not());
}

#[test]
fn test_beru_audit_json_explain_and_strict() {
    let p = project("audit-app")
        .file(
            "Beru.toml",
            r#"
[package]
name = "audit-app"
version = "0.1.0"
cxx-std = "c++17"
type = "executable"
"#,
        )
        .file(
            "src/main.cpp",
            r#"
#include <string>
#include <utility>
int main() {
    std::string a = "hi";
    auto b = std::move(a);
    return a.size();
}
"#,
        )
        .build();

    // --explain works standalone without needing a project scan
    p.beru("audit")
        .arg("--explain")
        .arg("E0106")
        .assert()
        .success()
        .stdout(predicate::str::contains("use-after-move"))
        .stdout(predicate::str::contains("std::move"));

    // --json reports structured diagnostics
    p.beru("audit")
        .arg("--json")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"code\":\"E0106\""))
        .stdout(predicate::str::contains("\"errors\": 1"));

    // --strict fails on findings
    p.beru("audit")
        .arg("--strict")
        .assert()
        .failure()
        .stderr(predicate::str::contains("memory safety audit failed"));
}

#[test]
fn test_beru_audit_fix_initializes_pointers_and_passes_strict() {
    let p = project("audit-fix")
        .file(
            "Beru.toml",
            r#"
[package]
name = "audit-fix"
version = "0.1.0"
cxx-std = "c++17"
type = "executable"
"#,
        )
        .file(
            "src/main.cpp",
            r#"
int main() {
    int* p;
    return p == nullptr ? 0 : 1;
}
"#,
        )
        .build();

    // Before --fix, strict audit fails on W0105
    p.beru("audit").arg("--strict").assert().failure();

    // Run --fix --strict: rewrites `int* p;` to `int* p = nullptr;` and passes cleanly
    p.beru("audit")
        .arg("--fix")
        .arg("--strict")
        .assert()
        .success()
        .stdout(predicate::str::contains("Applied 1 safe fix(es)"))
        .stdout(predicate::str::contains("Clean:"));

    let fixed = std::fs::read_to_string(p.root().join("src/main.cpp")).unwrap();
    assert!(fixed.contains("int* p = nullptr;"));
}

#[test]
fn test_beru_audit_sarif_and_fix_dry_run_and_new_strict_safety() {
    let p = project("audit-sarif")
        .file(
            "Beru.toml",
            r#"
[package]
name = "audit-sarif"
version = "0.1.0"
cxx-std = "c++17"
type = "executable"
"#,
        )
        .file(
            "src/main.cpp",
            r#"
#include <thread>
int main() {
    int* p;
    std::thread t([&] { (void)p; });
    t.join();
    return 0;
}
"#,
        )
        .build();

    // --format sarif produces valid SARIF 2.1.0 envelope with both W0105 and W0107
    p.beru("audit")
        .arg("--format")
        .arg("sarif")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"version\": \"2.1.0\""))
        .stdout(predicate::str::contains("\"ruleId\":\"W0105\""))
        .stdout(predicate::str::contains("\"ruleId\":\"W0107\""));

    // --fix --dry-run reports fix without modifying file
    p.beru("audit")
        .arg("--fix")
        .arg("--dry-run")
        .assert()
        .success()
        .stdout(predicate::str::contains("Would apply 1 safe fix(es)"));
    let unchanged = std::fs::read_to_string(p.root().join("src/main.cpp")).unwrap();
    assert!(unchanged.contains("int* p;"));

    // beru new --strict-safety writes [safety] strict = true
    p.beru("new")
        .arg("strict-proj")
        .arg("--strict-safety")
        .assert()
        .success();
    let new_manifest = std::fs::read_to_string(p.root().join("strict-proj/Beru.toml")).unwrap();
    assert!(new_manifest.contains("[safety]"));
    assert!(new_manifest.contains("strict = true"));
}

#[test]
fn test_beru_doctor_reports_environment() {
    let p = project("doctor-proj").build();

    p.beru("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("Beru Doctor"))
        .stdout(predicate::str::contains("git"))
        .stdout(predicate::str::contains("cmake"))
        .stdout(predicate::str::contains("sanitizers"))
        .stdout(predicate::str::contains("BERU_HOME"));
}

#[test]
fn test_beru_metadata_and_fresh_fingerprint_build() {
    let p = project("meta-fp")
        .file(
            "Beru.toml",
            r#"
[package]
name = "meta-fp"
version = "0.1.0"
cxx-std = "c++17"
type = "executable"
"#,
        )
        .file("src/main.cpp", "int main() { return 0; }\n")
        .build();

    // beru metadata --format-version 1 returns canonical JSON
    p.beru("metadata")
        .arg("--format-version")
        .arg("1")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"format_version\": 1"))
        .stdout(predicate::str::contains("\"name\": \"meta-fp\""));

    // First build compiles and writes build/.beru-fingerprint
    p.beru("build")
        .assert()
        .success()
        .stdout(predicate::str::contains("built successfully"));
    assert!(p.root().join("build/.beru-fingerprint").exists());

    // Second build hits fingerprint and skips CMake completely
    p.beru("build")
        .assert()
        .success()
        .stdout(predicate::str::contains("built successfully (fresh)"));
}
