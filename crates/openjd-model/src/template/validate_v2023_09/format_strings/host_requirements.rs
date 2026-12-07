// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

use openjd_expr::symbol_table::SymbolTable;
use openjd_expr::types::ExprType;
use openjd_expr::value::ExprValue;
use openjd_expr::FormatString;

use crate::error::{path_field, path_index, PathElement, ValidationErrors};
use crate::template::*;

use super::constraints::ResolvedConstraint;
use super::eval::{add_fs_validation_error, validate_fs_with, FsEval};
use super::helpers;
use super::scope::FsCtx;

/// A `hostRequirements` capability name whose value template validation
/// knows: a literal, or a format string that is fully static.
struct KnownCapabilityName {
    name: String,
    /// Structure already checked a literal name, including its uniqueness
    /// against the other literal names.
    literal: bool,
}

/// The value of a capability name, when template validation knows it. `sr`
/// is what [`validate_fs_with`] returned for the name.
fn known_capability_name(
    name: &FormatString,
    sr: Option<&openjd_expr::StaticResolution>,
) -> Option<KnownCapabilityName> {
    if name.is_literal() {
        return Some(KnownCapabilityName {
            name: name.raw().to_string(),
            literal: true,
        });
    }
    match sr?.resolved_value.as_ref()? {
        ExprValue::Null => None,
        v => Some(KnownCapabilityName {
            name: v.to_display_string(),
            literal: false,
        }),
    }
}

/// Check the §3.3 constraint that no two amounts, and no two attributes,
/// have the same resolved name, for the names template validation knows.
///
/// Structure reports a literal name that repeats an earlier literal name
/// it compared (entries marked `literal`), so an entry is reported here
/// when it repeats an earlier known name and structure did not already
/// report it: each entry is reported at most once. A name that is not
/// known yet, or a requirement that may be discarded (`None` here), is
/// compared at job creation. Comparison is case-insensitive, and the
/// message matches the one for literal names.
fn check_known_names_unique(
    known: &[Option<KnownCapabilityName>],
    kind: helpers::CapabilityKind,
    list_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let mut seen: Vec<(String, bool)> = Vec::new();
    for (index, k) in known.iter().enumerate() {
        let Some(k) = k else { continue };
        let lower = k.name.to_lowercase();
        let matches = |literal: Option<bool>| {
            seen.iter()
                .any(|(name, l)| *name == lower && literal.is_none_or(|want| *l == want))
        };
        // Structure has already reported a literal name that repeats an
        // earlier literal one, so it is reported here only when it repeats
        // a name structure did not compare.
        let reported_by_structure = k.literal && matches(Some(true));
        if !reported_by_structure && matches(None) {
            errors.add(
                &path_index(list_path, index),
                format!("duplicate {} name '{}'.", kind.noun(), k.name),
            );
        }
        seen.push((lower, k.literal));
    }
}

/// Apply the standard-capability checks on an attribute's literal values
/// when its name is fully static.
///
/// Structure applies these for a literal name and cannot see a static one,
/// and the `AttributeValue` constraint skips literal values. The checks are
/// the ones job creation runs on the resolved values: membership in the
/// standard capability's allowed values, and the single-valued `allOf`
/// rule. A static name that is not a standard capability needs nothing
/// here, since structure already checked the literal values' pattern.
fn check_values_for_static_name(
    capability_name: &str,
    attr: &AttributeRequirement,
    standard: &[(&str, &[&str])],
    attr_path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let lower = capability_name.to_lowercase();
    if !standard.iter().any(|(name, _)| *name == lower) {
        return;
    }
    for (field, vals) in [("anyOf", &attr.any_of), ("allOf", &attr.all_of)] {
        let items = vals
            .as_ref()
            .and_then(AttributeValues::as_list)
            .unwrap_or(&[]);
        for (k, v) in items.iter().enumerate() {
            if !v.is_literal() {
                continue;
            }
            if let Err(message) = crate::capabilities::validate_attribute_capability_value(
                capability_name,
                v.raw(),
                standard,
            ) {
                errors.add(&path_index(&path_field(attr_path, field), k), message);
            }
        }
    }
    helpers::check_single_valued_all_of(
        capability_name,
        attr.all_of.as_ref().and_then(AttributeValues::as_list),
        attr_path,
        errors,
    );
}

