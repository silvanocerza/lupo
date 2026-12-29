//! OS-aware filesystem locations for Lupo.
//!
//! Each directory is resolved as follows:
//!
//! 1. If the matching XDG environment variable (`XDG_CONFIG_HOME`,
//!    `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`) holds an absolute
//!    path, it is used. This applies on every platform, so users can override
//!    the location even where XDG is not the native convention.
//! 2. Otherwise the platform standard is used:
//!    - macOS: `~/Library/Application Support` (config/data) and
//!      `~/Library/Caches` (cache).
//!    - Windows: `%APPDATA%` (config/data) and `%LOCALAPPDATA%` (cache/state).
//!    - Unix: `~/.config`, `~/.local/share`, `~/.cache`, `~/.local/state`.
//!
//! A single `lupo` component is appended to the chosen base directory.

use std::path::{Path, PathBuf};

/// Resolved Lupo directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Settings, plugin manifests, and keybindings.
    pub config_dir: PathBuf,
    /// Sessions database and installed plugins/packages.
    pub data_dir: PathBuf,
    /// Model catalogs and downloads.
    pub cache_dir: PathBuf,
    /// Logs, locks, and the trust store.
    pub state_dir: PathBuf,
}

impl Paths {
    /// Discover the directories from the environment.
    pub fn discover() -> Self {
        let home = home_dir();
        let roaming = std::env::var_os("APPDATA").map(PathBuf::from);
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let defaults = base_dirs(Os::current(), &home, roaming.as_deref(), local.as_deref());

        Self {
            config_dir: xdg_dir("XDG_CONFIG_HOME", defaults.config),
            data_dir: xdg_dir("XDG_DATA_HOME", defaults.data),
            cache_dir: xdg_dir("XDG_CACHE_HOME", defaults.cache),
            state_dir: xdg_dir("XDG_STATE_HOME", defaults.state),
        }
    }

    /// Build from explicit roots. Useful for tests and for embedding.
    pub fn with_roots(
        config_dir: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        cache_dir: impl Into<PathBuf>,
        state_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            config_dir: config_dir.into(),
            data_dir: data_dir.into(),
            cache_dir: cache_dir.into(),
            state_dir: state_dir.into(),
        }
    }

    /// User-level `settings.toml`.
    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    /// A project's `.lupo/settings.toml`.
    pub fn project_settings_file(project_root: &Path) -> PathBuf {
        project_root.join(".lupo").join("settings.toml")
    }

    /// SQLite sessions database.
    pub fn sessions_db(&self) -> PathBuf {
        self.data_dir.join("sessions.db")
    }

    /// Directory holding installed plugins and packages.
    pub fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    /// Project trust store.
    pub fn trust_file(&self) -> PathBuf {
        self.state_dir.join("trust.toml")
    }

    /// Claude Code's configuration directory (`~/.claude`), for
    /// `builtin:claude-compat`.
    pub fn claude_dir(&self) -> PathBuf {
        home_dir().join(".claude")
    }

    /// Log file for non-interactive logging.
    pub fn log_file(&self) -> PathBuf {
        self.state_dir.join("lupo.log")
    }
}

/// The application directory name appended to each base directory.
const APP_DIR: &str = "lupo";

/// The default base directories, before XDG overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BaseDirs {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    state: PathBuf,
}

/// A supported operating-system convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Os {
    Macos,
    Windows,
    Unix,
}

impl Os {
    fn current() -> Self {
        if cfg!(target_os = "macos") {
            Os::Macos
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Unix
        }
    }
}

fn base_dirs(os: Os, home: &Path, roaming: Option<&Path>, local: Option<&Path>) -> BaseDirs {
    match os {
        Os::Macos => BaseDirs {
            config: home.join("Library/Application Support").join(APP_DIR),
            data: home.join("Library/Application Support").join(APP_DIR),
            cache: home.join("Library/Caches").join(APP_DIR),
            state: home.join("Library/Application Support").join(APP_DIR),
        },
        Os::Windows => {
            let roaming = roaming
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.join("AppData/Roaming"));
            let local = local
                .map(Path::to_path_buf)
                .unwrap_or_else(|| home.join("AppData/Local"));
            BaseDirs {
                config: roaming.join(APP_DIR),
                data: roaming.join(APP_DIR),
                cache: local.join(APP_DIR),
                state: local.join(APP_DIR),
            }
        }
        Os::Unix => BaseDirs {
            config: home.join(".config").join(APP_DIR),
            data: home.join(".local/share").join(APP_DIR),
            cache: home.join(".cache").join(APP_DIR),
            state: home.join(".local/state").join(APP_DIR),
        },
    }
}

