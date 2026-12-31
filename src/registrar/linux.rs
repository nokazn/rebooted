use std::path::PathBuf;
use std::process::Command;

use crate::error::{Error, Result};

use super::{Registrar, ServiceSpec};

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
    fn register(&self, spec: &ServiceSpec) -> Result<()> {
        let dir = Self::user_service_dir()?;
        std::fs::create_dir_all(&dir)?;

        let unit_path = Self::unit_path(&spec.label)?;
        std::fs::write(&unit_path, Self::render_unit(spec))?;

        Self::systemctl_user(&["daemon-reload"])?;
        Self::systemctl_user(&["enable", &format!("rebooted-{}.service", spec.label)])?;

        eprintln!("Registered systemd user service: {}", unit_path.display());
        Ok(())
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

    // Bytes, not String: user lines may not be UTF-8 and must be written back unchanged.
    fn current_crontab() -> Result<Vec<u8>> {
        let output = Command::new("crontab").arg("-l").output()?;
        // crontab -l exits with 1 when the crontab is empty; treat that as empty
        if output.status.success() || output.stdout.is_empty() {
            Ok(output.stdout)
        } else {
            Ok(Vec::new())
        }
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
            return Err(Error::RegistrationFailed(
                "failed to write crontab".to_string(),
            ));
        }
        Ok(())
    }
}

impl Registrar for CrontabRegistrar {
    fn register(&self, spec: &ServiceSpec) -> Result<()> {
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

        let mut crontab = Self::current_crontab()?;
        crontab.extend_from_slice(entry.as_bytes());
        Self::write_crontab(&crontab)?;

        eprintln!("Added @reboot crontab entry (label: {})", spec.label);
        Ok(())
    }

    fn unregister(&self, label: &str) -> Result<()> {
        let crontab = Self::current_crontab()?;
        let filtered: Vec<u8> = crontab
            .split_inclusive(|&b| b == b'\n')
            .filter(|line| !Self::is_entry(line, label))
            .flatten()
            .copied()
            .collect();
        Self::write_crontab(&filtered)?;
        Ok(())
    }
}

enum Backend {
    Systemd(SystemdRegistrar),
    Crontab(CrontabRegistrar),
}

impl Registrar for Backend {
    fn register(&self, spec: &ServiceSpec) -> Result<()> {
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
    // `\%` alone is not enough: cron pairs a backslash with the next character, so a
    // backslash in `s` right before it would leave the `%` unescaped. The closing quote
    // keeps them apart.
    format!("'{}'", s.replace('\'', r"'\''").replace('%', r"'\%'"))
}
