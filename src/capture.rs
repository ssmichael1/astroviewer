//! Source discovery, capture lifecycle, FITS playback and frame processing.
use super::*;

impl ViewerApp {
    /// Toolbar Stop. For a GigE session, pause acquisition but keep the
    /// session (control, socket, stream channel) so Play resumes without the
    /// teardown-and-reconnect that wedges some cameras' stream engines.
    /// FITS pauses in place. Other sources stop fully.
    pub(super) fn pause_or_stop(&mut self) {
        #[cfg(all(feature = "focus", has_focuser))]
        self.abort_autofocus();
        #[cfg(feature = "gev")]
        if let CaptureState::Gev { handle, .. } = &self.capture_state {
            let _ = handle.cmd_tx.send(camera::gev::GevCmd::Pause);
            self.capture_running = false;
            self.frame_times.clear();
            self.fps = 0.0;
            return;
        }
        // A FITS file pauses in place: its frames stay loaded, so Play picks
        // up where it left off and the scrubber keeps working.
        if matches!(self.capture_state, CaptureState::Fits { .. }) {
            self.fits_playback.paused.store(true, Ordering::Relaxed);
            self.capture_running = false;
            self.frame_times.clear();
            self.fps = 0.0;
            return;
        }
        self.stop_capture();
    }

    /// Jump FITS playback to frame `index` (wrapping), shown even when paused.
    pub(super) fn fits_seek(&mut self, index: i64) {
        let n = self.fits_frames.as_ref().map_or(0, |f| f.num_frames()) as i64;
        if n > 0 && matches!(self.capture_state, CaptureState::Fits { .. }) {
            self.fits_playback.seek.store(index.rem_euclid(n), Ordering::Relaxed);
        }
    }

    /// Step FITS playback by `delta` frames from the one on screen.
    pub(super) fn fits_step(&mut self, delta: i64) {
        let pos = self.fits_playback.pos.load(Ordering::Relaxed) as i64;
        self.fits_seek(pos + delta);
    }

    /// Toolbar Play. Resume a paused GigE session in place; otherwise open the
    /// selected source fresh.
    pub(super) fn play_or_resume(&mut self) {
        // Nothing selected: Play used to do nothing, silently. Send the
        // user to the one place a source can be chosen instead.
        if matches!(self.camera_source, CameraSource::None) {
            self.connect_dialog_open = true;
            return;
        }
        #[cfg(feature = "gev")]
        if let CaptureState::Gev { handle, .. } = &self.capture_state {
            let _ = handle.cmd_tx.send(camera::gev::GevCmd::Resume);
            self.capture_running = true;
            return;
        }
        if matches!(self.capture_state, CaptureState::Fits { .. }) && matches!(self.camera_source, CameraSource::FitsFile(_)) {
            self.fits_playback.paused.store(false, Ordering::Relaxed);
            self.capture_running = true;
            return;
        }
        let source = self.camera_source.clone();
        self.open_source(source);
    }

    pub(super) fn stop_capture(&mut self) {
        self.stop_recording();
        #[cfg(feature = "starsolve")]
        self.reset_solve();
        self.pending_fits_load = None;
        match std::mem::replace(&mut self.capture_state, CaptureState::Stopped) {
            CaptureState::Fits { _stop_tx } => {}
            #[cfg(feature = "svbony")]
            CaptureState::SVBony { mut handle, .. } => {
                let _ = handle.cmd_tx.send(camera::svbony::CameraCmd::Stop);
                // Wait for capture thread to finish so the SDK cleans up before we drop
                if let Some(jh) = handle.join_handle.take() {
                    let _ = jh.join();
                }
            }
            #[cfg(feature = "gev")]
            CaptureState::Gev { mut handle, .. } => {
                handle.stop();
            }
            #[cfg(feature = "toupcam")]
            CaptureState::Toupcam { mut handle, .. } => {
                // A focuser on the camera's port goes with the camera.
                if self.focuser.as_ref().is_some_and(|f| f.is_camera_bound()) {
                    #[cfg(feature = "focus")]
                    { self.autofocus = None; }
                    self.focuser = None;
                }
                let _ = handle.cmd_tx.send(camera::toupcam::ToupCmd::Stop);
                // Wait for the capture thread so the SDK closes cleanly before drop.
                if let Some(jh) = handle.join_handle.take() {
                    let _ = jh.join();
                }
            }
            #[cfg(feature = "indi")]
            CaptureState::Indi { mut handle, .. } => {
                handle.stop();
            }
            CaptureState::Stopped => {}
        }
        self.capture_running = false;
        #[cfg(feature = "gev")]
        { self.frame_pool_return = None; }
        // Reopening a file reloads it, so nothing keeps these alive but us.
        self.fits_frames = None;
        self.pending_bg = None;
        self.frame_times.clear();
        self.fps = 0.0;
        // A previous pump, FITS preview or playback thread may still be sending.
        // Rotate both ends so it cannot reach the new display or recorder.
        (self.frame_tx, self.frame_rx, self.pump_drops) = self.frame_tx.fresh();
        self.ui_drain_drops = 0;
        self.bg_subtract_enabled = false;
        self.bg_image = None;
        self.bg_computed_pct = None;
        self.bg_hist_range = None;
    }

