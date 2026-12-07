//! Installing a downloaded update in place, so the user only has to restart.
//!
//! macOS: the new `.app` is copied out of the downloaded DMG next to the
//! running one ("staged") right after the download. Restarting (or quitting)
//! swaps the two bundles with renames on the same volume, then relaunches.
//!
//! Windows: the NSIS installer runs silently (`/S`) once the app quits; with
//! `/R` it starts the new version when it's done. It installs per user, so no
//! administrator prompt.
//!
//! When neither works (e.g. the app sits in a folder the user can't write to)
//! the caller falls back to opening the installer for the user.

use std::path::Path;

/// Get the downloaded installer ready to apply without the user.
pub fn prepare(installer: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return mac::stage(installer);
    #[cfg(windows)]
    return windows::check(installer);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = installer;
        Err("Automatic installation isn't supported on this platform.".into())
    }
}

/// Install the prepared update. With `relaunch`, the new version starts once
/// this process has exited; the caller must exit right after this returns.
pub fn apply(installer: &Path, relaunch: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = installer;
        let bundle = mac::swap()?;
        if relaunch {
            mac::relaunch_after_exit(&bundle)?;
        }
        Ok(())
    }
    #[cfg(windows)]
    return windows::run_installer(installer, relaunch);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (installer, relaunch);
        Err("Automatic installation isn't supported on this platform.".into())
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// The running `.app` bundle.
    fn current_bundle() -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        exe.ancestors()
            .find(|p| p.extension().is_some_and(|e| e == "app"))
            .map(Path::to_path_buf)
            .ok_or_else(|| "Not running from an app bundle.".to_string())
    }

    /// A hidden sibling of the bundle (same volume, so renames are atomic).
    fn sibling(bundle: &Path, suffix: &str) -> PathBuf {
        let name = bundle.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        bundle.with_file_name(format!(".{name}.{suffix}"))
    }

    fn run(cmd: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
        let out = Command::new(cmd).args(args).output().map_err(|e| format!("Couldn't run {cmd}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            // hdiutil explains itself on stderr, after any deprecation warnings.
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = err.lines().filter(|l| !l.contains("deprecated")).collect::<Vec<_>>().join(" ");
            Err(format!("{cmd} failed: {}", msg.trim()))
        }
    }

    fn bundle_id(app: &Path) -> Option<String> {
        let plist = app.join("Contents/Info.plist");
        let out = Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleIdentifier"])
            .arg(plist)
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// The Apple team that signed `app`, if it has a valid Developer ID signature.
    fn team_id(app: &Path) -> Option<String> {
        let ok = Command::new("codesign").args(["--verify", "--deep", "--strict"]).arg(app).status().ok()?;
        if !ok.success() {
            return None;
        }
        let out = Command::new("codesign").arg("-dv").arg(app).output().ok()?;
        String::from_utf8_lossy(&out.stderr)
            .lines()
            .find_map(|l| l.strip_prefix("TeamIdentifier="))
            .map(str::to_string)
            .filter(|t| t != "not set")
    }

    /// The new bundle must be the same app, signed by the same developer
    /// (when this build is signed at all).
    fn verify(current: &Path, staged: &Path) -> Result<(), String> {
        if bundle_id(current) != bundle_id(staged) {
            return Err("The downloaded update isn't Copilot Pacer.".into());
        }
        if let Some(team) = team_id(current) {
            if team_id(staged).as_deref() != Some(team.as_str()) {
                return Err("The downloaded update isn't signed by the same developer.".into());
            }
        }
        Ok(())
    }

    pub fn stage(dmg: &Path) -> Result<(), String> {
        stage_bundle(&current_bundle()?, dmg)
    }

    /// Copy the app out of `dmg` next to `bundle`, as its staged update.
    pub fn stage_bundle(bundle: &Path, dmg: &Path) -> Result<(), String> {
        let bundle = bundle.to_path_buf();
        if bundle.to_string_lossy().contains("/AppTranslocation/") {
            return Err("Copilot Pacer is running from a temporary location; move it to Applications.".into());
        }
        let parent = bundle.parent().ok_or("App bundle has no parent folder.")?;
        let probe = parent.join(format!(".copilot-pacer-write-test-{}", std::process::id()));
        std::fs::write(&probe, b"").map_err(|_| format!("Can't write to {}.", parent.display()))?;
        let _ = std::fs::remove_file(&probe);

        // A fresh mount point per call: two mounts on one folder stack up and
        // then can't be detached.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mount = std::env::temp_dir().join(format!("copilot-pacer-update-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&mount).map_err(|e| e.to_string())?;
        let attached = run(
            "hdiutil",
            &[
                "attach".as_ref(),
                "-nobrowse".as_ref(),
                "-readonly".as_ref(),
                "-noautoopen".as_ref(),
                "-mountpoint".as_ref(),
                mount.as_os_str(),
                dmg.as_os_str(),
            ],
        );
        if let Err(e) = attached {
            let _ = std::fs::remove_dir(&mount);
            return Err(e);
        }
        let staged = sibling(&bundle, "update");
        let result = (|| {
            let app = std::fs::read_dir(&mount)
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "app"))
                .ok_or("No app found in the downloaded disk image.")?;
            if staged.exists() {
                std::fs::remove_dir_all(&staged).map_err(|e| e.to_string())?;
            }
            run("ditto", &[app.as_os_str(), staged.as_os_str()])?;
            verify(&bundle, &staged)
        })();
        let _ = Command::new("hdiutil").args(["detach", "-quiet", "-force"]).arg(&mount).status();
        let _ = std::fs::remove_dir(&mount);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        result
    }

    /// Put the staged bundle where the running one is. Returns its path.
    pub fn swap() -> Result<PathBuf, String> {
        swap_bundle(&current_bundle()?)
    }

    /// Replace `bundle` with its staged update.
    pub fn swap_bundle(bundle: &Path) -> Result<PathBuf, String> {
        let bundle = bundle.to_path_buf();
        let staged = sibling(&bundle, "update");
        if !staged.is_dir() {
            return Err("The update isn't ready anymore. Check for updates again.".into());
        }
        let old = sibling(&bundle, "old");
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(&bundle, &old).map_err(|e| format!("Couldn't replace the app: {e}"))?;
        if let Err(e) = std::fs::rename(&staged, &bundle) {
            let _ = std::fs::rename(&old, &bundle);
            return Err(format!("Couldn't replace the app: {e}"));
        }
        // The running process keeps its open files; the old bundle can go.
        let _ = std::fs::remove_dir_all(&old);
        Ok(bundle)
    }

    /// Open `bundle` once this process has exited (single-instance would
    /// otherwise hand the launch back to us).
    pub fn relaunch_after_exit(bundle: &Path) -> Result<(), String> {
        Command::new("/bin/sh")
            .args(["-c", "while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$2\""])
            .arg("sh")
            .arg(std::process::id().to_string())
            .arg(bundle)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't restart: {e}"))
    }
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    pub fn check(installer: &Path) -> Result<(), String> {
        let is_exe = installer.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        if is_exe {
            Ok(())
        } else {
            Err("Only the setup .exe can be installed automatically.".into())
        }
    }

    pub fn run_installer(installer: &Path, relaunch: bool) -> Result<(), String> {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        let mut cmd = Command::new(installer);
        cmd.arg("/S");
        if relaunch {
            cmd.arg("/R");
        }
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Couldn't start the installer: {e}"))
    }
}

