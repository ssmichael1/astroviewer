# AstroViewer

AstroViewer is a Rust 2021 desktop application. The Cargo package and binary are
named `viewer`. Use Cargo.toml for current dependency versions and README.md for
user-facing features, command-line sources, and platform setup.

## Build and check

- `cargo run --release -- path/to/image.fits` runs the default FITS viewer.
  Without a source argument the app can reconnect to the last source.
- `cargo test --locked --bin viewer` checks the default build.
- `cargo test --locked --features focus,gev,indi --bin viewer` exercises the
  portable analysis and network paths. Network tests need local sockets.
- `cargo test --locked --all-features --bin viewer` covers the vendor backends
  and autofocus. Release packages use `cargo build --release --features all`.
  Check .github/workflows/release.yml for platform packaging and signing.
- SVBony and ToupTek SDK paths default to sibling checkouts in .cargo/config.toml.
  Override SVBCAMERA_SDK_PATH or TOUPCAM_SDK_PATH as needed. For offline EAF
  builds point ZWO_EAF_SDK_PATH at the extracted SDK.
- tests/generate_db.rs is a data generation utility. Running it with starsolve
  reads data/gaia_merged.bin and writes a large database. Keep generated
  catalogs, databases, recordings and vendor binaries out of commits.

## Code map

- src/main.rs owns ViewerApp and startup. src/ui/ holds the eframe event loop,
  panels, windows and camera controls. src/settings.rs handles configuration and
  solver database provisioning. src/capture.rs manages source changes and frames.
  src/focus_session.rs coordinates focuser connections and autofocus.
  src/sources.rs handles descriptors and discovery. src/camera/ holds SVBony,
  ToupTek, GigE Vision and INDI drivers. src/gige/ implements the network transport.
- src/fits_source.rs handles FITS playback and temporal background estimation.
  src/frame.rs routes decoded frames to the recorder and display.
  Frames use shared native u16 or f32 storage in src/pixels.rs. Keep integer data
  native until a computation requires floats.
- src/imageview.rs mean-bins for display before recoloring. Preserve full-resolution
  data for hover, ROI, analysis and recording. See histogram.rs, colormaps.rs,
  overlays.rs and widgets/ for display controls.
- starsolve enables the tetra3 worker in src/solver.rs. starmatch.rs identifies
  additional centroids. wcs.rs converts centered solver coordinates to 1-based
  FITS pixels. Test parity, optical offsets and frame size when changing WCS.
- focus implies starsolve. focus.rs measures HFR and sharpness. autofocus.rs
  implements the V-curve state machine, backlash compensation and verification.
  build.rs enables has_focuser for eaf or toupcam. Add drivers through the
  FocuserDriver trait in src/focuser/. ToupTek focusers belong to their camera.

## Threading and lifecycle

- Keep vendor enumeration off the UI thread. On macOS ToupTek and EAF SDK calls
  can pump the run loop, re-enter winit and abort the process. Use the persistent
  sdk-scan and eaf-scan threads. EAF binds its HID manager to the first scan
  thread, so a short-lived scan thread can cause a later hot-plug crash.
  Open and operate the EAF on its dedicated driver thread.
- Keep capture, solving and file I/O off the UI thread. Source changes must
  invalidate queued frames, background estimates and outstanding solve results.
  Only live camera measurements may drive autofocus.
- src/recording.rs handles FITS recording. Preserve the separation between
  recording and display frame dropping. Drain and join the writer on stop and
  exit. Add regression tests for changes to these boundaries.
