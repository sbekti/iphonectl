//! Runs the [`Phone`] on a thread of its own and hands it requests one at a time.
//!
//! The HTTP server runs requests on many threads, but the phone connection is one stateful thing that must
//! see one request at a time. Owning it on a single thread also means its futures never need to be `Send`,
//! which several idevice futures can't prove. Requests arrive over a channel, and each reply goes back on
//! its own one-shot channel.

use std::{future::Future, pin::Pin, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use tokio::sync::{
    mpsc::{self, error::TrySendError},
    oneshot,
};

use crate::phone::Phone;

/// Requests waiting beyond this many are refused rather than queued. Agents send one at a time, so a long
/// queue means something upstream has gone wrong.
const QUEUE: usize = 16;

/// The longest any one request may take. Normal requests take a second or two. The exception is the first
/// connection after the phone restarts, which may have to mount the developer disk image, and the phone
/// sometimes takes minutes to do that. Cutting a mount off halfway leaves the phone's side stuck, so this
/// limit is only a backstop for a phone that has stopped answering altogether.
const TIMEOUT: Duration = Duration::from_secs(300);

/// idevice's futures are deep and large, and unoptimized builds give each poll a big stack frame. The
/// default 2 MiB for a spawned thread isn't enough, so this matches the main thread's 8 MiB.
const STACK: usize = 8 * 1024 * 1024;

type Job = Box<dyn for<'a> FnOnce(&'a mut Phone) -> Pin<Box<dyn Future<Output = ()> + 'a>> + Send>;

/// A cheap, cloneable way to send requests to the phone's thread.
#[derive(Clone)]
pub struct Worker {
    jobs: mpsc::Sender<Job>,
}

impl Worker {
    pub fn spawn(mut phone: Phone) -> Result<Self> {
        let (jobs, mut queue) = mpsc::channel::<Job>(QUEUE);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("couldn't start the phone's runtime")?;
        std::thread::Builder::new()
            .name("phone".into())
            .stack_size(STACK)
            .spawn(move || {
                runtime.block_on(async {
                    while let Some(job) = queue.recv().await {
                        job(&mut phone).await;
                    }
                });
            })
            .context("couldn't start the phone's thread")?;
        Ok(Self { jobs })
    }

    pub async fn run<T: Send + 'static>(
        &self,
        request: impl for<'a> FnOnce(&'a mut Phone) -> Pin<Box<dyn Future<Output = Result<T>> + 'a>>
        + Send
        + 'static,
    ) -> Result<T> {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |phone| {
            Box::pin(async move {
                // A caller that stopped waiting has likely moved on. Running its tap now, on a screen that
                // has changed since, could do harm.
                if reply.is_closed() {
                    return;
                }
                let result = match tokio::time::timeout(TIMEOUT, request(phone)).await {
                    Ok(result) => result,
                    Err(_) => {
                        // Whatever the phone was doing is in an unknown state now, so start over.
                        phone.disconnect();
                        Err(anyhow!(
                            "the iPhone didn't answer within {} seconds",
                            TIMEOUT.as_secs()
                        ))
                    }
                };
                // The caller may have given up waiting. There's nobody to tell in that case.
                let _ = reply.send(result);
            })
        });
        match self.jobs.try_send(job) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                bail!("the phone is busy with too many requests. Try again shortly.")
            }
            Err(TrySendError::Closed(_)) => bail!("the phone's thread stopped"),
        }
        answer.await.context("the phone's thread stopped")?
    }
}