/// The standard capability tables a `hostRequirements` check needs
/// (§3.3.1.1, §3.3.2.1, §3.3.2.2), for the document's profile.
pub(super) struct HostRequirementsStandards {
    pub(super) amounts: &'static [&'static str],
    pub(super) attribute_names: Vec<&'static str>,
    pub(super) attributes: &'static [(&'static str, &'static [&'static str])],
}

/// Whether a field that resolved as `sr` is certainly present after
/// resolution, whatever the unknown values are (§7.6 rule 6): a literal
/// (`sr` is `None` for one), a fully static value that is not `null`, or
/// an expression whose static type cannot be `null`. That type is the one
/// after coercion to the field's target type (`float?` for an amount
/// bound, `list[string]?` for `anyOf`/`allOf`), which is a member of the
/// target or a union of them, so a union holds `nulltype`. Any other type
/// (`any`, an unresolved or variable type) may be `null` too, so an early
/// duplicate error is never reported on a guess.
fn certainly_present(fs: &FormatString, sr: Option<&openjd_expr::StaticResolution>) -> bool {
    use openjd_expr::TypeCode;
    fs.is_literal()
        || sr.is_some_and(|sr| match &sr.resolved_value {
            Some(v) => !matches!(v, ExprValue::Null),
            None => matches!(
                sr.resolved_type.code(),
                TypeCode::Bool
                    | TypeCode::Int
                    | TypeCode::Float
                    | TypeCode::String
                    | TypeCode::Path
                    | TypeCode::List
                    | TypeCode::RangeExpr
            ),
        })
}

/// Whether every value of static type `t` is a list that cannot be a valid
/// `anyOf` or `allOf`: its elements are numbers, whose string forms start
/// with a digit or a sign and so are never an `<AttributeCapabilityValue>`
/// (§3.3.2.2), or it is empty, which is an error too. That is a list, or a
/// choice of lists, whose element types are only `int`, `float`, and
/// `nulltype` (an empty or possibly empty list), with at least one number,
/// so `[]` alone is left to the empty-list check. A type that admits
/// `null` or any other kind of value can still resolve to something valid.
fn never_valid_attribute_list(t: &ExprType) -> bool {
    use openjd_expr::TypeCode;
    fn element_codes(t: &ExprType, out: &mut Vec<TypeCode>) {
        match t.code() {
            TypeCode::Union => t.params().iter().for_each(|p| element_codes(p, out)),
            code => out.push(code),
        }
    }
    let members: Vec<&ExprType> = if t.code() == TypeCode::Union {
        t.params().iter().collect()
    } else {
        vec![t]
    };
    let mut codes = Vec::new();
    for m in members {
        let Some(element) = m.params().first().filter(|_| m.code() == TypeCode::List) else {
            return false;
        };
        element_codes(element, &mut codes);
    }
    codes
        .iter()
        .all(|c| matches!(c, TypeCode::Int | TypeCode::Float | TypeCode::NullType))
        && codes
            .iter()
            .any(|c| matches!(c, TypeCode::Int | TypeCode::Float))
}

