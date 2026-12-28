//! Camera backends. Each submodule owns one kind of device: it enumerates,
//! opens, runs a capture thread that produces [`FrameData`](crate::FrameData)
//! frames over a channel, and exposes whatever controls that SDK or protocol
//! has. The registry in `sources` lists them for the Connect dialog.

#[cfg(feature = "gev")]
pub mod gev;
#[cfg(feature = "indi")]
pub mod indi;
#[cfg(feature = "svbony")]
pub mod svbony;
#[cfg(feature = "toupcam")]
pub mod toupcam;

use crossbeam_channel::Sender;

pub(crate) enum CaptureState {
    Fits {
        _stop_tx: Sender<()>,
    },
    #[cfg(feature = "svbony")]
    SVBony {
        handle: svbony::CameraHandle,
        control_values: Vec<(::svbony::ControlType, i64, bool)>,
    },
    #[cfg(feature = "gev")]
    Gev {
        handle: gev::GevHandle,
        controls: Vec<gev::GevControl>,
    },
    #[cfg(feature = "toupcam")]
    Toupcam {
        // Boxed: the handle (device info, full model description) and the
        // control mirror are much larger than the other variants.
        handle: Box<toupcam::ToupHandle>,
        controls: Box<toupcam::ToupControls>,
    },
    #[cfg(feature = "indi")]
    Indi {
        handle: indi::IndiHandle,
        /// Latest property snapshot from the reader thread.
        props: Vec<indi::IndiProperty>,
        /// Selected INDI device (a server can host several drivers).
        device: String,
        /// Exposure used by the Single/Live capture buttons, in seconds.
        exposure_s: f64,
        /// Whether the live re-trigger loop is on.
        live: bool,
    },
    Stopped,
}

impl CaptureState {
    /// Exposure duration in seconds, shared by FITS timestamps and autofocus.
    pub(crate) fn exposure_seconds(&self) -> f64 {
        match self {
            #[cfg(feature = "svbony")]
            Self::SVBony { control_values, .. } => control_values
                .iter()
                .find(|(ct, _, _)| *ct == ::svbony::ControlType::Exposure)
                .map_or(0., |(_, v, _)| *v as f64 / 1e6),
            #[cfg(feature = "gev")]
            Self::Gev { controls, .. } => controls
                .iter()
                .find(|c| c.name == "ExposureTime")
                .map_or(0., |c| c.fvalue / 1e6),
            #[cfg(feature = "toupcam")]
            Self::Toupcam { controls, .. } => controls.exposure_us as f64 / 1e6,
            // The INDI CCD_EXPOSURE property counts down during an exposure.
            #[cfg(feature = "indi")]
            Self::Indi { exposure_s, .. } => *exposure_s,
            Self::Fits { .. } | Self::Stopped => 0.,
        }
    }

    #[cfg(all(feature = "focus", has_focuser))]
    pub(crate) fn streaming(&self) -> bool {
        match self {
            Self::Stopped | Self::Fits { .. } => false,
            #[cfg(feature = "indi")]
            Self::Indi { live, .. } => *live,
            #[cfg(feature = "svbony")]
            Self::SVBony { handle, .. } => handle
                .join_handle
                .as_ref()
                .is_some_and(|j| !j.is_finished()),
            #[cfg(feature = "toupcam")]
            Self::Toupcam { handle, .. } => handle
                .join_handle
                .as_ref()
                .is_some_and(|j| !j.is_finished()),
            #[cfg(feature = "gev")]
            Self::Gev { .. } => true,
        }
    }
}
