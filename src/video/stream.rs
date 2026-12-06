//! The phone's screen as live video: the screen-sharing stream Xcode's Device Hub uses.
//!
//! The phone encodes its screen as HEVC at up to 60 frames a second and sends it over plain RTP to a UDP port
//! inside the tunnel. A screen-sharing session starts with an audio stream, which the video stream joins.
//! While it runs, the phone expects to hear back: an acknowledgement for each frame, a rate report every 50 ms
//! (without it, moving pictures break up), and a receiver report each second. It sends a keyframe only at the
//! start and when asked, so each new viewer asks for one.

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result};
use idevice::{
    ReadWrite,
    core_device::{
        CallInfoBlob, DisplayServiceClient, HevcDepacketizer, RtpPacket, build_frame_ack,
        build_keyframe_request, build_liveness, build_rctl, build_screen_audio_offer,
        build_screen_video_offer, build_start_audio_parameters, build_start_video_parameters,
        is_rtcp,
    },
    tcp::handle::UdpSocketHandle,
};
use tokio::{
    sync::{broadcast, mpsc},
    task::JoinHandle,
    time::Instant,
};

use super::hevc;
use crate::tunnel::Tunnel;

/// The features Device Hub advertises for itself. Advertising anything else makes the phone negotiate a
/// video configuration that never starts.
const CLIENT_FEATURES: u64 = 140;

const PRIMARY_DISPLAY: i64 = 1;

/// The ports the phone sends from. They only label the start request; the phone picks its own.
const AUDIO_SENDER_PORT: u16 = 50000;
const VIDEO_SENDER_PORT: u16 = 50001;

const CNAME: &str = "iphonectl";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// About two seconds of video. A viewer that falls further behind skips ahead to the next keyframe.
const FRAME_BUFFER: usize = 120;

/// One whole frame in Annex-B form.
#[derive(Debug, Clone)]
pub struct Frame {
    pub data: Arc<[u8]>,
    pub key: bool,
    /// The RTP timestamp, on a 90 kHz clock.
    pub timestamp: u32,
}

pub struct VideoStream {
    client: DisplayServiceClient<Box<dyn ReadWrite>>,
    receiver: JoinHandle<()>,
    frames: broadcast::Sender<Frame>,
    keyframes: mpsc::UnboundedSender<()>,
}

impl VideoStream {
    pub async fn start(tunnel: &mut Tunnel) -> Result<Self> {
        let mut client: DisplayServiceClient<Box<dyn ReadWrite>> = tunnel.connect().await?;
        let (adapter, _) = tunnel.parts();
        let audio = adapter.bind_udp(0).await.context("couldn't open a UDP port for audio")?;
        let video = adapter.bind_udp(0).await.context("couldn't open a UDP port for video")?;
        let host_ip = adapter.host_ip().to_string();
        let phone_ip = adapter.peer_ip().to_string();

        // The phone only shares its screen with clients it recognizes, so we describe ourselves the way Device
        // Hub on a Mac does.
        let call_info = CallInfoBlob {
            call_id: 0,
            client_version: 1,
            device_type: "Mac17,7".into(),
            framework_version: "2205.3.1".into(),
            os_version: "25F71".into(),
            device_name: None,
            audio_device_uid: None,
        };
        let session = uuid::Uuid::new_v4();
        let call_id = || uuid::Uuid::new_v4().to_string().to_uppercase();
        let our_ssrc = uuid::Uuid::new_v4().as_u128() as u32;

        let audio_offer = build_screen_audio_offer(&call_id(), &call_info)
            .context("couldn't build the audio offer")?;
        let audio_params = build_start_audio_parameters(
            &host_ip,
            audio.local_port(),
            &phone_ip,
            AUDIO_SENDER_PORT,
            audio_offer,
            CLIENT_FEATURES,
            session,
        );
        let video_offer = build_screen_video_offer(&call_id(), &call_info, our_ssrc)
            .context("couldn't build the video offer")?;
        let video_params = build_start_video_parameters(
            &host_ip,
            video.local_port(),
            &phone_ip,
            VIDEO_SENDER_PORT,
            video_offer,
            CLIENT_FEATURES,
            PRIMARY_DISPLAY,
            session,
        );
        let started = tokio::time::timeout(REQUEST_TIMEOUT * 2, async {
            client
                .start_media_stream(audio_params)
                .await
                .context("the phone didn't start the audio stream")?;
            client
                .start_media_stream(video_params)
                .await
                .context("the phone didn't start the video stream")
        })
        .await
        .context("the phone took too long to start screen sharing")
        .flatten();
        if let Err(e) = started {
            // The audio half may be running even if the video half failed. Stopping both leaves no dangling
            // session on the phone.
            stop(&mut client).await;
            return Err(e);
        }

        let (frames, _) = broadcast::channel(FRAME_BUFFER);
        let (keyframes, keyframe_requests) = mpsc::unbounded_channel();
        let receiver =
            tokio::spawn(receive(audio, video, our_ssrc, frames.clone(), keyframe_requests));
        Ok(Self { client, receiver, frames, keyframes })
    }

