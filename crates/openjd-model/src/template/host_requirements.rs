// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Host requirements per spec §3.3.

use crate::format_string::FormatString;
use serde::Deserialize;

/// §3.3 HostRequirements
///
/// In a document that lists `ENV_PARAMS`, an empty object, or empty
/// `amounts` and `attributes` lists, is valid and means no requirements
/// (§3.3 constraint 1 does not apply), and a requirement that resolves to
/// nothing at job creation is discarded (§3.3).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostRequirements {
    /// The amount requirements (§3.3.1), as written.
    pub amounts: Option<Vec<AmountRequirement>>,
    /// The attribute requirements (§3.3.2), as written.
    pub attributes: Option<Vec<AttributeRequirement>>,
}

/// §3.3.1 AmountRequirement
///
/// `name` is `@fmtstring`: a name containing expressions is resolved, and
/// its §3.3.1.1 constraints checked, at job creation.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AmountRequirement {
    /// The amount capability name (§3.3.1.1).
    pub name: FormatString,
    /// The minimum amount; a format string only with `FEATURE_BUNDLE_1`.
    #[serde(
        default,
        deserialize_with = "super::numeric_format_string::deserialize_option"
    )]
    pub min: Option<FormatString>,
    /// The maximum amount; a format string only with `FEATURE_BUNDLE_1`.
    #[serde(
        default,
        deserialize_with = "super::numeric_format_string::deserialize_option"
    )]
    pub max: Option<FormatString>,
}

impl AmountRequirement {
    /// Whether this amount is nullable as written: it has a bound, and
    /// every bound it has is a format string with expressions, which may
    /// resolve to `null` and be omitted (§3.3), so job creation may discard
    /// the amount. It is judged from the text alone. A literal bound never
    /// resolves to `null`, so an amount with one is always kept. Only a
    /// document that lists `ENV_PARAMS` discards requirements (§3.3), so
    /// the answer means nothing in any other. Conservative: `true` also
    /// for an expression that can never be `null`, such as `{{ 2 }}`.
    pub(crate) fn is_nullable(&self) -> bool {
        let bounds: Vec<&FormatString> = self.min.iter().chain(&self.max).collect();
        !bounds.is_empty() && bounds.iter().all(|b| !b.is_literal())
    }
}

/// §3.3.2 AttributeRequirement
///
/// `name` is `@fmtstring`: a name containing expressions is resolved, and
/// its §3.3.2.1 constraints checked, at job creation.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttributeRequirement {
    /// The attribute capability name (§3.3.2.1).
    pub name: FormatString,
    /// The values of which a host must have at least one.
    pub any_of: Option<AttributeValues>,
    /// The values a host must have all of.
    pub all_of: Option<AttributeValues>,
}

impl AttributeRequirement {
    /// Whether this attribute is nullable as written: it has `anyOf` or
    /// `allOf`, and each it has is written as one expression, which may
    /// resolve to `null` and be omitted (§3.3 item 2), so job creation may
    /// discard the attribute. It is judged from the text alone. A list is
    /// never omitted (one that resolves to no values is an error), so an
    /// attribute with one is always kept. As for
    /// [`AmountRequirement::is_nullable`], only a document that lists
    /// `ENV_PARAMS` discards requirements (§3.3 item 2), and `true` is
    /// conservative.
    pub(crate) fn is_nullable(&self) -> bool {
        let fields: Vec<&AttributeValues> = self.any_of.iter().chain(&self.all_of).collect();
        !fields.is_empty()
            && fields
                .iter()
                .all(|f| matches!(f, AttributeValues::Expression(_)))
    }
}

