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
