//! GigE Vision (GEV) camera source — pure Rust, no C/system dependencies.
//!
//! Transport is provided by the app-owned [`crate::gige`] module (GVCP
//! discovery + control, GVSP stream parsing and reassembly, NIC/socket
//! helpers) — a synchronous, std-socket implementation with no async runtime.
//! GenICam feature access (Exposure, Gain, Width/Height, PixelFormat,
//! AcquisitionStart/Stop, …) is provided by `cameleon-genapi`, which parses the
//! camera's GenICam XML and interprets its feature nodes; its register
//! reads/writes are bridged onto the GVCP [`Device`] via a small synchronous
//! adapter.
//!
//! This module owns a self-contained control thread that services GenICam
//! commands and heartbeats, plus a dedicated receive thread that drains the
//! GVSP socket and reassembles frames. The control thread decodes each complete
//! raw frame into [`FrameData`] on the shared `frame_tx` channel. Every GVCP
//! call is a direct blocking transaction — no `block_on`, no tokio.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, select, Receiver, Sender};

use cameleon_genapi::elem_type::{IntegerRepresentation, Visibility};
use cameleon_genapi::interface::ICategoryKind;
use cameleon_genapi::store::{DefaultCacheStore, DefaultNodeStore, DefaultValueStore, NodeId, NodeStore};
use cameleon_genapi::{GenApiError, ValueCtxt};

use crate::gige::gvcp::{self, Device, DeviceInfo, ResendSender};
use crate::gige::gvsp::{self, FrameAssembly, GvspPacket};
use crate::gige::nic::{self, GvspSocket, Iface, RecvBuf};
use crate::gige::platform;

use crate::{FrameData, LogEntry};

/// GVCP Control Channel Privilege register — re-read periodically as a heartbeat
/// so the camera does not reclaim control from us.
const CCP_REGISTER: u32 = 0x0a00;
/// The CCP "control access" bit we hold while streaming (aravis
/// `ARV_GVBS_CONTROL_CHANNEL_PRIVILEGE_CONTROL = 1 << 1`). If a readback shows
/// it clear, another application has taken control.
const CCP_CONTROL_BIT: u32 = 1 << 1;
/// How many consecutive heartbeat reads may fail (or read back with our control
/// bit clear) before the session is torn down. A single dropped GVCP datagram
/// no longer kills a working stream; aravis likewise retries for several
/// seconds. At the 1 s cadence this tolerates ~3 s of trouble.
const HEARTBEAT_FAILURE_TOLERANCE: usize = 3;
/// Bootstrap `GevHeartbeatTimeout` (ms): how long a control lease outlives the
/// application that stopped heartbeating.
const HEARTBEAT_TIMEOUT_REGISTER: u32 = 0x0938;
/// Longest the connect will wait for a stale control lease to lapse. The wait
/// is normally the camera's own heartbeat timeout plus a margin (3 s on the
/// Hawk); this only bounds a camera that reports something silly.
const CLAIM_WAIT_MAX: Duration = Duration::from_secs(5);
const CLAIM_RETRY: Duration = Duration::from_millis(250);
/// Bootstrap "First URL" register pointing at the on-device GenICam XML.
const FIRST_URL_REGISTER: u64 = 0x0200;
/// Heartbeat period. GigE devices default to a ~3 s heartbeat timeout.
const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(1000);
/// How often to re-read non-writable (telemetry) feature values so the UI
/// shows live temperature, status, etc.
const TELEMETRY_INTERVAL: Duration = Duration::from_secs(2);
/// Stream channel index (single-channel cameras use 0).
const STREAM_CHANNEL: u32 = 0;

/// Spare decode buffers the frame pool holds. A handful covers the frames in
/// flight (one displayed, one decoding, up to two queued in the frame channel);
/// beyond that, returned buffers are simply dropped rather than growing the pool.
const FRAME_POOL_CAPACITY: usize = 4;
/// How long to wait for stream packets before returning to service commands.
const POLL_TIMEOUT: Duration = Duration::from_millis(200);
/// The receive socket's read timeout: how long the receive thread can sit in
/// a receive with the stream idle before it services resend timers, so a
/// retry is never later than this.
const RX_POLL_TIMEOUT: Duration = Duration::from_millis(10);
/// How long an in-flight frame may take to reassemble before being abandoned.
const FRAME_DEADLINE: Duration = Duration::from_millis(1000);
/// Stream channel 0 source-port register (`GevSCSP`): the UDP port the camera
/// transmits GVSP from once the channel is open (0 = unspecified).
const SCSP_REGISTER: u32 = 0x0d1c;
/// Bytes of a GVSP data packet that are not image payload: IPv4 (20), UDP (8)
/// and the GVSP header (8). `GevSCPSPacketSize` is the *full IP datagram*
/// size, so the image bytes per packet (the stride reassembly places packets
/// at) is `packet_size` minus 36. viva-gige 0.2 reported the UDP payload
/// instead, so this used to subtract 8; that silent semantic change truncated
/// every frame.
const GVSP_PACKET_OVERHEAD: u32 = 20 + 8 + 8;
/// How long after AcquisitionStart to wait before warning that no packets (or
/// no complete frame) have arrived, with the likely causes.
const SILENCE_GRACE: Duration = Duration::from_secs(3);
/// GVSP socket receive buffer to request (the OS may grant less). Windows
/// honors large requests, so ask for more there — at 5 GigE, 64 MiB is only
/// ~100 ms of slack, 256 MiB rides out longer scheduling stalls. macOS
/// (kern.ipc.maxsockbuf, ~8 MiB) and Linux (net.core.rmem_max) clamp anyway,
/// so a bigger number costs them nothing.
#[cfg(windows)]
const RECV_BUFFER_REQUEST: usize = 256 << 20;
#[cfg(not(windows))]
const RECV_BUFFER_REQUEST: usize = 64 << 20;
/// Stream channel 0 inter-packet delay register (`GevSCPD`), in timestamp ticks.
const SCPD_REGISTER: u32 = 0x0d08;
/// Stream channel 0 destination address register (`GevSCDA`). Read back in the
/// silence diagnostic: if it still holds our host IP, the stream was
/// configured and the silence is the camera's, not a lost configuration.
const SCDA_REGISTER: u32 = 0x0d18;
/// Stream channel 0 host-port register (`GevSCPHostPort`). Raw-writing this to
/// 0 is how aravis stops a stream channel (it tells the camera the
/// destination is gone) without touching any other register.
const SCP_HOSTPORT_REGISTER: u32 = 0x0d00;

/// An on/off knob read from the environment, defaulting to `default` when the
/// variable is unset. `1`/`true`/`yes`/`on` (case-insensitive) is on, anything
/// else is off. Used to A/B the connect and teardown sequences against a
/// camera whose stream engine wedges (see the `GEV_STOP_*` / `GEV_TLLOCK`
/// diagnostics in the connect log).
fn env_on(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"),
        Err(_) => default,
    }
}
/// Packet resend, the policy eBUS applies: a gap is requested as soon as the
/// packet after it arrives (after `RESEND_DELAY`, for a reordered packet to
/// show up), re-requested every `RESEND_RETRY` until `RESEND_ATTEMPTS` are
/// spent, and a block whose transmission ended is held open for the
/// retransmissions — `RESEND_PENDING_MAX` such blocks at once, since cameras
/// buffer only a frame or two — until `RESEND_WINDOW` after it ended.
/// `GEV_RESEND_ATTEMPTS` / `GEV_RESEND_RETRY_MS` override the timing at run
/// time; `GEV_RESEND=0` turns resend off.
const RESEND_DELAY: Duration = Duration::from_millis(1);
const RESEND_RETRY: Duration = Duration::from_millis(25);
const RESEND_ATTEMPTS: u32 = 3;
const RESEND_PENDING_MAX: usize = 4;
const RESEND_WINDOW: Duration = Duration::from_millis(250);
/// Packet resend: a block with more distinct gaps than this is given up
/// rather than asked for — each gap is a control-channel datagram, and a
/// link losing that much of a frame is not one retransmission will repair.
const RESEND_MAX_GAPS: usize = 64;
/// Packet resend: gaps this close are merged into one request.
const RESEND_COALESCE_GAP: u32 = 4;
/// Packet resend: requests after which, with no packet ever recovered, the
/// log says the camera is not honoring them.
const RESEND_SILENT_AFTER: u64 = 20;

// ── Public types ────────────────────────────────────────────────────────────

/// A discovered GigE Vision camera. `id` is a stable, hashable identity (the MAC
/// rendered as hex) used by the app's `CameraSource::Gev(String)`.
#[derive(Clone)]
pub struct GevDeviceInfo {
    pub ip: Ipv4Addr,
    pub model: String,
    pub manufacturer: String,
    pub id: String,
}

impl GevDeviceInfo {
    pub fn display_name(&self) -> String {
        match (self.manufacturer.is_empty(), self.model.is_empty()) {
            (false, false) => format!("{} {}", self.manufacturer, self.model),
            (_, false) => self.model.clone(),
            _ => format!("GigE @ {}", self.ip),
        }
    }
}

/// What kind of GenICam feature a control maps to, controlling how the UI renders it.
/// How a GenICam feature maps to a UI widget.
#[derive(Clone, PartialEq)]
pub enum GevControlKind {
    /// Integer feature with [min, max] (in `value`/`min`/`max`).
    Integer,
    /// Integer feature representing an IPv4 address (network byte order in
    /// `value`); rendered as four octet boxes.
    IpV4,
    /// Integer feature representing a MAC address (lower 48 bits of `value`);
    /// rendered as hex text.
    MacAddr,
    /// Float feature with [min, max] (in `fvalue`/`fmin`/`fmax`).
    Float,
    /// Enumeration: symbolic options; `value` is the selected index.
    Enumeration(Vec<String>),
    /// Boolean feature; `value` is 0/1.
    Boolean,
    /// Command (button); ignores value.
    Command,
    /// Read-only float display (e.g. DeviceTemperature) — no editable range.
    ReadOnly,
}

/// A UI-facing control descriptor built from the camera's GenICam feature tree.
#[derive(Clone)]
pub struct GevControl {
    /// GenICam feature node name (used to set the value back on the camera).
    pub name: String,
    pub display: String,
    /// GenICam category (used to group controls in the UI).
    pub category: String,
    pub kind: GevControlKind,
    pub unit: String,
    pub value: i64,
    pub min: i64,
    pub max: i64,
    pub fvalue: f64,
    pub fmin: f64,
    pub fmax: f64,
    pub writable: bool,
    /// Changing this feature requires stopping/restarting acquisition (e.g.
    /// PixelFormat, Width/Height, binning).
    pub needs_restart: bool,
    /// For IpV4/MacAddr kinds: the camera reports the address byte-swapped
    /// relative to the GigE convention (first octet in the most significant
    /// byte), so the UI must reverse byte order when displaying/composing.
    pub ip_swapped: bool,
}

/// Commands from the UI thread to the capture thread.
pub enum GevCmd {
    /// Set an integer feature by node name.
    SetInt(String, i64),
    /// Set a float feature by node name.
    SetFloat(String, f64),
    /// Set an enumeration feature by node name to a symbolic value.
    SetEnum(String, String),
    /// Set a boolean feature by node name.
    SetBool(String, bool),
    /// Execute a command feature by node name.
    Execute(String),
    /// Halt acquisition but keep the session — control, socket and stream
    /// channel all stay up, exactly as the GenICam AcquisitionStop command
    /// does. Resume with `Resume`. Avoids the full teardown that wedges some
    /// cameras' stream engines (the Photonic Science Hawk among them).
    Pause,
    /// Resume acquisition on a paused session (GenICam AcquisitionStart).
    Resume,
    Stop,
}

/// Software-pipeline frame-drop counters for one GEV capture, distinct from
/// network loss. Shared between the capture thread (writer) and the UI (reader).
#[derive(Default)]
pub struct GevDropStats {
    /// Complete frames dropped at the receive→control handoff (mirror of
    /// `RxShared::raw_dropped`, republished here for the UI).
    pub rx_to_control: AtomicU64,
    /// Decoded frames dropped because the control→UI channel was full.
    pub control_to_ui: AtomicU64,
    /// Raw frames whose decode + stats were skipped because the UI channel was
    /// already full and recording was off — the frame would have been dropped
    /// anyway, so the work was skipped.
    pub decode_skipped: AtomicU64,
}

/// Handle to a running GEV capture. Mirrors `camera::CameraHandle`.
pub struct GevHandle {
    pub controls: Vec<GevControl>,
    pub cmd_tx: Sender<GevCmd>,
    /// Refreshed control snapshots pushed by the capture thread (so flipping an
    /// `Auto` toggle live-unlocks its companion value control in the UI).
    pub controls_rx: Receiver<Vec<GevControl>>,
    /// Software-pipeline drop counters, surfaced in the UI's Statistics panel.
    pub drop_stats: Arc<GevDropStats>,
    /// Running total of GVSP datagram bytes received (mirror of
    /// `RxShared::bytes`); the UI derives a smoothed receive rate from deltas.
    pub received_bytes: Arc<AtomicU64>,
    /// Set by the UI while recording so the capture thread never skips a
    /// frame's decode (the recorder wants every frame it can get).
    pub recording: Arc<AtomicBool>,
    /// Return path for spent `u16` decode buffers. The UI thread sends a frame's
    /// inner `Vec<u16>` here once it replaces the frame and holds the only
    /// reference; the capture thread reuses it, so a warm pipeline decodes with
    /// no per-frame allocation. Bounded and non-blocking on both ends — a full
    /// pool just drops the returned buffer.
    pub buffer_return: Sender<Vec<u16>>,
    join_handle: Option<JoinHandle<()>>,
}

impl GevHandle {
    /// Stop acquisition and join the capture thread.
    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(GevCmd::Stop);
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for GevHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(GevCmd::Stop);
        if let Some(jh) = self.join_handle.take() {
            let _ = jh.join();
        }
    }
}

// ── Discovery ─────────────────────────────────────────────────────────────--

/// Discover GigE Vision cameras on all interfaces. Returns an empty vec on error.
pub fn enumerate() -> Vec<GevDeviceInfo> {
    gvcp::discover_all(Duration::from_millis(1200))
        .into_iter()
        .map(device_info_to_gev)
        .collect()
}

fn device_info_to_gev(d: DeviceInfo) -> GevDeviceInfo {
    let id = d
        .mac
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join(":");
    GevDeviceInfo {
        ip: d.ip,
        model: d.model.unwrap_or_default(),
        manufacturer: d.manufacturer.unwrap_or_default(),
        id,
    }
}

// ── GenICam node store + value context bundle ───────────────────────────────

/// The parsed GenICam model plus the value/cache context needed to evaluate it.
struct GenApi {
    store: DefaultNodeStore,
    ctxt: ValueCtxt<DefaultValueStore, DefaultCacheStore>,
}

/// Synchronous [`cameleon_genapi::Device`] bridge over the GVCP control channel.
/// Borrows the device owned by the control thread and issues each GenApi
/// register access as a direct blocking GVCP transaction.
struct DeviceBridge<'a> {
    dev: &'a mut Device,
}