    /// Install `frame` as the current frame, returning the outgoing frame's
    /// `u16` buffer to the GigE decode pool when it is uniquely owned (a clone
    /// still held by the solver or recorder is dropped instead). This is what
    /// makes the pool recycle: the capture thread hands ownership forward, and
    /// the UI hands the spent buffer back here.
    fn replace_current_frame(&mut self, frame: FrameData) {
        let old = self.current_frame.replace(frame);
        #[cfg(feature = "gev")]
        if let (Some(tx), Some(old)) = (&self.frame_pool_return, old) {
            if let Pixels::U16(arc) = old.mono {
                if let Some(buf) = Arc::into_inner(arc) {
                    // Non-blocking: a full pool just drops the buffer.
                    let _ = tx.try_send(buf);
                }
            }
        }
        #[cfg(not(feature = "gev"))]
        drop(old);
    }

    pub(super) fn start_fits(&mut self, path: std::path::PathBuf) {
        self.stop_capture();
        self.add_log(LogEntry::info(format!(
            "Loading FITS: {}...",
            path.file_name().unwrap_or_default().to_string_lossy()
        )));
        self.camera_source = CameraSource::FitsFile(path.clone());

        // Load in a background thread to keep the UI live. The temporal
        // background is not computed here: it is only needed once the user
        // turns subtraction on, and on a long cube it costs as much as the load.
        let (tx, rx) = bounded(1);
        self.pending_fits_load = Some(rx);
        // The first frame goes on screen as soon as it is read; playback
        // starts once the whole file is in. Skipped if the user has moved on
        // to another source by then.
        let frame_tx = self.frame_tx.clone();
        std::thread::spawn(move || {
            let path_str = path.to_str().unwrap_or("").to_string();
            let preview = |mono, w, h, depth| {
                // The preview sender belongs exclusively to this source.
                let _ = frame_tx.deliver(FrameData::from_pixels(mono, w, h, depth));
            };
            match fits_source::FitsSource::from_file_with_preview(&path_str, preview) {
                Ok(source) => { let _ = tx.send(Ok((path, source))); }
                Err(e) => { let _ = tx.send(Err(format!("{}", e))); }
            }
        });
    }

    pub(super) fn poll_fits_load(&mut self) {
        if let Some(rx) = &self.pending_fits_load {
            if let Ok(result) = rx.try_recv() {
                self.pending_fits_load = None;
                match result {
                    Ok((path, source)) => {
                        let nframes = source.num_frames();
                        let w = source.width;
                        let h = source.height;
                        let bd = source.bit_depth;
                        self.fits_frames = Some(source.frames());
                        let (stop_tx, stop_rx) = bounded(1);
                        self.fits_playback = Arc::new(FitsPlayback::new());
                        start_fits_capture(self.frame_tx.clone(), stop_rx, source, self.fits_fps.clone(), self.fits_playback.clone());
                        self.capture_state = CaptureState::Fits { _stop_tx: stop_tx };
                        self.capture_running = true;
                        self.persist_last_source();
                        self.add_log(LogEntry::info(format!(
                            "FITS: {} ({}x{}, {}-bit, {} frames)",
                            path.file_name().unwrap_or_default().to_string_lossy(), w, h, bd, nframes
                        )));
                    }
                    Err(e) => {
                        self.add_log(LogEntry::error(format!("Failed to open FITS: {}", e)));
                    }
                }
            }
        }
    }

