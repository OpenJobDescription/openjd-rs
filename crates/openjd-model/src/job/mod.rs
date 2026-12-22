// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Instantiated job types — the result of `create_job()`.
//!
//! These types represent a fully resolved job where all format strings
//! have been evaluated and template variables substituted. Contrast with
//! `crate::template` which holds the unresolved template types.
//!
//! # Equality and hashing
//!
//! All types in this module implement `PartialEq` and `Hash` with the
//! invariant `a == b ⇒ hash(a) == hash(b)`. Equality is structural on
//! the *created job*, not the source template: derived state such as
//! `resolved_symtab` participates, and since its transport format
//! preserves original float literals, jobs created from `1.0` vs `1.00`
//! parameter values compare unequal. Map-typed fields (`IndexMap`,
//! `HashMap`) compare order-insensitively, so their `Hash` impls are
//! written by hand to hash entries sorted by key. `f64` fields hash via
//! `to_bits()` after normalizing `-0.0` to `0.0`, consistent with
//! `-0.0 == 0.0`. Types with `f64` fields implement `PartialEq` but not
//! `Eq`.

pub mod create_job;
mod environment_status;
pub mod step_dependency_graph;
pub mod step_param_space;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use indexmap::IndexMap;
use openjd_expr::format_string::FormatString;
use openjd_expr::symbol_table::SerializedSymbolTable;
use openjd_expr::value::Float64;
use openjd_expr::ExprValue;
use openjd_expr::RangeExpr;
use serde::{Deserialize, Serialize};

use crate::types::{EndOfLine, FileType};

pub use environment_status::{
    DiscardedHostRequirement, EnvironmentScope, EnvironmentStatus, HostRequirementKind,
    OptionalEntryNotFound, StepEnvironmentStatus, StepEnvironmentStatuses, SupersedingEnvironment,
};

use crate::template::RangeConstraint;
use crate::types::JobParameterType;

/// Hash the entries of a string-keyed map sorted by key, so that maps
/// that compare equal (order-insensitively) hash identically regardless
/// of insertion order.
fn hash_map_entries<K: AsRef<str>, V: Hash, H: Hasher>(
    entries: impl Iterator<Item = (K, V)>,
    state: &mut H,
) {
    let mut entries: Vec<_> = entries.collect();
    entries.sort_unstable_by(|(a, _), (b, _)| a.as_ref().cmp(b.as_ref()));
    entries.len().hash(state);
    for (k, v) in entries {
        k.as_ref().hash(state);
        v.hash(state);
    }
}

/// Hash an `f64` via its bit pattern, normalizing `-0.0` to `0.0` so the
/// hash is consistent with `-0.0 == 0.0` under `PartialEq`.
fn hash_f64<H: Hasher>(v: f64, state: &mut H) {
    let v = if v == 0.0 { 0.0 } else { v };
    v.to_bits().hash(state);
}

/// A fully instantiated job — all format strings resolved, parameters bound.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct Job {
    pub name: String,
    pub description: Option<String>,
    pub extensions: Option<Vec<crate::types::ModelExtension>>,
    /// The job's parameters, keyed by name: the entries `create_job` was
    /// given for the job template's parameters, in definition order, then
    /// any other entry (such as one an environment template contributes) in
    /// byte-wise name order.
    pub parameters: IndexMap<String, JobParameter>,
    pub steps: Vec<Step>,
    pub job_environments: Option<Vec<Environment>>,
    /// The document that declares each entry of
    /// [`job_environments`](Self::job_environments), index for index
    /// (Template Schemas §1.1 item 7, §7.4):
    /// [`Document::EnvironmentTemplate`] for an Environment Template
    /// attached to the submission, whose Environments come first, and
    /// [`Document::JobTemplate`] for the Job Template's own. `None` when no
    /// Environment Template is attached, so that every entry is the Job
    /// Template's; then it is not serialized.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_environment_documents: Option<Vec<Document>>,
}

/// Manual because `IndexMap` has no `Hash`; parameters hash as
/// key-sorted entries to match `IndexMap`'s order-insensitive equality.
impl Hash for Job {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.description.hash(state);
        self.extensions.hash(state);
        hash_map_entries(self.parameters.iter(), state);
        self.steps.hash(state);
        self.job_environments.hash(state);
        self.job_environment_documents.hash(state);
    }
}

/// A resolved job parameter (name + type + bound value).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct JobParameter {
    pub name: String,
    pub param_type: JobParameterType,
    pub value: ExprValue,
}

/// A fully instantiated step.
#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct Step {
    pub name: String,
    pub description: Option<String>,
    pub script: StepScript,
    /// The Step's `stepEnvironments` that its Sessions enter, in written
    /// order. Job creation leaves out one whose own `enableIf` is `false`
    /// for the Step (Template Schemas §4 item 6), and gives `None` when none
    /// remain; [`environment_statuses`](Self::environment_statuses) records
    /// it as `Disabled`.
    pub step_environments: Option<Vec<Environment>>,
    pub parameter_space: Option<StepParameterSpace>,
    /// The Step's resolved `hostRequirements`. When an Environment of the Job
    /// the Step's Sessions enter has `hostRequirements` (from a document that
    /// lists `ENV_PARAMS`), these are its **combined** host requirements
    /// (Template Schemas §3.3.3): its own and those of every Environment of
    /// the Job its Sessions enter, each
    /// Environment's resolved with this Step's effective values,
    /// normalized per capability (names compared ignoring case). A
    /// scheduler reads the combined set here; the Environments' own
    /// requirements are not stored. A Step none of whose entered
    /// Environments has requirements keeps its own. A requirement that
    /// resolved to nothing, in a document that lists `ENV_PARAMS` (the Job
    /// Template for the Step's own, the declaring document for an
    /// Environment's), was discarded first (§3.3), so this is `None` when
    /// none are left; the
    /// discarded ones are listed in
    /// [`discarded_host_requirements`](Self::discarded_host_requirements).
    pub host_requirements: Option<HostRequirements>,
    pub dependencies: Option<Vec<StepDependency>>,
    /// The step-scope symbols that the `let` bindings and host-side format
    /// strings of this Step, its script and its Step Environments
    /// reference, in JSON transport format: the referenced subset of
    /// non-PATH `Param.*`, `RawParam.*`, `Job.Name`, `Job.EnvNames`
    /// (`ENV_PARAMS`), `Step.Name`, and the
    /// step-level `let` bindings, plus `RawParam.X` for each referenced
    /// PATH `Param.X`. The session deserializes this with
    /// PathFormat::host() and layers Session.* and Task.* values on top at
    /// runtime. Every Task of the Step runs with it
    /// (`Session::run_task`). Job creation always writes it, and a Job's
    /// JSON must have it as a JSON array: a Step whose `resolvedSymTab` key
    /// is missing, `null` or not an array does not deserialize.
    #[serde(
        rename = "resolvedSymTab",
        deserialize_with = "deserialize_resolved_symtab"
    )]
    pub resolved_symtab: SerializedSymbolTable,
    /// The effective Environment parameter values of this Step
    /// (`ENV_PARAMS`, Template Schemas §3.2.2): one entry for each
    /// Environment the Step's Sessions enter that declares
    /// `envParameterDefinitions`, in the order the Sessions enter them.
    /// `None` when there is none, and then not serialized, so a Job without
    /// Environment parameters has no `environmentParameters` key. Compare
    /// two Steps' values with
    /// [`Step::environment_parameters_equal`], not with `==`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_parameters: Option<Vec<EnvironmentParameterValues>>,
    /// What job creation decided about this Step's Environments
    /// (`ENV_PARAMS`, Template Schemas §7.4.1 steps 3, 4 and 6): every
    /// Environment it considered, in the Job's Environment order, with
    /// whether its Sessions enter it or which decision left it out, and its
    /// `required: false` `environment:` entries that named no Environment.
    ///
    /// `Some` exactly when the Job Template or an attached Environment
    /// Template lists `ENV_PARAMS`, even when the Step considered no
    /// Environment (`environments` is then empty). `None` means no document
    /// of the Job lists `ENV_PARAMS`, where every Environment behaves as
    /// `ALWAYS` (§4 item 4): the Step's Sessions enter every Environment of
    /// the Job and every Step Environment, and no entry can name a missing one. `None` is not
    /// serialized, so such a Job serializes without the key.
    ///
    /// These statuses are the only record of which Environments of the Job the
    /// Step's Sessions enter: [`Step::enters_job_environment`],
    /// [`Step::enters_same_job_environments`] and
    /// [`Job::entered_job_environments`] read them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_statuses: Option<StepEnvironmentStatuses>,
    /// The host requirements that resolved to nothing for this Step and
    /// were discarded (each from a document that lists `ENV_PARAMS`,
    /// Template Schemas §3.3): the Step's own
    /// first, then each entered Environment of the Job's, in the Job's Environment
    /// order, each in written order with amounts first. Empty for a Step
    /// with none, and then not serialized.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discarded_host_requirements: Vec<DiscardedHostRequirement>,
}