impl<'a> cameleon_genapi::Device for DeviceBridge<'a> {
    fn read_mem(
        &mut self,
        address: i64,
        buf: &mut [u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let data = self.dev.read_mem(address as u64, buf.len())?;
        let n = buf.len().min(data.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(())
    }

    fn write_mem(
        &mut self,
        address: i64,
        data: &[u8],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.dev.write_mem(address as u64, data)?;
        Ok(())
    }
}

/// Features whose change alters frame geometry or encoding, so acquisition
/// must stop/restart for the new GVSP leader to take effect.
const RESTART_FEATURES: &[&str] = &[
    "PixelFormat", "Width", "Height", "OffsetX", "OffsetY",
    "BinningVertical", "BinningHorizontal",
];

/// Whether changing a feature requires an acquisition stop/restart.
fn needs_restart(name: &str) -> bool {
    RESTART_FEATURES.contains(&name)
}

/// A float range is usable for a slider only if finite and not absurdly wide
/// (some GenICam floats report ±1e308 when unbounded).
fn sane_range(lo: f64, hi: f64) -> bool {
    lo.is_finite() && hi.is_finite() && hi > lo && (hi - lo) < 1e12
}

// ── Start ────────────────────────────────────────────────────────────────--

/// Open a GigE camera, configure full-frame mono acquisition, start streaming,
/// and spawn the capture thread.
pub fn start_camera(
    info: &GevDeviceInfo,
    frame_tx: Sender<FrameData>,
    log_tx: Sender<LogEntry>,
) -> anyhow::Result<GevHandle> {
    // A camera connected by bare IP carries no identity; ask it directly
    // (unicast discovery gets through hosts that drop broadcast replies) so
    // the log and diagnostics can name it.
    let name = if info.model.is_empty() {
        gvcp::discover_unicast(info.ip, gvcp::GVCP_PORT, Duration::from_millis(300))
            .map(|d| GevDeviceInfo { ip: d.ip, model: d.model.unwrap_or_default(), manufacturer: d.manufacturer.unwrap_or_default(), id: info.id.clone() }.display_name())
            .unwrap_or_else(|| info.display_name())
    } else {
        info.display_name()
    };
    start_camera_at(
        SocketAddr::new(IpAddr::V4(info.ip), gvcp::GVCP_PORT),
        name,
        frame_tx,
        log_tx,
    )
}

/// IP + UDP header overhead: a received test-packet payload is the requested
/// packet size minus the IP (20) and UDP (8) headers (aravis
/// `ARV_GVSP_PACKET_UDP_OVERHEAD`).
const PACKET_PROBE_UDP_OVERHEAD: u32 = 28;
/// Smallest packet size the probe will settle for — a conservative IPv4 floor
/// every path carries. Below this we do not bother probing.
const PACKET_PROBE_FLOOR: u32 = 576;
/// Per candidate, fire the test packet up to this many times, waiting for a
/// reply between fires (aravis fires up to 3). One arrival is enough.
const PACKET_PROBE_FIRES: usize = 3;
/// How long to wait for the test packet after each fire.
const PACKET_PROBE_WAIT: Duration = Duration::from_millis(60);

/// Whether a test packet of `candidate` bytes fired now arrives on `socket`
/// from `cam_ip`. Fires up to [`PACKET_PROBE_FIRES`] times, draining any
/// late/stale packets whose size does not match the expected `candidate - 28`
/// payload (aravis' `test_packet_check`). A write failure (the camera does not
/// implement fire-test) counts as "did not arrive" so the probe falls back.
fn test_packet_arrives(
    dev: &mut Device,
    socket: &GvspSocket,
    rb: &mut RecvBuf,
    channel: u32,
    candidate: u32,
    cam_ip: Ipv4Addr,
) -> bool {
    let want = candidate.saturating_sub(PACKET_PROBE_UDP_OVERHEAD) as usize;
    for _ in 0..PACKET_PROBE_FIRES {
        if dev.fire_test_packet(channel, candidate).is_err() {
            return false;
        }
        let deadline = Instant::now() + PACKET_PROBE_WAIT;
        while Instant::now() < deadline {
            match rb.next_datagram(socket) {
                // A datagram from the camera of the size we asked for: the path
                // carries `candidate`. Other datagrams (late packets from an
                // earlier candidate) are drained until the deadline.
                Ok((data, src)) if src.ip() == IpAddr::V4(cam_ip) && data.len() == want => return true,
                Ok(_) => continue,
                Err(_) => break, // timed out; fire again
            }
        }
    }
    false
}

/// Probe the largest GVSP packet size the *path* to the camera actually
/// carries (aravis `auto_packet_size`), leaving that size in `GevSCPSPacketSize`.
/// Runs after the stream destination/host-port are set (so the test packet is
/// routed to `socket`) and before acquisition starts. Returns the size settled
/// on. `ceil` is the MTU-derived size already negotiated; on an inconclusive
/// probe (a camera that ignores fire-test packets — some do) the register is
/// restored to `ceil` and that is returned, so the stream is never left
/// unconfigured and the default never regresses.
fn probe_packet_size(
    dev: &mut Device,
    socket: &GvspSocket,
    channel: u32,
    ceil: u32,
    cam_ip: Ipv4Addr,
    log_tx: &Sender<LogEntry>,
) -> u32 {
    if ceil < PACKET_PROBE_FLOOR {
        return ceil; // a sub-576 link: nothing to search
    }
    let mut rb = RecvBuf::new();
    // Widen the read timeout for the duration of the probe, then restore it.
    let _ = socket.set_read_timeout(Some(PACKET_PROBE_WAIT));
    let chosen = gvcp::largest_carried_packet_size(PACKET_PROBE_FLOOR, ceil, |candidate| {
        test_packet_arrives(dev, socket, &mut rb, channel, candidate, cam_ip)
    });
    let _ = socket.set_read_timeout(Some(RX_POLL_TIMEOUT));

    match chosen {
        Some(size) => {
            // Settle on the probed size, flag bits cleared.
            match dev.set_stream_packet_size(channel, size) {
                Ok(()) => {
                    let _ = log_tx.try_send(LogEntry::info(format!(
                        "GigE: probed max packet size = {size} (path carries it)"
                    )));
                    size
                }
                Err(e) => {
                    let _ = log_tx.try_send(LogEntry::warn(format!(
                        "GigE: probe chose {size} but writing it back failed ({e}); keeping {ceil}"
                    )));
                    let _ = dev.set_stream_packet_size(channel, ceil);
                    ceil
                }
            }
        }
        None => {
            // Inconclusive: restore a clean register at the MTU-derived size
            // (clearing any do-not-fragment bit our fires may have left).
            let _ = dev.set_stream_packet_size(channel, ceil);
            let _ = log_tx.try_send(LogEntry::info(format!(
                "GigE: packet-size probe inconclusive (camera did not answer test packets); \
                 using MTU-derived size {ceil}"
            )));
            ceil
        }
    }
}

/// Open a GigE camera addressed by an explicit GVCP `SocketAddr`. `start_camera`
/// wraps this with the well-known port; tests use it to target a simulator on a
/// non-standard port.
pub(crate) fn start_camera_at(
    gvcp_addr: SocketAddr,
    cam_name: String,
    frame_tx: Sender<FrameData>,
    log_tx: Sender<LogEntry>,
) -> anyhow::Result<GevHandle> {
    let ip = match gvcp_addr.ip() {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(_) => anyhow::bail!("IPv6 GigE addresses are not supported"),
    };

    // Connect + claim exclusive control. A control lease outlives the
    // application that held it by the camera's heartbeat timeout, and this
    // app reconnects to its last camera the moment it launches, so an
    // ACCESS_DENIED right after a relaunch (or after a tool that claimed
    // control exited) is normal: wait the lease out before giving up.
    let mut dev = Device::open(gvcp_addr).map_err(|e| anyhow::anyhow!("GVCP open {gvcp_addr}: {e}"))?;
    let lease = dev
        .read_register(HEARTBEAT_TIMEOUT_REGISTER)
        .map(|ms| Duration::from_millis(ms as u64) + Duration::from_millis(500))
        .unwrap_or(CLAIM_WAIT_MAX)
        .min(CLAIM_WAIT_MAX);
    let claim_deadline = Instant::now() + lease;
    let mut waited = false;
    loop {
        match dev.claim_control() {
            Ok(()) => break,
            Err(gvcp::GvcpError::Status(gvcp::Status::AccessDenied)) if Instant::now() < claim_deadline => {
                if !waited {
                    waited = true;
                    let _ = log_tx.try_send(LogEntry::info(format!(
                        "GigE: {cam_name} is held by another application, or by a session that just ended; \
                         waiting up to {:.1} s for the lease to lapse",
                        lease.as_secs_f64()
                    )));
                }
                std::thread::sleep(CLAIM_RETRY);
            }
            Err(e) => return Err(anyhow::anyhow!("GVCP claim control: {e}")),
        }
    }
    let _ = log_tx.try_send(LogEntry::info(format!("GigE: claimed control of {cam_name}")));

    // Fetch + parse the GenICam XML.
    let mut genapi = match load_genapi(&mut dev) {
        Ok(g) => Some(g),
        Err(e) => {
            let _ = log_tx.try_send(LogEntry::warn(format!(
                "GigE: GenICam XML unavailable ({e}); controls disabled, streaming whatever the camera emits"
            )));
            None
        }
    };

    // Configure mono full-frame acquisition and read back geometry, then build
    // the control list. All GVCP access here is a direct blocking transaction.
    let mut controls = Vec::new();
    if let Some(g) = genapi.as_mut() {
        // `GEV_PRESTOP=1`: send AcquisitionStop and unlock the transport before
        // configuring, for a camera a previous session left acquiring. Opt-in
        // while its effect on the Hawk is being established.
        if std::env::var("GEV_PRESTOP").is_ok_and(|v| v.trim() == "1") {
            let _ = log_tx.try_send(LogEntry::info("GigE: GEV_PRESTOP=1: AcquisitionStop + TLParamsLocked=0 before configuring".into()));
            execute_command(g, &mut dev, "AcquisitionStop", &log_tx);
            set_int_feature(g, &mut dev, "TLParamsLocked", 0, &log_tx);
        }
        // best-effort configuration; ignore individual feature failures.
        configure_acquisition(g, &mut dev, &log_tx);
        controls = build_controls(g, &mut dev, ip);
    }

    // Negotiate the GVSP stream channel against our receiving interface. Route
    // the probe over the same GVCP port so a simulator on a loopback port is
    // reached on the interface it actually answers on.
    let iface = Iface::from_ipv4(nic::local_ipv4_towards(ip, gvcp_addr.port())).ok();
    // Bind the GVSP receive socket first, then point the camera at it. Ask for a
    // large receive buffer: a frame arrives as a line-rate burst and the buffer
    // is the only slack the receive thread has. The OS clamps (macOS
    // kern.ipc.maxsockbuf, Linux net.core.rmem_max, Windows grants it); log
    // what we actually got.
    let bind_ip = iface
        .as_ref()
        .and_then(|i| i.ipv4())
        .map(IpAddr::V4)
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let (socket, recv_buffer) = nic::bind_gvsp_socket(bind_ip, RECV_BUFFER_REQUEST, RX_POLL_TIMEOUT)?;
    let local_port = socket.local_addr()?.port();

    // Optional cap on the GVSP packet size (bytes, full IP datagram), e.g. to
    // force 1500 on a jumbo-capable NIC whose path can't actually carry jumbo
    // frames. Cameras that can't carry the negotiated size stream nothing.
    let packet_cap: Option<u32> = std::env::var("GEV_PACKET_SIZE")
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let stream_params = dev
        .negotiate_stream(
            STREAM_CHANNEL,
            iface.as_ref().ok_or_else(|| anyhow::anyhow!("no usable network interface for GigE streaming"))?,
            local_port,
            packet_cap,
        )
        .map_err(|e| anyhow::anyhow!("GVSP stream negotiation: {e}"))?;

    // Auto packet-size probe (aravis `auto_packet_size`): with the stream
    // destination now set, ask the camera to fire test packets of decreasing
    // size until one actually reaches us, and settle `GevSCPSPacketSize` on the
    // largest that the path carries. Skipped when GEV_PACKET_SIZE hard-caps the
    // size (the cap is honoured verbatim) and is opt-in via GEV_PROBE_PACKET_SIZE=1 (off by default; it prevents
    // the Hawk from streaming). A camera that ignores fire-test packets falls
    // back cleanly to the MTU-derived size, so the Hawk (jumbo path) never
    // regresses.
    // Opt-in (GEV_PROBE_PACKET_SIZE=1): the fire-test probe stops the Photonic
    // Science Hawk from streaming at all on the bench, so the default keeps the
    // MTU-derived size. Enable it for a path where jumbo is negotiated but a
    // switch/adapter cannot carry it (the probe would step the size down).
    let probe_on = std::env::var("GEV_PROBE_PACKET_SIZE").is_ok_and(|v| v.trim() == "1");
    if probe_on && packet_cap.is_none() {
        probe_packet_size(&mut dev, &socket, STREAM_CHANNEL, stream_params.packet_size, ip, &log_tx);
    }

    // A camera may silently clamp the requested size; the wire follows what the
    // register actually holds, so read it back over raw GVCP (not GenApi, whose
    // cache the raw write bypassed). The readback also reflects the probe.
    let effective_packet_size = dev
        .get_stream_packet_size(STREAM_CHANNEL)
        .ok()
        .filter(|&v| v > GVSP_PACKET_OVERHEAD)
        .unwrap_or(stream_params.packet_size);
    let packet_payload = gvsp_stride(effective_packet_size);
    // GEV_SCPD=<ticks> overrides the inter-packet delay (GevSCPD). A camera
    // that bursts faster than the host NIC absorbs loses packets below the
    // socket; spacing packets out trades frame rate for completeness.
    if let Some(ticks) = std::env::var("GEV_SCPD").ok().and_then(|s| s.trim().parse::<u32>().ok()) {
        match dev.write_register(SCPD_REGISTER, ticks) {
            Ok(()) => { let _ = log_tx.try_send(LogEntry::info(format!("GigE: packet delay set to {ticks} ticks (GEV_SCPD)"))); }
            Err(e) => { let _ = log_tx.try_send(LogEntry::warn(format!("GigE: GEV_SCPD={ticks} rejected: {e}"))); }
        }
    }
    let packet_delay = dev.read_register(SCPD_REGISTER).unwrap_or(0);
    let _ = log_tx.try_send(LogEntry::info(format!(
        "GigE: stream to {}:{} (mtu={}, packet_size={} requested / {} effective, {} image bytes per packet, \
         packet delay {} ticks, {:.2} MiB socket buffer, receive coalescing {})",
        stream_params.host, local_port, stream_params.mtu, stream_params.packet_size,
        effective_packet_size, packet_payload, packet_delay, recv_buffer as f64 / 1048576.0, socket.coalescing_status()
    )));
    if effective_packet_size != stream_params.packet_size {
        let _ = log_tx.try_send(LogEntry::warn(format!(
            "GigE: camera clamped GevSCPSPacketSize {} -> {}; following the camera",
            stream_params.packet_size, effective_packet_size
        )));
    }
    // Jumbo packets are negotiated from the host interface's MTU alone. A
    // switch or adapter between host and camera that cannot carry them means
    // nothing arrives — and the Hawk has wedged outright (power-cycle only)
    // when told to send 8192-byte packets down a 1500-byte path — so say
    // what was decided and how to override it.
    if stream_params.mtu > 1500 {
        let _ = log_tx.try_send(LogEntry::info(format!(
            "GigE: jumbo packets ({} bytes) negotiated from the host MTU; if the path to the camera \
             cannot carry them no frames will arrive — set GEV_PACKET_SIZE=1500 to cap them",
            effective_packet_size
        )));
    }
    // At a standard MTU, say whether jumbo frames are a setting away or out
    // of reach on this adapter: the packet rate, not the link rate, is what
    // limits a fast camera on the host.
    if stream_params.mtu <= 1500 {
        if let Some((name, max)) = iface.as_ref().and_then(|i| nic::max_mtu(i).map(|m| (i.name().to_string(), m))) {
            let _ = log_tx.try_send(if max >= 9000 {
                LogEntry::warn(format!(
                    "GigE: {name} supports an MTU up to {max} but is set to {}: enabling jumbo frames (MTU 9000) \
                     would cut the packet rate {}x (every switch and adapter in the path must carry them; \
                     GEV_PACKET_SIZE=1500 caps the size if not)",
                    stream_params.mtu,
                    9000 / stream_params.mtu.max(1)
                ))
            } else {
                LogEntry::info(format!(
                    "GigE: {name}'s driver caps its MTU at {max}: jumbo frames are not available on this adapter"
                ))
            });
        }
    }

    // Acquisition is started inside the capture thread once everything is wired.

    let (cmd_tx, cmd_rx) = bounded::<GevCmd>(32);
    let (controls_tx, controls_rx) = bounded::<Vec<GevControl>>(4);
    // Decode-buffer pool: the UI returns spent frame buffers here and the
    // capture thread pulls from it. Bounded to a few buffers — that covers the
    // frames in flight (one on screen, one decoding, a couple in the channel)
    // without letting the pool grow unbounded.
    let (buffer_return_tx, buffer_return_rx) = bounded::<Vec<u16>>(FRAME_POOL_CAPACITY);

    let snapshot = controls.clone();
    let drop_stats = Arc::new(GevDropStats::default());
    let recording = Arc::new(AtomicBool::new(false));
    let received_bytes = Arc::new(AtomicU64::new(0));
    let drop_stats_thread = Arc::clone(&drop_stats);
    let recording_thread = Arc::clone(&recording);
    let received_bytes_thread = Arc::clone(&received_bytes);
    let join_handle = std::thread::Builder::new()
        .name("gev-capture".into())
        .spawn(move || {
            capture_loop(
                dev, socket, genapi, packet_payload, &cam_name, frame_tx, cmd_rx, controls_tx,
                snapshot, drop_stats_thread, recording_thread, received_bytes_thread,
                buffer_return_rx, log_tx,
            );
        })?;

    Ok(GevHandle {
        controls,
        cmd_tx,
        controls_rx,
        drop_stats,
        received_bytes,
        recording,
        buffer_return: buffer_return_tx,
        join_handle: Some(join_handle),
    })
}

/// Read the bootstrap First-URL register, resolve the on-device XML location, and
/// parse it into a GenICam model.
fn load_genapi(dev: &mut Device) -> anyhow::Result<GenApi> {
    let raw = dev.read_mem(FIRST_URL_REGISTER, 512).map_err(|e| anyhow::anyhow!("READMEM First-URL: {e}"))?;
    // The register is NUL-terminated; bytes past the terminator are undefined
    // (some cameras pad with 0xFF garbage), so cut at the first NUL.
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let url = String::from_utf8_lossy(&raw[..end]);
    let url = url.trim();

    // Expected form: "Local:<filename>;<hex addr>;<hex length>", optionally with
    // a "?SchemaVersion=x.y.z" query suffix (GigE Vision 2.x).
    let url_no_query = url.split('?').next().unwrap_or(url);
    let rest = url_no_query
        .strip_prefix("Local:")
        .or_else(|| url_no_query.strip_prefix("local:"))
        .ok_or_else(|| anyhow::anyhow!("unsupported GenICam URL scheme: {url}"))?;
    let mut parts = rest.split(';');
    let filename = parts.next().unwrap_or_default().trim().to_string();
    let addr = parse_hex_field(parts.next(), "address", url)?;
    let len = parse_hex_field(parts.next(), "length", url)? as usize;
    anyhow::ensure!(len > 0 && len < 16 * 1024 * 1024, "implausible GenICam XML length {len}");

    let bytes = read_mem_chunked(dev, addr, len)?;

    let xml = if filename.to_ascii_lowercase().ends_with(".zip") {
        inflate_genicam_zip(&bytes)
            .map_err(|e| anyhow::anyhow!("inflating zipped GenICam XML ({filename}): {e}"))?
    } else {
        String::from_utf8(bytes)?
    };

    let (_reg_desc, store, ctxt) = cameleon_genapi::builder::GenApiBuilder::<
        DefaultNodeStore,
        DefaultValueStore,
        DefaultCacheStore,
    >::default()
        .build(&xml)
        .map_err(|e| anyhow::anyhow!("GenICam XML parse failed: {e}"))?;
    Ok(GenApi { store, ctxt })
}

/// Parse one hex field of a GenICam "Local:" URL, naming the field and quoting
/// the whole URL on failure so a camera's odd format shows up in the log.
fn parse_hex_field(part: Option<&str>, what: &str, url: &str) -> anyhow::Result<u64> {
    let s = part.unwrap_or("0").trim();
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u64::from_str_radix(s, 16)
        .map_err(|e| anyhow::anyhow!("bad {what} field in GenICam URL {url:?}: {e}"))
}

/// Inflate a zipped GenICam description. Per the GenICam standard the blob is a
/// standard ZIP archive containing a single XML entry; extract the first `.xml`.
fn inflate_genicam_zip(bytes: &[u8]) -> anyhow::Result<String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.name_raw().to_ascii_lowercase().ends_with(b".xml") {
            let mut s = String::new();
            entry.read_to_string(&mut s)?;
            return Ok(s);
        }
    }
    anyhow::bail!("no .xml entry in zipped GenICam archive")
}

