//! Focuser connection, telemetry and autofocus coordination.
use super::*;

#[cfg(has_focuser)]
impl ViewerApp {
    /// Focuser `(position, moving)` for tagging a frame at dispatch time.
    #[cfg(feature = "focus")]
    pub(super) fn focuser_snapshot(&self) -> Option<(i32, bool)> {
        self.focuser.as_ref().map(|f| (f.position, f.moving))
    }

    /// Pull the focuser's latest state and let a running autofocus see it.
    pub(super) fn poll_focuser(&mut self) {
        let Some(f) = self.focuser.as_mut() else { return };
        f.poll();
        #[cfg(feature = "focus")]
        {
            let (p, m) = (f.position, f.moving);
            if self.autofocus.as_ref().is_some_and(|af| af.is_running())
                && (!self.solve_enabled || !self.live_focus_stream())
            {
                self.abort_autofocus();
            } else {
                self.autofocus_telemetry(p, m);
            }
        }
    }

    #[cfg(feature = "eaf")]
    pub(super) fn refresh_eaf_devices(&mut self) {
        if self.eaf_scan.is_none() {
            self.eaf_scan = Some(focuser::eaf::scan());
        }
    }

    /// Collect a finished scan, and make the startup auto-connect if one is owed.
    #[cfg(feature = "eaf")]
    pub(super) fn poll_eaf_scan(&mut self) {
        let Some(rx) = self.eaf_scan.as_ref() else { return };
        let list = match rx.try_recv() {
            Ok(list) => list,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        self.eaf_scan = None;
        self.eaf_devices = list;
        self.eaf_selected = self.eaf_selected.min(self.eaf_devices.len().saturating_sub(1));
        if std::mem::take(&mut self.eaf_autoconnect) && self.focuser.is_none() && !self.eaf_devices.is_empty() {
            self.add_log(LogEntry::info("Reconnecting focuser".into()));
            self.connect_eaf(0);
        }
    }

    #[cfg(feature = "eaf")]
    pub(super) fn connect_eaf(&mut self, index: usize) {
        let Some(info) = self.eaf_devices.get(index).cloned() else { return };
        self.disconnect_focuser();
        match focuser::eaf::start(&info, self.log_tx.clone()) {
            Ok((driver, initial)) => {
                self.add_log(LogEntry::info(format!("Focuser opened: {} at {}", info.name, initial.position)));
                self.focuser = Some(focuser::Focuser::new(Box::new(driver), initial));
            }
            Err(e) => self.add_log(LogEntry::error(format!("Failed to open focuser {}: {e}", info.name))),
        }
    }

    /// Close the focuser, whatever backend it is. A camera-bound focuser is
    /// released here too; the camera itself stays open.
    pub(super) fn disconnect_focuser(&mut self) {
        let Some(mut f) = self.focuser.take() else { return };
        #[cfg(feature = "focus")]
        if self.autofocus.as_ref().is_some_and(|a| a.is_running()) {
            f.halt();
            self.autofocus = None;
            self.add_log(LogEntry::warn("Autofocus cancelled: focuser disconnected".into()));
        }
        f.stop();
        self.add_log(LogEntry::info(format!("Focuser closed: {}", f.name())));
    }

    #[cfg(feature = "focus")]
    fn autofocus_telemetry(&mut self, position: i32, moving: bool) {
        let Some(af) = self.autofocus.as_mut() else { return };
        if !af.is_running() { return; }
        let actions = af.on_telemetry(position, moving);
        self.run_autofocus_actions(actions);
    }

    #[cfg(feature = "focus")]
    pub(super) fn autofocus_sample(&mut self, focuser: Option<(i32, bool)>, hfr: Option<f32>) {
        let Some(af) = self.autofocus.as_mut() else { return };
        if !af.is_running() { return; }
        let (pos, moving) = match focuser {
            Some((p, m)) => (Some(p), m),
            None => (None, false),
        };
        let actions = af.on_sample(pos, moving, hfr);
        self.run_autofocus_actions(actions);
    }

    #[cfg(feature = "focus")]
    fn run_autofocus_actions(&mut self, actions: Vec<autofocus::Action>) {
        for a in actions {
            match a {
                autofocus::Action::MoveTo(p) => {
                    if let Some(f) = self.focuser.as_mut() {
                        f.move_to(p);
                        f.target = p;
                    }
                }
                autofocus::Action::Halt => {
                    if let Some(f) = self.focuser.as_mut() {
                        f.halt();
                    }
                }
                autofocus::Action::Log(msg) => self.add_log(LogEntry::info(msg)),
                autofocus::Action::Finished => {
                    // The trend and best-so-far belong to the new position.
                    self.focus_history.reset();
                }
            }
        }
    }

    #[cfg(feature = "focus")]
    pub(super) fn live_focus_stream(&self) -> bool {
        if !self.capture_running || !self.capture_state.streaming() {
            return false;
        }
        let Some(last) = self.frame_times.last() else { return false };
        // Allow long exposures and slow readout, but stop a stalled camera.
        let timeout = (3.0 * self.capture_state.exposure_seconds() + 5.0).max(10.0);
        last.elapsed().as_secs_f64() <= timeout
    }

    #[cfg(feature = "focus")]
    pub(super) fn start_autofocus(&mut self) {
        if !self.live_focus_stream() {
            self.add_log(LogEntry::warn("Autofocus needs live camera frames".into()));
            return;
        }
        let Some(f) = self.focuser.as_ref() else { return };
        if !self.solve_enabled {
            self.add_log(LogEntry::warn("Autofocus needs Solve enabled (Plate Solve tab)".into()));
            return;
        }
        if f.moving {
            self.add_log(LogEntry::warn("Autofocus: wait for the focuser to stop".into()));
            return;
        }
        match autofocus::Autofocus::start(self.af_cfg, f.position, f.max_step()) {
            Ok(mut af) => {
                let actions = af.begin();
                self.autofocus = Some(af);
                self.focus_plot = FocusPlot::VCurve;
                self.run_autofocus_actions(actions);
            }
            Err(e) => self.add_log(LogEntry::error(format!("Autofocus: {e}"))),
        }
    }

    #[cfg(feature = "focus")]
    pub(super) fn abort_autofocus(&mut self) {
        if let Some(af) = self.autofocus.as_mut() {
            let actions = af.abort();
            self.run_autofocus_actions(actions);
        }
    }
}

#[cfg(all(feature = "focus", not(has_focuser)))]
impl ViewerApp {
    /// No backend can drive a focuser in this build, so frames carry no position.
    pub(super) fn focuser_snapshot(&self) -> Option<(i32, bool)> {
        None
    }
}
