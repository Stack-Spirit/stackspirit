//! Error type for starting and serving the daemon.

use stackspirit_store::StoreError;

/// A failure while selecting a project, binding the listener or serving requests.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// The caller's arguments or the selected project are unusable.
    #[error("{0}")]
    Config(String),
    /// The home database could not be read.
    ///
    /// The display text is deliberately generic: a store error can contain a home path.
    #[error("could not read the StackSpirit home")]
    Store(#[source] StoreError),
    /// A filesystem or network operation failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The HTTP listener failed.
    #[error("server: {0}")]
    Serve(std::io::Error),
}

impl DaemonError {
    /// Maps a store open/read failure onto a safe, path-free explanation.
    pub(crate) fn from_store(err: StoreError) -> Self {
        match err {
            StoreError::NotFound { what: "database", .. } => {
                Self::Config("StackSpirit home is not initialised; run `stackspirit init`".to_owned())
            }
            StoreError::NotFound {
                what: "project database",
                ..
            } => Self::Config("the project database is missing; run `stackspirit init`".to_owned()),
            StoreError::NotFound { .. } => {
                Self::Config("the project is not registered; run `stackspirit project ls`".to_owned())
            }
            StoreError::MigrationRequired => {
                Self::Config("the StackSpirit home needs `stackspirit migrate`".to_owned())
            }
            StoreError::SchemaTooNew { found, supported } => Self::Config(format!(
                "the StackSpirit database schema {found} is newer than this binary supports ({supported})"
            )),
            StoreError::NoHome => Self::Config("set STACKSPIRIT_HOME or HOME, or pass --home".to_owned()),
            other => Self::Store(other),
        }
    }
}