/// Read a memory region larger than a single GenCP block by chunking.
fn read_mem_chunked(dev: &mut Device, addr: u64, len: usize) -> anyhow::Result<Vec<u8>> {
    const CHUNK: usize = 512;
    let mut out = Vec::with_capacity(len);
    let mut off = 0usize;
    while off < len {
        let want = CHUNK.min(len - off);
        // GVCP READMEM requires a 4-byte-aligned count; round up, then keep
        // only the bytes we actually need.
        let req = (want + 3) & !3;
        let part = dev
            .read_mem(addr + off as u64, req)
            .map_err(|e| anyhow::anyhow!("READMEM {req} B @ {:#x}: {e}", addr + off as u64))?;
        out.extend_from_slice(&part[..want.min(part.len())]);
        off += want;
    }
    Ok(out)
}

/// Configure full-frame mono acquisition: set PixelFormat to the widest mono
/// format the camera offers, set Width/Height to max, AcquisitionMode=Continuous.
fn configure_acquisition(g: &mut GenApi, dev: &mut Device, log_tx: &Sender<LogEntry>) {
    let mut bridge = DeviceBridge { dev };

    // Width/Height to their max.
    for dim in ["Width", "Height"] {
        if let Some(nid) = g.store.id_by_name(dim) {
            if let Some(int) = nid.as_iinteger_kind(&g.store) {
                if let Ok(max) = int.max(&mut bridge, &g.store, &mut g.ctxt) {
                    let _ = int.set_value(max, &mut bridge, &g.store, &mut g.ctxt);
                }
            }
        }
    }

    // Prefer a mono pixel format, widest bit depth available. GEV_PIXEL_FORMAT
    // names a symbolic entry to try first (diagnostics; simulators that only
    // emit 8-bit payloads).
    if let Some(nid) = g.store.id_by_name("PixelFormat") {
        if let Some(en) = nid.as_ienumeration_kind(&g.store) {
            let forced = std::env::var("GEV_PIXEL_FORMAT").ok();
            let prefs = ["Mono16", "Mono14", "Mono12", "Mono10", "Mono8"];
            for want in forced.iter().map(String::as_str).chain(prefs) {
                if en.entry_by_symbolic(want, &g.store).is_some()
                    && en.set_entry_by_symbolic(want, &mut bridge, &g.store, &mut g.ctxt).is_ok()
                {
                    let _ = log_tx.try_send(LogEntry::info(format!("GigE: PixelFormat={want}")));
                    break;
                }
            }
        }
    }

    // Continuous acquisition.
    if let Some(nid) = g.store.id_by_name("AcquisitionMode") {
        if let Some(en) = nid.as_ienumeration_kind(&g.store) {
            let _ = en.set_entry_by_symbolic("Continuous", &mut bridge, &g.store, &mut g.ctxt);
        }
    }
    // Free-run: don't wait for an external/software trigger.
    if let Some(nid) = g.store.id_by_name("TriggerMode") {
        if let Some(en) = nid.as_ienumeration_kind(&g.store) {
            let _ = en.set_entry_by_symbolic("Off", &mut bridge, &g.store, &mut g.ctxt);
        }
    }
}

/// Build the UI control list by walking the camera's own GenICam category tree
/// from `Root`, reading each feature live (type, value, range, writability,
/// enum options). Invisible nodes and non-value kinds (ports, registers,
/// plain strings) are skipped; nested categories are flattened under their
/// own display name.
fn build_controls(g: &mut GenApi, dev: &mut Device, cam_ip: Ipv4Addr) -> Vec<GevControl> {
    let mut out = Vec::new();
    let mut b = DeviceBridge { dev };
    let Some(root) = g.store.id_by_name("Root") else { return out };
    walk_category(g, &mut b, root, None, &mut out);
    orient_addresses(&mut out, cam_ip);
    out
}

/// The GigE convention stores an IPv4 address as a 32-bit integer with the
/// first octet in the most significant byte, but some cameras' XMLs read the
/// address registers with the opposite endianness (the Raptor Hawk does).
/// Detect the orientation by comparing what GevCurrentIPAddress reports with
/// the address we are actually talking to, and mark every address-valued
/// control so the UI can compensate.
fn orient_addresses(controls: &mut [GevControl], cam_ip: Ipv4Addr) {
    if cam_ip == Ipv4Addr::UNSPECIFIED {
        return;
    }
    let canonical = u32::from(cam_ip);
    let Some(cur) = controls
        .iter()
        .find(|c| c.kind == GevControlKind::IpV4 && c.name.contains("CurrentIPAddress"))
    else {
        return;
    };
    let raw = cur.value as u32;
    if raw.swap_bytes() == canonical && raw != canonical {
        for c in controls.iter_mut() {
            if matches!(c.kind, GevControlKind::IpV4 | GevControlKind::MacAddr) {
                c.ip_swapped = true;
            }
        }
    }
}

/// Recurse through a category node, appending controls for its features.
fn walk_category(
    g: &mut GenApi,
    b: &mut DeviceBridge<'_>,
    cat: NodeId,
    label: Option<&str>,
    out: &mut Vec<GevControl>,
) {
    let Some(ICategoryKind::Category(n)) = cat.as_icategory_kind(&g.store) else { return };
    let children: Vec<NodeId> = n.p_features().to_vec();
    for nid in children {
        if nid.as_icategory_kind(&g.store).is_some() {
            let name = node_display(g, nid);
            walk_category(g, b, nid, Some(&name), out);
        } else if let Some(c) = control_from_node(g, b, nid, label.unwrap_or("Features")) {
            out.push(c);
        }
    }
}

/// The node's display name, falling back to its raw feature name.
fn node_display(g: &GenApi, nid: NodeId) -> String {
    g.store
        .node_opt(nid)
        .and_then(|n| n.node_base().display_name())
        .unwrap_or_else(|| nid.name(&g.store))
        .to_string()
}

/// Build one UI control from a feature node by reading its live state. Returns
/// None for non-value kinds, invisible features, and features that are neither
/// readable nor writable (not implemented / not available).
fn control_from_node(
    g: &mut GenApi,
    b: &mut DeviceBridge<'_>,
    nid: NodeId,
    category: &str,
) -> Option<GevControl> {
    // Gate node_base() (panics on kinds it doesn't cover, e.g. EnumEntry) on the
    // node being one of the value kinds we render.
    let is_value_kind = nid.as_iboolean_kind(&g.store).is_some()
        || nid.as_ienumeration_kind(&g.store).is_some()
        || nid.as_ifloat_kind(&g.store).is_some()
        || nid.as_iinteger_kind(&g.store).is_some()
        || nid.as_icommand_kind(&g.store).is_some();
    if !is_value_kind {
        return None;
    }
    let nb = g.store.node_opt(nid)?.node_base();
    if nb.visibility() == Visibility::Invisible {
        return None;
    }
    let name = nid.name(&g.store).to_string();
    let display = nb.display_name().unwrap_or(&name).to_string();

    let base = |kind, unit: String, writable: bool| GevControl {
        name: name.clone(),
        display: display.clone(),
        category: category.to_string(),
        kind,
        unit,
        value: 0, min: 0, max: 0,
        fvalue: 0.0, fmin: 0.0, fmax: 0.0,
        writable,
        needs_restart: needs_restart(&name),
        ip_swapped: false,
    };

    // Order matters: boolean/enumeration before integer, since some are both.
    if let Some(bn) = nid.as_iboolean_kind(&g.store) {
        let readable = bn.is_readable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        let writable = bn.is_writable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        if !readable && !writable { return None; }
        let v = match bn.value(b, &g.store, &mut g.ctxt) {
            Err(GenApiError::ChunkDataMissing) => return None, // chunk-backed
            v => v.unwrap_or(false),
        };
        let mut c = base(GevControlKind::Boolean, String::new(), writable);
        c.value = v as i64;
        Some(c)
    } else if let Some(en) = nid.as_ienumeration_kind(&g.store) {
        let readable = en.is_readable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        let writable = en.is_writable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        if !readable && !writable { return None; }
        let opts: Vec<String> = en.entries(&g.store).iter()
            .filter_map(|e| e.expect_enum_entry(&g.store).ok().map(|x| x.symbolic().to_string()))
            .collect();
        let cur = match en.current_entry(b, &g.store, &mut g.ctxt) {
            Err(GenApiError::ChunkDataMissing) => return None, // chunk-backed
            e => e.ok().and_then(|e| e.expect_enum_entry(&g.store).ok().map(|x| x.symbolic().to_string())),
        };
        let idx = cur.as_ref().and_then(|s| opts.iter().position(|o| o == s)).unwrap_or(0);
        let mut c = base(GevControlKind::Enumeration(opts), String::new(), writable);
        c.value = idx as i64;
        Some(c)
    } else if let Some(f) = nid.as_ifloat_kind(&g.store) {
        let readable = f.is_readable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        let writable = f.is_writable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        if !readable && !writable { return None; }
        let unit = f.unit(&g.store).unwrap_or("").to_string();
        let value = match f.value(b, &g.store, &mut g.ctxt) {
            Err(GenApiError::ChunkDataMissing) => return None, // chunk-backed
            v => v.unwrap_or(0.0),
        };
        let fmin = f.min(b, &g.store, &mut g.ctxt).unwrap_or(0.0);
        let fmax = f.max(b, &g.store, &mut g.ctxt).unwrap_or(0.0);
        // Unbounded floats (e.g. DeviceTemperature) → read-only display.
        let kind = if writable && sane_range(fmin, fmax) { GevControlKind::Float } else { GevControlKind::ReadOnly };
        let mut c = base(kind, unit, writable);
        c.fvalue = value; c.fmin = fmin; c.fmax = fmax;
        Some(c)
    } else if let Some(i) = nid.as_iinteger_kind(&g.store) {
        let readable = i.is_readable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        let writable = i.is_writable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        if !readable && !writable { return None; }
        let unit = i.unit(&g.store).unwrap_or("").to_string();
        let value = match i.value(b, &g.store, &mut g.ctxt) {
            Err(GenApiError::ChunkDataMissing) => return None, // chunk-backed
            v => v.unwrap_or(0),
        };
        let min = i.min(b, &g.store, &mut g.ctxt).unwrap_or(0);
        let max = i.max(b, &g.store, &mut g.ctxt).unwrap_or(0);
        // Address-valued integers get dedicated rendering. Trust the XML's
        // Representation, with a name heuristic for XMLs that omit it.
        let repr = i.representation(&g.store);
        let kind = if repr == IntegerRepresentation::IpV4Address
            || name.contains("IPAddress") || name.contains("SubnetMask") || name.contains("DefaultGateway")
        {
            GevControlKind::IpV4
        } else if repr == IntegerRepresentation::MacAddress || name.contains("MACAddress") {
            GevControlKind::MacAddr
        } else {
            GevControlKind::Integer
        };
        let mut c = base(kind, unit, writable);
        c.value = value; c.min = min; c.max = max;
        Some(c)
    } else if let Some(cn) = nid.as_icommand_kind(&g.store) {
        let writable = cn.is_writable(b, &g.store, &mut g.ctxt).unwrap_or(false);
        if !writable { return None; }
        Some(base(GevControlKind::Command, String::new(), writable))
    } else {
        None
    }
}

/// Re-read the current values of non-writable (telemetry) controls in place.
/// Returns true if any value changed. Much cheaper than `build_controls`:
/// skips ranges, writability, and all writable features.
fn refresh_telemetry(g: &mut GenApi, dev: &mut Device, controls: &mut [GevControl]) -> bool {
    enum Upd { I(i64), F(f64) }
    let mut b = DeviceBridge { dev };
    let mut changed = false;
    for c in controls.iter_mut().filter(|c| !c.writable) {
        let Some(nid) = g.store.id_by_name(&c.name) else { continue };
        let upd = match &c.kind {
            GevControlKind::Float | GevControlKind::ReadOnly => nid
                .as_ifloat_kind(&g.store)
                .and_then(|f| f.value(&mut b, &g.store, &mut g.ctxt).ok())
                .map(Upd::F),
            GevControlKind::Integer | GevControlKind::IpV4 | GevControlKind::MacAddr => nid
                .as_iinteger_kind(&g.store)
                .and_then(|i| i.value(&mut b, &g.store, &mut g.ctxt).ok())
                .map(Upd::I),
            GevControlKind::Boolean => nid
                .as_iboolean_kind(&g.store)
                .and_then(|bn| bn.value(&mut b, &g.store, &mut g.ctxt).ok())
                .map(|v| Upd::I(v as i64)),
            GevControlKind::Enumeration(opts) => nid
                .as_ienumeration_kind(&g.store)
                .and_then(|en| en.current_entry(&mut b, &g.store, &mut g.ctxt).ok())
                .and_then(|e| e.expect_enum_entry(&g.store).ok())
                .and_then(|x| opts.iter().position(|o| o == x.symbolic()))
                .map(|i| Upd::I(i as i64)),
            GevControlKind::Command => None,
        };
        match upd {
            Some(Upd::F(v)) if v != c.fvalue => { c.fvalue = v; changed = true; }
            Some(Upd::I(v)) if v != c.value => { c.value = v; changed = true; }
            _ => {}
        }
    }
    changed
}

// ── Capture loop ─────────────────────────────────────────────────────────--

/// What the receive thread publishes for the control thread: diagnostics
/// counters, the resend switch, and the UDP source port the camera was
/// actually seen streaming from (0 = nothing received yet), which the
/// hole-punch targets.
struct RxShared {
    packets: AtomicU64,
    /// Total GVSP datagram bytes received (headers included) — the source for
    /// the UI's receive-rate readout.
    bytes: AtomicU64,
    completed: AtomicU64,
    /// Frames abandoned incomplete without a resend (resend off, IDs too wide
    /// for the request, or too many gaps to be worth asking).
    dropped: AtomicU64,
    /// Resend requests handed to the control thread.
    resend_requests: AtomicU64,
    /// Frames that completed after at least one resend request.
    resend_recovered: AtomicU64,
    /// Frames abandoned after resend attempts ran out.
    resend_failed: AtomicU64,
    /// Packets that arrived after being asked for.
    packets_recovered: AtomicU64,
    /// Packets never received, from every abandoned block.
    packets_lost: AtomicU64,
    /// Complete frames the receive thread produced but had to drop because the
    /// control thread hadn't picked up the previous one (rx→control handoff
    /// channel full). Software-pipeline loss, distinct from network `dropped`.
    raw_dropped: AtomicU64,
    /// Cleared by the control thread when the camera rejects resend requests.
    resend_enabled: AtomicBool,
    src_port: AtomicU32,
}

