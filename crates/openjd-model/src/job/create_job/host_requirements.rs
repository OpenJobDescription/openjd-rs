// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Host requirements at job creation (Template Schemas §3.3).
//!
//! [`resolve_host_requirements`] resolves one `hostRequirements` object and
//! re-checks, on the resolved values, the §3.3.1 / §3.3.2 constraints that
//! template validation could not apply to format strings. It serves a
//! Step's own requirements and, from a document that lists `ENV_PARAMS`,
//! an Environment's (§4 item 5), which differ only in where their errors
//! are reported ([`Site`]).
//!
//! [`combine_step_host_requirements`] is the last stage of §7.4.1 Job
//! creation (step 8): it resolves the requirements of each Environment
//! whose document lists `ENV_PARAMS`, attached or a `jobEnvironments`
//! entry's, under its own document's profile, once
//! for each distinct set of values among the Steps whose
//! Sessions enter it, and combines them with each Step's own into the
//! Step's combined host requirements (§3.3.3), which replace
//! `job::Step::host_requirements`. It also checks, only for their errors, a
//! superseded Environment's requirements and those no Step resolves (§4
//! items 5 and 7).

use openjd_expr::path_mapping::PathFormat;
use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::ExprValue;

use crate::error::{
    path_field, path_index, path_to_string, ModelError, PathElement, ValidationErrors,
};
use crate::job;
use crate::template;
use crate::template::validate_v2023_09::helpers::{
    check_capability_name, is_single_valued_attribute as is_single_valued, name_list,
    single_value_element_count, steps_phrase, ByValues, CapabilityKind,
};
use crate::types::ValidationContext;

use super::env_params::with_note;
use super::ranges;

/// Where one `hostRequirements` object being resolved is, which decides
/// how its errors are reported.
pub(super) struct Site {
    /// The path of the `hostRequirements` object.
    path: Vec<PathElement>,
    /// What the requirements belong to, for messages that name it:
    /// `Step 'A'` or `Environment 'E'`.
    owner: String,
    /// `None` for a Step's own requirements, whose errors keep their base
    /// forms ([`Site::err`]). `Some` for an Environment's, resolved for some
    /// Steps: the note naming them, appended to each error.
    resolved_for: Option<String>,
    /// For a Step's own requirements, the model of a rule broken once they
    /// resolve and the prefix of its paths: `JobTemplate` and none without
    /// an attachment, `Submission` and `JobTemplate` with one
    /// ([`Submission::job_path`](super::Submission::job_path)). `path` and
    /// the messages of the other errors stay relative to the Job Template.
    /// Not read for an Environment's, whose errors join the submission's.
    step_model: (&'static str, Vec<PathElement>),
}

impl Site {
    /// The own `hostRequirements` of Step `step_name`, at `step_index`, in
    /// a submission whose errors are for `model`, with paths into the Job
    /// Template starting with `job_path`.
    pub(super) fn step(
        step_index: usize,
        step_name: &str,
        model: &'static str,
        job_path: &[PathElement],
    ) -> Self {
        Self {
            path: vec![
                PathElement::Field("steps".to_string()),
                PathElement::Index(step_index),
                PathElement::Field("hostRequirements".to_string()),
            ],
            owner: format!("Step '{step_name}'"),
            resolved_for: None,
            step_model: (model, job_path.to_vec()),
        }
    }

    /// The `hostRequirements` of Environment `env_name` at `path`
    /// (`jobEnvironments[k] -> hostRequirements`, or an attachment's,
    /// starting with its document), resolved for the Steps named in
    /// `resolved_for`.
    fn environment(path: Vec<PathElement>, env_name: &str, resolved_for: String) -> Self {
        Self {
            path,
            owner: format!("Environment '{env_name}'"),
            resolved_for: Some(resolved_for),
            step_model: ("Submission", Vec::new()),
        }
    }

    /// The path of `field[index]` in the object.
    fn item(&self, field: &str, index: usize) -> Vec<PathElement> {
        path_index(&path_field(&self.path, field), index)
    }

    /// `errors` as the result of one check.
    fn finish(&self, mut errors: ValidationErrors) -> Result<(), ModelError> {
        let Some(note) = &self.resolved_for else {
            let (model, prefix) = &self.step_model;
            for e in &mut errors.errors {
                e.path.splice(0..0, prefix.iter().cloned());
            }
            return errors.into_result(model);
        };
        for e in &mut errors.errors {
            e.message = with_note(&e.message, note);
        }
        errors.into_result("Submission")
    }

