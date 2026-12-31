#![cfg(target_os = "macos")]

mod common;

use common::{
    assert_no_reboot, assert_received, assert_restore_reported, assert_rollback_failure_reported,
    assert_rollback_reported, assert_success, register_show, Sandbox,
};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const LAUNCH_AGENTS: &str = "home/Library/LaunchAgents";
const PLIST: &str = "home/Library/LaunchAgents/com.rebooted.a.plist";

fn sandbox(name: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    fs::create_dir_all(sandbox.path(LAUNCH_AGENTS)).unwrap();
    sandbox.fake("launchctl", "exit 0");
    sandbox
}

/// From now on rebooted is the job itself, which launchd stops when it is unloaded.
fn become_job(sandbox: &Sandbox) {
    sandbox.fake(
        "launchctl",
        r#"case "$1" in unload | bootout | remove) kill -TERM "$PPID" ;; esac"#,
    );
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
    assert_no_reboot(&sandbox);
    assert!(sandbox.path(PLIST).exists());

    become_job(&sandbox);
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

/// The value at `key` in the plist, as launchd's own parser reads it.
fn plist_value(plist: &Path, key: &str) -> String {
    let output = Command::new("/usr/bin/plutil")
        .args(["-extract", key, "raw", "-o", "-"])
        .arg(plist)
        .output()
        .unwrap();
    assert_success(&output);
    let value = String::from_utf8(output.stdout).unwrap();
    value.strip_suffix('\n').unwrap_or(&value).to_string()
}

/// Registers a command with `args`, runs the plist like launchd, and checks what arrived.
fn assert_launchd_delivers(name: &str, options: &[&str], args: &[&str]) {
    let sandbox = sandbox(name);
    register_show(&sandbox, options, args);
    let plists: Vec<_> = fs::read_dir(sandbox.path(LAUNCH_AGENTS))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [plist] = &plists[..] else {
        panic!("not exactly one plist: {plists:?}");
    };

    assert_eq!(plist_value(plist, "RunAtLoad"), "true");
    let count: usize = plist_value(plist, "ProgramArguments").parse().unwrap();
    let argv: Vec<_> = (0..count)
        .map(|i| plist_value(plist, &format!("ProgramArguments.{i}")))
        .collect();

    become_job(&sandbox);
    let output = sandbox.command(&argv[0]).args(&argv[1..]).output().unwrap();
    assert_received(&output, args, &format!("{argv:?}"));
    assert!(!plist.exists());
}

#[test]
fn launchd_delivers_arguments() {
    assert_launchd_delivers(
        "mac_arguments",
        &["--label", "a"],
        &[
            "a&b",
            "<tag>",
            "&amp;",
            "it's",
            r#"say "hi""#,
            "one\ntwo",
            "",
        ],
    );
}

#[test]
fn label_is_optional() {
    assert_launchd_delivers("mac_no_label", &[], &["x"]);
}

/// Registers label `a` and reboots, with `osascript` exiting and `shutdown` running as
/// given; None cannot be started.
fn reboot(name: &str, osascript: Option<i32>, shutdown: Option<&str>) -> (Sandbox, Output) {
    let sandbox = sandbox(name);
    match osascript {
        Some(code) => sandbox.fake("osascript", &format!("exit {code}")),
        None => sandbox.remove_fake("osascript"),
    }
    match shutdown {
        Some(script) => sandbox.fake("shutdown", script),
        None => sandbox.remove_fake("shutdown"),
    }
    let output = sandbox.rebooted(&["--label", "a", "--", "echo", "hi"]);
    let calls = sandbox.calls();
    assert!(
        osascript.is_none() || calls.contains("osascript -e "),
        "{calls}"
    );
    (sandbox, output)
}

#[test]
fn reboot_success_keeps_registration() {
    let (sandbox, output) = reboot("mac_reboot", Some(0), Some("exit 0"));
    assert_success(&output);
    assert!(!sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert!(sandbox.path(PLIST).exists());
}

fn assert_falls_back(name: &str, osascript: Option<i32>) {
    let (sandbox, output) = reboot(name, osascript, Some("exit 0"));
    assert_success(&output);
    assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert!(sandbox.path(PLIST).exists());
}

#[test]
fn fallback_success_keeps_registration() {
    assert_falls_back("mac_fallback", Some(1));
}

#[test]
fn missing_osascript_falls_back_to_shutdown() {
    assert_falls_back("mac_no_osascript", None);
}

#[test]
fn failed_fallback_rolls_back() {
    let (sandbox, output) = reboot("mac_fallback_fails", Some(1), Some("exit 1"));
    assert_rollback_reported(&output);
    assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert!(!sandbox.path(PLIST).exists());
}

#[test]
fn missing_fallback_rolls_back() {
    let (sandbox, output) = reboot("mac_fallback_missing", Some(1), None);
    assert_rollback_reported(&output);
    assert!(!sandbox.path(PLIST).exists());
}

#[test]
fn failed_reboot_restores_earlier_registration() {
    let sandbox = sandbox("mac_restore");
    assert_success(&sandbox.rebooted(&["--dry-run", "--label", "a", "--", "echo", "earlier"]));
    let earlier = fs::read_to_string(sandbox.path(PLIST)).unwrap();

    let output = sandbox.rebooted(&["--label", "a", "--", "echo", "later"]);
    assert_restore_reported(&output);
    assert_eq!(fs::read_to_string(sandbox.path(PLIST)).unwrap(), earlier);
}

#[test]
fn failed_rollback_is_reported() {
    // A directory in the plist's place cannot be deleted as a file.
    let shutdown = format!(r#"rm "$SANDBOX/{PLIST}" && mkdir "$SANDBOX/{PLIST}"; exit 1"#);
    let (_, output) = reboot("mac_stuck", Some(1), Some(&shutdown));
    assert_rollback_failure_reported(&output);
}