impl Default for RxShared {
    fn default() -> Self {
        Self {
            packets: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            completed: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            resend_requests: AtomicU64::new(0),
            resend_recovered: AtomicU64::new(0),
            resend_failed: AtomicU64::new(0),
            packets_recovered: AtomicU64::new(0),
            packets_lost: AtomicU64::new(0),
            raw_dropped: AtomicU64::new(0),
            resend_enabled: AtomicBool::new(true),
            src_port: AtomicU32::new(0),
        }
    }
}

/// UDP source ports GigE cameras are commonly seen streaming from (the Hawk
/// uses 1051, 1054, …). Sprayed with one-byte punches while no packet has
/// arrived, whatever `GevSCSP` claims: the Hawk reports the host port there.
const PUNCH_SPRAY_PORTS: std::ops::RangeInclusive<u16> = 1024..=2048;

/// How often resend timers are looked at while packets are flowing; they are
/// also serviced whenever the socket goes idle (`RX_POLL_TIMEOUT`).
const RESEND_SERVICE_INTERVAL: Duration = Duration::from_millis(1);

/// Packet-resend timing. Settable at run time (`GEV_RESEND_ATTEMPTS`,
/// `GEV_RESEND_RETRY_MS`) so a camera's resend behavior can be probed
/// without a rebuild.
#[derive(Clone, Copy, Debug)]
struct ResendPolicy {
    /// Settling time between spotting a gap and asking for it, so a merely
    /// reordered packet is not requested.
    delay: Duration,
    /// How long to wait for a requested packet before asking again.
    retry: Duration,
    /// Requests per gap before the block is given up.
    attempts: u32,
}

impl Default for ResendPolicy {
    fn default() -> Self {
        Self { delay: RESEND_DELAY, retry: RESEND_RETRY, attempts: RESEND_ATTEMPTS }
    }
}

impl ResendPolicy {
    fn from_env() -> Self {
        let mut p = Self::default();
        if let Some(n) = std::env::var("GEV_RESEND_ATTEMPTS").ok().and_then(|s| s.trim().parse::<u32>().ok()) {
            p.attempts = n.max(1);
        }
        if let Some(ms) = std::env::var("GEV_RESEND_RETRY_MS").ok().and_then(|s| s.trim().parse::<u64>().ok()) {
            p.retry = Duration::from_millis(ms.max(1));
        }
        p
    }
}

/// A run of payload packets (1-based ids, inclusive) missing from a block,
/// with its request history.
#[derive(Clone, Copy, Debug)]
struct Gap {
    first: u32,
    last: u32,
    /// PACKETRESEND commands sent for this run so far.
    attempts: u32,
    /// When to (re)request it.
    due: Instant,
}

/// One block (frame) being reassembled, with the resend bookkeeping the
/// receive thread does for it: a gap is noticed when the packet after it
/// arrives, requested after a settling delay, re-requested on a timer, and
/// the block is held open past its trailer until the gaps fill or the
/// attempts run out.
struct Block {
    id: u64,
    /// The block streams with extended (64-bit) ids, so requests must too.
    extended_ids: bool,
    geom: FrameGeometry,
    assembly: FrameAssembly,
    expected: usize,
    stride: usize,
    total: usize,
    /// Highest payload id seen: anything skipped below it is a gap.
    highest: u32,
    /// Outstanding gaps, ascending.
    gaps: Vec<Gap>,
    /// PACKETRESEND commands sent for this block.
    requests: u32,
    /// Remaining packet budget, including retries and coalesced duplicates.
    resend_budget: usize,
    /// The camera finished transmitting it (trailer, or the next leader):
    /// only retransmissions can still arrive.
    ended: bool,
    /// Give-up time once ended.
    deadline: Instant,
    /// No more requests: too many gaps, or the camera said a packet is gone.
    abandoned: bool,
}

impl Block {
    fn new(id: u64, extended_ids: bool, geom: FrameGeometry, stride: usize, now: Instant, buffer: Vec<u8>) -> Self {
        let total = frame_payload_bytes(geom.pixel_format, geom.width as usize * geom.height as usize);
        let expected = total.div_ceil(stride).max(1);
        Self {
            id,
            extended_ids,
            geom,
            assembly: FrameAssembly::with_buffer(id, expected, stride, now + FRAME_DEADLINE, buffer),
            stride,
            total,
            expected,
            highest: 0,
            gaps: Vec::new(),
            requests: 0,
            // A single merged range can otherwise retransmit almost the
            // entire frame, worsening congestion for the next frame.
            resend_budget: (expected / 4).max(64),
            ended: false,
            deadline: now + FRAME_DEADLINE,
            abandoned: false,
        }
    }

    fn is_complete(&self) -> bool {
        self.assembly.is_complete()
    }

    fn finish(self) -> Option<(Vec<u8>, FrameGeometry)> {
        let g = self.geom;
        self.assembly.finish().map(|p| (p, g))
    }

    /// Packets not received.
    fn missing_count(&self) -> usize {
        self.assembly.missing_count()
    }

    /// Whether a PACKETRESEND can name this block's packets: always with
    /// extended ids; otherwise 16-bit block and 24-bit packet ids.
    fn resendable(&self) -> bool {
        self.extended_ids || (self.id <= u16::MAX as u64 && self.expected <= 0x00FF_FFFF)
    }

    /// A payload packet — or a status-only reply to a resend request — for
    /// this block. Leader/Trailer are packet 0 and N+1; payload ids are 1-based.
    fn receive(&mut self, packet_id: u32, status: u16, data: &[u8], now: Instant, policy: &ResendPolicy, shared: &RxShared) {
        if packet_id == 0 || packet_id as usize > self.expected {
            return;
        }
        if gvsp::status_is_error(status) {
            // No data. Gone for good: stop asking. Not yet available: the
            // gap's timer asks again.
            if gvsp::status_is_permanent_loss(status) && !self.assembly.has(packet_id as usize - 1) {
                self.abandoned = true;
            }
            return;
        }
        // A truncated packet must stay missing so that a valid resend can
        // replace it. The final packet can include padding or chunk data.
        let idx = packet_id as usize - 1;
        let needed = self.stride.min(self.total - idx * self.stride);
        if data.len() < needed || data.len() > self.stride {
            return;
        }
        if packet_id > self.highest && !self.ended {
            if !self.abandoned && packet_id > self.highest + 1 {
                self.add_gap(self.highest + 1, packet_id - 1, now + policy.delay);
            }
            self.highest = packet_id;
        } else if !self.abandoned && !self.assembly.has(idx) && self.fill(packet_id) == Some(true) {
            shared.packets_recovered.fetch_add(1, Ordering::Relaxed);
        }
        self.assembly.ingest(idx, data);
    }

    /// Record a new gap, merging it into a close, not-yet-requested
    /// neighbour: asking for a few extra packets is cheaper than another
    /// command, and duplicates are ignored on arrival.
    fn add_gap(&mut self, first: u32, last: u32, due: Instant) {
        if let Some(prev) = self.gaps.last_mut() {
            if prev.attempts == 0 && first <= prev.last + RESEND_COALESCE_GAP + 1 {
                prev.last = last;
                return;
            }
        }
        self.gaps.push(Gap { first, last, attempts: 0, due });
        if self.gaps.len() > RESEND_MAX_GAPS {
            self.abandoned = true;
        }
    }

    /// A packet inside one of the gaps arrived: shrink that gap. Returns
    /// whether the gap had been requested — a retransmission rather than a
    /// reordered packet — or `None` if the id was not in a gap.
    fn fill(&mut self, id: u32) -> Option<bool> {
        let i = self.gaps.iter().position(|g| g.first <= id && id <= g.last)?;
        let g = self.gaps.remove(i);
        if id < g.last {
            self.gaps.insert(i, Gap { first: id + 1, ..g });
        }
        if g.first < id {
            self.gaps.insert(i, Gap { last: id - 1, ..g });
        }
        if self.gaps.len() > RESEND_MAX_GAPS {
            self.abandoned = true;
        }
        Some(g.attempts > 0)
    }

    /// The camera finished transmitting the block. Everything still missing
    /// — including the tail after the highest id seen — becomes a gap to ask
    /// for now; gaps already requested keep their history.
    fn end(&mut self, now: Instant) {
        self.ended = true;
        self.deadline = now + RESEND_WINDOW;
        let old = std::mem::take(&mut self.gaps);
        for r in self.assembly.missing_ranges() {
            let (first, last) = (*r.start() + 1, *r.end() + 1);
            let history = old
                .iter()
                .filter(|g| g.first <= last && first <= g.last)
                .fold(None::<Gap>, |acc, g| {
                    Some(match acc {
                        Some(a) => Gap { attempts: a.attempts.max(g.attempts), due: a.due.min(g.due), ..a },
                        None => *g,
                    })
                });
            let (attempts, due) = history.map_or((0, now), |g| (g.attempts, g.due));
            match self.gaps.last_mut() {
                Some(prev) if prev.attempts == 0 && attempts == 0 && first <= prev.last + RESEND_COALESCE_GAP + 1 => {
                    prev.last = last;
                }
                _ => self.gaps.push(Gap { first, last, attempts, due }),
            }
            if self.gaps.len() > RESEND_MAX_GAPS {
                self.abandoned = true;
                break;
            }
        }
    }

