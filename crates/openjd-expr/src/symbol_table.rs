// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Hierarchical symbol table for expression evaluation.
//!
//! Mirrors Python `openjd.expr._symbol_table.SymbolTable`.
//! Supports dotted key paths and nested tables.
//!
//! # Construction
//!
//! ```
//! use openjd_expr::{symtab, SymbolTable, ExprValue, ExprType};
//!
//! // Macro (most concise):
//! let st = symtab! {
//!     "Param.Frame" => 42,
//!     "Param.Name" => "test",
//!     "Session.Dir" => ExprType::PATH,  // auto-wraps as unresolved
//! };
//!
//! // Builder-style:
//! let mut st = SymbolTable::new();
//! st.set("Param.Frame", 42).unwrap();
//! st.set("Param.Name", "test").unwrap();
//!
//! // From iterator:
//! let st: SymbolTable = [
//!     ("Param.Frame", ExprValue::from(42)),
//!     ("Param.Name", "test".into()),
//! ].into_iter().collect();
//! ```

use crate::types::ExprType;
use crate::value::ExprValue;
use std::collections::HashMap;

/// Maximum number of entries permitted in a `SymbolTable` deserialized from
/// the JSON transport format (`SerializedSymbolTable` or the serde
/// `Deserialize` impl on `SymbolTable` itself).
///
/// The deserializer walks an untrusted JSON array and invokes
/// `SymbolTable::set` for each entry. Real-world symbol tables carry a
/// handful of job parameters, a handful of session variables, and a
/// handful of path-mapping-derived bindings — well under a thousand
/// entries in the aggregate. This cap rejects transport blobs that would
/// produce a multi-million-entry table purely to inflate the worker's
/// memory footprint before evaluation begins.
///
/// The cap applies **only** to the transport-deserialization paths. Direct
/// in-process calls to `SymbolTable::set` or `set_table` are trusted
/// (host code), and callers that legitimately need larger tables (e.g.
/// a test builder) can construct them by hand without tripping the cap.
///
/// See `specs/expr/symbol-table.md` (Defensive caps) for rationale.
pub const MAX_SYMBOL_TABLE_ENTRIES: usize = 100_000;

/// Error returned when a [`SymbolTable::set`] call conflicts with an existing entry.
///
/// For example, setting `"A.B.C"` when `"A.B"` is already a scalar value.
#[derive(Debug, Clone)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct SymbolTableError {
    pub key: String,
    pub conflict: String,
}

impl std::fmt::Display for SymbolTableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Cannot set '{}': '{}' is not a table",
            self.key, self.conflict
        )
    }
}

impl std::error::Error for SymbolTableError {}

impl From<SymbolTableError> for crate::error::ExpressionError {
    /// Bubble a symbol-table conflict up as an `ExpressionError::Other`.
    ///
    /// The full `SymbolTableError` message is preserved verbatim so callers
    /// can still see which key was being set and what it conflicted with.
    /// Call sites that have an AST node available can further attach
    /// `.with_node(...)` / `.with_span(...)` for caret-annotated output.
    fn from(e: SymbolTableError) -> Self {
        crate::error::ExpressionError::new(e.to_string())
    }
}

/// Entry in a symbol table: either a nested table or a value.
#[derive(Debug, Clone)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum SymbolTableEntry {
    Table(SymbolTable),
    Value(ExprValue),
}

/// Hierarchical symbol table mapping names to values or nested tables.
///
/// Supports dotted paths: `table.set("Param.Frame", 42)`
/// creates a nested structure `Param -> Frame -> 42`.
#[derive(Debug, Clone, Default)]
pub struct SymbolTable {
    pub(crate) table: HashMap<String, SymbolTableEntry>,
}

impl SymbolTable {
    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn new() -> Self {
        Self {
            table: HashMap::new(),
        }
    }

