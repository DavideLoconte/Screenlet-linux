//! What Screenlet keeps in `~/.config/screenlet`: its TLS identity, the paired
//! tablets and the window's settings.

pub mod identity;
pub mod paired;
pub mod settings;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub fn dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));

    base.join("screenlet")
}

/// Written whole or not at all, readable by the user alone: it holds the private key.
fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::create_dir_all(path.parent().unwrap())?;

    let part = path.with_extension("part");
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&part)?.write_all(contents)?;

    std::fs::rename(part, path)
}

pub fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).ok().filter(|s| !s.is_empty())
        .unwrap_or_else(|| "a PC".into())
}
