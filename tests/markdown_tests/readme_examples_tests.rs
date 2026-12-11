// =============================================================================
//    Copyright (c) 2026 Haixing Hu.
//
//    SPDX-License-Identifier: Apache-2.0
//
//    Licensed under the Apache License, Version 2.0.
// =============================================================================

use std::fs;
use std::fs::File;
use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use toml::Table;
use toml::Value;
use toml::from_str;

use super::process::ProcessOutcome;
use super::process::run_with_timeout;

fn timestamp_nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

#[test]
fn test_markdown_process_child() {
    match std::env::var("QUBIT_ID_MARKDOWN_CHILD_MODE").as_deref() {
        Ok("fail") => panic!("controlled child failure"),
        Ok("wait") => loop {
            thread::park_timeout(Duration::from_secs(1));
        },
        Ok("tree-parent") => {
            let address = std::env::var("QUBIT_ID_MARKDOWN_CHILD_ADDRESS").unwrap();
            let ready_path = PathBuf::from(std::env::var("QUBIT_ID_MARKDOWN_READY_PATH").unwrap());
            let mut parent = TcpStream::connect(&address).unwrap();
            parent.write_all(b"P").unwrap();

            let executable = std::env::current_exe().unwrap();
            let mut descendant = Command::new(executable)
                .arg("--exact")
                .arg("markdown_tests::readme_examples_tests::test_markdown_process_child")
                .arg("--nocapture")
                .env("QUBIT_ID_MARKDOWN_CHILD_MODE", "tree-descendant")
                .env("QUBIT_ID_MARKDOWN_CHILD_ADDRESS", address)
                .env("QUBIT_ID_MARKDOWN_READY_PATH", &ready_path)
                .spawn()
                .unwrap();
            let started = Instant::now();
            while !ready_path.exists() && started.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(ready_path.exists(), "descendant did not report readiness");
            thread::sleep(Duration::from_secs(10));
            let _ = descendant.kill();
            let _ = descendant.wait();
        }
        Ok("tree-descendant") => {
            let address = std::env::var("QUBIT_ID_MARKDOWN_CHILD_ADDRESS").unwrap();
            let ready_path = PathBuf::from(std::env::var("QUBIT_ID_MARKDOWN_READY_PATH").unwrap());
            let mut descendant = TcpStream::connect(address).unwrap();
            descendant.write_all(b"D").unwrap();
            File::create(ready_path).unwrap();
            thread::sleep(Duration::from_secs(10));
        }
        Ok("control") => {
            let address = std::env::var("QUBIT_ID_MARKDOWN_CHILD_ADDRESS").unwrap();
            let mut control = TcpStream::connect(address).unwrap();
            control.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
            control.write_all(b"C").unwrap();
            let mut stop = [0];
            control.read_exact(&mut stop).unwrap();
            assert_eq!(stop, *b"q");
            control.write_all(b"Q").unwrap();
        }
        _ => {}
    }
}

#[test]
#[cfg(any(unix, windows))]
fn test_markdown_process_timeout_helper_handles_success_failure_and_hang() {
    let temp = std::env::temp_dir().join(format!("qubit-markdown-process-{}", timestamp_nonce()));
    fs::create_dir_all(&temp).unwrap();
    let success = controlled_child("success", &temp.join("success.log"), Duration::from_secs(2)).unwrap();
    assert!(success.status.success());
    let failure = controlled_child("fail", &temp.join("failure.log"), Duration::from_secs(2)).unwrap();
    assert!(!failure.status.success());
    let error = controlled_child("wait", &temp.join("wait.log"), Duration::from_millis(50)).unwrap_err();
    assert!(error.contains("controlled wait"), "{error}");
    let _ = fs::remove_dir_all(temp);
}

