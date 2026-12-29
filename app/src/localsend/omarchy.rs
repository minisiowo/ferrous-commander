//! Direct Unix-socket RPC client for the Omarchy `bredda.localsend` controller daemon.
//!
//! Protocol verified against `~/.config/omarchy/plugins/bredda.localsend/controller/src`:
//! - Socket path: `$XDG_RUNTIME_DIR/omarchy-localsend.sock`. When the socket is absent,
//!   calls fall back cleanly (`Ok(None)` for discovery) before validating parent dir
//!   permissions; whenever an entry exists at the socket path, parent dir (`mode & 0o022 == 0`,
//!   owned by `geteuid()`, non-symlink), socket (`mode & 0o077 == 0`, owned by `geteuid()`,
//!   Unix socket), and `SO_PEERCRED` UID are all enforced.
//! - Framing: one JSON request line ending in `\n` followed by write-half shutdown;
//!   one JSON response line ending in `\n`. Both sides cap messages at 8 MiB.
//! - Commands used:
//!   - `{"command":"refresh"}` (starts asynchronous discovery, returns immediately)
//!   - `{"command":"snapshot"}` (returns `{ daemon, devices, transfers, ... }`)
//!   - `{"command":"send-files","device":"<fingerprint>","paths":["<abs>", ...]}`
//!     (returns `{ transfer }`, using 35s timeout to cover recursive selection + daemon 30s bound)
//!   - `{"command":"cancel","transfer":"<id>"}` (returns `{ transfer }`)

