// Hide the console window on Windows in release builds (keep it in debug for logs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "toupcam")]
mod bayer;
#[cfg(feature = "starsolve")]
mod bright_stars;
mod colormaps;
mod fits_source;
#[cfg(feature = "focus")]
mod focus;
#[cfg(all(feature = "focus", has_focuser))]
mod autofocus;
#[cfg(has_focuser)]
mod focuser;
mod histogram;
mod imageview;
mod overlays;
mod pixels;
mod sources;
#[cfg(feature = "starsolve")]
mod solver;
#[cfg(feature = "starsolve")]
mod starmatch;
mod wcs;
mod widgets;
mod ui;

mod camera;
mod capture;
#[cfg(any(has_focuser, feature = "focus"))]
mod focus_session;
mod settings;
mod frame;
mod recording;
#[cfg(all(test, feature = "focus", has_focuser))]
mod session_tests;

#[cfg(feature = "gev")]
mod gige;

use anyhow::Result;
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use eframe::egui;
#[cfg(any(feature = "svbony", feature = "toupcam"))]
use image::DynamicImage;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use camera::CaptureState;
use frame::{FrameData, FrameSender};
use colormaps::{Colormap, ColormapKind};
use histogram::compute_histogram_and_stats;
use imageview::{DisplayParams, ImageViewer};
use pixels::Pixels;
use sources::CameraSource;
#[cfg(feature = "starsolve")]
use solver::{sanitize_centroid_config, spawn_solve_worker, SolveJob, SolveOutput};

// ── Data types ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScaleMode { Full, Auto, ZScale, Manual }

impl ScaleMode {
    const ALL: &'static [(ScaleMode, &'static str)] = &[
        (ScaleMode::Full, "Full Range"),
        (ScaleMode::Auto, "Auto (Min/Max)"),
        (ScaleMode::ZScale, "ZScale"),
        (ScaleMode::Manual, "Manual"),
    ];
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HistDrag { Min, Max }

/// Which x-range the histogram plot shows. The stored histogram always spans
/// the full range; the plot re-bins whichever window is selected.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HistXRange { Full, Data, Display }

impl HistXRange {
    const ALL: &'static [(HistXRange, &'static str)] = &[
        (HistXRange::Full, "Full range"),
        (HistXRange::Data, "Fit data"),
        (HistXRange::Display, "Display range"),
    ];
}

/// Everything the zoom window's texture derives from; an unchanged key skips
/// the per-repaint ROI recolor + upload while the window is open.
#[derive(Clone, Copy, PartialEq)]
struct ZoomKey {
    frame_serial: u64,
    roi: [u32; 4],
    scale_min: f32,
    scale_max: f32,
    gamma: f32,
    asinh_offset: f32,
    transfer: imageview::TransferFn,
    colormap: ColormapKind,
}

/// Transport state shared with the FITS playback thread: the UI pauses,
/// seeks and steps through it; the thread reports the frame it last sent.
struct FitsPlayback {
    paused: AtomicBool,
    /// Frame index to jump to, or -1. Honoured even while paused, so the
    /// scrubber and single-stepping work on a held frame.
    seek: AtomicI64,
    /// Index of the frame most recently sent to the display.
    pos: AtomicUsize,
}

impl FitsPlayback {
    fn new() -> Self {
        Self { paused: AtomicBool::new(false), seek: AtomicI64::new(-1), pos: AtomicUsize::new(0) }
    }
}

#[cfg(feature = "starsolve")]
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedConfig {
    solver_db_path: String,
    fov_estimate_deg: f32,
    /// Detection threshold as a matched-filter signal-to-noise ratio. A new
    /// key in tetra3 0.15: the old `sigma_threshold` was a per-pixel cut on a
    /// different scale, so a value saved by an earlier build is not carried
    /// over.
    #[serde(default = "default_snr_threshold")]
    snr_threshold: f32,
    #[serde(default = "default_psf_sigma")]
    psf_sigma: f32,
    #[serde(default = "default_max_pixels")]
    max_pixels: usize,
    #[serde(default)]
    max_centroids: Option<usize>,
    #[serde(default = "default_bg_block_size")]
    bg_block_size: u32,
    #[serde(default = "default_max_elongation")]
    max_elongation: Option<f32>,
    #[serde(default = "default_true")]
    reject_hot_pixels: bool,
    #[serde(default)]
    camera_model_path: String,
    /// Run the plate-solve pipeline (centroid extraction + solving) on live frames.
    #[serde(default = "default_true")]
    solve_enabled: bool,
}

#[cfg(feature = "starsolve")]
fn default_true() -> bool { true }
#[cfg(feature = "starsolve")]
fn default_snr_threshold() -> f32 { tetra3::CentroidExtractionConfig::default().sigma_threshold }
#[cfg(feature = "starsolve")]
fn default_psf_sigma() -> f32 { tetra3::CentroidExtractionConfig::default().psf_sigma }
#[cfg(feature = "starsolve")]
fn default_max_pixels() -> usize { tetra3::CentroidExtractionConfig::default().max_pixels }
#[cfg(feature = "starsolve")]
fn default_bg_block_size() -> u32 { tetra3::CentroidExtractionConfig::default().bg_block_size }
#[cfg(feature = "starsolve")]
fn default_max_elongation() -> Option<f32> { tetra3::CentroidExtractionConfig::default().max_elongation }

/// Which figure the Focus tab's trend plot shows.
#[cfg(feature = "focus")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusPlot {
    Hfr,
    Sharpness,
    /// HFR against focuser position from the last autofocus run, with its fit.
    #[cfg(has_focuser)]
    VCurve,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BottomTab {
    Histogram,
    Controls,
    #[cfg(feature = "starsolve")]
    PlateSolve,
    #[cfg(feature = "focus")]
    Focus,
    Log,
}

impl BottomTab {
    /// Every tab this build has, in display order.
    fn all() -> Vec<BottomTab> {
        let mut tabs = vec![BottomTab::Histogram, BottomTab::Controls];
        #[cfg(feature = "starsolve")]
        tabs.push(BottomTab::PlateSolve);
        #[cfg(feature = "focus")]
        tabs.push(BottomTab::Focus);
        tabs.push(BottomTab::Log);
        tabs
    }

    fn name(self) -> &'static str {
        match self {
            BottomTab::Histogram => "Histogram",
            BottomTab::Controls => "Controls",
            #[cfg(feature = "starsolve")]
            BottomTab::PlateSolve => "Plate Solve",
            #[cfg(feature = "focus")]
            BottomTab::Focus => "Focus",
            BottomTab::Log => "Log",
        }
    }

    /// Tab by saved name; `None` for a tab this build does not have.
    fn from_name(name: &str) -> Option<BottomTab> {
        Self::all().into_iter().find(|t| t.name() == name)
    }
}

