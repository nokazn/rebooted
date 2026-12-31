#![cfg(target_os = "linux")]

mod common;

use common::Sandbox;
use std::fs;
use std::process::Output;

/// A sandbox whose systemd user session is unavailable and whose crontab holds `initial`.
fn with_crontab(name: &str, initial: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    sandbox.fake(
        "crontab",
        r#"case "$1" in
-l) cat "$SANDBOX/crontab" ;;
-) cat >"$SANDBOX/crontab" ;;
*) exit 2 ;;
esac"#,
    );
    fs::write(sandbox.path("crontab"), initial).unwrap();
    sandbox
}

fn crontab(sandbox: &Sandbox) -> String {
    fs::read_to_string(sandbox.path("crontab")).unwrap()
}

fn assert_success(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}

/// Runs label `a` as its registered entry would, and checks what is left in the crontab.
fn assert_left_after_running_a(name: &str, before: &str, after: &str) {
    let sandbox = with_crontab(name, before);
    let output = sandbox.rebooted(&["--internal-exec", "a", "--", "echo", "ran"]);
    assert_success(&output);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "ran\n");
    assert_eq!(crontab(&sandbox), after);
}

const ENTRY_A: &str = "@reboot /opt/rebooted --internal-exec a -- echo hi # rebooted:a\n";

#[test]
fn crontab_unregister_removes_own_entry_only() {
    let user = "# my jobs\nMAILTO=me\n\n0 5 * * * /usr/bin/backup --all\n";
    let tail = "@daily /usr/bin/clean\n";
    assert_left_after_running_a(
        "own_entry",
        &format!("{user}{ENTRY_A}{tail}"),
        &format!("{user}{tail}"),
    );
}

#[test]
fn crontab_unregister_keeps_label_sharing_prefix() {
    let sandbox = with_crontab("prefix", "");
    assert_success(&sandbox.rebooted(&["--dry-run", "--label", "ab", "--", "echo", "two"]));
    let only_ab = crontab(&sandbox);
    assert!(only_ab.ends_with("# rebooted:ab\n"), "{only_ab:?}");

    assert_success(&sandbox.rebooted(&["--dry-run", "--label", "a", "--", "echo", "one"]));
    assert_ne!(crontab(&sandbox), only_ab);

    assert_success(&sandbox.rebooted(&["--internal-exec", "a", "--", "true"]));
    assert_eq!(crontab(&sandbox), only_ab);
}

#[test]
fn crontab_unregister_keeps_user_lines_mentioning_marker() {
    let user = "# rebooted:a is the label of my updater\n\
                0 5 * * * echo '# rebooted:a' >>/tmp/log\n";
    assert_left_after_running_a("user_lines", &format!("{user}{ENTRY_A}"), user);
}

#[test]
fn crontab_unregister_keeps_other_entry_with_marker_in_its_arguments() {
    let other = "@reboot /opt/rebooted --internal-exec z -- echo '# rebooted:a' # rebooted:z\n";
    assert_left_after_running_a("marker_argument", &format!("{other}{ENTRY_A}"), other);
}
