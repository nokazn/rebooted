use std::path::PathBuf;
use std::process::Command;

use crate::error::{Error, Result};

use super::{read_if_exists, Registrar, ServiceSpec};

pub struct SystemdRegistrar;

impl SystemdRegistrar {
    fn user_service_dir() -> Result<PathBuf> {
        let config = dirs::config_dir().ok_or(Error::HomeDirNotFound)?;
        Ok(config.join("systemd/user"))
    }

    fn unit_path(label: &str) -> Result<PathBuf> {
        Ok(Self::user_service_dir()?.join(format!("rebooted-{label}.service")))
    }

    fn render_unit(spec: &ServiceSpec) -> String {
        let program = spec.program.display().to_string();
        // `$` is not doubled in the program path: systemd does not expand variables there,
        // so `$$` would name a different file.
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| systemd_quote(a).replace('$', "$$"))
            .collect();
        let exec_start = format!("{} {}", systemd_quote(&program), args.join(" "));

        format!(
            "[Unit]\nDescription=rebooted one-shot: {label}\nAfter=default.target\n\n[Service]\nType=oneshot\nExecStart={exec_start}\nStandardOutput=journal\nStandardError=journal\n\n[Install]\nWantedBy=default.target\n",
            label = spec.label,
            exec_start = exec_start,
        )
    }

    fn systemctl_user(args: &[&str]) -> Result<()> {
        let status = Command::new("systemctl")
            .arg("--user")
            .args(args)
            .status()
            .map_err(|e| Error::RegistrationFailed(format!("failed to run systemctl: {e}")))?;
        if !status.success() {
            return Err(Error::RegistrationFailed(format!(
                "systemctl --user {} failed (exit: {})",
                args.join(" "),
                status
            )));
        }
        Ok(())
    }
}

impl Registrar for SystemdRegistrar {
    fn register(&self, spec: &ServiceSpec) -> Result<Option<Vec<u8>>> {
        let dir = Self::user_service_dir()?;
        std::fs::create_dir_all(&dir)?;

        let unit_path = Self::unit_path(&spec.label)?;
        let earlier = read_if_exists(&unit_path)?;
        std::fs::write(&unit_path, Self::render_unit(spec))?;

        Self::systemctl_user(&["daemon-reload"])?;
        Self::systemctl_user(&["enable", &format!("rebooted-{}.service", spec.label)])?;

        eprintln!("Registered systemd user service: {}", unit_path.display());
        Ok(earlier)
    }

    fn restore(&self, label: &str, earlier: &[u8]) -> Result<()> {
        std::fs::write(Self::unit_path(label)?, earlier)?;
        Self::systemctl_user(&["daemon-reload"])
    }

    fn unregister(&self, label: &str) -> Result<()> {
        let service_name = format!("rebooted-{label}.service");

        // may not be enabled yet; ignore the error
        let _ = Command::new("systemctl")
            .args(["--user", "disable", &service_name])
            .status();

        let unit_path = Self::unit_path(label)?;
        if unit_path.exists() {
            std::fs::remove_file(&unit_path).map_err(|e| {
                Error::UnregistrationFailed(format!(
                    "failed to remove {}: {e}",
                    unit_path.display()
                ))
            })?;
        }

        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();

        Ok(())
    }
}

pub struct CrontabRegistrar;

impl CrontabRegistrar {
    fn entry_marker(label: &str) -> String {
        format!("# rebooted:{label}")
    }

    fn is_entry(line: &[u8], label: &str) -> bool {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let trailer = format!(" {}", Self::entry_marker(label));
        line.starts_with(b"@reboot ") && line.ends_with(trailer.as_bytes())
    }

    /// Splits a crontab into the entries of `label` and all other lines.
    fn split_entries(crontab: &[u8], label: &str) -> (Vec<u8>, Vec<u8>) {
        let (entries, others): (Vec<&[u8]>, Vec<&[u8]>) = crontab
            .split_inclusive(|&b| b == b'\n')
            .partition(|line| Self::is_entry(line, label));
        (entries.concat(), others.concat())
    }

