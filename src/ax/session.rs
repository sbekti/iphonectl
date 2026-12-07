//! A session with the phone's accessibility service (`remoteAXService`), the one Xcode's accessibility
//! inspector uses.
//!
//! Requests and answers travel as DTX method calls: we call `processDataFromHost:` with an archived request,
//! and the phone calls `processDataFromRemoteDevice:` back with an archived response. The phone also expects
//! every message it sends to be acknowledged, and asks which host API version we speak. Answering both the
//! way Xcode does (version 7) is what keeps it responding. A background task does that for the whole
//! session, and passes responses on while a request is waiting for them.
//!
//! Once a client says it needs accessibility, the phone also pushes a full tree after every screen change.
//! We don't use those, and only decode messages while a request is waiting, so they cost little.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use idevice::{IdeviceError, ReadWrite, RsdService};
use plist::Value;
use tokio::{
    io::{AsyncWriteExt, ReadHalf, WriteHalf},
    sync::{Mutex, mpsc},
    task::JoinHandle,
    time::Instant,
};

use super::{
    archive::{self, Obj, Writer},
    dtx::{self, Message},
    element::{Element, ElementId, attr},
    layout::Screen,
    translator::{Action, Request, Response, request, response},
};
use crate::tunnel::Tunnel;

/// The host API version Xcode 27 reports.
const HOST_API_VERSION: i64 = 7;

/// Answers usually take 5 to 60 ms over USB.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// Each extra element in a batch can add a little to the wait.
const ANSWER_TIMEOUT_PER_ELEMENT: Duration = Duration::from_millis(20);

/// Attribute requests sent together. Answers name the element they're for, so they needn't wait in line.
const BATCH: usize = 64;

/// A screen rarely has more elements than this that matter. A walk stops here, or after [`WALK_TIME`].
const MAX_ELEMENTS: usize = 400;
const WALK_TIME: Duration = Duration::from_secs(4);

/// The service accepted the connection but never finished its handshake. Its daemon can get stuck this way,
/// and stays stuck until it's restarted.
#[derive(Debug, thiserror::Error)]
#[error("the accessibility service didn't finish its handshake in time")]
pub struct Unresponsive;

pub struct Session {
    writer: Arc<Mutex<WriteHalf<Box<dyn ReadWrite>>>>,
    responses: mpsc::UnboundedReceiver<Response>,
    /// Set while a request waits for answers, so the reader knows to decode them.
    waiting: Arc<AtomicBool>,
    reader: JoinHandle<()>,
    next_id: u32,
}

/// The raw connection to the service.
struct Stream(Box<dyn ReadWrite>);

