use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;

/// Insertion-ordered hash key. FixScript hashes keep insertion order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Int(i32),
    Str(String),
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Str(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Debug)]
pub struct MapData {
    pub entries: IndexMap<Key, Value>,
}

pub type MapRef = Arc<RefCell<MapData>>;
pub type ArrRef = Arc<RefCell<Vec<Value>>>;
pub type StrRef = Arc<RefCell<String>>;

/// A FixScript value.
///
/// `Null` and `Int(0)` are both false. Strings, arrays, hashes, and handles stay
/// true even when empty, because a reference is non-zero.
#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Int(i32),
    Float(f32),
    Str(StrRef),
    Arr(ArrRef),
    Map(MapRef),
    Func(String),
    Handle(u64),
}

impl Value {
    pub fn str(s: impl Into<String>) -> Self {
        Self::Str(Arc::new(RefCell::new(s.into())))
    }

    pub fn arr(items: Vec<Value>) -> Self {
        Self::Arr(Arc::new(RefCell::new(items)))
    }

    pub fn map(entries: IndexMap<Key, Value>) -> Self {
        Self::Map(Arc::new(RefCell::new(MapData { entries })))
    }

    pub fn empty_map() -> Self {
        Self::map(IndexMap::new())
    }

    pub fn truthy(&self) -> bool {
        match self {
            Self::Null | Self::Int(0) => false,
            Self::Float(f) if *f == 0.0 => false,
            _ => true,
        }
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::Str(_))
    }

    pub fn as_int(&self) -> Option<i32> {
        match self {
            Self::Null => Some(0),
            Self::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Self::Null => Some(0.0),
            Self::Int(n) => Some(*n as f32),
            Self::Float(f) => Some(flush_denorm(*f)),
            _ => None,
        }
    }

    pub fn borrow_str(&self) -> Option<String> {
        match self {
            Self::Str(s) => Some(s.borrow().clone()),
            _ => None,
        }
    }

    pub fn to_display(&self) -> String {
        let mut seen = Vec::new();
        display(self, &mut seen, 0)
    }

    pub fn key(&self) -> Option<Key> {
        match self {
            Self::Null => Some(Key::Int(0)),
            Self::Int(n) => Some(Key::Int(*n)),
            Self::Str(s) => Some(Key::Str(s.borrow().clone())),
            _ => None,
        }
    }

    pub fn same_bits(&self, other: &Value) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) | (Self::Null, Self::Int(0)) | (Self::Int(0), Self::Null) => {
                true
            }
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Str(a), Self::Str(b)) => *a.borrow() == *b.borrow(),
            (Self::Arr(a), Self::Arr(b)) => Arc::ptr_eq(a, b),
            (Self::Map(a), Self::Map(b)) => Arc::ptr_eq(a, b),
            (Self::Func(a), Self::Func(b)) => a == b,
            (Self::Handle(a), Self::Handle(b)) => a == b,
            _ => false,
        }
    }
}

pub fn flush_denorm(v: f32) -> f32 {
    if v.is_subnormal() {
        0.0
    } else {
        v
    }
}

fn display(v: &Value, seen: &mut Vec<usize>, depth: usize) -> String {
    if depth > 8 {
        return "...".into();
    }
    match v {
        Value::Null => "null".into(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => {
            let f = flush_denorm(*f);
            if f.fract() == 0.0 && f.is_finite() {
                format!("{f:.1}")
            } else {
                format!("{f}")
            }
        }
        Value::Str(s) => s.borrow().clone(),
        Value::Handle(h) => format!("handle:{h}"),
        Value::Func(name) => format!("function {name}"),
        Value::Arr(a) => {
            let ptr = Arc::as_ptr(a) as usize;
            if seen.contains(&ptr) {
                return "[...]".into();
            }
            seen.push(ptr);
            let body = a
                .borrow()
                .iter()
                .map(|item| display(item, seen, depth + 1))
                .collect::<Vec<_>>()
                .join(", ");
            seen.pop();
            format!("[{body}]")
        }
        Value::Map(m) => {
            let ptr = Arc::as_ptr(m) as usize;
            if seen.contains(&ptr) {
                return "{...}".into();
            }
            seen.push(ptr);
            let body = m
                .borrow()
                .entries
                .iter()
                .map(|(k, val)| format!("{k}: {}", display(val, seen, depth + 1)))
                .collect::<Vec<_>>()
                .join(", ");
            seen.pop();
            format!("{{{body}}}")
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Null, Self::Int(0)) | (Self::Int(0), Self::Null) => true,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Str(a), Self::Str(b)) => *a.borrow() == *b.borrow(),
            (Self::Arr(a), Self::Arr(b)) => *a.borrow() == *b.borrow(),
            (Self::Map(a), Self::Map(b)) => {
                let a = a.borrow();
                let b = b.borrow();
                a.entries.len() == b.entries.len()
                    && a.entries.iter().all(|(k, v)| b.entries.get(k) == Some(v))
            }
            (Self::Func(a), Self::Func(b)) => a == b,
            (Self::Handle(a), Self::Handle(b)) => a == b,
            _ => false,
        }
    }
}
