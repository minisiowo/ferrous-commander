//! Launches an installed LocalSend GUI with the selected local files.
//!
//! Verified against upstream `localsend/localsend` (`main`):
//! - `preInit` passes startup `args` to a running instance or handles them on launch;
//!   we never pass `--hidden`, so the window opens for the user to pick a recipient.
//! - `LoadSelectionFromArgsAction` accepts plain filesystem paths (not `file://` URIs)
//!   in a single invocation and skips arguments starting with `-`. Requiring absolute
//!   paths prevents leading-dash names from being dropped.
//! - Flathub manifest `org.localsend.localsend_app.yml` only grants
//!   `--filesystem=xdg-download`, so Flatpak launches use
//!   `flatpak run --file-forwarding org.localsend.localsend_app @@ <paths...> @@`.
//! - The Windows Inno installer places `localsend_app.exe` under `{autopf}\LocalSend`.

mod omarchy;

pub(crate) use omarchy::{Device, omarchy_devices, omarchy_send};

#[cfg(any(target_os = "linux", windows))]
use std::ffi::OsStr;
#[cfg(windows)]
use std::ffi::OsString;
use std::path::PathBuf;
#[cfg(any(target_os = "linux", windows))]
use std::path::Path;
#[cfg(any(target_os = "linux", windows))]
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
const FLATPAK_APP_ID: &str = "org.localsend.localsend_app";
#[cfg(target_os = "linux")]
const LINUX_NAMES: &[&str] = &["localsend", "localsend_app"];
#[cfg(target_os = "linux")]
const LINUX_CANDIDATES: &[&str] = &[
    "/usr/bin/localsend",
    "/usr/bin/localsend_app",
    "/usr/local/bin/localsend",
    "/usr/local/bin/localsend_app",
    "/opt/localsend/localsend_app",
    "/opt/localsend/localsend",
    "/usr/lib/localsend/localsend_app",
    "/usr/lib/localsend_app/localsend_app",
    "/snap/bin/localsend",
];

#[cfg(windows)]
const WINDOWS_NAMES: &[&str] = &["localsend_app.exe", "localsend.exe"];

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Install {
    Native(PathBuf),
    #[cfg(target_os = "linux")]
    Flatpak(PathBuf),
}

#[cfg(any(target_os = "linux", windows))]
impl Install {
    fn label(&self) -> String {
        match self {
            Self::Native(exe) => exe.display().to_string(),
            #[cfg(target_os = "linux")]
            Self::Flatpak(_) => format!("Flatpak {FLATPAK_APP_ID}"),
        }
    }
}

/// Launches LocalSend with all `paths` in one call without waiting for the app to exit.
pub(crate) fn send(paths: &[PathBuf]) -> Result<(), String> {
    #[cfg(any(target_os = "linux", windows))]
    {
        validate_paths(paths)?;
        let install = find_install()?;
        let mut command = build_command(&install, paths);
        spawn_detached(&mut command, &install)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = paths;
        Err("Sending with LocalSend is currently supported on Linux and Windows.".into())
    }
}