    /// Construct from a list of (dotted_key, value) pairs.
    /// Build a `SymbolTable` from any iterable of `(dotted_key, value)` pairs.
    ///
    /// Accepts any `IntoIterator`, so callers can pass `Vec`, arrays, iterators
    /// (e.g., from `map`/`filter` chains), or other containers without collecting first.
    pub fn from_pairs<'a, I>(pairs: I) -> Result<Self, SymbolTableError>
    where
        I: IntoIterator<Item = (&'a str, ExprValue)>,
    {
        let mut st = Self::new();
        for (k, v) in pairs {
            st.set(k, v)?;
        }
        Ok(st)
    }

    /// Set a nested SymbolTable at a key (for dict-like nesting).
    pub fn set_table(&mut self, key: &str, subtable: SymbolTable) {
        self.table
            .insert(key.to_string(), SymbolTableEntry::Table(subtable));
    }

    /// Get a subtable at a key, or None.
    pub fn get_table(&self, key: &str) -> Option<&SymbolTable> {
        match self.get(key) {
            Some(SymbolTableEntry::Table(t)) => Some(t),
            _ => None,
        }
    }

    /// Set a value at a dotted path, creating intermediate tables as needed.
    ///
    /// Accepts anything convertible to `ExprValue` via `Into`:
    /// - `i32`, `i64` → `ExprValue::Int`
    /// - `bool` → `ExprValue::Bool`
    /// - `&str`, `String` → `ExprValue::String`
    /// - `ExprType` → `ExprValue::Unresolved` (for type-checking symbol tables)
    /// - `ExprValue` → used directly
    ///
    /// For floats, construct `ExprValue::Float(Float64::new(v)?)` explicitly.
    ///
    /// Returns an error if an intermediate path component is already set to a
    /// value (not a table). For example, setting `"A.B.C"` fails if `"A.B"` is
    /// already a scalar value.
    pub fn set(&mut self, key: &str, value: impl Into<ExprValue>) -> Result<(), SymbolTableError> {
        self.set_value(key, value.into())
    }

    fn set_value(&mut self, key: &str, value: ExprValue) -> Result<(), SymbolTableError> {
        let Some((prefix, last)) = key.rsplit_once('.') else {
            if matches!(self.table.get(key), Some(SymbolTableEntry::Table(_))) {
                return Err(SymbolTableError {
                    key: key.to_string(),
                    conflict: key.to_string(),
                });
            }
            self.table
                .insert(key.to_string(), SymbolTableEntry::Value(value));
            return Ok(());
        };
        let mut current = self;
        for part in prefix.split('.') {
            // Look up before inserting, so an existing table costs no key copy.
            if !current.table.contains_key(part) {
                current.table.insert(
                    part.to_string(),
                    SymbolTableEntry::Table(SymbolTable::new()),
                );
            }
            let Some(entry) = current.table.get_mut(part) else {
                // Inserted above, so this is not reached.
                return Err(SymbolTableError {
                    key: key.to_string(),
                    conflict: part.to_string(),
                });
            };
            current = match entry {
                SymbolTableEntry::Table(t) => t,
                _ => {
                    return Err(SymbolTableError {
                        key: key.to_string(),
                        conflict: part.to_string(),
                    })
                }
            };
        }
        let last = last.to_string();
        if matches!(current.table.get(&last), Some(SymbolTableEntry::Table(_))) {
            return Err(SymbolTableError {
                key: key.to_string(),
                conflict: last,
            });
        }
        current.table.insert(last, SymbolTableEntry::Value(value));
        Ok(())
    }

    /// Set a string value at a dotted path (convenience).
    pub fn set_string(&mut self, key: &str, value: &str) -> Result<(), SymbolTableError> {
        self.set(key, ExprValue::String(value.to_string()))
    }

    /// Get an entry at a dotted path.
    pub fn get(&self, key: &str) -> Option<&SymbolTableEntry> {
        let mut parts = key.split('.');
        let mut current = self;
        let mut part = parts.next()?;
        loop {
            let entry = current.table.get(part)?;
            match (parts.next(), entry) {
                (None, entry) => return Some(entry),
                (Some(next), SymbolTableEntry::Table(t)) => {
                    current = t;
                    part = next;
                }
                (Some(_), SymbolTableEntry::Value(_)) => return None,
            }
        }
    }

    /// Get a value at a dotted path, returning None if not found or if it's a table.
    pub fn get_value(&self, key: &str) -> Option<&ExprValue> {
        match self.get(key) {
            Some(SymbolTableEntry::Value(v)) => Some(v),
            _ => None,
        }
    }

    /// Get a string value at a dotted path.
    pub fn get_string(&self, key: &str) -> Option<&str> {
        match self.get_value(key) {
            Some(ExprValue::String(s)) => Some(s),
            Some(ExprValue::Path { value, .. }) => Some(value),
            _ => None,
        }
    }

    #[allow(
        missing_docs,
        reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
    )]
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Top-level keys.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.table.keys().map(|s| s.as_str())
    }

    /// Collect all leaf symbol paths (dotted names) in this table.
    ///
    /// If `prefix` is non-empty, each returned path is prefixed with
    /// `"{prefix}."`. Use `""` for a top-level walk.
    ///
    /// Paths are returned in lexicographic order. The internal storage is
    /// a `HashMap` with per-instance-random iteration order; sorting here
    /// makes every consumer deterministic — in particular the `Serialize`
    /// impl, whose JSON transport array must have a canonical order so
    /// that identical tables produce identical bytes (content-addressing,
    /// caching, byte-level comparison of `resolvedSymTab`).
    pub fn all_paths(&self, prefix: &str) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_paths(prefix, &mut out);
        out.sort_unstable();
        out
    }

    fn collect_paths(&self, prefix: &str, out: &mut Vec<String>) {
        for (key, entry) in &self.table {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match entry {
                SymbolTableEntry::Value(_) => out.push(path),
                SymbolTableEntry::Table(sub) => sub.collect_paths(&path, out),
            }
        }
    }

    /// Merge all entries from `other` into this table, overwriting on conflict.
    pub fn merge_from(&mut self, other: &SymbolTable) {
        for (key, entry) in &other.table {
            match entry {
                SymbolTableEntry::Value(v) => {
                    self.table
                        .insert(key.clone(), SymbolTableEntry::Value(v.clone()));
                }
                SymbolTableEntry::Table(sub) => match self.table.get_mut(key) {
                    Some(SymbolTableEntry::Table(existing)) => existing.merge_from(sub),
                    _ => {
                        self.table
                            .insert(key.clone(), SymbolTableEntry::Table(sub.clone()));
                    }
                },
            }
        }
    }
}

