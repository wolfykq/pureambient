//! Direct Wayland capture via `zwlr_screencopy_manager_v1`.
//!
//! [`WlrScreencopySource`] talks to the compositor directly instead of going
//! through the xdg-desktop-portal `Screenshot` call: one request/response per
//! frame, no file on disk, no PNG encoding. Measured at ~15 ms per 1080p
//! frame versus ~500 ms through the portal (see `docs/performance.md`).
//!
//! The protocol is implemented by Hyprland and wlroots-based compositors
//! (Sway, River); compositors without it (GNOME, KDE) fall back to
//! [`super::XcapSource`] through [`super::default_source`].
//!
//! Stage D limitations: monitor `x`/`y` come from `wl_output` geometry where
//! the compositor exposes it (wlroots compositors on wl_output v3 do not, so
//! coordinates are 0 there); `primary` is always `false` because the protocol
//! does not expose it; only `wl_shm` buffers are used, no DMA-BUF.

use std::collections::HashMap;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};

use ambylight_core::capture::{CaptureError, FrameView, MonitorInfo, ScreenSource};
use memmap2::MmapMut;
use wayland_client::{
    delegate_noop,
    protocol::{
        wl_buffer::WlBuffer, wl_output, wl_output::WlOutput, wl_registry, wl_shm, wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
    },
    Connection, Dispatch, QueueHandle, WEnum,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1, zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

/// Screen capture over the wlroots screencopy protocol (shm path).
///
/// Per-output shm buffers are reused across frames; a buffer is recreated
/// only when the compositor advertises different geometry or format (hotplug,
/// resolution change).
pub struct WlrScreencopySource {
    conn: Connection,
    screencopy: ZwlrScreencopyManagerV1,
    shm: WlShm,
    outputs: Vec<WaylandOutput>,
    buffers: HashMap<String, ShmBuffer>,
}

impl WlrScreencopySource {
    /// Connect to the session and verify the compositor implements the
    /// screencopy protocol.
    ///
    /// Returns [`CaptureError::Unavailable`] when there is no Wayland session
    /// or the compositor does not expose `zwlr_screencopy_manager_v1` v3
    /// (e.g. GNOME, KDE); callers fall back to [`super::XcapSource`].
    pub fn try_new() -> Result<Self, CaptureError> {
        let conn = Connection::connect_to_env()
            .map_err(|err| CaptureError::Unavailable(format!("connect to wayland: {err}")))?;
        let found = enumerate(&conn)?;
        let Some(screencopy) = found.screencopy else {
            return Err(CaptureError::Unavailable(
                "compositor does not implement zwlr_screencopy_manager_v1 v3".to_string(),
            ));
        };
        let Some(shm) = found.shm else {
            return Err(CaptureError::Unavailable(
                "compositor does not implement wl_shm".to_string(),
            ));
        };
        Ok(Self {
            conn,
            screencopy,
            shm,
            outputs: found.outputs,
            buffers: HashMap::new(),
        })
    }
}

impl ScreenSource for WlrScreencopySource {
    fn list_monitors(&mut self) -> Result<Vec<MonitorInfo>, CaptureError> {
        self.outputs = enumerate(&self.conn)?.outputs;
        Ok(self.outputs.iter().map(monitor_info).collect())
    }

    fn capture(&mut self, monitor: &str) -> Result<FrameView<'_>, CaptureError> {
        let mut index = self
            .outputs
            .iter()
            .position(|output| output.name == monitor);
        if index.is_none() {
            // Hotplug: refresh the cached output list once and retry.
            self.outputs = enumerate(&self.conn)?.outputs;
            index = self
                .outputs
                .iter()
                .position(|output| output.name == monitor);
        }
        let Some(index) = index else {
            return Err(CaptureError::MonitorNotFound(monitor.to_string()));
        };
        // Clone the handle: the capture runs on its own event queue and must
        // not hold a borrow of `self.outputs` while the buffer cache is
        // mutated.
        let output = self.outputs[index].clone();
        let mut state = CaptureState::default();
        let mut queue = self.conn.new_event_queue::<CaptureState>();
        let qh = queue.handle();
        // overlay_cursor = 0: do not composite the cursor into the frame.
        let frame = self
            .screencopy
            .capture_output(0, &output.wl_output, &qh, ());

        // Phase 1: wait for the compositor to finish announcing its supported
        // buffer formats (or for the copy to fail outright).
        while state.outcome == FrameOutcome::Pending && !state.buffer_done {
            queue
                .blocking_dispatch(&mut state)
                .map_err(dispatch_failed)?;
        }
        if state.outcome == FrameOutcome::Failed {
            return Err(CaptureError::Failed(format!(
                "capture of '{}' failed",
                output.name
            )));
        }
        if !state.buffer_done {
            return Err(CaptureError::Failed(
                "compositor never sent buffer_done".to_string(),
            ));
        }
        let Some(info) = pick_format(&state.formats) else {
            return Err(CaptureError::Failed(format!(
                "compositor advertises no usable wl_shm format for '{}'",
                output.name
            )));
        };

        // Phase 2: reuse the per-output shm buffer when it still matches the
        // advertised geometry and format; otherwise (re)create it.
        let stale = match self.buffers.get(&output.name) {
            Some(buffer) => {
                buffer.width != info.width
                    || buffer.height != info.height
                    || buffer.stride != info.stride
                    || WEnum::Value(buffer.format) != info.format
            }
            None => true,
        };
        if stale {
            let buffer = create_shm_buffer(info, &self.shm, &qh)?;
            self.buffers.insert(output.name.clone(), buffer);
        }
        let entry = &self.buffers[&output.name];
        frame.copy(&entry.buffer);

        // Phase 3: wait for the copy to land in the buffer.
        while state.outcome == FrameOutcome::Pending {
            queue
                .blocking_dispatch(&mut state)
                .map_err(dispatch_failed)?;
        }
        if state.outcome != FrameOutcome::Ready {
            return Err(CaptureError::Failed(format!(
                "capture of '{}' failed",
                output.name
            )));
        }
        let Some(format) = format_tag(entry.format) else {
            return Err(CaptureError::Failed(format!(
                "unsupported wl_shm format {:?}",
                entry.format
            )));
        };
        Ok(FrameView {
            format,
            width: entry.width,
            height: entry.height,
            stride: entry.stride as usize,
            data: &entry.mmap,
        })
    }
}