#[test]
#[cfg(any(unix, windows))]
fn test_markdown_process_timeout_terminates_descendants() {
    let temp = std::env::temp_dir().join(format!("qubit-markdown-tree-{}", timestamp_nonce()));
    fs::create_dir_all(&temp).unwrap();
    let ready_path = temp.join("descendant.ready");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap().to_string();

    let executable = std::env::current_exe().unwrap();
    let mut control = Command::new(&executable)
        .arg("--exact")
        .arg("markdown_tests::readme_examples_tests::test_markdown_process_child")
        .arg("--nocapture")
        .env("QUBIT_ID_MARKDOWN_CHILD_MODE", "control")
        .env("QUBIT_ID_MARKDOWN_CHILD_ADDRESS", &address)
        .spawn()
        .unwrap();

    let child_address = address.clone();
    let child_ready_path = ready_path.clone();
    let log_path = temp.join("tree.log");
    let worker = thread::spawn(move || {
        let executable = std::env::current_exe().unwrap();
        let mut command = Command::new(executable);
        command
            .arg("--exact")
            .arg("markdown_tests::readme_examples_tests::test_markdown_process_child")
            .arg("--nocapture")
            .env("QUBIT_ID_MARKDOWN_CHILD_MODE", "tree-parent")
            .env("QUBIT_ID_MARKDOWN_CHILD_ADDRESS", child_address)
            .env("QUBIT_ID_MARKDOWN_READY_PATH", child_ready_path);
        run_with_timeout(command, Duration::from_secs(5), "controlled tree", &log_path)
    });

    let mut roles = Vec::new();
    let mut accepted = Vec::new();
    let started = Instant::now();
    while roles.len() < 3 && started.elapsed() < Duration::from_secs(2) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut role = [0];
                stream.read_exact(&mut role).unwrap();
                roles.push(role[0]);
                accepted.push(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept process handshake: {error}"),
        }
    }
    assert!(roles.contains(&b'P'), "parent process did not handshake: {roles:?}");
    assert!(roles.contains(&b'D'), "descendant process did not handshake: {roles:?}");
    assert!(roles.contains(&b'C'), "control process did not handshake: {roles:?}");
    assert!(ready_path.exists(), "descendant did not write its readiness file");

    let error = worker.join().unwrap().unwrap_err();
    assert!(error.contains("controlled tree"), "{error}");
    let mut parent_eof = false;
    let mut descendant_eof = false;
    let mut control_stream = None;
    for (role, stream) in roles.iter().copied().zip(accepted.iter_mut()) {
        match role {
            b'P' => parent_eof = wait_for_eof(stream, Duration::from_secs(2)),
            b'D' => descendant_eof = wait_for_eof(stream, Duration::from_secs(2)),
            b'C' => control_stream = Some(stream),
            _ => unreachable!(),
        }
    }
    let control_stream = control_stream.expect("control handshake was accepted");
    control_stream.write_all(b"q").unwrap();
    let mut stopped = [0];
    control_stream.read_exact(&mut stopped).unwrap();
    assert_eq!(stopped, *b"Q");
    assert!(
        control.wait().unwrap().success(),
        "control process exited unsuccessfully"
    );
    let _ = fs::remove_dir_all(temp);
    assert!(parent_eof, "timed-out parent connection stayed open");
    assert!(descendant_eof, "timed-out descendant connection stayed open");
}

#[cfg(any(unix, windows))]
fn wait_for_eof(stream: &mut TcpStream, budget: Duration) -> bool {
    stream.set_read_timeout(Some(budget)).unwrap();
    let mut byte = [0];
    matches!(stream.read(&mut byte), Ok(0))
}

#[cfg(any(unix, windows))]
fn controlled_child(mode: &str, log: &Path, budget: Duration) -> Result<ProcessOutcome, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(executable);
    command
        .arg("--exact")
        .arg("markdown_tests::readme_examples_tests::test_markdown_process_child")
        .arg("--nocapture")
        .env("QUBIT_ID_MARKDOWN_CHILD_MODE", mode);
    run_with_timeout(command, budget, &format!("controlled {mode}"), log)
}