/// Whether no value of static type `t` can be a valid `anyOf` or `allOf`
/// written as one expression, because each is a list of lists: `t` is a
/// list whose elements are lists of scalars (`list[list[string]]`), or a
/// choice of such lists and the empty list's type `list[nulltype]`, with at
/// least one list of lists. Job creation coerces the value to
/// `list[string]?` when it resolves the field, and fails on every such
/// value: a list of lists does not coerce to a list of strings, and an
/// empty list is an empty `anyOf` or `allOf`. The type-level coercion
/// allows any list to a list, because the empty list converts to every list
/// type, so a check with the target passes it. A list item is not checked
/// this way: one that resolves to an empty list flattens to no values,
/// which job creation accepts beside other items. A deeper list is left
/// alone too: job creation stops on it with a different error, that lists
/// nest at most 2 levels deep.
fn always_list_of_lists(t: &ExprType) -> bool {
    use openjd_expr::TypeCode;
    let is_list = |m: &ExprType| m.code() == TypeCode::List;
    let element = |m: &ExprType| m.params().first().cloned();
    let is_list_of_lists = |m: &ExprType| {
        is_list(m)
            && element(m)
                .is_some_and(|e| is_list(&e) && element(&e).is_some_and(|inner| !is_list(&inner)))
    };
    let is_empty_list =
        |m: &ExprType| is_list(m) && element(m).is_some_and(|e| e.code() == TypeCode::NullType);
    let members: Vec<&ExprType> = if t.code() == TypeCode::Union {
        t.params().iter().collect()
    } else {
        vec![t]
    };
    members
        .iter()
        .all(|m| is_list_of_lists(m) || is_empty_list(m))
        && members.iter().any(|m| is_list_of_lists(m))
}

/// Report at `path` that `fs`, one `{{ }}` expression of static type
/// `own`, cannot be coerced to `target`: openjd-expr's coercion message
/// ("Cannot coerce list[list[string]] to list[string]?", built in
/// `ExprValue::coerce` and `ExprValue::coerce_unresolved`, whose wording
/// this copies), with the expression and a caret under all of it, in the form
/// of any other failed format string at template validation.
fn add_coercion_error(
    fs: &FormatString,
    own: &ExprType,
    target: &ExprType,
    path: &[PathElement],
    errors: &mut ValidationErrors,
) {
    let raw = fs.raw();
    let (Some(start), Some(close)) = (raw.find("{{"), raw.rfind("}}")) else {
        return;
    };
    let expr = raw[start + 2..close].trim();
    let error = openjd_expr::ExpressionError::new(format!("Cannot coerce {own} to {target}"))
        .with_span(expr, 0, expr.len());
    let e = openjd_expr::FormatStringValidationError {
        message: error.to_string(),
        input: raw.to_string(),
        start,
        end: close + 2,
        expression_error: Some(Box::new(error)),
    };
    add_fs_validation_error(&e, path, errors);
}

/// Pass-8 checks of an attribute's `anyOf` or `allOf` written as one
/// expression (`ENV_PARAMS`, §3.3.2) at `field_path`: the expression's
/// static type is checked against `list[string]?`, a fully static result
/// as [`ResolvedConstraint::AttributeValueList`] describes, and, as an
/// openjd-rs choice, a list whose element type is `int` or `float`
/// ([`never_valid_attribute_list`]) is rejected here rather than at job
/// creation, as the only error for it. A list of lists, or a choice of
/// lists of lists and the empty list ([`always_list_of_lists`]), is
/// rejected with job creation's coercion message, for a Step's
/// `hostRequirements` and an Environment's alike. Job creation resolves
/// each for every Job: a Step's for the Step, and an Environment's for
/// the Steps whose Sessions enter it and the Steps for which it is
/// superseded, or, when that is no Step, once for the Job (§4
/// `<Environment>` items 5 and 7, §7.4.1 step 8, from
/// openjd-specifications#243). It fails for every value of the parameters
/// the expression reads, so §7.6 rule 6 lets template validation report
/// it. Returns the static resolution, or `None` when the expression failed
/// to validate or is such a list.
fn validate_attribute_values_expression(
    fs: &FormatString,
    hr_symtab: &SymbolTable,
    template_ev: &FsEval,
    field_path: &[PathElement],
    constraint: &ResolvedConstraint<'_>,
    errors: &mut ValidationErrors,
) -> Option<openjd_expr::StaticResolution> {
    // The target type converts `int` and `float` elements to strings, so
    // the expression's own type comes from a check without it. One that
    // fails here fails with the target too, and is reported below.
    if let Ok(own) = fs.validate_expressions(hr_symtab, &template_ev.options(None)) {
        if always_list_of_lists(&own.resolved_type) {
            if let Some(target) = constraint.target_type() {
                add_coercion_error(fs, &own.resolved_type, &target, field_path, errors);
            }
            return None;
        }
        if never_valid_attribute_list(&own.resolved_type) {
            // The one error for the cause; the per-element checks would
            // only repeat it for each element of a static list.
            errors.add(
                field_path,
                format!(
                    "resolves to a {}, whose elements can never be attribute values: a value \
                     must start with a letter or an underscore, and the string form of a number \
                     starts with a digit or a sign (Template Schemas §3.3.2.2).",
                    own.resolved_type
                ),
            );
            return None;
        }
    }
    validate_fs_with(
        fs,
        hr_symtab,
        template_ev,
        field_path,
        Some(constraint),
        errors,
    )
}

