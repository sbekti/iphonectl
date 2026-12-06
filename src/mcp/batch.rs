//! Running several actions in one call, each as its own tool would.

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
};

use super::{Tools, args::Step, failure};

/// More steps than this in one call likely means a plan that should look at the screen along the way.
const MAX_STEPS: usize = 20;

impl Tools {
    /// Runs `steps` in order, numbering each one's reply, and stops at the first that fails. Each step is a
    /// separate turn on the phone, so a person in the viewer can still step in between, which stops the rest.
    pub(super) async fn run_steps(&self, steps: Vec<Step>) -> CallToolResult {
        let total = steps.len();
        if !(1..=MAX_STEPS).contains(&total) {
            return CallToolResult::error(vec![ContentBlock::text(format!(
                "give from 1 to {MAX_STEPS} steps"
            ))]);
        }
        let mut content = Vec::new();
        for (i, step) in steps.into_iter().enumerate() {
            let n = i + 1;
            let name = step.name();
            let reply = self.step(step).await;
            let failed = reply.is_error == Some(true);
            let mut blocks = reply.content;
            match blocks.first_mut() {
                Some(ContentBlock::Text(t)) if failed => {
                    t.text = format!("{n}. {name} failed: {}", t.text);
                }
                Some(ContentBlock::Text(t)) => t.text = format!("{n}. {}", t.text),
                _ => blocks.insert(0, ContentBlock::text(format!("{n}. {name}:"))),
            }
            content.extend(blocks);
            if failed {
                if n < total {
                    content.push(ContentBlock::text(match total - n {
                        1 => "The last step didn't run.".to_owned(),
                        left => format!("The last {left} steps didn't run."),
                    }));
                }
                return CallToolResult::error(content);
            }
        }
        CallToolResult::success(content)
    }

    async fn step(&self, step: Step) -> CallToolResult {
        let reply = match step {
            Step::Tap(args) => self.tap(Parameters(args)).await,
            Step::LongPress(args) => self.long_press(Parameters(args)).await,
            Step::Swipe(args) => self.swipe(Parameters(args)).await,
            Step::TapElement(args) => self.tap_element(Parameters(args)).await,
            Step::Scroll(args) => self.scroll(Parameters(args)).await,
            Step::Adjust(args) => self.adjust(Parameters(args)).await,
            Step::GoBack(args) => self.go_back(Parameters(args)).await,
            Step::TypeText(args) => self.type_text(Parameters(args)).await,
            Step::PressKey(args) => self.press_key(Parameters(args)).await,
            Step::PressButton(args) => self.press_button(Parameters(args)).await,
            Step::OpenSystemView(args) => self.open_system_view(Parameters(args)).await,
            // The steps after a wait count on what it waited for, so a wait that runs out stops the batch.
            Step::WaitForText(args) => Ok(match self.wait(args).await {
                Ok((reply, true)) => CallToolResult::success(vec![ContentBlock::text(reply)]),
                Ok((reply, false)) => CallToolResult::error(vec![ContentBlock::text(reply)]),
                Err(e) => failure(e),
            }),
            Step::LaunchApp(args) => self.launch_app(Parameters(args)).await,
            Step::OpenUrl(args) => self.open_url(Parameters(args)).await,
        };
        reply.unwrap_or_else(|e| CallToolResult::error(vec![ContentBlock::text(e.message)]))
    }
}

impl Step {
    fn name(&self) -> &'static str {
        match self {
            Self::Tap(_) => "tap",
            Self::LongPress(_) => "long_press",
            Self::Swipe(_) => "swipe",
            Self::TapElement(_) => "tap_element",
            Self::Scroll(_) => "scroll",
            Self::Adjust(_) => "adjust",
            Self::GoBack(_) => "go_back",
            Self::TypeText(_) => "type_text",
            Self::PressKey(_) => "press_key",
            Self::PressButton(_) => "press_button",
            Self::OpenSystemView(_) => "open_system_view",
            Self::WaitForText(_) => "wait_for_text",
            Self::LaunchApp(_) => "launch_app",
            Self::OpenUrl(_) => "open_url",
        }
    }
}