    /// Estimate the temporal background from the loaded frames on a worker
    /// thread. One job at a time: if the percentile moves while a job runs,
    /// `poll_bg` notices the mismatch when it lands and starts another.
    pub(super) fn recompute_background(&mut self) {
        let Some(frames) = self.fits_frames.clone() else { return };
        if frames.num_frames() < 2 || self.pending_bg.is_some() {
            return;
        }
        let percentile = self.bg_percentile;
        let (tx, rx) = bounded(1);
        self.pending_bg = Some(rx);
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let bg = frames.compute_background(percentile);
            let _ = tx.send((percentile, bg, t0.elapsed()));
        });
    }

    pub(super) fn poll_bg(&mut self) {
        if let Some(rx) = &self.pending_bg {
            if let Ok((pct, bg, elapsed)) = rx.try_recv() {
                self.pending_bg = None;
                self.bg_image = Some(Arc::new(bg));
                self.bg_computed_pct = Some(pct);
                self.bg_hist_range = None;
                let nframes = self.fits_frames.as_ref().map_or(0, |f| f.num_frames());
                self.add_log(LogEntry::info(format!(
                    "Background: {:.0}th percentile of {} frames in {:.0} ms",
                    pct * 100.0, nframes, elapsed.as_secs_f64() * 1e3
                )));
                if self.bg_percentile != pct {
                    self.recompute_background();
                }
            }
        }
    }

    #[cfg(feature = "svbony")]
    fn start_svbony(&mut self, info: &svbony::CameraInfo) {
        self.stop_capture();
        self.camera_error = None;

        match camera::svbony::start_camera(info, self.frame_tx.clone(), self.log_tx.clone()) {
            Ok(handle) => {
                let control_values: Vec<_> = handle.controls.iter().zip(handle.initial_values.iter())
                    .map(|(caps, &(val, auto))| (caps.control_type, val, auto))
                    .collect();
                self.add_log(LogEntry::info(format!("Camera opened: {}", info.name)));
                let camera_id = info.camera_id;
                self.capture_state = CaptureState::SVBony { handle, control_values };
                self.camera_source = CameraSource::SVBony(camera_id);
                self.capture_running = true;
                self.persist_last_source();
            }
            Err(e) => {
                let msg = format!("Failed to open camera: {}", e);
                self.camera_error = Some(msg.clone());
                self.add_log(LogEntry::error(msg));
            }
        }
    }

    #[cfg(feature = "toupcam")]
    fn start_toupcam(&mut self, info: &toupcam::DeviceInfo) {
        self.stop_capture();
        self.camera_error = None;

        match camera::toupcam::start_camera(info, self.frame_tx.clone(), self.log_tx.clone()) {
            Ok((handle, mut controls)) => {
                self.add_log(LogEntry::info(format!("Camera opened: {}", info.display_name)));
                let id = info.id.clone();
                // The camera's focuser port becomes the app's focuser unless
                // a standalone focuser is already connected.
                if let Some(state) = controls.focuser.take() {
                    if self.focuser.is_none() {
                        let (driver, initial) = focuser::toupcam::ToupFocuserDriver::new(handle.cmd_tx.clone(), &state);
                        self.focuser = Some(focuser::Focuser::new(Box::new(driver), initial));
                        self.add_log(LogEntry::info(format!("Focuser: camera focuser port at {}", state.position)));
                    } else {
                        self.add_log(LogEntry::info("Camera has a focuser port; keeping the connected focuser".into()));
                    }
                }
                self.capture_state = CaptureState::Toupcam { handle: Box::new(handle), controls: Box::new(controls) };
                self.camera_source = CameraSource::Toupcam(id);
                self.capture_running = true;
                self.persist_last_source();
            }
            Err(e) => {
                let msg = format!("Failed to open camera: {}", e);
                self.camera_error = Some(msg.clone());
                self.add_log(LogEntry::error(msg));
            }
        }
    }

    #[cfg(feature = "gev")]
    fn start_gev(&mut self, info: &camera::gev::GevDeviceInfo) {
        self.stop_capture();
        self.camera_error = None;

        match camera::gev::start_camera(info, self.frame_tx.clone(), self.log_tx.clone()) {
            Ok(handle) => {
                let controls = handle.controls.clone();
                self.frame_pool_return = Some(handle.buffer_return.clone());
                self.add_log(LogEntry::info(format!("GigE camera opened: {}", info.display_name())));
                let id = info.id.clone();
                self.capture_state = CaptureState::Gev { handle, controls };
                self.camera_source = CameraSource::Gev(id);
                self.capture_running = true;
                self.persist_last_source();
                // Remember this IP so the manual connect field is pre-filled
                // on the next launch (and reflects the live connection now).
                self.manual_inputs.insert("gev", info.ip.to_string());
                let _ = std::fs::write(Self::gev_last_ip_path(), info.ip.to_string());
            }
            Err(e) => {
                let msg = format!("Failed to open GigE camera: {}", e);
                self.camera_error = Some(msg.clone());
                self.add_log(LogEntry::error(msg));
            }
        }
    }

    /// Open any source by identity — the single entry point used by the CLI
    /// argument, last-source reconnect, and the Source menu. Cameras absent
    /// from the discovered list trigger one re-enumeration before failing.
    pub(super) fn open_source(&mut self, source: CameraSource) {
        match source {
            CameraSource::None => {}
            CameraSource::FitsFile(path) => self.start_fits(path),
            #[cfg(feature = "indi")]
            CameraSource::Indi(host) => self.start_indi(&host),
            // Discovered-device backends, dispatched via the unified list.
            #[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam"))]
            source => {
                // A raw GigE IP connects directly, without waiting on a
                // broadcast re-enumeration it may never answer anyway.
                #[cfg(feature = "gev")]
                if let CameraSource::Gev(id) = &source {
                    if let Ok(ip) = id.parse::<std::net::Ipv4Addr>() {
                        self.start_gev(&camera::gev::GevDeviceInfo {
                            ip,
                            model: String::new(),
                            manufacturer: String::new(),
                            id: ip.to_string(),
                        });
                        return;
                    }
                }
                // A missing device warrants re-enumerating only its own
                // backend, not sweeping every other backend's bus.
                if self.discovered.iter().all(|d| d.source != source) {
                    self.refresh_backend_of(&source);
                }
                match self.discovered.iter().find(|d| d.source == source) {
                    Some(d) => {
                        let info = d.info.clone();
                        self.start_discovered(&info);
                    }
                    None => self.source_not_found(source.descriptor().unwrap_or_default()),
                }
            }
        }
    }

    /// Open a discovered device with its backend's start function.
    #[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam"))]
    fn start_discovered(&mut self, info: &sources::SourceInfo) {
        match info {
            #[cfg(feature = "svbony")]
            sources::SourceInfo::SVBony(info) => self.start_svbony(info),
            #[cfg(feature = "toupcam")]
            sources::SourceInfo::Toupcam(info) => self.start_toupcam(info),
            #[cfg(feature = "gev")]
            sources::SourceInfo::Gev(info) => self.start_gev(info),
        }
    }

    /// Connect to the INDI server at `addr` ("host" or "host:port"). Frames
    /// only start once the user connects a device and starts an exposure from
    /// the Controls tab, so switch there on success.
    #[cfg(feature = "indi")]
    fn start_indi(&mut self, addr: &str) {
        self.stop_capture();
        self.camera_error = None;

        let addr = addr.trim().to_string();
        let (host, port) = match addr.rsplit_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), p.parse().unwrap()),
            _ => (addr.clone(), camera::indi::DEFAULT_PORT),
        };
        match camera::indi::start_client(&host, port, self.frame_tx.clone(), self.log_tx.clone()) {
            Ok(handle) => {
                self.add_log(LogEntry::info(format!("INDI: connected to {host}:{port}")));
                self.capture_state = CaptureState::Indi {
                    handle,
                    props: Vec::new(),
                    device: String::new(),
                    exposure_s: 1.0,
                    live: false,
                };
                self.camera_source = CameraSource::Indi(addr);
                self.capture_running = true;
                self.bottom_tab = BottomTab::Controls;
                self.persist_last_source();
            }
            Err(e) => {
                let msg = format!("INDI connect failed: {}", e);
                self.camera_error = Some(msg.clone());
                self.add_log(LogEntry::error(msg));
            }
        }
    }

    #[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam"))]
    fn source_not_found(&mut self, descriptor: String) {
        let msg = format!("Source not found: {}", descriptor);
        self.camera_error = Some(msg.clone());
        self.add_log(LogEntry::error(msg));
    }

    /// Re-enumerate every camera backend (startup and the Source menu's
    /// Refresh): local SDK backends inline, network backends on a worker
    /// thread whose rows [`Self::poll_network_discovery`] splices in.
    pub(super) fn refresh_sources(&mut self) {
        self.discovered = sources::discover(false);
        self.start_network_discovery();
    }

    pub(super) fn start_network_discovery(&mut self) {
        if self.pending_network_discovery.is_some()
            || !sources::backends().iter().any(|b| b.network && b.discover.is_some())
        {
            return;
        }
        let (tx, rx) = bounded(1);
        self.pending_network_discovery = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(sources::discover(true));
        });
    }

    pub(super) fn poll_network_discovery(&mut self) {
        let Some(rx) = &self.pending_network_discovery else { return };
        match rx.try_recv() {
            Ok(found) => {
                let network: Vec<&str> = sources::backends().iter().filter(|b| b.network).map(|b| b.name).collect();
                self.discovered.retain(|d| !network.contains(&d.backend));
                self.discovered.extend(found);
                self.pending_network_discovery = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.pending_network_discovery = None,
        }
    }

    /// Re-enumerate only `source`'s backend, splicing its fresh rows into
    /// `discovered` in place of that backend's old ones.
    #[cfg(any(feature = "svbony", feature = "gev", feature = "toupcam"))]
    fn refresh_backend_of(&mut self, source: &CameraSource) {
        let Some(b) = sources::backends().iter().find(|b| Some(b.scheme) == source.scheme())
        else {
            return;
        };
        self.discovered.retain(|d| d.backend != b.name);
        self.discovered.extend(b.discover_devices());
    }

    /// Every discovered source across all backends with kind-tagged labels —
    /// the unified list the Source menu presents.
    pub(super) fn discovered_source_list(&self) -> Vec<(CameraSource, String)> {
        self.discovered.iter().map(|d| (d.source.clone(), d.label())).collect()
    }

    /// File remembering the last successfully opened source's descriptor.
    pub(super) fn last_source_path() -> std::path::PathBuf {
        let dir = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("astroviewer");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("last_source")
    }

    /// Called after each successful open so the next launch reconnects.
    fn persist_last_source(&self) {
        if let Some(desc) = self.camera_source.descriptor() {
            let _ = std::fs::write(Self::last_source_path(), desc);
        }
    }

    /// Path of the remembered last-connected GigE IP, used to pre-fill the
    /// manual "Connect to IP" field on the next launch.
    #[cfg(feature = "gev")]
    pub(super) fn gev_last_ip_path() -> std::path::PathBuf {
        let dir = dirs::config_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("astroviewer");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("gev_last_ip")
    }

    pub(super) fn poll_frame(&mut self) {
        // Refresh GigE control snapshots (updated values/writability after edits).
        #[cfg(feature = "gev")]
        if let CaptureState::Gev { ref handle, ref mut controls } = self.capture_state {
            while let Ok(snap) = handle.controls_rx.try_recv() {
                *controls = snap;
            }
        }
        // Latest ToupTek telemetry (temperature, power, wheel/focuser state).
        #[cfg(feature = "toupcam")]
        if let CaptureState::Toupcam { ref handle, ref mut controls } = self.capture_state {
            while let Ok(t) = handle.telemetry_rx.try_recv() {
                if let Some(v) = t.temperature_c { controls.temperature_c = Some(v); }
                if let Some(v) = t.power_mw { controls.power_mw = Some(v); }
                if let Some(v) = t.tec_voltage { controls.tec_voltage = Some(v); }
                if let Some(v) = t.chamber_ht { controls.chamber_ht = Some(v); }
                if let Some(v) = t.env_ht { controls.env_ht = Some(v); }
                // Track the camera-chosen exposure while auto-exposure runs.
                if controls.auto_exposure {
                    if let Some(us) = t.real_exposure_us {
                        controls.exposure_us = us.clamp(controls.exposure_min, controls.exposure_max);
                    }
                }
                if let Some(roi) = t.roi { controls.roi = roi; }
                if let (Some(fw), Some(p)) = (controls.filter_wheel.as_mut(), t.filter_position) {
                    fw.position = (p >= 0).then_some(p as u32);
                }
                // The camera's focuser port reports through the camera
                // telemetry; fold it into the app's focuser slot.
                if let Some(f) = self.focuser.as_mut().filter(|f| f.is_camera_bound()) {
                    if let (Some(p), Some(m)) = (t.focuser_position, t.focuser_moving) {
                        f.apply(focuser::FocuserTelemetry { position: p, moving: m, ..Default::default() });
                    }
                }
            }
        }
        #[cfg(feature = "eaf")]
        self.poll_eaf_scan();
        #[cfg(has_focuser)]
        self.poll_focuser();
        // Refresh INDI property snapshots; default the device picker to the
        // first device with a CONNECTION property (skipping e.g. INDIGO's
        // virtual "Server" device).
        #[cfg(feature = "indi")]
        if let CaptureState::Indi { ref handle, ref mut props, ref mut device, .. } = self.capture_state {
            if let Some(snap) = handle.props.lock().unwrap().take() {
                *props = snap;
            }
            if device.is_empty() {
                if let Some(p) = props
                    .iter()
                    .find(|p| p.name == camera::indi::PROP_CONNECTION)
                    .or(props.first())
                {
                    *device = p.device.clone();
                }
            }
        }
        #[cfg(feature = "starsolve")]
        self.poll_solve();

        let mut latest = None;
        loop {
            match self.frame_rx.try_recv() {
                Ok(frame) => {
                    // Keep only the newest frame; each superseded one is a drop.
                    if latest.is_some() { self.ui_drain_drops += 1; }
                    latest = Some(frame);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => { self.capture_running = false; break; }
            }
        }
        if let Some(mut frame) = latest {
            // Apply background subtraction if enabled
            if self.bg_subtract_enabled {
                if let Some(bg) = &self.bg_image {
                    if bg.len() == frame.mono.len() {
                        // The subtracted result has negatives, so the frame
                        // becomes the F32 variant. `make_f32_mut` widens a U16
                        // buffer once and copies shared floating-point buffers on write.
                        let mono = frame.mono.make_f32_mut();
                        for (px, bg_val) in mono.iter_mut().zip(bg.iter()) {
                            *px -= bg_val;
                        }
                        // Recompute histogram and stats on subtracted data
                        // Use stable range that only expands across frames
                        let (dmin, dmax) = mono.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| (lo.min(v), hi.max(v)));
                        let (rmin, rmax) = match self.bg_hist_range {
                            Some((prev_min, prev_max)) => (prev_min.min(dmin), prev_max.max(dmax)),
                            None => (dmin, dmax),
                        };
                        self.bg_hist_range = Some((rmin, rmax));
                        let (hist, mean, stddev) = compute_histogram_and_stats(mono, histogram::NUM_BINS, rmin, rmax);
                        frame.hist = hist;
                        frame.mean = mean;
                        frame.stddev = stddev;
                    }
                }
            }
            match self.scale_mode {
                ScaleMode::Auto => {
                    let new_min = snap_floor(frame.hist.data_min, 100.0);
                    let new_max = snap_ceil(frame.hist.data_max, 100.0);
                    if new_min != self.display_params.scale_min || new_max != self.display_params.scale_max {
                        self.display_params.scale_min = new_min;
                        self.display_params.scale_max = new_max;
                    }
                }
                ScaleMode::ZScale => {
                    let (zmin, zmax) = zscale(&frame.mono);
                    self.display_params.scale_min = zmin as f32;
                    self.display_params.scale_max = zmax as f32;
                }
                ScaleMode::Full => {
                    if self.bg_subtract_enabled && self.bg_image.is_some() {
                        self.display_params.scale_min = frame.hist.data_min;
                        self.display_params.scale_max = frame.hist.data_max;
                    } else {
                        self.display_params.scale_min = 0.0;
                        self.display_params.scale_max = ((1u64 << frame.bit_depth) - 1) as f32;
                    }
                }
                ScaleMode::Manual => {}
            }
            // Auto asinh pivot: the frame median is a robust sky-background
            // estimate (stars occupy a negligible pixel fraction), and
            // frame.hist already reflects background subtraction when enabled.
            if self.asinh_auto_offset && matches!(self.display_params.transfer, imageview::TransferFn::Asinh) {
                self.display_params.asinh_offset = frame.hist.percentile(0.5);
            }
            let now = Instant::now();
            self.frame_times.push(now);
            while self.frame_times.len() > 30 { self.frame_times.remove(0); }
            if self.frame_times.len() >= 2 {
                let dt = self.frame_times.last().unwrap().duration_since(self.frame_times[0]);
                self.fps = (self.frame_times.len() - 1) as f64 / dt.as_secs_f64();
            }
            // Hand this frame to the worker (skipped while it is still busy).
            // Off means off: no extraction job, no widening copy, nothing for
            // the worker to do. The overlays were cleared when it was switched off.
            #[cfg(feature = "starsolve")]
            if self.solve_enabled {
                self.maybe_dispatch_solve(&frame.mono, frame.width, frame.height, frame.bit_depth);
            }

            // Rebuild overlays from the most recent completed extraction. These
            // may lag the displayed frame by a job; at these frame rates the
            // difference is not visible, and it keeps the UI thread free.
            //
            // Capped: each centroid tessellates to a ~360-index ellipse, and
            // wgpu aborts the process past a 256 MB buffer (~180k centroids).
            // A daylight frame on a large sensor can fragment into far more —
            // draw only the first (brightest; tetra3 sorts by mass) few
            // thousand. Extraction and solving still see the full list.
            #[cfg(feature = "starsolve")]
            if self.solve_enabled && self.show_centroids {
                const MAX_CENTROID_OVERLAYS: usize = 4000;
                // With "Matched" on and a solved frame, each centroid is drawn
                // by what the catalog says about it; otherwise all alike.
                let states = self
                    .last_field_match
                    .as_ref()
                    .filter(|_| self.show_matched_stars)
                    .map(|f| f.states.as_slice());
                let items: Vec<overlays::OverlayItem> = self
                    .last_centroids
                    .iter()
                    .take(MAX_CENTROID_OVERLAYS)
                    .enumerate()
                    .map(|(i, c)| overlays::centroid_overlay(c, states.and_then(|s| s.get(i)).copied()))
                    .collect();
                self.overlay_items = items;
            } else {
                self.overlay_items.clear();
            }

            // Per-star HFR labels from the last focus measurement, so tilt and
            // field curvature show as a gradient of numbers across the frame.
            #[cfg(feature = "focus")]
            if self.focus_show_labels {
                if let Some(sample) = &self.focus_last {
                    for s in &sample.stars {
                        self.overlay_items.push(overlays::OverlayItem::Marker {
                            x: s.x,
                            y: s.y,
                            kind: overlays::MarkerKind::Label,
                            label: Some(format!("{:.2}", s.hfr)),
                        });
                    }
                }
            }

            // Append named bright star labels from last solve
            #[cfg(feature = "starsolve")]
            if self.show_star_names && self.show_matched_stars && self.show_centroids {
                if let Some(Ok(ref sol)) = self.last_solve {
                    let hw = frame.width as f32 / 2.0;
                    let hh = frame.height as f32 / 2.0;
                    for star in bright_stars::NAMED_STARS {
                        if let Some((px, py)) = sol.world_to_pixel(star.ra_deg, star.dec_deg) {
                            let px = px as f32;
                            let py = py as f32;
                            if px.abs() < hw && py.abs() < hh {
                                self.overlay_items.push(overlays::OverlayItem::Marker {
                                    x: px,
                                    y: py,
                                    kind: overlays::MarkerKind::Label,
                                    label: Some(star.name.to_string()),
                                });
                            }
                        }
                    }
                }
            }

            self.replace_current_frame(frame);
            self.frame_serial += 1;
        }
    }
}

