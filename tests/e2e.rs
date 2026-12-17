use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

/// Builds a flint command isolated from the outer runner environment.
fn flint_command(args: &[&str], cwd: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
    cmd.args(args)
        .env_remove("MISE_CONFIG_ROOT")
        .env_remove("MISE_PROJECT_ROOT")
        .env_remove("FLINT_CONFIG_DIR")
        // Keep test output stable regardless of whether the outer runner is CI.
        .env_remove("CI")
        .env_remove("GITHUB_ACTIONS")
        .env_remove("GITHUB_ACTION")
        .env_remove("GITHUB_WORKFLOW")
        .env_remove("GITHUB_COM_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN")
        .env_remove("GH_ENTERPRISE_TOKEN")
        .env_remove("GITHUB_ENTERPRISE_TOKEN")
        .env_remove("GH_HOST")
        .env_remove("GITHUB_API_URL")
        .env_remove("GITHUB_EVENT_NAME")
        .env_remove("GITHUB_REPOSITORY")
        .env_remove("GITHUB_BASE_REF")
        .env_remove("GITHUB_HEAD_REF")
        .env_remove("PR_HEAD_REPO")
        // Prevent a developer's real gh login from changing token fallback tests.
        .env("GH_CONFIG_DIR", cwd.join(".gh-config-do-not-use"))
        .current_dir(cwd);
    cmd
}

