// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Parameter merging, preprocessing, and coercion.
//!
//! Mirrors Python `_merge_job_parameter.py` and the parameter preprocessing
//! portion of `_create_job.py`.

use indexmap::IndexMap;
use openjd_expr::symbol_table::SymbolTable;

use super::environment_templates::{self, AttachedEnvironmentTemplate};
use crate::error::ModelError;
use crate::template::{JobParameterDefinition, JobTemplate, RangeExprLengthCheck};
use crate::types::{
    DataFlow, JobParameterInputValues, JobParameterType, JobParameterValue, JobParameterValues,
    ObjectType,
};

/// Merge parameter definitions from the attached Environment Templates and
/// the Job Template.
///
/// Per §1.2.1: the attached Environment Templates are processed in order, the
/// Job Template last. Type conflicts are errors, naming each document as job
/// creation does: `JobTemplate`, or the attachment's label or
/// `EnvironmentTemplate[i]`. Defaults come from the last template that
/// defines one.
///
/// Each attachment's label must name its document unambiguously, the rule
/// [`create_job`](super::create_job()) applies
/// ([`AttachedEnvironmentTemplate`]); the first label that does not is a
/// `ModelError::DecodeValidation`, checked before anything else.
///
/// Each template's own extensions apply to the definitions it declares
/// (Template Schemas §1.2 item 3), and each of a merged RANGE_EXPR's
/// definitions keeps the `minLength` and `maxLength` rule of the document
/// that contains it (§1.2.1, §2.10): those from a template that lists
/// `ENV_PARAMS` constrain the value as written and its canonical form, and
/// those from any other template constrain neither.
pub fn merge_job_parameter_definitions(
    job_template: &JobTemplate,
    attached: &[AttachedEnvironmentTemplate<'_>],
) -> Result<Vec<MergedParameterDefinition>, ModelError> {
    environment_templates::check_labels(attached)?;
    merge_definitions(job_template, attached)
}

/// [`merge_job_parameter_definitions`] over attachments whose labels are
/// already checked, as [`preprocess_job_parameters`] and job creation have
/// them.
pub(super) fn merge_definitions(
    job_template: &JobTemplate,
    attached: &[AttachedEnvironmentTemplate<'_>],
) -> Result<Vec<MergedParameterDefinition>, ModelError> {
    let mut merged: IndexMap<String, MergedParameterDefinition> = IndexMap::new();

    // Helper: process one parameter definition into the merged map.
    let mut process_param = |p: &JobParameterDefinition,
                             source: &str,
                             length_check: RangeExprLengthCheck|
     -> Result<(), ModelError> {
        let name = p.name().to_string();
        if let Some(existing) = merged.get(&name) {
            if existing.param_type != p.job_param_type() {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{name}' has conflicting types: '{}' in {} and '{}' in {source}",
                    existing.param_type,
                    existing.source,
                    p.type_name()
                )));
            }
            if existing.param_type == JobParameterType::Path {
                let (new_ot, new_df) = p.path_properties();
                if let Some(ot) = new_ot {
                    if let Some(eot) = existing.object_type {
                        if eot != ot {
                            return Err(ModelError::Compatibility(format!(
                                "Parameter '{name}' has conflicting objectType: '{eot}' in {} and '{ot}' in {source}",
                                existing.source
                            )));
                        }
                    }
                }
                if let Some(df) = new_df {
                    if let Some(edf) = existing.data_flow {
                        if edf != df {
                            return Err(ModelError::Compatibility(format!(
                                "Parameter '{name}' has conflicting dataFlow: '{edf}' in {} and '{df}' in {source}",
                                existing.source
                            )));
                        }
                    }
                }
            }
        }
        let default = p.default_value();
        let (ot, df) = p.path_properties();
        let src = source.to_string();
        merged
            .entry(name.clone())
            .and_modify(|m| {
                if let Some(d) = &default {
                    m.default = Some(d.clone());
                }
                if let Some(v) = ot {
                    m.object_type = Some(v);
                }
                if let Some(v) = df {
                    m.data_flow = Some(v);
                }
                m.source = src.clone();
                m.merge_constraints(p, length_check);
            })
            .or_insert_with(|| {
                let mut m = MergedParameterDefinition {
                    name: name.clone(),
                    param_type: p.job_param_type(),
                    default,
                    object_type: ot,
                    data_flow: df,
                    source: src,
                    min_value_i64: None,
                    max_value_i64: None,
                    min_value_f64: None,
                    max_value_f64: None,
                    min_length: None,
                    max_length: None,
                    env_params_min_length: None,
                    env_params_max_length: None,
                    allowed_values_int: None,
                    allowed_values_float: None,
                    allowed_values_str: None,
                    item_min_value_i64: None,
                    item_max_value_i64: None,
                    item_allowed_values_int: None,
                    item_min_value_f64: None,
                    item_max_value_f64: None,
                    item_allowed_values_float: None,
                    item_min_length: None,
                    item_max_length: None,
                    item_allowed_values_str: None,
                    item_item_min_value_i64: None,
                    item_item_max_value_i64: None,
                    item_item_allowed_values_int: None,
                };
                m.merge_constraints(p, length_check);
                m
            });
        Ok(())
    };

    // Process the attachments first (in order), the Job Template last
    for (index, att) in attached.iter().enumerate() {
        let et = att.template;
        let source = environment_templates::attached_document(index, att).to_string();
        let length_check = RangeExprLengthCheck::for_job_parameter(&et.profile());
        if let Some(params) = &et.parameter_definitions {
            for p in params {
                process_param(p, &source, length_check)?;
            }
        }
    }
    let source = "JobTemplate".to_string();
    let length_check = RangeExprLengthCheck::for_job_parameter(&job_template.profile());
    for p in job_template.parameter_definitions_list() {
        process_param(p, &source, length_check)?;
    }

    Ok(merged.into_values().collect())
}

/// A merged parameter definition from multiple templates.
///
/// Constraints are tightened per §1.2.1: allowedValues are intersected,
/// min values take the maximum, max values take the minimum.
#[derive(Debug, Clone)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct MergedParameterDefinition {
    pub name: String,
    pub param_type: JobParameterType,
    pub default: Option<String>,
    pub object_type: Option<ObjectType>,
    pub data_flow: Option<DataFlow>,
    /// The document that last defined this parameter, named as job creation
    /// names it: `JobTemplate`, or an attachment's label or
    /// `EnvironmentTemplate[i]`.
    pub source: String,
    // Merged constraints (tightened across all templates)
    pub(crate) min_value_i64: Option<i64>,
    pub(crate) max_value_i64: Option<i64>,
    pub(crate) min_value_f64: Option<f64>,
    pub(crate) max_value_f64: Option<f64>,
    pub(crate) min_length: Option<usize>,
    pub(crate) max_length: Option<usize>,
    /// A RANGE_EXPR's `minLength` and `maxLength` merged from the
    /// definitions whose document lists `ENV_PARAMS`, the only ones that
    /// constrain its value, as written and in canonical form (§2.10).
    /// `min_length` and `max_length` merge every definition's, for
    /// `validate_satisfiable`.
    pub(crate) env_params_min_length: Option<usize>,
    pub(crate) env_params_max_length: Option<usize>,
    pub(crate) allowed_values_int: Option<Vec<i64>>,
    pub(crate) allowed_values_float: Option<Vec<f64>>,
    pub(crate) allowed_values_str: Option<Vec<String>>,
    // List per-item constraints
    pub(crate) item_min_value_i64: Option<i64>,
    pub(crate) item_max_value_i64: Option<i64>,
    pub(crate) item_allowed_values_int: Option<Vec<i64>>,
    pub(crate) item_min_value_f64: Option<f64>,
    pub(crate) item_max_value_f64: Option<f64>,
    pub(crate) item_allowed_values_float: Option<Vec<f64>>,
    pub(crate) item_min_length: Option<usize>,
    pub(crate) item_max_length: Option<usize>,
    pub(crate) item_allowed_values_str: Option<Vec<String>>,
    pub(crate) item_item_min_value_i64: Option<i64>,
    pub(crate) item_item_max_value_i64: Option<i64>,
    pub(crate) item_item_allowed_values_int: Option<Vec<i64>>,
}

