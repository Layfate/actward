//! Where AgentGate keeps its files.

use std::path::{Path, PathBuf};

/// Environment variable that overrides the AgentGate home directory.
/// Used by tests and by people who want the audit log somewhere else.
pub const HOME_ENV: &str = "AGENTGATE_HOME";

/// `$AGENTGATE_HOME`, or `~/.agentgate`.
pub fn agentgate_home() -> PathBuf {
    if let Some(dir) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    user_home().join(".agentgate")
}

pub fn user_home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn db_path() -> PathBuf {
    agentgate_home().join("audit.db")
}

pub fn token_path() -> PathBuf {
    agentgate_home().join("token")
}

pub fn user_policy_path() -> PathBuf {
    agentgate_home().join("policy.yaml")
}

/// Remembered approvals for a project live in the user's home, never in the
/// project, so a cloned repository cannot ship pre-approved calls.
pub fn grants_path(project_root: &Path) -> PathBuf {
    let key = normalize_path(&project_root.to_string_lossy());
    let hash = crate::pin::sha256_hex(key.to_lowercase().as_bytes());
    agentgate_home()
        .join("grants")
        .join(format!("{}.yaml", &hash[..16]))
}

/// The project root for `cwd`: the nearest ancestor containing an
/// `.agentgate` directory, or `cwd` itself when there is none. The walk stops
/// at the user's home directory.
pub fn project_root(cwd: &Path) -> PathBuf {
    let home = user_home();
    let mut dir = Some(cwd);
    while let Some(d) = dir {
        if d.join(".agentgate").is_dir() && d != home {
            return d.to_path_buf();
        }
        if d == home {
            break;
        }
        dir = d.parent();
    }
    cwd.to_path_buf()
}

pub fn project_policy_path(project_root: &Path) -> PathBuf {
    project_root.join(".agentgate").join("policy.yaml")
}

/// Forward slashes everywhere, so policy globs are written once for every OS.
pub fn normalize_path(s: &str) -> String {
    s.replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_backslashes() {
        assert_eq!(
            normalize_path(r"C:\Users\me\.ssh\id_rsa"),
            "C:/Users/me/.ssh/id_rsa"
        );
    }
}