// ── Persisted UI settings ───────────────────────────────────────────────────

/// Display and layout state remembered between runs. Every field is optional
/// so a file from an older or differently featured build still loads; enums
/// travel as their display names, matched back case by case.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct UiConfig {
    theme: Option<String>,
    colormap: Option<String>,
    scale_mode: Option<String>,
    transfer: Option<String>,
    gamma: Option<f32>,
    show_axes: Option<bool>,
    show_colorbar: Option<bool>,
    side_panel_open: Option<bool>,
    side_panel_width: Option<f32>,
    bottom_tab: Option<String>,
    bottom_panel_open: Option<bool>,
    bottom_panel_height: Option<f32>,
    window_size: Option<[f32; 2]>,
    window_pos: Option<[f32; 2]>,
    /// Reopen the EAF focuser at launch, as it was open at exit.
    eaf_connect: Option<bool>,
    af_step: Option<i32>,
    af_points_per_side: Option<usize>,
    af_frames_per_point: Option<usize>,
    af_settle_frames: Option<usize>,
    af_overshoot: Option<i32>,
}

impl UiConfig {
    fn path() -> std::path::PathBuf {
        let dir = dirs::config_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join("astroviewer");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("ui.json")
    }

    fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), json);
        }
    }
}


// ── Log ─────────────────────────────────────────────────────────────────────

#[derive(Clone)]
enum LogLevel { Info, Warn, Error }

#[derive(Clone)]
struct LogEntry {
    timestamp: String,
    level: LogLevel,
    message: String,
}

impl LogEntry {
    fn now(level: LogLevel, message: String) -> Self {
        let t = chrono::Local::now().format("%H:%M:%S").to_string();
        Self { timestamp: t, level, message }
    }
    fn info(msg: String) -> Self { Self::now(LogLevel::Info, msg) }
    #[allow(dead_code)]
    fn warn(msg: String) -> Self { Self::now(LogLevel::Warn, msg) }
    fn error(msg: String) -> Self { Self::now(LogLevel::Error, msg) }
}

/// Library log messages on their way to the Log tab. Filled by
/// [`LogTabLayer`] from whichever thread logs; drained by the UI.
static LIBRARY_LOG: std::sync::OnceLock<Receiver<LogEntry>> = std::sync::OnceLock::new();

/// Forwards tetra3's log output (database loads and builds, solver warnings)
/// to the Log tab. It still goes to the console as well; a user who started
/// the app from the Dock has no console to read it in.
struct LogTabLayer(Sender<LogEntry>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LogTabLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
        use tracing_log::NormalizeEvent;
        // tetra3 logs through the `log` crate; the bridge files those under
        // one generic target and keeps the real one in the normalized view.
        let normalized = event.normalized_metadata();
        let meta = normalized.as_ref().unwrap_or_else(|| event.metadata());
        let level = match *meta.level() {
            tracing::Level::ERROR => LogLevel::Error,
            tracing::Level::WARN => LogLevel::Warn,
            tracing::Level::INFO => LogLevel::Info,
            _ => return,
        };
        if !meta.target().starts_with("tetra3") {
            return;
        }
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "message" {
                    self.0 = value.to_string();
                }
            }
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut message = Message(String::new());
        event.record(&mut message);
        if !message.0.is_empty() {
            // A full queue drops the message rather than block the logger.
            let _ = self.0.try_send(LogEntry::now(level, format!("tetra3: {}", message.0)));
        }
    }
}

// ── App ─────────────────────────────────────────────────────────────────────

/// Result of an async FITS load: the path, the loaded source, and an optional precomputed background.
type FitsLoadResult = Result<(std::path::PathBuf, fits_source::FitsSource), String>;

struct ViewerApp {
    frame_tx: FrameSender,
    frame_rx: Receiver<FrameData>,
    current_frame: Option<FrameData>,
    /// Return path to the active GigE session's decode-buffer pool. When the UI
    /// replaces `current_frame`, the outgoing frame's `u16` buffer is sent back
    /// here for the capture thread to reuse (only if uniquely owned — a clone
    /// still held by the solver or recorder is just dropped). `None` unless a
    /// GigE session is streaming.
    #[cfg(feature = "gev")]
    frame_pool_return: Option<Sender<Vec<u16>>>,

    display_params: DisplayParams,
    colormap: Colormap,
    scale_mode: ScaleMode,
    image_viewer: ImageViewer,
    zoom_texture: Option<egui::TextureHandle>,
    zoom_rgba: Vec<u8>,
    /// Key the current zoom texture was computed from; an unchanged key skips
    /// the per-repaint ROI recolor + upload.
    zoom_key: Option<ZoomKey>,
    /// Bumped whenever `current_frame` is replaced — the frame-identity half
    /// of the image/zoom recolor cache keys.
    frame_serial: u64,

    ui_theme: widgets::UiTheme,

    cursor_pixel: Option<(u32, u32)>,
    cursor_value: Option<f32>,
    /// Track the asinh pivot automatically (per-frame median ≈ sky background).
    asinh_auto_offset: bool,
    hist_drag: Option<HistDrag>,
    hist_log_y: bool,
    /// Overlay per-channel R/G/B histograms when the frame carries them.
    hist_rgb: bool,
    hist_x_range: HistXRange,