impl MergedParameterDefinition {
    /// Merge constraints from a parameter definition into this merged
    /// definition. `length_check` is the rule of the document that declares
    /// `def`; under `AsWrittenAndCanonical` a RANGE_EXPR's `minLength` and
    /// `maxLength` also go into the bounds its values are checked against.
    fn merge_constraints(
        &mut self,
        def: &JobParameterDefinition,
        length_check: RangeExprLengthCheck,
    ) {
        if let Some(v) = def.min_value_i64() {
            self.min_value_i64 = Some(self.min_value_i64.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.max_value_i64() {
            self.max_value_i64 = Some(self.max_value_i64.map_or(v, |cur| cur.min(v)));
        }
        if let Some(v) = def.min_value_f64() {
            self.min_value_f64 = Some(self.min_value_f64.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.max_value_f64() {
            self.max_value_f64 = Some(self.max_value_f64.map_or(v, |cur| cur.min(v)));
        }
        if let Some(v) = def.min_length() {
            self.min_length = Some(self.min_length.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.max_length() {
            self.max_length = Some(self.max_length.map_or(v, |cur| cur.min(v)));
        }
        if length_check.checks_lengths() && self.param_type == JobParameterType::RangeExpr {
            if let Some(v) = def.min_length() {
                self.env_params_min_length =
                    Some(self.env_params_min_length.map_or(v, |cur| cur.max(v)));
            }
            if let Some(v) = def.max_length() {
                self.env_params_max_length =
                    Some(self.env_params_max_length.map_or(v, |cur| cur.min(v)));
            }
        }
        // allowedValues: intersect
        if let Some(new_vals) = def.allowed_values_strings() {
            let new_set: std::collections::HashSet<String> = new_vals.into_iter().collect();
            self.allowed_values_str = Some(match self.allowed_values_str.take() {
                Some(cur) => cur.into_iter().filter(|v| new_set.contains(v)).collect(),
                None => new_set.into_iter().collect(),
            });
        }
        if let Some(new_vals) = def.allowed_values_i64() {
            let new_set: std::collections::HashSet<i64> = new_vals.into_iter().collect();
            self.allowed_values_int = Some(match self.allowed_values_int.take() {
                Some(cur) => cur.into_iter().filter(|v| new_set.contains(v)).collect(),
                None => new_set.into_iter().collect(),
            });
        }
        if let Some(new_vals) = def.allowed_values_f64() {
            let new_bits: std::collections::HashSet<u64> =
                new_vals.iter().map(|f| f.to_bits()).collect();
            self.allowed_values_float = Some(match self.allowed_values_float.take() {
                Some(cur) => cur
                    .into_iter()
                    .filter(|v| new_bits.contains(&v.to_bits()))
                    .collect(),
                None => new_vals,
            });
        }

        // Note: list count constraints are merged via min_length()/max_length()
        // above, which now dispatches to list types as well as string types.
        if let Some(v) = def.item_min_value_i64() {
            self.item_min_value_i64 = Some(self.item_min_value_i64.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.item_max_value_i64() {
            self.item_max_value_i64 = Some(self.item_max_value_i64.map_or(v, |cur| cur.min(v)));
        }
        if let Some(new_vals) = def.item_allowed_values_i64() {
            let new_set: std::collections::HashSet<i64> = new_vals.into_iter().collect();
            self.item_allowed_values_int = Some(match self.item_allowed_values_int.take() {
                Some(cur) => cur.into_iter().filter(|v| new_set.contains(v)).collect(),
                None => new_set.into_iter().collect(),
            });
        }
        if let Some(v) = def.item_min_value_f64() {
            self.item_min_value_f64 = Some(self.item_min_value_f64.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.item_max_value_f64() {
            self.item_max_value_f64 = Some(self.item_max_value_f64.map_or(v, |cur| cur.min(v)));
        }
        if let Some(new_vals) = def.item_allowed_values_f64() {
            let new_bits: std::collections::HashSet<u64> =
                new_vals.iter().map(|f| f.to_bits()).collect();
            self.item_allowed_values_float = Some(match self.item_allowed_values_float.take() {
                Some(cur) => cur
                    .into_iter()
                    .filter(|v| new_bits.contains(&v.to_bits()))
                    .collect(),
                None => new_vals,
            });
        }
        if let Some(v) = def.item_min_length() {
            self.item_min_length = Some(self.item_min_length.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.item_max_length() {
            self.item_max_length = Some(self.item_max_length.map_or(v, |cur| cur.min(v)));
        }
        if let Some(new_vals) = def.item_allowed_values_strings() {
            let new_set: std::collections::HashSet<String> = new_vals.into_iter().collect();
            self.item_allowed_values_str = Some(match self.item_allowed_values_str.take() {
                Some(cur) => cur.into_iter().filter(|v| new_set.contains(v)).collect(),
                None => new_set.into_iter().collect(),
            });
        }
        if let Some(v) = def.item_item_min_value_i64() {
            self.item_item_min_value_i64 =
                Some(self.item_item_min_value_i64.map_or(v, |cur| cur.max(v)));
        }
        if let Some(v) = def.item_item_max_value_i64() {
            self.item_item_max_value_i64 =
                Some(self.item_item_max_value_i64.map_or(v, |cur| cur.min(v)));
        }
        if let Some(new_vals) = def.item_item_allowed_values_i64() {
            let new_set: std::collections::HashSet<i64> = new_vals.into_iter().collect();
            self.item_item_allowed_values_int =
                Some(match self.item_item_allowed_values_int.take() {
                    Some(cur) => cur.into_iter().filter(|v| new_set.contains(v)).collect(),
                    None => new_set.into_iter().collect(),
                });
        }
    }

    /// Validate that the merged constraints are satisfiable (§1.2.1).
    pub fn validate_satisfiable(&self) -> Result<(), ModelError> {
        if let (Some(min), Some(max)) = (self.min_value_i64, self.max_value_i64) {
            if min > max {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{}': merged INT constraints have no valid range (min {min} > max {max})", self.name)));
            }
        }
        if let (Some(min), Some(max)) = (self.min_value_f64, self.max_value_f64) {
            if min > max {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{}': merged FLOAT constraints have no valid range (min {min} > max {max})", self.name)));
            }
        }
        if let (Some(min), Some(max)) = (self.min_length, self.max_length) {
            if min > max {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{}': merged {} constraints have no valid length (minLength {min} > maxLength {max})",
                    self.name, self.param_type)));
            }
        }
        if let Some(allowed) = &self.allowed_values_str {
            if allowed.is_empty() {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{}': merged {} allowedValues have no common values",
                    self.name, self.param_type
                )));
            }
            if let Some(def) = &self.default {
                if !allowed.iter().any(|a| a == def) {
                    return Err(ModelError::Compatibility(format!(
                        "Parameter '{}': default '{}' not in merged allowedValues",
                        self.name, def
                    )));
                }
            }
        }
        if let Some(allowed) = &self.allowed_values_int {
            if allowed.is_empty() {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{}': merged INT allowedValues have no common values",
                    self.name
                )));
            }
        }
        if let Some(allowed) = &self.allowed_values_float {
            if allowed.is_empty() {
                return Err(ModelError::Compatibility(format!(
                    "Parameter '{}': merged FLOAT allowedValues have no common values",
                    self.name
                )));
            }
        }
        Ok(())
    }

    /// Check a coerced value against the merged constraints. A RANGE_EXPR
    /// `range_expr` is checked in canonical form against the lengths of the
    /// definitions whose document lists `ENV_PARAMS`, and against no lengths
    /// when none does (§2.10).
    pub fn check_constraints(&self, value: &openjd_expr::ExprValue) -> Result<(), ModelError> {
        match value {
            openjd_expr::ExprValue::Int(v) => {
                if let Some(min) = self.min_value_i64 {
                    if *v < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value {v} is less than minimum {min}",
                            self.name
                        )));
                    }
                }
                if let Some(max) = self.max_value_i64 {
                    if *v > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value {v} exceeds maximum {max}",
                            self.name
                        )));
                    }
                }
                if let Some(allowed) = &self.allowed_values_int {
                    if !allowed.contains(v) {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value {v} is not in allowed values",
                            self.name
                        )));
                    }
                }
            }
            openjd_expr::ExprValue::Float(v) => {
                let f = v.value();
                if let Some(min) = self.min_value_f64 {
                    if f < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value {f} is less than minimum {min}",
                            self.name
                        )));
                    }
                }
                if let Some(max) = self.max_value_f64 {
                    if f > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value {f} exceeds maximum {max}",
                            self.name
                        )));
                    }
                }
                if let Some(allowed) = &self.allowed_values_float {
                    if !allowed.contains(&f) {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value {f} is not in allowed values",
                            self.name
                        )));
                    }
                }
            }
            openjd_expr::ExprValue::String(v) | openjd_expr::ExprValue::Path { value: v, .. } => {
                crate::template::check_value_char_len(
                    &self.name,
                    v,
                    self.min_length,
                    self.max_length,
                )
                .map_err(ModelError::DecodeValidation)?;
                if let Some(allowed) = &self.allowed_values_str {
                    if !allowed.iter().any(|a| a == v) {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': value '{}' is not in allowed values",
                            self.name, v
                        )));
                    }
                }
            }
            openjd_expr::ExprValue::ListBool(items) => {
                if let Some(min) = self.min_length {
                    if items.len() < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} is less than minimum {min}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                if let Some(max) = self.max_length {
                    if items.len() > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} exceeds maximum {max}",
                            self.name,
                            items.len()
                        )));
                    }
                }
            }
            openjd_expr::ExprValue::ListInt(items) => {
                if let Some(min) = self.min_length {
                    if items.len() < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} is less than minimum {min}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                if let Some(max) = self.max_length {
                    if items.len() > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} exceeds maximum {max}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                for (i, v) in items.iter().enumerate() {
                    if let Some(min) = self.item_min_value_i64 {
                        if *v < min {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value {v} is less than minimum {min}",
                                self.name
                            )));
                        }
                    }
                    if let Some(max) = self.item_max_value_i64 {
                        if *v > max {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value {v} exceeds maximum {max}",
                                self.name
                            )));
                        }
                    }
                    if let Some(allowed) = &self.item_allowed_values_int {
                        if !allowed.contains(v) {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value {v} is not in allowed values",
                                self.name
                            )));
                        }
                    }
                }
            }
            openjd_expr::ExprValue::ListFloat(items) => {
                if let Some(min) = self.min_length {
                    if items.len() < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} is less than minimum {min}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                if let Some(max) = self.max_length {
                    if items.len() > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} exceeds maximum {max}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                for (i, v) in items.iter().enumerate() {
                    let f = v.value();
                    if let Some(min) = self.item_min_value_f64 {
                        if f < min {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value {f} is less than minimum {min}",
                                self.name
                            )));
                        }
                    }
                    if let Some(max) = self.item_max_value_f64 {
                        if f > max {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value {f} exceeds maximum {max}",
                                self.name
                            )));
                        }
                    }
                    if let Some(allowed) = &self.item_allowed_values_float {
                        if !allowed.contains(&f) {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value {f} is not in allowed values",
                                self.name
                            )));
                        }
                    }
                }
            }
            openjd_expr::ExprValue::ListString(items, _)
            | openjd_expr::ExprValue::ListPath(items, _, _) => {
                if let Some(min) = self.min_length {
                    if items.len() < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} is less than minimum {min}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                if let Some(max) = self.max_length {
                    if items.len() > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} exceeds maximum {max}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                for (i, s) in items.iter().enumerate() {
                    let char_len = s.chars().count();
                    if let Some(min) = self.item_min_length {
                        if char_len < min {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] length {char_len} is less than minimum {min}",
                                self.name
                            )));
                        }
                    }
                    if let Some(max) = self.item_max_length {
                        if char_len > max {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] length {char_len} exceeds maximum {max}",
                                self.name
                            )));
                        }
                    }
                    if let Some(allowed) = &self.item_allowed_values_str {
                        if !allowed.iter().any(|a| a == s) {
                            return Err(ModelError::DecodeValidation(format!(
                                "Parameter '{}': item[{i}] value '{}' is not in allowed values",
                                self.name, s
                            )));
                        }
                    }
                }
            }
            openjd_expr::ExprValue::ListList(items, _, _) => {
                if let Some(min) = self.min_length {
                    if items.len() < min {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} is less than minimum {min}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                if let Some(max) = self.max_length {
                    if items.len() > max {
                        return Err(ModelError::DecodeValidation(format!(
                            "Parameter '{}': list length {} exceeds maximum {max}",
                            self.name,
                            items.len()
                        )));
                    }
                }
                for (i, inner) in items.iter().enumerate() {
                    if let openjd_expr::ExprValue::ListInt(ints) = inner {
                        if let Some(min) = self.item_min_length {
                            if ints.len() < min {
                                return Err(ModelError::DecodeValidation(format!(
                                    "Parameter '{}': item[{i}] length {} is less than minimum {min}",
                                    self.name,
                                    ints.len()
                                )));
                            }
                        }
                        if let Some(max) = self.item_max_length {
                            if ints.len() > max {
                                return Err(ModelError::DecodeValidation(format!(
                                    "Parameter '{}': item[{i}] length {} exceeds maximum {max}",
                                    self.name,
                                    ints.len()
                                )));
                            }
                        }
                        for (j, v) in ints.iter().enumerate() {
                            if let Some(min) = self.item_item_min_value_i64 {
                                if *v < min {
                                    return Err(ModelError::DecodeValidation(format!(
                                        "Parameter '{}': item[{i}][{j}] value {v} is less than minimum {min}",
                                        self.name
                                    )));
                                }
                            }
                            if let Some(max) = self.item_item_max_value_i64 {
                                if *v > max {
                                    return Err(ModelError::DecodeValidation(format!(
                                        "Parameter '{}': item[{i}][{j}] value {v} exceeds maximum {max}",
                                        self.name
                                    )));
                                }
                            }
                            if let Some(allowed) = &self.item_item_allowed_values_int {
                                if !allowed.contains(v) {
                                    return Err(ModelError::DecodeValidation(format!(
                                        "Parameter '{}': item[{i}][{j}] value {v} is not in allowed values",
                                        self.name
                                    )));
                                }
                            }
                        }
                    }
                }
            }
            // A range_expr has no spelling but its canonical form (§2.10).
            openjd_expr::ExprValue::RangeExpr(r) => self.check_range_expr(None, r)?,
            _ => {} // BOOL — no cross-template mergeable constraints
        }
        Ok(())
    }

    /// Check a RANGE_EXPR value `r`, and its spelling as `written` when it
    /// has one (a submitted string or number, or a `default`), against the
    /// merged `minLength` and `maxLength` of the definitions whose document
    /// lists `ENV_PARAMS`, through
    /// [`check_range_expr_lengths`](crate::template::check_range_expr_lengths)
    /// (§2.10). With no such definition, no length is checked.
    pub(crate) fn check_range_expr(
        &self,
        written: Option<&str>,
        r: &openjd_expr::RangeExpr,
    ) -> Result<(), ModelError> {
        crate::template::check_range_expr_lengths(
            &self.name,
            written,
            r,
            self.env_params_min_length,
            self.env_params_max_length,
        )
        .map_err(ModelError::DecodeValidation)
    }
}