impl RsdService for Stream {
    fn rsd_service_name() -> std::borrow::Cow<'static, str> {
        "com.apple.accessibility.axAuditDaemon.remoteAXService".into()
    }

    async fn from_stream(stream: Box<dyn ReadWrite>) -> Result<Self, IdeviceError> {
        Ok(Self(stream))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Session {
    pub async fn open(tunnel: &mut Tunnel) -> Result<Self> {
        let Stream(stream) = tunnel.connect().await?;
        let (mut reader, mut writer) = tokio::io::split(stream);

        let mut capabilities = Writer::new();
        let entries =
            [("com.apple.private.DTXBlockCompression", 0), ("com.apple.private.DTXConnection", 1)]
                .map(|(name, value)| (capabilities.add(name), capabilities.add(value)));
        let root = capabilities.dictionary(entries.to_vec());
        let capabilities = capabilities.finish(root);
        send(
            &mut writer,
            &dtx::invocation(1, "_notifyOfPublishedCapabilities:", &[capabilities], false),
        )
        .await?;
        send(&mut writer, &dtx::invocation(2, "deviceAPIVersion", &[], true)).await?;

        // The phone asks its own questions before it answers ours.
        let handshake = async {
            loop {
                let message = dtx::read(&mut reader).await?;
                if let Some(answer) = answer(&message) {
                    send(&mut writer, &answer).await?;
                }
                if message.identifier == 2 && message.is_reply() {
                    return anyhow::Ok(());
                }
            }
        };
        tokio::time::timeout(ANSWER_TIMEOUT * 5, handshake)
            .await
            .map_err(|_| Unresponsive)?
            .context("the accessibility handshake failed")?;
        send(
            &mut writer,
            &dtx::invocation(3, "clientNeedsAccessibility:", &[archive::scalar(true)], false),
        )
        .await?;

        let writer = Arc::new(Mutex::new(writer));
        let waiting = Arc::new(AtomicBool::new(false));
        let (responses_tx, responses) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(reader, writer.clone(), waiting.clone(), responses_tx));
        Ok(Self { writer, responses, waiting, reader, next_id: 4 })
    }

    /// Whether the connection is still up. The reader stops when the phone closes it.
    pub fn is_alive(&self) -> bool {
        !self.reader.is_finished()
    }

    /// Does to an element what VoiceOver would, through accessibility rather than touches, so it works wherever
    /// the element is and however the screen is moving. Returns false if the phone refused, as it does for an
    /// element that has no such action.
    pub async fn perform(&mut self, element: ElementId, action: Action) -> Result<bool> {
        let deadline = Instant::now() + ANSWER_TIMEOUT;
        let mut answers = self.ask(&[Request::Perform(element, action)], deadline).await?;
        let answer = answers.pop().context("the accessibility service didn't answer")?;
        if answer.error != 0 {
            tracing::debug!("the phone refused {action:?} with error {}", answer.error);
        }
        Ok(answer.error == 0)
    }

    /// The elements of the app in front, in reading order.
    pub async fn screen(&mut self) -> Result<Screen> {
        let app = self.frontmost_app().await?;
        self.walk(app).await
    }

    /// The name of the app in front, which labels its root element. SpringBoard's root has no label.
    pub async fn front_name(&mut self) -> Result<String> {
        let app = self.frontmost_app().await?;
        let mut answers =
            self.ask(&[Request::Attributes(app)], Instant::now() + ANSWER_TIMEOUT).await?;
        let answer = answers
            .pop()
            .filter(|a| a.error == 0)
            .context("the accessibility service didn't describe the app in front")?;
        Ok(Element::from_attributes(&answer.result, 0).0.label)
    }

    async fn frontmost_app(&mut self) -> Result<ElementId> {
        let mut answers =
            self.ask(&[Request::FrontmostApp], Instant::now() + ANSWER_TIMEOUT).await?;
        let response =
            answers.pop().context("the accessibility service didn't say which app is in front")?;
        ElementId::from_obj(&response.result)
            .context("the accessibility service found no app in front")
    }

    /// Walks the tree breadth-first, a batch of elements at a time, then lays it out in reading order. Stops
    /// early, with what it has, at [`MAX_ELEMENTS`] or [`WALK_TIME`].
    async fn walk(&mut self, root: ElementId) -> Result<Screen> {
        let started = Instant::now();
        let walk_deadline = started + WALK_TIME;
        let mut rounds = 0;
        let mut attributes: HashMap<ElementId, Obj> = HashMap::new();
        let mut seen = HashSet::from([root]);
        let mut queue = VecDeque::from([root]);
        let mut unanswered = 0;
        while !queue.is_empty() && attributes.len() < MAX_ELEMENTS && Instant::now() < walk_deadline
        {
            let n = queue.len().min(BATCH).min(MAX_ELEMENTS - attributes.len());
            let batch: Vec<ElementId> = queue.drain(..n).collect();
            let requests: Vec<_> = batch.iter().map(|&id| Request::Attributes(id)).collect();
            let deadline =
                (Instant::now() + ANSWER_TIMEOUT + ANSWER_TIMEOUT_PER_ELEMENT * n as u32)
                    .min(walk_deadline);
            let answers = self.ask(&requests, deadline).await?;
            rounds += 1;
            unanswered += n - answers.len();
            for response in answers {
                // An element that went away since it was listed answers with an error. Leave it out.
                let Some(id) = response.element.filter(|_| response.error == 0) else { continue };
                let (_, children) = Element::from_attributes(&response.result, 0);
                queue.extend(children.into_iter().filter(|c| seen.insert(*c)));
                attributes.insert(id, response.result);
            }
        }
        tracing::debug!(
            "read {} elements in {rounds} rounds, {} ms",
            attributes.len(),
            started.elapsed().as_millis()
        );
        Ok(Screen::lay_out(root, &attributes, queue.is_empty() && unanswered == 0))
    }

    /// Sends requests together and collects the answers that arrive by `deadline`.
    async fn ask(&mut self, requests: &[Request], deadline: Instant) -> Result<Vec<Response>> {
        if !self.is_alive() {
            bail!("the accessibility service closed the connection");
        }
        // Answers to an earlier request that timed out may still be waiting. They'd be mistaken for ours.
        while self.responses.try_recv().is_ok() {}
        self.waiting.store(true, Ordering::SeqCst);
        let result = self.ask_inner(requests, deadline).await;
        self.waiting.store(false, Ordering::SeqCst);
        result
    }

    async fn ask_inner(
        &mut self,
        requests: &[Request],
        deadline: Instant,
    ) -> Result<Vec<Response>> {
        let mut writer = self.writer.lock().await;
        for &r in requests {
            let params = match r {
                Request::Attributes(_) => vec![("attributes", attr::WALK.to_vec())],
                _ => Vec::new(),
            };
            let body = request(r.kind(), r.element(), r.action(), &params);
            let request = archive::scalar(Value::Data(body));
            let message = dtx::invocation(self.next_id, "processDataFromHost:", &[request], false);
            self.next_id = self.next_id.wrapping_add(1);
            // One write per message. A whole batch in one write used to stall the tunnel, because it went out
            // in packets larger than the phone reads at once (see `tunnel::MAX_PACKET`). The tunnel now caps
            // its packets; separate writes stay until a device test shows a single write is safe.
            send(&mut *writer, &message).await?;
        }
        drop(writer);

        let mut pending: Vec<_> = requests.to_vec();
        let mut answers = Vec::new();
        while !pending.is_empty() {
            let response = match tokio::time::timeout_at(deadline, self.responses.recv()).await {
                Ok(Some(response)) => response,
                Ok(None) => bail!("the accessibility service closed the connection"),
                Err(_) => {
                    tracing::debug!("{} accessibility requests went unanswered", pending.len());
                    break;
                }
            };
            // Answers say which element they're about. One that doesn't is taken to answer the oldest request
            // of its type, since the phone answers in order.
            let matches = |r: &Request| {
                r.kind() == response.request_type
                    && (response.element.is_none() || r.element() == response.element)
            };
            if let Some(i) = pending.iter().position(matches) {
                let element = pending.remove(i).element();
                answers.push(Response { element: response.element.or(element), ..response });
            }
        }
        Ok(answers)
    }
}