/// Extracts Rust code fences from a Markdown file.
///
/// # Parameters
///
/// * `path` - Markdown file to read.
///
/// # Returns
///
/// One source string for each Rust or `rs` code fence.
///
/// # Panics
///
/// Panics when the Markdown file cannot be read.
fn assert_document_versions_match(manifest_dir: &Path) -> Result<(), String> {
    let cargo: Value = from_str(&fs::read_to_string(manifest_dir.join("Cargo.toml")).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let package_version = cargo["package"]["version"]
        .as_str()
        .ok_or("Cargo package.version missing")?;
    let expected = package_version.split('.').take(2).collect::<Vec<_>>().join(".");
    for relative in [
        "README.md",
        "README.zh_CN.md",
        "doc/user_guide.md",
        "doc/user_guide.zh_CN.md",
    ] {
        let content = fs::read_to_string(manifest_dir.join(relative)).map_err(|e| e.to_string())?;
        let mut found = Vec::new();
        for line in content
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("qubit-id ="))
        {
            let parsed: Table = from_str(line).map_err(|e| format!("{relative}: invalid qubit-id dependency: {e}"))?;
            let dependency = &parsed["qubit-id"];
            let version = dependency
                .as_str()
                .or_else(|| dependency.get("version").and_then(Value::as_str))
                .ok_or_else(|| format!("{relative}: qubit-id dependency has no version"))?;
            found.push(version.to_owned());
        }
        if found.is_empty() || found.iter().any(|version| version != &expected) {
            return Err(format!(
                "{relative}: qubit-id dependency versions {found:?} do not match {expected}"
            ));
        }
        if relative.starts_with("doc/")
            && !content.lines().any(|line| {
                line.contains("qubit-id")
                    && line.contains(&expected)
                    && (line.contains("series") || line.contains("系列"))
            })
        {
            return Err(format!(
                "{relative}: guide version declaration does not match {expected}"
            ));
        }
    }
    Ok(())
}

#[test]
fn test_review_markdown_document_versions_match_package_minor() {
    assert_document_versions_match(&PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap();
}

/// Verifies that both READMEs retain key feature, API, and benchmark
/// references.
#[test]
fn test_readmes_retain_feature_and_benchmark_contract_tokens() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let readmes = [
        (
            "README.md",
            [
                "`IdMode::Spread`",
                "`i64::MAX`",
                "`try_generate()`",
                "`generate()`",
                "`generate_async()`",
                "`RestartPolicy::Immediate`",
                "`IdGenerationError::EpochAhead`",
                "`compose_at(time, sequence)`",
                "max_clock_skew",
                "`IdGenerator`",
                "`TryIdGenerator`",
                "`AsyncIdGenerator`",
            ],
        ),
        (
            "README.zh_CN.md",
            [
                "`IdMode::Spread`",
                "`i64::MAX`",
                "`try_generate()`",
                "`generate()`",
                "`generate_async()`",
                "`RestartPolicy::Immediate`",
                "`IdGenerationError::EpochAhead`",
                "`compose_at(time, sequence)`",
                "max_clock_skew",
                "`IdGenerator`",
                "`TryIdGenerator`",
                "`AsyncIdGenerator`",
            ],
        ),
    ];
    let common_fragments = [
        r#"default-features = false, features = ["classic-snowflake"]"#,
        r#"default-features = false, features = ["sonyflake"]"#,
        r#"default-features = false, features = ["uuid"]"#,
        "`now >= expires_at`",
        "`Arc<dyn IdGenerator<Id>>`",
        "Arc<dyn IdGenerator<Uuid>>",
        "`Arc<dyn AsyncIdGenerator<Id>>`",
        "`ManualMonotonicClock`",
        "`UuidV4Generator`",
        "`ClassicalSnowflakeGenerator`",
        "cargo bench --no-default-features --features uuid --bench uuid_comparison",
    ];

    for (name, deployment_fragments) in readmes {
        let content = fs::read_to_string(manifest_dir.join(name))
            .unwrap_or_else(|error| panic!("failed to read {name}: {error}"));
        for fragment in common_fragments {
            assert!(content.contains(fragment), "{name} must contain `{fragment}`");
        }
        for fragment in deployment_fragments {
            assert!(content.contains(fragment), "{name} must contain `{fragment}`");
        }
        for stale_fragment in ["start_time", "StartTimeAhead"] {
            assert!(
                !content.contains(stale_fragment),
                "{name} must not contain obsolete API `{stale_fragment}`"
            );
        }
    }
}