/// Runs the macOS steps on a real build. Needs a release DMG and its app:
///   COPILOT_PACER_TEST_DMG=… COPILOT_PACER_TEST_APP=… cargo test -- --ignored
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::mac;
    use std::process::Command;

    #[test]
    #[ignore]
    fn stages_and_swaps_a_real_dmg() {
        let dmg = std::env::var("COPILOT_PACER_TEST_DMG").expect("COPILOT_PACER_TEST_DMG");
        let app = std::env::var("COPILOT_PACER_TEST_APP").expect("COPILOT_PACER_TEST_APP");
        let dir = std::env::temp_dir().join(format!("copilot-pacer-swap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The "installed" app, marked so we can tell it was replaced.
        let installed = dir.join("Copilot Pacer.app");
        assert!(Command::new("ditto").arg(&app).arg(&installed).status().unwrap().success());
        std::fs::write(installed.join("Contents/old-version-marker"), b"").unwrap();

        mac::stage_bundle(&installed, dmg.as_ref()).expect("stage");
        let staged = dir.join(".Copilot Pacer.app.update");
        assert!(staged.join("Contents/Info.plist").is_file());
        assert!(!staged.join("Contents/old-version-marker").exists());

        let swapped = mac::swap_bundle(&installed).expect("swap");
        assert_eq!(swapped, installed);
        assert!(installed.join("Contents/MacOS").is_dir());
        assert!(!installed.join("Contents/old-version-marker").exists(), "app was not replaced");
        assert!(!staged.exists());
        assert!(!dir.join(".Copilot Pacer.app.old").exists());
        // Exactly the app from the DMG (whose app is `app`), byte for byte.
        assert!(Command::new("diff").arg("-rq").arg(&app).arg(&installed).status().unwrap().success());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore]
    fn refuses_a_different_app() {
        let dmg = std::env::var("COPILOT_PACER_TEST_DMG").expect("COPILOT_PACER_TEST_DMG");
        let app = std::env::var("COPILOT_PACER_TEST_APP").expect("COPILOT_PACER_TEST_APP");
        let dir = std::env::temp_dir().join(format!("copilot-pacer-id-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Another app installed (same files, different bundle id): the DMG's app isn't it.
        let installed = dir.join("Other.app");
        assert!(Command::new("ditto").arg(&app).arg(&installed).status().unwrap().success());
        assert!(Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Set :CFBundleIdentifier com.example.other"])
            .arg(installed.join("Contents/Info.plist"))
            .status()
            .unwrap()
            .success());
        let err = mac::stage_bundle(&installed, dmg.as_ref()).unwrap_err();
        assert!(err.contains("isn't Copilot Pacer"), "{err}");
        assert!(!dir.join(".Other.app.update").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