impl serde::Serialize for SymbolTable {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let paths = self.all_paths("");
        // Collect only resolved values — skip Unresolved entries
        let entries: Vec<_> = paths
            .iter()
            .filter_map(|p| {
                self.get_value(p).and_then(|v| {
                    if matches!(v, ExprValue::Unresolved(_)) {
                        None
                    } else {
                        Some((p, v))
                    }
                })
            })
            .collect();
        let mut seq = s.serialize_seq(Some(entries.len()))?;
        for (path, value) in entries {
            seq.serialize_element(&serde_json::json!({
                "name": path,
                "value": value.transport_value(),
                "type": value.expr_type().to_string(),
            }))?;
        }
        seq.end()
    }
}

impl<'de> serde::Deserialize<'de> for SymbolTable {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let arr: Vec<serde_json::Value> = serde::Deserialize::deserialize(d)?;
        if arr.len() > MAX_SYMBOL_TABLE_ENTRIES {
            return Err(serde::de::Error::custom(format!(
                "SymbolTable: too many entries ({}); maximum is {}",
                arr.len(),
                MAX_SYMBOL_TABLE_ENTRIES,
            )));
        }
        let mut st = SymbolTable::new();
        for entry in &arr {
            let name = entry
                .get("name")
                .and_then(|n| n.as_str())
                .ok_or_else(|| serde::de::Error::missing_field("name"))?;
            let type_str = entry
                .get("type")
                .and_then(|t| t.as_str())
                .ok_or_else(|| serde::de::Error::missing_field("type"))?;
            let binding_type = ExprType::parse(type_str).map_err(serde::de::Error::custom)?;
            let raw_value = entry
                .get("value")
                .ok_or_else(|| serde::de::Error::missing_field("value"))?;
            let value = ExprValue::from_transport_value(
                raw_value,
                &binding_type,
                crate::path_mapping::PathFormat::Posix,
            )
            .map_err(serde::de::Error::custom)?;
            st.set(name, value).map_err(serde::de::Error::custom)?;
        }
        Ok(st)
    }
}

