//! Product naming shared by every crate: the StackSpirit brand, home variable and config file.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Product display name.
pub const PRODUCT_NAME: &str = "StackSpirit";
/// One-line product description used by `--help` and the MCP server info.
pub const PRODUCT_DESCRIPTION: &str = "StackSpirit: a local supervisor for AI coding agents";
/// Home environment variable.
pub const HOME_ENV: &str = "STACKSPIRIT_HOME";
/// Project config file name.
pub const PROJECT_CONFIG_FILE: &str = "stackspirit.toml";

/// Resolves the home override from the environment: `STACKSPIRIT_HOME`.
///
/// An empty value counts as unset.
pub fn home_override_from_env() -> Option<PathBuf> {
    home_override(|name| std::env::var_os(name))
}

/// Same as [`home_override_from_env`] with an injectable variable lookup.
pub fn home_override(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    get(HOME_ENV).filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Returns the project config path for a checkout: `<root>/stackspirit.toml`. Never writes.
pub fn project_config_path(root: &Path) -> PathBuf {
    root.join(PROJECT_CONFIG_FILE)
}

/// Returns true when `root` holds the project config file.
pub fn has_project_config(root: &Path) -> bool {
    root.join(PROJECT_CONFIG_FILE).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn home_override_reads_stackspirit_home_and_ignores_empty() {
        assert_eq!(
            home_override(lookup(&[("STACKSPIRIT_HOME", "/new")])),
            Some(PathBuf::from("/new"))
        );
        assert_eq!(home_override(lookup(&[("STACKSPIRIT_HOME", "")])), None);
        assert_eq!(home_override(lookup(&[])), None);
    }

    #[test]
    fn config_discovery_uses_stackspirit_toml() {
        let dir = std::env::temp_dir().join(format!("stackspirit-brand-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        assert!(!has_project_config(&dir));
        assert_eq!(project_config_path(&dir), dir.join("stackspirit.toml"));
        std::fs::write(dir.join("stackspirit.toml"), "").expect("write");
        assert!(has_project_config(&dir));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
