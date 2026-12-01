// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Deserialization of a field whose schema is a number or a numeric format
//! string, held as a [`FormatString`].
//!
//! These fields are an action `timeout` (Template Schemas §5, and a
//! SimpleAction's in §8), `notifyPeriodInSeconds` (§5.3.2), and an amount
//! requirement's `min` and `max` (§3.3.1) on the template types, and
//! `timeout` and `notifyPeriodInSeconds` on the instantiated job types,
//! whose amounts hold resolved `f64` values. [`FormatString`]'s own
//! `Deserialize` takes only a string, because every other format-string
//! field is a string (§7.3). Here a string is the format string, and a JSON
//! or YAML number or boolean becomes its text as Rust's `Display` renders it
//! (`2.50` becomes `2.5`, `30.0` becomes `30`), so that the field's numeric
//! validation reports a value that is not a number with a located message.

use crate::format_string::FormatString;
use serde::de::{self, Deserializer, Visitor};
use std::fmt;

/// A number or a format string, as [`FormatString`].
struct NumberOrFormatString(FormatString);

impl<'de> serde::Deserialize<'de> for NumberOrFormatString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScalarVisitor;
        impl Visitor<'_> for ScalarVisitor {
            type Value = FormatString;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "a string or number")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<FormatString, E> {
                FormatString::new(v).map_err(de::Error::custom)
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<FormatString, E> {
                self.visit_str(&v.to_string())
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<FormatString, E> {
                self.visit_str(&v.to_string())
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<FormatString, E> {
                self.visit_str(&v.to_string())
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<FormatString, E> {
                self.visit_str(&v.to_string())
            }
        }
        deserializer
            .deserialize_any(ScalarVisitor)
            .map(NumberOrFormatString)
    }
}

/// Deserializes a number or a format string. Hand-written deserializers
/// call it on a `serde_json::Value`.
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<FormatString, D::Error> {
    <NumberOrFormatString as serde::Deserialize>::deserialize(deserializer).map(|n| n.0)
}

/// Deserializes an optional number or format string, for a field declared
/// `#[serde(default, deserialize_with = "...")]`. A `null` is `None`.
pub(crate) fn deserialize_option<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<FormatString>, D::Error> {
    <Option<NumberOrFormatString> as serde::Deserialize>::deserialize(deserializer)
        .map(|o| o.map(|n| n.0))
}