    /// Whether the phone is still sending. The receiver ends when the tunnel closes.
    pub fn is_alive(&self) -> bool {
        !self.receiver.is_finished()
    }

    /// A new viewer's feed. It starts with a fresh keyframe, so it can decode right away.
    pub fn watch(&self) -> (broadcast::Receiver<Frame>, mpsc::UnboundedSender<()>) {
        let frames = self.frames.subscribe();
        let _ = self.keyframes.send(());
        (frames, self.keyframes.clone())
    }

    pub fn viewers(&self) -> usize {
        self.frames.receiver_count()
    }

    pub async fn stop(mut self) {
        self.receiver.abort();
        stop(&mut self.client).await;
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.receiver.abort();
    }
}

async fn stop(client: &mut DisplayServiceClient<Box<dyn ReadWrite>>) {
    match tokio::time::timeout(REQUEST_TIMEOUT, client.stop_media_stream()).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!("couldn't stop screen sharing: {e}"),
        Err(_) => tracing::warn!("the phone took too long to stop screen sharing"),
    }
}

/// Receives until the tunnel closes: rebuilds frames, hands them to viewers, and keeps the phone informed.
async fn receive(
    audio: UdpSocketHandle,
    video: UdpSocketHandle,
    our_ssrc: u32,
    frames: broadcast::Sender<Frame>,
    mut keyframe_requests: mpsc::UnboundedReceiver<()>,
) {
    let mut depacketizer = HevcDepacketizer::new();
    let started = Instant::now();
    // Learned from the first packet: where the phone sends from, and its stream's ID.
    let mut phone: Option<(u16, u32)> = None;
    let (mut first_seq, mut highest_seq, mut frames_received, mut keyframe_asks) =
        (None::<u16>, 0u16, 0u16, 0u8);
    // A keyframe asked for before the first packet can only be sent once we know where the phone sends from.
    let mut keyframe_pending = false;
    let mut rate_report = tokio::time::interval(Duration::from_millis(50));
    let mut receiver_report = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            // Audio isn't used, but the port must be drained so packets don't pile up in memory.
            packet = audio.recv() => if packet.is_err() { return },
            packet = video.recv() => {
                let Ok(packet) = packet else { return };
                if is_rtcp(&packet.data) {
                    continue;
                }
                let Some(rtp) = RtpPacket::parse(&packet.data) else { continue };
                phone = Some((packet.source_port, rtp.ssrc));
                if std::mem::take(&mut keyframe_pending) {
                    keyframe_asks = keyframe_asks.wrapping_add(1);
                    let ask = build_keyframe_request(our_ssrc, CNAME, rtp.ssrc, &[], keyframe_asks);
                    let _ = video.send_to(packet.source_port, ask).await;
                }
                // Packets can arrive out of order. The report wants the highest number seen, allowing for
                // the 16-bit counter wrapping around.
                if first_seq.is_none() || rtp.sequence_number.wrapping_sub(highest_seq) < 0x8000 {
                    highest_seq = rtp.sequence_number;
                }
                first_seq.get_or_insert(rtp.sequence_number);
                depacketizer.push(rtp.sequence_number, rtp.timestamp, rtp.payload);
                // The marker bit closes a frame.
                if !rtp.marker {
                    continue;
                }
                frames_received = frames_received.wrapping_add(1);
                let _ = video.send_to(packet.source_port, build_frame_ack(our_ssrc, rtp.timestamp)).await;
                let data = depacketizer.take_output();
                if !data.is_empty() && frames.receiver_count() > 0 {
                    let key = hevc::is_keyframe(&data);
                    let _ = frames.send(Frame { data: data.into(), key, timestamp: rtp.timestamp });
                }
            }
            _ = rate_report.tick() => if let Some((port, _)) = phone {
                let clock = (started.elapsed().as_millis() & 0xFFFF) as u16;
                let received = highest_seq.wrapping_sub(first_seq.unwrap_or(highest_seq));
                let _ = video.send_to(port, build_rctl(our_ssrc, clock, frames_received, received)).await;
            },
            _ = receiver_report.tick() => if let Some((port, _)) = phone {
                let _ = video.send_to(port, build_liveness(our_ssrc, CNAME, &[])).await;
            },
            request = keyframe_requests.recv() => {
                if request.is_none() {
                    return;
                }
                match phone {
                    Some((port, phone_ssrc)) => {
                        keyframe_asks = keyframe_asks.wrapping_add(1);
                        let ask = build_keyframe_request(our_ssrc, CNAME, phone_ssrc, &[], keyframe_asks);
                        let _ = video.send_to(port, ask).await;
                    }
                    None => keyframe_pending = true,
                }
            }
        }
    }
}