/// Coerce an `ExprValue` to the target `JobParameterType`.
pub(super) fn coerce_to_job_parameter_type(
    value: &openjd_expr::ExprValue,
    param_type: JobParameterType,
) -> Result<openjd_expr::ExprValue, String> {
    use openjd_expr::ExprValue;

    if value_matches_type(value, param_type) {
        return Ok(value.clone());
    }

    // A native list under a numeric list type: coerce element by element, through the
    // same rule as a list given as JSON text (`coerce_json_to_job_parameter_type`). The
    // other list types keep their exact-type check: a `ListPath` value is refused for
    // `LIST[STRING]` and `LIST[PATH]` by design (see `value_matches_type`).
    let numeric_list = matches!(
        param_type,
        JobParameterType::ListInt | JobParameterType::ListFloat | JobParameterType::ListListInt
    );
    if let (true, Some(element_type), Some(elements)) = (
        numeric_list,
        list_element_type(param_type),
        value.list_elements(),
    ) {
        return coerce_list_elements(&elements, element_type, coerce_native_list_element);
    }

    match (value, param_type) {
        (ExprValue::Int(i), JobParameterType::Float) => {
            return Ok(ExprValue::Float(
                openjd_expr::value::Float64::new(*i as f64)
                    .map_err(|_| format!("Cannot represent integer {i} as a finite float"))?,
            ));
        }
        (ExprValue::Float(f), JobParameterType::Int) => {
            if let Some(i) = openjd_expr::value::float_as_exact_i64(f.value()) {
                return Ok(ExprValue::Int(i));
            }
        }
        // Numeric to BOOL, decided on the number rather than on its text. The fallback
        // below coerces through the string form, and a float carries its original literal,
        // so `1.0` would arrive at the bool table as "1.0" and be refused while `1` is
        // accepted. The spec's BOOL coercion admits 1 and 0 in either numeric form -- the
        // conformance corpus asserts it for both (2.15's IntValues and FloatValues) -- so
        // decide it here and let anything else fall through to the same refusal.
        (ExprValue::Int(i), JobParameterType::Bool) if *i == 0 || *i == 1 => {
            return Ok(ExprValue::Bool(*i == 1));
        }
        (ExprValue::Float(f), JobParameterType::Bool) if f.value() == 0.0 || f.value() == 1.0 => {
            return Ok(ExprValue::Bool(f.value() == 1.0));
        }
        _ => {}
    }

    let s = match value {
        ExprValue::String(s) => s.as_str(),
        ExprValue::Int(i) => {
            return coerce_from_str(&i.to_string(), param_type);
        }
        ExprValue::Float(f) => {
            return coerce_from_str(&f.to_string(), param_type);
        }
        ExprValue::Bool(b) => {
            return coerce_from_str(if *b { "true" } else { "false" }, param_type);
        }
        other => {
            return Err(format!(
                "Cannot coerce {} to {}",
                other.type_name(),
                param_type.as_spec_str()
            ));
        }
    };
    coerce_from_str(s, param_type)
}

/// Coerce a string value to the target type.
///
/// An INT or FLOAT value is an `<intstring>` or `<floatstring>`, parsed by
/// [`openjd_expr::value::intstring_as_i64`] or
/// [`openjd_expr::ExprValue::from_str_coerce`]: white space around the number
/// is ignored (Template Schemas §7.5), and a FLOAT keeps its text without it.
/// Messages quote `s` as given.
pub(super) fn coerce_from_str(
    s: &str,
    param_type: JobParameterType,
) -> Result<openjd_expr::ExprValue, String> {
    use openjd_expr::{ExprType, ExprValue, PathFormat};
    Ok(match param_type {
        JobParameterType::Int => ExprValue::Int(
            openjd_expr::value::intstring_as_i64(s)
                .map_err(|_| format!("Value '{s}' is not a valid integer or integer string."))?,
        ),
        JobParameterType::Float => {
            ExprValue::from_str_coerce(s, &ExprType::FLOAT, PathFormat::Posix)
                .map_err(|_| format!("Value '{s}' is not a valid float."))?
        }
        JobParameterType::Bool => match s.to_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => ExprValue::Bool(true),
            "false" | "no" | "off" | "0" => ExprValue::Bool(false),
            _ => {
                return Err(format!(
                    "Value '{}' is not a valid boolean. Accepted: true/false, 1/0, yes/no, on/off.",
                    s
                ))
            }
        },
        JobParameterType::RangeExpr => match s.parse::<openjd_expr::RangeExpr>() {
            Ok(r) => ExprValue::RangeExpr(r),
            Err(e) => return Err(format!("Value '{s}' is not a valid range expression: {e}")),
        },
        JobParameterType::Path | JobParameterType::String => ExprValue::String(s.to_string()),
        JobParameterType::ListString
        | JobParameterType::ListInt
        | JobParameterType::ListFloat
        | JobParameterType::ListPath
        | JobParameterType::ListBool
        | JobParameterType::ListListInt => {
            // Try parsing the string as JSON for list parameter coercion.
            if let Ok(json_val) = serde_json::from_str::<serde_json::Value>(s) {
                coerce_json_to_job_parameter_type(&json_val, param_type)?
            } else {
                return Err(format!(
                    "Value '{s}' is not valid JSON for a list parameter."
                ));
            }
        }
    })
}

fn value_matches_type(value: &openjd_expr::ExprValue, param_type: JobParameterType) -> bool {
    use openjd_expr::ExprValue;
    matches!(
        (value, param_type),
        (
            ExprValue::String(_),
            JobParameterType::String | JobParameterType::Path
        ) | (ExprValue::Int(_), JobParameterType::Int)
            | (ExprValue::Float(_), JobParameterType::Float)
            | (ExprValue::Bool(_), JobParameterType::Bool)
            | (ExprValue::RangeExpr(_), JobParameterType::RangeExpr)
            // No `ListPath` arm: a stored `LIST[PATH]` is a `ListString` at every length.
            // A path is context-sensitive, and job parameters are settled before there is
            // a host context, so paths stay POSIX strings until template evaluation on the
            // host. `ListPath` carries a `PathFormat`, which only means something after
            // that boundary.
            | (
                ExprValue::ListString(_, _),
                JobParameterType::ListString | JobParameterType::ListPath
            )
            | (ExprValue::ListInt(_), JobParameterType::ListInt)
            | (ExprValue::ListFloat(_), JobParameterType::ListFloat)
            | (ExprValue::ListBool(_), JobParameterType::ListBool)
    )
    // No `ListList` arm: a list of lists is rebuilt element by element (see
    // `coerce_to_job_parameter_type`), so its inner lists and its element type come out
    // as `list[int]` even when it is empty or holds lists of strings.
}