/// The name a requirement is compared under by [`check_known_names_unique`]:
/// none when it may be discarded (`kept` is false), and, when structure
/// did not compare it because its written form may be discarded
/// (`structure_skipped`) but its values here show it is kept, marked as
/// not literal so that it is compared with literal names too.
fn compared_name(
    known: Option<KnownCapabilityName>,
    kept: bool,
    structure_skipped: bool,
) -> Option<KnownCapabilityName> {
    let mut known = known.filter(|_| kept)?;
    if structure_skipped {
        known.literal = false;
    }
    Some(known)
}

/// Pass-8 checks of one `hostRequirements` object (§3.3) at `hr_path`,
/// against `hr_symtab`, the scope its format strings resolve in: a Step's
/// (template scope, `Job.*` and `Step.Name` with `EXPR`, and the Step's
/// `let`), or an Environment's (`ENV_PARAMS` §7.3.2). `env_params` is
/// whether the document lists `ENV_PARAMS`: a requirement that resolves to
/// nothing is discarded at job creation and duplicates are counted among
/// the rest (§3.3), so one that may be discarded is not compared here, and
/// `anyOf` and `allOf` may be one expression (§3.3.2).
pub(super) fn validate_host_requirements_fs(
    f: &FsCtx<'_>,
    hr: &HostRequirements,
    hr_symtab: &SymbolTable,
    hr_path: &[PathElement],
    env_params: bool,
    errors: &mut ValidationErrors,
) {
    let template_ev = &f.template;
    let standard_amounts = f.standards.amounts;
    let standard_attr_names = &f.standards.attribute_names;
    let standard_attrs = f.standards.attributes;
    // §3.3.1.1 / §3.3.2.1: a capability name is `@fmtstring`, and its
    // constraints apply to the resolved name. The name's
    // expressions are checked against the symbols available when it
    // is resolved at job creation, and the `CapabilityName`
    // constraint runs the full name check when the name is fully
    // static. Structure checks literal names, and job creation
    // checks the resolved name.
    if let Some(amounts) = &hr.amounts {
        let amounts_path = path_field(hr_path, "amounts");
        let name_constraint = ResolvedConstraint::CapabilityName {
            kind: helpers::CapabilityKind::Amount,
            standard: standard_amounts,
        };
        let mut known_names = Vec::with_capacity(amounts.len());
        for (j, amt) in amounts.iter().enumerate() {
            let amt_path = path_index(&amounts_path, j);
            let sr = validate_fs_with(
                &amt.name,
                hr_symtab,
                template_ev,
                &path_field(&amt_path, "name"),
                Some(&name_constraint),
                errors,
            );
            let mut present = false;
            for (field, bound, positive, msg) in [
                ("min", &amt.min, false, "must be non-negative."),
                ("max", &amt.max, true, "must be positive."),
            ] {
                if let Some(bound) = bound {
                    let bound_sr = validate_fs_with(
                        bound,
                        hr_symtab,
                        template_ev,
                        &path_field(&amt_path, field),
                        Some(&ResolvedConstraint::Float { positive, msg }),
                        errors,
                    );
                    present |= certainly_present(bound, bound_sr.as_ref());
                }
            }
            // With ENV_PARAMS an amount whose bounds may both resolve to
            // `null` may be discarded, so it is not compared here (§3.3,
            // and §7.6 rule 6); job creation compares the amounts it keeps.
            let kept = !env_params || present;
            known_names.push(compared_name(
                known_capability_name(&amt.name, sr.as_ref()),
                kept,
                env_params && amt.is_nullable(),
            ));
        }
        check_known_names_unique(
            &known_names,
            helpers::CapabilityKind::Amount,
            &amounts_path,
            errors,
        );
    }
    if let Some(attrs) = &hr.attributes {
        let attrs_path = path_field(hr_path, "attributes");
        let name_constraint = ResolvedConstraint::CapabilityName {
            kind: helpers::CapabilityKind::Attribute,
            standard: standard_attr_names,
        };
        let mut known_names = Vec::with_capacity(attrs.len());
        for (j, attr) in attrs.iter().enumerate() {
            let attr_path = path_index(&attrs_path, j);
            let sr = validate_fs_with(
                &attr.name,
                hr_symtab,
                template_ev,
                &path_field(&attr_path, "name"),
                Some(&name_constraint),
                errors,
            );
            let known = known_capability_name(&attr.name, sr.as_ref());
            // The values are checked against the name when it is
            // known here, and against the resolved name at job
            // creation otherwise.
            let capability_name = known.as_ref().map_or("", |k| k.name.as_str());
            if let Some(k) = known.as_ref().filter(|k| !k.literal) {
                check_values_for_static_name(&k.name, attr, standard_attrs, &attr_path, errors);
            }
            let attr_constraint = ResolvedConstraint::AttributeValue {
                capability_name,
                standard: standard_attrs,
            };
            let mut present = false;
            for (field, vals) in [("anyOf", &attr.any_of), ("allOf", &attr.all_of)] {
                let field_path = path_field(&attr_path, field);
                match vals {
                    None => {}
                    Some(AttributeValues::List(items)) => {
                        // A list is never omitted: one left with no
                        // values is an error, not a discard (§3.3).
                        present = true;
                        for (k, v) in items.iter().enumerate() {
                            validate_fs_with(
                                v,
                                hr_symtab,
                                template_ev,
                                &path_index(&field_path, k),
                                Some(&attr_constraint),
                                errors,
                            );
                        }
                    }
                    // Structure reports one without ENV_PARAMS, or one
                    // that is not exactly one expression.
                    Some(AttributeValues::Expression(fs))
                        if env_params && super::structure::is_one_expression(fs) =>
                    {
                        let constraint = ResolvedConstraint::AttributeValueList {
                            capability_name,
                            standard: standard_attrs,
                            single_valued: field == "allOf"
                                && helpers::is_single_valued_attribute(capability_name),
                        };
                        let sr = validate_attribute_values_expression(
                            fs,
                            hr_symtab,
                            template_ev,
                            &field_path,
                            &constraint,
                            errors,
                        );
                        present |= certainly_present(fs, sr.as_ref());
                    }
                    Some(AttributeValues::Expression(_)) => present = true,
                }
            }
            // As for amounts: one that may be discarded is not compared.
            let kept = !env_params || present;
            known_names.push(compared_name(known, kept, env_params && attr.is_nullable()));
        }
        check_known_names_unique(
            &known_names,
            helpers::CapabilityKind::Attribute,
            &attrs_path,
            errors,
        );
    }
}
