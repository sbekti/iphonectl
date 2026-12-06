//! The phone's screen as live video.
//!
//! - [`stream`]: the phone's screen-sharing stream, rebuilt into frames
//! - [`hevc`]: what a browser needs to know about those frames

pub mod hevc;
pub mod stream;

pub use stream::VideoStream;

use tokio::sync::{broadcast, mpsc};

/// One viewer's connection to the stream.
pub struct Watch {
    pub frames: broadcast::Receiver<stream::Frame>,
    /// Ask the phone for a keyframe, after falling behind or a decoding error.
    pub keyframes: mpsc::UnboundedSender<()>,
    /// The screen held upright, in pixels, which is the shape of the video.
    pub width: u32,
    pub height: u32,
    /// Pixels per point.
    pub scale: f64,
    pub name: String,
    pub ios_version: String,
}
