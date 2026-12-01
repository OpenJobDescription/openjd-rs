// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Expression fields per Template Schemas §7.6 (`@expr <type>`).
//!
//! An expression field holds one Expression Language expression, written
//! without `{{ }}`, or a boolean, integer, or float scalar used as written.
//! [`ExprField`] is the value as a template writes it.

use serde::{Deserialize, Deserializer};

/// The value of an expression field (Template Schemas §7.6), as written.
///
/// A YAML or JSON boolean decodes as [`Bool`](Self::Bool), an integer as
/// [`Int`](Self::Int), a number with a fraction or exponent as
/// [`Float`](Self::Float), a string as [`Expression`](Self::Expression),
/// and a present `null` as [`Null`](Self::Null). A list, a map, or an
/// integer above `i64::MAX` that fits `u64` is a decode error; a larger
/// integer, or one below `i64::MIN`, arrives from JSON number parsing as a
/// float and decodes as [`Float`](Self::Float).
///
/// A scalar of any type decodes, and so does a present `null`, so that a
/// check that knows the field's target type can report a scalar that does
/// not fit it, or the `null`, at the field's path; template validation
/// does not check an expression field's value. A string is never read as a
/// scalar: `"true"` is the expression `true`.
///
/// serde decodes a present `null` as `None` for a plain `Option` field, so
/// an optional expression field needs a `deserialize_with` that keeps it as
/// `Some(Null)`; `enableIf` uses one.
#[derive(Debug, Clone)]
pub enum ExprField {
    /// A boolean scalar, used as written.
    Bool(bool),
    /// An integer scalar, used as written (widened for a `float` target).
    Int(i64),
    /// A float scalar, used as written.
    Float(f64),
    /// A string: the source of one expression, without `{{ }}`.
    Expression(String),
    /// A present `null`, which §7.6 does not permit. An absent field is
    /// `None` in the `Option` that holds an `ExprField`, never this.
    Null,
}

/// Floats compare by bit pattern, which is reflexive, as `Eq` requires. A
/// decoded value is never NaN (JSON has none, and YAML's `.nan` does not
/// decode to a number); the one difference from `f64` equality a template
/// can show is that `-0.0` and `0.0` are unequal, as they are written
/// differently.
impl PartialEq for ExprField {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::Expression(a), Self::Expression(b)) => a == b,
            (Self::Null, Self::Null) => true,
            _ => false,
        }
    }
}

impl Eq for ExprField {}

impl ExprField {
    /// The boolean scalar, or `None` for any other value, an expression
    /// included (even a constant one such as `"true"`, which is evaluated
    /// like any other).
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

impl ExprField {
    /// Decode a YAML/JSON value. `field`, when given, names the field in a
    /// decode error, as well as the path the error carries.
    fn from_json(value: serde_json::Value, field: Option<&str>) -> Result<Self, String> {
        match value {
            serde_json::Value::Bool(b) => Ok(Self::Bool(b)),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Ok(Self::Int(i))
                } else if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                    Ok(Self::Float(f))
                } else {
                    // A `u64` above `i64::MAX`. (An integer outside both
                    // reaches here as a JSON float, which YAML's and
                    // serde_json's number parsing produce for it.)
                    let prefix = field.map(|f| format!("{f}: ")).unwrap_or_default();
                    Err(format!(
                        "{prefix}the integer {n} is out of range for an expression field \
                         (Template Schemas §7.6)"
                    ))
                }
            }
            serde_json::Value::String(s) => Ok(Self::Expression(s)),
            serde_json::Value::Null => Ok(Self::Null),
            _ => Err(match field {
                Some(f) => format!(
                    "{f} must be a boolean, integer, float, or string (an expression field, \
                     Template Schemas §7.6)"
                ),
                None => "an expression field must be a boolean, integer, float, or string \
                         (Template Schemas §7.6)"
                    .to_string(),
            }),
        }
    }
}