#[cfg(any(target_os = "linux", windows))]
fn validate_paths(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Select at least one file to send with LocalSend.".into());
    }
    for path in paths {
        if path.as_os_str().is_empty() {
            return Err("Cannot send an empty path with LocalSend.".into());
        }
        let name = crate::fsx::display_name(path);
        if !path.is_absolute() {
            return Err(format!(
                "Cannot send \"{name}\": LocalSend requires an absolute local file path."
            ));
        }
        let md = std::fs::metadata(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!("Cannot send \"{name}\": the file no longer exists.")
            }
            std::io::ErrorKind::InvalidInput => {
                format!("Cannot send \"{name}\": the path is invalid ({e}).")
            }
            _ => format!("Cannot send \"{name}\": {e}. Check that it is accessible and try again."),
        })?;
        if md.is_dir() {
            return Err(format!(
                "Cannot send \"{name}\": LocalSend only accepts local files, not folders."
            ));
        }
        if !md.is_file() {
            return Err(format!(
                "Cannot send \"{name}\": LocalSend only accepts local files."
            ));
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
fn build_command(install: &Install, paths: &[PathBuf]) -> Command {
    let mut command = match install {
        Install::Native(exe) => {
            let mut cmd = Command::new(exe);
            cmd.args(paths);
            cmd
        }
        #[cfg(target_os = "linux")]
        Install::Flatpak(flatpak) => {
            let mut cmd = Command::new(flatpak);
            cmd.args(["run", "--file-forwarding", FLATPAK_APP_ID, "@@"]);
            cmd.args(paths);
            cmd.arg("@@");
            cmd
        }
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Avoid flashing a console if a shim/launcher starts the GUI app.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(any(target_os = "linux", windows))]
fn spawn_detached(command: &mut Command, install: &Install) -> Result<(), String> {
    let child = command.spawn().map_err(|e| {
        format!(
            "Could not launch LocalSend ({}): {e}. Check that LocalSend is installed and can run.",
            install.label()
        )
    })?;
    #[cfg(target_os = "linux")]
    let _ = std::thread::Builder::new()
        .name("localsend-reap".into())
        .spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
    #[cfg(windows)]
    drop(child);
    Ok(())
}

#[cfg(target_os = "linux")]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|md| md.is_file() && md.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        && std::fs::metadata(path).is_ok_and(|md| md.is_file())
}

#[cfg(any(target_os = "linux", windows))]
fn find_executable(path_var: Option<&OsStr>, fixed: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    if let Some(value) = path_var {
        for dir in std::env::split_paths(value).filter(|d| d.is_absolute()) {
            for name in names {
                let candidate = dir.join(name);
                if is_executable(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    fixed
        .iter()
        .find(|path| path.is_absolute() && is_executable(path))
        .cloned()
}

#[cfg(target_os = "linux")]
fn flatpak_installed(flatpak: &Path) -> bool {
    Command::new(flatpak)
        .args(["info", FLATPAK_APP_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
fn find_install() -> Result<Install, String> {
    let path_var = std::env::var_os("PATH");
    let mut candidates: Vec<PathBuf> = LINUX_CANDIDATES.iter().map(PathBuf::from).collect();
    if let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        for name in LINUX_NAMES {
            candidates.push(home.join(".local/bin").join(name));
        }
    }
    if let Some(exe) = find_executable(path_var.as_deref(), &candidates, LINUX_NAMES) {
        return Ok(Install::Native(exe));
    }
    let flatpak_bins = [
        PathBuf::from("/usr/bin/flatpak"),
        PathBuf::from("/usr/local/bin/flatpak"),
    ];
    if let Some(cli) = find_executable(path_var.as_deref(), &flatpak_bins, &["flatpak"])
        && flatpak_installed(&cli)
    {
        return Ok(Install::Flatpak(cli));
    }
    Err(format!(
        "LocalSend is not installed. Install LocalSend (system package, Snap, or Flatpak {FLATPAK_APP_ID}) and try again."
    ))
}

#[cfg(windows)]
fn windows_candidates(get_env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |var: &str, suffix: &[&str]| {
        if let Some(mut dir) = get_env(var).map(PathBuf::from).filter(|p| p.is_absolute()) {
            for part in suffix {
                dir.push(part);
            }
            out.push(dir);
        }
    };
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        push(var, &["LocalSend", "localsend_app.exe"]);
    }
    push("LOCALAPPDATA", &["Programs", "LocalSend", "localsend_app.exe"]);
    push("SCOOP", &["apps", "localsend", "current", "localsend_app.exe"]);
    push("USERPROFILE", &["scoop", "apps", "localsend", "current", "localsend_app.exe"]);
    push("ProgramData", &["scoop", "apps", "localsend", "current", "localsend_app.exe"]);
    out
}

#[cfg(windows)]
fn find_install() -> Result<Install, String> {
    let path_var = std::env::var_os("PATH");
    let candidates = windows_candidates(|key| std::env::var_os(key));
    find_executable(path_var.as_deref(), &candidates, WINDOWS_NAMES)
        .map(Install::Native)
        .ok_or_else(|| {
            "LocalSend is not installed. Install LocalSend (for example from localsend.org or WinGet) or add localsend_app.exe to PATH, then try again.".into()
        })
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fc_localsend_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_absolute_regular_files_and_rejects_invalid_inputs() {
        let dir = test_dir("validate");
        let file = dir.join("-secret.txt");
        let spaced = dir.join("file with spaces.txt");
        let folder = dir.join("folder");
        std::fs::write(&file, "hi").unwrap();
        std::fs::write(&spaced, "hi").unwrap();
        std::fs::create_dir_all(&folder).unwrap();

        assert!(validate_paths(&[]).unwrap_err().contains("Select at least one"));
        assert!(validate_paths(&[PathBuf::new()]).unwrap_err().contains("empty path"));
        assert!(validate_paths(&[PathBuf::from("-secret.txt")]).unwrap_err().contains("absolute"));
        assert!(validate_paths(&[PathBuf::from("relative/file.txt")]).unwrap_err().contains("absolute"));
        assert!(validate_paths(&[dir.join("missing.txt")]).unwrap_err().contains("no longer exists"));
        assert!(validate_paths(&[folder]).unwrap_err().contains("not folders"));

        #[cfg(target_os = "linux")]
        let nul_path = {
            use std::os::unix::ffi::OsStrExt;
            dir.join(OsStr::from_bytes(b"bad\0name.txt"))
        };
        #[cfg(windows)]
        let nul_path = {
            use std::os::windows::ffi::OsStringExt;
            dir.join(OsString::from_wide(&[b'a' as u16, 0, b'b' as u16]))
        };
        assert!(validate_paths(&[nul_path]).unwrap_err().to_ascii_lowercase().contains("nul"));

        #[cfg(target_os = "linux")]
        assert!(
            validate_paths(&[PathBuf::from("/dev/null")])
                .unwrap_err()
                .contains("only accepts local files")
        );

        assert!(validate_paths(&[file, spaced]).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn build_command_passes_all_native_paths_in_one_call() {
        let paths = vec![
            PathBuf::from("/tmp/first file.txt"),
            PathBuf::from("/tmp/zażółć ' $() ;.txt"),
            PathBuf::from("/tmp/-leading-dash.txt"),
        ];
        let cmd = build_command(&Install::Native(PathBuf::from("/usr/bin/localsend")), &paths);
        assert_eq!(cmd.get_program(), "/usr/bin/localsend");
        let args: Vec<_> = cmd.get_args().map(PathBuf::from).collect();
        assert_eq!(args, paths);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_command_uses_flatpak_file_forwarding_markers() {
        let paths = vec![
            PathBuf::from("/home/user/Docs/a b.pdf"),
            PathBuf::from("/home/user/Docs/-c.txt"),
        ];
        let cmd = build_command(&Install::Flatpak(PathBuf::from("/usr/bin/flatpak")), &paths);
        assert_eq!(cmd.get_program(), "/usr/bin/flatpak");
        let args: Vec<std::ffi::OsString> = cmd.get_args().map(OsStr::to_os_string).collect();
        let expected: Vec<std::ffi::OsString> = vec![
            "run".into(),
            "--file-forwarding".into(),
            FLATPAK_APP_ID.into(),
            "@@".into(),
            paths[0].clone().into_os_string(),
            paths[1].clone().into_os_string(),
            "@@".into(),
        ];
        assert_eq!(args, expected);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_discovery_ignores_relative_path_cli_and_non_executable_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("linux_discover");
        let bin = dir.join("bin");
        let fallback = dir.join("fallback");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&fallback).unwrap();

        let cli = bin.join("localsend-cli");
        std::fs::write(&cli, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        let nonexec = bin.join("localsend");
        std::fs::write(&nonexec, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&nonexec, std::fs::Permissions::from_mode(0o644)).unwrap();

        std::fs::create_dir_all(bin.join("localsend_app")).unwrap();

        let good = fallback.join("localsend_app");
        std::fs::write(&good, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o755)).unwrap();

        let rel_path = std::env::join_paths([OsStr::new(""), OsStr::new("."), OsStr::new("./bin")]).unwrap();
        assert_eq!(
            find_executable(Some(&rel_path), &[PathBuf::from("./localsend")], LINUX_NAMES),
            None
        );
        assert_eq!(find_executable(Some(bin.as_os_str()), &[], LINUX_NAMES), None);
        assert_eq!(
            find_executable(Some(bin.as_os_str()), &[good.clone()], LINUX_NAMES),
            Some(good)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn flatpak_info_check_respects_exit_status() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("flatpak_info");
        let ok_stub = dir.join("flatpak_ok");
        let fail_stub = dir.join("flatpak_fail");
        std::fs::write(
            &ok_stub,
            format!("#!/bin/sh\ntest \"$1\" = info && test \"$2\" = {FLATPAK_APP_ID}\n"),
        )
        .unwrap();
        std::fs::write(&fail_stub, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&ok_stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&fail_stub, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(flatpak_installed(&ok_stub));
        assert!(!flatpak_installed(&fail_stub));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawns_stub_with_exact_argv() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("spawn_stub");
        let stub = dir.join("stub_localsend");
        let out = dir.join("argv.bin");
        let done = dir.join("done");
        std::fs::write(
            &stub,
            format!("#!/bin/sh\nprintf '%s\\0' \"$@\" > \"{}\"\n: > \"{}\"\n", out.display(), done.display()),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

        let f1 = dir.join("zażółć ' $() ; file.txt");
        let f2 = dir.join("-dash.txt");
        std::fs::write(&f1, "1").unwrap();
        std::fs::write(&f2, "2").unwrap();
        let paths = vec![f1.clone(), f2.clone()];
        validate_paths(&paths).unwrap();

        let install = Install::Native(stub);
        let mut cmd = build_command(&install, &paths);
        spawn_detached(&mut cmd, &install).unwrap();

        for _ in 0..500 {
            if done.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(done.exists(), "stub process did not complete");
        let bytes = std::fs::read(&out).unwrap();
        let mut received: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
        if received.last() == Some(&[].as_slice()) {
            received.pop();
        }
        assert_eq!(received, vec![f1.as_os_str().as_bytes(), f2.as_os_str().as_bytes()]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_checks_exe_only_ignores_relative_path_and_finds_standard_locations() {
        let dir = test_dir("win_discover");
        let bin = dir.join("bin");
        let pf = dir.join("Program Files");
        let ls = pf.join("LocalSend");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&ls).unwrap();

        // Batch shim must be ignored.
        std::fs::write(bin.join("localsend_app.cmd"), "@echo off\n").unwrap();
        let exe = ls.join("localsend_app.exe");
        std::fs::write(&exe, b"stub").unwrap();

        let rel_path = std::env::join_paths([OsStr::new(""), OsStr::new("."), OsStr::new("./bin")]).unwrap();
        assert_eq!(
            find_executable(Some(&rel_path), &[PathBuf::from("./localsend_app.exe")], WINDOWS_NAMES),
            None
        );

        let candidates = windows_candidates(|key| match key {
            "ProgramFiles" => Some(pf.clone().into_os_string()),
            "LOCALAPPDATA" => Some(OsString::from("relative\\local")),
            _ => None,
        });
        assert_eq!(candidates, vec![exe.clone()]);
        assert_eq!(find_executable(Some(bin.as_os_str()), &candidates, WINDOWS_NAMES), Some(exe));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