    /// Send whatever is due. Returns `false` once the block should be given
    /// up: abandoned, past its deadline, a gap out of attempts, or the
    /// control socket gone.
    fn service(
        &mut self,
        now: Instant,
        policy: &ResendPolicy,
        shared: &RxShared,
        request: &mut RequestPackets,
    ) -> bool {
        if self.abandoned || (self.ended && now >= self.deadline) {
            return false;
        }
        let (id, extended) = (self.id, self.extended_ids);
        for g in self.gaps.iter_mut().filter(|g| g.due <= now) {
            let count = (g.last - g.first + 1) as usize;
            if g.attempts >= policy.attempts || count > self.resend_budget
                || request(id, g.first, g.last, extended).is_err()
            {
                return false;
            }
            self.resend_budget -= count;
            g.attempts += 1;
            g.due = now + policy.retry;
            self.requests += 1;
            shared.resend_requests.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}

// The production sender owns the camera control socket. Replays can capture
// requests without a network interface.
type RequestPackets = dyn FnMut(u64, u32, u32, bool) -> std::io::Result<()> + Send;

/// Receive-side state, owned by the receive thread and persisting across poll
/// windows and frames.
struct RxState {
    // Return raw storage as soon as decode finishes, independently of the
    // display and recorder lifetimes. Neither thread waits for a buffer.
    recycle: Sender<Vec<u8>>,
    buffers: Receiver<Vec<u8>>,
    /// The block currently being transmitted.
    active: Option<Block>,
    /// Blocks whose transmission ended with gaps, held open for the
    /// retransmissions they asked for. Oldest first; at most
    /// `RESEND_PENDING_MAX`, since cameras keep only a frame or two to resend
    /// from.
    pending: VecDeque<Block>,
    /// Image bytes per GVSP payload packet — the stride reassembly places
    /// packets at. Seeded from the effective `GevSCPSPacketSize`, then
    /// corrected from the first payload packet actually seen on the wire, so a
    /// camera that interprets the register differently still reassembles.
    stride: usize,
    shared: Arc<RxShared>,
    /// Last source port published to `shared` (avoids a store per packet).
    src_port: u16,
    /// Sends PACKETRESEND on the privileged control socket; `None` disables
    /// resend (tests).
    resend: Option<Box<RequestPackets>>,
    policy: ResendPolicy,
    /// Next time the resend timers are looked at while packets are flowing.
    next_service: Instant,
}

impl RxState {
    fn new(stride: usize) -> Self {
        let (recycle, buffers) = bounded(2);
        Self {
            recycle,
            buffers,
            active: None,
            pending: VecDeque::new(),
            stride: stride.max(1),
            shared: Arc::default(),
            src_port: 0,
            resend: None,
            policy: ResendPolicy::default(),
            next_service: Instant::now(),
        }
    }

    fn with_resend(stride: usize, mut sender: ResendSender) -> Self {
        Self {
            resend: Some(Box::new(move |id, first, last, ext| sender.request(id, first, last, ext))),
            ..Self::new(stride)
        }
    }

    fn resend_on(&self) -> bool {
        self.resend.is_some() && self.shared.resend_enabled.load(Ordering::Relaxed)
    }

    fn datagram(&mut self, pkt: &[u8], now: Instant, log_tx: &Sender<LogEntry>) -> Option<(Vec<u8>, FrameGeometry)> {
        self.shared.packets.fetch_add(1, Ordering::Relaxed);
        self.shared.bytes.fetch_add(pkt.len() as u64, Ordering::Relaxed);
        let extended_ids = gvsp::has_extended_ids(pkt);
        let packet = gvsp::parse_packet(pkt).ok()?;
        match packet {
            GvspPacket::Leader { block_id, width, height, pixel_format } => {
                self.on_leader(block_id, FrameGeometry { width, height, pixel_format }, extended_ids, now)
            }
            GvspPacket::Payload { block_id, packet_id, status, data } => {
                self.on_payload(block_id, packet_id, status, data, now, log_tx)
            }
            GvspPacket::Trailer { block_id } => self.on_trailer(block_id, now),
        }
    }

    fn abandon_block(&self, block: Block) {
        let counter = if block.requests > 0 { &self.shared.resend_failed } else { &self.shared.dropped };
        counter.fetch_add(1, Ordering::Relaxed);
        self.shared.packets_lost.fetch_add(block.missing_count() as u64, Ordering::Relaxed);
        let _ = self.recycle.try_send(block.assembly.into_buffer());
    }

    /// A leader: the previous block, if still open, has ended.
    fn on_leader(&mut self, block_id: u64, geom: FrameGeometry, extended_ids: bool, now: Instant) -> Option<(Vec<u8>, FrameGeometry)> {
        // Reject impossible geometry before it can interrupt a valid frame
        // or trigger an unbounded allocation from a corrupt leader.
        let pixels = u64::from(geom.width) * u64::from(geom.height);
        if pixels == 0 || pixels > 512 * 1024 * 1024 {
            return None;
        }
        // Duplicate leaders (including a delayed one for a pending resend)
        // must not split a good frame into two incomplete blocks.
        if self.active.as_ref().is_some_and(|b| b.id == block_id)
            || self.pending.iter().any(|b| b.id == block_id)
        {
            return None;
        }
        let finished = match self.active.take() {
            Some(old) => self.boundary(old, now),
            None => None,
        };
        let buffer = self.buffers.try_recv().unwrap_or_default();
        self.active = Some(Block::new(block_id, extended_ids, geom, self.stride, now, buffer));
        finished
    }

    /// A payload packet, for the active block or one held open for resends.
    fn on_payload(
        &mut self,
        block_id: u64,
        packet_id: u32,
        status: u16,
        data: &[u8],
        now: Instant,
        log_tx: &Sender<LogEntry>,
    ) -> Option<(Vec<u8>, FrameGeometry)> {
        if self.active.as_ref().is_some_and(|b| b.id == block_id) {
            if !gvsp::status_is_error(status) {
                let b = self.active.as_mut().unwrap();
                // The wire is the authority on the stride: the first payload
                // packet of a block is full-sized unless the whole frame fits
                // in one packet, and any packet larger than the assumed
                // stride proves the assumption wrong. Never learn a stride
                // from a status-only or implausibly short datagram.
                let wire = data.len();
                if packet_id > 0 && wire != self.stride && wire >= 256 && wire < b.total
                    && ((packet_id == 1 && b.highest == 0) || wire > self.stride)
                {
                    let _ = log_tx.try_send(LogEntry::warn(format!(
                        "GigE: GVSP payload stride corrected {} -> {} B/packet (camera's packet size \
                         differs from the negotiated value)",
                        self.stride, wire
                    )));
                    self.stride = wire;
                    let old = self.active.take().unwrap();
                    self.active = Some(Block::new(block_id, old.extended_ids, old.geom, wire, now, old.assembly.into_buffer()));
                }
            }
            let b = self.active.as_mut().unwrap();
            b.receive(packet_id, status, data, now, &self.policy, &self.shared);
            // An active block finishes at its boundary, not here.
            return None;
        }
        let Some(i) = self.pending.iter().position(|b| b.id == block_id) else {
            return None; // a straggler for a block already given up
        };
        let b = &mut self.pending[i];
        b.receive(packet_id, status, data, now, &self.policy, &self.shared);
        let (complete, abandoned) = (b.is_complete(), b.abandoned);
        if complete {
            let b = self.pending.remove(i).unwrap();
            self.shared.resend_recovered.fetch_add(1, Ordering::Relaxed);
            return b.finish();
        }
        if abandoned {
            let b = self.pending.remove(i).unwrap();
            self.abandon_block(b);
        }
        None
    }

    /// A trailer: the active block ended.
    fn on_trailer(&mut self, block_id: u64, now: Instant) -> Option<(Vec<u8>, FrameGeometry)> {
        if self.active.as_ref().is_some_and(|b| b.id == block_id) {
            let b = self.active.take().unwrap();
            return self.boundary(b, now);
        }
        None
    }

    /// The block's packets stopped (its trailer, or the next block's leader).
    /// Complete → the frame. Gaps → ask the camera and hold the block open
    /// among the pending ones. Otherwise it is given up.
    fn boundary(&mut self, mut block: Block, now: Instant) -> Option<(Vec<u8>, FrameGeometry)> {
        if block.is_complete() {
            if block.requests > 0 {
                self.shared.resend_recovered.fetch_add(1, Ordering::Relaxed);
            }
            return block.finish();
        }
        if block.abandoned || !self.resend_on() || !block.resendable() {
            self.abandon_block(block);
            return None;
        }
        block.end(now);
        let sender = self.resend.as_deref_mut().expect("resend_on");
        if !block.service(now, &self.policy, &self.shared, sender) {
            self.abandon_block(block);
            return None;
        }
        self.pending.push_back(block);
        if self.pending.len() > RESEND_PENDING_MAX {
            let oldest = self.pending.pop_front().unwrap();
            self.abandon_block(oldest);
        }
        None
    }

    /// Send due resend requests and give up on blocks that ran out of time
    /// or attempts. Called per packet and on every idle timeout; throttled.
    fn service(&mut self, now: Instant) {
        if now < self.next_service {
            return;
        }
        self.next_service = now + RESEND_SERVICE_INTERVAL;
        if !self.resend_on() {
            while let Some(b) = self.pending.pop_front() {
                self.abandon_block(b);
            }
            return;
        }
        if let Some(b) = self.active.as_mut() {
            let sender = self.resend.as_deref_mut().expect("resend_on");
            if !b.abandoned && !b.service(now, &self.policy, &self.shared, sender) {
                b.abandoned = true;
            }
        }
        let mut i = 0;
        while i < self.pending.len() {
            let sender = self.resend.as_deref_mut().expect("resend_on");
            if self.pending[i].service(now, &self.policy, &self.shared, sender) {
                i += 1;
            } else {
                let b = self.pending.remove(i).unwrap();
                self.abandon_block(b);
            }
        }
    }
}

/// The receive thread: drain the GVSP socket, reassemble, request resends,
/// and hand complete raw frames to the control thread. It does nothing else —
/// no GVCP transactions, no decode — so a burst is only ever competing with a
/// memcpy for the socket buffer. Frames the decoder hasn't picked up yet are
/// dropped, never queued.
fn rx_thread(
    socket: GvspSocket,
    mut rx: RxState,
    raw_tx: Sender<(Vec<u8>, FrameGeometry)>,
    stop: Arc<AtomicBool>,
    log_tx: Sender<LogEntry>,
) {
    // Win the CPU from the UI and decode threads while a frame bursts in.
    let _ = log_tx.try_send(match platform::raise_thread_priority() {
        Ok(what) => LogEntry::info(format!("GigE: receive thread priority raised ({what})")),
        Err(e) => LogEntry::info(format!("GigE: receive thread priority not raised ({e})")),
    });
    let mut buf = RecvBuf::new();
    while !stop.load(Ordering::Relaxed) {
        if let Some(frame) = receive_until_frame(&socket, &mut buf, &mut rx, &log_tx) {
            rx.shared.completed.fetch_add(1, Ordering::Relaxed);
            // A full handoff channel means the control thread is still busy with
            // the previous frame; this complete frame is dropped, not queued.
            if let Err(err) = raw_tx.try_send(frame) {
                let _ = rx.recycle.try_send(err.into_inner().0);
                rx.shared.raw_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_loop(
    mut dev: Device,
    socket: GvspSocket,
    mut genapi: Option<GenApi>,
    packet_payload: usize,
    cam_name: &str,
    frame_tx: Sender<FrameData>,
    cmd_rx: Receiver<GevCmd>,
    controls_tx: Sender<Vec<GevControl>>,
    mut snapshot: Vec<GevControl>,
    drop_stats: Arc<GevDropStats>,
    recording: Arc<AtomicBool>,
    received_bytes: Arc<AtomicU64>,
    // Spent `u16` decode buffers returned by the UI thread; pulled from here to
    // decode into, allocating only when the pool is empty. Never blocks.
    pool_rx: Receiver<Vec<u16>>,
    log_tx: Sender<LogEntry>,
) {
    let cam_ip = match dev.remote_addr().ip() {
        IpAddr::V4(ip) => ip,
        _ => Ipv4Addr::UNSPECIFIED,
    };
    // The host IP the camera was told to stream to (`GevSCDA`) is the address
    // our receive socket is bound to; the silence diagnostic reads SCDA back
    // and compares against this to tell a lost configuration from a camera
    // that accepted it and still emits nothing.
    let cam_stream_dest = match socket.local_addr() {
        Ok(SocketAddr::V4(a)) => *a.ip(),
        _ => Ipv4Addr::UNSPECIFIED,
    };

    // Start the receive thread before acquisition so the first packets land
    // in a drained socket. The control thread keeps a clone for hole-punching.
    let punch_socket = socket.try_clone_sender().ok();
    // Resend requests leave straight from the receive thread on a clone of
    // the control socket: the camera only buffers a frame or two, so the
    // request has to beat the next frame, not wait for this thread.
    let mut rx = match dev.resend_sender(STREAM_CHANNEL as u16) {
        Ok(sender) => RxState::with_resend(packet_payload, sender),
        Err(e) => {
            let _ = log_tx.try_send(LogEntry::warn(format!(
                "GigE: packet resend unavailable (control socket clone failed: {e})"
            )));
            RxState::new(packet_payload)
        }
    };
    rx.policy = ResendPolicy::from_env();
    let shared = Arc::clone(&rx.shared);
    if std::env::var("GEV_RESEND").is_ok_and(|v| v.trim() == "0") {
        shared.resend_enabled.store(false, Ordering::Relaxed);
        let _ = log_tx.try_send(LogEntry::info("GigE: packet resend disabled by GEV_RESEND=0".into()));
    } else if rx.resend.is_some() {
        let _ = log_tx.try_send(LogEntry::info(format!(
            "GigE: packet resend on: gaps requested as seen, {} attempts {} ms apart, up to {} blocks held open",
            rx.policy.attempts,
            rx.policy.retry.as_millis(),
            RESEND_PENDING_MAX
        )));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (raw_tx, raw_rx) = bounded::<(Vec<u8>, FrameGeometry)>(2);
    let recycle = rx.recycle.clone();
    let rx_join = {
        let stop = Arc::clone(&stop);
        let log_tx = log_tx.clone();
        std::thread::Builder::new()
            .name("gev-rx".into())
            .spawn(move || rx_thread(socket, rx, raw_tx, stop, log_tx))
            .ok()
    };
    // Teardown sequence, each step gated so we can find which one wedges a
    // camera's stream engine (the Hawk stalls until power-cycled after a full
    // teardown, though the GenICam Stop/Start commands alone are clean).
    // Aravis-style teardown by default: AcquisitionStop, stop the channel by
    // zeroing GevSCPHostPort, release control. We do not unlock the transport
    // because we no longer lock it (see the acquisition-start comment).
    //   GEV_STOP_ACQSTOP       (default 1) send AcquisitionStop
    //   GEV_STOP_UNLOCK        (default 0) set TLParamsLocked=0
    //   GEV_STOP_ZERO_HOSTPORT (default 1) raw-write GevSCPHostPort=0 (aravis)
    //   GEV_STOP_RELEASE       (default 1) release control privilege
    let stop_acqstop = env_on("GEV_STOP_ACQSTOP", true);
    let stop_unlock = env_on("GEV_STOP_UNLOCK", false);
    let stop_zero_hostport = env_on("GEV_STOP_ZERO_HOSTPORT", true);
    let stop_release = env_on("GEV_STOP_RELEASE", true);
    let shutdown = |dev: &mut Device, genapi: &mut Option<GenApi>| {
        stop.store(true, Ordering::Relaxed);
        if let Some(g) = genapi.as_mut() {
            if stop_acqstop {
                execute_command(g, dev, "AcquisitionStop", &log_tx);
            }
            if stop_unlock {
                set_int_feature(g, dev, "TLParamsLocked", 0, &log_tx);
            }
        }
        if stop_zero_hostport {
            let _ = dev.write_register(SCP_HOSTPORT_REGISTER, 0);
        }
        let _ = log_tx.try_send(LogEntry::info(format!(
            "GigE: teardown (acqstop={stop_acqstop}, unlock={stop_unlock}, zero_hostport={stop_zero_hostport}, release={stop_release})"
        )));
        if stop_release {
            let _ = dev.release_control();
        }
    };

    // Kick off acquisition now that everything is wired. We do NOT lock the
    // transport (TLParamsLocked): aravis never does, and a bench trial proved
    // that locking it is exactly what wedges the Photonic Science Hawk's
    // stream engine across a stop/reconnect (lock on -> reconnect stalls;
    // lock off -> reconnect streams; nothing else differed). GEV_TLLOCK=1
    // restores the lock for a camera that genuinely needs it.
    let use_tllock = env_on("GEV_TLLOCK", false);
    if let Some(g) = genapi.as_mut() {
        if use_tllock {
            let _ = log_tx.try_send(LogEntry::info("GigE: GEV_TLLOCK=1: locking the transport (TLParamsLocked=1)".into()));
            set_int_feature(g, &mut dev, "TLParamsLocked", 1, &log_tx);
        }
        execute_command(g, &mut dev, "AcquisitionStart", &log_tx);
    }
    // Open the reverse path through stateful host firewalls (Windows Defender
    // Firewall, macOS network-extension filters): they admit inbound UDP only
    // for a flow the socket has already sent on — which is why GVCP replies get
    // through — and the GVSP socket otherwise never transmits.
    let mut scsp = punch_stream_port(&mut dev, punch_socket.as_ref(), cam_ip, None, &shared);

    let started = Instant::now();
    let mut warned_silence = false;
    let mut last_heartbeat = Instant::now();
    // Consecutive heartbeat reads that failed, or read back with our control
    // bit clear; reset on any healthy read. See [`HEARTBEAT_FAILURE_TOLERANCE`].
    let mut heartbeat_failures = 0usize;
    let mut last_telemetry = Instant::now();
    let mut frames = 0u64;
    let mut short_frames = 0u64;
    // Decode buffer retained across a failed decode so a short/unsupported frame
    // doesn't cost the pool a buffer; refilled from the pool on the next frame.
    let mut spare_buf: Option<Vec<u16>> = None;
    let mut announced_resend = false;
    let mut warned_resend_silent = false;
    // GEV_TRACE=1: log once a second where the time goes.
    let trace = std::env::var_os("GEV_TRACE").is_some();
    let mut tr = TraceAcc::default();

    loop {
        let t_loop = Instant::now();
        // 1. Service pending commands (synchronous GenICam access).
        let mut stop_req = false;
        let mut changed = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                GevCmd::Stop => { stop_req = true; break; }
                GevCmd::Pause => {
                    if let Some(g) = genapi.as_mut() {
                        execute_command(g, &mut dev, "AcquisitionStop", &log_tx);
                        let _ = log_tx.try_send(LogEntry::info(format!("{cam_name}: acquisition paused (session kept)")));
                    }
                }
                GevCmd::Resume => {
                    if let Some(g) = genapi.as_mut() {
                        execute_command(g, &mut dev, "AcquisitionStart", &log_tx);
                        let _ = log_tx.try_send(LogEntry::info(format!("{cam_name}: acquisition resumed")));
                    }
                }
                other => {
                    if let Some(g) = genapi.as_mut() {
                        apply_set(g, &mut dev, other, &log_tx);
                        changed = true;
                    }
                }
            }
        }
        // After any change, push a fresh control snapshot so the UI reflects new
        // values and writability (e.g. ExposureAuto=Off unlocks ExposureTime).
        if changed {
            if let Some(g) = genapi.as_mut() {
                snapshot = build_controls(g, &mut dev, cam_ip);
                let _ = controls_tx.try_send(snapshot.clone());
            }
        }
        if stop_req {
            shutdown(&mut dev, &mut genapi);
            if let Some(jh) = rx_join { let _ = jh.join(); }
            return;
        }

        // 2. Heartbeat; re-punch the stream flow while we're at it (a camera
        //    that reported GevSCSP=0 at start may know it now). A single failed
        //    read (a dropped GVCP datagram) no longer tears the session down:
        //    tolerate a few consecutive failures, resetting on any success.
        if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
            last_heartbeat = Instant::now();
            match dev.read_register(CCP_REGISTER) {
                Ok(ccp) if ccp & CCP_CONTROL_BIT != 0 => {
                    heartbeat_failures = 0;
                    scsp = punch_stream_port(&mut dev, punch_socket.as_ref(), cam_ip, scsp, &shared);
                }
                // The read succeeded but our control bit is clear: another
                // application has taken the camera. Confirm across a couple of
                // heartbeats (a lone quirky read must not tear a stream down),
                // then give up.
                Ok(_) => {
                    heartbeat_failures += 1;
                    if heartbeat_failures >= HEARTBEAT_FAILURE_TOLERANCE {
                        let _ = log_tx.try_send(LogEntry::error(format!(
                            "{cam_name}: control lost (another application took over the camera)"
                        )));
                        stop.store(true, Ordering::Relaxed);
                        if let Some(jh) = rx_join { let _ = jh.join(); }
                        return;
                    }
                }
                Err(_) => {
                    heartbeat_failures += 1;
                    if heartbeat_failures >= HEARTBEAT_FAILURE_TOLERANCE {
                        let _ = log_tx.try_send(LogEntry::error(format!(
                            "{cam_name}: camera disconnected ({heartbeat_failures} consecutive heartbeat failures)"
                        )));
                        stop.store(true, Ordering::Relaxed);
                        if let Some(jh) = rx_join { let _ = jh.join(); }
                        return;
                    }
                }
            }
        }

        // 2b. Telemetry: re-read non-writable feature values periodically so
        // the UI shows live temperature/status without a full rebuild.
        if last_telemetry.elapsed() >= TELEMETRY_INTERVAL {
            last_telemetry = Instant::now();
            if let Some(g) = genapi.as_mut() {
                if refresh_telemetry(g, &mut dev, &mut snapshot) {
                    let _ = controls_tx.try_send(snapshot.clone());
                }
            }
        }

        // 2c. Silence diagnostic: a stream that produces nothing looks the same
        // for a firewall block, a packet-size mismatch, a lost privilege and an
        // untriggered camera. Say which half we're in and name the candidates.
        let packets = shared.packets.load(Ordering::Relaxed);
        // Republish the receive thread's handoff-drop count and byte total
        // where the UI reads them.
        drop_stats.rx_to_control.store(shared.raw_dropped.load(Ordering::Relaxed), Ordering::Relaxed);
        received_bytes.store(shared.bytes.load(Ordering::Relaxed), Ordering::Relaxed);
        if !warned_silence && frames == 0 && started.elapsed() >= SILENCE_GRACE {
            warned_silence = true;
            let msg = if packets == 0 {
                // Read the stream destination back. If it still holds our host
                // IP the camera accepted the configuration, so the host side
                // (firewall, packet size, destination) is not the problem and
                // the camera is simply not emitting — its stream engine has
                // stalled, which on some cameras (the Photonic Science Hawk
                // among them) clears only with a power-cycle.
                let dest_configured = dev
                    .read_register(SCDA_REGISTER)
                    .is_ok_and(|v| v == u32::from(cam_stream_dest));
                if dest_configured {
                    format!(
                        "{cam_name}: AcquisitionStart was acknowledged and the stream registers read back \
                         correctly, but the camera has emitted no packets in {}s — its stream engine appears \
                         stalled. Power-cycle the camera. (This model has no soft-reset command; a stop can \
                         leave it wedged until power is cycled.)",
                        SILENCE_GRACE.as_secs(),
                    )
                } else {
                    format!(
                        "{cam_name}: no GVSP packets received {}s after AcquisitionStart. Likely causes: a host \
                         firewall/EDR drops inbound UDP to this app (allow it; the camera streams from UDP port {}), \
                         the negotiated packet size exceeds what the link carries (try GEV_PACKET_SIZE=1500), \
                         the camera is waiting for a trigger, or another application holds control.",
                        SILENCE_GRACE.as_secs(),
                        scsp.map_or("unknown".to_string(), |p| p.to_string()),
                    )
                }
            } else {
                format!(
                    "{cam_name}: {} GVSP packets received but no frame completed ({} incomplete frames dropped, \
                     {} short; resend: {} requested, {} recovered, {} failed). Likely packet loss below the \
                     socket (NIC/driver) — try a larger GEV_SCPD (inter-packet delay), jumbo frames, or a \
                     better adapter — or a packet-size mismatch.",
                    packets,
                    shared.dropped.load(Ordering::Relaxed),
                    short_frames,
                    shared.resend_requests.load(Ordering::Relaxed),
                    shared.resend_recovered.load(Ordering::Relaxed),
                    shared.resend_failed.load(Ordering::Relaxed),
                )
            };
            let _ = log_tx.try_send(LogEntry::warn(msg));
        }
        let recovered = shared.packets_recovered.load(Ordering::Relaxed);
        if !announced_resend && recovered > 0 {
            announced_resend = true;
            let _ = log_tx.try_send(LogEntry::info(format!(
                "{cam_name}: packet resend is working (a retransmitted packet arrived)"
            )));
        }
        if !warned_resend_silent && recovered == 0
            && shared.resend_requests.load(Ordering::Relaxed) >= RESEND_SILENT_AFTER
        {
            warned_resend_silent = true;
            let _ = log_tx.try_send(LogEntry::warn(format!(
                "{cam_name}: {} resend requests sent, no packet retransmitted — the camera is not honoring \
                 PACKETRESEND (unsupported, or it requires the primary control port)",
                RESEND_SILENT_AFTER
            )));
        }
        tr.ctl += t_loop.elapsed();

        // 3. Wait for the receive thread to complete a frame, or let the poll
        //    window expire. Decoding happens here so it never stalls the
        //    socket.
        let (payload, g) = select! {
            recv(raw_rx) -> msg => match msg {
                Ok(frame) => frame,
                Err(_) => {
                    let _ = log_tx.try_send(LogEntry::error(format!("{cam_name}: receive thread exited")));
                    shutdown(&mut dev, &mut genapi);
                    return;
                }
            },
            default(POLL_TIMEOUT) => {
                trace_tick(trace, &mut tr, &shared, &drop_stats, frames, &log_tx);
                continue;
            },
        };
        // If the UI still holds the previous frame, decoding this one only to
        // have `frame_tx.try_send` drop it is wasted work — the two O(pixels)
        // passes of decode + stats never reach the screen. Skip it unless we're
        // recording, in which case we keep every frame for the recorder.
        if frame_tx.is_full() && !recording.load(Ordering::Relaxed) {
            let _ = recycle.try_send(payload);
            drop_stats.decode_skipped.fetch_add(1, Ordering::Relaxed);
            trace_tick(trace, &mut tr, &shared, &drop_stats, frames, &log_tx);
            continue;
        }
        let t_decode = Instant::now();
        let npix = g.width as usize * g.height as usize;
        // Pull a spare decode buffer: the one retained from a prior short frame,
        // else one the UI returned to the pool, else a fresh allocation. Never
        // blocks the capture thread.
        let mut buf = spare_buf
            .take()
            .or_else(|| pool_rx.try_recv().ok())
            .unwrap_or_default();
        let payload_len = payload.len();
        let decoded = decode_payload(&payload, &g, &mut buf);
        let _ = recycle.try_send(payload);
        match decoded {
            Some((w, h, bit_depth)) => {
                if frames == 0 {
                    let _ = log_tx.try_send(LogEntry::info(format!(
                        "{cam_name}: streaming {w}x{h} pf={:#010x} ({} B/frame)",
                        g.pixel_format, payload_len
                    )));
                }
                frames += 1;
                // `buf` is moved into the frame and comes back via the pool once
                // the UI replaces this frame and the Arc is uniquely owned again.
                let frame = FrameData::new_u16(buf, w, h, bit_depth);
                match frame_tx.try_send(frame) {
                    Ok(()) => {}
                    Err(_) if frame_tx.is_empty() => {
                        // Send failed on an empty channel: the receiver is gone.
                        shutdown(&mut dev, &mut genapi);
                        if let Some(jh) = rx_join { let _ = jh.join(); }
                        return;
                    }
                    Err(_) => {
                        // Channel full — the UI hasn't drained the last frame.
                        drop_stats.control_to_ui.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            None => {
                // Decode failed (short/unsupported frame): keep the buffer so
                // the next frame reuses it instead of costing the pool a buffer.
                spare_buf = Some(buf);
                short_frames += 1;
                if short_frames == 1 {
                    let needed = frame_payload_bytes(g.pixel_format, npix);
                    let msg = if payload_len < needed {
                        format!(
                            "{cam_name}: frame {}x{} pf={:#010x} reassembled to {} B, need {} B \
                             — packet-size mismatch; dropping frames",
                            g.width, g.height, g.pixel_format, payload_len, needed
                        )
                    } else {
                        format!(
                            "{cam_name}: unsupported pixel format {:#010x} ({}x{}); dropping frames",
                            g.pixel_format, g.width, g.height
                        )
                    };
                    let _ = log_tx.try_send(LogEntry::warn(msg));
                }
            }
        }
        tr.decode += t_decode.elapsed();
        trace_tick(trace, &mut tr, &shared, &drop_stats, frames, &log_tx);
    }
}

/// Accumulator for the `GEV_TRACE` once-a-second capture-thread report.
struct TraceAcc {
    since: Instant,
    ctl: Duration,
    decode: Duration,
    packets: u64,
    completed: u64,
    decoded: u64,
}

impl Default for TraceAcc {
    fn default() -> Self {
        Self { since: Instant::now(), ctl: Duration::ZERO, decode: Duration::ZERO, packets: 0, completed: 0, decoded: 0 }
    }
}

fn trace_tick(enabled: bool, tr: &mut TraceAcc, shared: &RxShared, drops: &GevDropStats, decoded: u64, log_tx: &Sender<LogEntry>) {
    if !enabled || tr.since.elapsed() < Duration::from_secs(1) {
        return;
    }
    let packets = shared.packets.load(Ordering::Relaxed);
    let completed = shared.completed.load(Ordering::Relaxed);
    let _ = log_tx.try_send(LogEntry::info(format!(
        "trace: {} pkt/s, {} frames completed, {} decoded, control {} ms, decode {} ms; \
         dropped {}, resend req {} / frames recovered {} / failed {}, packets recovered {} / lost {}; \
         pipeline drops: rx->ctrl {}, ctrl->ui {}, decode skipped {}",
        packets - tr.packets, completed - tr.completed, decoded - tr.decoded,
        tr.ctl.as_millis(), tr.decode.as_millis(),
        shared.dropped.load(Ordering::Relaxed),
        shared.resend_requests.load(Ordering::Relaxed),
        shared.resend_recovered.load(Ordering::Relaxed),
        shared.resend_failed.load(Ordering::Relaxed),
        shared.packets_recovered.load(Ordering::Relaxed),
        shared.packets_lost.load(Ordering::Relaxed),
        shared.raw_dropped.load(Ordering::Relaxed),
        drops.control_to_ui.load(Ordering::Relaxed),
        drops.decode_skipped.load(Ordering::Relaxed),
    )));
    *tr = TraceAcc { since: Instant::now(), ctl: Duration::ZERO, decode: Duration::ZERO, packets, completed, decoded };
}

/// Per-frame geometry captured from the GVSP Leader packet.
#[derive(Clone, Copy)]
struct FrameGeometry {
    width: u32,
    height: u32,
    pixel_format: u32,
}

/// Image bytes per GVSP data packet for a `GevSCPSPacketSize` value.
fn gvsp_stride(packet_size: u32) -> usize {
    packet_size.saturating_sub(GVSP_PACKET_OVERHEAD).max(1) as usize
}

/// Send one datagram from the receive socket to the port the camera streams
/// from, so stateful host firewalls admit the camera's packets as replies.
/// The port is the one the receive thread has actually seen, else `GevSCSP`,
/// else the last known; while nothing has arrived and none is known, spray
/// the usual range. Returns the port for reuse. Best-effort: every failure is
/// ignored, and hosts without such a firewall are unaffected.
fn punch_stream_port(
    dev: &mut Device,
    socket: Option<&UdpSocket>,
    cam_ip: Ipv4Addr,
    known: Option<u16>,
    shared: &RxShared,
) -> Option<u16> {
    let observed = shared.src_port.load(Ordering::Relaxed) as u16;
    let port = if observed != 0 {
        Some(observed)
    } else {
        match dev.read_register(SCSP_REGISTER) {
            Ok(v) if (v & 0xFFFF) != 0 => Some((v & 0xFFFF) as u16),
            _ => known,
        }
    };
    let Some(s) = socket else { return port };
    if let Some(p) = port {
        let _ = s.send_to(&[0u8], SocketAddr::new(IpAddr::V4(cam_ip), p));
    }
    // Until a packet has arrived the port is a guess (`GevSCSP` on the Hawk
    // reads back the *host* port it was just given). Spray the range cameras
    // actually stream from when the register says nothing, or on request
    // (`GEV_PUNCH_SPRAY=1`): unsolicited datagrams at a camera's stream port
    // are not free of risk on fragile firmware, so it is not the default.
    if shared.packets.load(Ordering::Relaxed) == 0
        && (port.is_none() || std::env::var("GEV_PUNCH_SPRAY").is_ok_and(|v| v.trim() == "1"))
    {
        for p in PUNCH_SPRAY_PORTS {
            let _ = s.send_to(&[0u8], SocketAddr::new(IpAddr::V4(cam_ip), p));
        }
    }
    port
}

/// Drain GVSP packets from the blocking socket, assembling the current frame.
/// `buf` may still hold the tail of a coalesced receive from the last call.
/// Returns the finished payload + geometry when a block completes — at its
/// trailer, or later once resent packets fill its gaps — or `None` once the
/// poll window elapses (the socket's read timeout) so the caller can service
/// commands. Partially received blocks persist in `rx` across calls.
fn receive_until_frame(
    socket: &GvspSocket,
    buf: &mut RecvBuf,
    rx: &mut RxState,
    log_tx: &Sender<LogEntry>,
) -> Option<(Vec<u8>, FrameGeometry)> {
    let deadline = Instant::now() + POLL_TIMEOUT;
    loop {
        let pkt = match buf.next_datagram(socket) {
            Ok((pkt, src)) => {
                if src.port() != rx.src_port {
                    rx.src_port = src.port();
                    rx.shared.src_port.store(src.port() as u32, Ordering::Relaxed);
                }
                pkt
            }
            Err(e) => match e.kind() {
                // Read timeout: the poll window is over.
                ErrorKind::WouldBlock | ErrorKind::TimedOut => {
                    rx.service(Instant::now());
                    return None;
                }
                // Windows reports an ICMP port-unreachable for an earlier send
                // (our hole punch) as ConnectionReset on the next recv. The
                // app's socket turns that off (SIO_UDP_CONNRESET); harmless
                // on any that does not.
                ErrorKind::Interrupted | ErrorKind::ConnectionReset => {
                    if Instant::now() >= deadline { return None; }
                    continue;
                }
                _ => return None,
            },
        };
        let now = Instant::now();
        let out = rx.datagram(pkt, now, log_tx);
        rx.service(now);
        if out.is_some() {
            return out;
        }
        if now >= deadline {
            return None;
        }
    }
}

// ── Pixel decode ─────────────────────────────────────────────────────────--

/// Total GVSP payload bytes for a frame, given the pixel format and pixel count.
/// Packed formats use fractional bytes/pixel.
fn frame_payload_bytes(pixel_format: u32, npix: usize) -> usize {
    match pixel_format {
        0x01080001 => npix,                            // Mono8
        0x010C0006 | 0x010C0047 => npix * 3 / 2,       // Mono12Packed / Mono12p
        0x010A0046 => npix * 5 / 4,                     // Mono10p
        _ => npix * 2,                                  // 16-bit container (Mono10/12/14/16)
    }
}

/// Decode a reassembled mono payload into native `u16` pixels, returning the
/// geometry + bit depth on success. Every GigE mono format is integer, so the
/// output is always `u16` — the widening to `f32` is deferred to the handful of
/// consumers that need it (see `pixels::Pixels`).
///
/// The output buffer is supplied by the caller and reused frame-to-frame (a
/// buffer pool, see `capture_loop`): it is cleared and refilled in place, so a
/// warm pool decodes with zero per-frame allocation. On a length-check failure
/// the caller keeps its buffer (partially filled) and can reuse it next frame.
fn decode_payload(payload: &[u8], g: &FrameGeometry, out: &mut Vec<u16>) -> Option<(u32, u32, u8)> {
    let npix = g.width as usize * g.height as usize;
    if npix == 0 {
        return None;
    }
    out.clear();
    out.reserve(npix);
    match g.pixel_format {
        // Mono8
        0x01080001 => {
            if payload.len() < npix { return None; }
            out.extend(payload[..npix].iter().map(|&v| v as u16));
            Some((g.width, g.height, 8))
        }
        // Mono10/12/14/16 unpacked little-endian 16-bit
        0x01100003 | 0x01100005 | 0x01100025 | 0x01100007 => {
            if payload.len() < npix * 2 { return None; }
            out.extend(
                payload[..npix * 2]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]])),
            );
            let bit_depth = match g.pixel_format {
                0x01100003 => 10,
                0x01100005 => 12,
                0x01100025 => 14,
                _ => 16,
            };
            Some((g.width, g.height, bit_depth))
        }
        // Mono12p packed: 2 pixels per 3 bytes (little-endian nibble order).
        0x010C0047 => {
            let needed = npix * 3 / 2;
            if payload.len() < needed { return None; }
            for chunk in payload[..needed].chunks_exact(3) {
                let p0 = (chunk[0] as u16) | (((chunk[1] & 0x0F) as u16) << 8);
                let p1 = ((chunk[1] >> 4) as u16) | ((chunk[2] as u16) << 4);
                out.push(p0);
                out.push(p1);
            }
            out.truncate(npix);
            Some((g.width, g.height, 12))
        }
        // Mono12Packed (GEV 1.x / FLIR): 2 pixels per 3 bytes, high byte first.
        0x010C0006 => {
            let needed = npix * 3 / 2;
            if payload.len() < needed { return None; }
            for chunk in payload[..needed].chunks_exact(3) {
                let p0 = ((chunk[0] as u16) << 4) | ((chunk[1] & 0x0F) as u16);
                let p1 = ((chunk[2] as u16) << 4) | ((chunk[1] >> 4) as u16);
                out.push(p0);
                out.push(p1);
            }
            out.truncate(npix);
            Some((g.width, g.height, 12))
        }
        // Mono10p packed: 4 pixels per 5 bytes.
        0x010A0046 => {
            let needed = npix * 5 / 4;
            if payload.len() < needed { return None; }
            for chunk in payload[..needed].chunks_exact(5) {
                let p0 = (chunk[0] as u16) | (((chunk[1] & 0x03) as u16) << 8);
                let p1 = ((chunk[1] >> 2) as u16) | (((chunk[2] & 0x0F) as u16) << 6);
                let p2 = ((chunk[2] >> 4) as u16) | (((chunk[3] & 0x3F) as u16) << 4);
                let p3 = ((chunk[3] >> 6) as u16) | ((chunk[4] as u16) << 2);
                out.extend_from_slice(&[p0, p1, p2, p3]);
            }
            out.truncate(npix);
            Some((g.width, g.height, 10))
        }
        _ => None,
    }
}

// ── GenICam feature setters ─────────────────────────────────────────────────

fn set_float_feature(g: &mut GenApi, dev: &mut Device, name: &str, v: f64, log_tx: &Sender<LogEntry>) {
    let mut bridge = DeviceBridge { dev };
    if let Some(nid) = g.store.id_by_name(name) {
        if let Some(f) = nid.as_ifloat_kind(&g.store) {
            if let Err(e) = f.set_value(v, &mut bridge, &g.store, &mut g.ctxt) {
                let _ = log_tx.try_send(LogEntry::error(format!("GigE set {name}={v}: {e}")));
            }
        }
    }
}

fn set_int_feature(g: &mut GenApi, dev: &mut Device, name: &str, v: i64, log_tx: &Sender<LogEntry>) {
    let mut bridge = DeviceBridge { dev };
    if let Some(nid) = g.store.id_by_name(name) {
        if let Some(i) = nid.as_iinteger_kind(&g.store) {
            if let Err(e) = i.set_value(v, &mut bridge, &g.store, &mut g.ctxt) {
                let _ = log_tx.try_send(LogEntry::error(format!("GigE set {name}={v}: {e}")));
            }
        }
    }
}

fn set_enum_feature(g: &mut GenApi, dev: &mut Device, name: &str, sym: &str, log_tx: &Sender<LogEntry>) {
    let mut bridge = DeviceBridge { dev };
    if let Some(nid) = g.store.id_by_name(name) {
        if let Some(en) = nid.as_ienumeration_kind(&g.store) {
            if let Err(e) = en.set_entry_by_symbolic(sym, &mut bridge, &g.store, &mut g.ctxt) {
                let _ = log_tx.try_send(LogEntry::error(format!("GigE set {name}={sym}: {e}")));
            }
        }
    }
}

fn set_bool_feature(g: &mut GenApi, dev: &mut Device, name: &str, v: bool, log_tx: &Sender<LogEntry>) {
    let mut bridge = DeviceBridge { dev };
    if let Some(nid) = g.store.id_by_name(name) {
        if let Some(bn) = nid.as_iboolean_kind(&g.store) {
            if let Err(e) = bn.set_value(v, &mut bridge, &g.store, &mut g.ctxt) {
                let _ = log_tx.try_send(LogEntry::error(format!("GigE set {name}={v}: {e}")));
            }
        }
    }
}

fn execute_command(g: &mut GenApi, dev: &mut Device, name: &str, log_tx: &Sender<LogEntry>) {
    let mut bridge = DeviceBridge { dev };
    if let Some(nid) = g.store.id_by_name(name) {
        if let Some(c) = nid.as_icommand_kind(&g.store) {
            if let Err(e) = c.execute(&mut bridge, &g.store, &mut g.ctxt) {
                let _ = log_tx.try_send(LogEntry::error(format!("GigE execute {name}: {e}")));
            }
        }
    }
}

/// Apply a Set* / Execute command. Features that change frame geometry
/// (PixelFormat, Width/Height, binning) can't be written while streaming, so for
/// those we stop acquisition, apply, and restart.
fn apply_set(g: &mut GenApi, dev: &mut Device, cmd: GevCmd, log_tx: &Sender<LogEntry>) {
    let restart = match &cmd {
        GevCmd::SetInt(n, _) | GevCmd::SetFloat(n, _) | GevCmd::SetEnum(n, _) | GevCmd::SetBool(n, _) => needs_restart(n),
        _ => false,
    };
    if restart {
        execute_command(g, dev, "AcquisitionStop", log_tx);
        set_int_feature(g, dev, "TLParamsLocked", 0, log_tx);
    }
    match cmd {
        GevCmd::SetInt(n, v) => set_int_feature(g, dev, &n, v, log_tx),
        GevCmd::SetFloat(n, v) => set_float_feature(g, dev, &n, v, log_tx),
        GevCmd::SetEnum(n, s) => set_enum_feature(g, dev, &n, &s, log_tx),
        GevCmd::SetBool(n, v) => set_bool_feature(g, dev, &n, v, log_tx),
        GevCmd::Execute(n) => execute_command(g, dev, &n, log_tx),
        // Handled in the capture loop before apply_set is reached.
        GevCmd::Pause | GevCmd::Resume | GevCmd::Stop => {}
    }
    if restart {
        if env_on("GEV_TLLOCK", false) {
            set_int_feature(g, dev, "TLParamsLocked", 1, log_tx);
        }
        execute_command(g, dev, "AcquisitionStart", log_tx);
    }
}

#[cfg(test)]
mod tests {
    //! Drive the real receive path over loopback with synthetic GVSP packets.
    mod simulator;
    use super::*;

    const MONO8: u32 = 0x0108_0001;

    fn header(format: u8, block: u16, packet_id: u32) -> Vec<u8> {
        let mut v = vec![0u8, 0]; // status
        v.extend_from_slice(&block.to_be_bytes());
        v.push(format);
        v.extend_from_slice(&packet_id.to_be_bytes()[1..]);
        v
    }

    fn leader(block: u16, w: u32, h: u32) -> Vec<u8> {
        let mut v = header(0x01, block, 0);
        v.extend_from_slice(&[0, 0]); // reserved
        v.extend_from_slice(&1u16.to_be_bytes()); // payload type: image
        v.extend_from_slice(&0u64.to_be_bytes()); // timestamp
        v.extend_from_slice(&MONO8.to_be_bytes());
        v.extend_from_slice(&w.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v
    }

    fn trailer(block: u16, packet_id: u32, h: u32) -> Vec<u8> {
        let mut v = header(0x02, block, packet_id);
        v.extend_from_slice(&[0, 0]);
        v.extend_from_slice(&1u16.to_be_bytes());
        v.extend_from_slice(&h.to_be_bytes());
        v
    }

    #[test]
    fn replay_short_packets_stay_missing_until_repaired() {
        let mut rx = RxState::new(1464);
        let (log, _logs) = bounded(4);
        let now = Instant::now();
        let image = test_image();
        let start = leader(7, 100, 120);
        rx.datagram(&start, now, &log);
        rx.datagram(&header(3, 7, 1), now, &log);
        for (i, chunk) in image.chunks(1464).enumerate() {
            let mut pkt = header(3, 7, i as u32 + 1);
            pkt.extend_from_slice(chunk);
            if i == 1 || i == 8 {
                pkt.pop();
            }
            rx.datagram(&pkt, now, &log);
            if i == 3 {
                rx.datagram(&start, now, &log);
                rx.datagram(&leader(8, u32::MAX, u32::MAX), now, &log);
            }
        }
        let (requests, received) = bounded(2);
        rx.resend = Some(Box::new(move |id, first, last, ext| {
            requests.try_send((id, first, last, ext)).unwrap();
            Ok(())
        }));
        assert!(rx.datagram(&trailer(7, 10, 120), now, &log).is_none());
        rx.service(now + RESEND_DELAY);
        // The missing tail is due immediately, the earlier gap after the settling delay.
        assert_eq!(received.try_iter().collect::<Vec<_>>(), [(7, 9, 9, false), (7, 2, 2, false)]);
        for id in [9, 2] {
            let mut pkt = header(3, 7, id);
            pkt[0] = 1; // PACKET_RESEND
            pkt.extend_from_slice(image.chunks(1464).nth(id as usize - 1).unwrap());
            let result = rx.datagram(&pkt, now, &log);
            if id == 2 {
                assert_eq!(result.unwrap().0, image);
            } else {
                assert!(result.is_none());
            }
        }
        assert_eq!(rx.shared.packets_recovered.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn replay_heavy_loss_is_bounded_and_next_frame_reuses_storage() {
        let mut rx = RxState::new(1464);
        let (log, _logs) = bounded(4);
        let now = Instant::now();
        rx.datagram(&leader(1, 1464, 1000), now, &log);
        for id in (1..=1000).step_by(8) {
            rx.on_payload(1, id, 0, &[42; 1464], now, &log);
        }
        let block = rx.active.as_mut().unwrap();
        assert_eq!(block.gaps.len(), 1); // merged across the surviving packets
        rx.resend = Some(Box::new(|_, _, _, _| panic!("must not request nearly the whole frame")));
        rx.datagram(&trailer(1, 1001, 1000), now + RESEND_DELAY, &log);
        assert_eq!(rx.shared.packets_lost.load(Ordering::Relaxed), 875);
        assert_eq!(rx.buffers.len(), 1);
        rx.datagram(&leader(2, 100, 120), now, &log);
        assert!(rx.buffers.is_empty());
        let image = test_image();
        for (i, chunk) in image.chunks(1464).enumerate().rev() {
            rx.on_payload(2, i as u32 + 1, 0, chunk, now, &log);
        }
        assert_eq!(rx.datagram(&trailer(2, 10, 120), now, &log).unwrap().0, image);
    }

    #[test]
    fn replay_fragmented_loss_stops_tracking_new_gaps() {
        let mut rx = RxState::new(1464);
        let (log, _logs) = bounded(4);
        let now = Instant::now();
        rx.datagram(&leader(1, 1464, 1000), now, &log);
        for id in (1..=1000).filter(|id| id % 8 != 0) {
            rx.on_payload(1, id, 0, &[42; 1464], now, &log);
        }
        let block = rx.active.as_ref().unwrap();
        assert!(block.abandoned && block.gaps.len() <= RESEND_MAX_GAPS + 1);
        assert_eq!(block.missing_count(), 125);
    }

    /// CPU-only throughput comparison. Excludes UDP, decode, display and disk.
    #[test]
    #[ignore = "manual throughput measurement"]
    fn replay_throughput() {
        let (log, _logs) = bounded(4);
        let size = 4096 * 2048;
        for stride in [1464, 8964] {
            let packets: Vec<_> = vec![57u8; size].chunks(stride).enumerate().map(|(i, chunk)| {
                let mut pkt = header(3, 1, i as u32 + 1);
                pkt.extend_from_slice(chunk);
                pkt
            }).collect();
            let start = leader(1, 4096, 2048);
            let end = trailer(1, packets.len() as u32 + 1, 2048);
            for reuse in [false, true] {
                let mut rx = RxState::new(stride);
                let timer = Instant::now();
                for _ in 0..128 {
                    rx.datagram(&start, Instant::now(), &log);
                    for pkt in &packets {
                        let now = Instant::now();
                        rx.datagram(pkt, now, &log);
                        rx.service(now);
                    }
                    let (bytes, _) = rx.datagram(&end, Instant::now(), &log).unwrap();
                    assert_eq!(std::hint::black_box(&bytes).len(), size);
                    if reuse {
                        rx.recycle.try_send(bytes).unwrap();
                    }
                }
                eprintln!("stride={stride}, reuse={reuse}: {:.2} GiB/s", 1.0 / timer.elapsed().as_secs_f64());
            }
        }
    }

    /// Send one Mono8 frame split at `wire_stride` bytes per packet, and
    /// reassemble it with a receiver seeded with `seed_stride`.
    fn round_trip(wire_stride: usize, seed_stride: usize) -> (Vec<u8>, Option<Vec<u8>>, usize) {
        let (w, h) = (100u32, 40u32);
        let image: Vec<u8> = (0..(w * h) as usize).map(|i| (i * 7 % 251) as u8).collect();

        let rx_sock = GvspSocket::from_udp(UdpSocket::bind("127.0.0.1:0").unwrap());
        rx_sock.set_read_timeout(Some(POLL_TIMEOUT)).unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dst = rx_sock.local_addr().unwrap();

        tx.send_to(&leader(7, w, h), dst).unwrap();
        let mut id = 1u32;
        for chunk in image.chunks(wire_stride) {
            let mut v = header(0x03, 7, id);
            v.extend_from_slice(chunk);
            tx.send_to(&v, dst).unwrap();
            id += 1;
        }
        tx.send_to(&trailer(7, id, h), dst).unwrap();

        let (log_tx, _log_rx) = bounded::<LogEntry>(16);
        let mut rx = RxState::new(seed_stride);
        let mut buf = RecvBuf::new();
        let got = receive_until_frame(&rx_sock, &mut buf, &mut rx, &log_tx).map(|(p, _)| p);
        (image, got, rx.stride)
    }

    /// Full `start_camera_at` → capture-thread path against a running simulator
    /// (viva-fake-gige). Ignored: needs the simulator. The GVCP port defaults to
    /// 3957 (a second instance alongside one on the standard 3956) and can be
    /// overridden with `GEV_TEST_PORT`. Run the fake with
    /// `GEV_PIXEL_FORMAT=Mono8`, since it emits 1 byte/pixel regardless of the
    /// selected PixelFormat.
    ///
    ///   cargo test --features gev -- --ignored streams_frames_from_fake_camera --nocapture
    #[test]
    #[ignore]
    fn streams_frames_from_fake_camera() {
        let port: u16 = std::env::var("GEV_TEST_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(3957);
        let addr = SocketAddr::new(IpAddr::V4(std::env::var("GEV_TEST_IP").ok().and_then(|s| s.parse().ok()).unwrap_or(Ipv4Addr::LOCALHOST)), port);
        let (frame_tx, frame_rx) = bounded::<FrameData>(2);
        let (log_tx, log_rx) = bounded::<LogEntry>(256);
        let mut handle = start_camera_at(addr, "fake".into(), frame_tx, log_tx).expect("start_camera_at");
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut frames = 0;
        while Instant::now() < deadline && frames < 3 {
            if let Ok(f) = frame_rx.recv_timeout(Duration::from_millis(500)) {
                frames += 1;
                eprintln!("frame {}x{} bit_depth={} mean={:.1}", f.width, f.height, f.bit_depth, f.mean);
            }
            while let Ok(e) = log_rx.try_recv() {
                eprintln!("log: {}", e.message);
            }
        }
        handle.stop();
        while let Ok(e) = log_rx.try_recv() {
            eprintln!("log: {}", e.message);
        }
        assert!(frames >= 3, "expected at least 3 frames, got {frames}");
    }

    /// Send one Mono8 block: leader, payloads at `stride` skipping the 1-based
    /// packet ids in `skip`, and the trailer unless `trailer` is false.
    fn send_block(tx: &UdpSocket, dst: SocketAddr, block: u16, image: &[u8], stride: usize, skip: &[u32], trailer: bool) {
        let (w, h) = (100u32, 120u32);
        tx.send_to(&leader(block, w, h), dst).unwrap();
        let mut id = 1u32;
        for chunk in image.chunks(stride) {
            if !skip.contains(&id) {
                let mut v = header(0x03, block, id);
                v.extend_from_slice(chunk);
                tx.send_to(&v, dst).unwrap();
            }
            id += 1;
        }
        if trailer {
            tx.send_to(&self::trailer(block, id, h), dst).unwrap();
        }
    }

    /// One payload packet of `block` (also how a retransmission looks).
    fn send_packet(tx: &UdpSocket, dst: SocketAddr, block: u16, image: &[u8], stride: usize, id: u32) {
        let start = (id as usize - 1) * stride;
        let end = (start + stride).min(image.len());
        let mut v = header(0x03, block, id);
        v.extend_from_slice(&image[start..end]);
        tx.send_to(&v, dst).unwrap();
    }

    /// A payload-format packet carrying only a status: the camera's reply to
    /// a request for a packet it cannot supply.
    fn status_reply(block: u16, id: u32, status: u16) -> Vec<u8> {
        let mut v = header(0x03, block, id);
        v[0..2].copy_from_slice(&status.to_be_bytes());
        v
    }

    /// Extended-ID (GigE Vision 2.0) header: 20 bytes, 64-bit block id.
    fn header_ext(format: u8, block: u64, packet_id: u32) -> Vec<u8> {
        let mut v = vec![0u8; 8];
        v[4] = format | 0x80;
        v.extend_from_slice(&block.to_be_bytes());
        v.extend_from_slice(&packet_id.to_be_bytes());
        v
    }

    /// Like `send_block` with extended ids.
    fn send_block_ext(tx: &UdpSocket, dst: SocketAddr, block: u64, image: &[u8], stride: usize, skip: &[u32]) {
        let (w, h) = (100u32, 120u32);
        let mut l = header_ext(0x01, block, 0);
        l.extend_from_slice(&[0, 0]);
        l.extend_from_slice(&1u16.to_be_bytes());
        l.extend_from_slice(&0u64.to_be_bytes());
        l.extend_from_slice(&MONO8.to_be_bytes());
        l.extend_from_slice(&w.to_be_bytes());
        l.extend_from_slice(&h.to_be_bytes());
        tx.send_to(&l, dst).unwrap();
        let mut id = 1u32;
        for chunk in image.chunks(stride) {
            if !skip.contains(&id) {
                let mut v = header_ext(0x03, block, id);
                v.extend_from_slice(chunk);
                tx.send_to(&v, dst).unwrap();
            }
            id += 1;
        }
        let mut t = header_ext(0x02, block, id);
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&1u16.to_be_bytes());
        t.extend_from_slice(&h.to_be_bytes());
        tx.send_to(&t, dst).unwrap();
    }

    /// 100x120 Mono8: 12,000 bytes, nine 1464-byte packets.
    fn test_image() -> Vec<u8> {
        (0..12_000usize).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// Loopback stand-ins for the camera: `tx` streams GVSP to the receiver,
    /// `cam` is the control endpoint that receives PACKETRESEND commands.
    struct Bench {
        rx_sock: GvspSocket,
        tx: UdpSocket,
        dst: SocketAddr,
        cam: UdpSocket,
        rx: RxState,
        buf: RecvBuf,
        log_tx: Sender<LogEntry>,
        _log_rx: Receiver<LogEntry>,
    }

    impl Bench {
        fn new(read_timeout: Duration) -> Self {
            let rx_sock = GvspSocket::from_udp(UdpSocket::bind("127.0.0.1:0").unwrap());
            rx_sock.set_read_timeout(Some(read_timeout)).unwrap();
            let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
            let dst = rx_sock.local_addr().unwrap();
            let cam = UdpSocket::bind("127.0.0.1:0").unwrap();
            cam.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let sender = ResendSender::to(cam.local_addr().unwrap(), STREAM_CHANNEL as u16).unwrap();
            let (log_tx, _log_rx) = bounded::<LogEntry>(64);
            let mut rx = RxState::with_resend(1464, sender);
            // No settling delay; retries slower than a receive call's timeout
            // so a test sees exactly the requests it provokes.
            rx.policy = ResendPolicy { delay: Duration::ZERO, retry: Duration::from_millis(200), attempts: 3 };
            Self { rx_sock, tx, dst, cam, rx, buf: RecvBuf::new(), log_tx, _log_rx }
        }

        fn receive(&mut self) -> Option<Vec<u8>> {
            receive_until_frame(&self.rx_sock, &mut self.buf, &mut self.rx, &self.log_tx).map(|(p, _)| p)
        }

        /// The next PACKETRESEND at the control endpoint: (block, first, last, extended).
        fn request(&self) -> (u64, u32, u32, bool) {
            let mut b = [0u8; 64];
            let n = self.cam.recv(&mut b).expect("a PACKETRESEND command");
            let r = gvcp::decode_packet_resend(&b[..n]).expect("a well-formed PACKETRESEND");
            (r.block_id, r.first, r.last, r.extended)
        }

        fn no_request_within(&self, wait: Duration) -> bool {
            self.cam.set_read_timeout(Some(wait)).unwrap();
            let none = self.cam.recv(&mut [0u8; 64]).is_err();
            self.cam.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            none
        }

        fn counts(&self) -> (u64, u64, u64, u64, u64, u64) {
            let s = &self.rx.shared;
            (
                s.resend_requests.load(Ordering::Relaxed),
                s.resend_recovered.load(Ordering::Relaxed),
                s.resend_failed.load(Ordering::Relaxed),
                s.dropped.load(Ordering::Relaxed),
                s.packets_recovered.load(Ordering::Relaxed),
                s.packets_lost.load(Ordering::Relaxed),
            )
        }
    }

    #[test]
    fn gap_at_trailer_requests_resend_and_completes_when_it_arrives() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        send_block(&b.tx, b.dst, 7, &image, 1464, &[2], true);
        assert!(b.receive().is_none());
        assert_eq!(b.request(), (7, 2, 2, false));
        assert_eq!(b.rx.pending.len(), 1, "block held open awaiting the resend");

        send_packet(&b.tx, b.dst, 7, &image, 1464, 2);
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
        assert!(b.rx.pending.is_empty());
        assert_eq!(b.counts(), (1, 1, 0, 0, 1, 0));
    }

    #[test]
    fn adjacent_gaps_are_requested_as_one_range() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        send_block(&b.tx, b.dst, 7, &image, 1464, &[4, 5], true);
        assert!(b.receive().is_none());
        assert_eq!(b.request(), (7, 4, 5, false));
        send_packet(&b.tx, b.dst, 7, &image, 1464, 4);
        send_packet(&b.tx, b.dst, 7, &image, 1464, 5);
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
        assert_eq!(b.counts(), (1, 1, 0, 0, 2, 0));
    }

    #[test]
    fn mid_block_gap_is_requested_before_the_trailer() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        b.tx.send_to(&leader(7, 100, 120), b.dst).unwrap();
        for id in [1u32, 2, 4, 5, 6] {
            send_packet(&b.tx, b.dst, 7, &image, 1464, id);
        }
        // The stream pauses with the block still open: the gap at 3 is asked
        // for without waiting for a trailer.
        assert!(b.receive().is_none());
        assert_eq!(b.request(), (7, 3, 3, false));
        assert!(b.rx.active.as_ref().is_some_and(|a| a.id == 7 && !a.ended));

        for id in [3u32, 7, 8, 9] {
            send_packet(&b.tx, b.dst, 7, &image, 1464, id);
        }
        b.tx.send_to(&trailer(7, 10, 120), b.dst).unwrap();
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
        assert_eq!(b.counts(), (1, 1, 0, 0, 1, 0));
    }

    #[test]
    fn lost_trailer_requests_resend_at_the_next_leader() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        // Block 7 loses packet 3 and its trailer; block 8's leader follows.
        send_block(&b.tx, b.dst, 7, &image, 1464, &[3], false);
        b.tx.send_to(&leader(8, 100, 120), b.dst).unwrap();
        assert!(b.receive().is_none());
        assert_eq!(b.request(), (7, 3, 3, false));
        assert!(b.rx.active.as_ref().is_some_and(|a| a.id == 8), "block 8 is now active");
        assert_eq!(b.rx.pending.len(), 1);

        send_packet(&b.tx, b.dst, 7, &image, 1464, 3);
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
    }

    #[test]
    fn retries_then_gives_up() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(5));
        b.rx.policy.retry = Duration::from_millis(10);
        send_block(&b.tx, b.dst, 7, &image, 1464, &[5], true);
        assert!(b.receive().is_none());
        assert_eq!(b.rx.pending.len(), 1);
        // Nothing answers; keep servicing the timers until the block is given up.
        let deadline = Instant::now() + Duration::from_millis(500);
        while !b.rx.pending.is_empty() && Instant::now() < deadline {
            assert!(b.receive().is_none());
        }
        assert!(b.rx.pending.is_empty(), "given up after the attempts ran out");
        let mut requests = 0;
        while !b.no_request_within(Duration::from_millis(30)) {
            requests += 1;
        }
        assert_eq!(requests, 3, "one request per attempt");
        assert_eq!(b.counts(), (3, 0, 1, 0, 0, 1));
    }

    #[test]
    fn unavailable_status_abandons_the_block_without_retries() {
        let image = test_image();
        // The bench's 200 ms retry interval is far longer than any socket
        // timeout rounding (Windows rounds a short SO_RCVTIMEO up to ~16 ms),
        // so exactly one request is sent before the camera's reply lands.
        let mut b = Bench::new(Duration::from_millis(5));
        send_block(&b.tx, b.dst, 7, &image, 1464, &[5], true);
        assert!(b.receive().is_none());
        assert_eq!(b.request(), (7, 5, 5, false));
        // The camera no longer has packet 5.
        b.tx.send_to(&status_reply(7, 5, gvsp::STATUS_PACKET_UNAVAILABLE), b.dst).unwrap();
        assert!(b.receive().is_none());
        assert!(b.rx.pending.is_empty(), "abandoned on the camera's word");
        // Keep servicing the timers well past the retry interval: an
        // abandoned block must never be asked for again.
        let until = Instant::now() + Duration::from_millis(350);
        while Instant::now() < until {
            assert!(b.receive().is_none());
        }
        assert!(b.no_request_within(Duration::from_millis(20)), "no retry after a final status");
        let (req, _, failed, dropped, recovered, lost) = b.counts();
        assert_eq!((req, failed, dropped, recovered, lost), (1, 1, 0, 0, 1));
    }

    #[test]
    fn several_blocks_stay_pending_and_complete_out_of_order() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        send_block(&b.tx, b.dst, 7, &image, 1464, &[2], true);
        send_block(&b.tx, b.dst, 8, &image, 1464, &[4], true);
        send_block(&b.tx, b.dst, 9, &image, 1464, &[], true);
        assert_eq!(b.receive().as_deref(), Some(&image[..]), "block 9 completes at once");
        assert_eq!(b.rx.pending.iter().map(|p| p.id).collect::<Vec<_>>(), [7, 8]);
        assert_eq!(b.request(), (7, 2, 2, false));
        assert_eq!(b.request(), (8, 4, 4, false));

        send_packet(&b.tx, b.dst, 8, &image, 1464, 4);
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
        assert_eq!(b.rx.pending.iter().map(|p| p.id).collect::<Vec<_>>(), [7]);
        send_packet(&b.tx, b.dst, 7, &image, 1464, 2);
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
        assert!(b.rx.pending.is_empty());
        assert_eq!(b.counts(), (2, 2, 0, 0, 2, 0));
    }

