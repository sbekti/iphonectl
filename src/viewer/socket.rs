//! The viewer's WebSocket.
//!
//! The server sends JSON messages:
//! - `hello`: the device, and the video's size in pixels and scale
//! - `codec`: the stream's codec string, whenever it's known or changes
//! - `orientation`: which way the screen is turned, whenever that changes
//! - `elements`: what's on screen, in answer to `inspect`
//! - `touched`: the phone has the last `touch`, so the page can send the next
//! - `error`: something the page asked for failed
//!
//! and each video frame as a binary message: one byte that is 1 for a keyframe, the RTP timestamp as four
//! big-endian bytes, then the frame. The page sends input back as JSON (see [`Input`]).

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    sync::{
        broadcast::{self, error::RecvError},
        mpsc, watch,
    },
    time::{Instant, MissedTickBehavior},
};

use super::{Viewer, refused_from_elsewhere, same_origin, session_id, signed_in};
use crate::{
    hid::Button,
    live::Finger,
    phone::Sender,
    shortcuts::SystemView,
    video::{Watch, hevc, stream::Frame},
    worker::Worker,
};

/// How often to ask the phone again for a keyframe that hasn't come.
const KEYFRAME_RETRY: Duration = Duration::from_millis(500);

/// How often an open viewer checks that its session is still valid.
const SESSION_CHECK: Duration = Duration::from_secs(5);

/// How often the page is told which way the screen is turned.
const ORIENTATION_CHECK: Duration = Duration::from_secs(1);

pub async fn upgrade(
    ws: WebSocketUpgrade,
    State(viewer): State<Viewer>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    // A WebSocket isn't bound by the browser's same-origin rules, so another site could open one. The
    // session cookie isn't sent across sites, and the origin is checked as well.
    if !same_origin(&uri, &headers) {
        return refused_from_elsewhere();
    }
    if !signed_in(&viewer, &headers) {
        return (StatusCode::UNAUTHORIZED, "Sign in to the viewer first.").into_response();
    }
    let id = session_id(&headers).unwrap_or_default().to_owned();
    let (sessions, token) = (viewer.sessions.clone(), viewer.token.clone());
    let signed_in = move || sessions.is_valid(&id, &token.current());
    ws.on_upgrade(|socket| serve(socket, viewer.phone, signed_in))
}

/// While anything is held down, the page says so every second. After this long without a word from it,
/// everything is let go, so a frozen page can't leave a finger on the screen.
const HOLD_TIMEOUT: Duration = Duration::from_secs(10);

/// Tells each open viewer apart, so only one at a time can hold anything down.
static NEXT_VIEWER: AtomicU64 = AtomicU64::new(1);

/// What the page sends. Points are as the screen is turned, the same as the `tap` tool's.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Input {
    /// Every finger on the screen now; none means all have lifted. Answered with `touched` once the phone
    /// has it, and the page waits for that before sending the next, so moves made meanwhile are combined.
    Touch {
        fingers: Vec<Finger>,
    },
    /// A physical key, named as in `KeyboardEvent.code`.
    Key {
        code: String,
        down: bool,
    },
    Button {
        button: Button,
        down: bool,
    },
    /// A whole press of a button, for a click from the keyboard.
    Press {
        button: Button,
    },
    /// Sent every second while anything is held down.
    Holding,
    /// Stops or resumes agent input. A viewer that leaves resumes it.
    Pause {
        paused: bool,
    },
    Open {
        view: SystemView,
    },
    /// Asks for what's on screen. The reply carries the same `id`, so the page can tell an answer from before
    /// the screen turned from a current one.
    Inspect {
        id: u64,
    },
    /// The page's decoder failed and needs a fresh start.
    Keyframe,
}

impl Input {
    fn holds(&self) -> bool {
        matches!(self, Self::Touch { .. } | Self::Key { .. } | Self::Button { .. } | Self::Holding)
    }
}

async fn serve(mut socket: WebSocket, phone: Worker, signed_in: impl Fn() -> bool) {
    let viewer = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
    let watch = match phone.run(|p| Box::pin(p.watch())).await {
        Ok(watch) => watch,
        Err(e) => {
            let _ = send_json(&mut socket, error(e)).await;
            return;
        }
    };
    match stream(&mut socket, &phone, viewer, watch, signed_in).await {
        Ok(()) => tracing::info!("a viewer left"),
        Err(e) => tracing::info!("a viewer was disconnected: {e:#}"),
    }
    let _ = socket.send(Message::Close(None)).await;
    let_go(&phone, viewer).await;
    let _ = phone
        .run(move |p| {
            Box::pin(async move {
                p.viewer_left(viewer);
                anyhow::Ok(())
            })
        })
        .await;
    let _ = phone
        .run(|p| {
            Box::pin(async {
                p.stop_video_if_unwatched().await;
                anyhow::Ok(())
            })
        })
        .await;
}

