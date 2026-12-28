//! Autofocus orchestration without a vendor SDK or a live motor.
use super::*;
use std::sync::atomic::AtomicUsize;
use focuser::{Focuser, FocuserDriver, FocuserTelemetry};

struct Motor(Arc<AtomicUsize>);
impl FocuserDriver for Motor {
    fn name(&self) -> &str {
        "test"
    }
    fn max_step(&self) -> i32 {
        10000
    }
    fn move_to(&mut self, _: i32) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
    fn halt(&mut self) {}
    fn poll(&mut self) -> Option<FocuserTelemetry> {
        None
    }
}

#[test]
fn autofocus_rejects_stopped_and_replayed_frames() {
    let mut app = ViewerApp::idle(Default::default());
    let moves = Arc::new(AtomicUsize::new(0));
    app.solve_enabled = true;
    app.focuser = Some(Focuser::new(
        Box::new(Motor(moves.clone())),
        FocuserTelemetry {
            position: 5000,
            ..Default::default()
        },
    ));
    app.start_autofocus();
    let (tx, _) = bounded(1);
    app.capture_state = CaptureState::Fits { _stop_tx: tx };
    app.capture_running = true;
    app.frame_times.push(Instant::now());
    app.start_autofocus();
    assert!(app.autofocus.is_none());
    assert_eq!(moves.load(Ordering::Relaxed), 0);
}

#[test]
fn losing_input_ends_a_sweep() {
    for reason in ["pause", "switch", "solve off"] {
        let mut app = ViewerApp::idle(Default::default());
        let mut af = autofocus::Autofocus::start(app.af_cfg, 5000, 10000).unwrap();
        af.begin();
        app.autofocus = Some(af);
        match reason {
            "pause" => app.pause_or_stop(),
            "switch" => app.stop_capture(),
            _ => {
                app.solve_enabled = false;
                app.reset_solve();
            }
        }
        assert!(matches!(
            app.autofocus.unwrap().outcome(),
            Some(autofocus::Outcome::Aborted)
        ));
    }
}