/// Collect `(&str, ExprValue)` pairs into a `SymbolTable`.
///
/// # Panics
///
/// Panics if a dotted path conflicts with an existing non-table entry.
/// Use [`SymbolTable::set`] directly if you need error handling.
impl<'a> FromIterator<(&'a str, ExprValue)> for SymbolTable {
    fn from_iter<I: IntoIterator<Item = (&'a str, ExprValue)>>(iter: I) -> Self {
        let mut st = Self::new();
        for (k, v) in iter {
            st.set(k, v)
                .expect("SymbolTable path conflict in FromIterator");
        }
        st
    }
}

// ═══════════════════════════════════════════════════════════════
// SerializedSymbolTable — boundary type between template and session scope
// ═══════════════════════════════════════════════════════════════

/// A symbol table in JSON transport format.
///
/// This is the boundary type between template scope (always Posix paths) and
/// session scope (host-native paths). The session deserializes it with
/// `PathFormat::host()`, ensuring path separators match the worker OS.
///
/// This mirrors the real-world flow where a scheduler serializes the symbol
/// table to JSON and sends it to a worker that may be on a different OS.
///
/// Equality and hashing are structural over the JSON transport value.
/// This is well-defined because `SymbolTable`'s `Serialize` impl emits
/// entries in canonical (lexicographic) path order, so identical tables
/// produce identical transport arrays. Note that float entries carry
/// their preserved original literal in transport form, so tables built
/// from `1.0` vs `1.00` compare unequal here even though the
/// corresponding `ExprValue`s compare equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(transparent)]
pub struct SerializedSymbolTable(serde_json::Value);

impl SerializedSymbolTable {
    /// Create from a `serde_json::Value` (already-parsed JSON array).
    pub fn from_value(v: serde_json::Value) -> Self {
        Self(v)
    }

    /// Create from a JSON string.
    pub fn from_json_str(s: &str) -> Result<Self, serde_json::Error> {
        Ok(Self(serde_json::from_str(s)?))
    }

    /// Serialize a `SymbolTable` into transport format.
    pub fn from_symtab(st: &SymbolTable) -> Self {
        Self(serde_json::to_value(st).expect("SymbolTable serialization cannot fail"))
    }

    /// The transport array's entries, each `{name, type, value}` with its
    /// name and type read and its value not yet decoded.
    ///
    /// Returns an error, before reading any entry, if the transport value
    /// is not an array or holds more than [`MAX_SYMBOL_TABLE_ENTRIES`]
    /// entries. Each entry is then read in turn: its `name` and `type` must
    /// be strings, `type` must parse as an [`ExprType`], and `value` must be
    /// present.
    pub fn entries(
        &self,
    ) -> Result<
        impl Iterator<Item = Result<SerializedSymbolTableEntry<'_>, SerializedSymbolTableError>>,
        SerializedSymbolTableError,
    > {
        let arr = self
            .0
            .as_array()
            .ok_or(SerializedSymbolTableError::NotAnArray)?;
        if arr.len() > MAX_SYMBOL_TABLE_ENTRIES {
            return Err(SerializedSymbolTableError::TooManyEntries(arr.len()));
        }
        Ok(arr.iter().enumerate().map(|(index, entry)| {
            let name = entry
                .get("name")
                .and_then(|n| n.as_str())
                .ok_or(SerializedSymbolTableError::NoName(index))?;
            let type_str = entry
                .get("type")
                .and_then(|t| t.as_str())
                .ok_or_else(|| SerializedSymbolTableError::NoType(name.to_string()))?;
            let ty =
                ExprType::parse(type_str).map_err(|e| SerializedSymbolTableError::BadType {
                    name: name.to_string(),
                    type_str: type_str.to_string(),
                    reason: e.to_string(),
                })?;
            let value = entry
                .get("value")
                .ok_or_else(|| SerializedSymbolTableError::NoValue(name.to_string()))?;
            Ok(SerializedSymbolTableEntry { name, ty, value })
        }))
    }

