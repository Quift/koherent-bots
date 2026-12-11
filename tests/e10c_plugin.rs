//! E10c — delivery scripts: the plugin installer (`deploy/install-hermes-plugin.sh`, delivered not
//! run) and the Python plugin tests (`tests/hermes_plugin/`). Everything runs against temp dirs;
//! the real `~/.hermes` is never read or written.

use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_koherent");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");

#[test]
fn plugin_unit_tests_pass_against_the_built_binary() {
    let out = Command::new("python3")
        .args([
            "-m",
            "unittest",
            "discover",
            "-s",
            "tests/hermes_plugin",
            "-v",
        ])
        .current_dir(ROOT)
        .env("KOHERENT_BIN", BIN)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("test_sync_and_notify_over_rest_as_solveig"),
        "real-binary test ran: {text}"
    );
    assert!(!text.contains("skipped"), "{text}");
}

fn install(home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("bash")
        .arg(format!("{ROOT}/deploy/install-hermes-plugin.sh"))
        .args(args)
        .env("HERMES_HOME", home)
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    fn walk(dir: &Path, root: &Path, v: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, root, v);
            } else {
                v.push((
                    p.strip_prefix(root).unwrap().display().to_string(),
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    walk(root, root, &mut v);
    v.sort();
    v
}

#[test]
fn plugin_installer_is_dry_by_default_and_idempotent() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("hermes");
    // Default profile plugin dir + two profiles; one of them has a stale copy and a __pycache__,
    // one profile shares the default plugin dir through a symlink.
    std::fs::create_dir_all(home.join("plugins/koherent")).unwrap();
    std::fs::create_dir_all(home.join("profiles/builder/plugins/koherent/__pycache__")).unwrap();
    std::fs::write(
        home.join("profiles/builder/plugins/koherent/__init__.py"),
        "# stale\n",
    )
    .unwrap();
    std::fs::create_dir_all(home.join("profiles/critic/plugins")).unwrap();
    std::os::unix::fs::symlink(
        home.join("plugins/koherent"),
        home.join("profiles/critic/plugins/koherent"),
    )
    .unwrap();
    std::fs::write(home.join("kanban.db"), "not touched").unwrap();

    let before = tree(&home);
    let (ok, out) = install(&home, &[]);
    assert!(ok, "{out}");
    assert!(
        out.contains("would create") && out.contains("would update") && out.contains("dry-run"),
        "{out}"
    );
    assert_eq!(tree(&home), before, "dry-run changes nothing");

    let (ok, out) = install(&home, &["--apply"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("skip") && out.contains("same directory"),
        "symlink installed once: {out}"
    );
    let src = std::fs::read(format!("{ROOT}/hermes-plugin/__init__.py")).unwrap();
    let yaml = std::fs::read(format!("{ROOT}/hermes-plugin/plugin.yaml")).unwrap();
    for dir in ["plugins/koherent", "profiles/builder/plugins/koherent"] {
        assert_eq!(
            std::fs::read(home.join(dir).join("__init__.py")).unwrap(),
            src,
            "{dir}"
        );
        assert_eq!(
            std::fs::read(home.join(dir).join("plugin.yaml")).unwrap(),
            yaml,
            "{dir}"
        );
        assert!(!home.join(dir).join("__pycache__").exists());
    }
    assert_eq!(
        std::fs::read(home.join("kanban.db")).unwrap(),
        b"not touched"
    );

    // Second run: nothing to do.
    let after = tree(&home);
    let (ok, out) = install(&home, &["--apply"]);
    assert!(ok, "{out}");
    assert!(out.contains("0 changes"), "{out}");
    assert_eq!(tree(&home), after);
    let (_, out) = install(&home, &[]);
    assert!(out.contains("0 changes (dry-run"), "{out}");

    // Unknown flag and a missing HERMES_HOME are errors, not silent installs.
    assert!(!install(&home, &["--wat"]).0);
    assert!(!install(&tmp.path().join("nope"), &["--apply"]).0);
}
