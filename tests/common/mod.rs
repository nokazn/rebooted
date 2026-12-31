use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A scratch home with fakes first on PATH, so no test can reach the real system.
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
        sandbox
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// Installs an sh script as `program`; it can use `$SANDBOX`.
    pub fn fake(&self, program: &str, body: &str) {
        // Not fs::write: a test thread forking meanwhile would inherit the
        // writable fd, and running the script would then fail with ETXTBSY.
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s\n' "$2" >"$1" && chmod +x "$1""#,
            ])
            .arg("sh")
            .arg(self.path("bin").join(program))
            .arg(body)
            .status()
            .unwrap();
        assert!(status.success(), "cannot install fake {program}");
    }

    /// A command that sees only the sandbox's environment.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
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