/// Handles everything the phone sends: acknowledges it, and passes responses on while a request waits.
async fn read_loop(
    mut reader: ReadHalf<Box<dyn ReadWrite>>,
    writer: Arc<Mutex<WriteHalf<Box<dyn ReadWrite>>>>,
    waiting: Arc<AtomicBool>,
    responses: mpsc::UnboundedSender<Response>,
) {
    loop {
        let message = match dtx::read(&mut reader).await {
            Ok(message) => message,
            Err(e) => {
                tracing::debug!("the accessibility connection closed: {e:#}");
                return;
            }
        };
        if let Some(answer) = answer(&message)
            && send(&mut *writer.lock().await, &answer).await.is_err()
        {
            return;
        }
        tracing::trace!(
            "accessibility message {} ({}): {:?}, {} argument bytes, parsed {:?}",
            message.identifier,
            message.conversation,
            message.selector(),
            message.args.iter().map(Vec::len).sum::<usize>(),
            response(&message).map(|r| (r.request_type, r.error, r.element))
        );
        if waiting.load(Ordering::SeqCst)
            && let Some(response) = response(&message)
            && responses.send(response).is_err()
        {
            return;
        }
    }
}

/// The reply a message wants: our API version if it asks for that, otherwise an acknowledgement.
fn answer(message: &Message) -> Option<Vec<u8>> {
    if !message.expects_reply {
        return None;
    }
    let version = (message.selector().as_deref() == Some("hostAPIVersion"))
        .then(|| archive::scalar(HOST_API_VERSION));
    Some(dtx::reply(message, version))
}

async fn send<W: AsyncWriteExt + Unpin>(writer: &mut W, bytes: &[u8]) -> Result<()> {
    writer.write_all(bytes).await.context("couldn't write to the accessibility service")?;
    writer.flush().await.context("couldn't write to the accessibility service")
}