    // Overlay system
    overlay_items: Vec<overlays::OverlayItem>,
    /// True while the hide-overlays key is held.
    overlays_hidden: bool,
    #[cfg(feature = "starsolve")]
    show_centroids: bool,
    #[cfg(feature = "starsolve")]
    show_matched_stars: bool,
    #[cfg(feature = "starsolve")]
    show_star_names: bool,
    #[cfg(feature = "starsolve")]
    centroid_config: tetra3::CentroidExtractionConfig,
    /// Master switch for the whole plate-solve pipeline. Off: frames are not
    /// sent to the worker at all — no centroid extraction, no solving, no
    /// overlays — so the per-frame CPU cost disappears entirely.
    #[cfg(feature = "starsolve")]
    solve_enabled: bool,
    #[cfg(feature = "starsolve")]
    centroid_count: usize,
    #[cfg(feature = "starsolve")]
    centroid_time_ms: f32,
    #[cfg(feature = "starsolve")]
    solver_db: Option<std::sync::Arc<tetra3::SolverDatabase>>,
    #[cfg(feature = "starsolve")]
    solver_db_path: Option<std::path::PathBuf>,
    /// Bundled Gaia catalog the default database can be generated from, if found.
    #[cfg(feature = "starsolve")]
    solver_catalog_path: Option<std::path::PathBuf>,
    /// Receiver for an in-progress background database generation.
    #[cfg(feature = "starsolve")]
    gen_rx: Option<Receiver<Result<tetra3::SolverDatabase, String>>>,
    /// In-flight database load from disk, off the UI thread: a mag-13
    /// database is ~1.7 GB and would otherwise hold the window closed.
    #[cfg(feature = "starsolve")]
    db_load: Option<SolverDbLoad>,
    #[cfg(feature = "starsolve")]
    gen_started: Option<Instant>,
    /// Whether to show the one-time "build the database now?" prompt.
    #[cfg(feature = "starsolve")]
    show_build_prompt: bool,
    #[cfg(feature = "starsolve")]
    fov_estimate_deg: f32,
    /// Job sender for the long-lived extract+solve worker.
    #[cfg(feature = "starsolve")]
    solve_tx: Sender<SolveJob>,
    #[cfg(feature = "starsolve")]
    solve_rx: Receiver<SolveOutput>,
    /// Whether the worker is mid-job; new frames are skipped rather than queued.
    #[cfg(feature = "starsolve")]
    solve_busy: bool,
    #[cfg(feature = "starsolve")]
    solve_generation: u64,
    /// Centroids from the worker's last completed frame — the source for the
    /// overlay and the index space `matched_centroid_indices` refers to.
    #[cfg(feature = "starsolve")]
    last_centroids: Vec<tetra3::Centroid>,
    #[cfg(feature = "starsolve")]
    last_solve: Option<tetra3::SolveResult>,
    /// Catalog identification of every centroid in `last_centroids`, from the
    /// same frame's solve; `None` when that frame did not solve.
    #[cfg(feature = "starsolve")]
    last_field_match: Option<starmatch::FieldMatch>,
    /// Why the last extraction returned nothing, when tetra3 rejected the
    /// frame or the settings; shown in the Plate Solve tab instead of a
    /// silent zero-star result.
    #[cfg(feature = "starsolve")]
    extract_error: Option<String>,
    /// PSF width (Gaussian σ, px) tetra3 measured on the last frame's bright
    /// stars; shown beside the PSF σ setting it should match.
    #[cfg(feature = "starsolve")]
    psf_sigma_estimate: Option<f32>,
    #[cfg(feature = "starsolve")]
    camera_model: Option<tetra3::CameraModel>,
    #[cfg(feature = "starsolve")]
    camera_model_path: Option<std::path::PathBuf>,

    /// Focus trend: one point per completed worker frame, plus best-so-far.
    #[cfg(feature = "focus")]
    focus_history: focus::FocusHistory,
    /// Per-star results from the worker's last frame, for the overlay labels.
    #[cfg(feature = "focus")]
    focus_last: Option<focus::FocusSample>,
    /// Measure only stars inside the zoom ROI (when one is drawn).
    #[cfg(feature = "focus")]
    focus_use_roi: bool,
    /// Draw each measured star's HFR next to it on the image.
    #[cfg(feature = "focus")]
    focus_show_labels: bool,
    #[cfg(feature = "focus")]
    focus_plot: FocusPlot,

    frame_times: Vec<Instant>,
    fps: f64,

    /// Frames dropped in the pump thread's forward to the UI channel (bumped by
    /// the pump thread; shared so the UI can read it).
    pump_drops: Arc<AtomicU64>,
    /// Frames discarded by the UI's keep-latest drain (superseded before the
    /// UI could use them). Only ever touched on the UI thread.
    ui_drain_drops: u64,

    /// Smoothed GigE receive rate (MB/s), recomputed on the UI thread from the
    /// running byte counter over ~1 s windows; 0 for non-GigE sources.
    #[cfg(feature = "gev")]
    gev_rate_mbps: f64,
    /// Byte-counter value and time at the last rate sample.
    #[cfg(feature = "gev")]
    gev_rate_prev: (u64, Instant),

    camera_source: CameraSource,
    capture_state: CaptureState,
    capture_running: bool,
    recording: Option<recording::Recording>,

    fits_fps: Arc<AtomicU32>,
    fits_playback: Arc<FitsPlayback>,

    side_panel_open: bool,
    bottom_tab: BottomTab,
    /// Bottom panel shown; off leaves only the tab strip.
    bottom_panel_open: bool,
    /// Last measured panel sizes and window geometry, persisted at exit.
    side_panel_width: f32,
    /// Frames left in which the side panel is held at its restored width.
    side_panel_settle: u8,
    bottom_panel_height: f32,
    /// `(inner size, outer position)` in logical points.
    window_geometry: Option<([f32; 2], [f32; 2])>,

    // Log
    log: Vec<LogEntry>,
    /// Entries acknowledged: the Log tab has been shown since they arrived.
    /// Everything past this index that is a warning or error is "unread".
    log_seen: usize,
    log_rx: Receiver<LogEntry>,
    #[cfg_attr(not(any(has_focuser, feature = "svbony", feature = "indi", feature = "gev")), allow(dead_code))]
    log_tx: Sender<LogEntry>,

    /// The focuser, if one is connected: an EAF on its own USB cable, or the
    /// focuser port of the open camera. Independent of the camera source, so
    /// the Focus tab and the autofocus routine never care which it is.
    #[cfg(has_focuser)]
    focuser: Option<focuser::Focuser>,
    /// EAF focusers found by the last scan, for the side-panel picker.
    #[cfg(feature = "eaf")]
    eaf_devices: Vec<focuser::eaf::FocuserInfo>,
    #[cfg(feature = "eaf")]
    eaf_selected: usize,
    /// A scan in progress (the SDK must not be called on the UI thread).
    #[cfg(feature = "eaf")]
    eaf_scan: Option<Receiver<Vec<focuser::eaf::FocuserInfo>>>,
    /// Open the first focuser the startup scan finds, as it was open at exit.
    #[cfg(feature = "eaf")]
    eaf_autoconnect: bool,
    /// The autofocus run in progress, or the last one (kept for its V-curve).
    #[cfg(all(feature = "focus", has_focuser))]
    autofocus: Option<autofocus::Autofocus>,
    #[cfg(all(feature = "focus", has_focuser))]
    af_cfg: autofocus::AutofocusConfig,

    // Background subtraction
    bg_subtract_enabled: bool,
    bg_percentile: f32,
    bg_image: Option<Arc<Vec<f32>>>,
    /// Percentile `bg_image` was computed at; a mismatch with `bg_percentile`
    /// means a recompute is owed.
    bg_computed_pct: Option<f32>,
    bg_hist_range: Option<(f32, f32)>,
    /// In-flight background estimate: (percentile, image, elapsed).
    pending_bg: Option<Receiver<(f32, Vec<f32>, std::time::Duration)>>,
    /// The loaded FITS file's frames, shared with the playback thread, so the
    /// background can be (re)computed without re-reading the file.
    fits_frames: Option<Arc<fits_source::FitsFrames>>,

