use std::{fs, path::Path, process::Command};

fn command(path: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dependabot-reviewer"));
    command
        .env("DEPENDABOT_REVIEWER_CONFIG", path)
        .env_remove("GITHUB_TOKEN")
        .env_remove("EDITOR");

    command
}

#[test]
fn empty_config_override_is_rejected() {
    let output = command(Path::new(""))
        .arg("--edit-config")
        .output()
        .expect("run reviewer");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("DEPENDABOT_REVIEWER_CONFIG"));
}

#[test]
fn noninteractive_setup_reports_the_selected_path_without_writing() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("missing.toml");

    for content in [None, Some(""), Some("[settings]\ndefault_orgs = []\n")] {
        if let Some(content) = content {
            fs::write(&path, content).expect("write config");
        }

        let output = command(&path).output().expect("run reviewer");
        let error = String::from_utf8_lossy(&output.stderr);

        assert!(!output.status.success());
        assert!(error.contains("--save-default-orgs"), "{error}");
        assert!(
            error.contains(path.to_str().expect("UTF-8 path")),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&path).ok().as_deref(), content);
    }
}

#[test]
fn gh_auth_modes_change_only_the_saved_preference() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("state.toml");
    fs::write(
        &path,
        r#"
        [settings]
        default_orgs = ["example"]

        [[entries]]
        dep_type = "cargo"
        dep_name = "example"
        highest_approved_version = "1.0.0"
    "#,
    )
    .expect("write state");

    for (mode, enabled) in [("always", true), ("never", false)] {
        let output = command(&path)
            .arg(format!("--use-gh-auth-token={mode}"))
            .env("PATH", dir.path())
            .output()
            .expect("save preference");
        assert!(output.status.success(), "{output:?}");

        let saved = fs::read_to_string(&path).expect("read config");
        assert!(saved.contains(&format!("use_gh_auth_token = {enabled}")));
        assert!(saved.contains("default_orgs = [\"example\"]"));
        assert!(saved.contains("highest_approved_version = \"1.0.0\""));
    }
}

#[test]
fn saves_orgs_and_gh_preference_together() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("new/state.toml");
    let output = command(&path)
        .args([
            "--org",
            "example",
            "--save-default-orgs",
            "--use-gh-auth-token=always",
        ])
        .output()
        .expect("save settings");

    assert!(output.status.success(), "{output:?}");
    let saved = fs::read_to_string(path).expect("read config");
    assert!(saved.contains("default_orgs = [\"example\"]"));
    assert!(saved.contains("use_gh_auth_token = true"));
}

#[test]
fn save_edit_and_review_use_the_same_config_override() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("new directory/test.toml");
    let saved = command(&path)
        .args(["--org", "example", "--save-default-orgs"])
        .output()
        .expect("save defaults");

    assert!(saved.status.success(), "{saved:?}");
    assert!(fs::read_to_string(&path)
        .expect("saved config")
        .contains("example"));

    let edit = command(&path).arg("--edit-config").output().expect("edit");
    assert!(edit.status.success());
    assert!(String::from_utf8_lossy(&edit.stdout).contains(path.to_str().expect("UTF-8 path")));

    let review = command(&path).output().expect("load defaults");
    assert!(String::from_utf8_lossy(&review.stderr).contains("GitHub authentication is required"));
}

#[cfg(unix)]
#[test]
fn saved_gh_preference_applies_to_default_and_explicit_targets() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().expect("temporary directory");
    let path = dir.path().join("state.toml");
    fs::write(&path, "[settings]\nuse_gh_auth_token = true\n").expect("write preference");

    let gh = dir.path().join("gh");
    fs::write(&gh, "#!/bin/sh\necho \"$*\" >> \"$CALLS\"\nexit 1\n").expect("write fake gh");
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).expect("make gh executable");
    let calls = dir.path().join("calls");

    let saved = command(&path)
        .args(["--org", "example", "--save-default-orgs"])
        .env("PATH", dir.path())
        .env("CALLS", &calls)
        .output()
        .expect("save organizations");
    assert!(saved.status.success());
    assert!(!calls.exists());
    assert!(fs::read_to_string(&path)
        .expect("read settings")
        .contains("use_gh_auth_token = true"));

    for args in [vec![], vec!["--org", "other"], vec!["--repo", "owner/repo"]] {
        let output = command(&path)
            .args(args)
            .env("PATH", dir.path())
            .env("CALLS", &calls)
            .env("GITHUB_TOKEN", "unused")
            .output()
            .expect("run reviewer");

        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("`gh auth token` failed"));
    }

    let disabled = command(&path)
        .arg("--use-gh-auth-token=never")
        .output()
        .expect("disable automatic gh authentication");
    assert!(disabled.status.success());
    let config = fs::read_to_string(&path).expect("read preference");

    for flag in ["--use-gh-auth-token", "--use-gh-auth-token=once"] {
        let output = command(&path)
            .arg(flag)
            .env("PATH", dir.path())
            .env("CALLS", &calls)
            .output()
            .expect("override preference once");
        assert!(String::from_utf8_lossy(&output.stderr).contains("`gh auth token` failed"));
    }

    assert_eq!(fs::read_to_string(&path).expect("read settings"), config);
    assert_eq!(
        fs::read_to_string(calls).expect("record gh calls"),
        "auth token\n".repeat(5)
    );
}
