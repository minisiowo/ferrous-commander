//! State machines and worker helpers for native Omarchy LocalSend discovery,
//! device selection, transfer progress polling, and cancellation.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::ToastKind;
use crate::background::{Polled, Task, Wake};
use crate::fsx;
use crate::localsend::{Device, Discovery, Transfer};

/// Delay between follow-up discovery queries while `daemon.refreshing` is true.
pub(crate) const LOCALSEND_REQUERY_DELAY: Duration = Duration::from_millis(600);
/// Maximum number of follow-up discovery snapshots per scan (~9 seconds).
pub(crate) const LOCALSEND_MAX_REQUERIES: u8 = 15;

/// Polling cadence for an active Omarchy LocalSend transfer.
pub(crate) const LOCALSEND_TRANSFER_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Consecutive `omarchy_transfer` errors before stopping polling and reporting failure.
pub(crate) const LOCALSEND_TRANSFER_MAX_ERRORS: u8 = 3;
/// Maximum consecutive polls allowed while stuck in `cancelling` (~7.5 seconds).
pub(crate) const LOCALSEND_MAX_CANCELLING_POLLS: u32 = 30;
/// Maximum consecutive polls with no state or byte progress (~2 minutes).
pub(crate) const LOCALSEND_MAX_STALL_POLLS: u32 = 480;
/// Absolute upper bound on polls for one transfer (~2 hours at 250 ms).
pub(crate) const LOCALSEND_MAX_TOTAL_POLLS: u32 = 28_800;

/// Abstracts LocalSend RPC and GUI calls so GUI tests can exercise real clicks,
/// keyboard shortcuts, polling, and cancellation without touching the network.
pub(crate) trait LocalSendBackend: Send + Sync + 'static {
    fn omarchy_devices(&self, refresh: bool) -> Result<Option<Discovery>, String>;
    fn omarchy_validate(&self, paths: &[PathBuf]) -> Result<(), String>;
    fn omarchy_send(&self, paths: &[PathBuf], fingerprint: &str) -> Result<Transfer, String>;
    fn omarchy_transfer(&self, id: &str) -> Result<Transfer, String>;
    fn omarchy_cancel(&self, id: &str) -> Result<(), String>;
    fn standard_send(&self, paths: &[PathBuf]) -> Result<(), String>;
}

/// Production backend delegating directly to `crate::localsend`.
pub(crate) struct RealLocalSend;

impl LocalSendBackend for RealLocalSend {
    fn omarchy_devices(&self, refresh: bool) -> Result<Option<Discovery>, String> {
        crate::localsend::omarchy_devices(refresh)
    }

    fn omarchy_validate(&self, paths: &[PathBuf]) -> Result<(), String> {
        crate::localsend::omarchy_validate(paths)
    }

    fn omarchy_send(&self, paths: &[PathBuf], fingerprint: &str) -> Result<Transfer, String> {
        crate::localsend::omarchy_send(paths, fingerprint)
    }

    fn omarchy_transfer(&self, id: &str) -> Result<Transfer, String> {
        crate::localsend::omarchy_transfer(id)
    }

    fn omarchy_cancel(&self, id: &str) -> Result<(), String> {
        crate::localsend::omarchy_cancel(id)
    }

    fn standard_send(&self, paths: &[PathBuf]) -> Result<(), String> {
        crate::localsend::send(paths)
    }
}

/// Concise summary of selected local paths (files and/or folders).
pub(crate) fn item_summary(paths: &[PathBuf]) -> String {
    if paths.len() == 1 {
        fsx::display_name(&paths[0])
    } else {
        format!("{} items", paths.len())
    }
}

/// Primary label for a device in chooser rows.
pub(crate) fn device_display_name(device: &Device) -> &str {
    let alias = device.alias.trim();
    if alias.is_empty() {
        "Unknown device"
    } else {
        alias
    }
}

/// Human-readable target label for toasts and transfer progress cards.
pub(crate) fn transfer_target_name(device: &Device) -> String {
    let alias = device.alias.trim();
    if !alias.is_empty() {
        return alias.to_string();
    }
    let address = device.address.trim();
    if !address.is_empty() {
        return address.to_string();
    }
    "the selected device".into()
}