impl Job {
    /// The Job Environments (the Environments of the Job: the attached ones,
    /// then the `jobEnvironments` entries) that `step`, one of this Job's
    /// [`steps`](Self::steps), enters (`ENV_PARAMS`, Template Schemas §4
    /// item 4, §3.2.2). For a Job from [`create_job`](crate::create_job())
    /// they are, in the order of
    /// [`job_environments`](Self::job_environments): every one with
    /// `activation: ALWAYS` or from a document that does not list
    /// `ENV_PARAMS`, which behaves as `ALWAYS` (§4 item 4), every one with `activation: BY_DEFAULT` that
    /// the Step does not decline with a disabled `environment:` entry
    /// (§3.2 item 3.2), and every one with `activation: ON_REQUEST` that an
    /// enabled entry of the Step requests, less any whose own `enableIf` is
    /// `false` for the Step (§4 item 6) and any that an earlier member of
    /// its `exclusiveGroup` supersedes (§4 item 7).
    ///
    /// With [`Step::environment_statuses`] `None` (no document of the Job
    /// lists `ENV_PARAMS`), that is every entry of `job_environments`, each
    /// named by its entry of
    /// [`job_environment_documents`](Self::job_environment_documents), or
    /// by [`Document::JobTemplate`] when that is `None` or has no entry for
    /// it. Otherwise it is the statuses' [`EnvironmentStatus::Entered`] rows whose scope is not
    /// [`EnvironmentScope::Step`], in the statuses' order, so an
    /// Environment of the Job with no row, or with any other status, is not entered.
    /// The rows are read as written: a decoded Step's rows are not checked
    /// against `job_environments`, for order, repeats or names. The Step's
    /// own `step_environments` are entered after these and are not
    /// listed.
    #[must_use]
    pub fn entered_job_environments(&self, step: &Step) -> Vec<EnvironmentRef> {
        match &step.environment_statuses {
            None => self
                .job_environments
                .iter()
                .flatten()
                .enumerate()
                .map(|(i, env)| EnvironmentRef {
                    document: self
                        .job_environment_documents
                        .as_ref()
                        .and_then(|documents| documents.get(i))
                        .cloned()
                        .unwrap_or_default(),
                    environment: env.name.clone(),
                })
                .collect(),
            Some(statuses) => statuses
                .entered_job_environment_rows()
                .map(|s| EnvironmentRef {
                    document: s.document.clone(),
                    environment: s.environment.clone(),
                })
                .collect(),
        }
    }
}

impl Step {
    /// Whether this Step's Sessions enter the Job Environment (Environment of
    /// the Job) `name` declared by `document` (Template Schemas §4 item 4): true when
    /// [`environment_statuses`](Self::environment_statuses) is `None` (no
    /// document of the Job lists `ENV_PARAMS`, so its Steps enter every
    /// Environment of the Job), whatever `name` is, since a Step does not know the
    /// Job's Environments; else when the
    /// statuses have an [`EnvironmentStatus::Entered`] row for `(document,
    /// name)` whose scope is not [`EnvironmentScope::Step`]. An
    /// Environment of the Job with no row, or with any other status, is not entered.
    #[must_use]
    pub fn enters_job_environment(&self, document: &Document, name: &str) -> bool {
        self.environment_statuses.as_ref().is_none_or(|statuses| {
            statuses
                .entered_job_environment_rows()
                .any(|s| &s.document == document && s.environment == name)
        })
    }

    /// This Step's effective values for the Environment `name` declared by
    /// `document` (Template Schemas §3.2.2): its entry of
    /// [`environment_parameters`](Self::environment_parameters), or `None`
    /// when it has none, because its Sessions do not enter that Environment
    /// or the Environment declares no parameters.
    #[must_use]
    pub fn environment_parameters_for(
        &self,
        document: &Document,
        name: &str,
    ) -> Option<&EnvironmentParameterValues> {
        self.environment_parameters
            .iter()
            .flatten()
            .find(|v| &v.document == document && v.environment == name)
    }

    /// Whether this Step's Sessions enter the same Job Environments
    /// (Environments of the Job) as `other`'s (How Jobs Are Run, Environment
    /// Parameters): one Session may run Tasks of both Steps without exiting
    /// and entering Environments of the Job between them only when this holds and
    /// [`environment_parameters_equal`](Self::environment_parameters_equal) does.
    /// (Each Step's own `step_environments` are entered and exited around
    /// its Tasks.)
    ///
    /// Compares the two Steps' [`environment_statuses`](Self::environment_statuses):
    /// true when both are `None`, or when both are `Some` and their
    /// [`EnvironmentStatus::Entered`] rows of a scope other than
    /// [`EnvironmentScope::Step`] are equal, in order. The Steps of one Job
    /// from [`create_job`](crate::create_job()) are either all `None` or
    /// all `Some`. A Step with `None` and one with `Some` compare unequal
    /// even when the `Some` Step enters every Environment of the Job, since a Step
    /// does not know the Job's Environments ([`Job::entered_job_environments`]
    /// does); that can cost an exit and enter that was not needed, but never
    /// shares an Environment of the Job between Steps that enter different ones.
    #[must_use]
    pub fn enters_same_job_environments(&self, other: &Step) -> bool {
        match (&self.environment_statuses, &other.environment_statuses) {
            (None, None) => true,
            (Some(a), Some(b)) => a
                .entered_job_environment_rows()
                .map(|s| (&s.document, s.environment.as_str()))
                .eq(b
                    .entered_job_environment_rows()
                    .map(|s| (&s.document, s.environment.as_str()))),
            _ => false,
        }
    }

    /// Whether this Step's effective Environment parameter values equal
    /// `other`'s (Template Schemas §3.2.2): for every Environment either
    /// Step has values for, both have values for it, and each parameter has
    /// the same type and the same string form, the text
    /// `{{Env.RawParam.<name>}}` gives it.
    ///
    /// This is the comparison a scheduler uses to decide whether one Session
    /// may run Tasks of both Steps without exiting and entering Environments
    /// between them. A value compares by its transport form, which is its
    /// string form, or for a list the string forms of its elements: a FLOAT
    /// (or an element of a `LIST[FLOAT]`) keeps the text it was written with,
    /// so `3.10` and `3.1` are not equal although they are the same number;
    /// a STRING compares by code points, with no normalization; a PATH by
    /// its unmapped string; an INT by its one string form, so `1` and `"1"`
    /// are equal. For the Steps of a Job from
    /// [`create_job`](crate::create_job()), it differs from `==` on the
    /// [`environment_parameters`](Self::environment_parameters) field only
    /// for a RANGE_EXPR, which compares by the integers it denotes (its
    /// canonical form), so `1-3` and `1,2,3` are equal even in a
    /// deserialized Job that holds another spelling; and in matching
    /// Environments by `(document, environment)`, so the order of the list
    /// does not matter.
    ///
    /// A FLOAT given as a YAML or JSON number has no text it was written
    /// with, so `create_job` writes it as a computed float is written
    /// (Template Schemas §3.2.2): the number `1.50` is `1.5`, equal to
    /// `"1.5"` and not to `"1.50"`, and the number `2` is `2.0`.
    ///
    /// The comparison assumes values in the form `create_job` writes them. A
    /// deserialized Job whose INT or BOOL values are spelled another way
    /// (`"007"` for an INT, `"yes"` for a BOOL) compares them by that text,
    /// so values a Session would render alike can compare unequal. (A
    /// FLOAT's stored text is the text a Session renders, so for a FLOAT the
    /// comparison is exact.) That can cost an exit and enter
    /// that was not needed, but never shares an Environment between values
    /// it can tell apart.
    #[must_use]
    pub fn environment_parameters_equal(&self, other: &Step) -> bool {
        fn index(
            values: &[EnvironmentParameterValues],
        ) -> Option<HashMap<(&Document, &str), &EnvironmentParameterValues>> {
            let index: HashMap<_, _> = values
                .iter()
                .map(|v| ((&v.document, v.environment.as_str()), v))
                .collect();
            // A list with a repeated key is not one `create_job` produces;
            // it is unequal to anything, including itself, so a repeat
            // cannot hide a difference, whichever side it is on.
            (index.len() == values.len()).then_some(index)
        }
        let empty: &[EnvironmentParameterValues] = &[];
        let a = self.environment_parameters.as_deref().unwrap_or(empty);
        let b = other.environment_parameters.as_deref().unwrap_or(empty);
        let (Some(ia), Some(ib)) = (index(a), index(b)) else {
            return false;
        };
        ia.len() == ib.len()
            && ia
                .iter()
                .all(|(key, va)| ib.get(key).is_some_and(|vb| va.values_equal(vb)))
    }
}