/// Runs the flint binary with additional environment variables.
fn flint_with_env(args: &[&str], cwd: &Path, env: &[(&str, &str)]) -> Output {
    let mut cmd = flint_command(args, cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to spawn flint")
}

fn combined_output(out: &Output) -> String {
    let mut combined = out.stdout.clone();
    combined.extend_from_slice(&out.stderr);
    String::from_utf8_lossy(&combined).into_owned()
}

/// Creates a temp directory initialised as a git repo with branch `main`.
fn git_repo() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "test@test.com"],
        vec!["config", "user.name", "Test"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(dir.path())
            .output()
            .expect("failed to spawn git");
        assert!(
            out.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    dir
}

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("failed to spawn git");
    assert!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git_stdout(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("failed to spawn git");
    assert!(
        out.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("git output should be UTF-8")
}

#[test]
fn changed_files_uses_changed_file_semantics_and_is_deterministic() {
    let repo = git_repo();
    let root = repo.path();

    std::fs::create_dir_all(root.join("excluded")).unwrap();
    std::fs::write(
        root.join(".gitattributes"),
        "generated.txt linguist-generated\n",
    )
    .unwrap();
    std::fs::write(
        root.join("flint.toml"),
        "[settings]\nexclude = [\"excluded/**\"]\n",
    )
    .unwrap();
    for name in [
        "staged.txt",
        "unstaged.txt",
        "deleted.txt",
        "generated.txt",
        "excluded/ignored.txt",
    ] {
        std::fs::write(root.join(name), "base\n").unwrap();
    }
    git(root, &["add", "--all"]);
    git(root, &["commit", "-q", "-m", "base"]);
    git(root, &["switch", "-q", "-c", "feature"]);

    std::fs::write(root.join("committed.txt"), "committed\n").unwrap();
    // Windows does not allow control characters (including newlines) in file
    // names. Keep this case on platforms where the filesystem supports it so
    // the NUL-delimited output remains covered there; the space-containing
    // filename below still exercises safe machine-readable output on Windows.
    #[cfg(not(windows))]
    std::fs::write(root.join("line\nbreak.txt"), "newline\n").unwrap();
    std::fs::write(root.join("space name.txt"), "space\n").unwrap();
    let mut committed_paths = vec!["add", "--", "committed.txt", "space name.txt"];
    #[cfg(not(windows))]
    committed_paths.push("line\nbreak.txt");
    git(root, &committed_paths);
    git(root, &["commit", "-q", "-m", "committed changes"]);

    std::fs::write(root.join("staged.txt"), "staged\n").unwrap();
    git(root, &["add", "--", "staged.txt"]);
    std::fs::write(root.join("unstaged.txt"), "unstaged\n").unwrap();
    git(root, &["rm", "-q", "--", "deleted.txt"]);
    std::fs::write(root.join("generated.txt"), "generated changed\n").unwrap();
    std::fs::write(root.join("excluded/ignored.txt"), "excluded changed\n").unwrap();
    std::fs::write(root.join("untracked.txt"), "not staged\n").unwrap();

    let out = flint_with_env(&["changed-files", "--null"], root, &[]);
    assert!(out.status.success(), "{:?}", combined_output(&out));
    assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);

    let mut expected = vec![
        "committed.txt",
        "space name.txt",
        "staged.txt",
        "unstaged.txt",
    ];
    #[cfg(not(windows))]
    expected.push("line\nbreak.txt");
    expected.sort_unstable();
    let expected = expected.join("\0") + "\0";
    assert_eq!(out.stdout, expected.as_bytes());

    let line_output = flint_with_env(&["changed-files"], root, &[]);
    assert!(
        line_output.status.success(),
        "{:?}",
        combined_output(&line_output)
    );
    let mut expected_lines = vec![
        "committed.txt",
        "space name.txt",
        "staged.txt",
        "unstaged.txt",
    ];
    #[cfg(not(windows))]
    expected_lines.push("line\nbreak.txt");
    expected_lines.sort_unstable();
    let expected_lines = expected_lines.join("\n") + "\n";
    assert_eq!(line_output.stdout, expected_lines.as_bytes());

    let base = git_stdout(root, &["rev-parse", "main"]);
    let args = ["changed-files", "--null", "--new-from-rev", base.trim()];
    let from_rev = flint_with_env(&args, root, &[]);
    assert!(
        from_rev.status.success(),
        "{:?}",
        combined_output(&from_rev)
    );
    assert_eq!(from_rev.stdout, out.stdout);

    let cli_precedence = flint_with_env(
        &["changed-files", "--null", "--new-from-rev", base.trim()],
        root,
        &[("FLINT_NEW_FROM_REV", "missing-ref")],
    );
    assert!(
        cli_precedence.status.success(),
        "{:?}",
        combined_output(&cli_precedence)
    );
    assert_eq!(cli_precedence.stdout, out.stdout);

    let env_options = flint_with_env(
        &["changed-files", "--null"],
        root,
        &[
            ("FLINT_NEW_FROM_REV", base.trim()),
            ("FLINT_TO_REF", "HEAD"),
        ],
    );
    assert!(
        env_options.status.success(),
        "{:?}",
        combined_output(&env_options)
    );
    assert_eq!(env_options.stdout, out.stdout);

    let to_main = flint_with_env(&["changed-files", "--null", "--to-ref", "main"], root, &[]);
    assert!(to_main.status.success(), "{:?}", combined_output(&to_main));
    assert_eq!(to_main.stdout, b"staged.txt\0unstaged.txt\0");

    let full = flint_with_env(&["changed-files", "--full", "--null"], root, &[]);
    assert!(full.status.success(), "{:?}", combined_output(&full));
    let full_again = flint_with_env(&["changed-files", "--full", "--null"], root, &[]);
    assert_eq!(full.stdout, full_again.stdout);
    let fallback = flint_with_env(
        &["changed-files", "--null", "--new-from-rev", "missing-ref"],
        root,
        &[],
    );
    assert!(
        fallback.status.success(),
        "{:?}",
        combined_output(&fallback)
    );
    assert_eq!(fallback.stdout, full.stdout);
    let full_paths = full
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect::<Vec<_>>();
    assert!(full_paths.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(full_paths.iter().any(|path| *path == b"committed.txt"));
    #[cfg(not(windows))]
    assert!(full_paths.iter().any(|path| *path == b"line\nbreak.txt"));
    assert!(full_paths.iter().any(|path| *path == b"space name.txt"));
    assert!(!full_paths.iter().any(|path| *path == b"generated.txt"));
    assert!(
        !full_paths
            .iter()
            .any(|path| *path == b"excluded/ignored.txt")
    );
    assert!(!full_paths.iter().any(|path| *path == b"deleted.txt"));
    assert!(!full_paths.iter().any(|path| *path == b"untracked.txt"));

    let filtered = flint_with_env(
        &[
            "changed-files",
            "--full",
            "--null",
            "--include",
            "*.txt",
            "--include",
            "README.md",
            "--exclude",
            "space*",
        ],
        root,
        &[],
    );
    assert!(
        filtered.status.success(),
        "{:?}",
        combined_output(&filtered)
    );
    let filtered_paths = filtered
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .collect::<Vec<_>>();
    assert!(filtered_paths.iter().any(|path| *path == b"committed.txt"));
    assert!(!filtered_paths.iter().any(|path| *path == b"space name.txt"));
    assert!(!filtered_paths.iter().any(|path| *path == b"README.md"));
    assert!(!filtered_paths.iter().any(|path| *path == b"generated.txt"));

    let no_match = flint_with_env(
        &["changed-files", "--include", "does-not-exist/**", "--null"],
        root,
        &[],
    );
    assert!(
        no_match.status.success(),
        "{:?}",
        combined_output(&no_match)
    );
    assert!(no_match.stdout.is_empty());

    let invalid = flint_with_env(&["changed-files", "--include", "[", "--null"], root, &[]);
    assert!(!invalid.status.success());
    assert!(combined_output(&invalid).contains("invalid --include glob pattern"));
}

#[test]
fn changed_files_empty_output_is_clean_and_excludes_untracked_files() {
    let repo = git_repo();
    let root = repo.path();
    std::fs::write(root.join("tracked.txt"), "tracked\n").unwrap();
    git(root, &["add", "--", "tracked.txt"]);
    git(root, &["commit", "-q", "-m", "base"]);
    git(root, &["switch", "-q", "-c", "feature"]);
    std::fs::write(root.join("untracked.txt"), "untracked\n").unwrap();

    for args in [
        ["changed-files"].as_slice(),
        ["changed-files", "--null"].as_slice(),
    ] {
        let out = flint_with_env(args, root, &[]);
        assert!(out.status.success(), "{:?}", combined_output(&out));
        assert!(out.stdout.is_empty(), "unexpected stdout: {:?}", out.stdout);
        assert!(out.stderr.is_empty(), "unexpected stderr: {:?}", out.stderr);
    }
}

/// Runs all fixture cases under tests/cases/.
/// Each case is a directory containing:
///   files/     — files to copy into the repo and stage
///   test.toml  — args, expected exit code, and golden output
///
/// test.toml format:
///   [expected]
///   args   = "run --full --fix shellcheck"
///   exit   = 1                          # optional, default 0
///   stderr = """..."""                  # optional, default ""
///   stdout = """..."""                  # optional, default ""
///   stderr_contains = ["..."]           # optional substring assertions
///   stdout_contains = ["..."]           # optional substring assertions
///
///   [expected.followup]                 # optional second invocation
///   args   = "run --full"               # run after the first invocation
///   exit   = 0                          # optional, default 0
///
///   [expected.files]                    # optional file contents asserted after run
///   ".github/renovate-tracked-deps.json" = """..."""
///
///   [env]                               # optional extra env vars
///   KEY = "value"
///
///   [fake_bins]                         # optional fake binaries (Unix only)
///   renovate = '''
///   #!/bin/sh
///   echo '...'
///   '''
///
/// Run `mise run generate:snapshots` (sets UPDATE_SNAPSHOTS=1) to regenerate
/// golden output in test.toml.
/// Set FLINT_CASES=<dir> to run only cases under that directory (e.g. FLINT_CASES=shellcheck
/// or FLINT_CASES=shellcheck/clean). Top-level groups run in parallel.
///
/// Cases that declare `[fake_bins]` are skipped on non-Unix platforms because the
/// fake binaries are shell scripts. All other cases run on every platform.
#[test]
fn cases() {
    let cases_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    let update = std::env::var("UPDATE_SNAPSHOTS").is_ok();
    let filter = std::env::var("FLINT_CASES").ok();

    let mut case_paths = collect_cases(&cases_dir);
    case_paths.sort();

    if let Some(ref f) = filter {
        case_paths.retain(|p| {
            let name = p.strip_prefix(&cases_dir).unwrap().to_string_lossy();
            name.starts_with(f.as_str())
        });
        if case_paths.is_empty() {
            panic!("FLINT_CASES={f}: no matching cases found");
        }
    }

    // Group by top-level directory (linter name) so each group runs in its own thread.
    let mut groups: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in case_paths {
        let top = path
            .strip_prefix(&cases_dir)
            .unwrap()
            .components()
            .next()
            .unwrap()
            .as_os_str()
            .to_string_lossy()
            .into_owned();
        groups.entry(top).or_default().push(path);
    }

    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let handles: Vec<_> = groups
        .into_values()
        .map(|paths| {
            let cases_dir = cases_dir.clone();
            let failures = Arc::clone(&failures);
            std::thread::spawn(move || {
                for case in &paths {
                    let name = case
                        .strip_prefix(&cases_dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        run_case(case, &name, update);
                    }));
                    if let Err(e) = result {
                        let msg = e
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_else(|| format!("panic in {name}"));
                        failures.lock().unwrap().push(format!(
                            "FAILED: {name}\n{msg}\n  → rerun: FLINT_CASES={name} cargo test cases\n  → regenerate snapshots: mise run generate:snapshots (optionally FLINT_CASES={name})"
                        ));
                    }
                }
            })
        })
        .collect();

    for h in handles {
        h.join().unwrap();
    }

    let failures = failures.lock().unwrap();
    if !failures.is_empty() {
        panic!(
            "\n\n{}\n\n{} case(s) failed",
            failures.join("\n\n"),
            failures.len()
        );
    }
}