/// The value of an attribute requirement's `anyOf` or `allOf` (§3.3.2).
#[derive(Debug, Clone)]
pub enum AttributeValues {
    /// A list of format strings, each an `<AttributeCapabilityValue>`. A
    /// whole-field expression item resolves with the target type
    /// `string? | list[string]` (Expression Language §1.3.2): `null` skips
    /// it and a list flattens inline.
    List(Vec<FormatString>),
    /// A `<ListExpressionString>`, written as a string in place of the
    /// list: valid only in a document that lists `ENV_PARAMS`, and only
    /// when it is exactly one `{{ }}` expression with no surrounding text,
    /// which template validation checks. It resolves with the target type
    /// `list[string]?`: `null` omits the field.
    Expression(FormatString),
}

impl AttributeValues {
    /// The format strings of the list form; `None` for the expression form.
    pub(crate) fn as_list(&self) -> Option<&[FormatString]> {
        match self {
            Self::List(items) => Some(items),
            Self::Expression(_) => None,
        }
    }

    /// Whether the value is known without resolving anything: a list
    /// whose items are all literals. The expression form never is.
    pub(crate) fn is_literal(&self) -> bool {
        self.as_list()
            .is_some_and(|items| items.iter().all(FormatString::is_literal))
    }
}

impl<'de> Deserialize<'de> for AttributeValues {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // A visitor rather than a buffered `serde_json::Value`, so a list
        // item's error keeps its index in the decode error's location
        // (`anyOf[0]: invalid type: ...`).
        struct ValuesVisitor;

        const EXPECTED: &str =
            "a list of values, or (with ENV_PARAMS) a string holding one {{ }} expression";

        impl<'de> serde::de::Visitor<'de> for ValuesVisitor {
            type Value = AttributeValues;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(EXPECTED)
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                seq: A,
            ) -> Result<Self::Value, A::Error> {
                Vec::<FormatString>::deserialize(serde::de::value::SeqAccessDeserializer::new(seq))
                    .map(AttributeValues::List)
            }

            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Self::Value, E> {
                FormatString::new(s)
                    .map(AttributeValues::Expression)
                    .map_err(E::custom)
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(E::custom(format!(
                    "invalid type: null, expected {EXPECTED}"
                )))
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                self.visit_unit()
            }
        }

        deserializer.deserialize_any(ValuesVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `null` `anyOf` or `allOf`, deserialized as `AttributeValues`
    /// itself, is a decode error naming the accepted forms. (Through an
    /// `Option` field, `null` is `None`.)
    #[test]
    fn a_null_attribute_values_is_a_decode_error() {
        let err = serde_json::from_value::<AttributeValues>(serde_json::Value::Null).unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid type: null, expected a list of values, or (with ENV_PARAMS) a string \
             holding one {{ }} expression"
        );
    }

    #[test]
    fn is_nullable_follows_the_written_form() {
        let amount = |json| serde_json::from_value::<AmountRequirement>(json).unwrap();
        let amounts = [
            amount(serde_json::json!({"name": "amount.a", "min": "1"})),
            amount(serde_json::json!({"name": "amount.b", "min": "{{ None }}"})),
            amount(serde_json::json!({"name": "amount.c", "min": "1", "max": "{{ None }}"})),
            amount(
                serde_json::json!({"name": "amount.d", "min": "{{ None }}", "max": "{{ None }}"}),
            ),
            amount(serde_json::json!({"name": "amount.e"})),
        ];
        assert_eq!(
            amounts.map(|a| a.is_nullable()),
            [false, true, false, true, false]
        );
        let attr = |json| serde_json::from_value::<AttributeRequirement>(json).unwrap();
        let attrs = [
            attr(serde_json::json!({"name": "attr.a", "anyOf": ["x"]})),
            attr(serde_json::json!({"name": "attr.b", "anyOf": "{{ None }}"})),
            attr(serde_json::json!({"name": "attr.c", "anyOf": "{{ None }}", "allOf": ["y"]})),
            attr(
                serde_json::json!({"name": "attr.d", "anyOf": "{{ None }}", "allOf": "{{ None }}"}),
            ),
            attr(serde_json::json!({"name": "attr.e"})),
        ];
        assert_eq!(
            attrs.map(|a| a.is_nullable()),
            [false, true, false, true, false]
        );
    }
}