/// One connected output with its live `wl_output` proxy.
#[derive(Clone)]
struct WaylandOutput {
    wl_output: WlOutput,
    name: String,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
}

fn monitor_info(output: &WaylandOutput) -> MonitorInfo {
    MonitorInfo {
        name: output.name.clone(),
        width: output.width,
        height: output.height,
        x: output.x,
        y: output.y,
        // The screencopy protocol does not expose which output is primary.
        primary: false,
    }
}

/// What one registry enumeration found.
struct Found {
    screencopy: Option<ZwlrScreencopyManagerV1>,
    shm: Option<WlShm>,
    outputs: Vec<WaylandOutput>,
}

/// Collect globals and outputs in a single registry roundtrip.
///
/// `wl_output` is a multi-instance global, so instances are bound inside the
/// registry handler; the screencopy manager and `wl_shm` are bound the same
/// way when advertised.
fn enumerate(conn: &Connection) -> Result<Found, CaptureError> {
    let mut state = InitState::default();
    let mut queue = conn.new_event_queue::<InitState>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).map_err(dispatch_failed)?;
    // The registry handler binds wl_output instances while dispatching the
    // first roundtrip; those bind requests are queued but not flushed until
    // the next roundtrip, which is also when the compositor delivers the
    // Name/Mode/Geometry events. A second roundtrip (the libwayshot pattern)
    // guarantees the outputs are fully described before we read them.
    queue.roundtrip(&mut state).map_err(dispatch_failed)?;
    Ok(Found {
        screencopy: state.screencopy,
        shm: state.shm,
        outputs: state
            .outputs
            .into_iter()
            .filter(|output| !output.name.is_empty() && output.width > 0 && output.height > 0)
            .collect(),
    })
}

/// State for the enumeration roundtrip.
#[derive(Default)]
struct InitState {
    screencopy: Option<ZwlrScreencopyManagerV1>,
    shm: Option<WlShm>,
    outputs: Vec<WaylandOutput>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for InitState {
    fn event(
        state: &mut Self,
        proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _user_data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == "zwlr_screencopy_manager_v1" && version >= 3 {
                state.screencopy =
                    Some(proxy.bind::<ZwlrScreencopyManagerV1, _, _>(name, 3, qh, ()));
            } else if interface == "wl_shm" {
                state.shm = Some(proxy.bind::<WlShm, _, _>(name, 1, qh, ()));
            } else if interface == "wl_output" && version >= 1 {
                state.outputs.push(WaylandOutput {
                    wl_output: proxy.bind::<WlOutput, _, _>(name, version.min(4), qh, ()),
                    name: String::new(),
                    width: 0,
                    height: 0,
                    x: 0,
                    y: 0,
                });
            }
        }
    }
}

impl Dispatch<WlOutput, ()> for InitState {
    fn event(
        state: &mut Self,
        proxy: &WlOutput,
        event: wl_output::Event,
        _user_data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.iter_mut().find(|o| o.wl_output == *proxy) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => output.name = name,
            wl_output::Event::Mode { width, height, .. } => {
                output.width = width.max(0) as u32;
                output.height = height.max(0) as u32;
            }
            wl_output::Event::Geometry { x, y, .. } => {
                output.x = x;
                output.y = y;
            }
            _ => {}
        }
    }
}

// No events on these globals; they are bound only to issue requests.
delegate_noop!(InitState: ignore wl_shm::WlShm);
delegate_noop!(InitState: ignore ZwlrScreencopyManagerV1);