    /// Deserialize to a `SymbolTable` with the given path format.
    ///
    /// Path values in the transport format are plain strings; this method
    /// reconstructs them as `ExprValue::Path` with separators normalized
    /// to the specified format.
    ///
    /// Returns an error if [`entries`](Self::entries) does, or if a value
    /// does not decode to its type.
    pub fn to_symtab(
        &self,
        path_format: crate::path_mapping::PathFormat,
    ) -> Result<SymbolTable, String> {
        let mut st = SymbolTable::new();
        for entry in self.entries().map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let value = entry
                .decode(path_format)
                .map_err(|e| format!("SerializedSymbolTable: {e}"))?;
            st.set(entry.name, value)
                .map_err(|e| format!("SerializedSymbolTable: {e}"))?;
        }
        Ok(st)
    }

    /// Get the underlying JSON value.
    pub fn as_value(&self) -> &serde_json::Value {
        &self.0
    }
}

impl<'de> serde::Deserialize<'de> for SerializedSymbolTable {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v: serde_json::Value = serde::Deserialize::deserialize(d)?;
        Ok(Self(v))
    }
}

/// One `{name, type, value}` entry of a [`SerializedSymbolTable`], from
/// [`SerializedSymbolTable::entries`].
#[derive(Debug, Clone, PartialEq)]
pub struct SerializedSymbolTableEntry<'a> {
    /// The entry's `name`, a symbol path.
    pub name: &'a str,
    /// The entry's `type`, parsed.
    pub ty: ExprType,
    /// The entry's `value`, not yet decoded.
    pub value: &'a serde_json::Value,
}

impl SerializedSymbolTableEntry<'_> {
    /// Decode the value to its type, with path values in `path_format`
    /// ([`ExprValue::from_transport_value`]).
    pub fn decode(
        &self,
        path_format: crate::path_mapping::PathFormat,
    ) -> Result<ExprValue, String> {
        ExprValue::from_transport_value(self.value, &self.ty, path_format)
    }
}

/// Why [`SerializedSymbolTable::entries`] rejected a transport value or one
/// of its entries. A variant carries the entry's index or name; `Display`
/// gives the message [`SerializedSymbolTable::to_symtab`] reports, which
/// does not name the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SerializedSymbolTableError {
    /// The transport value is not a JSON array.
    NotAnArray,
    /// The array holds this many entries, more than [`MAX_SYMBOL_TABLE_ENTRIES`].
    TooManyEntries(usize),
    /// The entry at this index has no string `name`.
    NoName(usize),
    /// The entry with this name has no string `type`.
    NoType(String),
    /// The entry `name`'s `type` as written does not parse, for `reason`.
    BadType {
        /// The entry's name.
        name: String,
        /// The `type` as written.
        type_str: String,
        /// Why it does not parse.
        reason: String,
    },
    /// The entry with this name has no `value`.
    NoValue(String),
}

impl std::fmt::Display for SerializedSymbolTableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SerializedSymbolTable: ")?;
        match self {
            Self::NotAnArray => f.write_str("expected JSON array"),
            Self::TooManyEntries(n) => write!(
                f,
                "too many entries ({n}); maximum is {MAX_SYMBOL_TABLE_ENTRIES}"
            ),
            Self::NoName(_) => f.write_str("missing 'name' field"),
            Self::NoType(_) => f.write_str("missing 'type' field"),
            Self::BadType {
                type_str, reason, ..
            } => write!(f, "bad type '{type_str}': {reason}"),
            Self::NoValue(_) => f.write_str("missing 'value' field"),
        }
    }
}

impl std::error::Error for SerializedSymbolTableError {}

/// Construct a [`SymbolTable`] from key-value pairs.
///
/// Values can be any type that implements `Into<ExprValue>`:
/// integers, floats, bools, string literals, `ExprValue`, or
/// `ExprType` (auto-wrapped as unresolved for type checking).
///
/// # Panics
///
/// Panics if a dotted path conflicts with an existing non-table entry.
///
/// ```
/// use openjd_expr::{symtab, ExprType};
///
/// let st = symtab! {
///     "Param.Frame" => 42,
///     "Param.Name" => "test",
///     "Session.Dir" => ExprType::PATH,
/// };
/// ```
#[macro_export]
macro_rules! symtab {
    ($($key:expr => $val:expr),* $(,)?) => {{
        let mut st = $crate::SymbolTable::new();
        $(st.set($key, $val).expect("symtab! path conflict");)*
        st
    }};
}
