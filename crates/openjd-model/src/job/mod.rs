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
    EnvironmentScope, EnvironmentStatus, OptionalEntryNotFound, StepEnvironmentStatus,
    StepEnvironmentStatuses,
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
    pub step_environments: Option<Vec<Environment>>,
    pub parameter_space: Option<StepParameterSpace>,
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
    /// runtime.
    #[serde(rename = "resolvedSymTab", skip_serializing_if = "Option::is_none")]
    pub resolved_symtab: Option<SerializedSymbolTable>,
    /// The Job Environments this Step's Sessions enter (`ENV_PARAMS`,
    /// Template Schemas §4 item 4), in the order of
    /// [`Job::job_environments`]: every one with `activation: ALWAYS`,
    /// every one with `activation: BY_DEFAULT` that the Step does not decline
    /// with a disabled `environment:` entry (§3.2 item 3.2), and every one with
    /// `activation: ON_REQUEST` that an enabled entry of the Step requests.
    /// Each names an entry of `Job::job_environments` by `(document,
    /// environment)`.
    ///
    /// `None` means every Job Environment, which is every Step of a Job
    /// whose Job Template uses no `activation: ON_REQUEST` and no disabled
    /// `environment:` entry; then the field is not serialized. Job creation
    /// writes `None` for a Step that enters every Job Environment, so a Job
    /// from [`create_job`](crate::create_job()) never holds `Some` of the
    /// full list, and [`Step::enters_same_job_environments`] can compare the
    /// field directly.
    /// The Step's own `step_environments` are also in its Environment set,
    /// entered after these, and are not listed here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_job_environments: Option<Vec<EnvironmentRef>>,
    /// What job creation decided about this Step's Environments
    /// (`ENV_PARAMS`, Template Schemas §7.4.1 steps 3 and 4): every
    /// Environment it considered, in the Job's Environment order, with
    /// whether its Sessions enter it or which decision left it out, and its
    /// `required: false` `environment:` entries that named no Environment.
    ///
    /// `Some` exactly when the Job Template lists `ENV_PARAMS`, even when
    /// the Step considered no Environment (`environments` is then empty).
    /// `None` means the Job was created from a Job Template without
    /// `ENV_PARAMS`, where every Job Environment behaves as `ALWAYS` (§4
    /// item 4): the Step's Sessions enter every Job Environment and every
    /// Step Environment, and no entry can name a missing one. `None` is not
    /// serialized, so such a Job serializes without the key.
    ///
    /// Job creation builds [`entered_job_environments`](Self::entered_job_environments)
    /// from the same decisions: with `Some`, it lists the `Entered`
    /// Environments of scope [`EnvironmentScope::Job`], in order, or is
    /// `None` when that is every Job Environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_statuses: Option<StepEnvironmentStatuses>,
}

impl Step {
    /// Whether this Step's Sessions enter the Job Environment `name`
    /// declared by `document` (Template Schemas §4 item 4): true for every
    /// Job Environment when [`entered_job_environments`](Self::entered_job_environments) is `None`,
    /// else when it lists `(document, name)`.
    #[must_use]
    pub fn enters_job_environment(&self, document: &Document, name: &str) -> bool {
        self.entered_job_environments.as_ref().is_none_or(|refs| {
            refs.iter()
                .any(|r| &r.document == document && r.environment == name)
        })
    }

    /// Whether this Step's Sessions enter the same Job Environments as
    /// `other`'s (How Jobs Are Run, Environment Parameters): one Session
    /// may run Tasks of both Steps without exiting and entering Job
    /// Environments between them only when this holds. (Each Step's own
    /// `step_environments` are entered and exited around its Tasks.) Compares
    /// [`entered_job_environments`](Self::entered_job_environments), whose `None` is the full list.
    #[must_use]
    pub fn enters_same_job_environments(&self, other: &Step) -> bool {
        self.entered_job_environments == other.entered_job_environments
    }
}

/// The document of a submission that declares something (Template Schemas
/// §1.2): the Job Template, or one of the Environment Templates the
/// scheduler attaches.
///
/// Environment names are unique within one document but not across
/// documents: an attached Environment may share its `name` with a Job
/// Environment (§3.2.1 item 4) or with another attachment's. A consumer
/// therefore keys an Environment on `(document, name)`. Job creation
/// attaches no Environment Templates, so it writes only `JobTemplate`.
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

/// One Job Environment of a Job, named by the document that declares it
/// and its `name` (`ENV_PARAMS`): the key of
/// [`Step::entered_job_environments`]. Names are unique within one document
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
    /// Filtered symbol table containing only symbols referenced by this
    /// environment's format strings (variables, actions, embedded files, let bindings).
    /// `None` for a step environment, whose symbols are carried in the
    /// step's `Step::resolved_symtab`.
    #[serde(rename = "resolvedSymTab", skip_serializing_if = "Option::is_none")]
    pub resolved_symtab: Option<SerializedSymbolTable>,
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
    use super::Document;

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
}