/// Use an XDG override when set, appending the application directory.
fn xdg_dir(var: &str, default: PathBuf) -> PathBuf {
    absolute_env(var).map_or(default, |base| base.join(APP_DIR))
}

/// Read an environment variable as a path, ignoring empty or relative values as
/// the XDG spec requires.
fn absolute_env(var: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os(var)?);
    if path.as_os_str().is_empty() || !path.is_absolute() {
        None
    } else {
        Some(path)
    }
}

/// The user's home directory, from `HOME` (`USERPROFILE` on Windows).
pub fn home_dir() -> PathBuf {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";

    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Render `path` with the home directory shortened to `~`.
///
/// `/Users/you/work` becomes `~/work`; a path outside the home directory is
/// left as-is. Used for the status bar.
pub fn abbreviate_home(path: &Path) -> String {
    let home = home_dir();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviates_the_home_directory() {
        let home = home_dir();
        assert_eq!(abbreviate_home(&home), "~");
        assert_eq!(abbreviate_home(&home.join("work/lupo")), "~/work/lupo");
        // A path that merely shares a prefix is not shortened.
        assert_eq!(
            abbreviate_home(Path::new("/definitely/not/home")),
            "/definitely/not/home"
        );
    }

    #[test]
    fn with_roots_maps_accessors() {
        let paths = Paths::with_roots("/c", "/d", "/ca", "/s");
        assert_eq!(paths.settings_file(), Path::new("/c/settings.toml"));
        assert_eq!(paths.sessions_db(), Path::new("/d/sessions.db"));
        assert_eq!(paths.plugins_dir(), Path::new("/d/plugins"));
        assert_eq!(paths.trust_file(), Path::new("/s/trust.toml"));
        assert_eq!(paths.log_file(), Path::new("/s/lupo.log"));
    }

    #[test]
    fn project_settings_path() {
        assert_eq!(
            Paths::project_settings_file(Path::new("/repo")),
            Path::new("/repo/.lupo/settings.toml")
        );
    }

    #[test]
    fn unix_uses_xdg_defaults() {
        let dirs = base_dirs(Os::Unix, Path::new("/home/u"), None, None);
        assert_eq!(dirs.config, Path::new("/home/u/.config/lupo"));
        assert_eq!(dirs.data, Path::new("/home/u/.local/share/lupo"));
        assert_eq!(dirs.cache, Path::new("/home/u/.cache/lupo"));
        assert_eq!(dirs.state, Path::new("/home/u/.local/state/lupo"));
    }

    #[test]
    fn macos_uses_library() {
        let dirs = base_dirs(Os::Macos, Path::new("/Users/u"), None, None);
        assert_eq!(
            dirs.config,
            Path::new("/Users/u/Library/Application Support/lupo")
        );
        assert_eq!(
            dirs.data,
            Path::new("/Users/u/Library/Application Support/lupo")
        );
        assert_eq!(dirs.cache, Path::new("/Users/u/Library/Caches/lupo"));
    }

    #[test]
    fn windows_uses_appdata() {
        let home = Path::new(r"C:\Users\u");
        let roaming = home.join("AppData/Roaming");
        let local = home.join("AppData/Local");
        let dirs = base_dirs(Os::Windows, home, Some(&roaming), Some(&local));
        assert_eq!(dirs.config, roaming.join("lupo"));
        assert_eq!(dirs.data, roaming.join("lupo"));
        assert_eq!(dirs.cache, local.join("lupo"));
        assert_eq!(dirs.state, local.join("lupo"));
    }

    #[test]
    fn discover_appends_app_dir() {
        let paths = Paths::discover();
        for dir in [
            &paths.config_dir,
            &paths.data_dir,
            &paths.cache_dir,
            &paths.state_dir,
        ] {
            assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("lupo"));
        }
    }
}