#[cfg(target_os = "linux")]
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use serde_json::Value;
#[cfg(target_os = "linux")]
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::io::{ErrorKind, Read, Write};
#[cfg(target_os = "linux")]
use std::net::Shutdown;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::fs::{FileTypeExt, MetadataExt};
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
const SOCKET_FILE_NAME: &str = "omarchy-localsend.sock";
#[cfg(target_os = "linux")]
const MAX_RPC_BYTES: usize = 8 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_SELECTED_ROOTS: usize = 256;
#[cfg(target_os = "linux")]
const MAX_SELECTED_FILES: usize = 512;
#[cfg(target_os = "linux")]
const MAX_VISITED_ENTRIES: usize = 10_000;
#[cfg(target_os = "linux")]
const MAX_RECURSION_DEPTH: usize = 16;
#[cfg(target_os = "linux")]
const MAX_ID_BYTES: usize = 256;
#[cfg(target_os = "linux")]
const SNAPSHOT_RPC_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const SEND_RPC_TIMEOUT: Duration = Duration::from_secs(35);
#[cfg(target_os = "linux")]
const READ_CHUNK_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    pub alias: String,
    pub fingerprint: String,
    pub address: String,
    pub model: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Discovery {
    pub devices: Vec<Device>,
    pub refreshing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Transfer {
    pub id: String,
    pub state: String,
    pub completed: u64,
    pub total: u64,
    pub error: Option<String>,
}

/// Queries the running Omarchy LocalSend controller for online, reachable devices.
///
/// Returns `Ok(None)` when running off Linux, when `XDG_RUNTIME_DIR` is absent or
/// relative, or when the controller socket is absent or stale. Returns
/// `Ok(Some(Discovery))` when the controller is active (including when no reachable
/// devices are currently online).
///
/// When `refresh` is `true`, sends a `refresh` command first to trigger asynchronous
/// discovery in the daemon and then fetches `snapshot`.
pub(crate) fn omarchy_devices(refresh: bool) -> Result<Option<Discovery>, String> {
    #[cfg(target_os = "linux")]
    {
        let Some(socket) = runtime_socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
        else {
            return Ok(None);
        };
        devices_at(
            &socket,
            refresh,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = refresh;
        Ok(None)
    }
}

/// Validates local files and folders against the Omarchy LocalSend controller rules.
pub(crate) fn omarchy_validate(paths: &[PathBuf]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        validate_send_paths(paths).map(|_| ())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = paths;
        Err("Omarchy LocalSend controller is only available on Linux.".into())
    }
}

/// Validates local files/folders and starts an outgoing transfer via the Omarchy controller.
pub(crate) fn omarchy_send(paths: &[PathBuf], fingerprint: &str) -> Result<Transfer, String> {
    #[cfg(target_os = "linux")]
    {
        let validated_paths = validate_send_paths(paths)?;
        validate_fingerprint(fingerprint)?;
        let Some(socket) = runtime_socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
        else {
            return Err(
                "Omarchy LocalSend controller is not available (XDG_RUNTIME_DIR is not set)."
                    .into(),
            );
        };
        send_validated_at(
            &socket,
            validated_paths,
            fingerprint,
            current_euid(),
            SEND_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (paths, fingerprint);
        Err("Omarchy LocalSend controller is only available on Linux.".into())
    }
}

/// Queries the exact outgoing transfer `id` from the controller's current `snapshot`.
pub(crate) fn omarchy_transfer(id: &str) -> Result<Transfer, String> {
    #[cfg(target_os = "linux")]
    {
        validate_transfer_id(id, "check")?;
        let Some(socket) = runtime_socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
        else {
            return Err(
                "Omarchy LocalSend controller is not available (XDG_RUNTIME_DIR is not set)."
                    .into(),
            );
        };
        transfer_at(
            &socket,
            id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        Err("Omarchy LocalSend controller is only available on Linux.".into())
    }
}

/// Cancels an active transfer by exact `id` via the Omarchy controller RPC.
pub(crate) fn omarchy_cancel(id: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        validate_transfer_id(id, "cancel")?;
        let Some(socket) = runtime_socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
        else {
            return Err(
                "Omarchy LocalSend controller is not available (XDG_RUNTIME_DIR is not set)."
                    .into(),
            );
        };
        cancel_at(
            &socket,
            id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        Err("Omarchy LocalSend controller is only available on Linux.".into())
    }
}

#[cfg(target_os = "linux")]
#[derive(Serialize)]
#[serde(tag = "command", rename_all = "kebab-case")]
enum RpcRequest<'a> {
    Refresh {},
    Snapshot {},
    SendFiles {
        device: &'a str,
        paths: Vec<String>,
    },
    Cancel {
        transfer: &'a str,
    },
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct RpcResponse {
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<ApiError>,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct Snapshot {
    #[serde(default)]
    daemon: DaemonSnapshot,
    #[serde(default)]
    devices: Vec<DeviceSnapshot>,
    #[serde(default)]
    transfers: Vec<TransferSnapshot>,
}

#[cfg(target_os = "linux")]
#[derive(Default, Deserialize)]
struct DaemonSnapshot {
    #[serde(default)]
    refreshing: bool,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct DeviceSnapshot {
    fingerprint: String,
    alias: String,
    #[serde(rename = "type", default)]
    device_type: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    address: Option<AddressSnapshot>,
    #[serde(default)]
    online: bool,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct AddressSnapshot {
    host: String,
    port: u16,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct TransferEnvelope {
    transfer: TransferSnapshot,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TransferSnapshot {
    id: String,
    #[serde(default)]
    direction: String,
    state: String,
    #[serde(default)]
    total_bytes: u64,
    #[serde(default)]
    completed_bytes: u64,
    #[serde(default)]
    error: Option<ApiError>,
}

#[cfg(target_os = "linux")]
impl TransferSnapshot {
    fn into_transfer(self) -> Result<Transfer, String> {
        if self.id.is_empty() {
            return Err("Omarchy LocalSend returned a transfer without an ID.".into());
        }
        let state = self.state.trim().to_ascii_lowercase();
        if state.is_empty() {
            return Err("Omarchy LocalSend returned a transfer without a state.".into());
        }
        let error = self.error.map(|e| format_api_error(Some(e)));
        Ok(Transfer {
            id: self.id,
            state,
            completed: self.completed_bytes,
            total: self.total_bytes,
            error,
        })
    }
}

#[cfg(target_os = "linux")]
enum RpcCallError {
    BeforeSend(String),
    AfterSend(String),
    Api(String),
}

#[cfg(target_os = "linux")]
impl RpcCallError {
    fn into_message(self) -> String {
        match self {
            Self::BeforeSend(msg) | Self::AfterSend(msg) | Self::Api(msg) => msg,
        }
    }
}

#[cfg(target_os = "linux")]
fn runtime_socket_path_from(xdg_runtime_dir: Option<&OsStr>) -> Option<PathBuf> {
    let dir = xdg_runtime_dir.map(PathBuf::from)?;
    if dir.as_os_str().is_empty() || !dir.is_absolute() {
        return None;
    }
    Some(dir.join(SOCKET_FILE_NAME))
}

#[cfg(target_os = "linux")]
fn current_euid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and always succeeds.
    unsafe { libc::geteuid() }
}

#[cfg(target_os = "linux")]
fn validate_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_ID_BYTES && !value.chars().any(char::is_control)
}

#[cfg(target_os = "linux")]
fn validate_fingerprint(fingerprint: &str) -> Result<(), String> {
    if !validate_identifier(fingerprint) {
        return Err("Cannot send with Omarchy LocalSend: device fingerprint is invalid.".into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_transfer_id(id: &str, action: &str) -> Result<(), String> {
    if !validate_identifier(id) {
        return Err(format!(
            "Cannot {action} Omarchy LocalSend transfer: transfer ID is invalid."
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_send_paths(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    if paths.is_empty() {
        return Err("Select at least one file or folder to send with LocalSend.".into());
    }
    if paths.len() > MAX_SELECTED_ROOTS {
        return Err(format!(
            "Cannot send more than {MAX_SELECTED_ROOTS} items at once with Omarchy LocalSend."
        ));
    }

    let mut out = Vec::with_capacity(paths.len());
    let mut visited = 0usize;
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;

    for path in paths {
        let name = super::validate_basic_path(path)?;
        let utf8 = path
            .to_str()
            .ok_or_else(|| format!("Cannot send \"{name}\": path is not valid UTF-8."))?;
        let md = fs::symlink_metadata(path).map_err(|e| super::format_path_io_error(&name, e))?;
        if md.file_type().is_symlink() {
            return Err(format!(
                "Cannot send \"{name}\": Omarchy LocalSend does not accept symbolic links."
            ));
        }
        if path.file_name().and_then(OsStr::to_str).is_none() {
            return Err(format!(
                "Cannot send \"{name}\": path must name a local file or folder."
            ));
        }
        if md.file_type().is_file() {
            count_regular_file(path, &name, md.len(), &mut file_count, &mut total_bytes)?;
        } else if md.file_type().is_dir() {
            validate_directory(path, 0, &mut visited, &mut file_count, &mut total_bytes)?;
        } else {
            return Err(format!(
                "Cannot send \"{name}\": Omarchy LocalSend only accepts regular local files and folders."
            ));
        }
        out.push(utf8.to_owned());
    }

    if file_count == 0 {
        return Err(
            "Cannot send with Omarchy LocalSend: the selected folders contain no regular files."
                .into(),
        );
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn count_regular_file(
    path: &Path,
    name: &str,
    size: u64,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), String> {
    if *file_count >= MAX_SELECTED_FILES {
        return Err(format!(
            "Cannot send more than {MAX_SELECTED_FILES} files at once with Omarchy LocalSend."
        ));
    }
    if path.to_str().is_none() {
        return Err(format!("Cannot send \"{name}\": path is not valid UTF-8."));
    }
    *total_bytes = total_bytes.checked_add(size).ok_or_else(|| {
        "Cannot send with Omarchy LocalSend: total selection size overflowed.".to_owned()
    })?;
    *file_count += 1;
    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_directory(
    directory: &Path,
    depth: usize,
    visited: &mut usize,
    file_count: &mut usize,
    total_bytes: &mut u64,
) -> Result<(), String> {
    if depth >= MAX_RECURSION_DEPTH {
        return Err(format!(
            "Cannot send \"{}\": directory nesting exceeds {MAX_RECURSION_DEPTH} levels for Omarchy LocalSend.",
            crate::fsx::display_name(directory)
        ));
    }
    let dir_name = crate::fsx::display_name(directory);
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).map_err(|e| super::format_path_io_error(&dir_name, e))? {
        *visited += 1;
        if *visited > MAX_VISITED_ENTRIES {
            return Err(format!(
                "Cannot send with Omarchy LocalSend: selection exceeds {MAX_VISITED_ENTRIES} directory entries."
            ));
        }
        entries.push(entry.map_err(|e| super::format_path_io_error(&dir_name, e))?);
    }
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let name = crate::fsx::display_name(&path);
        let md = fs::symlink_metadata(&path).map_err(|e| super::format_path_io_error(&name, e))?;
        if md.file_type().is_symlink() {
            return Err(format!(
                "Cannot send \"{name}\": Omarchy LocalSend does not accept symbolic links."
            ));
        }
        if entry.file_name().to_str().is_none() {
            return Err(format!("Cannot send \"{name}\": path is not valid UTF-8."));
        }
        if md.file_type().is_dir() {
            validate_directory(&path, depth + 1, visited, file_count, total_bytes)?;
        } else if md.file_type().is_file() {
            count_regular_file(&path, &name, md.len(), file_count, total_bytes)?;
        } else {
            return Err(format!(
                "Cannot send \"{name}\": Omarchy LocalSend does not accept special files."
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn format_reachable_address(address: Option<&AddressSnapshot>) -> Option<String> {
    let addr = address?;
    let host = addr.host.trim();
    if host.is_empty() || addr.port == 0 {
        return None;
    }
    if host.contains(':') && !host.starts_with('[') {
        Some(format!("[{host}]:{}", addr.port))
    } else {
        Some(format!("{host}:{}", addr.port))
    }
}

#[cfg(target_os = "linux")]
fn fetch_snapshot_at(
    socket: &Path,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Option<Snapshot>, String> {
    let Some(result) = call_rpc_at(
        socket,
        &RpcRequest::Snapshot {},
        expected_uid,
        timeout,
        max_bytes,
    )
    .map_err(RpcCallError::into_message)?
    else {
        return Ok(None);
    };
    serde_json::from_value(result)
        .map(Some)
        .map_err(|e| format!("Omarchy LocalSend returned an invalid snapshot: {e}."))
}

#[cfg(target_os = "linux")]
fn devices_at(
    socket: &Path,
    refresh: bool,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Option<Discovery>, String> {
    if refresh {
        let Some(_) = call_rpc_at(
            socket,
            &RpcRequest::Refresh {},
            expected_uid,
            timeout,
            max_bytes,
        )
        .map_err(RpcCallError::into_message)?
        else {
            return Ok(None);
        };
    }
    let Some(snapshot) = fetch_snapshot_at(socket, expected_uid, timeout, max_bytes)? else {
        return Ok(None);
    };
    let devices = snapshot
        .devices
        .into_iter()
        .filter_map(|d| {
            if !d.online || !validate_identifier(&d.fingerprint) {
                return None;
            }
            let address = format_reachable_address(d.address.as_ref())?;
            Some(Device {
                alias: d.alias,
                fingerprint: d.fingerprint,
                address,
                model: d.model.unwrap_or_default(),
                kind: d.device_type.unwrap_or_default(),
            })
        })
        .collect();
    Ok(Some(Discovery {
        devices,
        refreshing: snapshot.daemon.refreshing,
    }))
}

#[cfg(target_os = "linux")]
fn send_validated_at(
    socket: &Path,
    paths: Vec<String>,
    fingerprint: &str,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Transfer, String> {
    let request = RpcRequest::SendFiles {
        device: fingerprint,
        paths,
    };
    let result = match call_rpc_at(socket, &request, expected_uid, timeout, max_bytes) {
        Ok(Some(value)) => value,
        Ok(None) => {
            return Err(
                "Omarchy LocalSend controller is not running. Start it or send via the LocalSend desktop app instead."
                    .into(),
            );
        }
        Err(RpcCallError::BeforeSend(msg) | RpcCallError::Api(msg)) => return Err(msg),
        Err(RpcCallError::AfterSend(msg)) => {
            return Err(format!(
                "{msg} The transfer outcome is unknown and it may still have started in the background; check LocalSend status before retrying."
            ));
        }
    };
    let envelope: TransferEnvelope = serde_json::from_value(result).map_err(|e| {
        format!(
            "Omarchy LocalSend accepted the send request, but returned an invalid transfer payload ({e}). The transfer may still be running; check LocalSend status before retrying."
        )
    })?;
    if !envelope.transfer.direction.is_empty() && envelope.transfer.direction != "outgoing" {
        return Err(
            "Omarchy LocalSend returned a non-outgoing transfer for send-files; check LocalSend status before retrying."
                .into(),
        );
    }
    envelope.transfer.into_transfer().map_err(|e| {
        format!(
            "{e} The transfer may still be running; check LocalSend status before retrying."
        )
    })
}

#[cfg(target_os = "linux")]
fn transfer_at(
    socket: &Path,
    id: &str,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Transfer, String> {
    let Some(snapshot) = fetch_snapshot_at(socket, expected_uid, timeout, max_bytes)? else {
        return Err("Omarchy LocalSend controller is not running.".into());
    };
    snapshot
        .transfers
        .into_iter()
        .find(|t| t.direction == "outgoing" && t.id == id)
        .ok_or_else(|| {
            format!(
                "Omarchy LocalSend outgoing transfer \"{id}\" was not found in the current status snapshot."
            )
        })?
        .into_transfer()
}

#[cfg(target_os = "linux")]
fn cancel_at(
    socket: &Path,
    id: &str,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(), String> {
    match call_rpc_at(
        socket,
        &RpcRequest::Cancel { transfer: id },
        expected_uid,
        timeout,
        max_bytes,
    ) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err("Omarchy LocalSend controller is not running.".into()),
        Err(RpcCallError::BeforeSend(msg) | RpcCallError::Api(msg)) => Err(msg),
        Err(RpcCallError::AfterSend(msg)) => Err(format!(
            "{msg} The cancellation outcome is unknown; check LocalSend transfer status before retrying."
        )),
    }
}

#[cfg(target_os = "linux")]
fn connect_verified(socket: &Path, expected_uid: u32) -> Result<Option<UnixStream>, String> {
    let Some(parent) = socket.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(None);
    };
    let socket_md = match fs::symlink_metadata(socket) {
        Ok(md) => md,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => {
            return Err(format!("Could not inspect Omarchy LocalSend socket: {e}."));
        }
    };

    let parent_md = fs::symlink_metadata(parent).map_err(|e| {
        format!("Could not inspect Omarchy LocalSend runtime directory: {e}.")
    })?;
    if !parent_md.is_dir() || parent_md.file_type().is_symlink() {
        return Err("Omarchy LocalSend runtime directory is not a regular directory.".into());
    }
    if parent_md.uid() != expected_uid || parent_md.mode() & 0o022 != 0 {
        return Err(
            "Omarchy LocalSend runtime directory is not private to the current user.".into(),
        );
    }

    if !socket_md.file_type().is_socket() {
        return Err("Omarchy LocalSend socket path is not a Unix socket.".into());
    }
    if socket_md.uid() != expected_uid || socket_md.mode() & 0o077 != 0 {
        return Err("Omarchy LocalSend socket is not private to the current user.".into());
    }

    let stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return Ok(None);
        }
        Err(e) => {
            return Err(format!(
                "Could not connect to Omarchy LocalSend controller: {e}."
            ));
        }
    };

    let peer_uid = peer_cred_uid(&stream)?;
    if peer_uid != expected_uid {
        return Err("Omarchy LocalSend controller belongs to another user.".into());
    }
    Ok(Some(stream))
}

#[cfg(target_os = "linux")]
fn peer_cred_uid(stream: &UnixStream) -> Result<u32, String> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `stream.as_raw_fd()` is a live Unix domain socket owned by `stream`,
    // `cred` is properly aligned and writable for `len` bytes, and `len` is initialized
    // to `size_of::<libc::ucred>()`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!(
            "Could not verify Omarchy LocalSend controller identity: {err}."
        ));
    }
    if (len as usize) < std::mem::size_of::<libc::ucred>() {
        return Err("Omarchy LocalSend controller returned truncated peer credentials.".into());
    }
    Ok(cred.uid)
}

#[cfg(target_os = "linux")]
fn remaining_timeout(deadline: Instant) -> Result<Duration, String> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| "Omarchy LocalSend controller request timed out.".into())
}

#[cfg(target_os = "linux")]
fn call_rpc_at(
    socket: &Path,
    request: &RpcRequest<'_>,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Option<Value>, RpcCallError> {
    let Some(mut stream) = connect_verified(socket, expected_uid).map_err(RpcCallError::BeforeSend)?
    else {
        return Ok(None);
    };

    let mut payload = serde_json::to_vec(request)
        .map_err(|e| RpcCallError::BeforeSend(format!("Could not serialize Omarchy LocalSend request: {e}.")))?;
    if payload.len() >= max_bytes {
        return Err(RpcCallError::BeforeSend(
            "Omarchy LocalSend request exceeds the size limit.".into(),
        ));
    }
    payload.push(b'\n');

    let deadline = Instant::now() + timeout;
    write_bounded(&mut stream, &payload, deadline)?;
    stream.shutdown(Shutdown::Write).map_err(|e| {
        RpcCallError::AfterSend(format!("Could not finish Omarchy LocalSend request: {e}."))
    })?;

    let line = read_bounded_line(&mut stream, deadline, max_bytes).map_err(RpcCallError::AfterSend)?;
    let response: RpcResponse = serde_json::from_str(line.trim_end_matches(['\r', '\n']))
        .map_err(|e| RpcCallError::AfterSend(format!("Omarchy LocalSend returned invalid JSON: {e}.")))?;

    if response.ok {
        Ok(Some(response.result.unwrap_or(Value::Null)))
    } else {
        Err(RpcCallError::Api(format_api_error(response.error)))
    }
}

#[cfg(target_os = "linux")]
fn write_bounded(
    stream: &mut UnixStream,
    mut data: &[u8],
    deadline: Instant,
) -> Result<(), RpcCallError> {
    let mut wrote_any = false;
    let wrap = |wrote_any: bool, msg: String| {
        if wrote_any {
            RpcCallError::AfterSend(msg)
        } else {
            RpcCallError::BeforeSend(msg)
        }
    };
    while !data.is_empty() {
        let rem = remaining_timeout(deadline).map_err(|msg| wrap(wrote_any, msg))?;
        stream
            .set_write_timeout(Some(rem))
            .map_err(|e| wrap(wrote_any, format!("Could not set Omarchy LocalSend write timeout: {e}.")))?;
        match stream.write(data) {
            Ok(0) => {
                return Err(wrap(
                    wrote_any,
                    "Omarchy LocalSend controller closed the connection while writing.".into(),
                ));
            }
            Ok(n) => {
                wrote_any = true;
                data = &data[n..];
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err(wrap(
                    wrote_any,
                    "Omarchy LocalSend controller request timed out.".into(),
                ));
            }
            Err(e) => {
                return Err(wrap(
                    wrote_any,
                    format!("Could not write to Omarchy LocalSend controller: {e}."),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_bounded_line(
    stream: &mut UnixStream,
    deadline: Instant,
    max_bytes: usize,
) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; READ_CHUNK_BYTES];
    loop {
        let rem = remaining_timeout(deadline)?;
        stream
            .set_read_timeout(Some(rem))
            .map_err(|e| format!("Could not set Omarchy LocalSend read timeout: {e}."))?;
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err("Omarchy LocalSend controller response timed out.".into());
            }
            Err(e) => {
                return Err(format!(
                    "Could not read Omarchy LocalSend controller response: {e}."
                ));
            }
        };
        if n == 0 {
            return if buf.is_empty() {
                Err("Omarchy LocalSend controller closed the socket without a response.".into())
            } else {
                Err("Omarchy LocalSend controller sent an incomplete response.".into())
            };
        }
        let slice = &chunk[..n];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            if buf.len().saturating_add(pos + 1) > max_bytes {
                return Err("Omarchy LocalSend response exceeded the size limit.".into());
            }
            buf.extend_from_slice(&slice[..=pos]);
            break;
        }
        if buf.len().saturating_add(n) >= max_bytes {
            return Err("Omarchy LocalSend response exceeded the size limit.".into());
        }
        buf.extend_from_slice(slice);
    }
    String::from_utf8(buf).map_err(|_| "Omarchy LocalSend response is not valid UTF-8.".into())
}

#[cfg(target_os = "linux")]
fn format_api_error(error: Option<ApiError>) -> String {
    match error {
        Some(err) if !err.message.trim().is_empty() => err.message,
        Some(err) if !err.code.trim().is_empty() => {
            format!("Omarchy LocalSend error: {}", err.code)
        }
        _ => "Omarchy LocalSend controller rejected the request.".into(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "fc_omarchy_ls_{name}_{}_{}",
                std::process::id(),
                id
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn socket_path(&self) -> PathBuf {
            self.0.join(SOCKET_FILE_NAME)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn bind_private(socket: &Path) -> UnixListener {
        let _ = fs::remove_file(socket);
        let listener = UnixListener::bind(socket).unwrap();
        fs::set_permissions(socket, fs::Permissions::from_mode(0o600)).unwrap();
        listener
    }

    fn spawn_mock_server<F>(socket: &Path, count: usize, handler: F) -> thread::JoinHandle<Vec<Value>>
    where
        F: Fn(usize, &Value) -> Option<Vec<u8>> + Send + 'static,
    {
        let listener = bind_private(socket);
        thread::spawn(move || {
            let mut requests = Vec::with_capacity(count);
            for idx in 0..count {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: Value =
                    serde_json::from_str(line.trim_end_matches(['\r', '\n'])).unwrap();
                let reply = handler(idx, &req);
                requests.push(req);
                if let Some(bytes) = reply {
                    let _ = stream.write_all(&bytes);
                    let _ = stream.flush();
                }
            }
            requests
        })
    }

    #[test]
    fn runtime_socket_path_requires_absolute_xdg_runtime_dir() {
        assert_eq!(runtime_socket_path_from(None), None);
        assert_eq!(runtime_socket_path_from(Some(OsStr::new(""))), None);
        assert_eq!(
            runtime_socket_path_from(Some(OsStr::new("relative/dir"))),
            None
        );
        assert_eq!(
            runtime_socket_path_from(Some(OsStr::new("/run/user/1000"))),
            Some(PathBuf::from("/run/user/1000/omarchy-localsend.sock"))
        );
    }

    #[test]
    fn absent_and_stale_sockets_fallback_and_report_not_running() {
        let dir = TestDir::new("absent_stale");
        let socket = dir.socket_path();

        assert_eq!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            ),
            Ok(None)
        );
        assert_eq!(
            devices_at(
                &socket,
                true,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            ),
            Ok(None)
        );

        let err = send_validated_at(
            &socket,
            vec!["/tmp/file.txt".into()],
            "FINGERPRINT",
            current_euid(),
            SEND_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("not running"), "unexpected error: {err}");

        let err = transfer_at(
            &socket,
            "550e8400-e29b-41d4-a716-446655440000",
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("not running"), "unexpected error: {err}");

        let err = cancel_at(
            &socket,
            "550e8400-e29b-41d4-a716-446655440000",
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("not running"), "unexpected error: {err}");

        // Bind then drop the listener so the socket file stays on disk as stale.
        let stale_listener = bind_private(&socket);
        drop(stale_listener);
        assert!(socket.exists());
        assert_eq!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            ),
            Ok(None)
        );
    }

    #[test]
    fn absent_socket_in_permissive_dir_returns_none_while_present_socket_is_rejected() {
        let dir = TestDir::new("permissive");
        let socket = dir.socket_path();

        // Permissive parent directory with absent socket falls back cleanly.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o775)).unwrap();
        assert_eq!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            ),
            Ok(None)
        );

        // Symlinked parent directory with absent socket also falls back cleanly.
        let link_dir = dir.path().join("link_runtime");
        let real_sub = dir.path().join("real_runtime");
        fs::create_dir(&real_sub).unwrap();
        std::os::unix::fs::symlink(&real_sub, &link_dir).unwrap();
        assert_eq!(
            devices_at(
                &link_dir.join(SOCKET_FILE_NAME),
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            ),
            Ok(None)
        );

        // Once a socket is present in a permissive directory, authentication rejects it.
        let listener = bind_private(&socket);
        assert!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            )
            .unwrap_err()
            .contains("runtime directory is not private")
        );
        drop(listener);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn rejects_unsafe_socket_directory_file_permissions_and_peer_uid() {
        let dir = TestDir::new("security");
        let socket = dir.socket_path();

        // Regular file at socket path.
        fs::write(&socket, b"not a socket").unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            )
            .unwrap_err()
            .contains("not a Unix socket")
        );
        fs::remove_file(&socket).unwrap();

        // Symlink at socket path.
        let target = dir.path().join("real.sock");
        let real_listener = bind_private(&target);
        std::os::unix::fs::symlink(&target, &socket).unwrap();
        assert!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            )
            .unwrap_err()
            .contains("not a Unix socket")
        );
        fs::remove_file(&socket).unwrap();
        drop(real_listener);

        // Overly permissive socket mode.
        let listener = bind_private(&socket);
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            devices_at(
                &socket,
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            )
            .unwrap_err()
            .contains("not private")
        );
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();

        // Metadata UID mismatch check.
        let mismatched_uid = current_euid().wrapping_add(1);
        assert!(
            devices_at(
                &socket,
                false,
                mismatched_uid,
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            )
            .unwrap_err()
            .contains("not private")
        );
        drop(listener);

        // Real SO_PEERCRED query returns the current user's effective UID.
        let listener2 = bind_private(&socket);
        let accept_thread = thread::spawn(move || {
            let _ = listener2.accept();
        });
        let stream = UnixStream::connect(&socket).unwrap();
        let actual_uid = peer_cred_uid(&stream).unwrap();
        assert_eq!(actual_uid, current_euid());
        assert_ne!(actual_uid, mismatched_uid);
        drop(stream);
        accept_thread.join().unwrap();

        // Symlinked parent directory with a socket present is rejected.
        let link_parent = dir.path().join("sym_parent");
        std::os::unix::fs::symlink(dir.path(), &link_parent).unwrap();
        assert!(
            devices_at(
                &link_parent.join(SOCKET_FILE_NAME),
                false,
                current_euid(),
                SNAPSHOT_RPC_TIMEOUT,
                MAX_RPC_BYTES
            )
            .unwrap_err()
            .contains("not a regular directory")
        );
    }

    #[test]
    fn devices_filters_offline_and_unreachable_populates_metadata_and_refreshing() {
        let dir = TestDir::new("devices");
        let socket = dir.socket_path();

        let server = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": true,
                "result": {
                    "daemon": { "status": "running", "refreshing": true },
                    "devices": [
                        {
                            "fingerprint": "FP-ONLINE-V4",
                            "alias": "Phone",
                            "type": "mobile",
                            "model": "Pixel 9",
                            "address": { "host": "192.168.1.42", "port": 53317, "protocol": "https" },
                            "online": true
                        },
                        {
                            "fingerprint": "FP-OFFLINE",
                            "alias": "Old Laptop",
                            "type": "desktop",
                            "model": "ThinkPad",
                            "address": { "host": "192.168.1.10", "port": 53317, "protocol": "https" },
                            "online": false
                        },
                        {
                            "fingerprint": "FP-ONLINE-V6",
                            "alias": "Server",
                            "address": { "host": "fe80::1", "port": 53317, "protocol": "https" },
                            "online": true
                        },
                        {
                            "fingerprint": "FP-NO-ADDR",
                            "alias": "Unreachable",
                            "address": null,
                            "online": true
                        },
                        {
                            "fingerprint": "FP-PORT-ZERO",
                            "alias": "Zero Port",
                            "address": { "host": "192.168.1.99", "port": 0, "protocol": "https" },
                            "online": true
                        },
                        {
                            "fingerprint": "FP-EMPTY-HOST",
                            "alias": "Empty Host",
                            "address": { "host": "  ", "port": 53317, "protocol": "https" },
                            "online": true
                        }
                    ]
                }
            });
            Some(format!("{body}\n").into_bytes())
        });

        let discovery = devices_at(
            &socket,
            false,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap()
        .unwrap();
        let reqs = server.join().unwrap();
        assert_eq!(reqs, vec![json!({ "command": "snapshot" })]);
        assert_eq!(
            discovery,
            Discovery {
                refreshing: true,
                devices: vec![
                    Device {
                        alias: "Phone".into(),
                        fingerprint: "FP-ONLINE-V4".into(),
                        address: "192.168.1.42:53317".into(),
                        model: "Pixel 9".into(),
                        kind: "mobile".into(),
                    },
                    Device {
                        alias: "Server".into(),
                        fingerprint: "FP-ONLINE-V6".into(),
                        address: "[fe80::1]:53317".into(),
                        model: String::new(),
                        kind: String::new(),
                    },
                ],
            }
        );

        // Active daemon with only offline/unreachable devices returns Some(empty Discovery).
        let server_empty = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": true,
                "result": {
                    "daemon": { "status": "running", "refreshing": false },
                    "devices": [
                        { "fingerprint": "FP-OFF", "alias": "Offline", "online": false },
                        { "fingerprint": "FP-NOADDR", "alias": "NoAddr", "address": null, "online": true }
                    ]
                }
            });
            Some(format!("{body}\n").into_bytes())
        });
        let empty = devices_at(
            &socket,
            false,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap();
        server_empty.join().unwrap();
        assert_eq!(
            empty,
            Some(Discovery {
                devices: vec![],
                refreshing: false,
            })
        );
    }

    #[test]
    fn devices_refresh_sends_refresh_then_snapshot_and_honors_refreshing() {
        let dir = TestDir::new("refresh");
        let socket = dir.socket_path();

        let server = spawn_mock_server(&socket, 2, |idx, _| {
            let body = if idx == 0 {
                json!({
                    "ok": true,
                    "result": { "refreshId": "r-1", "started": true }
                })
            } else {
                json!({
                    "ok": true,
                    "result": {
                        "daemon": { "status": "running", "refreshing": true },
                        "devices": [
                            {
                                "fingerprint": "FP-1",
                                "alias": "Tablet",
                                "type": "mobile",
                                "model": "iPad",
                                "address": { "host": "10.0.0.5", "port": 53317, "protocol": "https" },
                                "online": true
                            }
                        ]
                    }
                })
            };
            Some(format!("{body}\n").into_bytes())
        });

        let discovery = devices_at(
            &socket,
            true,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap()
        .unwrap();
        let reqs = server.join().unwrap();
        assert_eq!(
            reqs,
            vec![
                json!({ "command": "refresh" }),
                json!({ "command": "snapshot" })
            ]
        );
        assert!(discovery.refreshing);
        assert_eq!(discovery.devices.len(), 1);
        assert_eq!(discovery.devices[0].fingerprint, "FP-1");
        assert_eq!(discovery.devices[0].model, "iPad");
        assert_eq!(discovery.devices[0].kind, "mobile");

        // Error from refresh is surfaced without issuing snapshot.
        let server_err = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": false,
                "error": { "code": "refresh_failed", "message": "Refresh unavailable" }
            });
            Some(format!("{body}\n").into_bytes())
        });
        let err = devices_at(
            &socket,
            true,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        server_err.join().unwrap();
        assert_eq!(err, "Refresh unavailable");
    }

    #[test]
    fn validate_and_send_support_files_and_folders_with_constraints_and_unknown_outcome() {
        assert_eq!(SEND_RPC_TIMEOUT, Duration::from_secs(35));
        assert!(SNAPSHOT_RPC_TIMEOUT < SEND_RPC_TIMEOUT);

        let dir = TestDir::new("send");
        let socket = dir.socket_path();

        let f1 = dir.path().join("first file.txt");
        let f2 = dir.path().join("-leading-dash.bin");
        let empty_folder = dir.path().join("empty_folder");
        let populated_folder = dir.path().join("populated");
        let nested_sub = populated_folder.join("sub");
        let nested_file = nested_sub.join("deep.txt");
        let link = dir.path().join("link.txt");
        let folder_with_link = dir.path().join("folder_with_link");
        fs::write(&f1, b"hello").unwrap();
        fs::write(&f2, b"world").unwrap();
        fs::create_dir(&empty_folder).unwrap();
        fs::create_dir_all(&nested_sub).unwrap();
        fs::write(&nested_file, b"nested").unwrap();
        std::os::unix::fs::symlink(&f1, &link).unwrap();
        fs::create_dir(&folder_with_link).unwrap();
        std::os::unix::fs::symlink(&f1, folder_with_link.join("inner_link.txt")).unwrap();

        assert!(omarchy_validate(&[]).is_err());
        assert!(omarchy_validate(&[PathBuf::from("rel.txt")]).is_err());
        assert!(omarchy_validate(&[dir.path().join("missing.txt")]).is_err());
        assert!(omarchy_validate(&[PathBuf::from("/")]).is_err());
        assert!(
            omarchy_validate(&[empty_folder])
                .unwrap_err()
                .contains("no regular files")
        );
        assert!(
            omarchy_validate(&[link])
                .unwrap_err()
                .contains("symbolic links")
        );
        assert!(
            omarchy_validate(&[folder_with_link])
                .unwrap_err()
                .contains("symbolic links")
        );

        // Exceeding MAX_RECURSION_DEPTH (16) is rejected.
        let mut deep = dir.path().join("deep_root");
        for level in 0..=MAX_RECURSION_DEPTH {
            deep = deep.join(format!("l{level}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("leaf.txt"), b"x").unwrap();
        assert!(
            omarchy_validate(&[dir.path().join("deep_root")])
                .unwrap_err()
                .contains("nesting exceeds")
        );

        // Exceeding MAX_SELECTED_ROOTS (256) and MAX_SELECTED_FILES (512) is rejected.
        let too_many_roots = vec![f1.clone(); MAX_SELECTED_ROOTS + 1];
        assert!(
            omarchy_validate(&too_many_roots)
                .unwrap_err()
                .contains(&MAX_SELECTED_ROOTS.to_string())
        );
        let many_files_dir = dir.path().join("many_files");
        fs::create_dir(&many_files_dir).unwrap();
        for i in 0..=MAX_SELECTED_FILES {
            fs::write(many_files_dir.join(format!("f{i:04}.txt")), b"").unwrap();
        }
        assert!(
            omarchy_validate(&[many_files_dir])
                .unwrap_err()
                .contains(&MAX_SELECTED_FILES.to_string())
        );

        assert!(validate_fingerprint("").is_err());
        assert!(validate_fingerprint("bad\nfingerprint").is_err());
        assert!(validate_fingerprint(&"A".repeat(MAX_ID_BYTES + 1)).is_err());
        assert!(validate_fingerprint("ABCDEF0123456789").is_ok());

        // Valid mixed selection of files + populated folder.
        let selection = vec![f1.clone(), f2.clone(), populated_folder.clone()];
        omarchy_validate(&selection).unwrap();
        let validated = validate_send_paths(&selection).unwrap();
        let server = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": true,
                "result": {
                    "transfer": {
                        "id": "550e8400-e29b-41d4-a716-446655440000",
                        "direction": "outgoing",
                        "state": "preparing",
                        "totalBytes": 16,
                        "completedBytes": 0,
                        "error": null
                    }
                }
            });
            Some(format!("{body}\n").into_bytes())
        });

        let transfer = send_validated_at(
            &socket,
            validated,
            "ABCDEF0123456789",
            current_euid(),
            SEND_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap();

        let reqs = server.join().unwrap();
        assert_eq!(
            reqs,
            vec![json!({
                "command": "send-files",
                "device": "ABCDEF0123456789",
                "paths": [
                    f1.to_str().unwrap(),
                    f2.to_str().unwrap(),
                    populated_folder.to_str().unwrap()
                ]
            })]
        );
        assert_eq!(
            transfer,
            Transfer {
                id: "550e8400-e29b-41d4-a716-446655440000".into(),
                state: "preparing".into(),
                completed: 0,
                total: 16,
                error: None,
            }
        );

        // Controller failure envelope is surfaced verbatim.
        let server_busy = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": false,
                "error": { "code": "outgoing_busy", "message": "An outgoing transfer is already active" }
            });
            Some(format!("{body}\n").into_bytes())
        });
        let err = send_validated_at(
            &socket,
            vec![f1.to_str().unwrap().to_owned()],
            "ABCDEF0123456789",
            current_euid(),
            SEND_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        server_busy.join().unwrap();
        assert_eq!(err, "An outgoing transfer is already active");

        // Timeout/disconnect after writing send-files reports unknown outcome clearly.
        let listener = bind_private(&socket);
        let stalled = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            thread::sleep(Duration::from_millis(250));
        });
        let err = send_validated_at(
            &socket,
            vec![f1.to_str().unwrap().to_owned()],
            "ABCDEF0123456789",
            current_euid(),
            Duration::from_millis(80),
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        stalled.join().unwrap();
        assert!(err.contains("timed out"), "unexpected error: {err}");
        assert!(
            err.contains("outcome is unknown"),
            "missing unknown-outcome warning: {err}"
        );
    }

    #[test]
    fn transfer_progress_tracks_exact_outgoing_id_only() {
        let dir = TestDir::new("transfer_progress");
        let socket = dir.socket_path();
        let target_id = "550e8400-e29b-41d4-a716-446655440010";
        let other_id = "550e8400-e29b-41d4-a716-446655440011";

        let server = spawn_mock_server(&socket, 3, move |idx, _| {
            let body = match idx {
                0 => json!({
                    "ok": true,
                    "result": {
                        "daemon": { "status": "running", "refreshing": false },
                        "devices": [],
                        "transfers": [
                            {
                                "id": target_id,
                                "direction": "incoming",
                                "state": "completed",
                                "totalBytes": 100,
                                "completedBytes": 100,
                                "error": null
                            },
                            {
                                "id": other_id,
                                "direction": "outgoing",
                                "state": "completed",
                                "totalBytes": 500,
                                "completedBytes": 500,
                                "error": null
                            },
                            {
                                "id": target_id,
                                "direction": "outgoing",
                                "state": "transferring",
                                "totalBytes": 1024,
                                "completedBytes": 512,
                                "error": null
                            }
                        ]
                    }
                }),
                1 => json!({
                    "ok": true,
                    "result": {
                        "daemon": { "status": "running", "refreshing": false },
                        "devices": [],
                        "transfers": [
                            {
                                "id": target_id,
                                "direction": "outgoing",
                                "state": "failed",
                                "totalBytes": 1024,
                                "completedBytes": 512,
                                "error": { "code": "upload_failed", "message": "Could not upload a.txt" }
                            }
                        ]
                    }
                }),
                _ => json!({
                    "ok": true,
                    "result": {
                        "daemon": { "status": "running", "refreshing": false },
                        "devices": [],
                        "transfers": [
                            {
                                "id": target_id,
                                "direction": "incoming",
                                "state": "transferring",
                                "totalBytes": 100,
                                "completedBytes": 50,
                                "error": null
                            },
                            {
                                "id": other_id,
                                "direction": "outgoing",
                                "state": "transferring",
                                "totalBytes": 200,
                                "completedBytes": 100,
                                "error": null
                            }
                        ]
                    }
                }),
            };
            Some(format!("{body}\n").into_bytes())
        });

        let active = transfer_at(
            &socket,
            target_id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap();
        assert_eq!(
            active,
            Transfer {
                id: target_id.into(),
                state: "transferring".into(),
                completed: 512,
                total: 1024,
                error: None,
            }
        );

        let failed = transfer_at(
            &socket,
            target_id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap();
        assert_eq!(
            failed,
            Transfer {
                id: target_id.into(),
                state: "failed".into(),
                completed: 512,
                total: 1024,
                error: Some("Could not upload a.txt".into()),
            }
        );

        // Neither an incoming transfer with the same ID nor another outgoing ID matches.
        let missing = transfer_at(
            &socket,
            target_id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert!(missing.contains("not found"), "unexpected error: {missing}");

        let reqs = server.join().unwrap();
        assert_eq!(
            reqs,
            vec![
                json!({ "command": "snapshot" }),
                json!({ "command": "snapshot" }),
                json!({ "command": "snapshot" }),
            ]
        );
        assert!(omarchy_transfer("").is_err());
        assert!(omarchy_transfer("bad\nid").is_err());
    }

    #[test]
    fn cancel_sends_exact_id_and_handles_errors_and_unknown_outcome() {
        let dir = TestDir::new("cancel");
        let socket = dir.socket_path();
        let target_id = "550e8400-e29b-41d4-a716-446655440020";

        let server = spawn_mock_server(&socket, 3, move |idx, _| match idx {
            0 => {
                let body = json!({
                    "ok": true,
                    "result": {
                        "transfer": {
                            "id": target_id,
                            "direction": "outgoing",
                            "state": "cancelling",
                            "totalBytes": 1024,
                            "completedBytes": 256,
                            "error": null
                        }
                    }
                });
                Some(format!("{body}\n").into_bytes())
            }
            1 => {
                let body = json!({
                    "ok": false,
                    "error": { "code": "stale_transfer", "message": "Transfer is not active" }
                });
                Some(format!("{body}\n").into_bytes())
            }
            _ => None,
        });

        cancel_at(
            &socket,
            target_id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap();

        let stale = cancel_at(
            &socket,
            target_id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert_eq!(stale, "Transfer is not active");

        let unknown = cancel_at(
            &socket,
            target_id,
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert!(
            unknown.contains("outcome is unknown"),
            "unexpected error: {unknown}"
        );

        let reqs = server.join().unwrap();
        assert_eq!(
            reqs,
            vec![
                json!({ "command": "cancel", "transfer": target_id }),
                json!({ "command": "cancel", "transfer": target_id }),
                json!({ "command": "cancel", "transfer": target_id }),
            ]
        );
        assert!(omarchy_cancel("").is_err());
        assert!(omarchy_cancel("bad\nid").is_err());
    }

    #[test]
    fn enforces_response_size_framing_utf8_json_and_timeout_bounds() {
        let dir = TestDir::new("bounds");
        let socket = dir.socket_path();

        // Empty EOF.
        let server = spawn_mock_server(&socket, 1, |_, _| None);
        let err = call_rpc_at(
            &socket,
            &RpcRequest::Snapshot {},
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            1024,
        )
        .map_err(RpcCallError::into_message)
        .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("without a response"), "unexpected error: {err}");

        // Missing newline.
        let server = spawn_mock_server(&socket, 1, |_, _| Some(br#"{"ok":true}"#.to_vec()));
        let err = call_rpc_at(
            &socket,
            &RpcRequest::Snapshot {},
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            1024,
        )
        .map_err(RpcCallError::into_message)
        .unwrap_err();
        server.join().unwrap();
        assert!(
            err.contains("incomplete response"),
            "unexpected error: {err}"
        );

        // Oversized response.
        let server = spawn_mock_server(&socket, 1, |_, _| {
            let big = format!("{}\n", "x".repeat(2048));
            Some(big.into_bytes())
        });
        let err = call_rpc_at(
            &socket,
            &RpcRequest::Snapshot {},
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            256,
        )
        .map_err(RpcCallError::into_message)
        .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("size limit"), "unexpected error: {err}");

        // Invalid UTF-8.
        let server = spawn_mock_server(&socket, 1, |_, _| Some(vec![0xff, 0xfe, b'\n']));
        let err = call_rpc_at(
            &socket,
            &RpcRequest::Snapshot {},
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            1024,
        )
        .map_err(RpcCallError::into_message)
        .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("UTF-8"), "unexpected error: {err}");

        // Invalid JSON.
        let server = spawn_mock_server(&socket, 1, |_, _| Some(b"not-json\n".to_vec()));
        let err = call_rpc_at(
            &socket,
            &RpcRequest::Snapshot {},
            current_euid(),
            SNAPSHOT_RPC_TIMEOUT,
            1024,
        )
        .map_err(RpcCallError::into_message)
        .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("invalid JSON"), "unexpected error: {err}");

        // Timeout on stalled peer.
        let listener = bind_private(&socket);
        let server = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(300));
        });
        let err = call_rpc_at(
            &socket,
            &RpcRequest::Snapshot {},
            current_euid(),
            Duration::from_millis(80),
            1024,
        )
        .map_err(RpcCallError::into_message)
        .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("timed out"), "unexpected error: {err}");
    }
}