/// A buffer format advertised by the compositor for one capture frame.
#[derive(Clone, Copy)]
struct FormatInfo {
    format: WEnum<wl_shm::Format>,
    width: u32,
    height: u32,
    stride: u32,
}

/// Where a frame copy ended up.
#[derive(Clone, Copy, Default, PartialEq)]
enum FrameOutcome {
    #[default]
    Pending,
    Ready,
    Failed,
}

/// Per-capture dispatch state.
#[derive(Default)]
struct CaptureState {
    formats: Vec<FormatInfo>,
    buffer_done: bool,
    outcome: FrameOutcome,
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _user_data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => state.formats.push(FormatInfo {
                format,
                width,
                height,
                stride,
            }),
            zwlr_screencopy_frame_v1::Event::BufferDone => state.buffer_done = true,
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.outcome = FrameOutcome::Ready,
            zwlr_screencopy_frame_v1::Event::Failed => state.outcome = FrameOutcome::Failed,
            _ => {}
        }
    }
}

// No events on these objects; they exist only to keep references alive.
delegate_noop!(CaptureState: ignore WlShmPool);
delegate_noop!(CaptureState: ignore WlBuffer);

/// Preferred shm buffer formats, in order of preference.
///
/// Hyprland only advertises `Argb8888` for `wl_shm` screencopy (unlike
/// wlroots, which exposes `Xrgb8888`), so ARGB must stay in the list.
const PREFERRED_FORMATS: [wl_shm::Format; 3] = [
    wl_shm::Format::Xrgb8888,
    wl_shm::Format::Argb8888,
    wl_shm::Format::Abgr8888,
];

fn pick_format(formats: &[FormatInfo]) -> Option<&FormatInfo> {
    PREFERRED_FORMATS.iter().find_map(|wanted| {
        formats
            .iter()
            .find(|info| info.format == WEnum::Value(*wanted))
    })
}

/// Frame format tag for the sampler, matching the byte order in memory.
fn format_tag(format: wl_shm::Format) -> Option<&'static str> {
    match format {
        wl_shm::Format::Xrgb8888 => Some("rgba8"),
        wl_shm::Format::Argb8888 => Some("argb8"),
        wl_shm::Format::Abgr8888 => Some("bgra8"),
        _ => None,
    }
}

/// Shared-memory backing for one output, reused across frames.
struct ShmBuffer {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
    /// Keeps the memfd alive for the pool's lifetime.
    _file: OwnedFd,
    /// Read side of the shm pages the compositor writes into.
    mmap: MmapMut,
    /// Keeps the pool alive while any buffer created from it is in use.
    _pool: WlShmPool,
    buffer: WlBuffer,
}

fn create_shm_buffer(
    info: &FormatInfo,
    shm: &WlShm,
    qh: &QueueHandle<CaptureState>,
) -> Result<ShmBuffer, CaptureError> {
    let size = info.stride as usize * info.height as usize;
    if size == 0 {
        return Err(CaptureError::Failed(
            "compositor advertised a zero-sized frame".to_string(),
        ));
    }
    let format = match info.format {
        WEnum::Value(format) => format,
        WEnum::Unknown(value) => {
            return Err(CaptureError::Failed(format!(
                "unknown wl_shm format {value}"
            )));
        }
    };
    let file =
        create_shm_file(size).map_err(|err| CaptureError::Failed(format!("shm file: {err}")))?;
    let mmap = map_shm(&file).map_err(|err| CaptureError::Failed(format!("shm mmap: {err}")))?;
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        info.width as i32,
        info.height as i32,
        info.stride as i32,
        format,
        qh,
        (),
    );
    Ok(ShmBuffer {
        format,
        width: info.width,
        height: info.height,
        stride: info.stride,
        _file: file,
        mmap,
        _pool: pool,
        buffer,
    })
}

/// RAM-backed anonymous file for a `wl_shm` pool.
///
/// `wl_shm` requires a shared-memory fd; memfd is the only anonymous
/// RAM-backed option on Linux, and both `memfd_create` and taking ownership
/// of the raw fd are FFI calls, so this is the one place `unsafe` is used.
#[allow(unsafe_code)]
fn create_shm_file(size: usize) -> std::io::Result<OwnedFd> {
    let fd = unsafe {
        libc::memfd_create(
            c"ambylight".as_ptr().cast::<libc::c_char>(),
            libc::MFD_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A memfd starts empty; the backing file must be at least as large as the
    // pool or the compositor's mmap would SIGBUS on write.
    if unsafe { libc::ftruncate(fd, size as i64) } != 0 {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(err);
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Map the shm pages for reading captured pixels.
#[allow(unsafe_code)]
fn map_shm(file: &OwnedFd) -> std::io::Result<MmapMut> {
    unsafe { MmapMut::map_mut(file) }
}

fn dispatch_failed(err: wayland_client::DispatchError) -> CaptureError {
    CaptureError::Failed(format!("wayland dispatch: {err}"))
}