/// The document of a submission that declares something (Template Schemas
/// §1.2): the Job Template, or one of the Environment Templates the
/// scheduler attaches.
///
/// Environment names are unique within one document but not across
/// documents: an attached Environment may share its `name` with a
/// `jobEnvironments` entry (§3.2.1 item 4) or with another attachment's. A consumer
/// therefore keys an Environment, and its parameter values, on
/// `(document, name)`. [`create_job`](crate::create_job()) writes
/// `JobTemplate` for a `jobEnvironments` entry and `EnvironmentTemplate` for
/// an attached Environment.
///
/// `Display` names the document the way the submission-time error paths
/// do: `JobTemplate`, the attachment's label when it has one (typically the
/// file path the template was read from), else `EnvironmentTemplate[i]`
/// with its 0-based attachment index.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all_fields = "camelCase")]
pub enum Document {
    /// The Job Template of the submission.
    #[default]
    JobTemplate,
    /// The Environment Template attached at 0-based position `index` in
    /// the scheduler's order.
    EnvironmentTemplate {
        /// Attachment index, the same indexing error paths use.
        index: usize,
        /// The label the caller gave the attachment, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

impl std::fmt::Display for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::JobTemplate => f.write_str("JobTemplate"),
            Self::EnvironmentTemplate {
                label: Some(label), ..
            } => f.write_str(label),
            Self::EnvironmentTemplate { index, label: None } => {
                write!(f, "EnvironmentTemplate[{index}]")
            }
        }
    }
}

/// The effective parameter values of one Environment for one Step
/// (`ENV_PARAMS`, Template Schemas §3.2.2).
///
/// `values` is a symbol table in transport form with one entry per
/// parameter of the Environment, keyed by the bare parameter name. Each
/// entry's `type` is the parameter's own expression type (`path` for PATH,
/// `list[path]` for `LIST[PATH]`, `int` for INT, ...), so
/// [`environment_symbol_table`](Self::environment_symbol_table) can tell
/// which values a Session must path-map. PATH values are unmapped strings of any form,
/// used as given (§4.5 item 3). A FLOAT value keeps the text it was
/// written with, which is the text a Session renders, so `3.10` and `3.1`
/// are different values (§3.2.2). A RANGE_EXPR value is its
/// canonical form, so two values that denote the same integers have one
/// transport form (§3.2.2); a Session parses it. A Session receives them in
/// the symbol table `environment_symbol_table` writes, and binds them as
/// `Env.Param.<name>` (path-mapped) and `Env.RawParam.<name>` (unmapped).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentParameterValues {
    /// The document that declares the Environment.
    pub document: Document,
    /// The Environment's `name`.
    pub environment: String,
    /// One entry per parameter, keyed by parameter name.
    pub values: SerializedSymbolTable,
}

impl EnvironmentParameterValues {
    /// Whether `self` and `other` hold equal values (Template Schemas
    /// §3.2.2), ignoring `document` and `environment`. See
    /// [`Step::environment_parameters_equal`] for the rule.
    #[must_use]
    pub fn values_equal(&self, other: &EnvironmentParameterValues) -> bool {
        self.equality_key() == other.equality_key()
    }

    /// The key two tables share exactly when they hold equal values
    /// (§3.2.2); see [`equality_key`].
    pub(crate) fn equality_key(&self) -> String {
        equality_key(self.values.as_value())
    }

    /// The symbol table a Session enters the Environment with for these
    /// values (Template Schemas §4.5): `base` with `Env.RawParam.<name>`
    /// added for every value, and `Env.Param.<name>` for every value whose
    /// type is not `path` or `list[path]`, each with the entry's type and
    /// value as stored. A PATH value is added as a `string` and a
    /// `LIST[PATH]` value as a `list[string]`, under `Env.RawParam` only;
    /// the Session that enters the Environment adds its `Env.Param.<name>`,
    /// path-mapped with its rules, as it adds `Param.<name>` for a PATH Job
    /// Parameter. For values `create_job` stored, every entry of the result
    /// is then a correct symbol as it stands. These are the types and
    /// values [`bind_environment_parameter`] binds with no `map_path`
    /// (`Env.RawParam` of every value, `Env.Param` of the others), written
    /// in transport form without decoding them; the fuzz crate's model
    /// target checks that the two agree on every Job it creates.
    ///
    /// `base` is the rest of the Environment's symbol table, normally its
    /// own [`resolved_symtab`](Environment::resolved_symtab), which carries
    /// the other symbols its format strings read (`Job.Name`, an attached
    /// Environment's `Param.*`, ...). `Session::enter_environment` takes
    /// the Environment's full symbol table and builds none of those
    /// symbols itself, so the result is that full symbol table. Any
    /// `Env.Param.*` or `Env.RawParam.*` entry of `base` is dropped, so the
    /// result carries exactly these values.
    /// The result is in the canonical (name) order
    /// [`SerializedSymbolTable::from_symtab`] writes. Values are not decoded
    /// or checked: the Session that binds them does that, so a stored value
    /// `create_job` would not write (a repeated name, a PATH that is not a
    /// string) is copied as it is and the Session rejects it.
    ///
    /// # Errors
    ///
    /// A [`SerializedSymbolTableError`](openjd_expr::SerializedSymbolTableError)
    /// when `values` does not read as a symbol table
    /// ([`SerializedSymbolTable::entries`]), when `base` is not a JSON array
    /// (`NotAnArray`), or when the result would hold more than
    /// [`MAX_SYMBOL_TABLE_ENTRIES`](openjd_expr::MAX_SYMBOL_TABLE_ENTRIES)
    /// entries (`TooManyEntries`): the entries kept from `base` are counted
    /// before any is copied, and each added entry as it is added, so the
    /// count the error gives is the first one over the cap.
    pub fn environment_symbol_table(
        &self,
        base: &SerializedSymbolTable,
    ) -> Result<SerializedSymbolTable, openjd_expr::SerializedSymbolTableError> {
        use openjd_expr::{ExprType, SerializedSymbolTableError as E};
        let kept = |entry: &&serde_json::Value| {
            !entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .is_some_and(is_environment_parameter_symbol)
        };
        let base = base.as_value().as_array().ok_or(E::NotAnArray)?.as_slice();
        // The cap is charged on the entries of `base` before any is
        // copied, and on each entry added as it is added.
        let values = self.values.entries()?;
        let kept_count = base.iter().filter(kept).count();
        if kept_count > openjd_expr::MAX_SYMBOL_TABLE_ENTRIES {
            return Err(E::TooManyEntries(kept_count));
        }
        let mut table: Vec<serde_json::Value> = base.iter().filter(kept).cloned().collect();
        let push = |table: &mut Vec<serde_json::Value>, entry| {
            table.push(entry);
            if table.len() > openjd_expr::MAX_SYMBOL_TABLE_ENTRIES {
                Err(E::TooManyEntries(table.len()))
            } else {
                Ok(())
            }
        };
        for entry in values {
            let entry = entry?;
            let symbol = |prefix: &str, ty: String| {
                serde_json::json!({
                    "name": format!("Env.{prefix}.{}", entry.name),
                    "type": ty,
                    "value": entry.value,
                })
            };
            // A PATH value's raw form is its string, and a LIST[PATH]
            // value's a list of its strings.
            let raw_only = if entry.ty == ExprType::PATH {
                Some(ExprType::STRING.to_string())
            } else if entry.ty.list_element_type() == Some(&ExprType::PATH) {
                Some(format!("list[{}]", ExprType::STRING))
            } else {
                None
            };
            match raw_only {
                Some(raw_type) => push(&mut table, symbol("RawParam", raw_type))?,
                None => {
                    push(&mut table, symbol("RawParam", entry.ty.to_string()))?;
                    push(&mut table, symbol("Param", entry.ty.to_string()))?;
                }
            }
        }
        // A stable sort by name, which is the canonical order; an entry of
        // `base` without a string name sorts first and keeps its place
        // among such entries (the Session reports it when it reads the
        // symbol table).
        table.sort_by_cached_key(|entry| {
            entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string()
        });
        Ok(SerializedSymbolTable::from_value(serde_json::Value::Array(
            table,
        )))
    }
}

