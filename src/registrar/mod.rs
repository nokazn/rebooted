use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::error::Result;

pub struct ServiceSpec {
    pub label: String,
    /// rebooted バイナリの絶対パス
    pub program: PathBuf,
    /// `--internal-exec <label> -- <cmd> [args...]` 形式の引数列
    pub args: Vec<String>,
}

pub trait Registrar {
    /// Returns the earlier registration with the same label, for `restore`.
    fn register(&self, spec: &ServiceSpec) -> Result<Option<Vec<u8>>>;
    fn unregister(&self, label: &str) -> Result<()>;
    /// Puts back what `register` returned in place of the current registration.
    fn restore(&self, label: &str, earlier: &[u8]) -> Result<()>;
}

fn read_if_exists(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub fn new_registrar() -> Box<dyn Registrar> {
    Box::new(macos::LaunchAgentRegistrar)
}

#[cfg(target_os = "linux")]
pub fn new_registrar() -> Box<dyn Registrar> {
    linux::new_registrar()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn new_registrar() -> Box<dyn Registrar> {
    compile_error!("サポートされていないOS: macOS または Linux が必要です")
}