    // Bytes, not String: user lines may not be UTF-8 and must be written back unchanged.
    fn current_crontab() -> Result<Vec<u8>> {
        let output = Command::new("crontab")
            .arg("-l")
            .env("LC_ALL", "C")
            .output()?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        // The exit code is the same for a missing crontab and for a failed read, and taking
        // a failed read as empty would make the next write erase the user's crontab.
        // Most crons say "no crontab for <user>"; busybox reports the missing file.
        let stderr = String::from_utf8_lossy(&output.stderr);
        if ["no crontab for", "No such file or directory"]
            .iter()
            .any(|message| stderr.contains(message))
        {
            return Ok(Vec::new());
        }
        Err(std::io::Error::other(format!("failed to read crontab: {}", stderr.trim())).into())
    }

    fn write_crontab(content: &[u8]) -> Result<()> {
        use std::io::Write;
        let mut child = Command::new("crontab")
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        child.stdin.as_mut().unwrap().write_all(content)?;
        let status = child.wait()?;
        if !status.success() {
            return Err(std::io::Error::other("failed to write crontab").into());
        }
        Ok(())
    }
}

impl Registrar for CrontabRegistrar {
    fn register(&self, spec: &ServiceSpec) -> Result<Option<Vec<u8>>> {
        let program = spec.program.display().to_string();
        let args: Vec<String> = spec.args.iter().map(|a| cron_quote(a)).collect();
        let cmd = format!("{} {}", cron_quote(&program), args.join(" "));
        if cmd.contains('\n') {
            return Err(Error::RegistrationFailed(
                "a crontab entry cannot contain a newline".to_string(),
            ));
        }
        let marker = Self::entry_marker(&spec.label);
        let entry = format!("@reboot {cmd} {marker}\n");

        let crontab = Self::current_crontab()?;
        let (earlier, _) = Self::split_entries(&crontab, &spec.label);
        Self::write_crontab(&[&crontab, entry.as_bytes()].concat())?;

        eprintln!("Added @reboot crontab entry (label: {})", spec.label);
        Ok((!earlier.is_empty()).then_some(earlier))
    }

    fn restore(&self, label: &str, earlier: &[u8]) -> Result<()> {
        let (_, others) = Self::split_entries(&Self::current_crontab()?, label);
        Self::write_crontab(&[&others, earlier].concat())
    }

    fn unregister(&self, label: &str) -> Result<()> {
        let (_, others) = Self::split_entries(&Self::current_crontab()?, label);
        Self::write_crontab(&others)
    }
}

enum Backend {
    Systemd(SystemdRegistrar),
    Crontab(CrontabRegistrar),
}

impl Registrar for Backend {
    fn register(&self, spec: &ServiceSpec) -> Result<Option<Vec<u8>>> {
        match self {
            Backend::Systemd(r) => r.register(spec),
            Backend::Crontab(r) => r.register(spec),
        }
    }

    fn unregister(&self, label: &str) -> Result<()> {
        match self {
            Backend::Systemd(r) => r.unregister(label),
            Backend::Crontab(r) => r.unregister(label),
        }
    }

    fn restore(&self, label: &str, earlier: &[u8]) -> Result<()> {
        match self {
            Backend::Systemd(r) => r.restore(label, earlier),
            Backend::Crontab(r) => r.restore(label, earlier),
        }
    }
}

pub fn new_registrar() -> Box<dyn Registrar> {
    if is_systemd_user_available() {
        Box::new(Backend::Systemd(SystemdRegistrar))
    } else {
        eprintln!("systemd user session unavailable; falling back to crontab");
        Box::new(Backend::Crontab(CrontabRegistrar))
    }
}

fn is_systemd_user_available() -> bool {
    Command::new("systemctl")
        .args(["--user", "status"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Quotes one `ExecStart=` word; `$` is left to the caller.
fn systemd_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', r"\\")
        .replace('"', r#"\""#)
        .replace('\n', r"\n")
        // systemd also ends a unit file line at a carriage return.
        .replace('\r', r"\r")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

/// Quotes for `/bin/sh`, after cron has turned `\%` into `%`.
fn cron_quote(s: &str) -> String {
    // cron pairs a backslash with the next character, so one right before `\%` would leave
    // the `%` unescaped, and some crons turn `\\` into `\`. Reopening the quotes after every
    // backslash keeps it away from both.
    let escaped: String = s
        .chars()
        .map(|c| match c {
            '\\' => r"\''".to_string(),
            '\'' => r"'\''".to_string(),
            '%' => r"'\%'".to_string(),
            _ => c.to_string(),
        })
        .collect();
    format!("'{escaped}'")
}
