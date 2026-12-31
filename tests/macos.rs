#![cfg(target_os = "macos")]

mod common;

use common::{assert_rollback_reported, assert_success, Sandbox};
use std::fs;
use std::process::Output;

const PLIST: &str = "home/Library/LaunchAgents/com.rebooted.a.plist";

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    fs::create_dir_all(sandbox.path("home/Library/LaunchAgents")).unwrap();
    sandbox.fake("launchctl", "exit 0");
    sandbox
}

/// Registers label `a`, then runs it as launchd would. The command prints whether the
/// plist was still there when it started, and exits with `code`.
fn run_registered(name: &str, code: i32) -> (Sandbox, Output) {
    let sandbox = sandbox(name);
    sandbox.fake(
        "probe",
        &format!(
            r#"if [ -e "$SANDBOX/{PLIST}" ]; then echo present; else echo gone; fi
exit {code}"#
        ),
    );
    assert_success(&sandbox.rebooted(&["--dry-run", "--label", "a", "--", "probe"]));
    assert!(sandbox.path(PLIST).exists());

    // Only now is rebooted the job itself, which launchd stops when it is unloaded.
    sandbox.fake(
        "launchctl",
        r#"case "$1" in unload | bootout | remove) kill -TERM "$PPID" ;; esac"#,
    );
    let output = sandbox.rebooted(&["--internal-exec", "a", "--", "probe"]);
    (sandbox, output)
}

fn assert_ran_once(name: &str, code: i32) {
    let (sandbox, output) = run_registered(name, code);
    // code() is None when a signal killed rebooted.
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "gone\n");
    assert!(!sandbox.path(PLIST).exists());
}

#[test]
fn launchd_job_runs_command_after_removing_plist() {
    assert_ran_once("mac_run", 0);
}

#[test]
fn launchd_job_passes_on_exit_code() {
    assert_ran_once("mac_run_fails", 7);
}

/// Registers label `a` and reboots, with `osascript` and `shutdown` exiting as given;
/// a `shutdown` of None cannot be started.
fn reboot(name: &str, osascript: i32, shutdown: Option<i32>) -> (Sandbox, Output) {
    let sandbox = sandbox(name);
    sandbox.fake("osascript", &format!("exit {osascript}"));
    match shutdown {
        Some(code) => sandbox.fake("shutdown", &format!("exit {code}")),
        None => sandbox.remove_fake("shutdown"),
    }
    let output = sandbox.rebooted(&["--label", "a", "--", "echo", "hi"]);
    let calls = sandbox.calls();
    assert!(calls.contains("osascript -e "), "{calls}");
    (sandbox, output)
}

#[test]
fn reboot_success_keeps_registration() {
    let (sandbox, output) = reboot("mac_reboot", 0, Some(0));
    assert_success(&output);
    assert!(!sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert!(sandbox.path(PLIST).exists());
}

#[test]
fn fallback_success_keeps_registration() {
    let (sandbox, output) = reboot("mac_fallback", 1, Some(0));
    assert_success(&output);
    assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert!(sandbox.path(PLIST).exists());
}

#[test]
fn failed_fallback_rolls_back() {
    let (sandbox, output) = reboot("mac_fallback_fails", 1, Some(1));
    assert_rollback_reported(&output);
    assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert!(!sandbox.path(PLIST).exists());
}

#[test]
fn missing_fallback_rolls_back() {
    let (sandbox, output) = reboot("mac_fallback_missing", 1, None);
    assert_rollback_reported(&output);
    assert!(!sandbox.path(PLIST).exists());
}
