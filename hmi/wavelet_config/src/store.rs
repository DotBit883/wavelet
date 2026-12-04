//! Reading and writing one TOML file.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

pub fn config_dir() -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os("WAVELET_CONFIG_DIR") {
        return Some(folder.into());
    }
    directories::ProjectDirs::from("", "", "wavelet").map(|dirs| dirs.config_dir().to_owned())
}

/// Reads `name` (e.g. "settings.toml"); `None` when it is missing or unreadable.
pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    load_from(&config_dir()?.join(name))
}

/// Replaces `name` with `value`.
pub fn save<T: Serialize>(name: &str, value: &T) -> io::Result<()> {
    let folder = config_dir().ok_or_else(|| io::Error::other("no home folder"))?;
    save_to(&folder.join(name), value)
}

pub fn remove(name: &str) {
    if let Some(folder) = config_dir() {
        let _ = std::fs::remove_file(folder.join(name));
    }
}

fn load_from<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    match toml::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            // Keep the broken file: the next save would otherwise overwrite it.
            let aside = path.with_extension("toml.bad");
            tracing::warn!("{} is not valid ({error}); moved to {}", path.display(), aside.display());
            let _ = std::fs::rename(path, aside);
            None
        }
    }
}

fn save_to<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let text = toml::to_string_pretty(value).map_err(io::Error::other)?;
    let folder = path.parent().ok_or_else(|| io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(folder)?;

    // In the same folder, so the rename cannot cross file systems.
    // (Temporary files are created readable by their owner only.)
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn saves_and_loads_privately() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("deeper/settings.toml");
        let settings = Settings { brightness: 0.4, clock_24h: true, ..Settings::default() };

        save_to(&path, &settings).unwrap();
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from::<Settings>(&path), Some(settings));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_broken_file_is_set_aside_and_missing_fields_get_defaults() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.toml");

        std::fs::write(&path, "brightness = \"lots").unwrap();
        assert_eq!(load_from::<Settings>(&path), None);
        assert!(folder.path().join("settings.toml.bad").exists());

        std::fs::write(&path, "brightness = 0.5").unwrap();
        let loaded: Settings = load_from(&path).unwrap();
        assert_eq!((loaded.brightness, loaded.screensaver_minutes), (0.5, 5));
    }
}