/// Verifies that async documentation retains its API reference and rejects a
/// stale allocation claim.
#[test]
fn test_async_documentation_retains_api_and_rejects_stale_allocation_claim() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let readme = fs::read_to_string(manifest_dir.join("README.md")).expect("README.md should be readable");

    assert!(
        !readme.contains("allocation-free inherent Future"),
        "README.md must not claim that every async path is allocation-free"
    );

    for path in [
        "src/snowflake/qubit/snowflake_generator.rs",
        "src/snowflake/classical/classical_snowflake_generator.rs",
        "src/snowflake/sonyflake/sonyflake_generator.rs",
    ] {
        let source = fs::read_to_string(manifest_dir.join(path))
            .unwrap_or_else(|error| panic!("failed to read {path}: {error}"));
        assert!(
            source.contains("generate_async"),
            "{path} must expose its inherent async method"
        );
    }
}

/// Verifies that both READMEs describe generation failures as structured
/// errors rather than panics.
#[test]
fn test_readmes_document_structured_generation_failures() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let readmes = [
        (
            "README.md",
            "IdGenerationError::RandomSourceFailed",
            "IdGenerationError::GeneratorExpired",
            ["UUID generation panics", "builders panic"],
        ),
        (
            "README.zh_CN.md",
            "IdGenerationError::RandomSourceFailed",
            "IdGenerationError::GeneratorExpired",
            ["UUID 生成会 panic", "构建器会 panic"],
        ),
    ];

    for (name, random_failure, expired_error, forbidden_fragments) in readmes {
        let content = fs::read_to_string(manifest_dir.join(name))
            .unwrap_or_else(|error| panic!("failed to read {name}: {error}"));
        for fragment in [random_failure, expired_error] {
            assert!(content.contains(fragment), "{name} must contain `{fragment}`");
        }
        for fragment in forbidden_fragments {
            assert!(
                !content.contains(fragment),
                "{name} must not contain stale panic contract `{fragment}`"
            );
        }
    }
}

/// Verifies that docs.rs builds the complete feature-gated public API.
#[test]
fn test_docs_rs_build_enables_all_features() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest = fs::read_to_string(manifest_dir.join("Cargo.toml")).expect("Cargo.toml should be readable");
    let manifest_value = from_str::<Table>(&manifest).expect("Cargo.toml should be valid TOML");
    let package = manifest_value
        .get("package")
        .and_then(Value::as_table)
        .expect("Cargo.toml must define a package table");
    let docs_rs = package
        .get("metadata")
        .and_then(Value::as_table)
        .and_then(|metadata| metadata.get("docs"))
        .and_then(Value::as_table)
        .and_then(|docs| docs.get("rs"))
        .and_then(Value::as_table)
        .expect("Cargo.toml must define package.metadata.docs.rs");

    assert!(
        docs_rs
            .get("all-features")
            .and_then(Value::as_bool)
            .is_some_and(|all_features| all_features),
        "Cargo.toml must enable all features for docs.rs"
    );

    let rustdoc_args = docs_rs
        .get("rustdoc-args")
        .and_then(Value::as_array)
        .expect("Cargo.toml must define docs.rs rustdoc arguments");
    assert!(
        rustdoc_args.iter().filter_map(Value::as_str).eq(["--cfg", "docsrs"]),
        "Cargo.toml must enable docsrs cfg for feature annotations"
    );

    let includes_docs = package
        .get("include")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|path| path == "/doc/**");
    assert!(
        includes_docs,
        "Cargo.toml must include the user guide directory in packages"
    );

    let crate_root = fs::read_to_string(manifest_dir.join("src/lib.rs")).expect("src/lib.rs should be readable");
    for fragment in [
        "#![cfg_attr(docsrs, feature(doc_cfg))]",
        "doc(cfg(feature = \"qubit-snowflake\"))",
        "doc(cfg(feature = \"classic-snowflake\"))",
        "doc(cfg(feature = \"sonyflake\"))",
        "doc(cfg(feature = \"uuid\"))",
    ] {
        assert!(
            crate_root.contains(fragment),
            "src/lib.rs must annotate feature-gated API with `{fragment}`"
        );
    }
}
