//! Direct Unix-socket RPC client for the Omarchy `bredda.localsend` controller daemon.
//!
//! Protocol verified against `~/.config/omarchy/plugins/bredda.localsend/controller/src`:
//! - Socket path: `$XDG_RUNTIME_DIR/omarchy-localsend.sock` (parent dir owned by the
//!   current user with `mode & 0o022 == 0`, non-symlink; socket owned by the current
//!   user with mode `0o600`).
//! - Peer authentication: `SO_PEERCRED` UID must equal `geteuid()`.
//! - Framing: one JSON request line ending in `\n` followed by write-half shutdown;
//!   one JSON response line ending in `\n`. Both sides cap messages at 8 MiB.
//! - Commands used:
//!   - `{"command":"refresh"}` (starts asynchronous discovery, returns immediately)
//!   - `{"command":"snapshot"}` (returns `{ daemon, devices, ... }`)
//!   - `{"command":"send-files","device":"<fingerprint>","paths":["<abs>", ...]}`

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
const MAX_FINGERPRINT_BYTES: usize = 256;
#[cfg(target_os = "linux")]
const RPC_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const READ_CHUNK_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    pub alias: String,
    pub fingerprint: String,
    pub address: String,
}

/// Queries the running Omarchy LocalSend controller for online devices.
///
/// Returns `Ok(None)` when running off Linux, when `XDG_RUNTIME_DIR` is absent or
/// relative, or when the controller socket is absent or stale. Returns `Ok(Some(devices))`
/// when the controller is active (including when no devices are currently online).
///
/// When `refresh` is `true`, sends a `refresh` command first to trigger asynchronous
/// discovery in the daemon and then fetches `snapshot`.
pub(crate) fn omarchy_devices(refresh: bool) -> Result<Option<Vec<Device>>, String> {
    #[cfg(target_os = "linux")]
    {
        let Some(socket) = runtime_socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
        else {
            return Ok(None);
        };
        devices_at(&socket, refresh, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = refresh;
        Ok(None)
    }
}

/// Validates local files and requests `send-files` via the Omarchy LocalSend controller.
pub(crate) fn omarchy_send(paths: &[PathBuf], fingerprint: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let validated_paths = validate_send_paths(paths)?;
        validate_fingerprint(fingerprint)?;
        let Some(socket) = runtime_socket_path_from(std::env::var_os("XDG_RUNTIME_DIR").as_deref())
        else {
            return Err("Omarchy LocalSend controller is not available (XDG_RUNTIME_DIR is not set).".into());
        };
        send_validated_at(
            &socket,
            validated_paths,
            fingerprint,
            current_euid(),
            RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (paths, fingerprint);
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
    devices: Vec<DeviceSnapshot>,
}

#[cfg(target_os = "linux")]
#[derive(Deserialize)]
struct DeviceSnapshot {
    fingerprint: String,
    alias: String,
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
fn validate_fingerprint(fingerprint: &str) -> Result<(), String> {
    if fingerprint.is_empty()
        || fingerprint.len() > MAX_FINGERPRINT_BYTES
        || fingerprint.chars().any(char::is_control)
    {
        return Err("Cannot send with Omarchy LocalSend: device fingerprint is invalid.".into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn validate_send_paths(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    super::validate_paths(paths)?;
    if paths.len() > MAX_SELECTED_ROOTS {
        return Err(format!(
            "Cannot send more than {MAX_SELECTED_ROOTS} files at once with Omarchy LocalSend."
        ));
    }
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let name = crate::fsx::display_name(path);
        let md = fs::symlink_metadata(path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => {
                format!("Cannot send \"{name}\": the file no longer exists.")
            }
            ErrorKind::InvalidInput => {
                format!("Cannot send \"{name}\": the path is invalid ({e}).")
            }
            _ => format!("Cannot send \"{name}\": {e}. Check that it is accessible and try again."),
        })?;
        if md.file_type().is_symlink() {
            return Err(format!(
                "Cannot send \"{name}\": Omarchy LocalSend does not accept symbolic links."
            ));
        }
        if !md.file_type().is_file() {
            return Err(format!(
                "Cannot send \"{name}\": Omarchy LocalSend only accepts regular local files."
            ));
        }
        let utf8 = path
            .to_str()
            .ok_or_else(|| format!("Cannot send \"{name}\": path is not valid UTF-8."))?;
        out.push(utf8.to_owned());
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn format_address(address: Option<&AddressSnapshot>) -> String {
    match address {
        Some(addr) if addr.host.contains(':') && !addr.host.starts_with('[') => {
            format!("[{}]:{}", addr.host, addr.port)
        }
        Some(addr) => format!("{}:{}", addr.host, addr.port),
        None => String::new(),
    }
}

#[cfg(target_os = "linux")]
fn devices_at(
    socket: &Path,
    refresh: bool,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Option<Vec<Device>>, String> {
    if refresh {
        let Some(res) = call_rpc_at(socket, &RpcRequest::Refresh {}, expected_uid, timeout, max_bytes)? else {
            return Ok(None);
        };
        let _ = res;
    }
    let Some(result) = call_rpc_at(socket, &RpcRequest::Snapshot {}, expected_uid, timeout, max_bytes)? else {
        return Ok(None);
    };
    let snapshot: Snapshot = serde_json::from_value(result)
        .map_err(|e| format!("Omarchy LocalSend returned an invalid snapshot: {e}."))?;
    let devices = snapshot
        .devices
        .into_iter()
        .filter(|d| d.online)
        .map(|d| Device {
            alias: d.alias,
            fingerprint: d.fingerprint,
            address: format_address(d.address.as_ref()),
        })
        .collect();
    Ok(Some(devices))
}

#[cfg(target_os = "linux")]
fn send_validated_at(
    socket: &Path,
    paths: Vec<String>,
    fingerprint: &str,
    expected_uid: u32,
    timeout: Duration,
    max_bytes: usize,
) -> Result<(), String> {
    let request = RpcRequest::SendFiles {
        device: fingerprint,
        paths,
    };
    match call_rpc_at(socket, &request, expected_uid, timeout, max_bytes)? {
        Some(_) => Ok(()),
        None => Err("Omarchy LocalSend controller is not running.".into()),
    }
}

#[cfg(target_os = "linux")]
fn connect_verified(socket: &Path, expected_uid: u32) -> Result<Option<UnixStream>, String> {
    let Some(parent) = socket.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(None);
    };
    let parent_md = match fs::symlink_metadata(parent) {
        Ok(md) => md,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Could not inspect Omarchy LocalSend runtime directory: {e}."
            ));
        }
    };
    if !parent_md.is_dir() || parent_md.file_type().is_symlink() {
        return Err("Omarchy LocalSend runtime directory is not a regular directory.".into());
    }
    if parent_md.uid() != expected_uid || parent_md.mode() & 0o022 != 0 {
        return Err("Omarchy LocalSend runtime directory is not private to the current user.".into());
    }

    let socket_md = match fs::symlink_metadata(socket) {
        Ok(md) => md,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Could not inspect Omarchy LocalSend socket: {e}."
            ));
        }
    };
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
) -> Result<Option<Value>, String> {
    let Some(mut stream) = connect_verified(socket, expected_uid)? else {
        return Ok(None);
    };

    let mut payload = serde_json::to_vec(request)
        .map_err(|e| format!("Could not serialize Omarchy LocalSend request: {e}."))?;
    if payload.len() >= max_bytes {
        return Err("Omarchy LocalSend request exceeds the size limit.".into());
    }
    payload.push(b'\n');

    let deadline = Instant::now() + timeout;
    write_bounded(&mut stream, &payload, deadline)?;
    stream
        .shutdown(Shutdown::Write)
        .map_err(|e| format!("Could not finish Omarchy LocalSend request: {e}."))?;

    let line = read_bounded_line(&mut stream, deadline, max_bytes)?;
    let response: RpcResponse = serde_json::from_str(line.trim_end_matches(['\r', '\n']))
        .map_err(|e| format!("Omarchy LocalSend returned invalid JSON: {e}."))?;

    if response.ok {
        Ok(Some(response.result.unwrap_or(Value::Null)))
    } else {
        Err(format_api_error(response.error))
    }
}

