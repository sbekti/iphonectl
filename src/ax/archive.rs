//! NSKeyedArchiver archives: the format Apple's Foundation uses to send objects, and the payload of every
//! accessibility message.
//!
//! An archive is a binary plist holding a flat list of objects. Objects refer to each other by index, and each
//! instance names its class. [`decode`] turns that into an [`Obj`] tree. Archives come from the phone, so
//! decoding is defensive: it stops at a depth limit, treats cycles as null, and refuses archives that would
//! decode to far more values than their size suggests. [`Writer`] builds the few archives we send.

use std::{cell::Cell, collections::HashMap, io::Cursor};

use anyhow::{Context, Result, bail};
use plist::{Dictionary, Uid, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    /// Wide enough for signed values and for object IDs above `i64::MAX`.
    Int(i128),
    Real(f64),
    Str(String),
    Data(Vec<u8>),
    Array(Vec<Obj>),
    /// Keys keep their type: the accessibility service keys attributes by number.
    Dict(Vec<(Obj, Obj)>),
    /// An `NSValue` holding a rectangle: x, y, width, height.
    Rect(f64, f64, f64, f64),
    /// An `NSValue` holding a point.
    Point(f64, f64),
    /// An instance of any other class, with its fields.
    Object {
        class: String,
        fields: Vec<(String, Obj)>,
    },
}

impl Obj {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i128> {
        match self {
            Self::Int(i) => Some(*i),
            Self::Bool(b) => Some(i128::from(*b)),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Int(i) => Some(*i != 0),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Obj]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn class(&self) -> Option<&str> {
        match self {
            Self::Object { class, .. } => Some(class),
            _ => None,
        }
    }