/// Readable device type label shown alongside a device row when present.
pub(crate) fn device_kind_label(kind: &str) -> Option<String> {
    let trimmed = kind.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(match trimmed.to_ascii_lowercase().as_str() {
        "mobile" => "Mobile".into(),
        "desktop" => "Desktop".into(),
        "web" => "Web".into(),
        "headless" => "Headless".into(),
        "server" => "Server".into(),
        _ => {
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => return None,
            }
        }
    })
}

/// Secondary metadata line for a device row: model and address when present.
pub(crate) fn device_detail_line(device: &Device) -> String {
    let model = device.model.trim();
    let address = device.address.trim();
    match (model.is_empty(), address.is_empty()) {
        (false, false) => format!("{model} · {address}"),
        (false, true) => model.to_string(),
        (true, false) => address.to_string(),
        (true, true) => String::new(),
    }
}

/// Outcome of the initial worker lookup when the user triggers LocalSend.
pub(crate) enum LocalSendLookup {
    /// Omarchy daemon wasn't active (`Ok(None)`), so standard GUI launch ran.
    Standard(Result<(), String>),
    /// Omarchy daemon is active and paths validated; show the chooser.
    Discovery(Discovery),
    /// Omarchy RPC or early path validation failed; report without falling back to the GUI.
    Error(String),
}

/// Probes the Omarchy daemon, validates paths before opening the picker, triggers
/// auto-discovery on open, and falls back to the standard GUI only when the daemon is absent.
pub(crate) fn run_lookup(backend: &dyn LocalSendBackend, paths: &[PathBuf]) -> LocalSendLookup {
    match backend.omarchy_devices(false) {
        Ok(None) => LocalSendLookup::Standard(backend.standard_send(paths)),
        Err(err) => LocalSendLookup::Error(err),
        Ok(Some(initial)) => {
            if let Err(err) = backend.omarchy_validate(paths) {
                return LocalSendLookup::Error(err);
            }
            if initial.refreshing {
                return LocalSendLookup::Discovery(initial);
            }
            match backend.omarchy_devices(true) {
                Ok(Some(discovery)) => LocalSendLookup::Discovery(discovery),
                Ok(None) => LocalSendLookup::Error(
                    "Omarchy LocalSend daemon is no longer running.".into(),
                ),
                Err(err) => LocalSendLookup::Error(err),
            }
        }
    }
}

/// State for the native Omarchy LocalSend device chooser dialog.
pub(crate) struct LocalSendChooser {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) devices: Vec<Device>,
    pub(crate) refreshing: bool,
    pub(crate) error: Option<String>,
    pub(crate) selected: Option<String>,
    pub(crate) scroll_to_selected: bool,
    pub(crate) task: Option<Task<Result<Option<Discovery>, String>>>,
    pub(crate) requery_at: Option<Instant>,
    pub(crate) requeries_left: u8,
    #[cfg(test)]
    pub(crate) footer_ids: Option<(egui::Id, egui::Id)>,
    backend: Arc<dyn LocalSendBackend>,
}

impl LocalSendChooser {
    pub(crate) fn with_backend(
        paths: Vec<PathBuf>,
        discovery: Discovery,
        backend: Arc<dyn LocalSendBackend>,
    ) -> Self {
        let (refreshing, requeries_left, requery_at) = if discovery.refreshing {
            (
                true,
                LOCALSEND_MAX_REQUERIES,
                Some(Instant::now() + LOCALSEND_REQUERY_DELAY),
            )
        } else {
            (false, 0, None)
        };
        Self {
            paths,
            devices: discovery.devices,
            refreshing,
            error: None,
            selected: None,
            scroll_to_selected: false,
            task: None,
            requery_at,
            requeries_left,
            #[cfg(test)]
            footer_ids: None,
            backend,
        }
    }

    pub(crate) fn item_summary(&self) -> String {
        item_summary(&self.paths)
    }

    pub(crate) fn is_scanning(&self) -> bool {
        self.refreshing || self.task.is_some()
    }

