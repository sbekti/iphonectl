//! Elements on screen, built from the attributes the accessibility service reports.
//!
//! The service names attributes by number. These numbers aren't documented anywhere; they're the ones iOS 27
//! answers to, as worked out by the iphone-control project and confirmed on a phone.

use std::hash::{Hash, Hasher};

use super::archive::Obj;
use crate::screen::Point;

pub mod attr {
    pub const ACTIVATION_POINT: i64 = 1;
    pub const ATTRIBUTED_LABEL: i64 = 3;
    pub const CHILDREN: i64 = 8;
    /// The children in the order VoiceOver reads them, which is usually reading order.
    pub const NAVIGATION_ORDER: i64 = 9;
    pub const FRAME: i64 = 21;
    pub const IDENTIFIER: i64 = 25;
    /// Whether VoiceOver would stop on this element, rather than it being a plain container.
    pub const IS_ELEMENT: i64 = 26;
    pub const ENABLED: i64 = 27;
    pub const SELECTED: i64 = 30;
    pub const VISIBLE: i64 = 32;
    pub const LABEL: i64 = 33;
    pub const PLACEHOLDER: i64 = 42;
    pub const VALUE: i64 = 53;
    /// The element's XCUIElementType.
    pub const AUTOMATION_TYPE: i64 = 61;
    pub const TRAITS: i64 = 77;

    /// Everything a walk asks for, for each element.
    pub const WALK: [i64; 15] = [
        CHILDREN,
        NAVIGATION_ORDER,
        ACTIVATION_POINT,
        FRAME,
        IDENTIFIER,
        IS_ELEMENT,
        ENABLED,
        SELECTED,
        VISIBLE,
        LABEL,
        ATTRIBUTED_LABEL,
        PLACEHOLDER,
        VALUE,
        AUTOMATION_TYPE,
        TRAITS,
    ];
}

/// UIAccessibilityTraits bits, for elements that don't report a type.
mod traits {
    pub const BUTTON: u64 = 1;
    pub const LINK: u64 = 1 << 1;
    pub const IMAGE: u64 = 1 << 2;
    pub const STATIC_TEXT: u64 = 1 << 6;
    pub const SEARCH_FIELD: u64 = 1 << 10;
    pub const ADJUSTABLE: u64 = 1 << 12;
    pub const HEADER: u64 = 1 << 16;
    pub const TEXT_FIELD: u64 = 1 << 18;
    /// A view that shows another process's elements, such as a keyboard or an app extension.
    pub const REMOTE_HOST: u64 = 1 << 34;
}

/// An element as the phone names it: its process and an ID unique within that process.
#[derive(Debug, Clone, Copy)]
pub struct ElementId {
    pub pid: i64,
    pub id: u64,
    pub is_app: bool,
}

// The same element can be referred to with and without the application flag, so it isn't part of identity.
impl PartialEq for ElementId {
    fn eq(&self, other: &Self) -> bool {
        (self.pid, self.id) == (other.pid, other.id)
    }
}

impl Eq for ElementId {}

impl Hash for ElementId {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.pid, self.id).hash(state);
    }
}