/// The symbol table with no entries.
pub(crate) fn empty_symbol_table() -> SerializedSymbolTable {
    SerializedSymbolTable::from_value(serde_json::Value::Array(Vec::new()))
}

/// Deserialize the `resolvedSymTab` of a [`Step`] or [`Environment`], which
/// must be a JSON array: `null` and other values are refused here, naming
/// the field, rather than at the Session that reads the symbol table. Its
/// entries are read when the symbol table is used.
fn deserialize_resolved_symtab<'de, D>(deserializer: D) -> Result<SerializedSymbolTable, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{Error, Unexpected};
    let value = serde_json::Value::deserialize(deserializer)?;
    let unexpected = match &value {
        serde_json::Value::Array(_) => return Ok(SerializedSymbolTable::from_value(value)),
        serde_json::Value::Null => Unexpected::Unit,
        serde_json::Value::Bool(b) => Unexpected::Bool(*b),
        serde_json::Value::Number(_) => Unexpected::Other("a number"),
        serde_json::Value::String(s) => Unexpected::Str(s),
        serde_json::Value::Object(_) => Unexpected::Map,
    };
    Err(D::Error::invalid_type(
        unexpected,
        &"a JSON array of symbol table entries for `resolvedSymTab`",
    ))
}

/// Whether `name` is an Environment parameter symbol, `Env.Param.<...>` or
/// `Env.RawParam.<...>`: the names
/// [`EnvironmentParameterValues::environment_symbol_table`] writes and a
/// Session takes an Environment's parameter values from.
#[must_use]
pub fn is_environment_parameter_symbol(name: &str) -> bool {
    name.starts_with("Env.Param.") || name.starts_with("Env.RawParam.")
}

/// Bind one Environment parameter's value as `Env.RawParam.<name>` and
/// `Env.Param.<name>` (Template Schemas §4.5, §7.3.1). Job creation binds an
/// Environment's own `enableIf` values with it, and a Session that binds a
/// Step's effective values should use it too, so the two read the values
/// alike. With no `map_path` it binds what
/// [`EnvironmentParameterValues::environment_symbol_table`] writes in
/// transport form. A `path` value, or a `list[path]` one, is the unmapped value of a
/// PATH or LIST\[PATH\] parameter: its raw value is its string (a
/// `list[string]`), and its `Env.Param` maps each path with `map_path`, which
/// must return a `path` value, or is
/// absent when `map_path` is `None`, before a host is known. Any other value
/// is bound unchanged under both names. These are the types template
/// validation gives the names
/// (`template::validate_v2023_09::format_strings::add_params`).
///
/// A symbol that cannot be set is reported through `error`, with the message
/// `cannot bind '<key>': ...`; an error of `map_path` is returned as it is.
/// On an error, `Env.RawParam.<name>` may already be bound.
pub fn bind_environment_parameter<E>(
    symtab: &mut openjd_expr::SymbolTable,
    name: &str,
    value: &ExprValue,
    map_path: Option<MapPath<'_, E>>,
    error: impl Fn(String) -> E,
) -> Result<(), E> {
    use openjd_expr::ExprType;
    let mut set = |prefix: &str, v: Result<ExprValue, openjd_expr::ExpressionError>| {
        let key = format!("Env.{prefix}.{name}");
        v.map_err(|e| e.to_string())
            .and_then(|v| symtab.set(&key, v).map_err(|e| e.to_string()))
            .map_err(|e| error(format!("cannot bind '{key}': {e}")))
    };
    let (strings, list) = match value {
        ExprValue::Path { value, .. } => (std::slice::from_ref(value), false),
        ExprValue::ListPath(items, _, _) => (items.as_slice(), true),
        other => {
            set("RawParam", Ok(other.clone()))?;
            return set("Param", Ok(other.clone()));
        }
    };
    let typed = |mut v: Vec<ExprValue>, t| {
        if list {
            ExprValue::make_list(v, t)
        } else {
            Ok(v.remove(0))
        }
    };
    let raw = strings.iter().cloned().map(ExprValue::String).collect();
    set("RawParam", typed(raw, ExprType::STRING))?;
    let Some(map) = map_path else {
        return Ok(());
    };
    let mapped = strings.iter().map(|s| map(s)).collect::<Result<_, E>>()?;
    set("Param", typed(mapped, ExprType::PATH))
}

/// The path mapping [`bind_environment_parameter`] applies to each path of a value.
pub type MapPath<'a, E> = &'a mut dyn FnMut(&str) -> Result<ExprValue, E>;

/// The §3.2.2 equality key of a symbol table in transport form: two tables
/// hold equal values exactly when their keys are equal. Equal values have
/// the same names in the same (canonical) order, the same types, and the
/// same string form for each value, which is its transport form (for a
/// list, the transport forms of its elements), except that a `range_expr`
/// compares by the integers it denotes, its canonical form. Job creation
/// groups Steps' evaluations of an Environment's own `enableIf` and
/// resolutions of its `hostRequirements` by it, and
/// [`EnvironmentParameterValues::values_equal`] compares with it. A table
/// that is not an array (not one `create_job` makes) is keyed by its JSON,
/// and an entry by its `name`, `type` and `value` alone.
pub(crate) fn equality_key(table: &serde_json::Value) -> String {
    let Some(entries) = table.as_array() else {
        return table.to_string();
    };
    let normalized: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| {
            let mut key = serde_json::Map::new();
            for field in ["name", "type", "value"] {
                if let Some(v) = entry.get(field) {
                    key.insert(field.to_string(), v.clone());
                }
            }
            let range_expr =
                entry.get("type").and_then(serde_json::Value::as_str) == Some("range_expr");
            if let (true, Some(v)) = (range_expr, key.get_mut("value")) {
                if let Some(canonical) = canonical_range_expr(v) {
                    *v = serde_json::Value::String(canonical);
                }
            }
            serde_json::Value::Object(key)
        })
        .collect();
    serde_json::Value::Array(normalized).to_string()
}

/// The canonical form of a `range_expr` transport value, the integers it
/// denotes. `create_job` stores the canonical form, but a deserialized Job
/// may hold another spelling. `None` for a value that does not parse (not
/// one `create_job` makes), which then compares by its text.
fn canonical_range_expr(v: &serde_json::Value) -> Option<String> {
    v.as_str()
        .and_then(|s| s.parse::<openjd_expr::RangeExpr>().ok())
        .map(|r| r.to_string())
}

