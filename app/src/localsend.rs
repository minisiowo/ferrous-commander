//! Launches an installed LocalSend GUI with the selected local files or folders.
//!
//! Verified against upstream `localsend/localsend` (`main`):
//! - `preInit` passes startup `args` to a running instance or handles them on launch;
//!   we never pass `--hidden`, so the window opens for the user to pick a recipient.
//! - `LoadSelectionFromArgsAction` accepts plain filesystem paths (files and folders,
//!   not `file://` URIs) in a single invocation and skips arguments starting with `-`.
//!   Requiring absolute paths prevents leading-dash names from being dropped.
//! - Flathub manifest `org.localsend.localsend_app.yml` only grants
//!   `--filesystem=xdg-download`, so Flatpak launches use
//!   `flatpak run --file-forwarding org.localsend.localsend_app @@ <paths...> @@`.
//!   Flatpak `--file-forwarding` does not reliably forward directories through the
//!   document portal, so folder selections are rejected with a clear error for Flatpak.
//! - The Windows Inno installer places `localsend_app.exe` under `{autopf}\LocalSend`.

mod omarchy;

pub(crate) use omarchy::{
    Device, Discovery, Transfer, omarchy_cancel, omarchy_devices, omarchy_send, omarchy_transfer,
    omarchy_validate,
};

#[cfg(any(target_os = "linux", windows))]
use std::ffi::OsStr;
#[cfg(windows)]
use std::ffi::OsString;
#[cfg(any(target_os = "linux", windows))]
use std::io::Read;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(any(target_os = "linux", windows))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(target_os = "linux", windows))]
use std::process::{Command, ExitStatus, Stdio};
#[cfg(any(target_os = "linux", windows))]
use std::sync::{Arc, Condvar, Mutex};
#[cfg(any(target_os = "linux", windows))]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
const FLATPAK_APP_ID: &str = "org.localsend.localsend_app";
#[cfg(target_os = "linux")]
const FLATPAK_INFO_TIMEOUT: Duration = Duration::from_secs(3);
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
#[cfg(windows)]
const WINDOWS_MAX_COMMAND_LINE_CHARS: usize = 32_767;
#[cfg(windows)]
const WINDOWS_ERROR_FILENAME_EXCED_RANGE: i32 = 206;

#[cfg(any(target_os = "linux", windows))]
const IMMEDIATE_FAILURE_WAIT: Duration = Duration::from_millis(250);
#[cfg(any(target_os = "linux", windows))]
const STDERR_FLUSH_WAIT: Duration = Duration::from_millis(50);
#[cfg(any(target_os = "linux", windows))]
const MAX_STDERR_CAPTURE: usize = 2048;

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

#[cfg(any(target_os = "linux", windows))]
#[derive(Debug, Default)]
struct ValidatedPaths {
    #[cfg(target_os = "linux")]
    first_folder: Option<String>,
}

/// Launches LocalSend with all `paths` in one call without waiting for the app to exit.
pub(crate) fn send(paths: &[PathBuf]) -> Result<(), String> {
    #[cfg(any(target_os = "linux", windows))]
    {
        let validated = validate_paths(paths)?;
        let install = find_install()?;
        validate_for_install(&install, paths, &validated)?;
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
fn validate_basic_path(path: &Path) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err("Cannot send an empty path with LocalSend.".into());
    }
    let name = crate::fsx::display_name(path);
    if !path.is_absolute() {
        return Err(format!(
            "Cannot send \"{name}\": LocalSend requires an absolute local path."
        ));
    }
    Ok(name)
}

#[cfg(any(target_os = "linux", windows))]
fn format_path_io_error(name: &str, err: std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::NotFound => {
            format!("Cannot send \"{name}\": the item no longer exists.")
        }
        std::io::ErrorKind::InvalidInput => {
            format!("Cannot send \"{name}\": the path is invalid ({err}).")
        }
        _ => format!("Cannot send \"{name}\": {err}. Check that it is accessible and try again."),
    }
}

