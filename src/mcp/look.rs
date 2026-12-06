//! Running an action and, if asked, looking at the screen once it has settled.

use std::{future::Future, pin::Pin, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use rmcp::model::{CallToolResult, ContentBlock};

use super::{
    Tools,
    args::{Look, Then},
    failure,
};
use crate::{
    ax::{Element, Screen},
    phone::Phone,
    screen::Format,
};

/// The longest `then` waits for the screen to stop changing. A read takes about half a second, so this allows
/// several looks.
const SETTLE_LIMIT: Duration = Duration::from_secs(3);

/// The pause before each look while waiting for the screen to settle.
const SETTLE_POLL: Duration = Duration::from_millis(250);

impl Tools {
    /// Runs an action and, if `look` asks, looks at the screen once it has settled. Each look is its own short
    /// turn on the phone, so a person using the viewer isn't held up while the screen settles.
    pub(super) async fn act(
        &self,
        look: Look,
        action: impl for<'a> FnOnce(
            &'a mut Phone,
        )
            -> Pin<Box<dyn Future<Output = anyhow::Result<String>> + 'a>>
        + Send
        + 'static,
    ) -> CallToolResult {
        self.act_seen(look, move |p| Box::pin(async move { Ok((action(p).await?, None)) })).await
    }

    /// Like [`Tools::act`], for an action that may already have waited for the screen to settle and hands the
    /// settled screen back, so `then: "elements"` needn't wait again.
    pub(super) async fn act_seen(
        &self,
        look: Look,
        action: impl for<'a> FnOnce(
            &'a mut Phone,
        ) -> Pin<
            Box<dyn Future<Output = anyhow::Result<(String, Option<Screen>)>> + 'a>,
        > + Send
        + 'static,
    ) -> CallToolResult {
        let (done, seen) = match self.phone.run(action).await {
            Ok(done) => done,
            Err(e) => return failure(e),
        };
        let Some(then) = look.then else {
            return CallToolResult::success(vec![ContentBlock::text(done)]);
        };
        let observed = match (then, seen) {
            (Then::Elements, Some(screen)) => {
                Ok(vec![ContentBlock::text(format!("The screen now:\n{}", element_lines(&screen)))])
            }
            _ => self.observe(then).await,
        };
        match observed {
            Ok(seen) => CallToolResult::success([vec![ContentBlock::text(done)], seen].concat()),
            // The action happened, so this isn't a failure to retry: only the look afterward went wrong.
            Err(e) => CallToolResult::success(vec![ContentBlock::text(format!(
                "{done} Couldn't look at the screen afterward: {e:#}"
            ))]),
        }
    }

    /// The screen once two looks in a row list the same elements in the same places, or the latest look when
    /// [`SETTLE_LIMIT`] runs out, as `then` asked for it.
    async fn observe(&self, then: Then) -> anyhow::Result<Vec<ContentBlock>> {
        let deadline = tokio::time::Instant::now() + SETTLE_LIMIT;
        let mut before = None;
        let (screen, still) = loop {
            tokio::time::sleep(SETTLE_POLL).await;
            let screen = self.phone.run(|p| Box::pin(p.elements())).await?;
            let now = screen.listed();
            let still = before.as_ref() == Some(&now);
            if still || tokio::time::Instant::now() >= deadline {
                break (screen, still);
            }
            before = Some(now);
        };
        let heading = if still {
            "The screen now:"
        } else {
            "The screen was still changing when the wait ran out. The latest look:"
        };
        Ok(match then {
            Then::Elements => {
                vec![ContentBlock::text(format!("{heading}\n{}", element_lines(&screen)))]
            }
            Then::Screenshot => {
                let image =
                    self.phone.run(|p| Box::pin(p.screenshot(None, Format::Jpeg, false))).await?;
                vec![
                    ContentBlock::text(heading),
                    ContentBlock::image(BASE64.encode(image), Format::Jpeg.mime_type()),
                ]
            }
        })
    }
}

/// The elements a person would care about, one per line, as `list_elements` shows them. The on-screen
/// keyboard's keys, which can be dozens, are named together on one line.
pub fn element_lines(screen: &Screen) -> String {
    let listed = || screen.elements.iter().filter(|e| e.is_interesting());
    let keys: Vec<&str> = listed().filter(|e| e.kind == "Key").map(|e| e.label.as_str()).collect();
    let line = |e: &Element| match e.number {
        Some(n) => format!("[{n}] {}", e.describe()),
        None => e.describe(),
    };
    let mut lines: Vec<String> = listed().filter(|e| e.kind != "Key").map(line).collect();
    if !keys.is_empty() {
        lines.push(format!(
            "(The keyboard is showing. Keys: {}. Type with type_text, or press a key with tap_element and \
             its name.)",
            keys.join(", ")
        ));
    }
    if lines.is_empty() {
        lines.push("No elements found. Take a screenshot to see what's there.".into());
    }
    if !screen.complete {
        lines.push("(The screen has more elements than were read.)".into());
    }
    lines.join("\n")
}
