# AstroViewer

A live camera image viewer for astronomy, built with Rust and egui. It displays
frames from USB and network cameras (or FITS files) with false-color mapping,
interactive scaling, histograms, zoom, star-centroid overlays, live plate
solving, and FITS recording.

## In-app help

Open **Help** in the menu bar. All four pages work offline.

- **Quick Guide** covers opening a source, playback, display, zoom and recording.
- **Overlay Reference** explains the marker shapes, matching and measurements.
- **Keyboard Shortcuts** lists the keys for your platform.
- **About AstroViewer** shows the version, platform, enabled features and core dependencies.

Press **Esc** or use the window close button to return to the image.

## Camera backends

Backends are selected at build time with Cargo features:

| Feature | Source | Connects by |
|---|---|---|
| `svbony` | SVBony USB cameras | discovery |
| `toupcam` | ToupTek USB/GigE cameras (and rebrands: Altair, Omegon, RisingCam, …) | discovery |
| `gev` | Any GigE Vision camera (pure-Rust transport + GenICam) | discovery or IP address |
| `indi` | INDI / INDIGO server | host\[:port\] address |
| `starsolve` | Centroid extraction + lost-in-space plate solving ([tetra3 0.16](https://crates.io/crates/tetra3/0.16.0)) | — |
| `focus` | Focus assist: HFR readout and trend (implies `starsolve`) | — |
| `eaf` | ZWO EAF electronic focuser; with `focus`, V-curve autofocus | discovery |
| `all` | Everything above | — |

FITS file playback is always built in.

```bash
# Build with every backend
cargo build --release --features all

# Or just what you need
cargo build --release --features svbony,indi
```

## Release packages

The GitHub releases are built with `--features all`. Each package bundles the
vendor libraries it needs; the Gaia catalog for plate solving is included.

| Package | Bundled | Needs from the system |
|---|---|---|
| `viewer-macos.zip` | signed, notarized `Viewer.app` with libusb and libtoupcam | macOS 11+ |
| `viewer-windows.zip` | `viewer.exe`, `SVBCameraSDK.dll`, `toupcam.dll`, `EAF_focuser.dll` | — |
| `viewer-linux-*.tar.gz` | `viewer`, libusb, libtoupcam | GTK 3, OpenGL, `libudev1` |

On Linux, copy the included udev rule so the ZWO EAF focuser can be opened
without root, then replug the focuser:

```bash
sudo cp 99-zwo-eaf.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

## Running

```bash
# Start idle (or reconnect to the last source used)
cargo run --release --features all

# Or name a source on the command line
viewer path/to/capture.fits          # bare FITS path
viewer file:/data/capture.fits       # explicit scheme
viewer svb:0                         # SVBony camera id
viewer toupcam:<id>                  # ToupTek enumeration id
viewer gev:192.168.0.2               # GigE camera by IP (or by discovered id)
viewer indi:astro.local:7624         # INDI server
```

With no argument the viewer reconnects to the last source it used; the same
descriptor strings are what it remembers between runs. `viewer --help` prints
the full list.

## Choosing a source: the Connect dialog

On the welcome screen, choose **Open FITS…**, drop a FITS file onto the
viewer, or choose **Connect Camera…**. If a remembered source fails to
reconnect, use **Reopen** to try it again.

**Source ▸ Connect…** (or the **Connect…** button in the side panel) opens a
connection manager listing every backend compiled into the binary:

- Discovered devices appear grouped under their backend, one click to connect.
- **GigE Vision** has an IP field for cameras that are reachable by unicast
  but don't answer broadcast discovery (the last-used IP is remembered).
- **INDI** has a server field (`host` or `host:port`). After connecting, pick
  a device and control it from the Controls tab.
- **Files ▸ Open FITS…** opens the native file picker.
- **⟳ Refresh** re-enumerates all backends.

The Source menu also lists discovered cameras directly for quick switching,
plus Play/Stop for the current source. With no source selected, Play opens
the Connect dialog instead of doing nothing.

### GigE Vision troubleshooting

Controls appear but no image is a transport problem, and the **Log** tab
says which kind. Three seconds after acquisition starts the viewer reports
either *no GVSP packets received* (a host firewall or endpoint agent is
dropping inbound UDP to this program, the packet size is larger than the link
carries, the camera is waiting for a trigger, or another application holds
control) or *packets received but no frame completed* (packet loss or a
packet-size mismatch). The stream line logged at connect shows the negotiated
and effective packet size and the socket buffer the OS granted.

Environment variables for diagnosis:

- `GEV_PACKET_SIZE=1500` caps the GVSP packet size. Try this first on a NIC
  with jumbo frames enabled: a camera that accepts a size the path cannot
  carry streams nothing.
- `GEV_TRACE=1` logs packets per second, frames completed and decoded, and
  time spent on control traffic and decoding once a second.
- `GEV_PIXEL_FORMAT=Mono8` (or any symbolic entry) selects the pixel format
  to try first.

For high-rate cameras, start with `GEV_TRACE=1` in a release build. If
`packets lost` and incomplete frames climb, check that the entire path
supports the negotiated MTU. At 5 Gb/s, 9000-byte packets require roughly
one sixth as many receives as 1500-byte packets. If loss persists, increase
`GEV_SCPD` gradually (camera timestamp ticks between packets). This trades
peak frame rate for a smoother stream. To avoid amplifying congestion,
resends per frame are limited to 25% of its payload packet count or 64
packets, whichever is larger, including retries.

If `rx->ctrl` climbs while packet loss stays low, complete frames are
arriving faster than the control and decode thread can process them.
`ctrl->ui` and `decode skipped` indicate display backpressure. For a
camera-free check of packet parsing and reassembly, run
`cargo test --locked --features gev --bin viewer replay_ -- --include-ignored --nocapture`.
The throughput comparison excludes the network, decoding, display and disk.

To measure drops through the UDP socket, reassembly, two-frame handoff and
Mono8 decoder, run the paced GVSP simulator on an otherwise idle machine.

```sh
cargo test --locked --features gev --bin viewer simulate_gige -- --ignored --nocapture
```

The default sends 1,500 frames of 2048 × 2048 pixels over IPv4 loopback.
Set `GEV_SIM_MTU` (default 9000, try 1500), `GEV_SIM_MBPS` (5000) or
`GEV_SIM_FRAMES` (1500) to vary the load. `GEV_SIM_DROP_EVERY=10` omits
one payload packet every tenth frame to check loss accounting. The sender
limits catch-up after scheduling pauses to `GEV_SIM_CATCHUP_US` (100 µs).
The test fails on unexpected frame loss or a rate more than 1% below target.

Read the measured offered rate before interpreting the loss counts. It
includes estimated Ethernet framing and interframe gaps. Both endpoints
share the same CPU resources. Loopback bypasses the NIC and switch, and
this test excludes camera control, resends, recording and display.

On Windows, allow the program through Windows Defender Firewall when
prompted; the viewer also sends a small datagram to the camera's stream port
so stateful firewalls treat the stream as reply traffic. The
`gev_stream` example (`cargo run --features gev --example gev_stream -- <ip>`)
is a headless version of the same pipeline with per-packet counters.

## Display controls

Click a sidebar heading to collapse or expand its controls. The status bar
shows frame dimensions, bit depth, display FPS, and cursor measurements.
Scale changes apply immediately during pause. Display processing leaves
the original pixels available for hover, analysis and recording.

**View → GPU image rendering** enables GPU linear/gamma and asinh
stretch, colormap lookup and batched star markers in the main view.
Live camera frames use GPU mean binning. At reduced zoom, FITS frames
are mean-binned on the CPU before upload to reduce transfer size. At
full resolution the GPU receives only the visible tiles. GPU rendering
starts enabled when the device supports the compute pipeline.
Turn it off to compare the CPU renderer on the same frame. Textures beyond
device limits use the CPU automatically. The separate ROI window keeps its
existing rendering path.

Changing display levels or palettes reuses the current GPU samples. At
reduced zoom, original FITS sequences of up to 128 frames can also reuse
binned samples across loops if the complete set fits in 192 MiB. This
cache is released when the source stops or the binning changes.

- **Colormaps:** Grayscale, Hot, Viridis, Inferno, Plasma, Magma, Cubehelix,
  Turbo. The Display dropdown previews each gradient.
- **Scale modes:** Full Range (bit-depth), Auto (per-frame min/max), ZScale,
  Manual.
- **Transfer functions:** Linear (with gamma) or Asinh (alpha up to 1000) for
  pulling faint detail out of high-dynamic-range frames.
- **Histogram:** live, with draggable min/max scale lines, optional log-y, and
  per-channel R/G/B curves for color sensors streaming RAW. The handles match
  the Min and Max markers in Display. Night mode uses two shades of red.
- **Background subtraction:** percentile-based temporal background for
  multi-frame FITS. Switching sources clears the background and turns subtraction off.
- **Zoom and pan:** scroll or pinch over the image to zoom at the cursor,
  drag to pan, double-click to fit. The toolbar shows the scale (100% is one
  image pixel per screen pixel) with `−` / `+` / Fit / 1:1 buttons.
- **Zoom window:** right-click-drag a rectangle on the image to open a
  separate zoom window (close with Esc or X, or draw a new rectangle).
- **Cursor readout:** pixel coordinates and value in the status bar, plus
  RA/Dec once a plate solve is locked.
- **FITS playback:** frame scrubber, single-step and pause in the Camera
  section. Stop pauses the file in place and Play resumes it. Looped files
  reuse frame statistics and successful analyses in bounded caches. Changing
  detection settings triggers fresh analysis.
- **Manual scale:** sliders plus exact numeric entry for the min and max.
- **Overlays:** colorbar, pixel axes, hover pixel readout.

Camera controls (exposure, gain, cooling, filter wheel, resolution, trigger
mode, and backend-specific advanced options) appear in the Controls tab and
side panel once a camera is connected.

## Plate solving (`starsolve`)

Enable **Solve** from the Plate Solve tab or the Overlays sidebar. With
`starsolve`, detection works on cameras and FITS files without a database.
A database enables catalog matching and sky coordinates. The app offers to
build one from the bundled catalog on first run. Adjust detection parameters
and the field of view in the Plate Solve tab.

**Plate Solve → Advanced** has two independent options, both off by default.
**PSF fitting** refines clean star positions using the current PSF σ.
**Camera gain** uses your calibrated electrons per digital count (e⁻/ADU)
to account for photon shot noise in position uncertainties and fit weights.
It leaves the camera hardware unchanged. **Reset** turns both options off.

### Star overlays

The **Plate Solve** tab shows an **Overlay key** for the enabled layers.
Hover over a symbol for details or over the sidebar preset for the same key. Inspection markers
have a dark outline at every zoom level. Crosses, ticks and diamonds are
compact at low zoom and expand as you zoom in. Hovering over a marker or
pinning it restores its full size. At Fit, automatic density leaves extra space
around faint ticks. Choose **All** in Advanced to disable thinning.
During FITS playback, the viewer keeps the current image and its markers
together until the next frame’s analysis is ready. The first pass can run
more slowly than later loops, which reuse cached results.

Use **Overlays** in the sidebar to show markers, toggle **Star names** or
choose a preset. Expand **Advanced** for filters, opacity, size, density and
measurement layers. Hold **H** to hide overlays. Hover over a star for a
compact readout near the pointer. It moves away from image edges and hides
while panning or zooming.

Click a star to pin its detailed measurements in a corner. Press **Esc** to
release the pin. Click the highlighted catalog ID to copy its decimal digits,
or hover over it for hexadecimal. Hipparcos gap-fill stars in the merged Gaia
catalog appear with their positive HIP numbers.

Star names require a successful plate solve. The viewer projects its list of
150 named bright stars at every zoom level, including Fit and the zoom window.
At higher zoom, names move clear of bright
cores. Switching presets or filtering detections preserves your name setting.
The sidebar explains when a database or solution is missing or when no
listed stars fall in the field.

| Preset | Display |
| --- | --- |
| Minimal | Sparse open circles at detected centroids |
| Inspection (default) | Classified markers |
| Focus | Measured 3σ shape ellipses at higher zoom, plus HFR colors and labels with `focus` |
| Astrometry | Catalog positions and magnified residual vectors |

An upright cross marks a solve reference. A diagonal cross marks an additional
catalog association. An orange diamond in Inspection marks a bright detection
without an assigned catalog match. A blend, a hot pixel or a moving object
can produce this marker. The shape alone cannot identify the cause. Two side
ticks mark a faint unmatched detection. Without a solution, detections use
open circles. Night mode retains the shapes in shades of red.

Dashed rings show the predicted positions of associated stars. Arrows point
from measured centroids toward predictions. Only the arrows are scaled (1×,
5×, 10× or 25×). The inspector always reports the actual distance in pixels.
The pixel coordinate uses zero-based pixel centers. FWHM is a Gaussian
estimate from the geometric mean of the two measured shape widths. Catalog
magnitude depends on the loaded catalog.

The half-flux radius (HFR) heatmap compares measured stars with their sample median. Colors
run from blue at 30% below the median through green to orange at 30% above
it. Night mode uses brightness. Hover or pin for individual values and zoom
in for additional labels. The viewer skips overlapping labels and draws up
to 4,000 markers per view. Display filters do not limit solver input.

## Focus assist (`focus`)

The Focus tab shows the median half flux radius (HFR) of the brightest 30
unsaturated, round stars in each frame, in large digits, with the best value
since the last reset and a trend plot of recent frames. AstroViewer calculates HFR as the mean
distance from the centroid in pixels, weighted by each pixel’s brightness
above the local background. This can differ from the radius enclosing exactly
half the light. Smaller values generally indicate sharper focus. Once a plate
solve has locked, the readout also gives HFR in arcseconds.

A whole-frame **sharpness** figure (gradient energy over variance, larger is
better) covers the far-out-of-focus regime where stars are donuts the
extractor no longer detects; switch the plot to it for coarse focusing, then
back to HFR. **ROI only** restricts measurement to stars inside the zoom
region, and **Label stars** writes each star's HFR on the image, which makes
tilt and field curvature visible. With a ToupTek focuser attached, samples
carry the focuser position and the best value shows where it was reached.

Focus measurement rides on the plate-solve worker, so it needs **Solve**
enabled in the Plate Solve tab; a star database is not required.

Autofocus requires a connected focuser, **Solve** enabled, and recent live
camera frames. FITS playback supports focus measurements only. Pausing,
changing sources, disabling **Solve**, or losing the stream aborts a sweep
and requests a return to the starting position. The stream timeout is the
greater of 10 seconds and three exposure durations plus 5 seconds.

## Recording

**File ▸ Start Recording** (or the ● button in the toolbar) streams incoming
frames to `~/Documents/AstroViewer/astroviewer-YYYYMMDD-HHMMSS.fits`.
If a name is already taken, the viewer adds `-1`, `-2`, and so on.

The recorder receives decoded frames before the display skips frames. If the
writer queue fills, the capture thread waits for space. Slow storage can still
lead to losses at the camera or network receiver. The red toolbar button shows
elapsed recording time. The status bar counts frames written to the buffered
file. Hover over the count for the file path. Stop waits for the final disk flush.

RAW color frames record the `BAYERPAT` keyword so calibration software can
demosaic them later. With `starsolve` built in and a solve locked, each frame
also carries a standard TAN WCS (`CTYPE`, `CRPIX`, `CRVAL`, `CD` matrix,
`RADESYS`) derived from the latest solve, so the file opens on the sky in
astropy, DS9, PixInsight and the like. Frames recorded before the first lock on the current source,
or after a size change the solve has not caught up with, are written without it.

## Odds and ends

- **Themes:** Dark, Light, and Night (deep-red night vision) via the Theme menu.
- **Keyboard:** `Space` play/stop, `⌘R` record, `⌘O` open FITS, `⌘K`
  connect; `+` / `-` zoom, `F` fit, `1` actual pixels; `M` next colormap,
  `D` next scale mode, `A` axes, `C` colorbar; `,` / `.` step a FITS file
  one frame; `S` toggles the side panel, `B` the bottom panel; `Esc` closes
  the zoom window or Connect dialog. The menus show each shortcut.
- **Remembered between runs:** theme, colormap, scale mode, transfer, gamma,
  the axes and colorbar toggles, panel visibility and sizes, the active
  bottom tab, and the window size and position (`ui.json` in the config
  directory, next to `config.json`).
- **Warnings and errors** show as a count badge on the Log tab and, with the
  latest message, at the right of the status bar; clicking there opens the
  Log. Both clear once the Log tab has been viewed.
- **Ctrl-C** in the terminal (or SIGTERM) closes the window normally: the
  recording is flushed, the camera stopped and released, and settings saved.
  A second Ctrl-C exits immediately.
- Bit depth of a FITS file comes from its `BITDEPTH` keyword when present
  (this app's recordings write it) or else from `BITPIX`; only float data
  falls back to inferring it from the pixel values.
- The UI repaints when a frame actually arrives rather than on a fixed timer,
  so idle and low-frame-rate CPU usage stays low.
- If the app ever crashes, the panic message and backtrace are written to
  `~/Library/Application Support/astroviewer/last_panic.txt` (config dir on
  other platforms) — please include it when reporting a bug.