    #[test]
    fn the_pending_ring_gives_up_the_oldest_block() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        for block in 1..=(RESEND_PENDING_MAX as u16 + 1) {
            send_block(&b.tx, b.dst, block, &image, 1464, &[3], true);
        }
        assert!(b.receive().is_none());
        assert_eq!(b.rx.pending.len(), RESEND_PENDING_MAX);
        assert_eq!(b.rx.pending.front().map(|p| p.id), Some(2), "block 1 was evicted");
        let (req, _, failed, dropped, _, lost) = b.counts();
        assert_eq!((req, failed, dropped, lost), (5, 1, 0, 1));
    }

    #[test]
    fn extended_id_blocks_get_extended_requests() {
        let image = test_image();
        let mut b = Bench::new(Duration::from_millis(50));
        send_block_ext(&b.tx, b.dst, 70_000, &image, 1464, &[5]);
        assert!(b.receive().is_none());
        assert_eq!(b.request(), (70_000, 5, 5, true));
        let mut v = header_ext(0x03, 70_000, 5);
        v.extend_from_slice(&image[4 * 1464..5 * 1464]);
        b.tx.send_to(&v, b.dst).unwrap();
        assert_eq!(b.receive().as_deref(), Some(&image[..]));
    }

    #[test]
    fn without_resend_an_incomplete_block_is_dropped_and_the_next_still_completes() {
        let image = test_image();
        let rx_sock = GvspSocket::from_udp(UdpSocket::bind("127.0.0.1:0").unwrap());
        rx_sock.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dst = rx_sock.local_addr().unwrap();
        let (log_tx, _log_rx) = bounded::<LogEntry>(16);
        let mut rx = RxState::new(1464);
        let mut buf = RecvBuf::new();

        send_block(&tx, dst, 7, &image, 1464, &[1], true);
        send_block(&tx, dst, 8, &image, 1464, &[], true);
        let got = receive_until_frame(&rx_sock, &mut buf, &mut rx, &log_tx);
        assert!(got.is_some_and(|(_, g)| g.width == 100), "block 8 completes");
        assert_eq!(rx.shared.dropped.load(Ordering::Relaxed), 1);
        assert_eq!(rx.shared.packets_lost.load(Ordering::Relaxed), 1);
        assert_eq!(rx.shared.resend_requests.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn gvsp_stride_excludes_ip_udp_and_gvsp_headers() {
        assert_eq!(gvsp_stride(1500), 1464);
        assert_eq!(gvsp_stride(1458), 1422);
        assert_eq!(gvsp_stride(9000), 8964);
    }

    #[test]
    fn matching_stride_reassembles_the_frame() {
        let (image, got, stride) = round_trip(1464, 1464);
        assert_eq!(got.as_deref(), Some(&image[..]));
        assert_eq!(stride, 1464);
    }

    #[test]
    fn too_large_seed_stride_is_corrected_from_the_wire() {
        // The viva-gige 0.2 -> 0.5 regression: seeded with packet_size - 8
        // while the camera sends packet_size - 36 per packet.
        let (image, got, stride) = round_trip(1464, 1492);
        assert_eq!(got.as_deref(), Some(&image[..]));
        assert_eq!(stride, 1464);
    }

    #[test]
    fn too_small_seed_stride_is_corrected_from_the_wire() {
        let (image, got, stride) = round_trip(1464, 1000);
        assert_eq!(got.as_deref(), Some(&image[..]));
        assert_eq!(stride, 1464);
    }

    /// `decode_payload` fills a reused buffer in place and, once its capacity is
    /// warm, reallocates nothing frame-to-frame — the pooling precondition.
    #[test]
    fn decode_reuses_buffer_without_realloc() {
        let g = FrameGeometry { width: 64, height: 48, pixel_format: 0x0110_0005 }; // Mono12
        let npix = (g.width * g.height) as usize;
        let payload: Vec<u8> = (0..npix * 2).map(|i| (i * 37 % 256) as u8).collect();

        let mut buf: Vec<u16> = Vec::new();
        assert_eq!(decode_payload(&payload, &g, &mut buf), Some((64, 48, 12)));
        assert_eq!(buf.len(), npix);
        // Spot-check the little-endian unpack against a manual decode.
        assert_eq!(buf[0], u16::from_le_bytes([payload[0], payload[1]]));

        let cap = buf.capacity();
        let ptr = buf.as_ptr();
        for _ in 0..10 {
            assert_eq!(decode_payload(&payload, &g, &mut buf), Some((64, 48, 12)));
            assert_eq!(buf.len(), npix);
        }
        // Same allocation reused: no growth, no move.
        assert_eq!(buf.capacity(), cap, "buffer capacity grew across frames");
        assert_eq!(buf.as_ptr(), ptr, "buffer was reallocated across frames");
    }

    /// Model the capture↔UI buffer pool: the capture thread pulls a spare or
    /// allocates on a miss; the UI reclaims the frame's `Vec` via
    /// `Arc::into_inner` and returns it. With the pool warm, no frame past the
    /// first few in flight allocates — proving the per-frame allocation is gone.
    #[test]
    fn warm_pool_stops_allocating() {
        use std::sync::Arc;
        let (return_tx, return_rx) = bounded::<Vec<u16>>(FRAME_POOL_CAPACITY);
        let npix = 64 * 48;

        let mut allocations = 0usize;
        // One frame is "in flight" (held by the UI) at a time.
        let mut in_flight: Option<Arc<Vec<u16>>> = None;
        const N: usize = 1000;
        for _ in 0..N {
            // Capture side: pull a spare or allocate (a pool "miss").
            let mut buf = return_rx.try_recv().unwrap_or_else(|_| {
                allocations += 1;
                Vec::new()
            });
            buf.clear();
            buf.resize(npix, 7u16); // stand in for decode filling the buffer
            let frame = Arc::new(buf);

            // UI side: replace the displayed frame, returning the old one's Vec.
            if let Some(old) = in_flight.replace(Arc::clone(&frame)) {
                if let Some(v) = Arc::into_inner(old) {
                    let _ = return_tx.try_send(v);
                }
            }
            // Drop our extra Arc clone so the frame is uniquely owned by the UI.
            drop(frame);
        }

        // Allocations equal the frames in flight (one being filled by the
        // capture side, one held by the UI) — NOT N. Over 1000 frames only the
        // two startup buffers are ever allocated; every later frame reuses one.
        assert_eq!(allocations, 2, "warm pool should allocate only the in-flight depth, got {allocations} over {N} frames");
    }
}

// Trait imports needed for the `*Kind` method calls above.
use cameleon_genapi::interface::{IBoolean, ICommand, IEnumeration, IFloat, IInteger};

#[cfg(test)]
mod packet_probe_integration_tests {
    //! Drive the packet-size probe against a fake GVCP camera over loopback:
    //! the fire-test-packet write path, the exact-size drain, and the clean
    //! fallback when the camera answers nothing.
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A minimal fake GVCP camera. It acknowledges every WRITEREG, and when a
    /// `GevSCPSPacketSize` write carries the fire-test bit (1 << 31) for a size
    /// at or below `threshold`, it sends a datagram of `size - 28` bytes to
    /// `host` — mimicking a path whose MTU is `threshold`. `threshold == 0`
    /// answers no test packet (a camera that ignores fire-test).
    fn spawn_fake_camera(
        threshold: u32,
        host: SocketAddr,
        stop: Arc<AtomicBool>,
    ) -> (SocketAddr, JoinHandle<()>) {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let addr = sock.local_addr().unwrap();
        let out = UdpSocket::bind("127.0.0.1:0").unwrap();
        let jh = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while !stop.load(Ordering::Relaxed) {
                let (n, from) = match sock.recv_from(&mut buf) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if n < 16 || buf[0] != 0x42 {
                    continue;
                }
                let command = u16::from_be_bytes([buf[2], buf[3]]);
                let request_id = u16::from_be_bytes([buf[6], buf[7]]);
                if command != 0x0082 {
                    continue; // WRITEREG only
                }
                let reg = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
                let value = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]);
                if reg == 0x0d04 && value & (1 << 31) != 0 {
                    let size = value & 0xffff;
                    if threshold != 0 && (28..=threshold).contains(&size) {
                        let _ = out.send_to(&vec![0u8; (size - 28) as usize], host);
                    }
                }
                // WRITEREG_ACK: status(2)=0 | cmd(2)=0x0083 | len(2)=4 | id(2) | data(4).
                let mut ack = Vec::with_capacity(12);
                ack.extend_from_slice(&0u16.to_be_bytes());
                ack.extend_from_slice(&0x0083u16.to_be_bytes());
                ack.extend_from_slice(&4u16.to_be_bytes());
                ack.extend_from_slice(&request_id.to_be_bytes());
                ack.extend_from_slice(&0u32.to_be_bytes());
                let _ = sock.send_to(&ack, from);
            }
        });
        (addr, jh)
    }

    fn run_probe(threshold: u32, ceil: u32) -> u32 {
        let host = GvspSocket::from_udp(UdpSocket::bind("127.0.0.1:0").unwrap());
        host.set_read_timeout(Some(RX_POLL_TIMEOUT)).unwrap();
        let host_addr = host.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (cam_addr, jh) = spawn_fake_camera(threshold, host_addr, Arc::clone(&stop));
        let mut dev = Device::open(cam_addr).unwrap();
        let (log_tx, _log_rx) = bounded::<LogEntry>(64);
        let chosen = probe_packet_size(&mut dev, &host, STREAM_CHANNEL, ceil, Ipv4Addr::LOCALHOST, &log_tx);
        stop.store(true, Ordering::Relaxed);
        let _ = jh.join();
        chosen
    }

    #[test]
    fn probe_settles_on_the_path_mtu() {
        // A path carrying up to 1000 bytes: the probe converges on 1000.
        assert_eq!(run_probe(1000, 2000), 1000);
    }

    #[test]
    fn probe_keeps_the_ceiling_when_the_whole_path_carries_it() {
        // The current (ceiling) size already works — settled in one fire.
        assert_eq!(run_probe(1500, 1500), 1500);
    }

    #[test]
    fn probe_falls_back_when_the_camera_ignores_test_packets() {
        // Nothing ever arrives: the probe leaves the MTU-derived ceiling in place.
        assert_eq!(run_probe(0, 1500), 1500);
    }
}
