//! iOS system views, and how to open each one the way a person would.

use std::time::Duration;

use crate::screen::{Point, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SystemView {
    AppSwitcher,
    ControlCenter,
    NotificationCenter,
    Spotlight,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// A one-finger drag, in points on the screen as it's turned.
    Drag(Drag),
    /// Injected touches don't trigger the swipe up from the bottom edge, but a quick double press of Home
    /// opens the App Switcher, as it does with AssistiveTouch.
    DoublePressHome,
    /// Go to the Home Screen, then swipe down its middle (see [`spotlight_drag`]). Spotlight only opens from
    /// the Home Screen; inside an app neither the swipe nor Command-Space opens it, and Safari also keeps
    /// Command-Space for a while after it leaves the screen.
    SpotlightFromHomeScreen,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub from: Point,
    pub to: Point,
    pub duration: Duration,
}

pub fn action(view: SystemView, screen: Size) -> Action {
    let Size { width: w, height: h } = screen;
    // Swipes in from the top edge must start right at it, but a point on the very edge isn't on screen.
    let edge = 1.0;
    let duration = Duration::from_millis(250);
    match view {
        SystemView::AppSwitcher => Action::DoublePressHome,
        SystemView::ControlCenter => Action::Drag(Drag {
            from: Point { x: w * 0.9, y: edge },
            to: Point { x: w * 0.9, y: h * 0.5 },
            duration,
        }),
        SystemView::NotificationCenter => Action::Drag(Drag {
            from: Point { x: w * 0.25, y: edge },
            to: Point { x: w * 0.25, y: h * 0.6 },
            duration,
        }),
        SystemView::Spotlight => Action::SpotlightFromHomeScreen,
    }
}

/// A swipe down the middle of the Home Screen, which opens Spotlight.
pub fn spotlight_drag(screen: Size) -> Drag {
    let x = screen.width / 2.0;
    Drag {
        from: Point { x, y: screen.height * 0.4 },
        to: Point { x, y: screen.height * 0.65 },
        duration: Duration::from_millis(250),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Size = Size { width: 400.0, height: 800.0 };

    #[test]
    fn control_center_comes_down_from_the_top_right() {
        let Action::Drag(d) = action(SystemView::ControlCenter, SCREEN) else {
            panic!("expected a drag")
        };
        assert!(d.from.x > SCREEN.width / 2.0 && d.from.y < 2.0);
        assert!(d.to.y > d.from.y);
    }

    #[test]
    fn notification_center_comes_down_from_the_top_left() {
        let Action::Drag(d) = action(SystemView::NotificationCenter, SCREEN) else {
            panic!("expected a drag")
        };
        assert!(d.from.x < SCREEN.width / 2.0 && d.from.y < 2.0);
    }

    #[test]
    fn landscape_screens_use_their_own_size() {
        let wide = Size { width: 800.0, height: 400.0 };
        let Action::Drag(d) = action(SystemView::ControlCenter, wide) else {
            panic!("expected a drag")
        };
        assert_eq!(d.from.x, 720.0);
    }
}