    pub(crate) fn selected_device(&self) -> Option<&Device> {
        let fp = self.selected.as_deref()?;
        self.devices.iter().find(|d| d.fingerprint == fp)
    }

    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.devices.is_empty() {
            self.selected = None;
            self.scroll_to_selected = false;
            return;
        }
        let next = match self
            .selected
            .as_deref()
            .and_then(|fp| self.devices.iter().position(|d| d.fingerprint == fp))
        {
            Some(i) => (i as isize + delta).clamp(0, self.devices.len() as isize - 1) as usize,
            None if delta < 0 => self.devices.len() - 1,
            None => 0,
        };
        self.selected = Some(self.devices[next].fingerprint.clone());
        self.scroll_to_selected = true;
    }

    pub(crate) fn start_refresh(&mut self, wake: &Wake) {
        if self.is_scanning() {
            return;
        }
        self.error = None;
        self.requery_at = None;
        self.requeries_left = LOCALSEND_MAX_REQUERIES;
        self.refreshing = true;
        let backend = Arc::clone(&self.backend);
        self.task = Some(Task::spawn(wake, move || backend.omarchy_devices(true)));
    }

    pub(crate) fn apply_refresh(&mut self, result: Result<Option<Discovery>, String>) {
        match result {
            Ok(Some(discovery)) => {
                self.devices = discovery.devices;
                self.error = None;
                if let Some(fp) = &self.selected
                    && !self.devices.iter().any(|d| d.fingerprint == *fp)
                {
                    self.selected = None;
                }
                if discovery.refreshing {
                    if self.requeries_left > 0 {
                        self.requeries_left -= 1;
                        self.requery_at = Some(Instant::now() + LOCALSEND_REQUERY_DELAY);
                        self.refreshing = true;
                    } else {
                        self.requery_at = None;
                        self.refreshing = false;
                    }
                } else {
                    self.requery_at = None;
                    self.requeries_left = 0;
                    self.refreshing = false;
                }
            }
            Ok(None) => {
                self.apply_refresh_error("Omarchy LocalSend daemon is no longer running.".into());
            }
            Err(err) => {
                let message = if err.trim().is_empty() {
                    "Couldn't refresh nearby devices.".into()
                } else {
                    err
                };
                self.apply_refresh_error(message);
            }
        }
    }

    fn apply_refresh_error(&mut self, message: String) {
        self.error = Some(message);
        self.requery_at = None;
        self.requeries_left = 0;
        self.refreshing = false;
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context, wake: &Wake) {
        if let Some(task) = self.task.take() {
            match task.poll() {
                Polled::Running => {
                    self.task = Some(task);
                    return;
                }
                Polled::Done(result) => self.apply_refresh(result),
                Polled::Lost => {
                    self.apply_refresh_error("Device refresh stopped unexpectedly.".into());
                }
            }
        }
        if let Some(at) = self.requery_at {
            let now = Instant::now();
            if now >= at {
                self.requery_at = None;
                self.refreshing = true;
                let backend = Arc::clone(&self.backend);
                self.task = Some(Task::spawn(wake, move || backend.omarchy_devices(false)));
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(now));
            }
        }
    }
}

/// Known states reported by the Omarchy LocalSend daemon for a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferState {
    Preparing,
    Transferring,
    Cancelling,
    Completed,
    Declined,
    Cancelled,
    Failed,
    Unknown,
}

impl TransferState {
    pub(crate) fn parse(state: &str) -> Self {
        match state {
            "preparing" => Self::Preparing,
            "transferring" => Self::Transferring,
            "cancelling" => Self::Cancelling,
            "completed" => Self::Completed,
            "declined" => Self::Declined,
            "cancelled" => Self::Cancelled,
            "failed" => Self::Failed,
            _ => Self::Unknown,
        }
    }
}

/// Current lifecycle phase of a transfer initiated by Ferrous Commander.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransferPhase {
    /// Waiting for `omarchy_send` to return the transfer handle.
    Starting,
    /// Tracking the exact transfer returned by our `omarchy_send` call.
    Active(Transfer),
}

/// Toast notification produced by a transfer transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferOutcome {
    pub(crate) kind: ToastKind,
    pub(crate) message: String,
}

/// Result of polling one `LocalSendTransfer` for a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TransferPoll {
    Active(Option<TransferOutcome>),
    Finished(TransferOutcome),
}

/// Tracks one Omarchy LocalSend transfer started by Ferrous Commander.
pub(crate) struct LocalSendTransfer {
    pub(crate) uid: u64,
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) target: String,
    pub(crate) phase: TransferPhase,
    pub(crate) start_task: Option<Task<Result<Transfer, String>>>,
    pub(crate) poll_task: Option<Task<Result<Transfer, String>>>,
    pub(crate) cancel_task: Option<Task<Result<(), String>>>,
    pub(crate) cancel_requested: bool,
    pub(crate) next_poll_at: Option<Instant>,
    pub(crate) poll_errors: u8,
    pub(crate) cancelling_polls: u32,
    pub(crate) stall_polls: u32,
    pub(crate) polls_done: u32,
    backend: Arc<dyn LocalSendBackend>,
}

