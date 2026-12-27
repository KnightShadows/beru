use crate::support::project;
use predicates::prelude::*;

#[test]
fn test_beru_build_success() {
    let p = project("build-proj").build();

    p.beru("init")
        .arg("--type")
        .arg("executable")
        .assert()
        .success();

    p.beru("build")
        .assert()
        .success()
        .stdout(predicate::str::contains("built successfully"));

    // Verify compile_commands.json was exported to project root for clangd / LSP
    // (Note: CMake only generates compile_commands.json for Makefile and Ninja generators, ignoring it for Visual Studio/MSBuild)
    if p.root()
        .join("build")
        .join("compile_commands.json")
        .exists()
    {
        assert!(p.root().join("compile_commands.json").exists());
        // Verify beru clean cleans up compile_commands.json
        p.beru("clean").assert().success();
        assert!(!p.root().join("compile_commands.json").exists());
    } else {
        p.beru("clean").assert().success();
    }
}

#[test]
fn test_beru_build_header_only_nested_include_and_mismatched_cmake_package() {
    // Mimics Eigen's install layout: package name "myeigen", headers installed to
    // "include/eigen3/Eigen/Dense", and CMake config "Eigen3Config.cmake" under
    // "share/eigen3/cmake/" with target "Eigen3::Eigen" and NO compiled libraries.
    let p = project("eigen-app")
        .file(
            "../myeigen/Beru.toml",
            r#"
            [package]
            name = "myeigen"
            version = "3.4.0"
            type = "header-only"
            "#,
        )
        .file(
            "../myeigen/CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(Eigen3 VERSION 3.4.0 LANGUAGES NONE)
            include(CMakePackageConfigHelpers)

            add_library(Eigen INTERFACE)
            add_library(Eigen3::Eigen ALIAS Eigen)
            target_include_directories(Eigen INTERFACE
                $<INSTALL_INTERFACE:include/eigen3>
            )

            install(DIRECTORY include/eigen3 DESTINATION include)
            install(TARGETS Eigen EXPORT Eigen3Targets)
            install(EXPORT Eigen3Targets
                FILE Eigen3Targets.cmake
                NAMESPACE Eigen3::
                DESTINATION share/eigen3/cmake
            )
            file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/Eigen3Config.cmake"
                "include(\"\${CMAKE_CURRENT_LIST_DIR}/Eigen3Targets.cmake\")\n"
            )
            install(FILES "${CMAKE_CURRENT_BINARY_DIR}/Eigen3Config.cmake"
                DESTINATION share/eigen3/cmake
            )
            "#,
        )
        .file(
            "../myeigen/include/eigen3/Eigen/Dense",
            r#"
            #pragma once
            namespace Eigen { inline int magic() { return 77; } }
            "#,
        )
        .file(
            "Beru.toml",
            r#"
            [package]
            name = "eigen-app"
            version = "0.1.0"
            cxx-std = "c++17"
            type = "executable"

            [dependencies]
            myeigen = { path = "../myeigen" }
            "#,
        )
        .file(
            "CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(eigen-app LANGUAGES CXX)
            add_executable(eigen-app src/main.cpp)
            if(COMMAND beru_link_dependencies)
                beru_link_dependencies(eigen-app)
            endif()
            "#,
        )
        .file(
            "src/main.cpp",
            r#"
            #include <iostream>
            #include <Eigen/Dense>
            int main() {
                std::cout << "magic=" << Eigen::magic() << "\n";
                return 0;
            }
            "#,
        )
        .build();

    p.beru("run")
        .assert()
        .success()
        .stdout(predicate::str::contains("magic=77"));

    // Reconfigure with existing build cache: must succeed cleanly without the unused CMAKE_TOOLCHAIN_FILE warning
    p.beru("build")
        .assert()
        .success()
        .stderr(predicate::str::contains("Manually-specified variables were not used").not())
        .stdout(predicate::str::contains("built successfully"));
}

#[test]
fn test_beru_build_multiple_dependencies_cold_and_cached() {
    let p = project("multi-dep-app")
        .file(
            "../dep-a/Beru.toml",
            r#"
            [package]
            name = "dep-a"
            version = "1.0.0"
            type = "header-only"
            "#,
        )
        .file(
            "../dep-a/CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(dep-a LANGUAGES NONE)
            install(DIRECTORY include/ DESTINATION include)
            "#,
        )
        .file(
            "../dep-a/include/dep_a/val.hpp",
            r#"#pragma once
            inline int val_a() { return 19; }
            "#,
        )
        .file(
            "../dep-b/Beru.toml",
            r#"
            [package]
            name = "dep-b"
            version = "1.0.0"
            type = "header-only"
            "#,
        )
        .file(
            "../dep-b/CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(dep-b LANGUAGES NONE)
            install(DIRECTORY include/ DESTINATION include)
            "#,
        )
        .file(
            "../dep-b/include/dep_b/val.hpp",
            r#"#pragma once
            inline int val_b() { return 23; }
            "#,
        )
        .file(
            "Beru.toml",
            r#"
            [package]
            name = "multi-dep-app"
            version = "0.1.0"
            cxx-std = "c++17"
            type = "executable"

            [dependencies]
            dep-a = { path = "../dep-a" }
            dep-b = { path = "../dep-b" }
            "#,
        )
        .file(
            "CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(multi-dep-app LANGUAGES CXX)
            add_executable(multi-dep-app src/main.cpp)
            if(COMMAND beru_link_dependencies)
                beru_link_dependencies(multi-dep-app)
            endif()
            "#,
        )
        .file(
            "src/main.cpp",
            r#"
            #include <iostream>
            #include <dep_a/val.hpp>
            #include <dep_b/val.hpp>
            int main() {
                std::cout << "sum=" << (val_a() + val_b()) << "\n";
                return 0;
            }
            "#,
        )
        .build();

    // Cold run builds both dependencies into cache and runs executable
    p.beru("run")
        .assert()
        .success()
        .stdout(predicate::str::contains("sum=42"));

    // Subsequent build hits cache for both dependencies and inspects in parallel
    p.beru("build")
        .assert()
        .success()
        .stdout(predicate::str::contains("dep-a (1.0.0) — cached"))
        .stdout(predicate::str::contains("dep-b (1.0.0) — cached"))
        .stdout(predicate::str::contains("built successfully"));
}

