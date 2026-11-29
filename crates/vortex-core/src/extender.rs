//! Making Steam start a game through its script extender.
//!
//! Steam starts the game's launcher, such as `SkyrimLauncher.exe`. A script
//! extender only works when its own loader, `skse_loader.exe`, starts the
//! game. On Windows that is a shortcut. Under Steam on Linux it would be a
//! launch option, which lives in a file Steam only reads while it is closed.
//!
//! So the launcher is swapped instead: the game's launcher is kept beside
//! itself as `<name>.vortex_backup`, and the loader takes its name. Steam
//! starts what it always starts and gets the extender. When the extender is
//! turned off or removed, the launcher comes back.
//!
//! The price is that the game's launcher no longer opens, and with it the
//! screen where display settings are picked. The shell says so.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::deploy::{self, ModError};

const BACKUP_SUFFIX: &str = ".vortex_backup";

/// What happened to the launcher, for the shell to tell the player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LauncherChange {
    /// Steam already starts the extender. Nothing was touched.
    AlreadyExtender,
    /// The launcher was set aside and the extender's loader put in its place.
    NowExtender,
    /// The extender is gone, so the game's own launcher was put back.
    Restored,
    /// Nothing to do: no extender installed and nothing of ours in place.
    Untouched,
}

#[derive(Debug, Clone, Serialize)]
pub struct LauncherReport {
    pub change: LauncherChange,
    pub launcher: PathBuf,
    /// Whether Steam now starts the game through the extender.
    pub starts_extender: bool,
}

fn backup_of(launcher: &Path) -> PathBuf {
    let mut name = launcher.file_name().unwrap_or_default().to_os_string();
    name.push(BACKUP_SUFFIX);
    launcher.with_file_name(name)
}

fn same_contents(left: &Path, right: &Path) -> bool {
    match (fs::metadata(left), fs::metadata(right)) {
        (Ok(a), Ok(b)) if a.len() == b.len() => {}
        _ => return false,
    }
    matches!((fs::read(left), fs::read(right)), (Ok(a), Ok(b)) if a == b)
}

/// Bring the launcher in line with whether the extender's loader is installed.
///
/// `loader` and `launcher` are file names in the game folder, matched without
/// regard to letter case.
pub fn sync_launcher(
    install: &Path,
    loader: &str,
    launcher: &str,
) -> Result<LauncherReport, ModError> {
    let loader_path = deploy::resolve_case(install, Path::new(loader)).filter(|path| path.is_file());
    let launcher_path = deploy::resolve_case(install, Path::new(launcher))
        .unwrap_or_else(|| install.join(launcher));
    let backup = backup_of(&launcher_path);
    let has_backup = fs::symlink_metadata(&backup).is_ok();
    let report = |change: LauncherChange, starts_extender: bool| LauncherReport {
        change,
        launcher: launcher_path.clone(),
        starts_extender,
    };

    let Some(loader_path) = loader_path else {
        // No extender. Put the game's launcher back if we had moved it.
        if has_backup {
            if fs::symlink_metadata(&launcher_path).is_ok() {
                fs::remove_file(&launcher_path)?;
            }
            fs::rename(&backup, &launcher_path)?;
            return Ok(report(LauncherChange::Restored, false));
        }
        return Ok(report(LauncherChange::Untouched, false));
    };

    if !launcher_path.is_file() {
        // A game without the launcher we expect. Leave it be.
        return Ok(report(LauncherChange::Untouched, false));
    }
    if same_contents(&launcher_path, &loader_path) {
        return Ok(report(LauncherChange::AlreadyExtender, true));
    }
    // The launcher on disk is the game's own. If a backup is there too, Steam
    // has repaired the game since the last swap and that backup is out of date.
    if has_backup {
        fs::remove_file(&backup)?;
    }
    fs::rename(&launcher_path, &backup)?;
    if fs::hard_link(&loader_path, &launcher_path).is_err() {
        if let Err(err) = fs::copy(&loader_path, &launcher_path) {
            // Never leave the game without a launcher.
            let _ = fs::rename(&backup, &launcher_path);
            return Err(err.into());
        }
    }
    Ok(report(LauncherChange::NowExtender, true))
}

/// Whether the launcher currently in the game folder is the extender's loader.
pub fn launcher_is_extender(install: &Path, loader: &str, launcher: &str) -> bool {
    match (
        deploy::resolve_case(install, Path::new(loader)),
        deploy::resolve_case(install, Path::new(launcher)),
    ) {
        (Some(loader), Some(launcher)) => same_contents(&launcher, &loader),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_is_swapped_and_comes_back() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path();
        fs::write(game.join("SkyrimLauncher.exe"), b"the game's launcher").unwrap();

        // No extender yet: nothing is touched.
        let report = sync_launcher(game, "skse_loader.exe", "SkyrimLauncher.exe").unwrap();
        assert_eq!(report.change, LauncherChange::Untouched);

        fs::write(game.join("skse_loader.exe"), b"the extender's loader").unwrap();
        let report = sync_launcher(game, "skse_loader.exe", "skyrimlauncher.exe").unwrap();
        assert_eq!(report.change, LauncherChange::NowExtender);
        assert!(report.starts_extender);
        assert_eq!(
            fs::read(game.join("SkyrimLauncher.exe")).unwrap(),
            b"the extender's loader"
        );
        assert_eq!(
            fs::read(game.join("SkyrimLauncher.exe.vortex_backup")).unwrap(),
            b"the game's launcher"
        );
        assert!(launcher_is_extender(game, "skse_loader.exe", "SkyrimLauncher.exe"));

        // A second pass leaves it alone.
        let report = sync_launcher(game, "skse_loader.exe", "SkyrimLauncher.exe").unwrap();
        assert_eq!(report.change, LauncherChange::AlreadyExtender);

        // Steam repairs the game: its launcher is back, our backup is stale.
        fs::remove_file(game.join("SkyrimLauncher.exe")).unwrap();
        fs::write(game.join("SkyrimLauncher.exe"), b"the game's launcher, repaired").unwrap();
        let report = sync_launcher(game, "skse_loader.exe", "SkyrimLauncher.exe").unwrap();
        assert_eq!(report.change, LauncherChange::NowExtender);
        assert_eq!(
            fs::read(game.join("SkyrimLauncher.exe.vortex_backup")).unwrap(),
            b"the game's launcher, repaired"
        );

        // The extender is removed: the launcher comes back and the backup goes.
        fs::remove_file(game.join("skse_loader.exe")).unwrap();
        let report = sync_launcher(game, "skse_loader.exe", "SkyrimLauncher.exe").unwrap();
        assert_eq!(report.change, LauncherChange::Restored);
        assert_eq!(
            fs::read(game.join("SkyrimLauncher.exe")).unwrap(),
            b"the game's launcher, repaired"
        );
        assert!(!game.join("SkyrimLauncher.exe.vortex_backup").exists());
    }
}