    /// The error for `failure` at `path`. A Step's own keeps its base form:
    /// a violation is a `DecodeValidation` error naming the path, and a
    /// resolution failure is returned as it is, with the path added to the
    /// message of an `anyOf` or `allOf` expression's failure, which does not
    /// name its field. An Environment's is an error of the submission at `path`.
    fn err(&self, path: &[PathElement], failure: Failure) -> ModelError {
        if self.resolved_for.is_none() {
            return match failure {
                Failure::Violation(message) => {
                    ModelError::DecodeValidation(format!("{}: {message}", path_to_string(path)))
                }
                Failure::ValuesResolution(mut e) => {
                    if let ModelError::FormatStringError { message, .. } = &mut e {
                        *message = format!("{}: {message}", path_to_string(path));
                    }
                    e
                }
                Failure::Resolution(e) => e,
            };
        }
        let message = match failure {
            Failure::Violation(message) => format!("{message}."),
            Failure::Resolution(e) | Failure::ValuesResolution(e) => e.to_string(),
        };
        let mut errors = ValidationErrors::default();
        errors.add(path, message);
        self.finish(errors)
            .expect_err("one error was added, so the result is an error")
    }
}

/// What failed at a path, for [`Site::err`].
enum Failure {
    /// A rule violated after resolution, as a sentence without its period.
    Violation(String),
    /// A resolution failure whose message names the field.
    Resolution(ModelError),
    /// A resolution failure of an attribute's `anyOf` or `allOf` written
    /// as one expression, whose message does not name the field.
    ValuesResolution(ModelError),
}

/// One requirement that resolved to nothing and was discarded
/// (`ENV_PARAMS`, §3.3): its kind and resolved name.
pub(super) type Discarded = (CapabilityKind, String);

/// The requirements of an Environment discarded for a Step.
type Discards = Vec<crate::job::DiscardedHostRequirement>;

/// One `hostRequirements` object, resolved.
pub(super) struct Resolved {
    /// The requirements left. `None` when the document lists `ENV_PARAMS`
    /// and none are left, which means no requirements (§3.3 item 4).
    pub(super) requirements: Option<job::HostRequirements>,
    /// The requirements discarded, in written order, amounts first.
    pub(super) discarded: Vec<Discarded>,
}

/// Template Schemas §3.3.2: an attribute's `anyOf` or `allOf` holds at
/// most 50 values.
const MAX_ATTRIBUTE_VALUES: usize = 50;

/// Resolve one `hostRequirements` object with `symtab` and check the
/// resolved values (§3.3, §3.3.1, §3.3.2), reporting at `site`.
///
/// `env_params` says the document lists `ENV_PARAMS`. Then an amount whose
/// `min` and `max` both resolve to `null`, and an attribute whose `anyOf`
/// and `allOf` written as one expression both resolve to `null`, are
/// discarded rather than errors, the uniqueness of names applies to the
/// requirements left, and empty lists become `None` (§3.3). Without it
/// the result keeps the base form: an amount with no bound left is an
/// error, and nothing is discarded.
pub(super) fn resolve_host_requirements(
    hr: &template::HostRequirements,
    symtab: &SymbolTable,
    ctx: &ValidationContext,
    site: &Site,
    budgets: super::EvalBudgets,
    env_params: bool,
) -> Result<Resolved, ModelError> {
    let mut discarded = Vec::new();
    let amounts = hr
        .amounts
        .as_ref()
        .map(|amts| {
            let standard = crate::capabilities::standard_amount_capability_names(
                ctx.profile.revision(),
                ctx.profile.extensions(),
            )
            .map_err(|e| site.err(&site.path, Failure::Resolution(e)))?;
            let names = amts
                .iter()
                .enumerate()
                .map(|(amount_index, a)| {
                    resolve_capability_name(
                        &a.name,
                        CapabilityKind::Amount,
                        standard,
                        symtab,
                        budgets,
                        site,
                        amount_index,
                    )
                })
                .collect::<Result<Vec<_>, ModelError>>()?;
            // Without ENV_PARAMS nothing is discarded, and the names are
            // compared before any other check of the resolved values.
            if !env_params {
                check_resolved_names_unique(
                    names.iter().map(String::as_str).enumerate(),
                    CapabilityKind::Amount,
                    site,
                )?;
            }
            let mut kept = Vec::with_capacity(amts.len());
            for (amount_index, (a, name)) in amts.iter().zip(names).enumerate() {
                let amount_path = site.item("amounts", amount_index);
                let bound = |field: &str, fs: &Option<openjd_expr::FormatString>| {
                    fs.as_ref()
                        .map(|fs| {
                            ranges::resolve_to_f64(
                                fs,
                                symtab,
                                &format!("hostRequirements amount {field}"),
                                budgets,
                            )
                            .map_err(|e| {
                                site.err(&path_field(&amount_path, field), Failure::Resolution(e))
                            })
                        })
                        .transpose()
                        .map(Option::flatten)
                };
                let min = bound("min", &a.min)?;
                let max = bound("max", &a.max)?;
                if env_params && min.is_none() && max.is_none() {
                    discarded.push((CapabilityKind::Amount, name));
                    continue;
                }
                check_resolved_amount_bounds(min, max, site, amount_index)?;
                kept.push((amount_index, job::AmountRequirement { name, min, max }));
            }
            if env_params {
                check_resolved_names_unique(
                    kept.iter().map(|(i, a)| (*i, a.name.as_str())),
                    CapabilityKind::Amount,
                    site,
                )?;
            }
            Ok::<_, ModelError>(kept.into_iter().map(|(_, a)| a).collect::<Vec<_>>())
        })
        .transpose()?;

    let attributes = hr
        .attributes
        .as_ref()
        .map(|attrs| {
            let standard = crate::capabilities::standard_attribute_capabilities(
                ctx.profile.revision(),
                ctx.profile.extensions(),
            )
            .map_err(|e| site.err(&site.path, Failure::Resolution(e)))?;
            let standard_names: Vec<&str> = standard.iter().map(|(name, _)| *name).collect();
            let names = attrs
                .iter()
                .enumerate()
                .map(|(attr_index, a)| {
                    resolve_capability_name(
                        &a.name,
                        CapabilityKind::Attribute,
                        &standard_names,
                        symtab,
                        budgets,
                        site,
                        attr_index,
                    )
                })
                .collect::<Result<Vec<_>, ModelError>>()?;
            // Without ENV_PARAMS nothing is discarded, and the names are
            // compared before any other check of the resolved values.
            if !env_params {
                check_resolved_names_unique(
                    names.iter().map(String::as_str).enumerate(),
                    CapabilityKind::Attribute,
                    site,
                )?;
            }
            let mut kept = Vec::with_capacity(attrs.len());
            for (attr_index, (a, name)) in attrs.iter().zip(names).enumerate() {
                let attr_path = site.item("attributes", attr_index);
                let resolve = |field: &str, vals: &Option<template::AttributeValues>| {
                    let field_path = path_field(&attr_path, field);
                    let Some(vals) = vals else { return Ok(None) };
                    // A list item's failure names its field already; an
                    // expression's does not.
                    let failure = match vals {
                        template::AttributeValues::List(_) => Failure::Resolution,
                        template::AttributeValues::Expression(_) => Failure::ValuesResolution,
                    };
                    match resolve_attribute_values(vals, symtab, budgets)
                        .map_err(|e| site.err(&field_path, failure(e)))?
                    {
                        AttributeValuesResolved::Omitted => Ok(None),
                        AttributeValuesResolved::Values(values) => Ok(Some(values)),
                        AttributeValuesResolved::TooMany => Err(site.err(
                            &field_path,
                            Failure::Violation(
                                attribute_count_violation(
                                    &name,
                                    &site.owner,
                                    field,
                                    ValueCount::AtLeast(MAX_ATTRIBUTE_VALUES + 1),
                                    is_expression(vals),
                                    env_params,
                                    false,
                                )
                                .expect("more than the maximum violates the maximum"),
                            ),
                        )),
                    }
                };
                let any_of = resolve("anyOf", &a.any_of)?;
                let all_of = resolve("allOf", &a.all_of)?;
                // Only the expression form resolves to `null`, which needs
                // ENV_PARAMS; an attribute left with neither is discarded.
                // Without it (a template edited in code), it keeps the base
                // rule that one of the two is present.
                if any_of.is_none() && all_of.is_none() {
                    if !env_params {
                        return Err(site.err(
                            &attr_path,
                            Failure::Violation(
                                "must have at least one of anyOf or allOf after resolution."
                                    .to_string(),
                            ),
                        ));
                    }
                    discarded.push((CapabilityKind::Attribute, name));
                    continue;
                }
                let is_single_valued = is_single_valued(&name);
                for (field, values, written) in
                    [("anyOf", &any_of, &a.any_of), ("allOf", &all_of, &a.all_of)]
                {
                    if let (Some(values), Some(written)) = (values, written) {
                        let field_path = path_field(&attr_path, field);
                        // Decode checks these counts on the template's
                        // element list, but a whole-field expression
                        // flattens a list inline (Expression Language
                        // §1.3.2), and the expression form is a list of
                        // any length, so the resolved count is unrelated
                        // to the count decode saw. Re-apply the rules on
                        // the resolved list.
                        if let Some(message) = attribute_count_violation(
                            &name,
                            &site.owner,
                            field,
                            ValueCount::Exactly(values.len()),
                            is_expression(written),
                            env_params,
                            is_single_valued,
                        ) {
                            return Err(site.err(&field_path, Failure::Violation(message)));
                        }
                        check_resolved_attribute_values(
                            &name,
                            field,
                            values,
                            is_expression(written),
                            standard,
                            site,
                            attr_index,
                        )?;
                    }
                }
                kept.push((
                    attr_index,
                    job::AttributeRequirement {
                        name,
                        any_of,
                        all_of,
                    },
                ));
            }
            if env_params {
                check_resolved_names_unique(
                    kept.iter().map(|(i, a)| (*i, a.name.as_str())),
                    CapabilityKind::Attribute,
                    site,
                )?;
            }
            Ok::<_, ModelError>(kept.into_iter().map(|(_, a)| a).collect::<Vec<_>>())
        })
        .transpose()?;

    // §3.3 item 4: when the requirements' document lists ENV_PARAMS, what is
    // left of an empty list, or of an object with no requirements, is no
    // requirements.
    let amounts = amounts.filter(|a| !env_params || !a.is_empty());
    let attributes = attributes.filter(|a| !env_params || !a.is_empty());
    let requirements = (!env_params || amounts.is_some() || attributes.is_some()).then_some(
        job::HostRequirements {
            amounts,
            attributes,
        },
    );
    Ok(Resolved {
        requirements,
        discarded,
    })
}

/// Resolve a `hostRequirements` capability name and check the §3.3.1.1 /
/// §3.3.2.1 constraints on the resolved value.
///
/// `name` is `@fmtstring`, and template validation can only check a name
/// whose value it knows: a literal, or one that is fully static. Job
/// creation resolves every name, so the checks run here on the resolved
/// value, through the same [`check_capability_name`] template validation
/// uses, so a violation reads the same way whichever stage caught it.
fn resolve_capability_name(
    name: &openjd_expr::FormatString,
    kind: CapabilityKind,
    standard: &[&str],
    symtab: &SymbolTable,
    budgets: super::EvalBudgets,
    site: &Site,
    index: usize,
) -> Result<String, ModelError> {
    let path = site.item(kind.field(), index);
    // Required string field: a single whole-field expression resolves with
    // target type `string` (Expression Language §1.3.2).
    let resolved = name
        .resolve_with(
            symtab,
            &budgets
                .fs_options()
                .with_target_type(&openjd_expr::ExprType::STRING),
        )
        .map(|v| match v {
            ExprValue::String(s) => s,
            other => other.to_display_string(),
        })
        .map_err(|e| ModelError::FormatStringError {
            message: format!("hostRequirements {} name: {e}", kind.noun()),
            input: Some(name.raw().to_string()),
            start: None,
            end: None,
            source: Some(e),
        })
        .map_err(|e| site.err(&path_field(&path, "name"), Failure::Resolution(e)))?;
    let mut errors = ValidationErrors::default();
    check_capability_name(&resolved, kind, standard, &path, &mut errors);
    site.finish(errors)?;
    Ok(resolved)
}

/// Check the §3.3 constraint that no two amounts, and no two attributes,
/// have the same name after the name format strings have been resolved,
/// among `names`, each with its index in the template's list: with
/// `ENV_PARAMS`, those left after discarding (§3.3).
///
/// Decode compares literal names only, since a name containing expressions
/// is unknown there. Two different templates names can resolve to the same
/// capability, so the resolved names are compared here, case-insensitively
/// as §3.3.1.1 / §3.3.2.1 require. The rule applies to one source's
/// requirements, not to a Step's combined set (§3.3.3).
fn check_resolved_names_unique<'n>(
    names: impl IntoIterator<Item = (usize, &'n str)>,
    kind: CapabilityKind,
    site: &Site,
) -> Result<(), ModelError> {
    let mut seen = std::collections::HashSet::new();
    let mut errors = ValidationErrors::default();
    for (index, name) in names {
        if !seen.insert(name.to_lowercase()) {
            errors.add(
                &site.item(kind.field(), index),
                format!("duplicate {} name '{name}'.", kind.noun()),
            );
        }
    }
    site.finish(errors)
}

/// Re-check the `amounts[].min` / `amounts[].max` bounds (§3.3.1) on resolved
/// values.
///
/// Under FEATURE_BUNDLE_1 both fields may be format strings, so the bounds
/// cannot be applied at decode — `validate_v2023_09::structure`'s
/// `parse_literal_amount` returns `None` for a non-literal for exactly that
/// reason, which skips all three checks. Job creation resolves the values, so
/// the deferred checks resume here.
///
/// `min` is `<nonnegativefloat>` and `max` is `<positivefloat>`, so `0` is
/// legal for one and not the other. Paths and wording match the decode-time
/// checks, so a violation reads the same way whichever path caught it.
fn check_resolved_amount_bounds(
    min: Option<f64>,
    max: Option<f64>,
    site: &Site,
    amount_index: usize,
) -> Result<(), ModelError> {
    let amount_path = site.item("amounts", amount_index);
    let mut errors = ValidationErrors::default();
    // Decode enforces "at least one of min or max" on field *presence*,
    // but a whole-field expression resolving to null under the `float?`
    // target means "bound unset" — so a present field can still resolve
    // away. When the requirements' document lists ENV_PARAMS such an amount
    // is discarded before this check (§3.3). Without it, the rule is
    // re-applied on the resolved values; otherwise the job would carry a boundless amount requirement that
    // matches every worker. The "after resolution" suffix distinguishes this from the
    // decode-time message: the author *did* provide the field.
    if min.is_none() && max.is_none() {
        errors.add(
            &amount_path,
            "must have at least one of min or max after resolution.",
        );
    }
    if let Some(min) = min {
        if min < 0.0 {
            errors.add(&path_field(&amount_path, "min"), "must be non-negative.");
        }
    }
    if let Some(max) = max {
        if max <= 0.0 {
            errors.add(&path_field(&amount_path, "max"), "must be positive.");
        }
    }
    if let (Some(min), Some(max)) = (min, max) {
        if min > max {
            errors.add(&amount_path, format!("min ({min}) > max ({max})."));
        }
    }
    site.finish(errors)
}

/// Re-check `<AttributeCapabilityValue>` constraints (§3.3.2.2) on resolved
/// `attributes[].anyOf` / `attributes[].allOf` values, which template
/// validation checks only when literal, with its wording, except that the
/// length message names the value. Unlike template validation's, the path
/// carries the failing element's index, also for a standard capability; for
/// a field written as one expression (`expression`, ENV_PARAMS) the error is
/// at the field with a `list element i:` prefix, as template validation
/// reports a static result. Only the first failing list is reported, since the caller stops
/// at the first error.
fn check_resolved_attribute_values(
    capability_name: &str,
    field: &str,
    values: &[String],
    expression: bool,
    standard: &[(&str, &[&str])],
    site: &Site,
    attr_index: usize,
) -> Result<(), ModelError> {
    let mut errors = ValidationErrors::default();
    let field_path = path_field(&site.item("attributes", attr_index), field);
    for (value_index, value) in values.iter().enumerate() {
        if let Err(message) = crate::capabilities::validate_attribute_capability_value(
            capability_name,
            value,
            standard,
        ) {
            if expression {
                errors.add(
                    &field_path,
                    format!("list element {value_index}: {message}"),
                );
            } else {
                errors.add(&path_index(&field_path, value_index), message);
            }
        }
    }
    site.finish(errors)
}

/// How many values an attribute's `anyOf` or `allOf` resolved to, for
/// [`attribute_count_violation`].
#[derive(Clone, Copy)]
enum ValueCount {
    /// Exactly this many. A list form past [`MAX_ATTRIBUTE_VALUES`] is
    /// [`AtLeast`](Self::AtLeast) instead, since it stops resolving there.
    Exactly(usize),
    /// At least this many: a list form that stopped past
    /// [`MAX_ATTRIBUTE_VALUES`] while resolving, or one with an element whose
    /// contribution depends on a value not known.
    AtLeast(usize),
}

/// The §3.3.2 count rules on what attribute `name`'s `field` (`anyOf` or
/// `allOf`, written as one expression when `expression`) of `owner`
/// resolved to, `count` values:
/// the resolved list may not be empty or hold more than
/// [`MAX_ATTRIBUTE_VALUES`] values, and the `allOf` of a single-valued
/// attribute (`single_valued`) may not hold more than one. A rule is
/// reported only when it holds for every list `count` allows. Returns the
/// rule violated, as a sentence without its period.
///
/// `env_params` says the document lists `ENV_PARAMS` (§3.3 item 3): the
/// messages then name the owner and the attribute, and an empty list's
/// says how to have no requirement. Without it the rules keep their base
/// messages, `has no elements after resolution` and `exceeds 50 elements
/// after resolution`. [`resolve_host_requirements`] applies the rules
/// through this function, and so does [`check_partially_resolved`] for a
/// list form whose elements resolve with a value unresolved; an expression
/// form there is checked by template validation's pass 8, whose message
/// [`count_wording`] rewords through this function.
fn attribute_count_violation(
    name: &str,
    owner: &str,
    field: &str,
    count: ValueCount,
    expression: bool,
    env_params: bool,
    single_valued: bool,
) -> Option<String> {
    let (n, exact) = match count {
        ValueCount::Exactly(n) => (n, true),
        ValueCount::AtLeast(n) => (n, false),
    };
    if !env_params {
        if exact && n == 0 {
            return Some("has no elements after resolution".to_string());
        }
        if n > MAX_ATTRIBUTE_VALUES {
            return Some(format!(
                "exceeds {MAX_ATTRIBUTE_VALUES} elements after resolution"
            ));
        }
    }
    if exact && n == 0 {
        let hint = if expression {
            "; an expression that resolves to null omits the field instead"
        } else {
            "; to have no requirement, write the field as one expression that resolves to null"
        };
        return Some(format!(
            "attribute '{name}' of {owner} has no {field} values after resolution. An empty \
             list is not allowed (Template Schemas §3.3.2){hint}"
        ));
    }
    if n > MAX_ATTRIBUTE_VALUES {
        // A list form stops resolving past the maximum, so only an exact
        // count, which only the expression form has there, is stated.
        let count = if exact {
            n.to_string()
        } else {
            format!("more than {MAX_ATTRIBUTE_VALUES}")
        };
        return Some(format!(
            "attribute '{name}' of {owner} has {count} {field} values after resolution, \
             exceeding the maximum of {MAX_ATTRIBUTE_VALUES} (Template Schemas §3.3.2)"
        ));
    }
    if single_valued && field == "allOf" && n > 1 {
        return Some(
            "single-valued attribute cannot have more than 1 element after resolution".to_string(),
        );
    }
    None
}

/// Whether `vals` is written as one expression (`ENV_PARAMS`).
fn is_expression(vals: &template::AttributeValues) -> bool {
    matches!(vals, template::AttributeValues::Expression(_))
}

/// What an attribute's `anyOf` or `allOf` resolved to.
enum AttributeValuesResolved {
    /// The expression form resolved to `null`, which omits the field.
    Omitted,
    /// The resolved values.
    Values(Vec<String>),
    /// The list form resolved to more than [`MAX_ATTRIBUTE_VALUES`]
    /// values. Resolution stopped there, so the count is not known.
    TooMany,
}

/// Resolve an attribute's `anyOf` or `allOf` (§3.3.2) to its values:
/// the list form item by item ([`ranges::resolve_string_list`], so a
/// `null` item is skipped and a list flattens, stopping as soon as the
/// list would hold more than [`MAX_ATTRIBUTE_VALUES`] values), or the
/// expression form (`ENV_PARAMS`) with the target type `list[string]?`,
/// whose `null` result omits the field.
fn resolve_attribute_values(
    vals: &template::AttributeValues,
    symtab: &SymbolTable,
    budgets: super::EvalBudgets,
) -> Result<AttributeValuesResolved, ModelError> {
    let fs = match vals {
        template::AttributeValues::List(items) => {
            return Ok(
                match ranges::resolve_string_list(items, symtab, budgets, MAX_ATTRIBUTE_VALUES)? {
                    Some(values) => AttributeValuesResolved::Values(values),
                    None => AttributeValuesResolved::TooMany,
                },
            );
        }
        template::AttributeValues::Expression(fs) => fs,
    };
    let target = crate::types::fixed_type(openjd_expr::ExprType::union(vec![
        crate::types::fixed_type(openjd_expr::ExprType::list(openjd_expr::ExprType::STRING)),
        openjd_expr::ExprType::NULLTYPE,
    ]));
    let value = fs
        .resolve_with(symtab, &budgets.fs_options().with_target_type(&target))
        .map_err(|e| ModelError::FormatStringError {
            message: e.to_string(),
            input: Some(fs.raw().to_string()),
            start: None,
            end: None,
            source: Some(e),
        })?;
    match value {
        ExprValue::Null => Ok(AttributeValuesResolved::Omitted),
        // The target type makes any other value an error above.
        v => Ok(AttributeValuesResolved::Values(
            v.list_elements()
                .unwrap_or_default()
                .iter()
                .map(ExprValue::to_display_string)
                .collect(),
        )),
    }
}

/// One source of a Step's combined host requirements, for messages.
struct Source {
    /// `<path> -> hostRequirements`, with the Environment's name for an
    /// Environment.
    label: String,
    requirements: job::HostRequirements,
}

/// The note on an error of an Environment's `hostRequirements` resolved
/// once for the Job (Template Schemas §4 item 5).
pub(super) const REQUIREMENTS_FOR_THE_JOB_NOTE: &str = "Resolved once for the Job, since no \
     Step resolved them, with every Env.Param.* and Env.RawParam.* unresolved.";

/// §7.4.1 step 8: give every Step of `job` its combined host requirements
/// (§3.3.3), in place of its own.
///
/// Each Environment of the Job (`sub.candidates`, `envs`) whose document
/// lists `ENV_PARAMS` and that has requirements is resolved once
/// for each distinct set of values among the Steps that `states` says enter
/// it, or for which it is superseded with an `enableIf` that is not
/// `false` ([`resolve_for_group`]), skipping a Step whose values for an
/// entered one were rejected (already reported). Requirements resolved for
/// a superseded one only report their errors (§4 item 7): they are not
/// combined, and their discards are not recorded. Where some of a
/// superseded one's values do not convert, they are `unresolved[T]` and
/// its requirements are checked as at template validation
/// ([`check_partially_resolved`]); where they are resolved for no Step,
/// they are checked once for the Job the same way, with every value
/// unresolved (§4 item 5). A requirement that resolves to nothing is added
/// to each entering Step's `discarded_host_requirements`. A Step's own
/// requirements and its Environments', in Job order, are then
/// [`combine`]d; a Step none of whose Environments has requirements keeps
/// its own. Errors are filed in `staged` under step 8. Without `ENV_PARAMS`
/// in its document an Environment has no `hostRequirements` (§4), so one
/// that a template edited in code carries is not read; with no document
/// listing it every Step keeps its own. See
/// `specs/model/job-creation.md`, "Step 8: combined host requirements".
pub(super) fn combine_step_host_requirements(
    job: &mut job::Job,
    sub: &super::Submission<'_>,
    envs: &super::env_params::Environments<'_>,
    states: &mut [super::env_params::StepState<'_>],
    staged: &mut super::staged::StagedErrors,
) {
    use super::staged::{Stage, NO_SINGLE_INDEX};
    let environments = &sub.candidates;
    // resolved[s][e]: Environment e's requirements for Step s, when Step s
    // enters it, it has requirements, and they resolved.
    let mut resolved: Vec<Vec<Option<job::HostRequirements>>> =
        vec![vec![None; environments.len()]; job.steps.len()];
    for (e, source) in environments.iter().enumerate() {
        // Without ENV_PARAMS in its document an Environment has no
        // `hostRequirements` (§4), so one that a template built or edited in
        // code carries is not read.
        let Some(hr) = source
            .environment
            .host_requirements
            .as_ref()
            .filter(|_| source.lists_env_params)
        else {
            continue;
        };
        let declares = source
            .environment
            .env_parameter_definitions
            .as_ref()
            .is_some_and(|d| !d.is_empty());
        // The Steps, grouped by their values for this Environment (§3.2.2
        // equality), in Step order: those that enter it, and those for
        // which it is superseded and every value converts.
        let mut groups: ByValues<Option<job::EnvironmentParameterValues>, usize> =
            ByValues::default();
        // Those for which it is superseded and some value does not convert.
        let mut partial: ByValues<super::env_params::SupersededValues<'_>, usize> =
            ByValues::default();
        for (s, step) in job.steps.iter().enumerate() {
            if !states[s].enters_job_environment(e) {
                let Some(sv) = states[s].values_for_superseded_environment(e, envs.get(e)) else {
                    continue;
                };
                let key = sv
                    .values
                    .as_ref()
                    .map_or_else(String::new, |v| v.equality_key());
                // The values hold every parameter that converts, so they
                // also say which are unresolved.
                if sv.unresolved.is_empty() {
                    groups.add(key, s, || sv.values);
                } else {
                    partial.add(key, s, || sv);
                }
                continue;
            }
            let values =
                step.environment_parameters_for(&source.document, &source.environment.name);
            // An Environment that declares parameters but has no values for
            // this Step had them rejected (a failed or missing value, or an
            // ambiguous entry), which is already reported; resolving without
            // them would only add an "Undefined variable" error.
            if declares && values.is_none() {
                continue;
            }
            // `None` (no values) keys apart from every table, which is an
            // array.
            let key = values.map_or_else(String::new, |v| v.equality_key());
            groups.add(key, s, || values.cloned());
        }
        let hr_path = path_field(&source.path, "hostRequirements");
        for (values, steps) in groups.groups() {
            let names: Vec<&str> = steps.iter().map(|s| job.steps[*s].name.as_str()).collect();
            match resolve_for_group(sub, source, hr, values.as_ref(), &names) {
                Ok((requirements, discarded)) => {
                    for &s in steps {
                        // A superseded Environment's are not combined.
                        if !states[s].enters_job_environment(e) {
                            continue;
                        }
                        resolved[s][e] = requirements.clone();
                        states[s]
                            .discarded_host_requirements
                            .extend(discarded.iter().cloned());
                    }
                }
                // §7.4.1 step 8, filed under the first Step it was resolved
                // for, at the Environment's place in the Job's order.
                Err(ve) => staged
                    .at(Stage::Step8, steps[0], e)
                    .errors
                    .extend(ve.errors),
            }
        }
        for (sv, steps) in partial.groups() {
            let names: Vec<&str> = steps.iter().map(|s| job.steps[*s].name.as_str()).collect();
            check_partially_resolved(
                sub,
                source,
                hr,
                sv.values.as_ref(),
                &sv.unresolved,
                &hr_path,
                &resolved_for_steps_note(&names),
                staged.at(Stage::Step8, steps[0], e),
            );
        }
        // §4 item 5: resolved for no Step, whatever the reason, so checked
        // once for the Job, after every Step's errors.
        if groups.groups().is_empty() && partial.groups().is_empty() {
            let every: Vec<_> =
                crate::template::validate_v2023_09::format_strings::env_param_names_and_types(
                    source.environment,
                )
                .collect();
            check_partially_resolved(
                sub,
                source,
                hr,
                None,
                &every,
                &hr_path,
                REQUIREMENTS_FOR_THE_JOB_NOTE,
                staged.at(Stage::Step8, NO_SINGLE_INDEX, e),
            );
        }
    }

    for (s, step) in job.steps.iter_mut().enumerate() {
        let mut sources = Vec::new();
        for (e, requirements) in resolved[s].iter_mut().enumerate() {
            if let Some(requirements) = requirements.take() {
                sources.push(environment_source(&environments[e], requirements));
            }
        }
        if sources.is_empty() {
            continue;
        }
        let step_path = path_index(&path_field(&sub.job_path, "steps"), s);
        if let Some(own) = step.host_requirements.take() {
            sources.insert(0, step_source(&step_path, own));
        }
        step.host_requirements = Some(combine(
            &step.name,
            &step_path,
            &sources,
            staged.at(Stage::Step8, s, NO_SINGLE_INDEX),
        ));
    }
}

/// Whether every format string of `hr` reads only values known in
/// `symtab` ([`super::env_params::reads_only`]; a literal reads none), or,
/// when `env`, the Environment's own `Env.*` values, which job creation
/// binds per Step, so
/// that `check_environment_templates` resolves the object before the Job
/// is created as job creation does: whole, so that its errors, and which
/// of them comes first, are job creation's. One with any item that reads a
/// value not known then is left to job creation.
pub(super) fn all_known(hr: &template::HostRequirements, symtab: &SymbolTable, env: bool) -> bool {
    let known = |fs: &openjd_expr::FormatString| {
        let symbols = fs.accessed_symbols();
        if env {
            let others = symbols
                .into_iter()
                .filter(|s| !s.starts_with("Env."))
                .collect();
            super::env_params::symbols_known(&others, symtab)
        } else {
            super::env_params::symbols_known(&symbols, symtab)
        }
    };
    let values_known = |v: &template::AttributeValues| match v {
        template::AttributeValues::List(items) => items.iter().all(known),
        template::AttributeValues::Expression(fs) => known(fs),
    };
    hr.amounts
        .iter()
        .flatten()
        .all(|a| known(&a.name) && a.min.iter().chain(&a.max).all(known))
        && hr.attributes.iter().flatten().all(|a| {
            known(&a.name) && a.any_of.iter().all(values_known) && a.all_of.iter().all(values_known)
        })
}

/// What `check_environment_templates` knows of one Step's relation to one
/// Environment of the Job at §7.4.1 step 8, for
/// [`check_known_combined_host_requirements`].
pub(super) enum KnownUse<'v, 'd> {
    /// The Step certainly enters it, with these values, which are known
    /// when the Environment declares none or they are `Some`.
    Enters(Option<&'v job::EnvironmentParameterValues>),
    /// It is certainly superseded for the Step, and job creation resolves
    /// its requirements for the Step to report their errors, with these
    /// values (§4 item 7).
    Superseded(super::env_params::SupersededValues<'d>),
    /// Job creation may resolve its requirements for the Step, with values
    /// not known before then.
    Maybe,
    /// Job creation certainly does not resolve them for the Step.
    No,
}

/// §7.4.1 step 8 for `check_environment_templates`, before any Job
/// Parameter value is known, by job creation's functions where what they
/// read is known. Each Environment of the Job whose document lists
/// `ENV_PARAMS` and whose `hostRequirements` read only what is known then
/// ([`all_known`] of its TEMPLATE scope, `Job.EnvNames`; an `Env.*` value is
/// bound per Step) has them resolved as job creation resolves them
/// ([`resolve_for_group`]), for the Steps that `use_of(s, c)` says certainly
/// enter it or are certainly superseded with every value known, grouped by
/// their values as at job creation (its error names only those Steps);
/// where no Step can resolve them at job creation, they are checked once
/// for the Job, as job creation checks them, when they read nothing but
/// `Job.EnvNames` and the Environment's own `Env.*` values. A superseded
/// Environment's are only checked (§4 item 7). Then, per Step, its own
/// known requirements, `own[s]`, resolved when its known scope was built,
/// and those of each Environment it certainly enters are [`combine`]d. Each
/// error is filed in `staged` under step 8. More sources can only raise a
/// `min`, lower a `max` or narrow the common values, so each conflict found
/// is one job creation finds too. See `specs/model/job-creation.md`,
/// "check_environment_templates".
pub(super) fn check_known_combined_host_requirements<'v, 'd>(
    sub: &super::Submission<'_>,
    own: &[Option<job::HostRequirements>],
    use_of: impl Fn(usize, usize) -> KnownUse<'v, 'd>,
    staged: &mut super::staged::StagedErrors,
) {
    use super::staged::{Stage, NO_SINGLE_INDEX};
    let steps = &sub.job_template.steps;
    // resolved[s][c]: Environment c's known requirements for Step s, which
    // it enters.
    let mut resolved: Vec<Vec<Option<job::HostRequirements>>> =
        vec![vec![None; sub.candidates.len()]; steps.len()];
    for (c, source) in sub.candidates.iter().enumerate() {
        let Some(hr) = source
            .environment
            .host_requirements
            .as_ref()
            .filter(|_| source.lists_env_params)
        else {
            continue;
        };
        let base = sub.template_scope(source, true);
        let hr_path = path_field(&source.path, "hostRequirements");
        let declares = source
            .environment
            .env_parameter_definitions
            .as_ref()
            .is_some_and(|d| !d.is_empty());
        // The Steps grouped by their values, as job creation groups them
        // (with whether each enters), and whether some Step may resolve
        // them at job creation.
        let mut groups: ByValues<Option<job::EnvironmentParameterValues>, (usize, bool)> =
            ByValues::default();
        let mut any = false;
        let mut known = true;
        for s in 0..steps.len() {
            let (values, enters) = match use_of(s, c) {
                KnownUse::No => continue,
                KnownUse::Maybe => {
                    any = true;
                    continue;
                }
                KnownUse::Enters(values) => {
                    any = true;
                    if declares && values.is_none() {
                        known = false;
                        continue;
                    }
                    (values.cloned(), true)
                }
                KnownUse::Superseded(sv) => {
                    any = true;
                    if !sv.unresolved.is_empty() {
                        known = false;
                        continue;
                    }
                    (sv.values, false)
                }
            };
            let key = values
                .as_ref()
                .map_or_else(String::new, |v| v.equality_key());
            groups.add(key, (s, enters), || values);
        }
        if !any {
            // Resolved for no Step at job creation, so checked once for the
            // Job with every value unresolved (§4 item 5), where it reads
            // only what that check binds.
            if reads_only_bound(hr, base) {
                let every: Vec<_> =
                    crate::template::validate_v2023_09::format_strings::env_param_names_and_types(
                        source.environment,
                    )
                    .collect();
                check_partially_resolved(
                    sub,
                    source,
                    hr,
                    None,
                    &every,
                    &hr_path,
                    REQUIREMENTS_FOR_THE_JOB_NOTE,
                    staged.at(Stage::Step8, NO_SINGLE_INDEX, c),
                );
            }
            continue;
        }
        if !known || !all_known(hr, base, true) {
            continue;
        }
        for (values, group) in groups.groups() {
            let names: Vec<&str> = group.iter().map(|(s, _)| steps[*s].name.as_str()).collect();
            match resolve_for_group(sub, source, hr, values.as_ref(), &names) {
                Ok((requirements, _)) => {
                    for &(s, enters) in group {
                        if enters {
                            resolved[s][c] = requirements.clone();
                        }
                    }
                }
                Err(ve) => staged
                    .at(Stage::Step8, group[0].0, c)
                    .errors
                    .extend(ve.errors),
            }
        }
    }
    for (s, step) in steps.iter().enumerate() {
        let mut sources: Vec<Source> = resolved[s]
            .iter_mut()
            .enumerate()
            .filter_map(|(c, r)| r.take().map(|r| environment_source(&sub.candidates[c], r)))
            .collect();
        if sources.is_empty() {
            continue;
        }
        let step_path = path_index(&path_field(&sub.job_path, "steps"), s);
        if let Some(own) = own.get(s).cloned().flatten() {
            sources.insert(0, step_source(&step_path, own));
        }
        combine(
            &step.name,
            &step_path,
            &sources,
            staged.at(Stage::Step8, s, NO_SINGLE_INDEX),
        );
    }
}

/// Whether every format string of `hr` reads only what `symtab` binds,
/// known or `unresolved`, or the Environment's own `Env.*` values
/// ([`super::env_params::symbols_bound`]).
fn reads_only_bound(hr: &template::HostRequirements, symtab: &SymbolTable) -> bool {
    let bound = |fs: &openjd_expr::FormatString| {
        super::env_params::symbols_bound(&fs.accessed_symbols(), symtab, true)
    };
    let values_bound = |v: &template::AttributeValues| match v {
        template::AttributeValues::List(items) => items.iter().all(bound),
        template::AttributeValues::Expression(fs) => bound(fs),
    };
    hr.amounts
        .iter()
        .flatten()
        .all(|a| bound(&a.name) && a.min.iter().chain(&a.max).all(bound))
        && hr.attributes.iter().flatten().all(|a| {
            bound(&a.name) && a.any_of.iter().all(values_bound) && a.all_of.iter().all(values_bound)
        })
}

/// Environment `source`'s requirements `hr`, at `hr_path`, checked with
/// the concrete values `values` and the parameters `unresolved` (name and
/// type) as `unresolved[T]` (§4 items 5 and 7), in the scope §7.3.2 gives,
/// as template validation checks them
/// ([`check_partially_resolved_host_requirements`](crate::template::validate_v2023_09::format_strings::check_partially_resolved_host_requirements)),
/// less its whole-requirement checks of known values, and with those checks
/// as a full resolution makes them in their place: an amount's `min` and
/// `max` compared where both resolve, and the count rules
/// ([`attribute_count_violation`]) on a list-form `anyOf` or `allOf`; a
/// field past the maximum keeps only its count error and its items'
/// evaluation errors. Each error has `note` added. The result is
/// discarded.
///
/// The check is made first with only the entries of the TEMPLATE scope that
/// `hr` reads ([`super::in_entries_read`]), and again with the whole scope
/// only when that reports an error, so on success its cost does not grow
/// with the number of Job Parameters. The parts of the check that discard
/// an evaluation's error evaluate the format strings pass 8 has just
/// evaluated in the same table, so a symbol the copy lacks is pass 8's
/// undefined-variable error first, and the whole scope's errors are the
/// ones reported.
#[allow(clippy::too_many_arguments)]
fn check_partially_resolved(
    sub: &super::Submission<'_>,
    source: &super::Candidate<'_>,
    hr: &template::HostRequirements,
    values: Option<&job::EnvironmentParameterValues>,
    unresolved: &[(&str, crate::types::JobParameterType)],
    hr_path: &[PathElement],
    note: &str,
    errors: &mut ValidationErrors,
) {
    let scope = sub.template_scope(source, reads_env_names(hr));
    let checked = super::in_entries_read(&accessed_symbols(hr), scope, |scope| {
        let mut found = ValidationErrors::default();
        check_partially_resolved_in(
            scope, sub, source, hr, values, unresolved, hr_path, note, &mut found,
        );
        if found.is_empty() {
            Ok(())
        } else {
            Err(found)
        }
    });
    if let Err(found) = checked {
        errors.errors.extend(found.errors);
    }
}

/// [`check_partially_resolved`] with `scope` as the Environment's TEMPLATE
/// scope.
#[allow(clippy::too_many_arguments)]
fn check_partially_resolved_in(
    scope: &SymbolTable,
    sub: &super::Submission<'_>,
    source: &super::Candidate<'_>,
    hr: &template::HostRequirements,
    values: Option<&job::EnvironmentParameterValues>,
    unresolved: &[(&str, crate::types::JobParameterType)],
    hr_path: &[PathElement],
    note: &str,
    errors: &mut ValidationErrors,
) {
    use crate::template::validate_v2023_09::format_strings as tvfs;
    let mut symtab = match environment_symtab_in(scope, source, values) {
        Ok(symtab) => symtab,
        Err(e) => {
            errors.add(hr_path, with_note(&e.to_string(), note));
            return;
        }
    };
    tvfs::add_params(&mut symtab, "Env.", unresolved.iter().copied(), false);
    let mut found = ValidationErrors::default();
    tvfs::check_partially_resolved_host_requirements(&source.ctx, hr, &symtab, hr_path, &mut found);
    // Pass 8 compares an amount's bounds and counts an attribute's values
    // only at template validation, not here; a full resolution compares the
    // bounds whenever both resolve, so do the same where both resolve here
    // whatever the unresolved values are. Its error follows pass 8's.
    for (i, a) in hr.amounts.iter().flatten().enumerate() {
        // A bound that fails to evaluate here is not compared: either it
        // reads an unresolved value, so whether the bounds conflict depends
        // on it, or pass 8, just above, has reported its error (a budget
        // error included).
        let bound = |fs: &Option<openjd_expr::FormatString>| {
            let fs = fs.as_ref()?;
            ranges::resolve_to_f64(fs, &symtab, "", sub.budgets)
                .ok()
                .flatten()
        };
        if let (Some(min), Some(max)) = (bound(&a.min), bound(&a.max)) {
            if min > max {
                found.add(
                    &path_index(&path_field(hr_path, "amounts"), i),
                    format!("min ({min}) > max ({max})."),
                );
            }
        }
    }
    // Here pass 8 checks a list-form `anyOf` or `allOf` element by element,
    // so it misses the count rules on the resolved list (§3.3.2), which a
    // full resolution applies. Apply them to what the elements resolve to with
    // the unresolved values, counting an element whose contribution depends
    // on them as unknown, so a rule is reported only when it holds whatever
    // they are. A name that resolves names the attribute, as in a full
    // resolution; the single-valued rule needs it, and pass 8 has already
    // reported that rule where the certain elements break it.
    let owner = format!("Environment '{}'", source.environment.name);
    let opts = sub.budgets.fs_options();
    let name_target = openjd_expr::ExprType::STRING;
    let item_target = crate::types::string_list_item_target();
    // Each attribute's name as its errors name it.
    let mut names = Vec::new();
    // The list-form fields past the maximum, whose values a full resolution
    // does not check, since it stops there.
    let mut past_max: Vec<Vec<PathElement>> = Vec::new();
    for (i, a) in hr.attributes.iter().flatten().enumerate() {
        // A name whose value is not known here is named by its template
        // text: it reads an unresolved value, or pass 8, above, has
        // reported its error.
        let resolved_name = if a.name.is_literal() {
            Some(a.name.raw().to_string())
        } else {
            match a
                .name
                .validate_expressions(&symtab, &opts.clone().with_target_type(&name_target))
                .ok()
                .and_then(|sr| sr.resolved_value)
            {
                Some(ExprValue::Null) | None => None,
                Some(v) => Some(v.to_display_string()),
            }
        };
        let name = resolved_name.as_deref().unwrap_or(a.name.raw());
        names.push(name.to_string());
        for (field, vals) in [("anyOf", &a.any_of), ("allOf", &a.all_of)] {
            let Some(template::AttributeValues::List(items)) = vals else {
                continue;
            };
            let count = count_list_values(items, &symtab, &opts, &item_target);
            let single_valued = field == "allOf"
                && resolved_name.as_deref().is_some_and(is_single_valued)
                && single_value_element_count(items) <= 1;
            if let Some(message) =
                attribute_count_violation(name, &owner, field, count, false, true, single_valued)
            {
                let path = path_field(&path_index(&path_field(hr_path, "attributes"), i), field);
                let n = match count {
                    ValueCount::Exactly(n) | ValueCount::AtLeast(n) => n,
                };
                if n > MAX_ATTRIBUTE_VALUES {
                    past_max.push(path.clone());
                }
                found.add(&path, format!("{message}."));
            }
        }
    }
    // So a field past the maximum gets the one count error, as in a full
    // resolution, however many values its items flatten to: pass 8's
    // errors of the values at its items are dropped. An item's evaluation
    // error, at most one per item, is kept.
    let prefix = crate::template::validate_v2023_09::format_strings::FS_ERROR_PREFIX;
    found.errors.retain(|e| {
        e.message.starts_with(prefix)
            || !past_max
                .iter()
                .any(|p| e.path.len() > p.len() && e.path.starts_with(p))
    });
    errors.errors.extend(found.errors.into_iter().map(|mut e| {
        let tail = &e.path[hr_path.len().min(e.path.len())..];
        let message = resolution_wording(tail, &e.message)
            .or_else(|| count_wording(tail, &e.message, &names, &owner));
        e.message = with_note(message.as_deref().unwrap_or(&e.message), note);
        e
    }));
}

/// Pass 8's message `message` for a count rule broken by an `anyOf` or
/// `allOf` written as one expression whose value is known
/// (`constraints::check_attribute_value_list`), at `tail` (its path below
/// the `hostRequirements` object), in the wording a full resolution reports
/// it with ([`attribute_count_violation`]), naming attribute
/// `names[i]` of `owner`. The single-valued rule's wording is already a
/// full resolution's. `None` for another message.
fn count_wording(
    tail: &[PathElement],
    message: &str,
    names: &[String],
    owner: &str,
) -> Option<String> {
    let [PathElement::Field(attributes), PathElement::Index(i), PathElement::Field(field)] = tail
    else {
        return None;
    };
    if attributes != "attributes" || !matches!(field.as_str(), "anyOf" | "allOf") {
        return None;
    }
    let n = if message.starts_with("resolves to an empty list.") {
        0
    } else {
        message
            .strip_prefix("resolves to a list of ")?
            .strip_suffix(" elements, exceeding the maximum of 50.")?
            .parse()
            .ok()?
    };
    attribute_count_violation(
        names.get(*i)?,
        owner,
        field,
        ValueCount::Exactly(n),
        true,
        true,
        false,
    )
    .map(|m| format!("{m}."))
}

/// Pass 8's message `message` for an evaluation error of the format string
/// at `tail` (its path below the `hostRequirements` object), in the
/// wording a full resolution reports it with
/// ([`resolve_host_requirements`]): `Format string error: ` and, for an
/// amount's bound or a capability name, the field (`hostRequirements
/// amount min: `), then the evaluation error. Every such message pass 8
/// reports here is an evaluation error, not a parse failure: a format
/// string that does not parse fails to decode (`FormatString::new`), so it
/// never reaches job creation. `None` for another message.
fn resolution_wording(tail: &[PathElement], message: &str) -> Option<String> {
    let rest = message
        .strip_prefix(crate::template::validate_v2023_09::format_strings::FS_ERROR_PREFIX)?;
    let (_, reason) = rest.split_once("]. ")?;
    let field = |i: usize| match tail.get(i) {
        Some(PathElement::Field(f)) => Some(f.as_str()),
        _ => None,
    };
    let label = match (field(0)?, field(2)?) {
        ("amounts", bound @ ("min" | "max")) => format!("hostRequirements amount {bound}: "),
        ("amounts", "name") => "hostRequirements amount name: ".to_string(),
        ("attributes", "name") => "hostRequirements attribute name: ".to_string(),
        ("attributes", "anyOf" | "allOf") => String::new(),
        _ => return None,
    };
    Some(format!("Format string error: {label}{reason}"))
}

/// How many values the list-form `anyOf` or `allOf` elements `items`
/// resolve to with `symtab`, whose unresolved values are `unresolved[T]`,
/// each element statically evaluated as pass 8 evaluates it, with the
/// target `target` ([`string_list_item_target`](crate::types::string_list_item_target)),
/// and counted as pass 8 counts it
/// ([`list_item_value_count`](crate::template::validate_v2023_09::helpers::list_item_value_count)):
/// an element whose count is not known (one that may be `null` or a list)
/// makes the count [`ValueCount::AtLeast`]. Counting stops past
/// [`MAX_ATTRIBUTE_VALUES`]. An element that fails to evaluate, which pass
/// 8 reports, adds a count not known too.
fn count_list_values(
    items: &[openjd_expr::FormatString],
    symtab: &SymbolTable,
    opts: &openjd_expr::FormatStringOptions<'_>,
    target: &openjd_expr::ExprType,
) -> ValueCount {
    let mut n = 0usize;
    let mut exact = true;
    for item in items {
        if n > MAX_ATTRIBUTE_VALUES {
            break;
        }
        if item.is_literal() {
            n += 1;
            continue;
        }
        // An element that fails to evaluate, which pass 8 reports, adds a
        // count not known, so the elements after it still count.
        let Ok(sr) = item.validate_expressions(symtab, &opts.clone().with_target_type(target))
        else {
            exact = false;
            continue;
        };
        // As template validation's pass 8 counts it.
        match crate::template::validate_v2023_09::helpers::list_item_value_count(&sr) {
            Some(k) => n = n.saturating_add(k),
            None => exact = false,
        }
    }
    if exact && n <= MAX_ATTRIBUTE_VALUES {
        ValueCount::Exactly(n)
    } else {
        ValueCount::AtLeast(n)
    }
}

/// Environment `source`'s requirements `hr` resolved for the Steps named
/// `steps`, which share the values `values`, in the scope §7.3.2 gives,
/// with the requirements discarded; or the errors, each naming the Steps.
fn resolve_for_group(
    sub: &super::Submission<'_>,
    source: &super::Candidate<'_>,
    hr: &template::HostRequirements,
    values: Option<&job::EnvironmentParameterValues>,
    steps: &[&str],
) -> Result<(Option<job::HostRequirements>, Discards), ValidationErrors> {
    let site = Site::environment(
        path_field(&source.path, "hostRequirements"),
        &source.environment.name,
        resolved_for_steps_note(steps),
    );
    // Resolved first with only the entries of the scope it reads
    // (`super::in_entries_read`); every error of the resolution is returned.
    let scope = sub.template_scope(source, reads_env_names(hr));
    let resolved = super::in_entries_read(&accessed_symbols(hr), scope, |scope| {
        environment_symtab_in(scope, source, values)
            .map_err(|e| site.err(&site.path, Failure::Resolution(e)))
            .and_then(|symtab| {
                resolve_host_requirements(hr, &symtab, &source.ctx, &site, sub.budgets, true)
            })
    })
    .map_err(|e| match e {
        ModelError::ModelValidation(ve) => ve,
        // Every error exit of `resolve_host_requirements` and its
        // callees goes through `Site::err` or `Site::finish` (as does
        // `environment_symtab_in`'s, above), and for an Environment's site
        // both give a `ModelValidation`. A new exit must too.
        other => unreachable!("an Environment's site gave {other:?}"),
    })?;
    let environment = Some(job::EnvironmentRef {
        document: source.document.clone(),
        environment: source.environment.name.clone(),
    });
    let discarded = resolved.discarded.into_iter().map(|(kind, name)| {
        let environment = environment.clone();
        let kind = kind.into();
        crate::job::DiscardedHostRequirement {
            environment,
            kind,
            name,
        }
    });
    Ok((resolved.requirements, discarded.collect()))
}

/// An Environment's resolved requirements as a source of a combination.
fn environment_source(env: &super::Candidate<'_>, requirements: job::HostRequirements) -> Source {
    Source {
        label: format!(
            "{} -> hostRequirements (Environment '{}')",
            path_to_string(&env.path),
            env.environment.name
        ),
        requirements,
    }
}

/// A Step's own resolved requirements as a source of a combination.
fn step_source(step_path: &[PathElement], requirements: job::HostRequirements) -> Source {
    Source {
        label: format!("{} -> hostRequirements", path_to_string(step_path)),
        requirements,
    }
}

/// The scope of Environment `source`'s `hostRequirements` for a Step with
/// effective values `values` (§7.3.2): `scope`, its TEMPLATE scope
/// ([`Submission::template_scope`](super::Submission::template_scope),
/// without `Job.EnvNames` when the requirements do not read it, so the
/// cost of copying the table does not grow with the number of
/// Environments, or only the entries of it they read), and the
/// Environment's `Env.RawParam.*` of any type (a path as its unmapped
/// string) and `Env.Param.*` of types other than PATH and LIST[PATH]. Template validation has rejected every other reference, so
/// binding more of the Job Parameters than the document's non-PATH ones
/// changes nothing.
fn environment_symtab_in(
    scope: &SymbolTable,
    source: &super::Candidate<'_>,
    values: Option<&job::EnvironmentParameterValues>,
) -> Result<SymbolTable, ModelError> {
    let mut symtab = scope.clone();
    let Some(values) = values else {
        return Ok(symtab);
    };
    let table = values
        .values
        .to_symtab(PathFormat::Posix)
        .map_err(ModelError::DecodeValidation)?;
    for def in source
        .environment
        .env_parameter_definitions
        .iter()
        .flatten()
    {
        if let Some(value) = table.get_value(def.name()) {
            // Before a host is known: a path type has no `Env.Param.*`.
            job::bind_environment_parameter(
                &mut symtab,
                def.name(),
                value,
                None,
                ModelError::DecodeValidation,
            )?;
        }
    }
    Ok(symtab)
}

/// Whether a format string of `hr` reads `Job.EnvNames`.
fn reads_env_names(hr: &template::HostRequirements) -> bool {
    accessed_symbols(hr).contains("Job.EnvNames")
}

/// The symbols the format strings of `hr` read.
fn accessed_symbols(hr: &template::HostRequirements) -> std::collections::HashSet<String> {
    let mut symbols = std::collections::HashSet::new();
    let mut read = |fs: &openjd_expr::FormatString| symbols.extend(fs.accessed_symbols());
    for a in hr.amounts.iter().flatten() {
        read(&a.name);
        a.min.iter().chain(&a.max).for_each(&mut read);
    }
    for a in hr.attributes.iter().flatten() {
        read(&a.name);
        for values in a.any_of.iter().chain(&a.all_of) {
            match values {
                template::AttributeValues::List(items) => items.iter().for_each(&mut read),
                template::AttributeValues::Expression(fs) => read(fs),
            }
        }
    }
    symbols
}

/// The note an error resolved for the Steps `names` carries: `Resolved for
/// Step 'A'.` or `Resolved for Steps 'A' and 'B'.`.
pub(super) fn resolved_for_steps_note<S: AsRef<str>>(names: &[S]) -> String {
    format!("Resolved for {}.", steps_phrase(names))
}

/// Every source's requirements on one capability, each with its source's
/// index into the sources.
type Group<'s, T> = Vec<(usize, &'s T)>;

/// The requirements `of` each source, grouped by capability `name`
/// (compared ignoring case), in order of first appearance, each group with
/// the name as its first source spells it.
fn group_by_capability<'s, T>(
    sources: &'s [Source],
    of: impl Fn(&'s job::HostRequirements) -> Option<&'s Vec<T>>,
    name: impl Fn(&T) -> &str,
) -> Vec<(String, Group<'s, T>)> {
    let mut groups: ByValues<String, (usize, &'s T)> = ByValues::default();
    for (k, source) in sources.iter().enumerate() {
        for r in of(&source.requirements).into_iter().flatten() {
            groups.add(name(r).to_lowercase(), (k, r), || name(r).to_string());
        }
    }
    groups.groups().to_vec()
}

/// §3.3.3 item 2.1: the values in every `anyOf` and every `allOf` list of
/// `group`, compared ignoring case, in the order and spelling of their first
/// appearance (a source's `anyOf` before its `allOf`); `None` when there
/// are none.
fn common_values(group: &Group<'_, job::AttributeRequirement>) -> Option<Vec<String>> {
    use std::collections::HashSet;
    let lists: Vec<&[String]> = group
        .iter()
        .flat_map(|(_, a)| [a.any_of.as_deref(), a.all_of.as_deref()])
        .flatten()
        .collect();
    let sets: Vec<HashSet<String>> = lists
        .iter()
        .map(|l| l.iter().map(|v| v.to_lowercase()).collect())
        .collect();
    let mut seen = HashSet::new();
    let common: Vec<String> = lists
        .iter()
        .flat_map(|l| l.iter())
        .filter(|v| {
            let lower = v.to_lowercase();
            seen.insert(lower.clone()) && sets.iter().all(|s| s.contains(&lower))
        })
        .cloned()
        .collect();
    (!common.is_empty()).then_some(common)
}

/// §3.3.3 item 2.2: the requirements of `group` on attribute `name`, of
/// which a host may have any set of values. *B*, the values a host must
/// have, is the union of every `allOf` list and the value of every
/// one-value `anyOf` (values compared ignoring case), in the order and
/// spelling of first appearance (a source's `anyOf` before its `allOf`);
/// the result is the `allOf` of *B*, when *B* is not empty, followed by
/// each `anyOf` that has no value in *B*, as written and in source order.
fn multi_valued_conjunction(
    name: &str,
    group: &Group<'_, job::AttributeRequirement>,
) -> Vec<job::AttributeRequirement> {
    let mut must = Vec::new();
    let mut must_lower = std::collections::HashSet::new();
    for (_, a) in group {
        // The value of an `anyOf` of one value, so `[q, Q]` has one value.
        let one = a.any_of.as_deref().filter(|values| {
            values
                .iter()
                .all(|v| v.to_lowercase() == values[0].to_lowercase())
        });
        let one = one.and_then(<[String]>::first);
        for v in one.into_iter().chain(a.all_of.iter().flatten()) {
            if must_lower.insert(v.to_lowercase()) {
                must.push(v.clone());
            }
        }
    }
    let requirement = |any_of, all_of| job::AttributeRequirement {
        name: name.to_string(),
        any_of,
        all_of,
    };
    let mut combined = Vec::new();
    if !must.is_empty() {
        combined.push(requirement(None, Some(must)));
    }
    // An `anyOf` with a value in B is implied by the `allOf`, so it is
    // dropped, as a one-value `anyOf` always is.
    for (_, a) in group {
        if let Some(values) = &a.any_of {
            if !values
                .iter()
                .any(|v| must_lower.contains(&v.to_lowercase()))
            {
                combined.push(requirement(Some(values.clone()), None));
            }
        }
    }
    combined
}

/// The combined host requirements of Step `step_name` from `sources`
/// (§3.3.3): per capability, over all the sources at once, item 1 for
/// amounts and items 2.1 and 2.2 for attributes. A capability that one
/// source names keeps its requirement as written. Requirements keep the
/// order in which their capability first appears, with the name spelling
/// of its first source. Each conflict is added to `errors` at `step_path`,
/// naming the sources: for an amount, the first with the greatest `min`
/// and the first with the least `max`; for an attribute, every source that
/// names it.
fn combine(
    step_name: &str,
    step_path: &[PathElement],
    sources: &[Source],
    errors: &mut ValidationErrors,
) -> job::HostRequirements {
    let mut conflict = |what: String, detail: String| {
        errors.add(
            step_path,
            format!(
                "Step '{step_name}': no host can satisfy the combined host requirements for \
                 {what}: {detail}. Template Schemas §3.3.3."
            ),
        );
    };
    // Item 1: the greatest `min` and the least `max`, each with the first
    // source that gives it.
    let amounts: Vec<job::AmountRequirement> =
        group_by_capability(sources, |hr| hr.amounts.as_ref(), |a| &a.name)
            .into_iter()
            .map(|(name, group)| {
                let bound = |of: fn(&job::AmountRequirement) -> Option<f64>,
                             better: fn(f64, f64) -> bool| {
                    group
                        .iter()
                        .filter_map(|(k, a)| of(a).map(|v| (v, *k)))
                        .reduce(|best, x| if better(x.0, best.0) { x } else { best })
                };
                let min = bound(|a| a.min, |x, best| x > best);
                let max = bound(|a| a.max, |x, best| x < best);
                if let (Some((min, min_k)), Some((max, max_k))) = (min, max) {
                    // Each source has `min` <= `max`
                    // (`check_resolved_amount_bounds`, per source), so the
                    // two bounds come from different sources.
                    if min > max {
                        conflict(
                            format!("amount '{name}'"),
                            format!(
                                "{} requires min {min}, and {} requires max {max}",
                                sources[min_k].label, sources[max_k].label
                            ),
                        );
                    }
                }
                job::AmountRequirement {
                    name,
                    min: min.map(|(v, _)| v),
                    max: max.map(|(v, _)| v),
                }
            })
            .collect();
    let attributes: Vec<job::AttributeRequirement> =
        group_by_capability(sources, |hr| hr.attributes.as_ref(), |a| &a.name)
            .into_iter()
            .flat_map(|(name, group)| match group.as_slice() {
                [(_, a)] => vec![(*a).clone()],
                // Item 2.1.
                _ if is_single_valued(&name) => match common_values(&group) {
                    Some(values) => vec![job::AttributeRequirement {
                        name,
                        any_of: Some(values),
                        all_of: None,
                    }],
                    None => {
                        let labels: Vec<&str> = group
                            .iter()
                            .map(|(k, _)| sources[*k].label.as_str())
                            .collect();
                        conflict(
                            format!("attribute '{name}', of which a host has exactly one value"),
                            format!(
                                "the anyOf and allOf values of {} have no value in common",
                                name_list(&labels)
                            ),
                        );
                        Vec::new()
                    }
                },
                // Item 2.2.
                _ => multi_valued_conjunction(&name, &group),
            })
            .collect();
    job::HostRequirements {
        amounts: (!amounts.is_empty()).then_some(amounts),
        attributes: (!attributes.is_empty()).then_some(attributes),
    }
}

#[cfg(test)]
mod tests {
    use super::{count_wording, resolved_for_steps_note, steps_phrase};
    use crate::error::PathElement;

    /// Only a count message at an attribute's `anyOf` or `allOf` is
    /// reworded.
    #[test]
    fn count_wording_rewords_only_an_attribute_lists_count() {
        let names = ["custom:attr.a".to_string()];
        let tail = |field: &str| {
            vec![
                PathElement::Field("attributes".to_string()),
                PathElement::Index(0),
                PathElement::Field(field.to_string()),
            ]
        };
        let empty = "resolves to an empty list. An empty list is not allowed; an expression \
                     that resolves to null omits the field instead (Template Schemas §3.3.2).";
        assert!(count_wording(&tail("anyOf"), empty, &names, "Environment 'E'").is_some());
        assert!(count_wording(&tail("allOf"), empty, &names, "Environment 'E'").is_some());
        assert_eq!(
            count_wording(&tail("name"), empty, &names, "Environment 'E'"),
            None
        );
        let amounts = [
            PathElement::Field("amounts".to_string()),
            PathElement::Index(0),
            PathElement::Field("anyOf".to_string()),
        ];
        assert_eq!(
            count_wording(&amounts, empty, &names, "Environment 'E'"),
            None
        );
        // An index past the attributes names none.
        let past = [
            PathElement::Field("attributes".to_string()),
            PathElement::Index(1),
            PathElement::Field("anyOf".to_string()),
        ];
        assert_eq!(count_wording(&past, empty, &names, "Environment 'E'"), None);
    }

    #[test]
    fn resolved_for_steps_note_names_one_two_or_many_steps() {
        assert_eq!(resolved_for_steps_note(&["A"]), "Resolved for Step 'A'.");
        assert_eq!(
            resolved_for_steps_note(&["A", "B"]),
            "Resolved for Steps 'A' and 'B'."
        );
        assert_eq!(
            resolved_for_steps_note(&["A", "B", "C"]),
            "Resolved for Steps 'A', 'B', 'C'."
        );
        assert_eq!(steps_phrase(&["A".to_string()]), "Step 'A'");
    }
}