    /// A field of an object, or the value under a string key of a dictionary.
    pub fn field(&self, name: &str) -> Option<&Obj> {
        match self {
            Self::Object { fields, .. } => fields.iter().find(|(k, _)| k == name).map(|(_, v)| v),
            Self::Dict(entries) => {
                entries.iter().find(|(k, _)| k.as_str() == Some(name)).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    /// The value under a numeric key of a dictionary.
    pub fn number_key(&self, key: i128) -> Option<&Obj> {
        match self {
            Self::Dict(entries) => {
                entries.iter().find(|(k, _)| k.as_int() == Some(key)).map(|(_, v)| v)
            }
            _ => None,
        }
    }
}

/// Deeper than this, a value reads as null. Real archives from the phone are a few levels deep.
const MAX_DEPTH: usize = 64;

/// Each reference in an archive takes at least a byte, so a real archive decodes to fewer values than it has
/// bytes. One that shares objects over and over to multiply its size is refused once it passes this many
/// values per byte.
const VALUES_PER_BYTE: usize = 8;
const MIN_BUDGET: usize = 10_000;

pub fn decode(bytes: &[u8]) -> Result<Obj> {
    let top =
        Value::from_reader(Cursor::new(bytes)).context("the archive isn't a property list")?;
    let top = top.as_dictionary().context("the archive isn't a dictionary")?;
    let objects =
        top.get("$objects").and_then(Value::as_array).context("the archive has no objects")?;
    let root = top
        .get("$top")
        .and_then(Value::as_dictionary)
        .and_then(|t| t.get("root").or_else(|| t.values().next()))
        .context("the archive has no root object")?;
    let reader = Reader {
        objects,
        open: Default::default(),
        budget: Cell::new(bytes.len().saturating_mul(VALUES_PER_BYTE).max(MIN_BUDGET)),
        overspent: Cell::new(false),
    };
    let obj = reader.value(root, 0);
    if reader.overspent.get() {
        bail!("the archive decodes to far more values than its size allows");
    }
    Ok(obj)
}

struct Reader<'a> {
    objects: &'a [Value],
    /// Objects being decoded on the way down. Meeting one again means a cycle.
    open: std::cell::RefCell<std::collections::HashSet<u64>>,
    budget: Cell<usize>,
    overspent: Cell<bool>,
}

impl Reader<'_> {
    fn value(&self, v: &Value, depth: usize) -> Obj {
        if depth > MAX_DEPTH {
            return Obj::Null;
        }
        let Some(left) = self.budget.get().checked_sub(1) else {
            self.overspent.set(true);
            return Obj::Null;
        };
        self.budget.set(left);
        match v {
            Value::Uid(uid) => self.reference(uid.get(), depth),
            Value::Boolean(b) => Obj::Bool(*b),
            Value::Integer(i) => Obj::Int(
                i.as_signed().map(i128::from).or(i.as_unsigned().map(i128::from)).unwrap_or(0),
            ),
            Value::Real(f) => Obj::Real(*f),
            Value::String(s) => Obj::Str(s.clone()),
            Value::Data(d) => Obj::Data(d.clone()),
            Value::Array(items) => {
                Obj::Array(items.iter().map(|x| self.value(x, depth + 1)).collect())
            }
            Value::Dictionary(d) => self.instance(d, depth),
            _ => Obj::Null,
        }
    }

    fn reference(&self, index: u64, depth: usize) -> Obj {
        let Some(target) = usize::try_from(index).ok().and_then(|i| self.objects.get(i)) else {
            return Obj::Null;
        };
        if target.as_string() == Some("$null") || !self.open.borrow_mut().insert(index) {
            return Obj::Null;
        }
        let obj = self.value(target, depth + 1);
        self.open.borrow_mut().remove(&index);
        obj
    }

    fn instance(&self, d: &Dictionary, depth: usize) -> Obj {
        let class = self.class_name(d);
        let field = |key: &str| d.get(key).map(|v| self.value(v, depth + 1));
        let list = |key: &str| match field(key) {
            Some(Obj::Array(items)) => items,
            _ => Vec::new(),
        };
        match class.as_str() {
            "NSDictionary" | "NSMutableDictionary" => {
                Obj::Dict(list("NS.keys").into_iter().zip(list("NS.objects")).collect())
            }
            "NSArray"
            | "NSMutableArray"
            | "NSSet"
            | "NSMutableSet"
            | "NSOrderedSet"
            | "NSMutableOrderedSet" => Obj::Array(list("NS.objects")),
            "NSString" | "NSMutableString" => field("NS.string").unwrap_or(Obj::Str(String::new())),
            // The text of an attributed string is all we need.
            "NSAttributedString" | "NSMutableAttributedString" => {
                field("NSString").unwrap_or(Obj::Str(String::new()))
            }
            "NSData" | "NSMutableData" => field("NS.data").unwrap_or(Obj::Null),
            "NSValue" => {
                // Geometry arrives as text, the way NSStringFromRect and NSStringFromPoint write it.
                let numbers = |key| field(key).and_then(|o| o.as_str().map(numbers));
                match (numbers("NS.rectval"), numbers("NS.pointval")) {
                    (Some(n), _) if n.len() == 4 => Obj::Rect(n[0], n[1], n[2], n[3]),
                    (_, Some(n)) if n.len() == 2 => Obj::Point(n[0], n[1]),
                    _ => self.object(class, d, depth),
                }
            }
            _ => self.object(class, d, depth),
        }
    }

    fn object(&self, class: String, d: &Dictionary, depth: usize) -> Obj {
        let fields = d
            .iter()
            .filter(|(k, _)| *k != "$class")
            .map(|(k, v)| (k.clone(), self.value(v, depth + 1)))
            .collect();
        Obj::Object { class, fields }
    }

    fn class_name(&self, d: &Dictionary) -> String {
        let class = match d.get("$class") {
            Some(Value::Uid(uid)) => {
                usize::try_from(uid.get()).ok().and_then(|i| self.objects.get(i))
            }
            _ => None,
        };
        class
            .and_then(Value::as_dictionary)
            .and_then(|c| c.get("$classname"))
            .and_then(Value::as_string)
            .unwrap_or_default()
            .to_owned()
    }
}

/// The numbers in text like `{{1, 2}, {3, 4}}` or `{1.5, -2}`.
fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .filter_map(|t| t.parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .collect()
}

/// Builds one archive, laid out the way NSKeyedArchiver does it.
pub struct Writer {
    objects: Vec<Value>,
    classes: HashMap<&'static str, Uid>,
}

impl Writer {
    pub fn new() -> Self {
        // Index 0 is always the null object.
        Self { objects: vec![Value::String("$null".into())], classes: HashMap::new() }
    }

    pub fn add(&mut self, v: impl Into<Value>) -> Uid {
        self.objects.push(v.into());
        Uid::new(self.objects.len() as u64 - 1)
    }

    pub fn instance(&mut self, class: &'static str, mut fields: Dictionary) -> Uid {
        let class = self.class(class);
        fields.insert("$class".into(), Value::Uid(class));
        self.add(fields)
    }