    // Async file dialog result
    pending_fits_path: Option<Receiver<Option<std::path::PathBuf>>>,
    // Async FITS loading result (path, source)
    pending_fits_load: Option<Receiver<FitsLoadResult>>,
    /// Every discovered device across all backends, in registry order — the
    /// unified list behind the Source menu, `source_label`, and `open_source`.
    discovered: Vec<sources::DiscoveredSource>,
    /// In-flight discovery of the network backends (GigE broadcast).
    pending_network_discovery: Option<Receiver<Vec<sources::DiscoveredSource>>>,
    /// Whether the Connect-to-Source window is showing.
    connect_dialog_open: bool,
    /// Text of each backend's address-entry field in the Connect dialog,
    /// keyed by descriptor scheme ("gev" → last typed IP).
    manual_inputs: std::collections::HashMap<&'static str, String>,
    /// Substring filter for the GigE controls panel.
    #[cfg(feature = "gev")]
    gev_filter: String,
    /// Substring filter for the INDI properties panel.
    #[cfg(feature = "indi")]
    indi_filter: String,
    /// Error from the last connect attempt (device open, manual-address
    /// parse), shown in the Connect dialog and the side panel.
    camera_error: Option<String>,
}

/// Name of the semibold font family used for headings, section eyebrows, and
/// emphasized labels. egui's `.strong()` only recolors text — real weight has
/// to come from a heavier font, which we synthesize here.
const FONT_STRONG: &str = "strong";

fn strong_family() -> egui::FontFamily {
    egui::FontFamily::Name(FONT_STRONG.into())
}

/// Install the best available system UI + monospace fonts, plus a semibold UI
/// instance for emphasis. The macOS SF files are *variable* fonts, so the
/// semibold is the same file driven to `wght: 600` via the variation axis;
/// other platforms fall back to a static-bold file, then to regular, then to
/// egui's bundled fonts for glyph coverage.
fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::VariationCoords;
    use egui::{FontData, FontFamily};

    // First existing path wins, per role.
    const PROP: &[&str] = &[
        "/System/Library/Fonts/SFNS.ttf",                  // macOS — SF Pro (variable)
        "C:/Windows/Fonts/segoeui.ttf",                    // Windows — Segoe UI
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", // Linux
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    ];
    const PROP_BOLD: &[&str] = &[ // static-bold fallback for non-variable platforms
        "C:/Windows/Fonts/segoeuib.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
    ];
    const MONO: &[&str] = &[
        "/System/Library/Fonts/SFNSMono.ttf", // macOS — SF Mono
        "C:/Windows/Fonts/consola.ttf",       // Windows — Consolas
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
    ];

    let read_first = |paths: &[&str]| {
        paths.iter().find_map(|p| std::fs::read(p).ok().map(|d| (p.to_string(), d)))
    };

    let mut fonts = egui::FontDefinitions::default();

    // Proportional regular + semibold instance.
    if let Some((path, data)) = read_first(PROP) {
        let variable = path.contains("SFNS");

        let mut reg = FontData::from_owned(data.clone());
        reg.tweak.y_offset_factor = -0.02;
        fonts.font_data.insert("ui".to_owned(), reg.into());
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".to_owned());

        let mut sb = if variable {
            let mut d = FontData::from_owned(data);
            d.tweak.coords = VariationCoords::new([(b"wght", 600.0)]);
            d
        } else if let Some((_, bold)) = read_first(PROP_BOLD) {
            FontData::from_owned(bold)
        } else {
            FontData::from_owned(data)
        };
        sb.tweak.y_offset_factor = -0.02;
        fonts.font_data.insert("ui_semibold".to_owned(), sb.into());

        // Semibold family, with regular UI + egui defaults as glyph fallback.
        let mut fam = vec!["ui_semibold".to_owned()];
        if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
            fam.extend(prop.iter().filter(|n| *n != "ui_semibold").cloned());
        }
        fonts.families.insert(strong_family(), fam);
    }

    // Monospace.
    if let Some((path, data)) = read_first(MONO) {
        let mut md = FontData::from_owned(data);
        if path.contains("SFNSMono") {
            md.tweak.scale = 0.95; // SF Mono runs large; match the proportional cap height
        }
        md.tweak.y_offset_factor = -0.02;
        fonts.font_data.insert("ui_mono".to_owned(), md.into());
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "ui_mono".to_owned());
    }

    // Guarantee the strong family resolves even if no system UI font loaded.
    if !fonts.families.contains_key(&strong_family()) {
        let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
        fonts.families.insert(strong_family(), fallback);
    }

    ctx.set_fonts(fonts);
}