async fn stream(
    socket: &mut WebSocket,
    phone: &Worker,
    viewer: u64,
    watch: Watch,
    signed_in: impl Fn() -> bool,
) -> anyhow::Result<()> {
    let Watch { frames, keyframes, width, height, scale, name, ios_version } = watch;
    let hello = json!({
        "type": "hello",
        "name": name,
        "ios_version": ios_version,
        "width": width,
        "height": height,
        "scale": scale,
    });
    send_json(socket, hello).await?;
    // Input and orientation checks wait on the phone, which may be busy with an agent's request for a while.
    // They run on their own task so the picture keeps moving meanwhile.
    let (inputs, input_queue) = mpsc::unbounded_channel();
    let (notes, note_queue) = mpsc::unbounded_channel();
    // When the page was last heard from, noted as its messages arrive: input can wait a while for the phone.
    let (heard, last_heard) = watch::channel(Instant::now());
    let control = tokio::spawn(control(phone.clone(), viewer, input_queue, last_heard, notes));
    let result = forward(socket, frames, keyframes, inputs, heard, note_queue, signed_in).await;
    control.abort();
    result
}

/// Sends frames and notes to the page, and passes its input on, until either side stops.
async fn forward(
    socket: &mut WebSocket,
    mut frames: broadcast::Receiver<Frame>,
    keyframes: mpsc::UnboundedSender<()>,
    inputs: mpsc::UnboundedSender<Input>,
    heard: watch::Sender<Instant>,
    mut notes: mpsc::UnboundedReceiver<serde_json::Value>,
    signed_in: impl Fn() -> bool,
) -> anyhow::Result<()> {
    let mut codec = None;
    // Signing out elsewhere, or the session running out, ends a viewer that is already open.
    let mut session_check = tokio::time::interval(SESSION_CHECK);
    // A decoder can only start, or restart after a gap, at a keyframe. The phone doesn't answer every request
    // for one, so while waiting the request is repeated.
    let mut need_keyframe = true;
    let mut keyframe_retry = tokio::time::interval(KEYFRAME_RETRY);
    // Ticks missed while no keyframe was needed mustn't all fire at once when one is.
    keyframe_retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            frame = frames.recv() => match frame {
                Ok(frame) => {
                    if frame.key && let Some(c) = hevc::codec(&frame.data).filter(|c| codec.as_ref() != Some(c)) {
                        send_json(socket, json!({ "type": "codec", "codec": c })).await?;
                        codec = Some(c);
                    }
                    if (need_keyframe && !frame.key) || codec.is_none() {
                        continue;
                    }
                    need_keyframe = false;
                    let mut message = Vec::with_capacity(5 + frame.data.len());
                    message.push(u8::from(frame.key));
                    message.extend(frame.timestamp.to_be_bytes());
                    message.extend_from_slice(&frame.data);
                    socket.send(Message::Binary(message.into())).await?;
                }
                Err(RecvError::Lagged(_)) => {
                    need_keyframe = true;
                    let _ = keyframes.send(());
                    keyframe_retry.reset();
                }
                Err(RecvError::Closed) => anyhow::bail!("the video stream ended"),
            },
            note = notes.recv() => match note {
                Some(note) => send_json(socket, note).await?,
                None => anyhow::bail!("the viewer's control task stopped"),
            },
            _ = keyframe_retry.tick(), if need_keyframe => {
                let _ = keyframes.send(());
            },
            _ = session_check.tick() => if !signed_in() {
                anyhow::bail!("the session ended");
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<Input>(&text) {
                    // The page skips frames until its keyframe arrives, so frames keep flowing meanwhile.
                    Ok(Input::Keyframe) => {
                        let _ = keyframes.send(());
                    }
                    Ok(input) => {
                        heard.send_replace(Instant::now());
                        let _ = inputs.send(input);
                    }
                    Err(e) => send_json(socket, error(anyhow::anyhow!("the page sent something unexpected: {e}"))).await?,
                },
                Some(Ok(Message::Close(_))) | None => return Ok(()),
                Some(Err(e)) => return Err(e.into()),
                Some(Ok(_)) => {}
            },
        }
    }
}