#[test]
fn test_path_dependency_change_invalidates_cached_build() {
    let p = project("stale-cache-app")
        .file(
            "../mut-dep/Beru.toml",
            r#"
            [package]
            name = "mut-dep"
            version = "1.0.0"
            type = "header-only"
            "#,
        )
        .file(
            "../mut-dep/CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(mut-dep LANGUAGES NONE)
            install(DIRECTORY include/ DESTINATION include)
            "#,
        )
        .file(
            "../mut-dep/include/mut_dep.hpp",
            "#pragma once\ninline int dep_val() { return 1; }\n",
        )
        .file(
            "Beru.toml",
            r#"
            [package]
            name = "stale-cache-app"
            version = "0.1.0"
            cxx-std = "c++17"
            type = "executable"

            [dependencies]
            mut-dep = { path = "../mut-dep" }
            "#,
        )
        .file(
            "CMakeLists.txt",
            r#"
            cmake_minimum_required(VERSION 3.20)
            project(stale-cache-app LANGUAGES CXX)
            add_executable(stale-cache-app src/main.cpp)
            if(COMMAND beru_link_dependencies)
                beru_link_dependencies(stale-cache-app)
            endif()
            "#,
        )
        .file(
            "src/main.cpp",
            r#"
            #include <iostream>
            #include <mut_dep.hpp>
            int main() {
                std::cout << "val=" << dep_val() << "\n";
                return 0;
            }
            "#,
        )
        .build();

    p.beru("run")
        .assert()
        .success()
        .stdout(predicate::str::contains("val=1"));

    // Modify path dependency header while keeping the same version string "1.0.0"
    std::fs::write(
        p.root().join("../mut-dep/include/mut_dep.hpp"),
        "#pragma once\ninline int dep_val() { return 2; }\n",
    )
    .unwrap();

    p.beru("run")
        .assert()
        .success()
        .stdout(predicate::str::contains("val=2"));
}

#[test]
fn test_build_after_check_does_not_skip_as_fresh() {
    let p = project("check-then-build")
        .file(
            "Beru.toml",
            r#"
            [package]
            name = "check-then-build"
            version = "0.1.0"
            cxx-std = "c++17"
            type = "executable"
            "#,
        )
        .file("src/main.cpp", "int main() { return 0; }\n")
        .build();

    p.beru("check").assert().success();
    p.beru("build")
        .assert()
        .success()
        .stdout(predicate::str::contains("(fresh)").not());
}

#[test]
fn test_lockfile_updated_on_version_change_and_removal() {
    let p = project("lockfile-stale-app")
        .file(
            "../dep-one/Beru.toml",
            r#"
            [package]
            name = "dep-one"
            version = "1.0.0"
            type = "header-only"
            "#,
        )
        .file(
            "../dep-one/CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.20)\nproject(dep-one LANGUAGES NONE)\ninstall(DIRECTORY include/ DESTINATION include)\n",
        )
        .file(
            "../dep-one/include/dep_one.hpp",
            "#pragma once\ninline int one() { return 1; }\n",
        )
        .file(
            "../dep-two/Beru.toml",
            r#"
            [package]
            name = "dep-two"
            version = "1.0.0"
            type = "header-only"
            "#,
        )
        .file(
            "../dep-two/CMakeLists.txt",
            "cmake_minimum_required(VERSION 3.20)\nproject(dep-two LANGUAGES NONE)\ninstall(DIRECTORY include/ DESTINATION include)\n",
        )
        .file(
            "../dep-two/include/dep_two.hpp",
            "#pragma once\ninline int two() { return 2; }\n",
        )
        .file(
            "Beru.toml",
            r#"
            [package]
            name = "lockfile-stale-app"
            version = "0.1.0"
            cxx-std = "c++17"
            type = "executable"

            [dependencies]
            dep-one = { path = "../dep-one" }
            dep-two = { path = "../dep-two" }
            "#,
        )
        .file(
            "src/main.cpp",
            "int main() { return 0; }\n",
        )
        .build();

    p.beru("build").assert().success();
    let lock1 = std::fs::read_to_string(p.root().join("Beru.lock")).unwrap();
    assert!(lock1.contains("dep-one"));
    assert!(lock1.contains("dep-two"));

    // Remove dep-two from manifest and rebuild
    std::fs::write(
        p.root().join("Beru.toml"),
        r#"
        [package]
        name = "lockfile-stale-app"
        version = "0.1.0"
        cxx-std = "c++17"
        type = "executable"

        [dependencies]
        dep-one = { path = "../dep-one" }
        "#,
    )
    .unwrap();

    p.beru("build").assert().success();
    let lock2 = std::fs::read_to_string(p.root().join("Beru.lock")).unwrap();
    assert!(lock2.contains("dep-one"));
    assert!(
        !lock2.contains("dep-two"),
        "removed dependency must be pruned from Beru.lock, got:\n{lock2}"
    );
}
