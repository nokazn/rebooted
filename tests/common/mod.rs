use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A scratch home whose `bin` is all of PATH. The system directories stay off it:
/// they can hold the real systemctl and shutdown, which a removed fake would expose.
pub struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    /// `name` must be unique per test. Every fake fails until overridden.
    pub fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        for dir in ["bin", "home", "config"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let sandbox = Self { root };
        for program in ["systemctl", "crontab", "launchctl", "osascript", "shutdown"] {
            sandbox.fake(program, "exit 1");
        }
        for tool in ["sh", "cat", "echo", "true", "ln", "mkdir", "rm"] {
            let real = ["/usr/bin", "/bin"]
                .iter()
                .map(|dir| Path::new(dir).join(tool))
                .find(|path| path.exists())
                .unwrap_or_else(|| panic!("no {tool}"));
            symlink(real, sandbox.path("bin").join(tool)).unwrap();
        }
        sandbox
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// Installs an sh script as `program`; it can use `$SANDBOX`, and its calls are logged.
    pub fn fake(&self, program: &str, body: &str) {
        // Not fs::write: a test thread forking meanwhile would inherit the
        // writable fd, and running the script would then fail with ETXTBSY.
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\necho "%s $*" >>"$SANDBOX/calls"\n%s\n' "$2" "$3" >"$1" &&
                    chmod +x "$1""#,
            ])
            .arg("sh")
            .arg(self.path("bin").join(program))
            .args([program, body])
            .status()
            .unwrap();
        assert!(status.success(), "cannot install fake {program}");
    }

    /// Makes `program` impossible to start.
    pub fn remove_fake(&self, program: &str) {
        fs::remove_file(self.path("bin").join(program)).unwrap();
    }

    /// Whether a fake was called with exactly this command line.
    pub fn called(&self, command_line: &str) -> bool {
        self.calls().lines().any(|line| line == command_line)
    }

    pub fn calls(&self) -> String {
        fs::read_to_string(self.path("calls")).unwrap_or_default()
    }

    /// A command that sees only the sandbox's environment.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("SANDBOX", &self.root)
            .current_dir(&self.root)
            .stdin(Stdio::null());
        command
    }

    pub fn rebooted(&self, args: &[&str]) -> Output {
        self.command(env!("CARGO_BIN_EXE_rebooted"))
            .args(args)
            .output()
            .unwrap()
    }
}

pub fn assert_success(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}

pub fn assert_rollback_reported(output: &Output) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "reported success: {stderr}");
    let message = stderr.to_lowercase();
    assert!(
        message.contains("registration") && message.contains("removed"),
        "rollback not reported: {stderr}"
    );
}