/// Options controlling how PATH parameters are resolved in [`preprocess_job_parameters`].
pub struct PathParameterOptions<'a> {
    /// Directory containing the job template. Relative PATH defaults (and relative
    /// `LIST[PATH]` default elements) are joined to this.
    pub job_template_dir: &'a str,
    /// Current working directory. Relative PATH user values (and relative `LIST[PATH]`
    /// user value elements) are joined to this.
    pub current_working_dir: &'a str,
    /// How path strings are interpreted for absolute/relative checks.
    /// Use `PathFormat::host()` for local filesystem paths, or `PathFormat::Posix` /
    /// `PathFormat::Windows` when paths originate from a known platform.
    pub path_format: openjd_expr::path_mapping::PathFormat,
    /// If `false`, PATH defaults (and `LIST[PATH]` default elements) must be relative
    /// and within `job_template_dir`.
    /// If `true`, absolute defaults and `..` walk-up are permitted, and `job_template_dir`
    /// may be relative, in which case a relative default is left as written. Template
    /// validation of a document that lists `ENV_PARAMS` already rejects absolute and
    /// escaping defaults (§2.2), so for such a document the option decides only whether a
    /// relative `job_template_dir` is accepted.
    pub allow_template_dir_walk_up: bool,
    /// If `true`, URI values (`scheme://...`) in PATH parameters are preserved as-is
    /// (requires EXPR extension). If `false` with EXPR, URIs are rejected with an error.
    /// Without EXPR, this flag is ignored — URIs are treated as opaque relative strings.
    pub allow_uri_path_values: bool,
}

impl<'a> PathParameterOptions<'a> {
    /// Create options with sensible defaults: host path format, no walk-up, no URIs.
    pub fn new(job_template_dir: &'a str, current_working_dir: &'a str) -> Self {
        Self {
            job_template_dir,
            current_working_dir,
            path_format: openjd_expr::path_mapping::PathFormat::host(),
            allow_template_dir_walk_up: false,
            allow_uri_path_values: false,
        }
    }
}

/// Preprocess job parameters: validate inputs, fill defaults, check constraints.
///
/// Errors are accumulated rather than fail-fast: a single bad parameter
/// won't mask later problems. The returned `ModelError::DecodeValidation`
/// contains all collected messages joined by newlines, in this order:
///
/// 1. Per-parameter satisfiability errors (constraint conflicts after merging).
/// 2. Per-parameter input handling errors (bad coercion, constraint violations,
///    forbidden URI paths) and per-parameter default handling errors.
/// 3. A single "extra parameters" line for inputs that don't match any defined
///    parameter (Pythonish behavior: one line listing them all).
/// 4. A single "missing required" line for parameters with no value or default.
///
/// Preconditions that prevent any per-parameter work — an attachment's
/// label that cannot name its document, a non-absolute `job_template_dir`,
/// and structural failures from [`merge_job_parameter_definitions`] — still
/// fail fast, in that order. `attached` are the Environment Templates the
/// scheduler attaches, as [`create_job`](super::create_job()) takes them,
/// and every message names a document as job creation does; the labels are
/// checked first, with the rule job creation applies
/// ([`AttachedEnvironmentTemplate`]).
pub fn preprocess_job_parameters(
    job_template: &JobTemplate,
    input_values: &JobParameterInputValues,
    attached: &[AttachedEnvironmentTemplate<'_>],
    path_options: &PathParameterOptions<'_>,
) -> Result<JobParameterValues, ModelError> {
    environment_templates::check_labels(attached)?;
    let job_template_dir = path_options.job_template_dir;
    let current_working_dir = path_options.current_working_dir;
    let path_format = path_options.path_format;
    let allow_job_template_dir_walk_up = path_options.allow_template_dir_walk_up;
    let allow_uri_path_values = path_options.allow_uri_path_values;

    if !allow_job_template_dir_walk_up && !is_absolute_for_format(job_template_dir, path_format) {
        return Err(ModelError::DecodeValidation(format!(
            "The value supplied for the job template dir, {job_template_dir}, is not an absolute path. \
             It must be absolute to enforce that PATH parameter defaults are always inside the job template dir.",
        )));
    }

    let merged = merge_definitions(job_template, attached)?;

    let mut errors: Vec<String> = Vec::new();

    // openjd-cli's `check --environment` reports these lines the same way,
    // without the value checks below (crates/openjd-cli/src/check.rs).
    for param in &merged {
        if let Err(e) = param.validate_satisfiable() {
            errors.push(model_err_message(e));
        }
    }

    let mut result = JobParameterValues::new();
    let mut missing = Vec::new();

    let has_expr = job_template
        .extensions
        .as_ref()
        .is_some_and(|exts| exts.iter().any(|e| e.as_str() == "EXPR"));

    let resolver = PathResolver {
        job_template_dir,
        current_working_dir,
        path_format,
        allow_job_template_dir_walk_up,
        allow_uri_path_values,
        has_expr,
    };

    for param in &merged {
        let param_type = param.param_type;
        if let Some(input_val) = input_values.get(&param.name) {
            let coerced_opt: Option<openjd_expr::ExprValue> =
                if param.param_type == JobParameterType::Path {
                    let s = input_val.as_str_repr();
                    match resolver.resolve(&s, PathOrigin::Submitted, &param.name, None) {
                        Ok(Some(resolved)) => Some(openjd_expr::ExprValue::String(resolved)),
                        Ok(None) => Some(input_val.clone()),
                        Err(e) => {
                            errors.push(e);
                            None
                        }
                    }
                } else {
                    Some(input_val.clone())
                };
            let Some(coerced) = coerced_opt else { continue };
            // With ENV_PARAMS, a RANGE_EXPR submitted as a string is checked
            // as written too (§2.10), once it has parsed, so an invalid
            // string is reported as one. A number is written as the string
            // `coerce_to_job_parameter_type` parses it from, so `5` is
            // checked as `'5'`. (A boolean never parses as one.) A
            // `range_expr` has no spelling but its canonical form, which is
            // checked below too.
            let written = match (param_type, &coerced) {
                (JobParameterType::RangeExpr, openjd_expr::ExprValue::String(s)) => Some(s.clone()),
                (JobParameterType::RangeExpr, openjd_expr::ExprValue::Int(i)) => {
                    Some(i.to_string())
                }
                (JobParameterType::RangeExpr, openjd_expr::ExprValue::Float(f)) => {
                    Some(f.to_string())
                }
                _ => None,
            };
            let coerced = coerce_to_job_parameter_type(&coerced, param_type)
                .map_err(|e| format!("Parameter '{}': {e}", param.name))
                .and_then(|v| {
                    resolver.resolve_list_path(v, param_type, PathOrigin::Submitted, &param.name)
                });
            match coerced {
                Ok(expr_value) => {
                    let checked = match &expr_value {
                        openjd_expr::ExprValue::RangeExpr(r) => {
                            param.check_range_expr(written.as_deref(), r)
                        }
                        _ => param.check_constraints(&expr_value),
                    };
                    if let Err(e) = checked {
                        errors.push(model_err_message(e));
                    } else {
                        result.insert(
                            param.name.clone(),
                            JobParameterValue {
                                param_type,
                                value: expr_value,
                            },
                        );
                    }
                }
                Err(e) => errors.push(e),
            }
        } else if let Some(default) = &param.default {
            let value_str_opt: Option<String> = if param.param_type == JobParameterType::Path {
                match resolver.resolve(default, PathOrigin::Default, &param.name, None) {
                    Ok(resolved) => Some(resolved.unwrap_or_else(|| default.clone())),
                    Err(e) => {
                        errors.push(e);
                        None
                    }
                }
            } else {
                Some(default.clone())
            };
            let Some(value_str) = value_str_opt else {
                continue;
            };
            let coerced = coerce_from_str(&value_str, param_type)
                .map_err(|e| format!("Parameter '{}': {e}", param.name))
                .and_then(|v| {
                    resolver.resolve_list_path(v, param_type, PathOrigin::Default, &param.name)
                });
            match coerced {
                // Constraints apply to the joined default (§2.2, §2.12). `create_job`
                // re-checks job-template parameters, but only this pass sees parameters
                // contributed by environment templates.
                Ok(expr_value) => {
                    // With ENV_PARAMS, a RANGE_EXPR default is checked as
                    // written too (§2.10).
                    let checked = match &expr_value {
                        openjd_expr::ExprValue::RangeExpr(r) => {
                            param.check_range_expr(Some(&value_str), r)
                        }
                        _ => param.check_constraints(&expr_value),
                    };
                    if let Err(e) = checked {
                        errors.push(model_err_message(e));
                    } else {
                        result.insert(
                            param.name.clone(),
                            JobParameterValue {
                                param_type,
                                value: expr_value,
                            },
                        );
                    }
                }
                Err(e) => errors.push(e),
            }
        } else {
            missing.push(param.name.clone());
        }
    }

    let mut extras: Vec<&str> = input_values
        .keys()
        .filter(|k| !merged.iter().any(|p| p.name == **k))
        .map(String::as_str)
        .collect();
    if !extras.is_empty() {
        extras.sort();
        errors.push(format!(
            "Job parameter values provided for parameters that are not defined in the template: {}",
            extras.join(", ")
        ));
    }

    if !missing.is_empty() {
        missing.sort();
        errors.push(format!(
            "Values missing for required job parameters: {}",
            missing.join(", ")
        ));
    }

    if !errors.is_empty() {
        return Err(ModelError::DecodeValidation(errors.join("\n")));
    }

    Ok(result)
}

/// Extract a flat string from a `ModelError`.
///
/// `validate_satisfiable` and `check_constraints` may return either
/// `DecodeValidation` or `Compatibility` variants; both carry their
/// human-readable text directly. For other variants we fall back to
/// `Display`, which is fine because those cases don't occur in this code
/// path today.
fn model_err_message(e: ModelError) -> String {
    match e {
        ModelError::DecodeValidation(msg) | ModelError::Compatibility(msg) => msg,
        other => other.to_string(),
    }
}

/// Where a PATH value came from, which decides how a relative value is resolved (§2.2).
#[derive(Clone, Copy)]
enum PathOrigin {
    /// A value supplied at submission: a relative value is joined with the current
    /// working directory. Absolute values and walk-up are permitted.
    Submitted,
    /// The template's `default`: it must be relative, is joined with the job template
    /// directory, and must stay within it (unless walk-up is allowed).
    Default,
}

/// Applies the §2.2 PATH value rules to a scalar PATH value or to one element of a
/// `LIST[PATH]` value (§2.12 applies the same rules element-wise).
struct PathResolver<'a> {
    job_template_dir: &'a str,
    current_working_dir: &'a str,
    path_format: openjd_expr::path_mapping::PathFormat,
    allow_job_template_dir_walk_up: bool,
    allow_uri_path_values: bool,
    has_expr: bool,
}