impl ViewerApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Load system UI + monospace fonts (with a real semibold for emphasis).
        install_fonts(&cc.egui_ctx);

        // A terminal Ctrl-C (or SIGTERM from a supervisor) becomes a normal
        // window close, so `on_exit` runs: recording flushed, camera stopped
        // and released, settings saved. A second signal while that is in
        // progress exits immediately, in case a camera teardown hangs.
        {
            let ctx = cc.egui_ctx.clone();
            let result = ctrlc::set_handler(move || {
                if QUIT_REQUESTED.swap(true, Ordering::SeqCst) {
                    std::process::exit(130);
                }
                ctx.request_repaint();
            });
            if let Err(e) = result {
                tracing::warn!("signal handler not installed: {e}");
            }
        }

        // Theme
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.text_styles.insert(egui::TextStyle::Body, egui::FontId::new(13.0, egui::FontFamily::Proportional));
        style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::new(15.5, strong_family()));
        style.text_styles.insert(egui::TextStyle::Button, egui::FontId::new(13.0, egui::FontFamily::Proportional));
        style.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::new(12.5, egui::FontFamily::Monospace));
        style.text_styles.insert(egui::TextStyle::Small, egui::FontId::new(11.0, egui::FontFamily::Proportional));

        style.spacing.item_spacing = egui::vec2(6.0, 4.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.slider_width = 140.0;
        style.spacing.icon_width = 16.0;
        style.spacing.icon_spacing = 6.0;
        style.spacing.combo_width = 110.0;

        // Theme colors are applied each frame by apply_theme()
        cc.egui_ctx.set_global_style(style);

        let mut app = Self::idle(cc.egui_ctx.clone());
        app.discovered = sources::discover(false);
        app.start_network_discovery();
        #[cfg(feature = "starsolve")]
        app.load_config();
        let ui_cfg = UiConfig::load();
        app.apply_ui_config(&ui_cfg);

        // A focuser is its own device: reopen it if it was open last time.
        // The scan runs on its own thread; the connect follows when it lands.
        #[cfg(feature = "eaf")]
        {
            app.eaf_autoconnect = ui_cfg.eaf_connect == Some(true);
            app.refresh_eaf_devices();
        }

        // Startup source precedence: an explicit CLI descriptor (or bare FITS
        // path) wins; otherwise reconnect to the last source used; otherwise
        // stay idle and let the user pick from the Source menu.
        if let Some(arg) = std::env::args().nth(1) {
            match CameraSource::parse_descriptor(&arg) {
                Ok(src) => app.open_source(src),
                Err(e) => app.add_log(LogEntry::error(format!("Command-line source: {}", e))),
            }
        } else if let Ok(desc) = std::fs::read_to_string(Self::last_source_path()) {
            let desc = desc.trim();
            if !desc.is_empty() {
                match CameraSource::parse_descriptor(desc) {
                    Ok(src) => {
                        app.add_log(LogEntry::info(format!("Reconnecting to last source: {}", desc)));
                        app.open_source(src);
                    }
                    Err(e) => app.add_log(LogEntry::error(format!("Remembered source: {}", e))),
                }
            }
        }

        app
    }

    /// Construct without enumerating hardware or reconnecting to a source.
    fn idle(ctx: egui::Context) -> Self {
        let (frame_tx, frame_rx, pump_drops) = FrameSender::channel(ctx);
        let (log_tx, log_rx) = bounded(64);

        let log = vec![LogEntry::info("Viewer started".to_string())];

        // Each addressed backend's connect field starts at its registry
        // default ("localhost" for INDI, empty for GigE).
        #[allow(unused_mut)]
        let mut manual_inputs: std::collections::HashMap<&'static str, String> = sources::backends()
            .iter()
            .filter_map(|b| b.manual.as_ref().map(|m| (b.scheme, m.default.to_string())))
            .collect();
        // Pre-fill the manual GigE connect field with the last IP we connected
        // to, so a reachable-by-unicast camera is one click away on relaunch.
        #[cfg(feature = "gev")]
        if let Ok(ip) = std::fs::read_to_string(Self::gev_last_ip_path()) {
            let ip = ip.trim().to_string();
            if !ip.is_empty() {
                manual_inputs.insert("gev", ip);
            }
        }

        // The app is built idle; the startup source (CLI argument or the
        // remembered last source) is opened after construction, below.
        let camera_source = CameraSource::None;
        let capture_state = CaptureState::Stopped;
        let capture_running = false;

        let ui_theme = widgets::UiTheme::Dark;

        #[cfg(feature = "starsolve")]
        let (solve_tx, solve_rx) = spawn_solve_worker();

        Self {
            frame_tx, frame_rx,
            current_frame: None,
            #[cfg(feature = "gev")]
            frame_pool_return: None,
            display_params: DisplayParams { scale_min: 0.0, scale_max: 4095.0, ..Default::default() },
            colormap: Colormap::new(ColormapKind::Grayscale),
            scale_mode: ScaleMode::Auto,
            image_viewer: ImageViewer::new(),
            zoom_texture: None,
            zoom_rgba: Vec::new(),
            zoom_key: None,
            frame_serial: 0,
            ui_theme,
            cursor_pixel: None, cursor_value: None,
            asinh_auto_offset: true,
            hist_drag: None,
            hist_log_y: false,
            hist_rgb: true,
            hist_x_range: HistXRange::Data,
            overlay_items: Vec::new(),
            overlays_hidden: false,
            #[cfg(feature = "starsolve")]
            show_centroids: false,
            #[cfg(feature = "starsolve")]
            show_matched_stars: true,
            #[cfg(feature = "starsolve")]
            show_star_names: true,
            #[cfg(feature = "starsolve")]
            centroid_config: tetra3::CentroidExtractionConfig::default(),
            #[cfg(feature = "starsolve")]
            #[cfg(feature = "starsolve")]
            solve_enabled: true,
            #[cfg(feature = "starsolve")]
            centroid_count: 0,
            #[cfg(feature = "starsolve")]
            centroid_time_ms: 0.0,
            #[cfg(feature = "starsolve")]
            solver_db: None,
            #[cfg(feature = "starsolve")]
            solver_db_path: None,
            #[cfg(feature = "starsolve")]
            solver_catalog_path: None,
            #[cfg(feature = "starsolve")]
            gen_rx: None,
            #[cfg(feature = "starsolve")]
            db_load: None,
            #[cfg(feature = "starsolve")]
            gen_started: None,
            #[cfg(feature = "starsolve")]
            show_build_prompt: false,
            #[cfg(feature = "starsolve")]
            fov_estimate_deg: 15.0,
            #[cfg(feature = "starsolve")]
            solve_tx,
            #[cfg(feature = "starsolve")]
            solve_rx,
            #[cfg(feature = "starsolve")]
            solve_busy: false,
            #[cfg(feature = "starsolve")]
            solve_generation: 0,
            #[cfg(feature = "starsolve")]
            last_centroids: Vec::new(),
            #[cfg(feature = "starsolve")]
            last_solve: None,
            #[cfg(feature = "starsolve")]
            last_field_match: None,
            #[cfg(feature = "starsolve")]
            extract_error: None,
            #[cfg(feature = "starsolve")]
            psf_sigma_estimate: None,
            #[cfg(feature = "focus")]
            focus_history: focus::FocusHistory::new(400),
            #[cfg(feature = "focus")]
            focus_last: None,
            #[cfg(feature = "focus")]
            focus_use_roi: false,
            #[cfg(feature = "focus")]
            focus_show_labels: false,
            #[cfg(feature = "focus")]
            focus_plot: FocusPlot::Hfr,
            #[cfg(feature = "starsolve")]
            camera_model: None,
            #[cfg(feature = "starsolve")]
            camera_model_path: None,
            frame_times: Vec::new(), fps: 0.0,
            pump_drops,
            ui_drain_drops: 0,
            #[cfg(feature = "gev")]
            gev_rate_mbps: 0.0,
            #[cfg(feature = "gev")]
            gev_rate_prev: (0, Instant::now()),
            camera_source, capture_state, capture_running,
            recording: None,
            fits_fps: Arc::new(AtomicU32::new(10)),
            fits_playback: Arc::new(FitsPlayback::new()),
            side_panel_open: true,
            bottom_tab: BottomTab::Histogram,
            bottom_panel_open: true,
            side_panel_width: 220.0,
            side_panel_settle: 3,
            bottom_panel_height: 300.0,
            window_geometry: None,
            log, log_rx, log_tx,
            #[cfg(has_focuser)]
            focuser: None,
            #[cfg(feature = "eaf")]
            eaf_devices: Vec::new(),
            #[cfg(feature = "eaf")]
            eaf_selected: 0,
            #[cfg(feature = "eaf")]
            eaf_scan: None,
            #[cfg(feature = "eaf")]
            eaf_autoconnect: false,
            #[cfg(all(feature = "focus", has_focuser))]
            autofocus: None,
            #[cfg(all(feature = "focus", has_focuser))]
            af_cfg: autofocus::AutofocusConfig::default(),
            log_seen: 0,
            bg_subtract_enabled: false,
            bg_percentile: 0.35,
            bg_image: None,
            bg_computed_pct: None,
            bg_hist_range: None,
            pending_bg: None,
            fits_frames: None,
            pending_fits_path: None,
            pending_fits_load: None,
            discovered: Vec::new(),
            pending_network_discovery: None,
            connect_dialog_open: false,
            manual_inputs,
            #[cfg(feature = "gev")]
            gev_filter: String::new(),
            #[cfg(feature = "indi")]
            indi_filter: String::new(),
            camera_error: None,
        }
    }

    fn add_log(&mut self, entry: LogEntry) {
        self.log.push(entry);
        if self.log.len() > 500 {
            self.log.remove(0);
            self.log_seen = self.log_seen.saturating_sub(1);
        }
    }

    /// Warnings and errors that arrived since the Log tab was last shown.
    fn unread_log(&self) -> impl Iterator<Item = &LogEntry> {
        self.log[self.log_seen.min(self.log.len())..]
            .iter()
            .filter(|e| matches!(e.level, LogLevel::Error | LogLevel::Warn))
    }

    fn pal(&self) -> widgets::Palette {
        self.ui_theme.palette()
    }

    /// Total frames dropped in the app's own software pipeline since capture
    /// started (independent of any network loss): producer→UI channel-full
    /// drops plus the UI's keep-latest discards, and for the GigE backend the
    /// receive→control handoff drops and the frames whose decode was skipped
    /// because the UI channel was already full.
    fn dropped_total(&self) -> u64 {
        #[allow(unused_mut)]
        let mut total = self.pump_drops.load(Ordering::Relaxed) + self.ui_drain_drops;
        #[cfg(feature = "gev")]
        if let CaptureState::Gev { ref handle, .. } = self.capture_state {
            let s = &handle.drop_stats;
            total += s.rx_to_control.load(Ordering::Relaxed)
                + s.control_to_ui.load(Ordering::Relaxed)
                + s.decode_skipped.load(Ordering::Relaxed);
        }
        total
    }

    /// Recompute the smoothed GigE receive rate (MB/s) from the running byte
    /// counter over ~1 s windows. Resets to 0 when no GigE camera is streaming.
    #[cfg(feature = "gev")]
    fn update_gev_rate(&mut self) {
        if let CaptureState::Gev { ref handle, .. } = self.capture_state {
            let bytes = handle.received_bytes.load(Ordering::Relaxed);
            let (prev_bytes, prev_at) = self.gev_rate_prev;
            let dt = prev_at.elapsed().as_secs_f64();
            if dt >= 1.0 {
                let delta = bytes.saturating_sub(prev_bytes) as f64;
                self.gev_rate_mbps = delta / dt / 1.0e6;
                self.gev_rate_prev = (bytes, Instant::now());
            }
        } else if self.gev_rate_mbps != 0.0 {
            self.gev_rate_mbps = 0.0;
            self.gev_rate_prev = (0, Instant::now());
        }
    }

    /// Human-readable label for the current image source.
    fn source_label(&self) -> String {
        match &self.camera_source {
            CameraSource::None => "No source".to_string(),
            CameraSource::FitsFile(path) => {
                format!("FITS: {}", path.file_name().unwrap_or_default().to_string_lossy())
            }
            #[cfg(feature = "indi")]
            CameraSource::Indi(host) => format!("INDI: {}", host),
            // Discovered-device backends: name from the unified list, falling
            // back to the descriptor for a device that is no longer visible.
            #[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam"))]
            other => self
                .discovered
                .iter()
                .find(|d| d.source == *other)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| other.descriptor().unwrap_or_default()),
        }
    }

    /// Open the native FITS file picker on a worker thread. No-op if one is
    /// already pending; the chosen path is consumed by `poll_fits_load`.
    fn open_fits_dialog(&mut self) {
        if self.pending_fits_path.is_some() {
            return;
        }
        let (tx, rx) = bounded(1);
        self.pending_fits_path = Some(rx);
        std::thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("FITS", &["fits", "fit", "fts"])
                .pick_file();
            let _ = tx.send(result);
        });
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        let pal = self.pal();
        let mut style = (*ctx.global_style()).clone();

        let r = egui::CornerRadius::same(6);
        style.visuals.dark_mode = self.ui_theme.is_dark();
        style.visuals.widgets.noninteractive.corner_radius = r;
        style.visuals.widgets.inactive.corner_radius = r;
        style.visuals.widgets.hovered.corner_radius = r;
        style.visuals.widgets.active.corner_radius = r;
        style.visuals.panel_fill = pal.panel_fill;
        style.visuals.window_fill = pal.window_fill;
        // Text input / DragValue backgrounds
        style.visuals.extreme_bg_color = pal.extreme_bg;
        style.visuals.faint_bg_color = pal.faint_bg;
        style.visuals.widgets.noninteractive.bg_fill = pal.panel_fill;
        style.visuals.widgets.noninteractive.weak_bg_fill = pal.panel_fill;
        style.visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, pal.section_border);
        style.visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, pal.text_primary);
        style.visuals.widgets.inactive.bg_fill = pal.bg_raised;
        style.visuals.widgets.inactive.weak_bg_fill = pal.bg_raised; // native button background
        style.visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, pal.border);
        style.visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.5, pal.text_secondary);
        style.visuals.widgets.hovered.bg_fill = pal.bg_hover;
        style.visuals.widgets.hovered.weak_bg_fill = pal.bg_hover;
        style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.5, pal.accent_light);
        style.visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.5, pal.accent);
        style.visuals.widgets.active.bg_fill = pal.bg_hover;
        style.visuals.widgets.active.weak_bg_fill = pal.bg_hover;
        style.visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5, pal.accent);
        style.visuals.widgets.active.fg_stroke = egui::Stroke::new(2.0, pal.accent);
        // Open widgets (active combo boxes, text edits in focus)
        style.visuals.widgets.open.bg_fill = pal.bg_raised;
        style.visuals.widgets.open.weak_bg_fill = pal.bg_raised;
        style.visuals.widgets.open.bg_stroke = egui::Stroke::new(1.5, pal.accent);
        style.visuals.widgets.open.fg_stroke = egui::Stroke::new(2.0, pal.accent);
        style.visuals.widgets.open.corner_radius = r;
        style.visuals.selection.bg_fill = pal.accent;
        style.visuals.selection.stroke = egui::Stroke::new(1.5, pal.check_mark);
        style.visuals.hyperlink_color = pal.accent;
        style.visuals.override_text_color = Some(pal.text_primary);
        style.visuals.window_shadow = egui::Shadow {
            offset: [0, 4], blur: 12, spread: 0,
            color: egui::Color32::from_rgba_unmultiplied(0, 0, 0, 15),
        };
        ctx.set_global_style(style);
    }

    fn poll_log(&mut self) {
        while let Ok(entry) = self.log_rx.try_recv() {
            self.add_log(entry);
        }
        if let Some(rx) = LIBRARY_LOG.get() {
            while let Ok(entry) = rx.try_recv() {
                self.add_log(entry);
            }
        }
    }

    fn cycle_colormap(&mut self) {
        let all = ColormapKind::ALL;
        let i = all.iter().position(|&k| k == self.colormap.kind).unwrap_or(0);
        self.colormap = Colormap::new(all[(i + 1) % all.len()]);
    }

    /// One-shot "best view": set manual limits around the sky background and
    /// the bulk of the stars, with an asinh stretch pivoted on the background.
    /// Deliberately not a scale mode: a stretch recomputed every frame makes a
    /// live view flicker, and the result is a starting point to adjust.
    fn auto_stretch(&mut self) {
        let Some(st) = self.current_frame.as_ref().and_then(|f| f.hist.auto_stretch()) else {
            return;
        };
        self.scale_mode = ScaleMode::Manual;
        let dp = &mut self.display_params;
        dp.scale_min = st.min;
        dp.scale_max = st.max;
        dp.transfer = imageview::TransferFn::Asinh;
        dp.gamma = st.alpha;
        dp.asinh_offset = st.offset;
    }

    fn cycle_scale_mode(&mut self) {
        let all = ScaleMode::ALL;
        let i = all.iter().position(|&(m, _)| m == self.scale_mode).unwrap_or(0);
        self.scale_mode = all[(i + 1) % all.len()].0;
    }

    /// Sky position under the cursor from the last plate solve, as
    /// `(RA, Dec)` in degrees. `None` without a lock on this frame size.
    #[cfg(feature = "starsolve")]
    fn cursor_sky(&self) -> Option<(f64, f64)> {
        let (px, py) = self.cursor_pixel?;
        let frame = self.current_frame.as_ref()?;
        let sol = self.last_solve.as_ref()?.as_ref().ok()?;
        let cam = &sol.camera_model;
        if cam.image_width != frame.width || cam.image_height != frame.height {
            return None;
        }
        // Solver pixels are centred on the image, +Y down; aim at the middle
        // of the hovered pixel.
        Some(sol.pixel_to_world(
            px as f64 + 0.5 - frame.width as f64 / 2.0,
            py as f64 + 0.5 - frame.height as f64 / 2.0,
        ))
    }

}