/// Carries out the page's input and watches which way the screen is turned, reporting both as notes.
async fn control(
    phone: Worker,
    viewer: u64,
    mut inputs: mpsc::UnboundedReceiver<Input>,
    last_heard: watch::Receiver<Instant>,
    notes: mpsc::UnboundedSender<serde_json::Value>,
) {
    let mut orientation = None;
    let mut check = tokio::time::interval(ORIENTATION_CHECK);
    // After a long wait on the phone, one check is enough, not one for every second missed.
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut may_hold = false;
    let mut paused = None;
    loop {
        tokio::select! {
            input = inputs.recv() => {
                let Some(input) = input else { return };
                may_hold |= input.holds();
                let touch = matches!(input, Input::Touch { .. });
                match act(&phone, viewer, input).await {
                    Ok(Some(note)) => { let _ = notes.send(note); }
                    Ok(None) => {}
                    Err(e) => { let _ = notes.send(error(e)); }
                }
                if touch {
                    let _ = notes.send(json!({ "type": "touched" }));
                }
            }
            _ = check.tick() => {
                if may_hold && last_heard.borrow().elapsed() > HOLD_TIMEOUT {
                    may_hold = false;
                    if let_go(&phone, viewer).await {
                        tracing::info!("a viewer went quiet while holding input down, so it was let go");
                    }
                }
                // Another viewer may have paused or resumed the agents.
                if let Ok(now) = phone.run(|p| Box::pin(async move { anyhow::Ok(p.paused()) })).await
                    && paused != Some(now)
                {
                    paused = Some(now);
                    let _ = notes.send(json!({ "type": "paused", "paused": now }));
                }
                match phone.run(|p| Box::pin(p.orientation())).await {
                Ok(now) if orientation != Some(now) => {
                    // Fingers placed before the screen turned would land somewhere else after it.
                    if orientation.is_some() {
                        let_go(&phone, viewer).await;
                    }
                    orientation = Some(now);
                    let _ = notes.send(json!({ "type": "orientation", "orientation": now }));
                }
                Ok(_) => {}
                // The picture still shows; the next check may well succeed.
                Err(e) => tracing::debug!("couldn't check the orientation: {e:#}"),
                }
            }
        }
    }
}

/// Lets go of what a viewer holds, and says whether it held anything.
async fn let_go(phone: &Worker, viewer: u64) -> bool {
    phone.run(move |p| Box::pin(p.let_go(viewer))).await.unwrap_or_else(|e| {
        tracing::warn!("couldn't let go of what a viewer held: {e:#}");
        false
    })
}

/// Carries out one input, returning a note for the page if it asked for something.
async fn act(
    phone: &Worker,
    viewer: u64,
    input: Input,
) -> anyhow::Result<Option<serde_json::Value>> {
    match input {
        Input::Touch { fingers } => phone.run(move |p| Box::pin(p.touch(viewer, fingers))).await?,
        Input::Key { code, down } => {
            phone.run(move |p| Box::pin(async move { p.key(viewer, &code, down).await })).await?
        }
        Input::Button { button, down } => {
            phone.run(move |p| Box::pin(p.button(viewer, button, down))).await?
        }
        Input::Press { button } => {
            phone.run(move |p| Box::pin(p.press_button(button, Sender::Viewer))).await?
        }
        Input::Open { view } => phone.run(move |p| Box::pin(p.open(view, Sender::Viewer))).await?,
        Input::Pause { paused } => {
            let paused = phone
                .run(move |p| {
                    Box::pin(async move {
                        p.pause(viewer, paused);
                        anyhow::Ok(p.paused())
                    })
                })
                .await?;
            return Ok(Some(json!({ "type": "paused", "paused": paused })));
        }
        Input::Inspect { id } => {
            let screen = phone.run(|p| Box::pin(p.elements())).await?;
            let elements: Vec<_> = screen
                .elements
                .iter()
                .filter(|e| e.is_interesting())
                .filter_map(|e| {
                    let (x, y, w, h) = e.frame?;
                    Some(json!({ "kind": e.kind, "label": e.label, "value": e.value, "frame": [x, y, w, h] }))
                })
                .collect();
            return Ok(Some(json!({ "type": "elements", "id": id, "elements": elements })));
        }
        // Only marks the viewer as still there. The keyframe is handled where the frames are sent.
        Input::Holding | Input::Keyframe => {}
    }
    Ok(None)
}

fn error(e: anyhow::Error) -> serde_json::Value {
    json!({ "type": "error", "message": format!("{e:#}") })
}

async fn send_json(socket: &mut WebSocket, value: serde_json::Value) -> anyhow::Result<()> {
    Ok(socket.send(Message::Text(value.to_string().into())).await?)
}