// Unix-only: this e2e test creates a fake linter as a POSIX shell script and
// marks it executable with Unix permissions.
#[cfg(unix)]
#[test]
fn renovate_deps_local_default_runs_for_deleted_tracked_file() {
    let repo = git_repo();

    std::fs::create_dir_all(repo.path().join(".github")).unwrap();
    std::fs::write(
        repo.path().join("mise.toml"),
        r#"[tools]
node = "22.0.0"

# Linters
"npm:renovate" = "43.136.3"
"#,
    )
    .unwrap();
    std::fs::write(repo.path().join(".github/renovate.json5"), "{}\n").unwrap();
    std::fs::write(repo.path().join("package.json"), "{}\n").unwrap();
    std::fs::write(
        repo.path().join(".github/renovate-tracked-deps.json"),
        r#"{
  "package.json": {
    "npm": [
      "express"
    ]
  }
}
"#,
    )
    .unwrap();

    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git add");
    assert!(
        out.status.success(),
        "git add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git commit");
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = Command::new("git")
        .args(["rm", "-q", "package.json"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git rm");
    assert!(
        out.status.success(),
        "git rm failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let fake_bin_dir = tempfile::tempdir().expect("fake_bin tempdir");
    let renovate = fake_bin_dir.path().join("renovate");
    std::fs::write(
        &renovate,
        r#"#!/bin/sh
set -eu

touch .renovate-ran
printf '%s\n' '{"msg":"Extracted dependencies","packageFiles":{"mise":[{"packageFile":"mise.toml","deps":[{"depName":"npm:renovate"}]}]}}'
"#,
    )
    .unwrap();

    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&renovate, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_path = format!(
        "{}:{}",
        fake_bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = flint_with_env(&["run"], repo.path(), &[("PATH", &fake_path)]);

    assert!(
        repo.path().join(".renovate-ran").exists(),
        "renovate-deps was skipped; stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected stale renovate snapshot failure; stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn linters_detect_active_tools_from_nested_working_directory() {
    let repo = git_repo();

    std::fs::write(
        repo.path().join("mise.toml"),
        r#"[tools]
shellcheck = "v0.11.0"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(repo.path().join("nested/deeper")).unwrap();

    let out = flint_with_env(&["linters"], &repo.path().join("nested/deeper"), &[]);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "flint linters failed; stdout:\n{}\nstderr:\n{}",
        stdout,
        String::from_utf8_lossy(&out.stderr)
    );
    let shellcheck_row = stdout
        .lines()
        .find(|line| line.split_whitespace().next() == Some("shellcheck"))
        .unwrap_or_else(|| panic!("expected a shellcheck row; stdout:\n{}", stdout));
    let columns: Vec<_> = shellcheck_row.split_whitespace().collect();
    assert_eq!(
        columns.get(2).copied(),
        Some("active"),
        "expected shellcheck to be active; row:\n{}\n\nstdout:\n{}",
        shellcheck_row,
        stdout
    );
}

// Unix-only: this live smoke test hits the real `renovate` binary through
// `flint run --full --fix renovate-deps` against a GitHub-hosted Flint preset.
// It is ignored by default because it requires network access plus a GitHub
// token. Set FLINT_RENOVATE_PRESET_REF to test an unreleased branch or commit;
// otherwise it defaults to the current crate tag.
#[cfg(unix)]
#[test]
#[ignore = "requires network, real renovate, and GITHUB_TOKEN"]
fn renovate_deps_live_accepts_preset_only_biome_repo() {
    let repo = git_repo();

    std::fs::write(
        repo.path().join("mise.toml"),
        r#"[tools]
biome = "2.4.12"
"npm:renovate" = "43.150.0"
"#,
    )
    .unwrap();

    let default_ref = env!("CARGO_PKG_VERSION")
        .split('-')
        .next()
        .unwrap()
        .to_string();
    let preset_ref = std::env::var("FLINT_RENOVATE_PRESET_REF").unwrap_or(default_ref);
    std::fs::write(
        repo.path().join("renovate.json5"),
        format!(r#"{{ extends: ["github>grafana/flint#{preset_ref}"] }}"#),
    )
    .unwrap();

    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git add");
    assert!(
        out.status.success(),
        "git add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git commit");
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let token = std::env::var("GITHUB_TOKEN")
        .expect("set GITHUB_TOKEN before running this live renovate smoke test");

    let out = flint_with_env(
        &["run", "--full", "--fix", "renovate-deps"],
        repo.path(),
        &[("GITHUB_TOKEN", &token)],
    );
    let output = combined_output(&out);
    assert!(
        out.status.code() == Some(1),
        "expected flint --fix to report changes needed:\n{output}"
    );
    assert!(
        output.contains("fixed: renovate-deps"),
        "expected renovate-deps fix output:\n{output}"
    );

    let config = std::fs::read_to_string(repo.path().join("renovate.json5")).unwrap();
    assert!(
        config.contains(&format!("github>grafana/flint#{preset_ref}")),
        "flint unexpectedly rewrote the preset-only config:\n{config}"
    );
    assert!(
        !config.contains("extractVersion"),
        "flint should not add a local extractVersion override when the preset-only repo passes:\n{config}"
    );

    let snapshot = std::fs::read_to_string(repo.path().join("renovate-tracked-deps.json")).unwrap();
    assert!(
        snapshot.contains(r#""biome""#),
        "expected biome to be tracked in the generated snapshot:\n{snapshot}"
    );
}

// Live regression test using the real Renovate binary. It is skipped by default
// for local `cargo test` because it requires network access, Renovate on PATH,
// and a GitHub token. CI opts in with FLINT_LIVE_RENOVATE_TESTS=1.
#[cfg(unix)]
#[test]
fn renovate_deps_live_accepts_normalized_current_version() {
    if std::env::var("FLINT_LIVE_RENOVATE_TESTS").as_deref() != Ok("1") {
        eprintln!("skipping live Renovate test; set FLINT_LIVE_RENOVATE_TESTS=1 to run");
        return;
    }

    let token =
        std::env::var("GITHUB_TOKEN").expect("set GITHUB_TOKEN before running live Renovate tests");

    let repo = git_repo();

    std::fs::write(
        repo.path().join("mise.toml"),
        r#"[tools]
actionlint = "1.7.12"
shellcheck = "v0.11.0"
"npm:renovate" = "43.150.0"
"#,
    )
    .unwrap();
    std::fs::write(
        repo.path().join("renovate.json5"),
        r#"{ extends: ["config:recommended"] }
"#,
    )
    .unwrap();

    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git add");
    assert!(
        out.status.success(),
        "git add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git commit");
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = flint_with_env(
        &["run", "--full", "--fix", "renovate-deps"],
        repo.path(),
        &[("GITHUB_TOKEN", &token)],
    );
    let output = combined_output(&out);
    assert!(
        out.status.code() == Some(1),
        "expected flint --fix to report changes needed:\n{output}"
    );
    assert!(
        output.contains("fixed: renovate-deps"),
        "expected renovate-deps to accept Renovate's normalized currentVersion output:\n{output}"
    );

    let snapshot = std::fs::read_to_string(repo.path().join("renovate-tracked-deps.json"))
        .expect("renovate-tracked-deps.json should be written");
    assert!(snapshot.contains(r#""actionlint""#), "{snapshot}");
    assert!(snapshot.contains(r#""shellcheck""#), "{snapshot}");
}

// Unix-only: this e2e test creates fake linters as POSIX shell scripts and
// marks them executable with Unix permissions.
#[cfg(unix)]
#[test]
fn markdown_tool_ignores_biome_owned_jsonc() {
    let repo = git_repo();

    std::fs::write(
        repo.path().join("mise.toml"),
        r#"[tools]
rumdl = "0.1.78"
biome = "2.4.12"
"#,
    )
    .unwrap();
    std::fs::write(repo.path().join("README.md"), "# Test\n").unwrap();
    std::fs::write(
        repo.path().join("biome.jsonc"),
        r#"{
  // Keep JSON formatting aligned with the repo's two-space style.
  "formatter": {
    "indentStyle": "space",
    "indentWidth": 2,
  },
}
"#,
    )
    .unwrap();

    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git add");
    assert!(
        out.status.success(),
        "git add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git commit");
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let fake_bin_dir = tempfile::tempdir().expect("fake_bin tempdir");
    let rumdl = fake_bin_dir.path().join("rumdl");
    std::fs::write(
        &rumdl,
        r#"#!/bin/sh
set -eu

cmd="$1"
shift

if [ "$cmd" != "check" ]; then
  echo "unsupported rumdl invocation: $cmd $*" >&2
  exit 1
fi

for target in "$@"; do
  case "$target" in
    -*)
      continue
      ;;
  esac

  base="$(basename "$target")"
  if [ "$base" = "README.md" ]; then
    continue
  fi

  echo "rumdl unexpectedly targeted: $target" >&2
  exit 1
done

exit 0
"#,
    )
    .unwrap();

    let biome = fake_bin_dir.path().join("biome");
    std::fs::write(
        &biome,
        r#"#!/bin/sh
set -eu

config_dir=""
if [ "${1:-}" = "--config-path" ]; then
  config_dir="$2"
  shift 2
fi

cmd="$1"
shift

if [ -n "$config_dir" ] && [ ! -f "$config_dir/biome.jsonc" ]; then
  echo "missing biome config in $config_dir" >&2
  exit 1
fi

if [ "$cmd" = "format" ] && [ "${1:-}" = "--write" ]; then
  file="$2"
  if [ "$(basename "$file")" != "biome.jsonc" ]; then
    echo "unexpected biome target: $file" >&2
    exit 1
  fi
  cat >"$file" <<'EOF'
{
  // Keep JSON formatting aligned with the repo's two-space style.
  "formatter": {
    "indentStyle": "space",
    "indentWidth": 2
  }
}
EOF
  exit 0
fi

echo "unsupported biome invocation: $cmd $*" >&2
exit 1
"#,
    )
    .unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&rumdl, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&biome, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let fake_path = format!(
        "{}:{}",
        fake_bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let fix_out = flint_with_env(
        &["run", "--full", "--fix", "rumdl", "biome-format"],
        repo.path(),
        &[("PATH", &fake_path)],
    );
    assert_eq!(fix_out.status.code(), Some(1));
    let fix_stderr = String::from_utf8_lossy(&fix_out.stderr);
    assert!(
        fix_stderr.contains("flint: fixed: biome-format — commit before pushing"),
        "unexpected fix stderr:\n{fix_stderr}"
    );

    let biome_jsonc = std::fs::read_to_string(repo.path().join("biome.jsonc")).unwrap();
    assert!(
        biome_jsonc.contains("\"indentWidth\": 2\n")
            && !biome_jsonc.contains("\"indentWidth\": 2,\n"),
        "expected biome-owned formatting after fix:\n{biome_jsonc}"
    );

    let check_out = flint_with_env(
        &["run", "--full", "rumdl"],
        repo.path(),
        &[("PATH", &fake_path)],
    );
    assert_eq!(
        check_out.status.code(),
        Some(0),
        "rumdl should ignore biome-owned JSONC in full mode:\n{}",
        String::from_utf8_lossy(&check_out.stderr)
    );
}

// Unix-only: this e2e test creates a fake linter as a POSIX shell script and
// marks it executable with Unix permissions.
#[cfg(unix)]
#[test]
fn rumdl_fix_hides_success_noise_when_another_file_fails() {
    let repo = git_repo();

    std::fs::write(
        repo.path().join("mise.toml"),
        r#"[tools]
rumdl = "0.1.78"
"#,
    )
    .unwrap();
    std::fs::write(repo.path().join("clean.md"), "# Clean\n").unwrap();
    std::fs::write(repo.path().join("failing.md"), "# Failing\n").unwrap();

    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git add");
    assert!(
        out.status.success(),
        "git add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git commit");
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let fake_bin_dir = tempfile::tempdir().expect("fake_bin tempdir");
    let rumdl = fake_bin_dir.path().join("rumdl");
    std::fs::write(
        &rumdl,
        r#"#!/bin/sh
set -eu

cmd="$1"
shift

if [ "$cmd" != "check" ]; then
  echo "unsupported rumdl invocation: $cmd $*" >&2
  exit 1
fi

for arg in "$@"; do
  case "$arg" in
    -*)
      continue
      ;;
    *clean.md)
      echo "Success: No issues found in 1 file (8ms)"
      ;;
    *failing.md)
      echo "failing.md:1:121: [MD013] Line length 140 exceeds 120 characters"
      exit 1
      ;;
    *)
      echo "unexpected rumdl target: $arg" >&2
      exit 1
      ;;
  esac
done

exit 0
"#,
    )
    .unwrap();

    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&rumdl, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_path = format!(
        "{}:{}",
        fake_bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = flint_with_env(
        &["run", "--full", "--fix", "rumdl"],
        repo.path(),
        &[("PATH", &fake_path)],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("failing.md:1:121: [MD013] Line length 140 exceeds 120 characters"),
        "unexpected fix stderr:\n{stderr}"
    );
    assert!(
        !stderr.contains("Success: No issues found in 1 file (8ms)"),
        "unexpected rumdl success noise in fix stderr:\n{stderr}"
    );
}

/// Recursively finds all directories containing a `test.toml` file.
fn collect_cases(dir: &Path) -> Vec<PathBuf> {
    let mut cases = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return cases;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let path = entry.path();
        if path.is_dir() {
            if path.join("test.toml").exists() {
                cases.push(path);
            } else {
                cases.extend(collect_cases(&path));
            }
        }
    }
    cases
}

/// Every user-facing check must have a successful fixture whose default output is empty.
///
/// The `cases` test executes these fixtures and defaults omitted stdout/stderr expectations to
/// empty strings. This guardrail makes that convention mandatory for new checks instead of
/// relying on reviewers to notice a missing happy-path case.
#[test]
fn every_check_has_a_silent_happy_path_case() {
    let output = flint_with_env(
        &["linters", "--json"],
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &[],
    );
    assert!(
        output.status.success(),
        "flint linters --json failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let checks: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse flint linters --json");
    let cases_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");

    for check in checks.as_array().expect("linters JSON array") {
        let name = check["name"].as_str().expect("check name");
        if name == "flint-setup" {
            // This built-in setup check has no standalone linter invocation. Its clean/no-op
            // behavior is covered by the flint-setup unit and general setup fixture cases.
            continue;
        }

        let case_name = if name == "renovate-deps" {
            "up-to-date"
        } else {
            "clean"
        };
        let test_path = cases_dir.join(name).join(case_name).join("test.toml");
        let raw = std::fs::read_to_string(&test_path).unwrap_or_else(|error| {
            panic!(
                "{name}: missing silent happy-path fixture {}: {error}",
                test_path.display()
            )
        });
        let cfg: toml::Value =
            toml::from_str(&raw).unwrap_or_else(|error| panic!("{name}: invalid fixture: {error}"));
        let expected = cfg
            .get("expected")
            .and_then(toml::Value::as_table)
            .unwrap_or_else(|| panic!("{name}: missing [expected] table"));

        assert_eq!(
            expected
                .get("exit")
                .and_then(toml::Value::as_integer)
                .unwrap_or(0),
            0,
            "{name}: happy-path fixture must exit successfully"
        );
        for key in ["stdout", "stderr"] {
            assert!(
                expected
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .is_none_or(str::is_empty),
                "{name}: happy-path fixture must expect empty {key}"
            );
        }
        for key in ["stdout_contains", "stderr_contains"] {
            assert!(
                expected.get(key).is_none(),
                "{name}: happy-path fixture must not expect {key}"
            );
        }
    }
}

fn run_case(case: &Path, name: &str, update: bool) {
    let toml_path = case.join("test.toml");
    let raw =
        std::fs::read_to_string(&toml_path).unwrap_or_else(|_| panic!("{name}: missing test.toml"));
    let cfg: toml::Value =
        toml::from_str(&raw).unwrap_or_else(|e| panic!("{name}: invalid test.toml: {e}"));

    let expected = cfg
        .get("expected")
        .unwrap_or_else(|| panic!("{name}: missing [expected] table"));
    let args_str = expected["args"]
        .as_str()
        .unwrap_or_else(|| panic!("{name}: missing expected.args"));
    let args: Vec<&str> = args_str.split_whitespace().collect();
    let expected_exit = expected
        .get("exit")
        .and_then(|v| v.as_integer())
        .unwrap_or(0) as i32;

    // Skip cases that use shell-script fake binaries on non-Unix platforms.
    #[cfg(not(unix))]
    if cfg
        .get("fake_bins")
        .and_then(|v| v.as_table())
        .is_some_and(|t| !t.is_empty())
    {
        eprintln!("{name}: skipped (fake_bins requires Unix)");
        return;
    }

    let repo = git_repo();

    let files_dir = case.join("files");
    copy_dir_into(&files_dir, repo.path());
    let out = Command::new("git")
        .args(["add", "-A"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git add");
    assert!(
        out.status.success(),
        "git add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(repo.path())
        .output()
        .expect("failed to spawn git commit");
    assert!(
        out.status.success(),
        "git commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // If a `changes/` directory exists alongside `files/`, write those files
    // over the repo and stage them (but don't commit). This lets fixtures test
    // the changed-files code path (as opposed to --full / all-files mode).
    let changes_dir = case.join("changes");
    if changes_dir.exists() {
        copy_dir_into(&changes_dir, repo.path());
        let out = Command::new("git")
            .args(["add", "-A"])
            .current_dir(repo.path())
            .output()
            .expect("failed to spawn git add");
        assert!(
            out.status.success(),
            "git add changes failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let env_vars: Vec<(String, String)> = cfg
        .get("env")
        .and_then(|v| v.as_table())
        .map(|t| {
            t.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    // Write fake binaries into a temp dir and prepend it to PATH.
    // The tempdir must stay alive until after flint_with_env returns.
    let fake_bin_dir = tempfile::tempdir().expect("fake_bin tempdir");
    let fake_path = setup_fake_bins(&cfg, name, fake_bin_dir.path());
    let runtime_dir = tempfile::tempdir().expect("runtime tempdir");
    let cache_dir = runtime_dir.path().join(".cache");
    let tmp_dir = runtime_dir.path().join(".tmp");
    let home_dir = runtime_dir.path().join(".home");
    std::fs::create_dir_all(cache_dir.join("go-build")).expect("create go cache dir");
    std::fs::create_dir_all(cache_dir.join("golangci-lint"))
        .expect("create golangci-lint cache dir");
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    std::fs::create_dir_all(&home_dir).expect("create home dir");

    let mut env_refs: Vec<(&str, &str)> = env_vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut injected_env = vec![
        ("HOME".to_string(), home_dir.to_string_lossy().into_owned()),
        (
            "XDG_CACHE_HOME".to_string(),
            cache_dir.to_string_lossy().into_owned(),
        ),
        (
            "GOCACHE".to_string(),
            cache_dir.join("go-build").to_string_lossy().into_owned(),
        ),
        (
            "GOLANGCI_LINT_CACHE".to_string(),
            cache_dir
                .join("golangci-lint")
                .to_string_lossy()
                .into_owned(),
        ),
        ("TMPDIR".to_string(), tmp_dir.to_string_lossy().into_owned()),
    ];
    if !env_vars.iter().any(|(k, _)| k == "DOTNET_CLI_HOME") {
        injected_env.push((
            "DOTNET_CLI_HOME".to_string(),
            home_dir.join(".dotnet").to_string_lossy().into_owned(),
        ));
    }
    env_refs.extend(injected_env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    if let Some(ref p) = fake_path {
        env_refs.push(("PATH", p.as_str()));
    }

    let out = flint_with_env(&args, repo.path(), &env_refs);

    let repo_str = repo.path().to_string_lossy();
    let repo_canonical_str = canonical_repo_path(repo.path());
    let normalize =
        |s: String| -> String { normalize_output(s, repo_str.as_ref(), &repo_canonical_str) };
    let stderr = normalize_rust_compile_summaries(&normalize_tool_versions(
        &normalize_mise_warnings(&normalize_timing(&strip_ansi(&normalize(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )))),
    ));
    let stdout = normalize_rust_compile_summaries(&normalize_tool_versions(
        &normalize_mise_warnings(&normalize_timing(&strip_ansi(&normalize(
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )))),
    ));

    if update {
        write_test_toml(
            &toml_path,
            &cfg,
            out.status.code().unwrap_or(0) as i32,
            &stderr,
            &stdout,
        );
        println!("{name}: snapshots updated");
        return;
    }

    let exp_stderr = expected
        .get("stderr")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let exp_stdout = expected
        .get("stdout")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if let Some(contains) = expected.get("stderr_contains").and_then(|v| v.as_array()) {
        for needle in contains {
            let needle = needle.as_str().unwrap_or_else(|| {
                panic!("{name}: expected.stderr_contains entries must be strings")
            });
            assert!(
                stderr.contains(needle),
                "{name}: stderr missing substring:\n{needle}\n\nactual stderr:\n{stderr}"
            );
        }
    } else {
        assert_eq!(stderr, exp_stderr, "{name}: stderr mismatch");
    }
    if let Some(contains) = expected.get("stdout_contains").and_then(|v| v.as_array()) {
        for needle in contains {
            let needle = needle.as_str().unwrap_or_else(|| {
                panic!("{name}: expected.stdout_contains entries must be strings")
            });
            assert!(
                stdout.contains(needle),
                "{name}: stdout missing substring:\n{needle}\n\nactual stdout:\n{stdout}"
            );
        }
    } else {
        assert_eq!(stdout, exp_stdout, "{name}: stdout mismatch");
    }
    assert_eq!(
        out.status.code(),
        Some(expected_exit),
        "{name}: exit code mismatch"
    );

    // Assert file contents written by flint (e.g. fix mode snapshots).
    if let Some(files) = expected.get("files").and_then(|v| v.as_table()) {
        for (rel_path, exp) in files {
            let exp = exp
                .as_str()
                .unwrap_or_else(|| panic!("{name}: expected.files.{rel_path} must be a string"));
            let actual = std::fs::read_to_string(repo.path().join(rel_path))
                .unwrap_or_else(|e| panic!("{name}: expected.files.{rel_path}: {e}"));
            assert_eq!(actual, exp, "{name}: {rel_path} content mismatch");
        }
    }

    // Some fixes need to be verified by a separate check invocation. Keep
    // this opt-in so ordinary fixtures retain their single-process shape.
    if let Some(followup) = expected.get("followup").and_then(|v| v.as_table()) {
        let followup_args_str = followup
            .get("args")
            .and_then(|value| value.as_str())
            .unwrap_or_else(|| panic!("{name}: missing expected.followup.args"));
        let followup_args: Vec<&str> = followup_args_str.split_whitespace().collect();
        let followup_exit = followup
            .get("exit")
            .and_then(|v| v.as_integer())
            .unwrap_or(0) as i32;
        let followup_out = flint_with_env(&followup_args, repo.path(), &env_refs);
        assert_eq!(
            followup_out.status.code(),
            Some(followup_exit),
            "{name}: followup exit code mismatch:\n{}",
            combined_output(&followup_out)
        );
    }
}

/// Rewrites test.toml updating snapshot fields ([expected].exit/stderr/stdout)
/// while preserving existing formatting and unrelated sections.
fn write_test_toml(path: &Path, cfg: &toml::Value, exit: i32, stderr: &str, stdout: &str) {
    let expected = &cfg["expected"];
    let existing_stderr_contains = expected.get("stderr_contains").and_then(|v| v.as_array());
    let existing_stdout_contains = expected.get("stdout_contains").and_then(|v| v.as_array());

    let existing_exit = expected
        .get("exit")
        .and_then(|v| v.as_integer())
        .unwrap_or(0) as i32;
    let existing_stderr = expected
        .get("stderr")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let existing_stdout = expected
        .get("stdout")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let stderr_matches = existing_stderr_contains.is_some() || existing_stderr == stderr;
    let stdout_matches = existing_stdout_contains.is_some() || existing_stdout == stdout;
    if existing_exit == exit && stderr_matches && stdout_matches {
        return;
    }

    let raw = std::fs::read_to_string(path).expect("read existing test.toml");
    let mut doc: toml_edit::DocumentMut = raw.parse().expect("parse existing test.toml");
    let expected = doc["expected"]
        .as_table_mut()
        .expect("existing [expected] table");

    expected["exit"] = parsed_toml_item(&format!("value = {exit}\n"), "value");

    if existing_stderr_contains.is_none() {
        if stderr.is_empty() {
            expected.remove("stderr");
        } else {
            expected["stderr"] = parsed_toml_item(&format!("value = '''\n{stderr}'''\n"), "value");
        }
    }

    if existing_stdout_contains.is_none() {
        if stdout.is_empty() {
            expected.remove("stdout");
        } else {
            expected["stdout"] = parsed_toml_item(&format!("value = '''\n{stdout}'''\n"), "value");
        }
    }

    std::fs::write(path, doc.to_string()).expect("write updated test.toml");
}

fn parsed_toml_item(snippet: &str, key: &str) -> toml_edit::Item {
    let doc: toml_edit::DocumentMut = snippet.parse().expect("parse synthetic TOML snippet");
    doc[key].clone()
}

#[test]
fn write_test_toml_preserves_contains_assertions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.toml");
    let src = r#"[expected]
args = "run --full --verbose taplo"
exit = 1
stderr_contains = ["keep stderr"]
stdout_contains = ["keep stdout"]
"#;
    std::fs::write(&path, src).expect("write test.toml");

    let cfg: toml::Value = toml::from_str(src).expect("parse test.toml");
    write_test_toml(&path, &cfg, 0, "new stderr", "new stdout");

    let updated = std::fs::read_to_string(&path).expect("read updated test.toml");
    assert!(updated.contains("exit = 0"));
    assert!(updated.contains("stderr_contains = [\"keep stderr\"]"));
    assert!(updated.contains("stdout_contains = [\"keep stdout\"]"));
    assert!(!updated.contains("new stderr"));
    assert!(!updated.contains("new stdout"));
}

#[test]
fn write_test_toml_preserves_unrelated_formatting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.toml");
    let src = r#"[expected]
args = "run --fix renovate-deps"
exit = 1
stderr = '''
old stderr
'''

[expected.files]
".reno-count" = "3\n"

[env]
GITHUB_TOKEN = "token"

[fake_bins]
renovate = '''
#!/bin/sh
echo hi
'''
"#;
    std::fs::write(&path, src).expect("write test.toml");

    let cfg: toml::Value = toml::from_str(src).expect("parse test.toml");
    write_test_toml(&path, &cfg, 0, "new stderr\n", "");

    let updated = std::fs::read_to_string(&path).expect("read updated test.toml");
    assert!(updated.contains("exit = 0"));
    assert!(updated.contains("stderr = '''\nnew stderr\n'''"));
    assert!(updated.contains("[expected.files]\n\".reno-count\" = \"3\\n\""));
    assert!(updated.contains("\n[env]\nGITHUB_TOKEN = \"token\"\n"));
    assert!(updated.contains("\n[fake_bins]\nrenovate = '''\n#!/bin/sh\necho hi\n'''"));
}

#[test]
fn write_test_toml_is_noop_when_snapshot_is_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.toml");
    let src = "[expected]\nargs = \"run --full biome\"\nexit = 1\nstderr = \"same stderr\"\n";
    std::fs::write(&path, src).expect("write test.toml");

    let cfg: toml::Value = toml::from_str(src).expect("parse test.toml");
    write_test_toml(&path, &cfg, 1, "same stderr", "");

    let updated = std::fs::read_to_string(&path).expect("read updated test.toml");
    assert_eq!(updated, src);
}

/// Normalises timing suffixes on check header lines so snapshots are stable.
/// `[name] 123ms` and `[name] 1.2s` both become `[name] Xms`.
fn normalize_timing(s: &str) -> String {
    use regex::Regex;
    // Flint check header lines: "[name] 123ms" or "[name] 1.2s"
    let re = Regex::new(r"(?m)^(\[[^\]]+\]) \d+(?:\.\d+)?(?:ms|s)$").unwrap();
    let s = re.replace_all(s, "$1 Xms");
    // Lychee summary line: "🔍 1 Total (in 1s) ✅ 0 OK 🚫 1 Error"
    let re_lychee = Regex::new(r"(?m)^(🔍 \d+ Total \(in )\d+(?:\.\d+)?s(\) .*)$").unwrap();
    let s = re_lychee.replace_all(&s, "${1}Xs${2}");
    // Biome summary line: "Checked N file(s) in 1234µs. No fixes applied."
    let re2 = Regex::new(r"Checked \d+ files? in \d+(?:\.\d+)?(?:µs|ms|s)\.").unwrap();
    re2.replace_all(&s, "Checked N file(s) in Xµs.")
        .into_owned()
}

/// Removes environment-dependent `mise use --pin` fallback warnings from test output.
/// Some platforms/environments cannot resolve every tool pin, and these warnings are
/// not relevant to the fixture assertions that exercise Flint's file-generation logic.
fn normalize_mise_warnings(s: &str) -> String {
    use regex::Regex;
    let re =
        Regex::new(r#"(?m)^  warning: could not pin .+ via mise — writing "latest"\n?"#).unwrap();
    re.replace_all(s, "").into_owned()
}

#[test]
fn normalize_timing_normalizes_lychee_summary_seconds() {
    let input = "🔍 1 Total (in 1s) ✅ 0 OK 🚫 1 Error\n";
    let normalized = normalize_timing(input);
    assert_eq!(normalized, "🔍 1 Total (in Xs) ✅ 0 OK 🚫 1 Error\n");
}

/// Replaces tool version banners with a stable `<VERSION>` placeholder so
/// snapshots don't need updating on every dependency bump.
fn normalize_tool_versions(s: &str) -> String {
    use regex::Regex;
    // flint X.Y.Z (version command output)
    let re = Regex::new(r"flint \d+\.\d+\.\d+").unwrap();
    let s = re.replace_all(s, "flint <VERSION>").into_owned();
    let old_markdownlint_banner =
        Regex::new(r"markdownlint-cli2 v\d+\.\d+\.\d+ \(markdownlint v\d+\.\d+\.\d+\)").unwrap();
    assert!(
        !old_markdownlint_banner.is_match(&s),
        "found stale markdownlint-era snapshot output; update the fixture instead of normalizing it"
    );
    let re = Regex::new(r"https://rust-lang\.github\.io/rust-clippy/rust-\d+\.\d+\.\d+/").unwrap();
    let s = re
        .replace_all(
            &s,
            "https://rust-lang.github.io/rust-clippy/rust-<VERSION>/",
        )
        .into_owned();
    let re = Regex::new(r"with ryl \d+\.\d+\.\d+ or later").unwrap();
    re.replace_all(&s, "with ryl <VERSION> or later")
        .into_owned()
}

#[test]
fn normalize_tool_versions_normalizes_ryl_migration_version() {
    let input = "use this with ryl 0.30.0 or later and pass the TOML it writes to `-c`\n";
    assert_eq!(
        normalize_tool_versions(input),
        "use this with ryl <VERSION> or later and pass the TOML it writes to `-c`\n"
    );
}

/// Cargo may emit multiple "could not compile" summary lines in either order
/// when both lib and lib test targets fail. Sort only that contiguous block so
/// snapshots remain stable while preserving the surrounding output verbatim.
fn normalize_rust_compile_summaries(s: &str) -> String {
    let is_summary = |line: &str| {
        line.starts_with("error: could not compile `")
            && (line.ends_with(" previous error") || line.ends_with(" previous errors"))
    };
    let summary_rank = |line: &str| {
        if line.contains("(lib) ") {
            0_u8
        } else if line.contains("(lib test) ") {
            1_u8
        } else {
            2_u8
        }
    };

    let mut out = Vec::new();
    let mut block = Vec::new();

    for line in s.split_inclusive('\n') {
        if is_summary(line.trim_end_matches('\n')) {
            block.push(line);
            continue;
        }

        if !block.is_empty() {
            block.sort_unstable_by(|a, b| {
                summary_rank(a).cmp(&summary_rank(b)).then_with(|| a.cmp(b))
            });
            out.append(&mut block);
        }
        out.push(line);
    }

    if !block.is_empty() {
        block.sort_unstable_by(|a, b| summary_rank(a).cmp(&summary_rank(b)).then_with(|| a.cmp(b)));
        out.append(&mut block);
    }

    out.concat()
}

/// Strips ANSI/VT escape sequences (colour codes, character-set switches, etc.).
/// TOML strings cannot contain raw control characters, so these must be removed.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                // CSI sequence: ESC [ <params> <letter>
                chars.next();
                while let Some(&next) = chars.peek() {
                    chars.next();
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            Some(next) if ('\x20'..='\x2f').contains(&next) => {
                // Two-byte sequence with intermediate: ESC <intermediate> <final>
                // e.g. ESC(B (select ASCII character set)
                chars.next();
                while let Some(&next) = chars.peek() {
                    chars.next();
                    if ('\x30'..='\x7e').contains(&next) {
                        break;
                    }
                }
            }
            _ => {} // bare ESC — drop it
        }
    }
    out
}

/// Writes fake binaries from `[fake_bins]` in the test config into `bin_dir`,
/// makes them executable (Unix), and returns a PATH string that prepends
/// `bin_dir` to the current PATH. Returns `None` when no fake_bins are declared.
/// On non-Unix platforms fake_bins are silently ignored.
fn setup_fake_bins(cfg: &toml::Value, case_name: &str, bin_dir: &Path) -> Option<String> {
    let table = cfg.get("fake_bins")?.as_table()?;
    if table.is_empty() {
        return None;
    }

    for (bin_name, script) in table {
        let content = script
            .as_str()
            .unwrap_or_else(|| panic!("{case_name}: fake_bins.{bin_name} must be a string"));
        let path = bin_dir.join(bin_name);
        std::fs::write(&path, content)
            .unwrap_or_else(|e| panic!("{case_name}: failed to write fake bin {bin_name}: {e}"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .unwrap_or_else(|e| panic!("{case_name}: chmod failed for {bin_name}: {e}"));
        }
    }

    let orig = std::env::var("PATH").unwrap_or_default();
    Some(format!("{}:{orig}", bin_dir.display()))
}

fn copy_dir_into(src: &Path, dst: &Path) {
    for entry in std::fs::read_dir(src).expect("files/ dir not found") {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.path().is_dir() {
            std::fs::create_dir_all(&target).unwrap();
            copy_dir_into(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Returns the canonical form of the repo path with platform quirks stripped.
/// On macOS this resolves /private/... symlinks. On Windows it strips the \\?\
/// verbatim prefix so the result matches what tools actually emit.
fn canonical_repo_path(path: &std::path::Path) -> String {
    // dunce::canonicalize resolves symlinks (/private/... on macOS) and strips
    // the \\?\ verbatim prefix on Windows that tools don't emit.
    dunce::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Normalises tool output for snapshot comparison:
/// - CRLF → LF
/// - Windows path separators → forward slashes (both output and repo paths)
/// - Strip residual //?/ UNC prefix (after \ normalisation)
/// - Replace canonical and non-canonical repo path forms with <REPO>
/// - Collapse file:///<REPO> → file://<REPO> (lychee Windows URI form)
fn normalize_output(s: String, repo_str: &str, repo_canonical: &str) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");

    #[cfg(windows)]
    let (s, canonical_cmp, repo_cmp) = {
        // Strip the Windows verbatim UNC prefix \\?\ before substitution.
        // Also strip //?/ which appears if the UNC prefix got mixed with forward slashes.
        let s = s.replace(r"\\?\", "").replace("//?/", "");
        // Substitute using both backslash and forward-slash forms so paths from
        // different tools (shfmt uses \, lychee uses /) are all collapsed.
        (s, repo_canonical.to_string(), repo_str.to_string())
    };
    #[cfg(not(windows))]
    let (s, canonical_cmp, repo_cmp) = (s, repo_canonical.to_string(), repo_str.to_string());

    // Substitute using both the canonical form (e.g. long name on Windows, /private/... on
    // macOS) and the raw form, in both backslash and forward-slash variants.
    let sub = |s: String, pat: &str| -> String {
        if pat.is_empty() {
            return s;
        }
        #[cfg(windows)]
        let s = s.replace(&pat.replace('\\', "/"), "<REPO>");
        s.replace(pat, "<REPO>")
    };
    let s = if canonical_cmp != repo_cmp {
        sub(s, &canonical_cmp)
    } else {
        s
    };
    let s = sub(s, &repo_cmp);

    // On Windows, normalize backslash path separators to forward slashes.
    // Skip content inside single quotes to preserve tool-specific notations
    // like dotnet's whitespace descriptions: Insert '\s\s\s\s'.
    #[cfg(windows)]
    let s = {
        let mut out = String::with_capacity(s.len());
        let mut in_single_quote = false;
        for ch in s.chars() {
            match ch {
                '\'' => {
                    in_single_quote = !in_single_quote;
                    out.push(ch);
                }
                '\\' if !in_single_quote => out.push('/'),
                other => out.push(other),
            }
        }
        out.replace("file:///<REPO>", "file://<REPO>")
    };
    s
}

#[test]
fn checker_uses_caller_file_list_from_stdin_without_git_discovery() {
    use std::io::Write as _;
    use std::process::Stdio;

    let repo = tempfile::tempdir().expect("temp repo");
    assert!(!repo.path().join(".git").exists());
    std::fs::write(repo.path().join("renovate.json5"), "{}\n").unwrap();
    let mut child = flint_command(
        &["checker", "renovate-deps", "--files-from", "-"],
        repo.path(),
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .spawn()
    .expect("spawn flint checker");
    child
        .stdin
        .take()
        .expect("checker stdin")
        .write_all(b"README.md") // hk's join intentionally omits a final newline.
        .unwrap();
    let out = child.wait_with_output().expect("wait for flint checker");

    assert!(out.status.success(), "{}", combined_output(&out));
    let sarif: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sarif["version"], "2.1.0");
    assert_eq!(sarif["runs"][0]["tool"]["driver"]["name"], "flint");
    assert_eq!(sarif["runs"][0]["results"], serde_json::json!([]));
}

#[test]
fn checker_accepts_positional_repository_relative_paths() {
    let repo = tempfile::tempdir().expect("temp repo");
    std::fs::write(repo.path().join("renovate.json5"), "{}\n").unwrap();

    let out = flint_with_env(&["checker", "renovate-deps", "README.md"], repo.path(), &[]);

    assert!(out.status.success(), "{}", combined_output(&out));
}

#[test]
fn checker_lychee_accepts_hk_stdin_selection_and_emits_sarif() {
    use std::io::Write as _;
    use std::process::Stdio;

    let repo = git_repo();
    let mut child = flint_command(&["checker", "lychee", "--files-from", "-"], repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn flint lychee checker");
    child
        .stdin
        .take()
        .expect("checker stdin")
        .write_all(b"ignored.bin")
        .unwrap();
    let out = child.wait_with_output().expect("wait for flint checker");

    assert!(out.status.success(), "{}", combined_output(&out));
    let sarif: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sarif["runs"][0]["results"], serde_json::json!([]));
    assert_eq!(
        sarif["runs"][0]["tool"]["driver"]["rules"][0]["id"],
        "lychee"
    );
}

#[cfg(unix)]
#[test]
fn verbose_lychee_streams_output_before_exit_without_replaying_it() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let repo = git_repo();
    std::fs::write(
        repo.path().join("mise.toml"),
        "[tools]\nlychee = \"latest\"\n",
    )
    .unwrap();
    let fake_bin = tempfile::tempdir().expect("fake bin dir");
    let release_file = repo.path().join("release-lychee");
    let lychee = fake_bin.path().join("lychee");
    std::fs::write(
        &lychee,
        "#!/bin/sh\nprintf 'STREAM_STDOUT_MARKER\\n'\nprintf 'STREAM_STDERR_MARKER\\n' >&2\nfor attempt in $(seq 1 100); do\n  [ -f \"$LYCHEE_RELEASE_FILE\" ] && exit 1\n  sleep 0.05\ndone\nexit 9\n",
    )
    .unwrap();
    std::fs::set_permissions(&lychee, std::fs::Permissions::from_mode(0o755)).unwrap();

    let path = format!(
        "{}:{}",
        fake_bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = flint_command(
        &["run", "--full", "--fix", "--verbose", "lychee"],
        repo.path(),
    )
    .env("PATH", path)
    .env("GITHUB_TOKEN", "test-token")
    .env("FLINT_LYCHEE_SKIP_LOCAL_CACHE", "true")
    .env("LYCHEE_SKIP_GITHUB_REMAPS", "true")
    .env("LYCHEE_RELEASE_FILE", &release_file)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .expect("spawn flint with fake lychee");

    let (tx, rx) = mpsc::channel();
    let child_stdout = child.stdout.take().unwrap();
    let child_stderr = child.stderr.take().unwrap();
    let stdout_tx = tx.clone();
    let stdout_reader = std::thread::spawn(move || {
        for line in BufReader::new(child_stdout).lines() {
            let _ = stdout_tx.send(("stdout", line.unwrap()));
        }
    });
    let stderr_tx = tx.clone();
    let stderr_reader = std::thread::spawn(move || {
        for line in BufReader::new(child_stderr).lines() {
            let _ = stderr_tx.send(("stderr", line.unwrap()));
        }
    });
    drop(tx);

    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let marker_seen = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break false;
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(200))) {
            Ok((stream, line)) => {
                let seen = line == "STREAM_STDOUT_MARKER" || line == "STREAM_STDERR_MARKER";
                lines.push((stream, line));
                if seen {
                    break true;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break false,
        }
    };
    assert!(marker_seen, "no live lychee marker received: {lines:?}");
    assert!(
        child.try_wait().unwrap().is_none(),
        "lychee exited before release"
    );

    std::fs::write(&release_file, "continue\n").unwrap();
    let status = child.wait().expect("wait for flint");
    while let Ok(line) = rx.recv() {
        lines.push(line);
    }
    stdout_reader.join().unwrap();
    stderr_reader.join().unwrap();

    assert_eq!(status.code(), Some(1), "flint must preserve lychee failure");
    assert_eq!(
        lines
            .iter()
            .filter(|(_, line)| line == "STREAM_STDOUT_MARKER")
            .count(),
        1,
        "stdout was missing or replayed: {lines:?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|(_, line)| line == "STREAM_STDERR_MARKER")
            .count(),
        1,
        "stderr was missing or replayed: {lines:?}"
    );
}
