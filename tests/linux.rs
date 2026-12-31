#![cfg(target_os = "linux")]

mod common;

use common::{
    assert_no_reboot, assert_received, assert_restore_reported, assert_rollback_failure_reported,
    assert_rollback_reported, assert_success, register_show, Sandbox,
};
use std::fs;
use std::process::Output;

/// A sandbox whose systemd user session is unavailable and whose crontab holds `initial`.
/// The crontab cannot be written once a file named `locked` exists.
fn with_crontab(name: &str, initial: &str) -> Sandbox {
    let sandbox = Sandbox::new(name);
    sandbox.fake(
        "crontab",
        r#"case "$1" in
-l) cat "$SANDBOX/crontab" ;;
-) [ -e "$SANDBOX/locked" ] && cat >/dev/null && exit 1
   cat >"$SANDBOX/crontab" ;;
*) exit 2 ;;
esac"#,
    );
    fs::write(sandbox.path("crontab"), initial).unwrap();
    sandbox
}

fn crontab(sandbox: &Sandbox) -> String {
    fs::read_to_string(sandbox.path("crontab")).unwrap()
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
/// unescaped `%` ends the command (the rest becomes its stdin). Some crons (FreeBSD)
/// also turn `\\` into `\`.
fn cron_command(entry: &str, collapses_backslashes: bool) -> String {
    let mut command = String::new();
    let mut chars = entry.strip_prefix("@reboot ").unwrap().chars();
    while let Some(c) = chars.next() {
        match c {
            '%' => break,
            '\\' => match chars.next() {
                Some('%') => command.push('%'),
                Some('\\') if collapses_backslashes => command.push('\\'),
                next => command.extend([c].into_iter().chain(next)),
            },
            _ => command.push(c),
        }
    }
    command
}

fn assert_cron_delivers(name: &str, args: &[&str]) {
    assert_cron_round_trip(name, &["--label", "a"], args);
}

/// Registers a command with `args`, runs the entry like cron, and checks what arrived.
fn assert_cron_round_trip(name: &str, options: &[&str], args: &[&str]) {
    for collapses_backslashes in [false, true] {
        let sandbox = with_crontab(name, "");
        register_show(&sandbox, options, args);

        let entry = crontab(&sandbox);
        assert_eq!(entry.lines().count(), 1, "{entry:?}");
        let command = cron_command(entry.trim_end_matches('\n'), collapses_backslashes);
        let output = sandbox
            .command("/bin/sh")
            .args(["-c", &command])
            .output()
            .unwrap();

        assert_received(&output, args, &entry);
        assert_eq!(crontab(&sandbox), "");
    }
}

/// Makes `crontab -l` print `stdout` and `stderr` and exit 1; `crontab -` still works.
fn fail_crontab_list(sandbox: &Sandbox, stdout: &str, stderr: &str) {
    sandbox.fake(
        "crontab",
        &format!(
            r#"[ "$1" = - ] && exec cat >"$SANDBOX/crontab"
printf '%s' "{stdout}"
echo "{stderr}" >&2
exit 1"#
        ),
    );
}

#[test]
fn crontab_unreadable_is_not_overwritten() {
    let before = format!("{USER_CRONTAB}{ENTRY_A}");
    for stdout in ["", "@daily partial"] {
        let sandbox = with_crontab("cron_unreadable", &before);
        fail_crontab_list(&sandbox, stdout, "crontab: cannot read: Permission denied");

        let output = sandbox.rebooted(&["--label", "b", "--", "echo", "hi"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "registered: {stderr}");
        assert!(stderr.contains("Permission denied"), "{stderr}");
        assert_eq!(crontab(&sandbox), before);
        assert_no_reboot(&sandbox);

        let output = sandbox.rebooted(&["--internal-exec", "a", "--", "echo", "ran"]);
        assert_success(&output);
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ran\n");
        assert_eq!(crontab(&sandbox), before);
    }
}

#[test]
fn crontab_is_created_when_user_has_none() {
    // cronie, Debian and FreeBSD use the first wording, busybox the second.
    for message in [
        "no crontab for me",
        "crontab: can't open 'me': No such file or directory",
    ] {
        let sandbox = with_crontab("cron_none", "");
        fail_crontab_list(&sandbox, "", message);
        assert_success(&sandbox.rebooted(&["--dry-run", "--label", "a", "--", "echo", "hi"]));
        assert!(crontab(&sandbox).ends_with(" # rebooted:a\n"), "{message}");
    }
}

#[test]
fn crontab_label_is_optional() {
    assert_cron_round_trip("cron_no_label", &[], &["x"]);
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
    let register = |sandbox: &Sandbox, options: &[&str], arg| {
        let command = ["--label", "a", "--", "echo", "first", arg, "last"];
        sandbox.rebooted(&[options, &command].concat())
    };
    // Choosing the crontab backend prints a notice, so any stderr is not yet an error.
    let accepted = register(
        &with_crontab("cron_no_newline", &before),
        &["--dry-run"],
        "fine",
    );
    assert_success(&accepted);

    for arg in ["one\ntwo", "trailing\n", "\n"] {
        for options in [&["--dry-run"][..], &[]] {
            let output = register(&sandbox, options, arg);
            assert!(!output.status.success(), "accepted {arg:?}");
            assert_ne!(output.stderr, accepted.stderr, "no error for {arg:?}");
            assert_eq!(crontab(&sandbox), before, "changed by {arg:?}");
            assert_no_reboot(&sandbox);
        }
    }
}

/// Splits an `ExecStart=` value into argv as systemd.syntax(7) and systemd.service(5)
/// document, panicking on anything systemd would reject, warn about or expand.
fn systemd_argv(value: &str) -> Vec<String> {
    let mut argv = Vec::new();
    let mut chars = value.chars().peekable();
    loop {
        while chars.next_if(char::is_ascii_whitespace).is_some() {}
        if chars.peek().is_none() {
            return argv;
        }
        let quote = chars.next_if(|c| matches!(c, '"' | '\''));
        let mut word = Vec::new();
        loop {
            match chars.next() {
                None if quote.is_some() => panic!("unterminated quote: {value}"),
                None => break,
                Some(c) if Some(c) == quote => {
                    let next = chars.peek();
                    assert!(
                        next.is_none_or(char::is_ascii_whitespace),
                        "text after closing quote: {value}"
                    );
                    break;
                }
                Some(c) if quote.is_none() && c.is_ascii_whitespace() => break,
                Some('"' | '\'') if quote.is_none() => panic!("quote inside word: {value}"),
                Some('\\') => word.extend(unescape(&mut chars)),
                Some(c) => word.extend(c.to_string().bytes()),
            }
        }
        assert!(
            quote.is_some() || word != b";",
            "command separator: {value}"
        );
        argv.push(expand(&String::from_utf8(word).unwrap()));
    }
}

/// Decodes the escape whose backslash was just consumed.
fn unescape(chars: &mut impl Iterator<Item = char>) -> Vec<u8> {
    let kind = chars.next().expect("backslash at end of line");
    let mut number = |digits: String, len: usize, radix| {
        let digits: String = digits
            .chars()
            .chain(chars.take(len - digits.len()))
            .collect();
        // from_str_radix alone would accept a leading `+`.
        assert!(
            digits.len() == len && digits.chars().all(|c| c.is_digit(radix)),
            "invalid escape digits {digits:?}"
        );
        let code = u32::from_str_radix(&digits, radix).unwrap();
        assert_ne!(code, 0, "NUL escape");
        code
    };
    let byte = match kind {
        'a' => 7,
        'b' => 8,
        'f' => 12,
        'n' => b'\n',
        'r' => b'\r',
        't' => b'\t',
        'v' => 11,
        's' => b' ',
        '\\' | '"' | '\'' => kind as u8,
        'x' => number(String::new(), 2, 16) as u8,
        '0'..='7' => u8::try_from(number(kind.into(), 3, 8)).unwrap(),
        'u' | 'U' => {
            let code = number(String::new(), if kind == 'u' { 4 } else { 8 }, 16);
            return char::from_u32(code).unwrap().to_string().into_bytes();
        }
        _ => panic!("unknown escape \\{kind}"),
    };
    vec![byte]
}

/// Specifiers and variables are expanded after unquoting, so quoting cannot protect them.
fn expand(word: &str) -> String {
    let mut chars = word.chars();
    let mut expanded = String::new();
    while let Some(c) = chars.next() {
        if matches!(c, '%' | '$') {
            assert_eq!(chars.next(), Some(c), "systemd would expand {word:?}");
        }
        expanded.push(c);
    }
    expanded
}

/// Registers a command with `args`, runs the unit like systemd, and checks what arrived.
fn assert_systemd_delivers(name: &str, args: &[&str]) {
    let sandbox = Sandbox::new(name);
    sandbox.fake("systemctl", "exit 0");
    register_show(&sandbox, &["--label", "a"], args);

    let unit_path = sandbox.path("config/systemd/user/rebooted-a.service");
    let unit = fs::read_to_string(&unit_path).unwrap();
    let exec_start: Vec<_> = unit
        .lines()
        .filter_map(|line| line.strip_prefix("ExecStart="))
        .collect();
    assert_eq!(exec_start.len(), 1, "{unit}");

    let argv = systemd_argv(exec_start[0]);
    assert!(argv[0].starts_with('/'), "not an absolute path: {argv:?}");
    let output = sandbox.command(&argv[0]).args(&argv[1..]).output().unwrap();
    assert_received(&output, args, exec_start[0]);
    assert!(!unit_path.exists());
}

#[test]
fn systemd_decoder_follows_documented_syntax() {
    assert_eq!(
        systemd_argv(r#"/bin/x "a\n\t\\\"'b" '' 'c\'"' d\x41\101\u00e9\s "%%h $$HOME""#),
        ["/bin/x", "a\n\t\\\"'b", "", "c'\"", "dAAé ", "%h $HOME"]
    );
    let invalid = [
        r"\q", r"\x+1", r"\x4", "\\", "'a", "'a'b", "a'b'", "%h", "$A", ";",
    ];
    for value in invalid {
        assert!(
            std::panic::catch_unwind(|| systemd_argv(value)).is_err(),
            "accepted {value}"
        );
    }
}

#[test]
fn systemd_delivers_percent() {
    assert_systemd_delivers("sd_percent", &["%", "100%", "+%Y-%m-%d", "%h", "%%", r"\%"]);
}

#[test]
fn systemd_delivers_dollar() {
    assert_systemd_delivers(
        "sd_dollar",
        &["$HOME", "${VAR}", "a $HOME b", "$(echo x)", "$$", "$"],
    );
}

#[test]
fn systemd_delivers_quotes_and_spaces() {
    assert_systemd_delivers(
        "sd_quotes",
        &["it's", r#"say "hi""#, r#"'"'"#, " two  spaces ", ""],
    );
}

#[test]
fn systemd_delivers_backslashes() {
    assert_systemd_delivers(
        "sd_backslash",
        &[r"back\slash", r"\n", r"\x41", r"\\", r#"\""#, r"\'", "\\"],
    );
}

#[test]
fn systemd_delivers_newline_and_tab() {
    assert_systemd_delivers(
        "sd_newline",
        &["one\ntwo", "trailing\n", "\n", "a\tb", "\t"],
    );
}

#[test]
fn systemd_delivers_other_special_characters() {
    assert_systemd_delivers("sd_special", &[";", "#", "a;b", ">x", "*", "-", "@", "é"]);
}

#[derive(Clone, Copy)]
enum Backend {
    Systemd,
    Crontab,
}

const USER_CRONTAB: &str = "@daily /usr/bin/clean\n";
const UNIT: &str = "config/systemd/user/rebooted-a.service";
const ENABLED: &str = "config/systemd/user/default.target.wants/rebooted-a.service";

/// A sandbox using `backend`, with `systemctl reboot` exiting with `reboot`.
fn with_backend(name: &str, backend: Backend, reboot: i32) -> Sandbox {
    let sandbox = with_crontab(name, USER_CRONTAB);
    // enable and disable manage the symlink, so a unit deleted without disabling shows.
    let user_session = match backend {
        Backend::Crontab => "exit 1",
        Backend::Systemd => {
            r#"units=$XDG_CONFIG_HOME/systemd/user
case "$2" in
enable) mkdir -p "$units/default.target.wants" &&
    ln -sf "$units/rebooted-a.service" "$units/default.target.wants/" ;;
disable) rm -f "$units/default.target.wants/rebooted-a.service" ;;
esac"#
        }
    };
    sandbox.fake(
        "systemctl",
        &format!("[ \"$1\" = reboot ] && exit {reboot}\n{user_session}"),
    );
    sandbox
}

/// Registers label `a` and reboots, with `systemctl reboot` exiting as given and
/// `shutdown` running the given script; a `shutdown` of None cannot be started.
fn reboot(
    name: &str,
    backend: Backend,
    systemctl: i32,
    shutdown: Option<&str>,
) -> (Sandbox, Output) {
    let sandbox = with_backend(name, backend, systemctl);
    match shutdown {
        Some(script) => sandbox.fake("shutdown", script),
        None => sandbox.remove_fake("shutdown"),
    }
    let output = sandbox.rebooted(&["--label", "a", "--", "echo", "hi"]);
    assert!(sandbox.called("systemctl reboot"), "{}", sandbox.calls());
    (sandbox, output)
}

fn assert_registered(sandbox: &Sandbox, backend: Backend) {
    match backend {
        Backend::Systemd => {
            assert!(sandbox.path(UNIT).exists());
            assert!(sandbox.path(ENABLED).exists());
        }
        Backend::Crontab => {
            let crontab = crontab(sandbox);
            assert!(crontab.starts_with(USER_CRONTAB), "{crontab}");
            assert!(crontab.ends_with(" # rebooted:a\n"), "{crontab}");
        }
    }
}

fn assert_reboots(name: &str, backend: Backend) {
    let (sandbox, output) = reboot(name, backend, 0, Some("exit 0"));
    assert_success(&output);
    assert!(!sandbox.calls().contains("shutdown"), "{}", sandbox.calls());
    assert_registered(&sandbox, backend);
}

fn assert_falls_back(name: &str, backend: Backend) {
    let (sandbox, output) = reboot(name, backend, 1, Some("exit 0"));
    assert_success(&output);
    assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert_registered(&sandbox, backend);
}

fn assert_rolls_back(name: &str, backend: Backend, shutdown: Option<&str>) {
    let (sandbox, output) = reboot(name, backend, 1, shutdown);
    assert_rollback_reported(&output);
    if shutdown.is_some() {
        assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    }
    assert_eq!(crontab(&sandbox), USER_CRONTAB);
    // symlink_metadata also sees a dangling link, which exists() would miss.
    for path in [UNIT, ENABLED] {
        assert!(sandbox.path(path).symlink_metadata().is_err(), "{path}");
    }
}

#[test]
fn systemd_reboot_success_keeps_registration() {
    assert_reboots("sd_reboot", Backend::Systemd);
}

#[test]
fn crontab_reboot_success_keeps_registration() {
    assert_reboots("cron_reboot", Backend::Crontab);
}

#[test]
fn systemd_fallback_success_keeps_registration() {
    assert_falls_back("sd_fallback", Backend::Systemd);
}

#[test]
fn crontab_fallback_success_keeps_registration() {
    assert_falls_back("cron_fallback", Backend::Crontab);
}

#[test]
fn systemd_failed_fallback_rolls_back() {
    assert_rolls_back("sd_fallback_fails", Backend::Systemd, Some("exit 1"));
}

#[test]
fn crontab_failed_fallback_rolls_back() {
    assert_rolls_back("cron_fallback_fails", Backend::Crontab, Some("exit 1"));
}

#[test]
fn systemd_missing_fallback_rolls_back() {
    assert_rolls_back("sd_fallback_missing", Backend::Systemd, None);
}

#[test]
fn crontab_missing_fallback_rolls_back() {
    assert_rolls_back("cron_fallback_missing", Backend::Crontab, None);
}

fn assert_restores_earlier(name: &str, backend: Backend) {
    let sandbox = with_backend(name, backend, 1);
    assert_success(&sandbox.rebooted(&["--dry-run", "--label", "a", "--", "echo", "earlier"]));
    let registered = || {
        (
            crontab(&sandbox),
            fs::read_to_string(sandbox.path(UNIT)).ok(),
        )
    };
    let earlier = registered();

    let output = sandbox.rebooted(&["--label", "a", "--", "echo", "later"]);
    assert_restore_reported(&output);
    assert_eq!(registered(), earlier);
    assert_registered(&sandbox, backend);
}

#[test]
fn systemd_failed_reboot_restores_earlier_registration() {
    assert_restores_earlier("sd_restore", Backend::Systemd);
}

#[test]
fn crontab_failed_reboot_restores_earlier_registration() {
    assert_restores_earlier("cron_restore", Backend::Crontab);
}

#[test]
fn systemd_failed_rollback_is_reported() {
    // A directory in the unit's place cannot be deleted as a file, even by root.
    let shutdown = format!(r#"rm "$SANDBOX/{UNIT}" && mkdir "$SANDBOX/{UNIT}"; exit 1"#);
    let (_, output) = reboot("sd_stuck", Backend::Systemd, 1, Some(&shutdown));
    assert_rollback_failure_reported(&output);
}

#[test]
fn crontab_failed_rollback_is_reported() {
    let shutdown = r#": >"$SANDBOX/locked"; exit 1"#;
    let (sandbox, output) = reboot("cron_stuck", Backend::Crontab, 1, Some(shutdown));
    assert_rollback_failure_reported(&output);
    assert_registered(&sandbox, Backend::Crontab);
}

#[test]
fn missing_systemctl_falls_back_to_shutdown() {
    let sandbox = with_crontab("cron_no_systemctl", USER_CRONTAB);
    sandbox.remove_fake("systemctl");
    sandbox.fake("shutdown", "exit 0");
    assert_success(&sandbox.rebooted(&["--label", "a", "--", "echo", "hi"]));
    assert!(sandbox.called("shutdown -r now"), "{}", sandbox.calls());
    assert_registered(&sandbox, Backend::Crontab);
}

/// The registration must be gone when the command starts, even if the command then fails.
fn assert_unregisters_before_running(name: &str, backend: Backend) {
    let sandbox = with_backend(name, backend, 1);
    sandbox.fake(
        "probe",
        &format!(
            r#"cat "$SANDBOX/crontab"
for path in "{UNIT}" "{ENABLED}"; do
    if [ -e "$SANDBOX/$path" ] || [ -L "$SANDBOX/$path" ]; then echo "$path"; fi
done
exit 7"#
        ),
    );
    assert_success(&sandbox.rebooted(&["--dry-run", "--label", "a", "--", "probe"]));
    assert_registered(&sandbox, backend);

    let output = sandbox.rebooted(&["--internal-exec", "a", "--", "probe"]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), USER_CRONTAB);
}

#[test]
fn systemd_unregisters_before_running_and_passes_on_exit_code() {
    assert_unregisters_before_running("sd_order", Backend::Systemd);
}

#[test]
fn crontab_unregisters_before_running_and_passes_on_exit_code() {
    assert_unregisters_before_running("cron_order", Backend::Crontab);
}