impl PathResolver<'_> {
    /// Resolve one path string.
    ///
    /// Returns `Ok(None)` when the value is used as written (empty, absolute submitted
    /// value, permitted URI, ...), `Ok(Some(resolved))` when it was joined and
    /// lexically normalized, and `Err(message)` when it violates the rules. `index` is
    /// the element position for a `LIST[PATH]` value, and `None` for a scalar PATH.
    fn resolve(
        &self,
        s: &str,
        origin: PathOrigin,
        name: &str,
        index: Option<usize>,
    ) -> Result<Option<String>, String> {
        let fmt = self.path_format;
        if s.is_empty() {
            return Ok(None);
        }
        // Element position in the `item[i]` form `check_constraints` also uses.
        let at_item = || index.map(|i| format!(" at item[{i}]")).unwrap_or_default();
        if self.has_expr && openjd_expr::uri_path::is_uri(s) {
            // EXPR extension: URIs are never joined; whether they are accepted at all
            // is the caller's policy.
            if self.allow_uri_path_values {
                return Ok(None);
            }
            let in_defaults = if matches!(origin, PathOrigin::Default) {
                " in defaults"
            } else {
                ""
            };
            return Err(format!(
                "Parameter '{name}': URI path values are not permitted{in_defaults}. Got '{s}'{}",
                at_item()
            ));
        }
        match origin {
            PathOrigin::Submitted => {
                if is_absolute_for_format_no_uri(s, fmt) || self.current_working_dir.is_empty() {
                    return Ok(None);
                }
                let joined =
                    openjd_expr::functions::path::non_uri_join(self.current_working_dir, s, fmt);
                Ok(Some(normalize_path_str(&joined, fmt)))
            }
            PathOrigin::Default => {
                let subject = match index {
                    None => format!("The default value of PATH parameter {name}"),
                    Some(_) => format!(
                        "The default value of LIST[PATH] parameter {name}{}",
                        at_item()
                    ),
                };
                if is_absolute_for_format_no_uri(s, fmt) {
                    if self.allow_job_template_dir_walk_up {
                        return Ok(None);
                    }
                    return Err(format!(
                        "{subject} is an absolute path. Default paths must be relative, and are joined to the job template's directory."
                    ));
                }
                // Without walk-up the template dir was checked to be absolute up front;
                // with walk-up a relative template dir leaves the default as written.
                if !is_absolute_for_format(self.job_template_dir, fmt) {
                    return Ok(None);
                }
                let joined = join_for_format(self.job_template_dir, s, fmt);
                let normalized = normalize_path_str(&joined, fmt);
                if !self.allow_job_template_dir_walk_up {
                    let normalized_dir = normalize_path_str(self.job_template_dir, fmt);
                    if !path_is_within(&normalized, &normalized_dir, fmt) {
                        return Err(format!(
                            "{subject} references a path outside of the template directory. Walking up from the template directory is not permitted."
                        ));
                    }
                }
                Ok(Some(normalized))
            }
        }
    }

    /// Resolve each element of a `LIST[PATH]` value; any other type is returned as is.
    ///
    /// Every element is checked so that all bad elements are reported, not just the
    /// first. The messages are joined by newlines, matching the accumulated error
    /// format of [`preprocess_job_parameters`].
    fn resolve_list_path(
        &self,
        value: openjd_expr::ExprValue,
        param_type: JobParameterType,
        origin: PathOrigin,
        name: &str,
    ) -> Result<openjd_expr::ExprValue, String> {
        if param_type != JobParameterType::ListPath {
            return Ok(value);
        }
        // Coercion always produces a ListString for LIST[PATH]; see `value_matches_type`.
        let openjd_expr::ExprValue::ListString(items, _) = value else {
            return Ok(value);
        };
        let mut errors = Vec::new();
        let resolved: Vec<openjd_expr::ExprValue> = items
            .into_iter()
            .enumerate()
            .map(
                |(i, item)| match self.resolve(&item, origin, name, Some(i)) {
                    Ok(Some(r)) => openjd_expr::ExprValue::String(r),
                    Ok(None) => openjd_expr::ExprValue::String(item),
                    Err(e) => {
                        errors.push(e);
                        openjd_expr::ExprValue::String(item)
                    }
                },
            )
            .collect();
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        // Every element is a String, so make_list yields a ListString and cannot fail in
        // practice; openjd-expr has no public Vec<String> -> ListString constructor, and
        // the error is still propagated rather than unwrapped.
        openjd_expr::ExprValue::make_list(resolved, openjd_expr::ExprType::STRING)
            .map_err(|e| format!("Parameter '{name}': Invalid list value: {e}"))
    }
}

/// The errors template validation reports for a PATH parameter's literal default, or
/// each element of a `LIST[PATH]` parameter's literal default, in a document that lists
/// `ENV_PARAMS`: the §2.2 default rules checked with both POSIX and Windows path rules
/// (§2.2, §2.12). The caller checks that the document lists `ENV_PARAMS`; without it,
/// template validation does not apply these rules.
///
/// The Job Template's directory is not known at template validation, so each element
/// goes through [`PathResolver::resolve`], the code job creation runs, with stand-in
/// absolute directories and walk-up not permitted, whatever a caller later passes as
/// [`PathParameterOptions::allow_template_dir_walk_up`]. Each path format uses two
/// stand-ins with different names: a default that walks up out of the directory and
/// back into one of the same name (`../a/x` from `/a`) stays within that one but not
/// the other, so a default is rejected exactly when it escapes some directory. Every
/// stand-in is one component below its root, so a walk-up always reaches the root.
///
/// URIs are exempt, since `ENV_PARAMS` requires `EXPR`. Returns one message per bad
/// element: the one for POSIX paths when the element breaks the rules with them, and
/// otherwise the one for Windows paths.
pub(crate) fn path_default_errors_in_both_path_formats(
    param: &JobParameterDefinition,
) -> Vec<String> {
    use openjd_expr::path_mapping::PathFormat;
    let (name, elements): (&str, Vec<(Option<usize>, &str)>) = match param {
        JobParameterDefinition::PATH(p) => (
            p.name.as_str(),
            p.default.iter().map(|d| (None, d.as_str())).collect(),
        ),
        JobParameterDefinition::LIST_PATH(p) => (
            p.name.as_str(),
            p.default
                .iter()
                .flatten()
                .enumerate()
                .map(|(i, d)| (Some(i), d.as_str()))
                .collect(),
        ),
        _ => return Vec::new(),
    };
    const STAND_IN_DIRS: [(PathFormat, &str, [&str; 2]); 2] = [
        (PathFormat::Posix, "POSIX", ["/a", "/b"]),
        (PathFormat::Windows, "Windows", ["C:\\a", "C:\\b"]),
    ];
    let mut errors = Vec::new();
    for (index, element) in elements {
        let failure = STAND_IN_DIRS.iter().find_map(|(path_format, label, dirs)| {
            dirs.iter().find_map(|dir| {
                let resolver = PathResolver {
                    job_template_dir: dir,
                    current_working_dir: "",
                    path_format: *path_format,
                    allow_job_template_dir_walk_up: false,
                    allow_uri_path_values: true,
                    has_expr: true,
                };
                resolver
                    .resolve(element, PathOrigin::Default, name, index)
                    .err()
                    .map(|message| (message, *label))
            })
        });
        if let Some((message, label)) = failure {
            errors.push(format!(
                "{message} With the ENV_PARAMS extension, a default must follow these rules with \
                 both POSIX and Windows paths, and this one breaks them with {label} paths."
            ));
        }
    }
    errors
}

/// Check whether a path string is absolute according to the given path format.
///
/// Delegates to `openjd_expr::functions::path::is_absolute` which handles
/// URIs (`scheme://...`), UNC paths (`\\server`), POSIX (`/...`), and
/// Windows drive letters (`C:\...`).
fn is_absolute_for_format(s: &str, format: openjd_expr::path_mapping::PathFormat) -> bool {
    openjd_expr::functions::path::is_absolute(s, format)
}

/// Like `is_absolute_for_format` but does NOT recognize URIs as absolute.
/// Used for PATH parameter values when EXPR is not enabled — URIs should be
/// treated as opaque relative strings.
fn is_absolute_for_format_no_uri(s: &str, format: openjd_expr::path_mapping::PathFormat) -> bool {
    if openjd_expr::uri_path::is_uri(s) {
        return false;
    }
    openjd_expr::functions::path::is_absolute(s, format)
}

/// Join two path strings using the separator and absoluteness rules for `format`.
fn join_for_format(
    base: &str,
    relative: &str,
    format: openjd_expr::path_mapping::PathFormat,
) -> String {
    openjd_expr::functions::path::join(base, relative, format)
}