/// One Environment of a Job, named by the document that declares it
/// and its `name` (`ENV_PARAMS`): an element of
/// [`Job::entered_job_environments`], and the key of
/// [`EnvironmentParameterValues`]. Built from a decoded Step's statuses, it
/// names what the row names, which need not be an Environment of the
/// Job.
/// Names are unique within one document
/// but not across documents (Template Schemas §3.2.1 item 4).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentRef {
    /// The document that declares the Environment.
    pub document: Document,
    /// The Environment's `name`.
    pub environment: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct StepScript {
    #[serde(rename = "let", alias = "letBindings")]
    pub let_bindings: Option<Vec<String>>,
    pub actions: StepActions,
    pub embedded_files: Option<Vec<EmbeddedFile>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct StepActions {
    pub on_run: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct Action {
    pub command: FormatString,
    pub args: Option<Vec<FormatString>>,
    #[serde(
        default,
        deserialize_with = "crate::template::numeric_format_string::deserialize_option"
    )]
    pub timeout: Option<FormatString>,
    pub cancelation: Option<CancelationMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct Environment {
    pub name: String,
    pub description: Option<String>,
    pub script: Option<EnvironmentScript>,
    pub variables: Option<HashMap<String, FormatString>>,
    /// The Environment's symbol table: the symbols of its scope that its
    /// format strings (variables, actions, embedded files) and `let`
    /// bindings reference, in JSON transport format, as
    /// [`Step::resolved_symtab`] is for a Step. Job creation writes it for
    /// every Environment, a Step Environment's from its Step's scope.
    /// Without Environment parameter values it is the symbol table a
    /// Session enters the Environment with; with them it is the `base` of
    /// [`EnvironmentParameterValues::environment_symbol_table`].
    /// [`convert_environment`](crate::job::create_job::convert_environment)
    /// gives an empty symbol table. A Job's JSON must have it as a JSON
    /// array: an Environment whose `resolvedSymTab` key is missing, `null` or
    /// not an array does not deserialize.
    #[serde(
        rename = "resolvedSymTab",
        deserialize_with = "deserialize_resolved_symtab"
    )]
    pub resolved_symtab: SerializedSymbolTable,
}

/// Manual because `HashMap` has no `Hash`; `variables` hashes as
/// key-sorted entries to match `HashMap`'s order-insensitive equality.
impl Hash for Environment {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.description.hash(state);
        self.script.hash(state);
        match &self.variables {
            None => false.hash(state),
            Some(vars) => {
                true.hash(state);
                hash_map_entries(vars.iter(), state);
            }
        }
        self.resolved_symtab.hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EnvironmentScript {
    #[serde(rename = "let", alias = "letBindings")]
    pub let_bindings: Option<Vec<String>>,
    pub actions: EnvironmentActions,
    pub embedded_files: Option<Vec<EmbeddedFile>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EnvironmentActions {
    pub on_enter: Option<Action>,
    /// RFC 0008 — wraps inner environments' `onEnter` actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_wrap_env_enter: Option<Action>,
    /// RFC 0008 — wraps tasks' `onRun` actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_wrap_task_run: Option<Action>,
    /// RFC 0008 — wraps inner environments' `onExit` actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_wrap_env_exit: Option<Action>,
    pub on_exit: Option<Action>,
}

crate::template::impl_environment_actions_helpers!(EnvironmentActions, Action);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EmbeddedFile {
    pub name: String,
    #[serde(alias = "type")]
    pub file_type: FileType,
    pub filename: Option<String>,
    pub data: Option<FormatString>,
    pub runnable: Option<bool>,
    pub end_of_line: Option<EndOfLine>,
}

/// §5.3 CancelationMethod — discriminated union on `mode`.
///
/// `DeferredMode` carries a format-string `mode` (FEATURE_BUNDLE_1) whose
/// TERMINATE-vs-NOTIFY_THEN_TERMINATE decision is made at run time, right
/// before the action launches (in short: `mode` is the schema selector,
/// so it normally must be known at parse time, but a forwarded value like
/// `{{WrappedAction.Cancelation.Mode}}` only exists at run time — see
/// `specs/model/template-types.md` § CancelationMode for the full design
/// rationale). A `null` resolution (whole-field expressions only) means
/// the whole cancelation object is treated as never declared.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum CancelationMode {
    Terminate,
    NotifyThenTerminate {
        notify_period_in_seconds: Option<FormatString>,
    },
    DeferredMode {
        mode: FormatString,
        notify_period_in_seconds: Option<FormatString>,
    },
}

// Manual serde impls: the wire shape is `{"mode": <string>, ...}` where a
// DeferredMode's `mode` is the raw format string. A serde `tag = "mode"`
// representation cannot express that (the tag would collide with the
// variant's own `mode` field), so both directions are hand-written.
impl Serialize for CancelationMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(None)?;
        match self {
            CancelationMode::Terminate => {
                map.serialize_entry("mode", "TERMINATE")?;
            }
            CancelationMode::NotifyThenTerminate {
                notify_period_in_seconds,
            } => {
                map.serialize_entry("mode", "NOTIFY_THEN_TERMINATE")?;
                if let Some(n) = notify_period_in_seconds {
                    map.serialize_entry("notifyPeriodInSeconds", n)?;
                }
            }
            CancelationMode::DeferredMode {
                mode,
                notify_period_in_seconds,
            } => {
                map.serialize_entry("mode", mode)?;
                if let Some(n) = notify_period_in_seconds {
                    map.serialize_entry("notifyPeriodInSeconds", n)?;
                }
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for CancelationMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use std::collections::HashMap;
        let map = HashMap::<String, serde_json::Value>::deserialize(deserializer)?;
        let mode_value = map
            .get("mode")
            .ok_or_else(|| serde::de::Error::missing_field("mode"))?;
        let mode = mode_value
            .as_str()
            .ok_or_else(|| serde::de::Error::custom("`mode` must be a string"))?;
        let deny_extra = |allowed: &[&str]| -> Result<(), D::Error> {
            if let Some(extra) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
                return Err(serde::de::Error::custom(format!("unknown field `{extra}`")));
            }
            Ok(())
        };
        // An explicit null is treated as "not provided": the previous
        // derived impl serialized an unset period as
        // `"notifyPeriodInSeconds": null`, so documents written by released
        // versions must read back as None rather than failing.
        let notify = || -> Result<Option<FormatString>, D::Error> {
            map.get("notifyPeriodInSeconds")
                .filter(|v| !v.is_null())
                .map(|v| crate::template::numeric_format_string::deserialize(v.clone()))
                .transpose()
                .map_err(serde::de::Error::custom)
        };
        match mode {
            "TERMINATE" => {
                deny_extra(&["mode"])?;
                Ok(CancelationMode::Terminate)
            }
            "NOTIFY_THEN_TERMINATE" => {
                deny_extra(&["mode", "notifyPeriodInSeconds"])?;
                Ok(CancelationMode::NotifyThenTerminate {
                    notify_period_in_seconds: notify()?,
                })
            }
            other if other.contains("{{") => {
                deny_extra(&["mode", "notifyPeriodInSeconds"])?;
                let mode = FormatString::deserialize(mode_value.clone())
                    .map_err(serde::de::Error::custom)?;
                Ok(CancelationMode::DeferredMode {
                    mode,
                    notify_period_in_seconds: notify()?,
                })
            }
            other => Err(serde::de::Error::custom(format!(
                "unknown variant `{other}`, expected `TERMINATE` or `NOTIFY_THEN_TERMINATE`"
            ))),
        }
    }
}

/// Resolved parameter space with concrete ranges.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct StepParameterSpace {
    pub task_parameter_definitions: IndexMap<String, TaskParameter>,
    pub combination: Option<String>,
}

/// Manual because `IndexMap` has no `Hash`; definitions hash as
/// key-sorted entries to match `IndexMap`'s order-insensitive equality.
impl Hash for StepParameterSpace {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_map_entries(self.task_parameter_definitions.iter(), state);
        self.combination.hash(state);
    }
}