impl ElementId {
    /// Reads an `AXPTranslationObject`.
    pub fn from_obj(o: &Obj) -> Option<Self> {
        if o.class() != Some("AXPTranslationObject") {
            return None;
        }
        Some(Self {
            pid: i64::try_from(o.field("pid")?.as_int()?).ok()?,
            id: u64::try_from(o.field("objectID")?.as_int()?).ok()?,
            is_app: o.field("isApplicationElement").and_then(Obj::as_bool).unwrap_or(false),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    /// The process the element belongs to. Most belong to the app in front.
    pub pid: i64,
    pub depth: usize,
    pub kind: &'static str,
    pub label: String,
    pub value: String,
    pub identifier: String,
    pub placeholder: String,
    /// Left, top, width and height, in points.
    pub frame: Option<(f64, f64, f64, f64)>,
    /// Where VoiceOver would tap it, which isn't always the middle.
    pub activation: Option<Point>,
    pub is_element: bool,
    pub enabled: bool,
    pub selected: bool,
    pub visible: bool,
    /// Whether it shows another process's elements, which are positioned relative to it.
    pub remote_host: bool,
    /// How to refer to it in a later request, such as a press. Set once it's placed in the tree.
    pub id: Option<ElementId>,
    /// The short number an agent knows it by. See [`crate::refs`].
    pub number: Option<u32>,
}

impl Element {
    /// Builds an element from its attributes, and returns its children's IDs with it.
    pub fn from_attributes(attrs: &Obj, depth: usize) -> (Self, Vec<ElementId>) {
        let get = |key| attrs.number_key(i128::from(key));
        let flag = |key, default| get(key).and_then(Obj::as_bool).unwrap_or(default);
        let mut label = text(get(attr::LABEL));
        if label.is_empty() {
            label = text(get(attr::ATTRIBUTED_LABEL));
        }
        let traits = get(attr::TRAITS).and_then(Obj::as_int).unwrap_or(0) as u64;
        let element = Self {
            depth,
            kind: kind(get(attr::AUTOMATION_TYPE).and_then(Obj::as_int).unwrap_or(0), traits),
            label,
            value: text(get(attr::VALUE)),
            identifier: text(get(attr::IDENTIFIER)),
            placeholder: text(get(attr::PLACEHOLDER)),
            frame: match get(attr::FRAME) {
                Some(&Obj::Rect(x, y, w, h)) => Some((x, y, w, h)),
                _ => None,
            },
            activation: match get(attr::ACTIVATION_POINT) {
                Some(&Obj::Point(x, y)) => Some(Point { x, y }),
                _ => None,
            },
            is_element: flag(attr::IS_ELEMENT, false),
            enabled: flag(attr::ENABLED, true),
            selected: flag(attr::SELECTED, false),
            visible: flag(attr::VISIBLE, true),
            remote_host: traits & traits::REMOTE_HOST != 0,
            id: None,
            number: None,
            pid: 0,
        };
        let children = get(attr::NAVIGATION_ORDER)
            .and_then(Obj::as_array)
            .filter(|c| !c.is_empty())
            .or_else(|| get(attr::CHILDREN).and_then(Obj::as_array))
            .map(|c| c.iter().filter_map(ElementId::from_obj).collect())
            .unwrap_or_default();
        (element, children)
    }

    /// Where to tap it: its activation point, or else the middle of its frame.
    pub fn tap_point(&self) -> Option<Point> {
        self.activation
            .or_else(|| self.frame.map(|(x, y, w, h)| Point { x: x + w / 2.0, y: y + h / 2.0 }))
    }

    /// Whether an agent would care about it: something VoiceOver stops on, or anything with text.
    pub fn is_interesting(&self) -> bool {
        self.visible && (self.is_element || !self.label.is_empty() || !self.value.is_empty())
    }

    /// Whether `text` matches its label or value exactly, ignoring case.
    pub fn is_called(&self, text: &str) -> bool {
        let text = crate::text::plain(text).to_lowercase();
        [&self.label, &self.value].iter().any(|s| crate::text::plain(s).to_lowercase() == text)
    }

    /// Whether `text` appears anywhere in its label, value or placeholder, ignoring case.
    pub fn mentions(&self, text: &str) -> bool {
        let text = crate::text::plain(text).to_lowercase();
        [&self.label, &self.value, &self.placeholder]
            .iter()
            .any(|s| crate::text::plain(s).to_lowercase().contains(&text))
    }

    /// Moves it by `(dx, dy)`, for an element whose position was relative to the view hosting it.
    pub fn shift(&mut self, dx: f64, dy: f64) {
        self.frame = self.frame.map(|(x, y, w, h)| (x + dx, y + dy, w, h));
        self.activation = self.activation.map(|p| Point { x: p.x + dx, y: p.y + dy });
    }

    /// Forgets where it is, for an element whose position can't be worked out.
    pub fn unplace(&mut self) {
        self.frame = None;
        self.activation = None;
    }

    /// One line an agent can read: `Button "Start" at (330, 435)`. Text that spans lines, such as a caption
    /// or a message, is joined onto it.
    pub fn describe(&self) -> String {
        let mut line = self.kind.to_owned();
        if !self.label.is_empty() {
            line += &format!(" \"{}\"", crate::text::plain(&self.label));
        }
        if !self.value.is_empty() && self.value != self.label {
            line += &format!(" value \"{}\"", crate::text::plain(&self.value));
        }
        if self.label.is_empty() && self.value.is_empty() && !self.placeholder.is_empty() {
            line += &format!(" placeholder \"{}\"", crate::text::plain(&self.placeholder));
        }
        if let Some(p) = self.tap_point() {
            line += &format!(" at ({}, {})", p.x.round(), p.y.round());
        }
        if self.selected {
            line += ", selected";
        }
        if !self.enabled {
            line += ", disabled";
        }
        line
    }
}

/// An attribute as text. Values can be numbers, as with a slider.
fn text(o: Option<&Obj>) -> String {
    match o {
        Some(Obj::Str(s)) => s.trim().to_owned(),
        Some(Obj::Int(i)) => i.to_string(),
        Some(Obj::Real(f)) if f.is_finite() => f.to_string(),
        _ => String::new(),
    }
}

/// The element's type from its XCUIElementType, falling back to its traits when it has none.
fn kind(automation_type: i128, traits: u64) -> &'static str {
    match usize::try_from(automation_type).ok().and_then(|i| XCUI_TYPES.get(i)) {
        Some(&name) if name != "Any" && name != "Other" => name,
        _ => match traits {
            t if t & traits::TEXT_FIELD != 0 => "TextField",
            t if t & traits::SEARCH_FIELD != 0 => "SearchField",
            t if t & traits::BUTTON != 0 => "Button",
            t if t & traits::LINK != 0 => "Link",
            t if t & traits::ADJUSTABLE != 0 => "Slider",
            t if t & traits::IMAGE != 0 => "Image",
            t if t & traits::HEADER != 0 => "Heading",
            t if t & traits::STATIC_TEXT != 0 => "StaticText",
            _ => "Other",
        },
    }
}

/// XCUIElementType's cases, in order, from Apple's XCTest headers.
const XCUI_TYPES: [&str; 83] = [
    "Any",
    "Other",
    "Application",
    "Group",
    "Window",
    "Sheet",
    "Drawer",
    "Alert",
    "Dialog",
    "Button",
    "RadioButton",
    "RadioGroup",
    "CheckBox",
    "DisclosureTriangle",
    "PopUpButton",
    "ComboBox",
    "MenuButton",
    "ToolbarButton",
    "Popover",
    "Keyboard",
    "Key",
    "NavigationBar",
    "TabBar",
    "TabGroup",
    "Toolbar",
    "StatusBar",
    "Table",
    "TableRow",
    "TableColumn",
    "Outline",
    "OutlineRow",
    "Browser",
    "CollectionView",
    "Slider",
    "PageIndicator",
    "ProgressIndicator",
    "ActivityIndicator",
    "SegmentedControl",
    "Picker",
    "PickerWheel",
    "Switch",
    "Toggle",
    "Link",
    "Image",
    "Icon",
    "SearchField",
    "ScrollView",
    "ScrollBar",
    "StaticText",
    "TextField",
    "SecureTextField",
    "DatePicker",
    "TextView",
    "Menu",
    "MenuItem",
    "MenuBar",
    "MenuBarItem",
    "Map",
    "WebView",
    "IncrementArrow",
    "DecrementArrow",
    "Timeline",
    "RatingIndicator",
    "ValueIndicator",
    "SplitGroup",
    "Splitter",
    "RelevanceIndicator",
    "ColorWell",
    "HelpTag",
    "Matte",
    "DockItem",
    "Ruler",
    "RulerMarker",
    "Grid",
    "LevelIndicator",
    "Cell",
    "LayoutArea",
    "LayoutItem",
    "Handle",
    "Stepper",
    "Tab",
    "TouchBar",
    "StatusItem",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_and_matches_text_that_spans_lines_as_one_line() {
        let a = attrs(vec![
            (attr::LABEL, Obj::Str("\u{200E}Dear friends,\n\nsee you  soon".into())),
            (attr::AUTOMATION_TYPE, Obj::Int(48)),
            (attr::FRAME, Obj::Rect(0.0, 0.0, 100.0, 40.0)),
        ]);
        let (e, _) = Element::from_attributes(&a, 1);
        assert_eq!(e.describe(), r#"StaticText "Dear friends, see you soon" at (50, 20)"#);
        assert!(e.is_called("dear friends, see you soon"));
        assert!(e.mentions("friends, see you"));
    }

    fn attrs(entries: Vec<(i64, Obj)>) -> Obj {
        Obj::Dict(entries.into_iter().map(|(k, v)| (Obj::Int(k.into()), v)).collect())
    }

    fn id(pid: i64, id: u64) -> Obj {
        Obj::Object {
            class: "AXPTranslationObject".into(),
            fields: vec![
                ("pid".into(), Obj::Int(pid.into())),
                ("objectID".into(), Obj::Int(id.into())),
            ],
        }
    }

    #[test]
    fn builds_an_element_and_finds_its_children() {
        let a = attrs(vec![
            (attr::LABEL, Obj::Str("Start".into())),
            (attr::AUTOMATION_TYPE, Obj::Int(9)),
            (attr::FRAME, Obj::Rect(300.0, 400.0, 60.0, 70.0)),
            (attr::CHILDREN, Obj::Array(vec![id(5, 1), id(5, 2)])),
        ]);
        let (e, kids) = Element::from_attributes(&a, 3);
        assert_eq!((e.kind, e.label.as_str(), e.depth), ("Button", "Start", 3));
        assert_eq!(e.tap_point(), Some(Point { x: 330.0, y: 435.0 }));
        assert_eq!(e.describe(), r#"Button "Start" at (330, 435)"#);
        assert_eq!(kids.iter().map(|k| k.id).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn falls_back_to_traits_and_attributed_labels() {
        let a = attrs(vec![
            (attr::ATTRIBUTED_LABEL, Obj::Str("Search".into())),
            (attr::TRAITS, Obj::Int(1 << 18)),
            (attr::ACTIVATION_POINT, Obj::Point(10.0, 20.0)),
        ]);
        let (e, _) = Element::from_attributes(&a, 0);
        assert_eq!(e.describe(), r#"TextField "Search" at (10, 20)"#);
    }

    #[test]
    fn matches_text() {
        let e =
            Element { label: "Stopwatch".into(), value: "00:00.00".into(), ..Element::default() };
        assert!(e.is_called("stopwatch"));
        assert!(!e.is_called("Stop"));
        let accented = Element { label: "Écran".into(), ..Element::default() };
        assert!(accented.is_called("écran"));
        assert!(e.mentions("watch"));
        assert!(e.mentions("00:00"));
    }

    #[test]
    fn identity_ignores_the_application_flag() {
        let a = ElementId { pid: 1, id: 2, is_app: true };
        let b = ElementId { pid: 1, id: 2, is_app: false };
        assert_eq!(a, b);
        assert_eq!(std::collections::HashSet::from([a, b]).len(), 1);
    }

    #[test]
    fn the_type_table_matches_apples_numbering() {
        assert_eq!(XCUI_TYPES[9], "Button");
        assert_eq!(XCUI_TYPES[48], "StaticText");
        assert_eq!(XCUI_TYPES[49], "TextField");
        assert_eq!(XCUI_TYPES[75], "Cell");
        assert_eq!(XCUI_TYPES[82], "StatusItem");
    }
}