/// Normalize a path string by resolving `.` and `..` components.
/// Uses string-based logic so it works correctly regardless of host OS.
///
/// # Limitations
///
/// This is a **string-level** normalization only. It does **not** resolve
/// symlinks, so a path like `./symlink_to_parent/../secret` may normalize
/// to a location that appears to be within the base directory but actually
/// escapes it via the symlink target. Callers that use the result for
/// access-control checks (e.g. the `starts_with(normalized_dir)` guard in
/// `preprocess_job_parameters`) should be aware that filesystem-level
/// canonicalization (e.g. `std::fs::canonicalize`) is needed downstream
/// before performing actual file I/O to prevent symlink-based traversal.
///
/// Under [`PathFormat::Windows`] both `/` and `\` separate components and
/// drive-letter and UNC roots are recognized. Under POSIX only `/` is a
/// separator; a backslash is an ordinary filename character, as in Python's
/// `posixpath.normpath`.
///
/// As in `posixpath.normpath` and `ntpath.normpath`, a `..` at the root of a
/// rooted path is dropped, while a relative path keeps each `..` that has no
/// earlier component to cancel (`./a/../../x` gives `../x`), and a relative path
/// that normalizes to nothing gives `.`. A Windows drive-relative path (`C:x`)
/// keeps its drive and is otherwise relative (`C:a\..\..\x` gives `C:..\x`).
fn normalize_path_str(path: &str, format: openjd_expr::path_mapping::PathFormat) -> String {
    use openjd_expr::path_mapping::PathFormat;
    let is_windows = format == PathFormat::Windows;
    let sep = if is_windows { '\\' } else { '/' };
    let is_sep = |c: char| c == '/' || (is_windows && c == '\\');
    let bytes = path.as_bytes();
    let has_drive =
        is_windows && bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';

    // Detect and preserve the prefix: the root of a rooted path, or the drive of a
    // drive-relative path.
    let (root, rest, min_components, rooted) = if has_drive
        && bytes.len() >= 3
        && is_sep(bytes[2] as char)
    {
        // Windows drive root: "C:\" or "C:/"
        let root = format!("{}:{sep}", path.chars().next().unwrap());
        (root, &path[3..], 0, true)
    } else if has_drive {
        // Windows drive-relative: "C:x"
        (path[..2].to_string(), &path[2..], 0, false)
    } else if is_windows && bytes.len() >= 2 && is_sep(bytes[0] as char) && is_sep(bytes[1] as char)
    {
        // UNC path — server and share components must be preserved
        (format!("{sep}{sep}"), &path[2..], 2, true)
    } else if !is_windows && path.starts_with("//") && !path.starts_with("///") {
        // POSIX permits an implementation-defined meaning for exactly two leading
        // slashes; preserve them as posixpath.normpath does.
        ("//".to_string(), &path[2..], 0, true)
    } else if path.starts_with(is_sep) {
        (sep.to_string(), &path[1..], 0, true)
    } else {
        (String::new(), path, 0, false)
    };

    let mut components: Vec<&str> = Vec::new();
    for part in rest.split(is_sep) {
        match part {
            ".." => {
                if components.len() > min_components && components.last() != Some(&"..") {
                    components.pop();
                } else if !rooted {
                    components.push(part);
                }
            }
            "." | "" => {}
            _ => components.push(part),
        }
    }
    if root.is_empty() && components.is_empty() {
        return ".".to_string();
    }
    format!("{root}{}", components.join(&sep.to_string()))
}

/// Return `true` if `path` is `base` itself or a descendant of `base`.
///
/// Both arguments must already be normalized (see [`normalize_path_str`]).
/// This is a **path-component-aware** containment check, not a raw string
/// prefix check: `/a/job1` contains `/a/job1/sub` but does **not** contain the
/// sibling `/a/job10`. It matches the Python reference's use of
/// `Path.is_relative_to` and is what enforces the `allow_template_dir_walk_up`
/// restriction, so a plain `str::starts_with` here would let a default like
/// `../job1-sibling` escape into a sibling directory.
fn path_is_within(path: &str, base: &str, format: openjd_expr::path_mapping::PathFormat) -> bool {
    use openjd_expr::path_mapping::PathFormat;
    let sep = match format {
        PathFormat::Windows => '\\',
        PathFormat::Posix | PathFormat::Uri => '/',
    };
    // Exact match — the path resolves to the base directory itself.
    if path == base {
        return true;
    }
    // Descendant — `path` must start with `base` followed by a separator so
    // that only whole-component boundaries match. A `base` that already ends
    // in a separator (e.g. a filesystem root like "/" or "C:\") needs no extra
    // separator inserted.
    if base.ends_with(sep) {
        path.starts_with(base)
    } else {
        path.starts_with(&format!("{base}{sep}"))
    }
}

/// The element type of a list parameter type, or `None` for a scalar type.
///
/// `LIST[LIST[INT]]` yields `LIST[INT]`, so nesting is handled by the same recursion
/// rather than a special case.
pub(crate) fn list_element_type(param_type: JobParameterType) -> Option<JobParameterType> {
    Some(match param_type {
        JobParameterType::ListString => JobParameterType::String,
        JobParameterType::ListPath => JobParameterType::Path,
        JobParameterType::ListInt => JobParameterType::Int,
        JobParameterType::ListFloat => JobParameterType::Float,
        JobParameterType::ListBool => JobParameterType::Bool,
        JobParameterType::ListListInt => JobParameterType::ListInt,
        _ => return None,
    })
}

/// Convert a `serde_json::Value` to an `ExprValue` of the declared parameter type.
///
/// [`json_to_expr_value`] maps JSON onto `ExprValue` variants structurally, so a JSON `1`
/// becomes an `Int` whatever the parameter declared. That is not enough on its own: a
/// `LIST[BOOL]` of `[1, 0]` has to end up a list of `Bool`, since anything downstream that
/// asks for the value at its declared type gets `Cannot coerce int to bool` from the
/// expression engine, which is right to refuse a lossy conversion.
///
/// So each leaf is coerced to the declared type through [`coerce_to_job_parameter_type`],
/// the same path the scalar types take. `LIST[T]` therefore accepts exactly what `T`
/// accepts, by construction rather than by a parallel table. A leaf that already matches
/// its type is returned untouched. The one exception is an INT leaf given as a JSON
/// number, which is read by the template's rule, `numeric::json_number_as_i64`, because
/// the `f64` serde_json gives for a number outside the 64-bit range can be in it: the JSON
/// `-9223372036854775809` reads as exactly -2^63. So the JSON number
/// `-9223372036854775808.0` is refused, while a native `Float` of -2^63 is accepted.
///
/// A value that is not a list where a list type is declared is an error: the declared type
/// is the only thing that can say so, and no later stage checks it.
pub(crate) fn coerce_json_to_job_parameter_type(
    val: &serde_json::Value,
    param_type: JobParameterType,
) -> Result<openjd_expr::ExprValue, String> {
    match (val, list_element_type(param_type)) {
        // A list parameter: recurse, carrying the element type down. LIST[LIST[INT]]
        // recurses twice and reaches the Int arm at the leaves.
        (serde_json::Value::Array(arr), Some(element_type)) => {
            coerce_list_elements(arr, element_type, coerce_json_to_job_parameter_type)
        }
        // A list type whose value is not a list. Refused here because nothing downstream
        // does: `check_constraints` has no arm for a scalar under a list type, so passing it
        // through leaves a value that contradicts its own declared type.
        (other, Some(_)) => Err(format!(
            "Value is not a list for parameter type {}. Got {}.",
            param_type.as_spec_str(),
            json_type_name(other)
        )),
        // An INT leaf given as a JSON number is read by the template's rule
        // (`numeric::json_number_as_i64`), which refuses a number outside the
        // 64-bit range rather than reading the `f64` serde_json gives for it:
        // `-9223372036854775809` reads as exactly -2^63.
        (serde_json::Value::Number(n), None) if param_type == JobParameterType::Int => {
            crate::numeric::json_number_as_i64(n)
                .map(openjd_expr::ExprValue::Int)
                .map_err(|_| format!("Value '{n}' is not a valid integer or integer string."))
        }
        // A leaf: convert by JSON type, then coerce to what the parameter declared.
        (other, None) => {
            let value = json_to_expr_value(other)?;
            coerce_to_job_parameter_type(&value, param_type)
        }
    }
}

/// Coerce each element of a list value to `element_type` with `coerce`, and build the
/// list.
///
/// The one place list elements are coerced: a list given as JSON text passes
/// [`coerce_json_to_job_parameter_type`], and a native list under `LIST[INT]`,
/// `LIST[FLOAT]` or `LIST[LIST[INT]]` passes [`coerce_native_list_element`]. Both end
/// at [`coerce_to_job_parameter_type`] for each leaf (an INT leaf given as a JSON number
/// at `numeric::json_number_as_i64`), so for those types a native list and the same list
/// as JSON text give the same value. Three differences remain: a native path element is
/// refused under an INT or FLOAT element type (`Cannot coerce path to INT`), while the
/// same text as a JSON string is a number; a JSON number is read as an `f64`, so a native
/// float keeps a spelling (`1.50`) that the JSON number `1.50` does not; and the JSON
/// number `-9223372036854775808.0` is refused under INT, while a native `Float` of -2^63 is
/// read as `i64::MIN`. The values compare equal, but an error quotes each form's text (`'1.50'`
/// against `'1.5'`).
/// A numeric string element is a number with the white space around it ignored
/// (Template Schemas §7.5), and a FLOAT string keeps its spelling.
///
/// An error names the element: `item[1]: ...`, or `item[1][0]: ...` for a
/// `LIST[LIST[INT]]` leaf.
fn coerce_list_elements<T>(
    elements: &[T],
    element_type: JobParameterType,
    coerce: impl Fn(&T, JobParameterType) -> Result<openjd_expr::ExprValue, String>,
) -> Result<openjd_expr::ExprValue, String> {
    let elements: Vec<openjd_expr::ExprValue> = elements
        .iter()
        .enumerate()
        .map(|(i, element)| {
            coerce(element, element_type).map_err(|e| match e.strip_prefix(ITEM_PREFIX) {
                // A nested element's error: extend its index path.
                Some(rest) => format!("{ITEM_PREFIX}{i}][{rest}"),
                None => format!("{ITEM_PREFIX}{i}]: {e}"),
            })
        })
        .collect::<Result<_, _>>()?;
    // The hint types an empty list only, so it must name the variant the elements
    // above produce. A PATH element coerces to an `ExprValue::String`, because a
    // job parameter stores a path as a string -- see `value_matches_type` -- so
    // `STRING` is the hint for `LIST[PATH]`. `PATH` here gave the empty case a
    // `ListPath`, a second representation. Issue #389.
    let hint = match element_type {
        JobParameterType::Path => openjd_expr::ExprType::STRING,
        other => other.expr_type(),
    };
    openjd_expr::ExprValue::make_list(elements, hint)
        .map_err(|e| format!("Invalid list value: {e}"))
}

/// How [`coerce_list_elements`] starts an error's element index path.
const ITEM_PREFIX: &str = "item[";

/// Coerce one element of a native list value, the counterpart of
/// [`coerce_json_to_job_parameter_type`] for a list element.
///
/// A non-list element under a list element type (`LIST[LIST[INT]]`) is refused, as it
/// is in JSON text. [`coerce_to_job_parameter_type`] would instead read a string
/// element as JSON text, which only a whole value given as text should be.
fn coerce_native_list_element(
    value: &openjd_expr::ExprValue,
    element_type: JobParameterType,
) -> Result<openjd_expr::ExprValue, String> {
    use openjd_expr::ExprValue;
    if list_element_type(element_type).is_some() && !value.is_list() {
        let got = match value {
            ExprValue::String(_) | ExprValue::Path { .. } => "a string",
            ExprValue::Int(_) | ExprValue::Float(_) => "a number",
            ExprValue::Bool(_) => "a boolean",
            ExprValue::Null => "null",
            // e.g. `range_expr`, which only a hand-built list of lists can hold.
            other => other.type_name(),
        };
        return Err(format!(
            "Value is not a list for parameter type {}. Got {got}.",
            element_type.as_spec_str()
        ));
    }
    coerce_to_job_parameter_type(value, element_type)
}