    pub fn array(&mut self, items: Vec<Uid>) -> Uid {
        let mut fields = Dictionary::new();
        fields
            .insert("NS.objects".into(), Value::Array(items.into_iter().map(Value::Uid).collect()));
        self.instance("NSArray", fields)
    }

    pub fn dictionary(&mut self, entries: Vec<(Uid, Uid)>) -> Uid {
        let (keys, values): (Vec<_>, Vec<_>) =
            entries.into_iter().map(|(k, v)| (Value::Uid(k), Value::Uid(v))).unzip();
        let mut fields = Dictionary::new();
        fields.insert("NS.keys".into(), Value::Array(keys));
        fields.insert("NS.objects".into(), Value::Array(values));
        self.instance("NSDictionary", fields)
    }

    fn class(&mut self, name: &'static str) -> Uid {
        if let Some(&uid) = self.classes.get(name) {
            return uid;
        }
        let mut d = Dictionary::new();
        d.insert("$classname".into(), name.into());
        d.insert("$classes".into(), Value::Array(vec![name.into(), "NSObject".into()]));
        let uid = self.add(d);
        self.classes.insert(name, uid);
        uid
    }

    pub fn finish(self, root: Uid) -> Vec<u8> {
        let mut top = Dictionary::new();
        top.insert("root".into(), Value::Uid(root));
        let mut d = Dictionary::new();
        d.insert("$archiver".into(), "NSKeyedArchiver".into());
        d.insert("$version".into(), 100_000.into());
        d.insert("$top".into(), Value::Dictionary(top));
        d.insert("$objects".into(), Value::Array(self.objects));
        let mut out = Vec::new();
        plist::to_writer_binary(&mut out, &Value::Dictionary(d))
            .expect("writing a plist into memory can't fail");
        out
    }
}

/// An archive whose root is a single plain value: a string, a number, a boolean or bytes.
pub fn scalar(v: impl Into<Value>) -> Vec<u8> {
    let mut w = Writer::new();
    let root = w.add(v);
    w.finish(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(w: Writer, root: Uid) -> Obj {
        decode(&w.finish(root)).expect("decoding")
    }

    #[test]
    fn scalars_round_trip() {
        assert_eq!(decode(&scalar("hello")).ok(), Some(Obj::Str("hello".into())));
        assert_eq!(decode(&scalar(true)).ok(), Some(Obj::Bool(true)));
        assert_eq!(decode(&scalar(Value::Data(vec![1, 2]))).ok(), Some(Obj::Data(vec![1, 2])));
    }

    #[test]
    fn dictionaries_keep_numeric_keys() {
        let mut w = Writer::new();
        let (k, v) = (w.add(21), w.add("x"));
        let root = w.dictionary(vec![(k, v)]);
        let d = decoded(w, root);
        assert_eq!(d.number_key(21), Some(&Obj::Str("x".into())));
    }

    #[test]
    fn geometry_values_are_parsed() {
        let mut w = Writer::new();
        let text = w.add("{{10.5, 20}, {30, -4e1}}");
        let mut fields = Dictionary::new();
        fields.insert("NS.rectval".into(), Value::Uid(text));
        let root = w.instance("NSValue", fields);
        assert_eq!(decoded(w, root), Obj::Rect(10.5, 20.0, 30.0, -40.0));
    }

    #[test]
    fn custom_classes_keep_their_name_and_fields() {
        let mut w = Writer::new();
        let pid = w.add(42);
        let mut fields = Dictionary::new();
        fields.insert("pid".into(), Value::Uid(pid));
        let root = w.instance("AXPTranslationObject", fields);
        let o = decoded(w, root);
        assert_eq!(o.class(), Some("AXPTranslationObject"));
        assert_eq!(o.field("pid"), Some(&Obj::Int(42)));
    }

    #[test]
    fn cycles_read_as_null() {
        // An array that contains itself.
        let mut w = Writer::new();
        let root = w.array(vec![Uid::new(2)]);
        assert_eq!(root, Uid::new(2));
        assert_eq!(decoded(w, root), Obj::Array(vec![Obj::Null]));
    }

    #[test]
    fn refuses_archives_that_blow_up() {
        // Each array holds the one before it twice, so the values double at every level.
        let mut w = Writer::new();
        let mut last = w.add(1);
        for _ in 0..40 {
            last = w.array(vec![last, last]);
        }
        assert!(decode(&w.finish(last)).is_err());
    }

    #[test]
    fn refuses_garbage() {
        assert!(decode(b"not a plist").is_err());
        assert!(decode(&scalar("x")[..10]).is_err());
    }
}