impl LocalSendTransfer {
    pub(crate) fn start(
        uid: u64,
        paths: Vec<PathBuf>,
        device: Device,
        wake: &Wake,
        backend: Arc<dyn LocalSendBackend>,
    ) -> Self {
        let target = transfer_target_name(&device);
        let send_paths = paths.clone();
        let fingerprint = device.fingerprint;
        let worker_backend = Arc::clone(&backend);
        let start_task = Task::spawn(wake, move || {
            worker_backend.omarchy_send(&send_paths, &fingerprint)
        });
        Self {
            uid,
            paths,
            target,
            phase: TransferPhase::Starting,
            start_task: Some(start_task),
            poll_task: None,
            cancel_task: None,
            cancel_requested: false,
            next_poll_at: None,
            poll_errors: 0,
            cancelling_polls: 0,
            stall_polls: 0,
            polls_done: 0,
            backend,
        }
    }

    pub(crate) fn item_summary(&self) -> String {
        item_summary(&self.paths)
    }

    pub(crate) fn transfer_id(&self) -> Option<&str> {
        match &self.phase {
            TransferPhase::Starting => None,
            TransferPhase::Active(t) => Some(t.id.as_str()),
        }
    }

    pub(crate) fn state(&self) -> Option<TransferState> {
        match &self.phase {
            TransferPhase::Starting => None,
            TransferPhase::Active(t) => Some(TransferState::parse(&t.state)),
        }
    }

    pub(crate) fn is_cancelling(&self) -> bool {
        self.cancel_requested
            || self.cancel_task.is_some()
            || matches!(self.state(), Some(TransferState::Cancelling))
    }

    pub(crate) fn can_cancel(&self) -> bool {
        !self.is_cancelling()
            && matches!(
                self.state(),
                Some(TransferState::Preparing | TransferState::Transferring)
            )
    }

    pub(crate) fn progress_fraction(&self) -> Option<f32> {
        let TransferPhase::Active(t) = &self.phase else {
            return None;
        };
        if TransferState::parse(&t.state) != TransferState::Transferring || t.total == 0 {
            return None;
        }
        let done = t.completed.min(t.total);
        Some((done as f64 / t.total as f64).clamp(0.0, 1.0) as f32)
    }

    pub(crate) fn status_detail(&self, mebibytes: bool) -> String {
        match &self.phase {
            TransferPhase::Starting => "Starting…".into(),
            TransferPhase::Active(t) => {
                if self.is_cancelling() {
                    return "Cancelling…".into();
                }
                match TransferState::parse(&t.state) {
                    TransferState::Preparing => "Waiting for recipient…".into(),
                    TransferState::Transferring => {
                        if t.total > 0 {
                            let done = t.completed.min(t.total);
                            let pct = ((done as f64 / t.total as f64) * 100.0).round() as u32;
                            format!(
                                "{} / {} ({pct}%)",
                                fsx::fmt_size(done, mebibytes),
                                fsx::fmt_size(t.total, mebibytes)
                            )
                        } else if t.completed > 0 {
                            fsx::fmt_size(t.completed, mebibytes)
                        } else {
                            "Transferring…".into()
                        }
                    }
                    TransferState::Cancelling => "Cancelling…".into(),
                    _ => "Finishing…".into(),
                }
            }
        }
    }