#[cfg(target_os = "linux")]
fn write_bounded(stream: &mut UnixStream, mut data: &[u8], deadline: Instant) -> Result<(), String> {
    while !data.is_empty() {
        let rem = remaining_timeout(deadline)?;
        stream
            .set_write_timeout(Some(rem))
            .map_err(|e| format!("Could not set Omarchy LocalSend write timeout: {e}."))?;
        match stream.write(data) {
            Ok(0) => {
                return Err("Omarchy LocalSend controller closed the connection while writing.".into());
            }
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return Err("Omarchy LocalSend controller request timed out.".into());
            }
            Err(e) => {
                return Err(format!("Could not write to Omarchy LocalSend controller: {e}."));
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
                let req: Value = serde_json::from_str(line.trim_end_matches(['\r', '\n'])).unwrap();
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
    fn absent_and_stale_sockets_return_none_for_devices_and_err_for_send() {
        let dir = TestDir::new("absent_stale");
        let socket = dir.socket_path();

        assert_eq!(
            devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES),
            Ok(None)
        );
        assert_eq!(
            devices_at(&socket, true, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES),
            Ok(None)
        );

        let err = send_validated_at(
            &socket,
            vec!["/tmp/file.txt".into()],
            "FINGERPRINT",
            current_euid(),
            RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        assert!(err.contains("not running"), "unexpected error: {err}");

        // Bind then drop the listener so the socket file stays on disk as stale.
        let stale_listener = bind_private(&socket);
        drop(stale_listener);
        assert!(socket.exists());
        assert_eq!(
            devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES),
            Ok(None)
        );
    }

    #[test]
    fn rejects_unsafe_socket_directory_file_permissions_and_peer_uid() {
        let dir = TestDir::new("security");
        let socket = dir.socket_path();

        // Regular file at socket path.
        fs::write(&socket, b"not a socket").unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
                .unwrap_err()
                .contains("not a Unix socket")
        );
        fs::remove_file(&socket).unwrap();

        // Symlink at socket path.
        let target = dir.path().join("real.sock");
        let real_listener = bind_private(&target);
        std::os::unix::fs::symlink(&target, &socket).unwrap();
        assert!(
            devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
                .unwrap_err()
                .contains("not a Unix socket")
        );
        fs::remove_file(&socket).unwrap();
        drop(real_listener);

        // Overly permissive socket mode.
        let listener = bind_private(&socket);
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
                .unwrap_err()
                .contains("not private")
        );
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();

        // Metadata UID mismatch check.
        let mismatched_uid = current_euid().wrapping_add(1);
        assert!(
            devices_at(&socket, false, mismatched_uid, RPC_TIMEOUT, MAX_RPC_BYTES)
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

        // World/group-writable runtime directory.
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o775)).unwrap();
        assert!(
            devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
                .unwrap_err()
                .contains("runtime directory is not private")
        );
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn devices_filters_online_only_and_handles_empty_and_ipv6() {
        let dir = TestDir::new("devices");
        let socket = dir.socket_path();

        let server = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": true,
                "result": {
                    "daemon": { "status": "running" },
                    "devices": [
                        {
                            "fingerprint": "FP-ONLINE-V4",
                            "alias": "Phone",
                            "address": { "host": "192.168.1.42", "port": 53317, "protocol": "https" },
                            "online": true
                        },
                        {
                            "fingerprint": "FP-OFFLINE",
                            "alias": "Old Laptop",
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
                            "alias": "Relay",
                            "address": null,
                            "online": true
                        }
                    ]
                }
            });
            Some(format!("{body}\n").into_bytes())
        });

        let devices = devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
            .unwrap()
            .unwrap();
        let reqs = server.join().unwrap();
        assert_eq!(reqs, vec![json!({ "command": "snapshot" })]);
        assert_eq!(
            devices,
            vec![
                Device {
                    alias: "Phone".into(),
                    fingerprint: "FP-ONLINE-V4".into(),
                    address: "192.168.1.42:53317".into(),
                },
                Device {
                    alias: "Server".into(),
                    fingerprint: "FP-ONLINE-V6".into(),
                    address: "[fe80::1]:53317".into(),
                },
                Device {
                    alias: "Relay".into(),
                    fingerprint: "FP-NO-ADDR".into(),
                    address: String::new(),
                },
            ]
        );

        // Active daemon with zero online devices returns Some(vec![]).
        let server_empty = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": true,
                "result": {
                    "daemon": { "status": "running" },
                    "devices": [
                        { "fingerprint": "FP-OFF", "alias": "Offline", "online": false }
                    ]
                }
            });
            Some(format!("{body}\n").into_bytes())
        });
        let empty = devices_at(&socket, false, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES).unwrap();
        server_empty.join().unwrap();
        assert_eq!(empty, Some(vec![]));
    }

    #[test]
    fn devices_refresh_sends_refresh_then_snapshot() {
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
                        "daemon": { "status": "running" },
                        "devices": [
                            {
                                "fingerprint": "FP-1",
                                "alias": "Tablet",
                                "address": { "host": "10.0.0.5", "port": 53317, "protocol": "https" },
                                "online": true
                            }
                        ]
                    }
                })
            };
            Some(format!("{body}\n").into_bytes())
        });

        let devices = devices_at(&socket, true, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES)
            .unwrap()
            .unwrap();
        let reqs = server.join().unwrap();
        assert_eq!(
            reqs,
            vec![json!({ "command": "refresh" }), json!({ "command": "snapshot" })]
        );
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].fingerprint, "FP-1");

        // Error from refresh is surfaced without issuing snapshot.
        let server_err = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": false,
                "error": { "code": "refresh_failed", "message": "Refresh unavailable" }
            });
            Some(format!("{body}\n").into_bytes())
        });
        let err =
            devices_at(&socket, true, current_euid(), RPC_TIMEOUT, MAX_RPC_BYTES).unwrap_err();
        server_err.join().unwrap();
        assert_eq!(err, "Refresh unavailable");
    }

    #[test]
    fn send_validates_files_and_fingerprint_and_sends_exact_payload() {
        let dir = TestDir::new("send");
        let socket = dir.socket_path();

        let f1 = dir.path().join("first file.txt");
        let f2 = dir.path().join("-leading-dash.bin");
        let folder = dir.path().join("folder");
        let link = dir.path().join("link.txt");
        fs::write(&f1, b"hello").unwrap();
        fs::write(&f2, b"world").unwrap();
        fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&f1, &link).unwrap();

        assert!(validate_send_paths(&[]).is_err());
        assert!(validate_send_paths(&[PathBuf::from("rel.txt")]).is_err());
        assert!(validate_send_paths(&[dir.path().join("missing.txt")]).is_err());
        assert!(validate_send_paths(&[folder]).is_err());
        assert!(
            validate_send_paths(&[link])
                .unwrap_err()
                .contains("symbolic links")
        );

        assert!(validate_fingerprint("").is_err());
        assert!(validate_fingerprint("bad\nfingerprint").is_err());
        assert!(validate_fingerprint(&"A".repeat(MAX_FINGERPRINT_BYTES + 1)).is_err());
        assert!(validate_fingerprint("ABCDEF0123456789").is_ok());

        let validated = validate_send_paths(&[f1.clone(), f2.clone()]).unwrap();
        let server = spawn_mock_server(&socket, 1, |_, _| {
            let body = json!({
                "ok": true,
                "result": { "transfer": { "id": "t-1", "state": "preparing" } }
            });
            Some(format!("{body}\n").into_bytes())
        });

        send_validated_at(
            &socket,
            validated,
            "ABCDEF0123456789",
            current_euid(),
            RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap();

        let reqs = server.join().unwrap();
        assert_eq!(
            reqs,
            vec![json!({
                "command": "send-files",
                "device": "ABCDEF0123456789",
                "paths": [f1.to_str().unwrap(), f2.to_str().unwrap()]
            })]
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
            RPC_TIMEOUT,
            MAX_RPC_BYTES,
        )
        .unwrap_err();
        server_busy.join().unwrap();
        assert_eq!(err, "An outgoing transfer is already active");
    }

    #[test]
    fn enforces_response_size_framing_utf8_json_and_timeout_bounds() {
        let dir = TestDir::new("bounds");
        let socket = dir.socket_path();

        // Empty EOF.
        let server = spawn_mock_server(&socket, 1, |_, _| None);
        let err = call_rpc_at(&socket, &RpcRequest::Snapshot {}, current_euid(), RPC_TIMEOUT, 1024)
            .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("without a response"), "unexpected error: {err}");

        // Missing newline.
        let server = spawn_mock_server(&socket, 1, |_, _| Some(br#"{"ok":true}"#.to_vec()));
        let err = call_rpc_at(&socket, &RpcRequest::Snapshot {}, current_euid(), RPC_TIMEOUT, 1024)
            .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("incomplete response"), "unexpected error: {err}");

        // Oversized response.
        let server = spawn_mock_server(&socket, 1, |_, _| {
            let big = format!("{}\n", "x".repeat(2048));
            Some(big.into_bytes())
        });
        let err = call_rpc_at(&socket, &RpcRequest::Snapshot {}, current_euid(), RPC_TIMEOUT, 256)
            .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("size limit"), "unexpected error: {err}");

        // Invalid UTF-8.
        let server = spawn_mock_server(&socket, 1, |_, _| Some(vec![0xff, 0xfe, b'\n']));
        let err = call_rpc_at(&socket, &RpcRequest::Snapshot {}, current_euid(), RPC_TIMEOUT, 1024)
            .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("UTF-8"), "unexpected error: {err}");

        // Invalid JSON.
        let server = spawn_mock_server(&socket, 1, |_, _| Some(b"not-json\n".to_vec()));
        let err = call_rpc_at(&socket, &RpcRequest::Snapshot {}, current_euid(), RPC_TIMEOUT, 1024)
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
        .unwrap_err();
        server.join().unwrap();
        assert!(err.contains("timed out"), "unexpected error: {err}");
    }
}