/// The JSON type of `val`, for diagnostics.
fn json_type_name(val: &serde_json::Value) -> &'static str {
    match val {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "a boolean",
        serde_json::Value::Number(_) => "a number",
        serde_json::Value::String(_) => "a string",
        serde_json::Value::Array(_) => "a list",
        serde_json::Value::Object(_) => "an object",
    }
}

/// Convert a serde_json::Value to an ExprValue.
///
/// Structural only: the caller's declared type is not consulted. Prefer
/// [`coerce_json_to_job_parameter_type`] when the declared type is known.
pub(super) fn json_to_expr_value(
    val: &serde_json::Value,
) -> Result<openjd_expr::ExprValue, String> {
    match val {
        serde_json::Value::Null => {
            Err("Unexpected null in parameter value. List elements must be strings, integers, floats, or booleans.".to_string())
        }
        serde_json::Value::Bool(b) => Ok(openjd_expr::ExprValue::Bool(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(openjd_expr::ExprValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                openjd_expr::value::Float64::new(f)
                    .map(openjd_expr::ExprValue::Float)
                    .map_err(|_| format!("Float value {f} is not finite"))
            } else {
                Ok(openjd_expr::ExprValue::String(n.to_string()))
            }
        }
        serde_json::Value::String(s) => Ok(openjd_expr::ExprValue::String(s.clone())),
        serde_json::Value::Array(arr) => {
            let elements: Vec<openjd_expr::ExprValue> = arr
                .iter()
                .map(json_to_expr_value)
                .collect::<Result<_, _>>()?;
            openjd_expr::ExprValue::make_list(elements, openjd_expr::ExprType::NULLTYPE)
                .map_err(|e| format!("Invalid list value: {e}"))
        }
        serde_json::Value::Object(_) => {
            Err("Unexpected JSON object in parameter value. List elements must be strings, integers, floats, or booleans.".to_string())
        }
    }
}

/// Build a symbol table from processed job parameter values.
pub fn build_symbol_table(params: &JobParameterValues) -> Result<SymbolTable, ModelError> {
    let mut symtab = SymbolTable::new();
    for (name, pv) in params {
        // PATH and LIST[PATH] Param.* are excluded from the template-scope symtab.
        // They are host-context only (concrete values depend on session-time path mapping).
        let is_path = matches!(
            pv.param_type,
            JobParameterType::Path | JobParameterType::ListPath
        );
        if !is_path {
            symtab.set(&format!("Param.{name}"), pv.value.clone())?;
        }

        let raw_value = match pv.param_type {
            JobParameterType::Path => match &pv.value {
                openjd_expr::ExprValue::String(s) => openjd_expr::ExprValue::String(s.clone()),
                openjd_expr::ExprValue::Path { value, .. } => {
                    openjd_expr::ExprValue::String(value.clone())
                }
                _ => pv.value.clone(),
            },
            JobParameterType::ListPath => {
                if let openjd_expr::ExprValue::ListString(ref elements, _) = pv.value {
                    openjd_expr::ExprValue::ListString(elements.clone(), 0)
                } else if let openjd_expr::ExprValue::ListPath(ref elements, _, _) = pv.value {
                    openjd_expr::ExprValue::ListString(elements.clone(), 0)
                } else {
                    pv.value.clone()
                }
            }
            _ => pv.value.clone(),
        };
        symtab.set(&format!("RawParam.{name}"), raw_value)?;
    }
    Ok(symtab)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openjd_expr::path_mapping::PathFormat;

    #[test]
    fn normalize_unc_dotdot_preserves_server_share() {
        // \\server\share\.. should not pop below the server\share components
        let result = normalize_path_str(r"\\server\share\..", PathFormat::Windows);
        assert_eq!(
            result, r"\\server\share",
            "UNC path should preserve server\\share: got {result}"
        );
    }

    #[test]
    fn normalize_unc_double_dotdot_preserves_server_share() {
        let result = normalize_path_str(r"\\server\share\a\..\..", PathFormat::Windows);
        assert_eq!(result, r"\\server\share", "got {result}");
    }

    #[test]
    fn normalize_unc_excessive_dotdot_preserves_server_share() {
        // More .. than components should clamp at server\share
        let result = normalize_path_str(r"\\server\share\..\..\..\..", PathFormat::Windows);
        assert_eq!(result, r"\\server\share", "got {result}");
    }

    #[test]
    fn normalize_posix_treats_backslash_as_filename_character() {
        // Matches posixpath.normpath: only '/' separates components under POSIX.
        assert_eq!(
            normalize_path_str(r"/cwd/C:\foo\..\bar", PathFormat::Posix),
            r"/cwd/C:\foo\..\bar"
        );
        assert_eq!(
            normalize_path_str("/cwd/./a/../b", PathFormat::Posix),
            "/cwd/b"
        );
        assert_eq!(
            normalize_path_str("//srv/./x", PathFormat::Posix),
            "//srv/x"
        );
        assert_eq!(
            normalize_path_str("///srv/./x", PathFormat::Posix),
            "/srv/x"
        );
    }

    #[test]
    fn normalize_relative_posix_matches_posixpath_normpath() {
        // Expected values are posixpath.normpath's.
        for (path, expected) in [
            (".", "."),
            ("./.", "."),
            ("a/..", "."),
            ("./sub/..", "."),
            ("..", ".."),
            ("./../x", "../x"),
            ("./a/../../x", "../x"),
            ("../..", "../.."),
            ("../a/../b", "../b"),
            ("a/../../b/../..", "../.."),
            ("a/b/../c/", "a/c"),
            (r"..\x", r"..\x"),
        ] {
            assert_eq!(
                normalize_path_str(path, PathFormat::Posix),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn normalize_relative_windows_matches_ntpath_normpath() {
        // Expected values are ntpath.normpath's. A drive-relative path (`C:x`) keeps its
        // drive and is otherwise relative.
        for (path, expected) in [
            (".", "."),
            (r"a\..", "."),
            (r"..\x", r"..\x"),
            (r".\a\..\..\x", r"..\x"),
            ("a/../../x", r"..\x"),
            (r"..\..", r"..\.."),
            (r"C:a\..", "C:"),
            (r"C:a\..\..\x", r"C:..\x"),
            (r"C:..\x", r"C:..\x"),
        ] {
            assert_eq!(
                normalize_path_str(path, PathFormat::Windows),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn normalize_rooted_drops_dotdot_at_root() {
        // Expected values are posixpath.normpath's and ntpath.normpath's.
        assert_eq!(normalize_path_str("/..", PathFormat::Posix), "/");
        assert_eq!(normalize_path_str("/../x", PathFormat::Posix), "/x");
        assert_eq!(normalize_path_str("//../x", PathFormat::Posix), "//x");
        assert_eq!(normalize_path_str(r"C:\..\x", PathFormat::Windows), r"C:\x");
        assert_eq!(normalize_path_str(r"\..\x", PathFormat::Windows), r"\x");
    }

    #[test]
    fn normalize_windows_accepts_both_separators() {
        assert_eq!(
            normalize_path_str(r"C:\cwd/./a\..\b", PathFormat::Windows),
            r"C:\cwd\b"
        );
    }

    #[test]
    fn path_is_within_accepts_descendant_and_self() {
        assert!(path_is_within("/a/job1", "/a/job1", PathFormat::Posix));
        assert!(path_is_within("/a/job1/sub", "/a/job1", PathFormat::Posix));
        assert!(path_is_within(
            "/a/job1/sub/deep",
            "/a/job1",
            PathFormat::Posix
        ));
    }

    #[test]
    fn path_is_within_rejects_prefix_sibling() {
        // Sibling whose name extends the base name must NOT be considered inside.
        assert!(!path_is_within("/a/job10", "/a/job1", PathFormat::Posix));
        assert!(!path_is_within(
            "/tmp/templates/job1-sibling",
            "/tmp/templates/job1",
            PathFormat::Posix
        ));
    }

    #[test]
    fn path_is_within_root_base() {
        // A filesystem root already ends in a separator.
        assert!(path_is_within("/sub", "/", PathFormat::Posix));
        assert!(path_is_within("/", "/", PathFormat::Posix));
    }

    #[test]
    fn path_is_within_windows() {
        assert!(path_is_within(
            r"C:\templates\job1\sub",
            r"C:\templates\job1",
            PathFormat::Windows
        ));
        assert!(!path_is_within(
            r"C:\templates\job1-sibling",
            r"C:\templates\job1",
            PathFormat::Windows
        ));
    }

    #[test]
    fn coerce_int_to_float_returns_ok() {
        let val = openjd_expr::ExprValue::Int(42);
        let result = coerce_to_job_parameter_type(&val, JobParameterType::Float);
        assert!(result.is_ok(), "int-to-float coercion should succeed");
        match result.unwrap() {
            openjd_expr::ExprValue::Float(f) => assert_eq!(f.value(), 42.0),
            other => panic!("expected Float, got {other:?}"),
        }
    }

    #[test]
    fn coerce_large_int_to_float_returns_ok() {
        // Large i64 that loses precision as f64 but is still finite
        let val = openjd_expr::ExprValue::Int(i64::MAX);
        let result = coerce_to_job_parameter_type(&val, JobParameterType::Float);
        assert!(result.is_ok(), "large int-to-float coercion should succeed");
    }

    /// `LIST[T]` must accept exactly what `T` accepts.
    ///
    /// The regression these cover: list elements were built from their JSON type and the
    /// declared element type was never consulted, so a `LIST[BOOL]` of `[1, 0]` became a
    /// list of `Int`. Scalar `BOOL` accepted `1` all along, so one type behaved two ways.
    mod list_elements_coerce_to_the_declared_type {
        use super::*;
        use openjd_expr::ExprValue;

        /// Every list type, its element type, and a value written in the element type's
        /// alternative accepted form rather than its canonical one.
        fn coerce(json: &str, param_type: JobParameterType) -> Result<ExprValue, String> {
            let value: serde_json::Value = serde_json::from_str(json).expect("test json");
            coerce_json_to_job_parameter_type(&value, param_type)
        }

        #[test]
        fn list_bool_accepts_every_form_scalar_bool_accepts() {
            // The scalar table is true/false, 1/0, yes/no, on/off, case insensitive. Each
            // of these is a LIST[BOOL] default the spec permits.
            for json in [
                "[true, false]",
                "[1, 0]",
                "[1.0, 0.0]",
                r#"["true", "false"]"#,
                r#"["yes", "no"]"#,
                r#"["on", "off"]"#,
                r#"["1", "0"]"#,
                r#"["TRUE", "False"]"#,
                r#"[true, 1, "yes", 0.0, "off"]"#,
            ] {
                let result = coerce(json, JobParameterType::ListBool);
                let value = result.unwrap_or_else(|e| panic!("{json} rejected: {e}"));
                match value {
                    ExprValue::ListBool(_) => {}
                    other => panic!("{json} produced {other:?}, expected ListBool"),
                }
            }
        }

        #[test]
        fn list_bool_preserves_each_elements_truth_value() {
            // Coercing the type must not flatten the values: mixed forms keep their sense.
            let value = coerce(
                r#"[true, 1, "yes", 0.0, "off"]"#,
                JobParameterType::ListBool,
            )
            .expect("mixed forms should coerce");
            match value {
                ExprValue::ListBool(items) => {
                    assert_eq!(items, vec![true, true, true, false, false]);
                }
                other => panic!("expected ListBool, got {other:?}"),
            }
        }

        #[test]
        fn list_bool_still_rejects_a_value_that_is_not_boolean_at_all() {
            let error = coerce(r#"["maybe"]"#, JobParameterType::ListBool)
                .expect_err("'maybe' is not a boolean");
            assert!(
                error.contains("not a valid boolean"),
                "expected the scalar bool diagnostic, got: {error}"
            );
        }

        #[test]
        fn list_int_accepts_int_strings_as_scalar_int_does() {
            match coerce(r#"["1", "2"]"#, JobParameterType::ListInt).expect("int strings") {
                ExprValue::ListInt(items) => assert_eq!(items, vec![1, 2]),
                other => panic!("expected ListInt, got {other:?}"),
            }
        }

        #[test]
        fn list_int_rejects_a_non_integer_element() {
            let error =
                coerce(r#"["x"]"#, JobParameterType::ListInt).expect_err("'x' is not an int");
            assert!(
                error.contains("not a valid integer"),
                "expected the scalar int diagnostic, got: {error}"
            );
        }

        #[test]
        fn list_float_accepts_ints_and_float_strings() {
            match coerce(r#"[1, "2.5", 3.5]"#, JobParameterType::ListFloat).expect("floats") {
                ExprValue::ListFloat(items) => {
                    let values: Vec<f64> = items.iter().map(|f| f.value()).collect();
                    assert_eq!(values, vec![1.0, 2.5, 3.5]);
                }
                other => panic!("expected ListFloat, got {other:?}"),
            }
        }

        #[test]
        fn list_float_rejects_a_non_numeric_element() {
            // Same shape as the LIST[INT] and LIST[BOOL] rejection tests: the element gets the
            // scalar type's diagnostic, so a list is no more permissive than its element type.
            let err = coerce(r#"[1.0, "abc"]"#, JobParameterType::ListFloat)
                .expect_err("\"abc\" is not a float and must be refused");
            assert!(
                err.contains("float"),
                "expected the scalar float diagnostic, got: {err}"
            );
        }

        #[test]
        fn list_string_and_list_path_take_strings_unchanged() {
            for param_type in [JobParameterType::ListString, JobParameterType::ListPath] {
                match coerce(r#"["a", "b"]"#, param_type).expect("strings") {
                    ExprValue::ListString(items, _) => assert_eq!(items, vec!["a", "b"]),
                    other => panic!("expected ListString for {param_type:?}, got {other:?}"),
                }
            }
        }

        #[test]
        fn list_list_int_recurses_to_its_leaves() {
            // LIST[LIST[INT]] has to coerce two levels down, which is why the element type
            // is threaded through the recursion rather than special-cased.
            match coerce(r#"[["1", 2], [3]]"#, JobParameterType::ListListInt).expect("nested") {
                ExprValue::ListList(items, _, _) => {
                    assert_eq!(items.len(), 2);
                    match &items[0] {
                        ExprValue::ListInt(inner) => assert_eq!(*inner, vec![1, 2]),
                        other => panic!("expected inner ListInt, got {other:?}"),
                    }
                }
                other => panic!("expected ListList, got {other:?}"),
            }
        }

        #[test]
        fn a_scalar_under_a_list_type_is_refused() {
            // A list type needs a list. Nothing downstream checks this -- check_constraints has
            // no arm for a scalar under a list type -- so a value that parses as a JSON scalar
            // has to be refused here or it survives as a value contradicting its own type.
            for (json, param_type, expected_got) in [
                ("5", JobParameterType::ListInt, "a number"),
                ("true", JobParameterType::ListBool, "a boolean"),
                (r#""abc""#, JobParameterType::ListString, "a string"),
                ("1.5", JobParameterType::ListFloat, "a number"),
                (r#""/tmp""#, JobParameterType::ListPath, "a string"),
                ("7", JobParameterType::ListListInt, "a number"),
            ] {
                let err = coerce(json, param_type).expect_err(&format!(
                    "{json} must be refused for {param_type:?}, which needs a list"
                ));
                assert!(
                    err.contains("is not a list") && err.contains(expected_got),
                    "{json} for {param_type:?} gave an unhelpful diagnostic: {err}"
                );
            }
        }

        #[test]
        fn empty_list_is_accepted_for_every_list_type() {
            // An empty list has no elements to infer from, so the hint is the only thing that
            // can type it. Assert the variant rather than just is_ok(): an untyped ListList
            // parses too, and would hide a LIST[T] that is not a list of T. LIST[PATH] is a
            // ListString, the same variant its non-empty form produces.
            for param_type in [
                JobParameterType::ListString,
                JobParameterType::ListPath,
                JobParameterType::ListInt,
                JobParameterType::ListFloat,
                JobParameterType::ListBool,
                JobParameterType::ListListInt,
            ] {
                let value = coerce("[]", param_type)
                    .unwrap_or_else(|e| panic!("empty list rejected for {param_type:?}: {e}"));
                let typed = match (&value, param_type) {
                    (
                        ExprValue::ListString(v, _),
                        JobParameterType::ListString | JobParameterType::ListPath,
                    ) => v.is_empty(),
                    (ExprValue::ListInt(v), JobParameterType::ListInt) => v.is_empty(),
                    (ExprValue::ListFloat(v), JobParameterType::ListFloat) => v.is_empty(),
                    (ExprValue::ListBool(v), JobParameterType::ListBool) => v.is_empty(),
                    (ExprValue::ListList(v, _, _), JobParameterType::ListListInt) => v.is_empty(),
                    _ => false,
                };
                assert!(
                    typed,
                    "empty list for {param_type:?} arrived as {value:?}, which is not the \
                     variant its non-empty form produces"
                );
            }
        }

        #[test]
        fn scalar_bool_accepts_the_same_numeric_forms_as_list_bool() {
            // The numeric arms live in coerce_to_job_parameter_type, which scalars use too, so this is the
            // one place a scalar type's behaviour does change: a scalar BOOL given the float
            // 1.0 was refused before, because Float64 keeps the original literal and "1.0" is
            // not in the string bool table. Int 1 was already accepted through that table.
            // Pinned here so the widening is deliberate and stays symmetric with LIST[BOOL].
            for (value, expected) in [
                (ExprValue::Int(1), true),
                (ExprValue::Int(0), false),
                (
                    ExprValue::Float(openjd_expr::value::Float64::new(1.0).unwrap()),
                    true,
                ),
                (
                    ExprValue::Float(openjd_expr::value::Float64::new(0.0).unwrap()),
                    false,
                ),
            ] {
                let got = coerce_to_job_parameter_type(&value, JobParameterType::Bool)
                    .unwrap_or_else(|e| panic!("{value:?} rejected for scalar BOOL: {e}"));
                assert_eq!(
                    got,
                    ExprValue::Bool(expected),
                    "{value:?} coerced to the wrong boolean"
                );
            }

            // Only 1 and 0 are admitted. Anything else falls through to the same refusal
            // as before, so this is not a blanket numeric-to-bool conversion.
            for value in [
                ExprValue::Int(2),
                ExprValue::Int(-1),
                ExprValue::Float(openjd_expr::value::Float64::new(0.5).unwrap()),
                ExprValue::Float(openjd_expr::value::Float64::new(2.0).unwrap()),
            ] {
                assert!(
                    coerce_to_job_parameter_type(&value, JobParameterType::Bool).is_err(),
                    "{value:?} is not a boolean and must be refused for scalar BOOL"
                );
            }
        }

        #[test]
        fn scalar_types_take_the_untyped_element_path() {
            // list_element_type returns None for them, so they skip the element recursion
            // entirely and go straight to the declared type's own coercion.
            assert!(list_element_type(JobParameterType::Bool).is_none());
            assert!(list_element_type(JobParameterType::Int).is_none());
            assert!(list_element_type(JobParameterType::Float).is_none());
            assert!(list_element_type(JobParameterType::String).is_none());
            assert!(list_element_type(JobParameterType::Path).is_none());
            assert!(list_element_type(JobParameterType::RangeExpr).is_none());
        }

        #[test]
        fn every_list_type_has_an_element_type() {
            // Pin the whole set: a list type added without a mapping falls back to the
            // untyped path, where its elements silently keep their JSON types.
            for (param_type, expected) in [
                (JobParameterType::ListString, JobParameterType::String),
                (JobParameterType::ListPath, JobParameterType::Path),
                (JobParameterType::ListInt, JobParameterType::Int),
                (JobParameterType::ListFloat, JobParameterType::Float),
                (JobParameterType::ListBool, JobParameterType::Bool),
                (JobParameterType::ListListInt, JobParameterType::ListInt),
            ] {
                assert_eq!(
                    list_element_type(param_type),
                    Some(expected),
                    "{param_type:?} must declare its element type"
                );
            }
        }
    }
}