#[cfg(any(target_os = "linux", windows))]
fn validate_paths(paths: &[PathBuf]) -> Result<ValidatedPaths, String> {
    if paths.is_empty() {
        return Err("Select at least one file or folder to send with LocalSend.".into());
    }
    #[cfg(target_os = "linux")]
    let mut first_folder = None;
    for path in paths {
        let name = validate_basic_path(path)?;
        let md = std::fs::metadata(path).map_err(|e| format_path_io_error(&name, e))?;
        if md.is_dir() {
            #[cfg(target_os = "linux")]
            if first_folder.is_none() {
                first_folder = Some(name);
            }
        } else if !md.is_file() {
            return Err(format!(
                "Cannot send \"{name}\": LocalSend only accepts local files and folders."
            ));
        }
    }
    Ok(ValidatedPaths {
        #[cfg(target_os = "linux")]
        first_folder,
    })
}

#[cfg(any(target_os = "linux", windows))]
fn validate_for_install(
    install: &Install,
    paths: &[PathBuf],
    validated: &ValidatedPaths,
) -> Result<(), String> {
    match install {
        Install::Native(exe) => {
            let _ = (exe, paths, validated);
            #[cfg(windows)]
            if windows_command_line_utf16_len(exe.as_os_str(), paths)
                > WINDOWS_MAX_COMMAND_LINE_CHARS
            {
                return Err(windows_command_too_long_error());
            }
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Install::Flatpak(_) => {
            let _ = paths;
            if let Some(name) = &validated.first_folder {
                return Err(format!(
                    "Cannot send folder \"{name}\" with Flatpak LocalSend: Flatpak file forwarding only supports individual files. Select files instead, or use native LocalSend or the Omarchy LocalSend controller."
                ));
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
fn windows_arg_utf16_len(arg: &OsStr, force_quote: bool) -> usize {
    let units: Vec<u16> = arg.encode_wide().collect();
    let needs_quote = force_quote
        || units.is_empty()
        || units
            .iter()
            .any(|&u| u == b' ' as u16 || u == b'\t' as u16 || u == b'"' as u16);
    if !needs_quote {
        return units.len();
    }
    let mut len = 2;
    let mut backslashes = 0usize;
    for u in units {
        if u == b'\\' as u16 {
            backslashes += 1;
            len += 1;
        } else if u == b'"' as u16 {
            len += backslashes + 2;
            backslashes = 0;
        } else {
            backslashes = 0;
            len += 1;
        }
    }
    len + backslashes
}

#[cfg(windows)]
fn windows_command_line_utf16_len(program: &OsStr, paths: &[PathBuf]) -> usize {
    let mut len = windows_arg_utf16_len(program, true) + 1;
    for path in paths {
        len = len.saturating_add(1 + windows_arg_utf16_len(path.as_os_str(), false));
    }
    len
}

#[cfg(windows)]
fn windows_command_too_long_error() -> String {
    "Too many items selected for LocalSend: the Windows command line exceeds the 32,767-character limit. Select fewer items or send a parent folder instead.".into()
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
        .stderr(Stdio::piped());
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
    spawn_detached_with_grace(command, install, IMMEDIATE_FAILURE_WAIT)
}

#[cfg(any(target_os = "linux", windows))]
fn spawn_detached_with_grace(
    command: &mut Command,
    install: &Install,
    grace: Duration,
) -> Result<(), String> {
    let mut child = command.spawn().map_err(|e| {
        #[cfg(windows)]
        if e.raw_os_error() == Some(WINDOWS_ERROR_FILENAME_EXCED_RANGE) {
            return windows_command_too_long_error();
        }
        format!(
            "Could not launch LocalSend ({}): {e}. Check that LocalSend is installed and can run.",
            install.label()
        )
    })?;

    let stderr_state = child.stderr.take().and_then(|mut stderr| {
        let state = Arc::new((Mutex::new((Vec::new(), false)), Condvar::new()));
        let bg = Arc::clone(&state);
        std::thread::Builder::new()
            .name("localsend-stderr".into())
            .spawn(move || {
                let mut chunk = [0u8; 1024];
                loop {
                    match stderr.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let (lock, _) = &*bg;
                            if let Ok(mut guard) = lock.lock()
                                && guard.0.len() < MAX_STDERR_CAPTURE
                            {
                                let take = (MAX_STDERR_CAPTURE - guard.0.len()).min(n);
                                guard.0.extend_from_slice(&chunk[..take]);
                            }
                        }
                    }
                }
                let (lock, cvar) = &*bg;
                if let Ok(mut guard) = lock.lock() {
                    guard.1 = true;
                    cvar.notify_all();
                }
            })
            .ok()
            .map(|_| state)
    });

    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    return Ok(());
                }
                let detail = stderr_state
                    .as_ref()
                    .map(|s| read_captured_stderr(s, STDERR_FLUSH_WAIT))
                    .unwrap_or_default();
                return Err(format_launch_failure(install, status, &detail));
            }
            Ok(None) => {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                std::thread::sleep(rem.min(Duration::from_millis(15)));
            }
            Err(_) => break,
        }
    }

    #[cfg(target_os = "linux")]
    let _ = std::thread::Builder::new()
        .name("localsend-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
    #[cfg(windows)]
    drop(child);
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
fn read_captured_stderr(state: &Arc<(Mutex<(Vec<u8>, bool)>, Condvar)>, wait: Duration) -> String {
    let (lock, cvar) = &**state;
    let Ok(mut guard) = lock.lock() else {
        return String::new();
    };
    let deadline = Instant::now() + wait;
    while !guard.1 {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let Ok((next, timeout)) = cvar.wait_timeout(guard, rem) else {
            return String::new();
        };
        guard = next;
        if timeout.timed_out() {
            break;
        }
    }
    let text = String::from_utf8_lossy(&guard.0);
    let cleaned: String = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(240)
        .collect();
    cleaned.trim().to_owned()
}

#[cfg(any(target_os = "linux", windows))]
fn format_launch_failure(install: &Install, status: ExitStatus, stderr: &str) -> String {
    let reason = match status.code() {
        Some(code) => format!("exit code {code}"),
        None => status.to_string(),
    };
    if stderr.is_empty() {
        format!(
            "LocalSend ({}) exited immediately ({reason}). Check that LocalSend is installed and can run.",
            install.label()
        )
    } else {
        format!(
            "LocalSend ({}) failed immediately ({reason}): {stderr}",
            install.label()
        )
    }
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
    flatpak_installed_with_timeout(flatpak, FLATPAK_INFO_TIMEOUT)
}

#[cfg(target_os = "linux")]
fn flatpak_installed_with_timeout(flatpak: &Path, timeout: Duration) -> bool {
    let Ok(mut child) = Command::new(flatpak)
        .args(["info", FLATPAK_APP_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                };
                std::thread::sleep(rem.min(Duration::from_millis(20)));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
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
    push(
        "LOCALAPPDATA",
        &["Programs", "LocalSend", "localsend_app.exe"],
    );
    push(
        "SCOOP",
        &["apps", "localsend", "current", "localsend_app.exe"],
    );
    push(
        "USERPROFILE",
        &["scoop", "apps", "localsend", "current", "localsend_app.exe"],
    );
    push(
        "ProgramData",
        &["scoop", "apps", "localsend", "current", "localsend_app.exe"],
    );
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
    fn validates_absolute_files_and_folders_and_rejects_invalid_inputs() {
        let dir = test_dir("validate");
        let file = dir.join("-secret.txt");
        let spaced = dir.join("file with spaces.txt");
        let folder = dir.join("folder");
        std::fs::write(&file, "hi").unwrap();
        std::fs::write(&spaced, "hi").unwrap();
        std::fs::create_dir_all(&folder).unwrap();

        assert!(
            validate_paths(&[])
                .unwrap_err()
                .contains("Select at least one")
        );
        assert!(
            validate_paths(&[PathBuf::new()])
                .unwrap_err()
                .contains("empty path")
        );
        assert!(
            validate_paths(&[PathBuf::from("-secret.txt")])
                .unwrap_err()
                .contains("absolute")
        );
        assert!(
            validate_paths(&[PathBuf::from("relative/file.txt")])
                .unwrap_err()
                .contains("absolute")
        );
        assert!(
            validate_paths(&[dir.join("missing.txt")])
                .unwrap_err()
                .contains("no longer exists")
        );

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
        assert!(
            validate_paths(&[nul_path])
                .unwrap_err()
                .to_ascii_lowercase()
                .contains("nul")
        );

        #[cfg(target_os = "linux")]
        assert!(
            validate_paths(&[PathBuf::from("/dev/null")])
                .unwrap_err()
                .contains("only accepts local files and folders")
        );

        assert!(validate_paths(&[file.clone(), spaced.clone()]).is_ok());
        assert!(validate_paths(&[folder.clone()]).is_ok());
        assert!(validate_paths(&[file, folder, spaced]).is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn build_command_passes_all_native_paths_including_folders_in_one_call() {
        let paths = vec![
            PathBuf::from("/tmp/first file.txt"),
            PathBuf::from("/tmp/my folder"),
            PathBuf::from("/tmp/zażółć ' $() ;.txt"),
            PathBuf::from("/tmp/-leading-dash.txt"),
        ];
        let cmd = build_command(
            &Install::Native(PathBuf::from("/usr/bin/localsend")),
            &paths,
        );
        assert_eq!(cmd.get_program(), "/usr/bin/localsend");
        let args: Vec<_> = cmd.get_args().map(PathBuf::from).collect();
        assert_eq!(args, paths);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn build_command_uses_flatpak_file_forwarding_markers_and_guards_folders() {
        let dir = test_dir("flatpak_guard");
        let file = dir.join("a b.pdf");
        let folder = dir.join("docs");
        let folder_link = dir.join("docs_link");
        std::fs::write(&file, "pdf").unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&folder, &folder_link).unwrap();

        let paths = vec![file.clone(), dir.join("-c.txt")];
        std::fs::write(&paths[1], "c").unwrap();
        let flatpak = Install::Flatpak(PathBuf::from("/usr/bin/flatpak"));
        let native = Install::Native(PathBuf::from("/usr/bin/localsend"));

        let v_files = validate_paths(&paths).unwrap();
        assert!(validate_for_install(&flatpak, &paths, &v_files).is_ok());

        let cmd = build_command(&flatpak, &paths);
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

        let mixed = vec![file.clone(), folder.clone()];
        let v_mixed = validate_paths(&mixed).unwrap();
        assert!(validate_for_install(&native, &mixed, &v_mixed).is_ok());
        let err = validate_for_install(&flatpak, &mixed, &v_mixed).unwrap_err();
        assert!(err.contains("Flatpak"), "unexpected error: {err}");
        assert!(err.contains("docs"), "unexpected error: {err}");

        let via_link = vec![folder_link];
        let v_link = validate_paths(&via_link).unwrap();
        let err = validate_for_install(&flatpak, &via_link, &v_link).unwrap_err();
        assert!(err.contains("Flatpak"), "unexpected error: {err}");

        std::fs::remove_dir_all(dir).unwrap();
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

        let rel_path =
            std::env::join_paths([OsStr::new(""), OsStr::new("."), OsStr::new("./bin")]).unwrap();
        assert_eq!(
            find_executable(
                Some(&rel_path),
                &[PathBuf::from("./localsend")],
                LINUX_NAMES
            ),
            None
        );
        assert_eq!(
            find_executable(Some(bin.as_os_str()), &[], LINUX_NAMES),
            None
        );
        assert_eq!(
            find_executable(Some(bin.as_os_str()), &[good.clone()], LINUX_NAMES),
            Some(good)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn flatpak_info_check_respects_exit_status_and_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("flatpak_info");
        let ok_stub = dir.join("flatpak_ok");
        let fail_stub = dir.join("flatpak_fail");
        let hang_stub = dir.join("flatpak_hang");
        std::fs::write(
            &ok_stub,
            format!("#!/bin/sh\ntest \"$1\" = info && test \"$2\" = {FLATPAK_APP_ID}\n"),
        )
        .unwrap();
        std::fs::write(&fail_stub, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::write(&hang_stub, "#!/bin/sh\nexec sleep 5\n").unwrap();
        for stub in [&ok_stub, &fail_stub, &hang_stub] {
            std::fs::set_permissions(stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        assert!(flatpak_installed(&ok_stub));
        assert!(!flatpak_installed(&fail_stub));

        let start = Instant::now();
        assert!(!flatpak_installed_with_timeout(
            &hang_stub,
            Duration::from_millis(100)
        ));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "flatpak info check did not time out promptly"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawns_stub_with_exact_argv_and_reports_immediate_failures() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("spawn_stub");
        let stub = dir.join("stub_localsend");
        let fail_stub = dir.join("fail_localsend");
        let slow_stub = dir.join("slow_localsend");
        let out = dir.join("argv.bin");
        let done = dir.join("done");
        std::fs::write(
            &stub,
            format!(
                "#!/bin/sh\nprintf '%s\\0' \"$@\" > \"{}\"\n: > \"{}\"\n",
                out.display(),
                done.display()
            ),
        )
        .unwrap();
        std::fs::write(
            &fail_stub,
            "#!/bin/sh\necho 'portal permission denied' >&2\nexit 2\n",
        )
        .unwrap();
        std::fs::write(&slow_stub, "#!/bin/sh\nsleep 0.3\n").unwrap();
        for s in [&stub, &fail_stub, &slow_stub] {
            std::fs::set_permissions(s, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let f1 = dir.join("zażółć ' $() ; file.txt");
        let f2 = dir.join("-dash.txt");
        let folder = dir.join("sub folder");
        std::fs::write(&f1, "1").unwrap();
        std::fs::write(&f2, "2").unwrap();
        std::fs::create_dir(&folder).unwrap();
        let paths = vec![f1.clone(), f2.clone(), folder.clone()];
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
        assert_eq!(
            received,
            vec![
                f1.as_os_str().as_bytes(),
                f2.as_os_str().as_bytes(),
                folder.as_os_str().as_bytes(),
            ]
        );

        // Immediate non-zero exit reports exit code and stderr.
        let fail_install = Install::Native(fail_stub);
        let mut fail_cmd = build_command(&fail_install, &paths);
        let err = spawn_detached(&mut fail_cmd, &fail_install).unwrap_err();
        assert!(err.contains("exit code 2"), "unexpected error: {err}");
        assert!(
            err.contains("portal permission denied"),
            "unexpected error: {err}"
        );

        // Long-running GUI process returns Ok after grace period without blocking on exit.
        let slow_install = Install::Native(slow_stub);
        let mut slow_cmd = build_command(&slow_install, &paths);
        let start = Instant::now();
        spawn_detached_with_grace(&mut slow_cmd, &slow_install, Duration::from_millis(60)).unwrap();
        assert!(
            start.elapsed() < Duration::from_millis(250),
            "detached launch waited for long-running child"
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_discovery_and_long_command_line_checks() {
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

        let rel_path =
            std::env::join_paths([OsStr::new(""), OsStr::new("."), OsStr::new("./bin")]).unwrap();
        assert_eq!(
            find_executable(
                Some(&rel_path),
                &[PathBuf::from("./localsend_app.exe")],
                WINDOWS_NAMES
            ),
            None
        );

        let candidates = windows_candidates(|key| match key {
            "ProgramFiles" => Some(pf.clone().into_os_string()),
            "LOCALAPPDATA" => Some(OsString::from("relative\\local")),
            _ => None,
        });
        assert_eq!(candidates, vec![exe.clone()]);
        assert_eq!(
            find_executable(Some(bin.as_os_str()), &candidates, WINDOWS_NAMES),
            Some(exe.clone())
        );

        let install = Install::Native(exe);
        let validated = ValidatedPaths::default();
        let long_paths: Vec<PathBuf> = (0..400)
            .map(|i| PathBuf::from(format!("C:\\folder\\{:090}.txt", i)))
            .collect();
        let err = validate_for_install(&install, &long_paths, &validated).unwrap_err();
        assert!(err.contains("32,767"), "unexpected error: {err}");

        std::fs::remove_dir_all(dir).unwrap();
    }
}
