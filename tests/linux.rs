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

/// What cron hands to `/bin/sh -c`, following vixie-cron and cronie: a backslash
/// pairs with the next character, so the `%` in `\\%` is unescaped, and the first
/// unescaped `%` ends the command (the rest becomes its stdin).
fn cron_command(entry: &str) -> String {
    let mut command = String::new();
    let mut chars = entry.strip_prefix("@reboot ").unwrap().chars();
    while let Some(c) = chars.next() {
        match c {
            '%' => break,
            '\\' => match chars.next() {
                Some('%') => command.push('%'),
                next => command.extend([c].into_iter().chain(next)),
            },
            _ => command.push(c),
        }
    }
    command
}

/// Registers a command with `args`, runs the entry like cron, and checks what arrived.
fn assert_cron_delivers(name: &str, args: &[&str]) {
    let sandbox = with_crontab(name, "");
    sandbox.fake("show", r#"for arg; do printf '<%s>\n' "$arg"; done"#);
    let register = [&["--dry-run", "--label", "a", "--", "show"], args].concat();
    assert_success(&sandbox.rebooted(&register));

    let entry = crontab(&sandbox);
    assert_eq!(entry.lines().count(), 1, "{entry:?}");
    let output = sandbox
        .command("/bin/sh")
        .args(["-c", &cron_command(entry.trim_end_matches('\n'))])
        .output()
        .unwrap();

    let expected: String = args.iter().map(|arg| format!("<{arg}>\n")).collect();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        expected,
        "entry: {entry}stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_success(&output);
    assert_eq!(crontab(&sandbox), "");
}

#[test]
fn crontab_delivers_percent() {
    assert_cron_delivers("cron_percent", &["%", "100%", "+%Y-%m-%d", "50% off", "%%"]);
}

#[test]
fn crontab_delivers_backslash_before_percent() {
    assert_cron_delivers(
        "cron_backslash_percent",
        &[r"\%", r"\\%", r"a\%b %", r"'\%'"],
    );
}

#[test]
fn crontab_delivers_dollar() {
    assert_cron_delivers(
        "cron_dollar",
        &["$HOME", "${VAR}", "a $HOME b", "$(echo x)", "$$", "$"],
    );
}

#[test]
fn crontab_delivers_quotes_backslashes_and_spaces() {
    assert_cron_delivers(
        "cron_quotes",
        &[
            "it's",
            r#"say "hi""#,
            r#"'"'"#,
            r"back\slash",
            r"\\",
            "\\",
            r"\n",
            " two  spaces ",
            "",
        ],
    );
}

#[test]
fn crontab_delivers_shell_metacharacters() {
    assert_cron_delivers(
        "cron_meta",
        &[
            "#", "a;b", "a&b", "a|b", ">x", "*", "~", "`echo x`", "(", "!",
        ],
    );
}

#[test]
fn crontab_rejects_newline_and_leaves_crontab_untouched() {
    // Label `a` is already registered, so replacing it before failing would show.
    let before = format!("@daily /usr/bin/clean\n{ENTRY_A}");
    let sandbox = with_crontab("cron_newline", &before);
    let register = |sandbox: &Sandbox, arg| {
        sandbox.rebooted(&[
            "--dry-run",
            "--label",
            "a",
            "--",
            "echo",
            "first",
            arg,
            "last",
        ])
    };
    // Choosing the crontab backend prints a notice, so any stderr is not yet an error.
    let accepted = register(&with_crontab("cron_no_newline", &before), "fine");
    assert_success(&accepted);

    for arg in ["one\ntwo", "trailing\n", "\n"] {
        let output = register(&sandbox, arg);
        assert!(!output.status.success(), "accepted {arg:?}");
        assert_ne!(output.stderr, accepted.stderr, "no error for {arg:?}");
        assert_eq!(crontab(&sandbox), before, "changed by {arg:?}");
    }
}