/// Set by the signal handler; the next UI pass turns it into a window close.
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// A solver database loading from disk on a worker thread.
#[cfg(feature = "starsolve")]
struct SolverDbLoad {
    rx: Receiver<Result<tetra3::SolverDatabase, String>>,
    path: std::path::PathBuf,
    started: Instant,
    /// Fall back to the cached/bundled default database if this load fails.
    fallback: bool,
}

#[cfg(any(feature = "svbony", feature = "toupcam"))]
fn process_image(img: DynamicImage, bit_depth: u8) -> FrameData {
    let width = img.width();
    let height = img.height();
    // Integer mono images stay `u16` (no widening copy); only the RGB→luma
    // weighting, which is fractional, needs `f32`.
    match &img {
        DynamicImage::ImageLuma8(g) => {
            let mono: Vec<u16> = g.as_raw().iter().map(|&v| v as u16).collect();
            FrameData::new_u16(mono, width, height, bit_depth)
        }
        DynamicImage::ImageLuma16(g) => {
            FrameData::new_u16(g.as_raw().clone(), width, height, bit_depth)
        }
        DynamicImage::ImageRgb8(rgb) => {
            let mono: Vec<f32> = rgb.pixels().map(|p| 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32).collect();
            FrameData::new(mono, width, height, bit_depth)
        }
        _ => {
            let gray = img.to_luma8();
            let mono: Vec<u16> = gray.as_raw().iter().map(|&v| v as u16).collect();
            FrameData::new_u16(mono, width, height, bit_depth)
        }
    }
}