// ── FITS playback ─────────────────────────────────────────────────────────────

fn start_fits_capture(tx: FrameSender, stop_rx: Receiver<()>, mut source: fits_source::FitsSource, target_fps: Arc<AtomicU32>, playback: Arc<FitsPlayback>) {
    let bit_depth = source.bit_depth;
    thread::spawn(move || {
        loop {
            let fps = target_fps.load(Ordering::Relaxed).max(1);
            let frame_interval = std::time::Duration::from_secs_f64(1.0 / fps as f64);
            let t0 = Instant::now();
            match stop_rx.try_recv() {
                Ok(()) | Err(crossbeam_channel::TryRecvError::Disconnected) => break,
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
            // A seek shows its frame even while paused; otherwise a paused
            // file just idles, still watching for stop.
            let seek = playback.seek.swap(-1, Ordering::Relaxed);
            if seek >= 0 {
                source.seek(seek as usize);
            } else if playback.paused.load(Ordering::Relaxed) {
                thread::sleep(std::time::Duration::from_millis(15));
                continue;
            }
            playback.pos.store(source.position(), Ordering::Relaxed);
            let mono = source.next_frame();
            let frame_data = FrameData::from_pixels(mono, source.width, source.height, bit_depth);
            if matches!(tx.deliver(frame_data), Err(crossbeam_channel::TrySendError::Disconnected(_))) { break; }
            let elapsed = t0.elapsed();
            if elapsed < frame_interval { thread::sleep(frame_interval - elapsed); }
        }
    });
}