    pub(crate) fn request_cancel(&mut self, wake: &Wake) {
        if !self.can_cancel() {
            return;
        }
        let Some(id) = self.transfer_id().map(str::to_owned) else {
            return;
        };
        self.cancel_requested = true;
        let backend = Arc::clone(&self.backend);
        self.cancel_task = Some(Task::spawn(wake, move || backend.omarchy_cancel(&id)));
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context, wake: &Wake) -> TransferPoll {
        if let Some(task) = self.start_task.take() {
            match task.poll() {
                Polled::Running => {
                    self.start_task = Some(task);
                    return TransferPoll::Active(None);
                }
                Polled::Lost => {
                    return TransferPoll::Finished(
                        self.start_error("LocalSend stopped unexpectedly"),
                    );
                }
                Polled::Done(Err(err)) => {
                    return TransferPoll::Finished(self.start_error(&err));
                }
                Polled::Done(Ok(transfer)) => {
                    if let Some(done) = self.apply_initial_transfer(transfer) {
                        return TransferPoll::Finished(done);
                    }
                }
            }
        }

        let mut note = None;
        if let Some(task) = self.cancel_task.take() {
            match task.poll() {
                Polled::Running => {
                    self.cancel_task = Some(task);
                }
                Polled::Done(Ok(())) => {
                    self.cancel_requested = true;
                    if self.poll_task.is_none() {
                        self.next_poll_at = Some(Instant::now());
                    }
                }
                Polled::Done(Err(err)) => {
                    self.cancel_requested = false;
                    if self.poll_task.is_none() {
                        self.next_poll_at = Some(Instant::now());
                    }
                    note = Some(self.cancel_error(&err));
                }
                Polled::Lost => {
                    self.cancel_requested = false;
                    if self.poll_task.is_none() {
                        self.next_poll_at = Some(Instant::now());
                    }
                    note = Some(self.cancel_error("LocalSend stopped unexpectedly"));
                }
            }
        }

        if let Some(task) = self.poll_task.take() {
            match task.poll() {
                Polled::Running => {
                    self.poll_task = Some(task);
                    return TransferPoll::Active(note);
                }
                Polled::Lost => {
                    if let Some(done) = self.record_poll_error("status check stopped unexpectedly") {
                        return TransferPoll::Finished(done);
                    }
                }
                Polled::Done(Err(err)) => {
                    if let Some(done) = self.record_poll_error(&err) {
                        return TransferPoll::Finished(done);
                    }
                }
                Polled::Done(Ok(transfer)) => {
                    if let Some(done) = self.apply_poll_transfer(transfer) {
                        return TransferPoll::Finished(done);
                    }
                }
            }
        }

        if self.poll_task.is_none()
            && self.start_task.is_none()
            && let Some(at) = self.next_poll_at
        {
            let now = Instant::now();
            if now >= at {
                if let TransferPhase::Active(ref t) = self.phase {
                    self.next_poll_at = None;
                    let id = t.id.clone();
                    let backend = Arc::clone(&self.backend);
                    self.poll_task = Some(Task::spawn(wake, move || backend.omarchy_transfer(&id)));
                }
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(now));
            }
        }