fn snap_floor(v: f32, step: f32) -> f32 { (v / step).floor() * step }

fn snap_ceil(v: f32, step: f32) -> f32 { (v / step).ceil() * step }

/// ZScale algorithm (simplified IRAF/DS9 style).
/// Samples pixels, sorts them, fits a line to the central portion,
/// and derives display min/max that rejects outliers.
fn zscale(data: &Pixels) -> (f64, f64) {
    if data.is_empty() { return (0.0, 1.0); }

    // Sample up to 10000 evenly spaced pixels, read straight from the frame's
    // native buffer: only the samples are widened, never the whole frame.
    let n_samples = data.len().min(10_000);
    let step = data.len() as f64 / n_samples as f64;
    let mut samples: Vec<f64> = (0..n_samples)
        .map(|i| data.value_at((i as f64 * step) as usize).unwrap_or(0.0) as f64)
        .collect();
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    // Remove the bottom and top 0.5% as extreme outliers
    let trim = (samples.len() as f64 * 0.005) as usize;
    let trimmed = if trim > 0 && samples.len() > 2 * trim + 2 {
        &samples[trim..samples.len() - trim]
    } else {
        &samples
    };

    let n = trimmed.len();
    if n < 2 { return (samples[0], samples[samples.len() - 1]); }

    // Fit a line: y = a + b*x where x is the index, y is the pixel value
    // This captures the "ramp" of the sorted distribution
    let n_f = n as f64;
    let sum_x: f64 = (0..n).map(|i| i as f64).sum();
    let sum_y: f64 = trimmed.iter().sum();
    let sum_xy: f64 = trimmed.iter().enumerate().map(|(i, &v)| i as f64 * v).sum();
    let sum_x2: f64 = (0..n).map(|i| (i as f64) * (i as f64)).sum();

    let denom = n_f * sum_x2 - sum_x * sum_x;
    let (_intercept, slope) = if denom.abs() > 1e-10 {
        let b = (n_f * sum_xy - sum_x * sum_y) / denom;
        let a = (sum_y - b * sum_x) / n_f;
        (a, b)
    } else {
        (trimmed[0], 0.0)
    };

    // The median value and its position
    let median = trimmed[n / 2];

    // Use the slope to determine display range:
    // zmin/zmax are median ± (n/2 * slope * contrast)
    let contrast = 0.25; // DS9 default-ish
    let half_range = (n as f64 / 2.0) * slope.abs() / contrast;

    let zmin = (median - half_range).max(trimmed[0]);
    let zmax = (median + half_range).min(trimmed[n - 1]);

    if zmax <= zmin {
        (trimmed[0], trimmed[n - 1])
    } else {
        (zmin, zmax)
    }
}