/// A resolved task parameter with concrete range values.
///
/// A chunked parameter has exactly one representation, [`TaskParameter::ChunkInt`].
/// `Int` carries no chunk configuration.
///
/// The serialized form is the one released versions wrote when `Int` had a
/// `chunks: Option<ResolvedChunks>` field that was never set: an `int` parameter is
/// written with `"chunks": null`, making the same serializer calls as before, so a
/// document reads as a released version's did in any format. Deserializing an `int`
/// parameter accepts `"chunks": null` or no `chunks`, and rejects any other value
/// rather than dropping it, because the chunk configuration it holds would
/// otherwise be lost silently.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(from = "wire::TaskParameter")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum TaskParameter {
    Int {
        range: TaskParamRange<i64>,
    },
    Float {
        range: Vec<Float64>,
    },
    String {
        range: Vec<String>,
    },
    Path {
        range: Vec<String>,
    },
    ChunkInt {
        range: TaskParamRange<i64>,
        chunks: ResolvedChunks,
    },
}

/// Manual because `f64` has no `Hash`; those hash via `hash_f64`. A float range
/// element hashes its rendering too: same number, different spelling means a
/// different command line, so not the same job.
impl Hash for TaskParameter {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Int { range } => range.hash(state),
            Self::Float { range } => {
                range.len().hash(state);
                for elem in range {
                    // Hash the rendering as well as the value, because `Float64`'s
                    // own `Hash` takes only the value and `PartialEq` compares both.
                    hash_f64(elem.value(), state);
                    elem.to_display_string().hash(state);
                }
            }
            Self::String { range } | Self::Path { range } => range.hash(state),
            Self::ChunkInt { range, chunks } => {
                range.hash(state);
                chunks.hash(state);
            }
        }
    }
}

impl Serialize for TaskParameter {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::Int { range } => wire::TaskParameterRef::Int {
                range,
                chunks: None,
            },
            Self::Float { range } => wire::TaskParameterRef::Float { range },
            Self::String { range } => wire::TaskParameterRef::String { range },
            Self::Path { range } => wire::TaskParameterRef::Path { range },
            Self::ChunkInt { range, chunks } => wire::TaskParameterRef::ChunkInt { range, chunks },
        };
        wire.serialize(serializer)
    }
}

impl From<wire::TaskParameter> for TaskParameter {
    fn from(wire: wire::TaskParameter) -> Self {
        match wire {
            // `chunks` is `None` here: a non-null one fails in `RejectChunks`.
            wire::TaskParameter::Int { range, .. } => Self::Int { range },
            wire::TaskParameter::Float { range } => Self::Float { range },
            wire::TaskParameter::String { range } => Self::String { range },
            wire::TaskParameter::Path { range } => Self::Path { range },
            wire::TaskParameter::ChunkInt { range, chunks } => Self::ChunkInt { range, chunks },
        }
    }
}

/// The wire form of [`TaskParameter`]: its shape when `Int` still had
/// `chunks: Option<ResolvedChunks>`, so the serialized form is unchanged.
mod wire {
    use super::{Float64, ResolvedChunks, TaskParamRange};
    use serde::{Deserialize, Deserializer, Serialize};

    /// The error for an `int` task parameter whose `chunks` is not null.
    const INT_WITH_CHUNKS: &str = "an `int` task parameter cannot have `chunks`; a chunked \
                                   parameter is `chunkInt` (CHUNK[INT])";

    /// The value of a non-null `chunks` on an `int` parameter, which is always an
    /// error. As the `T` of an `Option<T>` field, a null or missing `chunks` is `None`
    /// without reaching it, and any other value fails here, where the format can
    /// give its position, and without the format having to describe the value.
    pub(super) enum RejectChunks {}

    impl<'de> Deserialize<'de> for RejectChunks {
        fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
            Err(serde::de::Error::custom(INT_WITH_CHUNKS))
        }
    }

    /// Deserialization form. Named `TaskParameter` because serde puts the Rust
    /// type name in its error messages ("expected struct variant
    /// TaskParameter::Float"), which therefore read as they did before.
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(super) enum TaskParameter {
        Int {
            range: TaskParamRange<i64>,
            /// Always `None` once read: see `RejectChunks`.
            #[expect(dead_code, reason = "only read to accept a null `chunks`, never used")]
            chunks: Option<RejectChunks>,
        },
        Float {
            range: Vec<Float64>,
        },
        String {
            range: Vec<String>,
        },
        Path {
            range: Vec<String>,
        },
        ChunkInt {
            range: TaskParamRange<i64>,
            chunks: ResolvedChunks,
        },
    }

    /// Serialization form, borrowing from the [`super::TaskParameter`] it writes.
    #[derive(Serialize)]
    #[serde(rename = "TaskParameter", rename_all = "camelCase")]
    pub(super) enum TaskParameterRef<'a> {
        Int {
            range: &'a TaskParamRange<i64>,
            /// Always `None`, written as `null` as released versions did.
            chunks: Option<&'a ResolvedChunks>,
        },
        Float {
            range: &'a Vec<Float64>,
        },
        String {
            range: &'a Vec<String>,
        },
        Path {
            range: &'a Vec<String>,
        },
        ChunkInt {
            range: &'a TaskParamRange<i64>,
            chunks: &'a ResolvedChunks,
        },
    }
}

/// A resolved range — either a concrete list or a RangeExpr.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    bound(deserialize = "T: serde::de::DeserializeOwned")
)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub enum TaskParamRange<T: Serialize> {
    List(Vec<T>),
    RangeExpr(RangeExpr),
}

/// Chunks config with all format strings resolved.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct ResolvedChunks {
    /// `u64`, not `usize`, so a value above 2^32 is kept on 32-bit targets
    /// (wasm32) instead of being truncated.
    pub default_task_count: u64,
    /// `u64` for the same reason as `default_task_count`.
    pub target_runtime_seconds: Option<u64>,
    pub range_constraint: RangeConstraint,
}