impl<'de> Deserialize<'de> for ExprField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Self::from_json(value, None).map_err(serde::de::Error::custom)
    }
}

/// `deserialize_with` for an optional `enableIf` (§3.2 item 3.2, §4 item 6):
/// a present `null` becomes `Some(ExprField::Null)` rather than `None`, so
/// that the key is seen as present and its `null` can be reported at the
/// field's path (§7.6). Pair it
/// with `#[serde(default)]`, which gives `None` when the key is absent. A
/// value of another kind is a decode error that names `enableIf`.
pub(crate) fn deserialize_enable_if<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ExprField>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    ExprField::from_json(value, Some("enableIf"))
        .map(Some)
        .map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expr(s: &str) -> ExprField {
        ExprField::Expression(s.to_string())
    }

    #[test]
    fn decode_forms() {
        let d = |s: &str| serde_json::from_str::<ExprField>(s);
        assert_eq!(d("true").expect("bool"), ExprField::Bool(true));
        assert_eq!(d("3").expect("int"), ExprField::Int(3));
        assert_eq!(d("3.0").expect("float"), ExprField::Float(3.0));
        assert_eq!(d("\"true\"").expect("string"), expr("true"));
        // A string is kept as written; the parser trims it.
        assert_eq!(d("\" true \"").expect("string"), expr(" true "));
        assert_eq!(d("null").expect("null"), ExprField::Null);
        assert_eq!(
            d("[true]").expect_err("list").to_string(),
            "an expression field must be a boolean, integer, float, or string (Template Schemas \
             §7.6)"
        );
        assert_eq!(
            d("18446744073709551615").expect_err("u64").to_string(),
            "the integer 18446744073709551615 is out of range for an expression field (Template \
             Schemas §7.6)"
        );
        // Beyond u64 (or below i64), JSON number parsing gives a float.
        assert_eq!(
            d("-9223372036854775809").expect("float"),
            ExprField::Float(-9223372036854775809.0)
        );
        // `deserialize_enable_if` names the field and keeps a present null.
        let e = |s: &str| {
            deserialize_enable_if(&mut serde_json::Deserializer::from_str(s))
                .map_err(|e| e.to_string())
        };
        assert_eq!(e("null"), Ok(Some(ExprField::Null)));
        assert_eq!(e("false"), Ok(Some(ExprField::Bool(false))));
        assert_eq!(
            e("{}"),
            Err(
                "enableIf must be a boolean, integer, float, or string (an expression field, \
                 Template Schemas §7.6)"
                    .to_string()
            )
        );
        assert_eq!(
            e("18446744073709551615"),
            Err(
                "enableIf: the integer 18446744073709551615 is out of range for an expression \
                 field (Template Schemas §7.6)"
                    .to_string()
            )
        );
        assert_ne!(ExprField::Float(0.0), ExprField::Float(-0.0));
        assert_eq!(ExprField::Float(1.5), ExprField::Float(1.5));
        assert_ne!(ExprField::Int(1), ExprField::Float(1.0));
        assert_eq!(ExprField::Int(2), ExprField::Int(2));
        assert_ne!(ExprField::Int(1), ExprField::Int(2));
        assert_eq!(expr("ab"), expr("ab"));
        assert_ne!(expr("ab"), expr("ba"));
        assert_eq!(ExprField::Bool(true), ExprField::Bool(true));
        assert_ne!(ExprField::Bool(true), ExprField::Bool(false));
    }

    #[test]
    fn as_bool_reads_only_a_boolean_scalar() {
        assert_eq!(ExprField::Bool(true).as_bool(), Some(true));
        assert_eq!(ExprField::Bool(false).as_bool(), Some(false));
        // A constant expression is evaluated like any other, not read.
        assert_eq!(expr("true").as_bool(), None);
        assert_eq!(ExprField::Int(1).as_bool(), None);
        assert_eq!(ExprField::Null.as_bool(), None);
    }
}
