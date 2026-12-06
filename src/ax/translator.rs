//! The accessibility service's own messages: archived `AXPTranslatorRequest`s we send, and the
//! `AXPTranslatorResponse`s the phone sends back inside `processDataFromRemoteDevice:` calls.

use plist::{Dictionary, Value};

use super::{
    archive::{self, Obj, Writer},
    dtx::Message,
    element::ElementId,
};

/// The client type Xcode uses for its cached-tree inspector.
const CLIENT_TYPE: i64 = 2;

/// Request types, from the cases the phone's translator handles.
pub const FRONTMOST_APP: i64 = 4;
pub const ATTRIBUTES: i64 = 5;
const PERFORM_ACTION: i64 = 7;

/// What VoiceOver can do to an element, numbered as the phone's translator knows them. Read from macOS's
/// Accessibility Inspector code, which sends request type 7 with these action types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Decrement = 1,
    /// Goes back or dismisses, like VoiceOver's two-finger scrub.
    Escape = 2,
    Increment = 3,
    Press = 5,
    /// The scrolls move by a page and show what lies that way: `ScrollDown` shows what's below.
    ScrollDown = 6,
    ScrollLeft = 7,
    ScrollRight = 8,
    ScrollUp = 12,
}

/// Something to ask the phone's translator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    FrontmostApp,
    Attributes(ElementId),
    Perform(ElementId, Action),
}

impl Request {
    pub fn kind(self) -> i64 {
        match self {
            Self::FrontmostApp => FRONTMOST_APP,
            Self::Attributes(_) => ATTRIBUTES,
            Self::Perform(..) => PERFORM_ACTION,
        }
    }

    pub fn element(self) -> Option<ElementId> {
        match self {
            Self::FrontmostApp => None,
            Self::Attributes(e) | Self::Perform(e, _) => Some(e),
        }
    }

    pub fn action(self) -> i64 {
        match self {
            Self::Perform(_, action) => action as i64,
            _ => 0,
        }
    }
}

/// An `AXPTranslatorResponse`.
#[derive(Debug)]
pub struct Response {
    pub request_type: i64,
    pub error: i64,
    pub element: Option<ElementId>,
    pub result: Obj,
}

/// The response in a `processDataFromRemoteDevice:` call, if this is one that answers a request. Its argument
/// is an archived NSData holding a second archive, the response itself.
pub fn response(message: &Message) -> Option<Response> {
    if message.selector().as_deref() != Some("processDataFromRemoteDevice:") {
        return None;
    }
    let Ok(Obj::Data(inner)) = archive::decode(message.args.first()?) else { return None };
    let r = archive::decode(&inner).ok()?;
    if r.class() != Some("AXPTranslatorResponse") {
        return None;
    }
    let number = |key| r.field(key).and_then(Obj::as_int).unwrap_or(0) as i64;
    // Notifications and pushed trees aren't answers to anything we asked.
    if number("notification") != 0 {
        return None;
    }
    let result = r.field("resultData").cloned().unwrap_or(Obj::Null);
    if result.field("treeDump").is_some() {
        return None;
    }
    Some(Response {
        request_type: number("associatedRequestType"),
        error: number("error"),
        element: r.field("associatedTranslationObject").and_then(ElementId::from_obj),
        result,
    })
}

/// An archived `AXPTranslatorRequest`, with the fields its encoder writes.
pub fn request(
    kind: i64,
    element: Option<ElementId>,
    action: i64,
    params: &[(&str, Vec<i64>)],
) -> Vec<u8> {
    let mut w = Writer::new();
    let null = plist::Uid::new(0);
    let translation = match element {
        Some(e) => {
            let object_id = w.add(e.id);
            let mut fields = Dictionary::new();
            fields.insert("bridgeDelegateToken".into(), Value::Uid(null));
            // Apple's spelling.
            fields.insert("didPopuldateAppInfo".into(), false.into());
            fields.insert("isApplicationElement".into(), e.is_app.into());
            fields.insert("objectID".into(), Value::Uid(object_id));
            fields.insert("pid".into(), e.pid.into());
            fields.insert("rawElementData".into(), Value::Uid(null));
            w.instance("AXPTranslationObject", fields)
        }
        None => null,
    };
    let parameters = if params.is_empty() {
        null
    } else {
        let entries = params
            .iter()
            .map(|(key, numbers)| {
                let key = w.add(*key);
                let items = numbers.iter().map(|&n| w.add(n)).collect();
                (key, w.array(items))
            })
            .collect();
        w.dictionary(entries)
    };
    let mut fields = Dictionary::new();
    fields.insert("requestType".into(), kind.into());
    fields.insert("attributeType".into(), 0.into());
    fields.insert("actionType".into(), action.into());
    fields.insert("clientType".into(), CLIENT_TYPE.into());
    fields.insert("translation".into(), Value::Uid(translation));
    fields.insert("parameters".into(), Value::Uid(parameters));
    let root = w.instance("AXPTranslatorRequest", fields);
    w.finish(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ax::dtx;

    fn id(n: u64) -> ElementId {
        ElementId { pid: 1, id: n, is_app: n == 0 }
    }

    #[test]
    fn requests_archive_their_element_and_parameters() {
        let bytes = request(ATTRIBUTES, Some(id(7)), 0, &[("attributes", vec![1, 2])]);
        let r = archive::decode(&bytes).expect("decoding the request");
        assert_eq!(r.class(), Some("AXPTranslatorRequest"));
        assert_eq!(r.field("requestType"), Some(&Obj::Int(ATTRIBUTES.into())));
        let element = r.field("translation").and_then(ElementId::from_obj);
        assert_eq!(element, Some(id(7)));
        let list = r.field("parameters").and_then(|p| p.field("attributes"));
        assert_eq!(list, Some(&Obj::Array(vec![Obj::Int(1), Obj::Int(2)])));
    }

    #[test]
    fn reads_responses_and_skips_pushed_trees() {
        let wrap = |result: Dictionary| {
            let mut w = Writer::new();
            let data = w.add(result);
            let mut fields = Dictionary::new();
            fields.insert("associatedRequestType".into(), FRONTMOST_APP.into());
            fields.insert("resultData".into(), Value::Uid(data));
            let root = w.instance("AXPTranslatorResponse", fields);
            let inner = w.finish(root);
            let call = dtx::invocation(
                9,
                "processDataFromRemoteDevice:",
                &[archive::scalar(Value::Data(inner))],
                false,
            );
            read_message(&call)
        };
        let plain = wrap(Dictionary::new());
        assert_eq!(response(&plain).map(|r| r.request_type), Some(FRONTMOST_APP));
        let mut dump = Dictionary::new();
        dump.insert("treeDump".into(), Value::Array(vec![]));
        assert!(response(&wrap(dump)).is_none());
    }

    fn read_message(bytes: &[u8]) -> Message {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime for the test")
            .block_on(dtx::read(&mut &bytes[..]))
            .expect("reading the message")
    }
}