/// Resolved host requirements — no FormatStrings.
///
/// Within one source names are unique. In a Step's combined set
/// (`ENV_PARAMS`, §3.3.3 item 2.2) an attribute name other than
/// `attr.worker.os.family` and `attr.worker.cpu.arch` may appear more than
/// once, when more than one source names it: an `allOf` entry when any
/// source requires a value outright, then any number of `anyOf` entries of
/// two or more values each; a host must satisfy every one.
#[derive(Debug, Clone, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct HostRequirements {
    pub amounts: Option<Vec<AmountRequirement>>,
    pub attributes: Option<Vec<AttributeRequirement>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct AmountRequirement {
    pub name: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Manual because `f64` has no `Hash`; `min`/`max` hash via `hash_f64`.
impl Hash for AmountRequirement {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        for bound in [self.min, self.max] {
            match bound {
                None => false.hash(state),
                Some(v) => {
                    true.hash(state);
                    hash_f64(v, state);
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct AttributeRequirement {
    pub name: String,
    pub any_of: Option<Vec<String>>,
    pub all_of: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct StepDependency {
    pub depends_on: String,
}

#[cfg(test)]
mod tests {
    use super::{bind_environment_parameter, equality_key, Document};
    use openjd_expr::{ExprType, ExprValue, PathFormat, SymbolTable};
    use serde_json::json;

    type NoMap<'a> = Option<super::MapPath<'a, String>>;

    fn bind(value: &ExprValue, map: NoMap<'_>) -> SymbolTable {
        let mut st = SymbolTable::new();
        bind_environment_parameter(&mut st, "P", value, map, |e| e).unwrap();
        st
    }

    fn strings(items: &[&str], ty: ExprType) -> ExprValue {
        let f = |s: &&str| {
            if ty == ExprType::PATH {
                ExprValue::new_path(*s, PathFormat::Posix)
            } else {
                ExprValue::String((*s).to_string())
            }
        };
        ExprValue::make_list(items.iter().map(f).collect(), ty).unwrap()
    }

    /// A value that is not a path, a string included, is bound unchanged
    /// under both names.
    #[test]
    fn bind_environment_parameter_binds_other_values_under_both_names() {
        let mut map = |s: &str| Ok(ExprValue::new_path(format!("/m{s}"), PathFormat::Posix));
        for v in [ExprValue::Int(3), ExprValue::String("s".into())] {
            let st = bind(&v, Some(&mut map));
            assert_eq!(st.get_value("Env.Param.P"), Some(&v));
            assert_eq!(st.get_value("Env.RawParam.P"), Some(&v));
        }
    }

    /// A path's raw value is its string; with no host it has no
    /// `Env.Param`, and with one each path is mapped.
    #[test]
    fn bind_environment_parameter_maps_paths_only_on_a_host() {
        let path = ExprValue::new_path("/a\\b", PathFormat::Posix);
        let list = strings(&["/a", "/b"], ExprType::PATH);
        let raw_list = strings(&["/a", "/b"], ExprType::STRING);
        let mut map = |s: &str| Ok(ExprValue::new_path(format!("/m{s}"), PathFormat::Posix));

        let st = bind(&path, None);
        let raw = ExprValue::String("/a\\b".into());
        assert_eq!(st.get_value("Env.RawParam.P"), Some(&raw));
        assert_eq!(st.get_value("Env.Param.P"), None);
        let st = bind(&path, Some(&mut map));
        let mapped = ExprValue::new_path("/m/a\\b", PathFormat::Posix);
        assert_eq!(st.get_value("Env.Param.P"), Some(&mapped));

        let st = bind(&list, None);
        assert_eq!(st.get_value("Env.RawParam.P"), Some(&raw_list));
        assert_eq!(st.get_value("Env.Param.P"), None);
        let st = bind(&list, Some(&mut map));
        assert_eq!(st.get_value("Env.RawParam.P"), Some(&raw_list));
        let mapped = strings(&["/m/a", "/m/b"], ExprType::PATH);
        assert_eq!(st.get_value("Env.Param.P"), Some(&mapped));
    }

    /// A failed mapping and a symbol that cannot be set are reported.
    #[test]
    fn bind_environment_parameter_reports_its_failures() {
        let mut fail = |s: &str| Err::<ExprValue, _>(format!("no rule for {s}"));
        let path = ExprValue::new_path("/a", PathFormat::Posix);
        for v in [&path, &strings(&["/a"], ExprType::PATH)] {
            let mut st = SymbolTable::new();
            let e = bind_environment_parameter(&mut st, "P", v, Some(&mut fail), |e| e);
            assert_eq!(e.unwrap_err(), "no rule for /a");
        }
        let mut st = SymbolTable::new();
        st.set("Env.RawParam", ExprValue::Int(1)).unwrap();
        let e = bind_environment_parameter::<String>(&mut st, "P", &ExprValue::Int(1), None, |e| {
            format!("E: {e}")
        });
        let e = e.unwrap_err();
        assert!(e.starts_with("E: cannot bind 'Env.RawParam.P': "), "{e}");
    }

    fn transport_tables_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
        equality_key(a) == equality_key(b)
    }

    /// `Display` and the internally tagged serde form of
    /// each `Document`.
    #[test]
    fn documents_name_themselves_and_round_trip() {
        let attached = Document::EnvironmentTemplate {
            index: 1,
            label: None,
        };
        let labelled = Document::EnvironmentTemplate {
            index: 0,
            label: Some("queue/conda.yaml".to_string()),
        };
        assert_eq!(Document::JobTemplate.to_string(), "JobTemplate");
        assert_eq!(attached.to_string(), "EnvironmentTemplate[1]");
        assert_eq!(labelled.to_string(), "queue/conda.yaml");
        for (doc, json) in [
            (Document::JobTemplate, r#"{"kind":"JobTemplate"}"#),
            (attached, r#"{"kind":"EnvironmentTemplate","index":1}"#),
            (
                labelled,
                r#"{"kind":"EnvironmentTemplate","index":0,"label":"queue/conda.yaml"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&doc).unwrap(), json);
            assert_eq!(serde_json::from_str::<Document>(json).unwrap(), doc);
        }
    }

    /// A table `create_job` never makes (not a list, or an entry without
    /// a `value`) compares by its JSON, so it equals only an identical one.
    #[test]
    fn malformed_transport_tables_compare_by_their_json() {
        assert!(transport_tables_equal(&json!("x"), &json!("x")));
        assert!(!transport_tables_equal(&json!("x"), &json!("y")));
        assert!(!transport_tables_equal(&json!("x"), &json!([])));
        let no_value = json!([{"name": "N", "type": "int"}]);
        let with_value = json!([{"name": "N", "type": "int", "value": "1"}]);
        assert!(transport_tables_equal(&no_value, &no_value));
        assert!(!transport_tables_equal(&no_value, &with_value));
        assert!(!transport_tables_equal(&with_value, &no_value));
    }

    /// An entry is keyed by its `name`, `type` and `value` alone, a
    /// missing field differs from a `null` one, and a `range_expr` is keyed
    /// by its canonical form when it parses and by its text otherwise.
    #[test]
    fn the_equality_key_reads_name_type_and_value() {
        let e = |v: serde_json::Value| equality_key(&json!([v]));
        assert_eq!(
            e(json!({"name": "N", "type": "int", "value": "1", "extra": 1})),
            e(json!({"name": "N", "type": "int", "value": "1"}))
        );
        assert_ne!(
            e(json!({"name": "N", "type": "int", "value": null})),
            e(json!({"name": "N", "type": "int"}))
        );
        assert_ne!(
            e(json!({"type": "int", "value": "1"})),
            e(json!({"name": null, "type": "int", "value": "1"}))
        );
        let r = |v: &str| e(json!({"name": "R", "type": "range_expr", "value": v}));
        assert_eq!(r("1,2,3"), r("1-3"));
        assert_ne!(r("1-3"), r("1-4"));
        assert_ne!(r("x"), r("1-3"));
        assert_eq!(r("x"), r("x"));
        // Only a `range_expr` is canonicalized.
        let s = |v: &str| e(json!({"name": "R", "type": "string", "value": v}));
        assert_ne!(s("1,2,3"), s("1-3"));
        // An array never shares a key with a non-array.
        assert_ne!(equality_key(&json!([])), equality_key(&json!("[]")));
    }

    /// A float string that does not parse (not one `create_job` makes)
    /// compares by its text.
    #[test]
    fn unparsed_float_strings_compare_by_text() {
        let t = |v: &str| json!([{"name": "F", "type": "float", "value": v}]);
        assert!(transport_tables_equal(&t("x"), &t("x")));
        assert!(!transport_tables_equal(&t("x"), &t("y")));
        assert!(!transport_tables_equal(&t("x"), &t("1.0")));
    }

    fn values(table: serde_json::Value) -> super::EnvironmentParameterValues {
        super::EnvironmentParameterValues {
            document: Document::JobTemplate,
            environment: "E".to_string(),
            values: super::SerializedSymbolTable::from_value(table),
        }
    }

    /// `environment_symbol_table` writes `Env.RawParam` for every value and `Env.Param`
    /// for every value that is not a PATH or LIST[PATH]; a PATH value is a
    /// `string` and a LIST[PATH] value a `list[string]` under
    /// `Env.RawParam` only. Values are copied as stored, and the result is
    /// in name order.
    #[test]
    fn environment_symbol_table_writes_raw_param_for_every_value_and_param_for_all_but_paths() {
        let v = values(json!([
            {"name": "Dirs", "type": "list[path]", "value": ["/a", "b\\c"]},
            {"name": "F", "type": "float", "value": "3.10"},
            {"name": "N", "type": "int", "value": "1"},
            {"name": "P", "type": "path", "value": "/p"},
            {"name": "R", "type": "range_expr", "value": "1-3"},
            {"name": "S", "type": "list[string]", "value": ["x"]},
        ]));
        assert_eq!(
            v.environment_symbol_table(&super::empty_symbol_table())
                .unwrap()
                .as_value(),
            &json!([
                {"name": "Env.Param.F", "type": "float", "value": "3.10"},
                {"name": "Env.Param.N", "type": "int", "value": "1"},
                {"name": "Env.Param.R", "type": "range_expr", "value": "1-3"},
                {"name": "Env.Param.S", "type": "list[string]", "value": ["x"]},
                {"name": "Env.RawParam.Dirs", "type": "list[string]", "value": ["/a", "b\\c"]},
                {"name": "Env.RawParam.F", "type": "float", "value": "3.10"},
                {"name": "Env.RawParam.N", "type": "int", "value": "1"},
                {"name": "Env.RawParam.P", "type": "string", "value": "/p"},
                {"name": "Env.RawParam.R", "type": "range_expr", "value": "1-3"},
                {"name": "Env.RawParam.S", "type": "list[string]", "value": ["x"]},
            ])
        );
    }

    /// `environment_symbol_table` keeps every entry of `base` but its Environment
    /// parameter symbols, which it replaces, and sorts the result by name.
    /// An Environment with no parameters adds nothing, so its symbol table is
    /// `base` without those symbols.
    #[test]
    fn environment_symbol_table_replaces_the_environment_parameter_symbols_of_base() {
        let base = super::SerializedSymbolTable::from_value(json!([
            {"name": "Job.Name", "type": "string", "value": "J"},
            {"name": "Env.Param.Old", "type": "string", "value": "o"},
            {"name": "Env.RawParam.Old", "type": "string", "value": "o"},
            {"name": "Env.ParamX", "type": "string", "value": "kept"},
            {"name": "RawParam.P", "type": "string", "value": "/p"},
        ]));
        let v = values(json!([{"name": "T", "type": "string", "value": "t"}]));
        assert_eq!(
            v.environment_symbol_table(&base).unwrap().as_value(),
            &json!([
                {"name": "Env.Param.T", "type": "string", "value": "t"},
                {"name": "Env.ParamX", "type": "string", "value": "kept"},
                {"name": "Env.RawParam.T", "type": "string", "value": "t"},
                {"name": "Job.Name", "type": "string", "value": "J"},
                {"name": "RawParam.P", "type": "string", "value": "/p"},
            ])
        );
        assert_eq!(
            values(json!([]))
                .environment_symbol_table(&base)
                .unwrap()
                .as_value(),
            &json!([
                {"name": "Env.ParamX", "type": "string", "value": "kept"},
                {"name": "Job.Name", "type": "string", "value": "J"},
                {"name": "RawParam.P", "type": "string", "value": "/p"},
            ])
        );
    }

    /// `environment_symbol_table` refuses a values symbol table that does not read, a `base`
    /// that is not an array, and a result over the entry limit.
    #[test]
    fn environment_symbol_table_errors() {
        use openjd_expr::SerializedSymbolTableError as E;
        assert_eq!(
            values(json!({}))
                .environment_symbol_table(&super::empty_symbol_table())
                .unwrap_err(),
            E::NotAnArray
        );
        assert_eq!(
            values(json!([{"name": "T", "value": "t"}]))
                .environment_symbol_table(&super::empty_symbol_table())
                .unwrap_err(),
            E::NoType("T".to_string())
        );
        let base = super::SerializedSymbolTable::from_value(json!({}));
        assert_eq!(
            values(json!([]))
                .environment_symbol_table(&base)
                .unwrap_err(),
            E::NotAnArray
        );
        // Half the limit of values gives one more than the limit of
        // entries with one base entry; the limit itself fits.
        let half = openjd_expr::MAX_SYMBOL_TABLE_ENTRIES / 2;
        let many = |n: usize| {
            values(serde_json::Value::Array(
                (0..n)
                    .map(|i| json!({"name": format!("T{i}"), "type": "string", "value": "t"}))
                    .collect(),
            ))
        };
        let one = super::SerializedSymbolTable::from_value(json!([
            {"name": "Job.Name", "type": "string", "value": "J"}
        ]));
        assert_eq!(
            many(half).environment_symbol_table(&one).unwrap_err(),
            E::TooManyEntries(2 * half + 1)
        );
        assert_eq!(
            many(half)
                .environment_symbol_table(&super::empty_symbol_table())
                .unwrap()
                .as_value()
                .as_array()
                .map(Vec::len),
            Some(2 * half)
        );
        // A `base` over the cap is refused on its count, whatever the
        // values; its own Environment parameter entries do not count.
        let entry = json!({"name": "Job.Name", "type": "string", "value": "J"});
        let over = super::SerializedSymbolTable::from_value(serde_json::Value::Array(vec![
            entry;
            openjd_expr::MAX_SYMBOL_TABLE_ENTRIES
                + 1
        ]));
        assert_eq!(
            values(json!([]))
                .environment_symbol_table(&over)
                .unwrap_err(),
            E::TooManyEntries(openjd_expr::MAX_SYMBOL_TABLE_ENTRIES + 1)
        );
        // A `base` at the cap is kept whole.
        let at_cap = super::SerializedSymbolTable::from_value(serde_json::Value::Array(vec![
            json!({"name": "Job.Name", "type": "string", "value": "J"});
            openjd_expr::MAX_SYMBOL_TABLE_ENTRIES
        ]));
        assert_eq!(
            values(json!([]))
                .environment_symbol_table(&at_cap)
                .unwrap()
                .as_value()
                .as_array()
                .map(Vec::len),
            Some(openjd_expr::MAX_SYMBOL_TABLE_ENTRIES)
        );
        let dropped = json!({"name": "Env.Param.X", "type": "string", "value": "x"});
        let mostly_dropped =
            super::SerializedSymbolTable::from_value(serde_json::Value::Array(vec![
                dropped;
                openjd_expr::MAX_SYMBOL_TABLE_ENTRIES
                    + 1
            ]));
        assert_eq!(
            values(json!([]))
                .environment_symbol_table(&mostly_dropped)
                .unwrap()
                .as_value(),
            &json!([])
        );
    }

    /// `environment_symbol_table` writes, in transport form, exactly what
    /// `bind_environment_parameter` binds with no `map_path` for the decoded
    /// values, for a value of every Environment parameter type, empty lists
    /// included: the two homes of the rule agree.
    #[test]
    fn environment_symbol_table_agrees_with_bind_environment_parameter() {
        let v = values(json!([
            {"name": "B", "type": "bool", "value": "true"},
            {"name": "E", "type": "list[path]", "value": []},
            {"name": "F", "type": "float", "value": "2.50"},
            {"name": "I", "type": "int", "value": "-9223372036854775808"},
            {"name": "LB", "type": "list[bool]", "value": ["false"]},
            {"name": "LF", "type": "list[float]", "value": ["1e3"]},
            {"name": "LI", "type": "list[int]", "value": ["1", "2"]},
            {"name": "LL", "type": "list[list[int]]", "value": [["1"], []]},
            {"name": "LP", "type": "list[path]", "value": ["/a/", "x\\y", "s3://b/k"]},
            {"name": "LS", "type": "list[string]", "value": []},
            {"name": "P", "type": "path", "value": "C:\\a\\b\\"},
            {"name": "R", "type": "range_expr", "value": "1-3"},
            {"name": "S", "type": "string", "value": " é "},
        ]));
        let mut bound = SymbolTable::new();
        for entry in v.values.entries().unwrap() {
            let entry = entry.unwrap();
            let value = entry.decode(PathFormat::Posix).unwrap();
            bind_environment_parameter(
                &mut bound,
                entry.name,
                &value,
                None::<super::MapPath<'_, String>>,
                |e| e,
            )
            .unwrap();
        }
        let written = v
            .environment_symbol_table(&super::empty_symbol_table())
            .unwrap();
        assert_eq!(
            super::SerializedSymbolTable::from_symtab(
                &written.to_symtab(PathFormat::Posix).unwrap()
            ),
            super::SerializedSymbolTable::from_symtab(&bound)
        );
        assert_eq!(
            written,
            super::SerializedSymbolTable::from_symtab(&bound),
            "already in transport form, in the same order"
        );
    }

    #[test]
    fn is_environment_parameter_symbol_matches_both_prefixes_only() {
        for (name, expected) in [
            ("Env.Param.X", true),
            ("Env.RawParam.X", true),
            ("Env.Param.", true),
            ("Env.Param", false),
            ("Env.ParamX", false),
            ("Env.File.X", false),
            ("Param.X", false),
            ("RawParam.X", false),
        ] {
            assert_eq!(
                super::is_environment_parameter_symbol(name),
                expected,
                "{name}"
            );
        }
    }
}