fn main() -> Result<()> {
    // Capture panics to a file so a GUI crash is diagnosable even when the
    // app wasn't launched from a terminal (Finder, `open`, crash-after-close).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let report = format!("{}\n\n{}", info, std::backtrace::Backtrace::force_capture());
        let dir = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("astroviewer");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("last_panic.txt"), &report);
        default_hook(info);
    }));

    if std::env::args().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: astroviewer [SOURCE]\n\n\
             SOURCE selects the input at startup: a FITS file path, or a descriptor\n\
             \x20 file:<path>      FITS file\n\
             \x20 toupcam:<id>     ToupTek camera (requires the `toupcam` feature)\n\
             \x20 svb:<id>         SVBony camera (requires the `svbony` feature)\n\
             \x20 gev:<ip-or-id>   GigE Vision camera (requires the `gev` feature)\n\
             \x20 indi:<host[:port]>  INDI/INDIGO server (requires the `indi` feature)\n\n\
             With no SOURCE, the viewer reconnects to the last source used\n\
             (remembered across runs); if there is none, it starts idle —\n\
             pick a source from the Source menu."
        );
        return Ok(());
    }
    // cameleon_genapi logs an ERROR every time it constructs an error, even for
    // ones we handle (e.g. probing chunk-backed features we then skip) — keep
    // its internal logging out; failures we care about are reported by our code.
    {
        use tracing_subscriber::prelude::*;
        let (library_log_tx, library_log_rx) = bounded(256);
        let _ = LIBRARY_LOG.set(library_log_rx);
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
                    .add_directive("cameleon_genapi=off".parse().expect("valid directive")),
            )
            .with(tracing_subscriber::fmt::layer())
            .with(LogTabLayer(library_log_tx))
            .init();
    }
    let options = eframe::NativeOptions {
        // Setting an explicit (empty) icon suppresses eframe's default behavior of
        // loading the bundled egui logo and calling setApplicationIconImage shortly
        // after launch — which would overwrite the macOS Dock icon (and Windows
        // taskbar icon) provided by the app bundle's .icns / the exe's embedded .ico.
        // With IconData::default(), eframe leaves the OS-provided icon untouched.
        viewport: {
            let saved = UiConfig::load();
            let mut vp = egui::ViewportBuilder::default()
                .with_inner_size(saved.window_size.filter(|s| s[0] >= 400.0 && s[1] >= 300.0).unwrap_or([1400.0, 1000.0]))
                .with_title("AstroViewer")
                .with_icon(egui::IconData::default());
            if let Some(pos) = saved.window_pos {
                vp = vp.with_position(pos);
            }
            vp
        },
        ..Default::default()
    };
    eframe::run_native("AstroViewer", options, Box::new(|cc| Ok(Box::new(ViewerApp::new(cc)))))
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    Ok(())
}

#[cfg(all(test, feature = "starsolve"))]
mod centroid_config_tests {
    use super::sanitize_centroid_config;

    #[test]
    fn settings_tetra3_rejects_are_repaired() {
        let mut cfg = tetra3::CentroidExtractionConfig {
            sigma_threshold: 0.0,
            psf_sigma: 25.0,
            bg_block_size: 0,
            max_elongation: Some(0.7),
            ..Default::default()
        };
        sanitize_centroid_config(&mut cfg);
        assert!(cfg.sigma_threshold > 0.0);
        assert!(cfg.psf_sigma > 0.0 && cfg.psf_sigma <= 10.0);
        assert!(cfg.bg_block_size >= 1);
        assert_eq!(cfg.max_elongation, None);
    }

    #[test]
    fn valid_settings_are_left_alone() {
        let mut cfg = tetra3::CentroidExtractionConfig {
            sigma_threshold: 4.5,
            psf_sigma: 2.2,
            bg_block_size: 48,
            max_elongation: Some(1.0),
            ..Default::default()
        };
        sanitize_centroid_config(&mut cfg);
        assert_eq!((cfg.sigma_threshold, cfg.psf_sigma, cfg.bg_block_size), (4.5, 2.2, 48));
        assert_eq!(cfg.max_elongation, Some(1.0));
    }

    /// A config file written before tetra3 0.15 still loads, and its
    /// threshold, which was on a different scale, is not carried over.
    #[test]
    fn pre_0_15_config_file_loads_with_new_defaults() {
        let old = r#"{"solver_db_path":"","fov_estimate_deg":10.0,"sigma_threshold":12.0,
            "min_pixels":5,"max_pixels":2000,"max_centroids":40,"local_bg_block_size":null,
            "max_elongation":2.5,"matched_filter_sigma":0.6,"tracking_mode":true}"#;
        let cfg: super::SavedConfig = serde_json::from_str(old).unwrap();
        let def = tetra3::CentroidExtractionConfig::default();
        assert_eq!(cfg.snr_threshold, def.sigma_threshold);
        assert_eq!(cfg.psf_sigma, def.psf_sigma);
        assert_eq!(cfg.bg_block_size, def.bg_block_size);
        assert_eq!((cfg.max_pixels, cfg.max_centroids, cfg.max_elongation), (2000, Some(40), Some(2.5)));
        // `tracking_mode` is a retired key: ignored, not an error.
        assert!(cfg.reject_hot_pixels);
    }

    /// The hint cone follows the field of view, within fixed bounds.
    #[test]
    fn hint_uncertainty_scales_with_fov() {
        let deg = |fov: f32| super::solver::hint_uncertainty_rad(fov.to_radians()).to_degrees();
        assert!((deg(3.33) - 0.333).abs() < 1e-3);
        assert!((deg(10.0) - 1.0).abs() < 1e-3);
        assert!((deg(0.2) - 0.05).abs() < 1e-4, "floor");
        assert!((deg(50.0) - 2.0).abs() < 1e-4, "ceiling");
        assert!((deg(f32::NAN) - 2.0).abs() < 1e-4, "unusable FOV keeps the old value");
    }
}