        TransferPoll::Active(note)
    }

    fn apply_initial_transfer(&mut self, transfer: Transfer) -> Option<TransferOutcome> {
        let state = TransferState::parse(&transfer.state);
        if let Some(outcome) = self.terminal_outcome(state, &transfer) {
            return Some(outcome);
        }
        if transfer.id.trim().is_empty() {
            return Some(TransferOutcome {
                kind: ToastKind::Error,
                message: format!(
                    "Couldn't track LocalSend transfer to {}: missing transfer ID",
                    self.target
                ),
            });
        }
        self.phase = TransferPhase::Active(transfer);
        self.next_poll_at = Some(Instant::now() + LOCALSEND_TRANSFER_POLL_INTERVAL);
        None
    }

    fn apply_poll_transfer(&mut self, transfer: Transfer) -> Option<TransferOutcome> {
        let TransferPhase::Active(prev) = &self.phase else {
            return None;
        };
        if transfer.id != prev.id {
            return Some(TransferOutcome {
                kind: ToastKind::Error,
                message: format!(
                    "Lost track of LocalSend transfer to {}: daemon returned a different transfer",
                    self.target
                ),
            });
        }
        self.poll_errors = 0;
        let state = TransferState::parse(&transfer.state);
        if let Some(outcome) = self.terminal_outcome(state, &transfer) {
            return Some(outcome);
        }
        self.polls_done = self.polls_done.saturating_add(1);
        if state == TransferState::Cancelling {
            self.cancelling_polls = self.cancelling_polls.saturating_add(1);
        } else {
            self.cancelling_polls = 0;
        }
        let changed = transfer.state != prev.state
            || transfer.completed != prev.completed
            || transfer.total != prev.total;
        if changed {
            self.stall_polls = 0;
        } else {
            self.stall_polls = self.stall_polls.saturating_add(1);
        }
        self.phase = TransferPhase::Active(transfer);
        if self.cancelling_polls >= LOCALSEND_MAX_CANCELLING_POLLS {
            return Some(TransferOutcome {
                kind: ToastKind::Error,
                message: format!(
                    "Couldn't confirm cancellation of LocalSend transfer to {}",
                    self.target
                ),
            });
        }
        if self.stall_polls >= LOCALSEND_MAX_STALL_POLLS
            || self.polls_done >= LOCALSEND_MAX_TOTAL_POLLS
        {
            return Some(TransferOutcome {
                kind: ToastKind::Error,
                message: format!(
                    "Stopped tracking LocalSend transfer to {}: no status updates",
                    self.target
                ),
            });
        }
        self.next_poll_at = Some(Instant::now() + LOCALSEND_TRANSFER_POLL_INTERVAL);
        None
    }

    fn record_poll_error(&mut self, err: &str) -> Option<TransferOutcome> {
        self.poll_errors = self.poll_errors.saturating_add(1);
        if self.poll_errors >= LOCALSEND_TRANSFER_MAX_ERRORS {
            let trimmed = err.trim();
            let message = if trimmed.is_empty() {
                format!("Lost track of LocalSend transfer to {}", self.target)
            } else {
                format!("Lost track of LocalSend transfer to {}: {trimmed}", self.target)
            };
            return Some(TransferOutcome {
                kind: ToastKind::Error,
                message,
            });
        }
        self.next_poll_at = Some(Instant::now() + LOCALSEND_TRANSFER_POLL_INTERVAL);
        None
    }

    fn start_error(&self, err: &str) -> TransferOutcome {
        let trimmed = err.trim();
        let message = if trimmed.is_empty() {
            format!("Couldn't start LocalSend request to {}", self.target)
        } else {
            format!("Couldn't start LocalSend request to {}: {trimmed}", self.target)
        };
        TransferOutcome {
            kind: ToastKind::Error,
            message,
        }
    }

    fn cancel_error(&self, err: &str) -> TransferOutcome {
        let trimmed = err.trim();
        let message = if trimmed.is_empty() {
            format!("Couldn't cancel LocalSend transfer to {}", self.target)
        } else {
            format!("Couldn't cancel LocalSend transfer to {}: {trimmed}", self.target)
        };
        TransferOutcome {
            kind: ToastKind::Error,
            message,
        }
    }

    fn terminal_outcome(&self, state: TransferState, transfer: &Transfer) -> Option<TransferOutcome> {
        let summary = self.item_summary();
        let detail = transfer
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match state {
            TransferState::Preparing | TransferState::Transferring | TransferState::Cancelling => {
                None
            }
            TransferState::Completed => Some(TransferOutcome {
                kind: ToastKind::Success,
                message: format!("Sent {summary} to {}", self.target),
            }),
            TransferState::Declined => {
                let message = match detail {
                    Some(err) => format!("{} declined {summary}: {err}", self.target),
                    None => format!("{} declined {summary}", self.target),
                };
                Some(TransferOutcome {
                    kind: ToastKind::Error,
                    message,
                })
            }
            TransferState::Cancelled => Some(TransferOutcome {
                kind: ToastKind::Info,
                message: format!("Cancelled sending {summary} to {}", self.target),
            }),
            TransferState::Failed => {
                let message = match detail {
                    Some(err) => format!("LocalSend transfer to {} failed: {err}", self.target),
                    None => format!("LocalSend transfer to {} failed", self.target),
                };
                Some(TransferOutcome {
                    kind: ToastKind::Error,
                    message,
                })
            }
            TransferState::Unknown => {
                let raw = transfer.state.trim();
                let message = match (raw.is_empty(), detail) {
                    (false, Some(err)) => format!(
                        "LocalSend transfer to {} returned an unknown status ({raw}): {err}",
                        self.target
                    ),
                    (false, None) => format!(
                        "LocalSend transfer to {} returned an unknown status ({raw})",
                        self.target
                    ),
                    (true, Some(err)) => format!(
                        "LocalSend transfer to {} returned an unknown status: {err}",
                        self.target
                    ),
                    (true, None) => format!(
                        "LocalSend transfer to {} returned an unknown status",
                        self.target
                    ),
                };
                Some(TransferOutcome {
                    kind: ToastKind::Error,
                    message,
                })
            }
        }
    }
}
