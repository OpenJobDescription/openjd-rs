// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Attaching Environment Templates to a Job (Template Schemas §7.4), and
//! resolving `environment:` entries against them (`ENV_PARAMS`, §3.2.1
//! "Resolving External Environments").
//!
//! A submission combines one Job Template with zero or more Environment
//! Templates that the scheduler attaches, in the scheduler's order
//! ([`AttachedEnvironmentTemplate`]). Each attachment's `environment` is an
//! Environment of the Job, before the Job Template's `jobEnvironments` in
//! the Job's Environment order (§1.1 item 7). Job creation resolves each
//! Step's `environment:` entries by name, a `jobEnvironments` entry first
//! and then the attachments ([`EntryTarget`]), and reports what the
//! attachments alone decide ([`Attachments`]); every other rule is that of
//! every Environment of the Job, in `env_params.rs`.

use std::collections::{HashMap, HashSet};

use crate::error::{path_field, ModelError, PathElement, ValidationErrors};
use crate::job;
use crate::template::validate_v2023_09::helpers::capped_name_list;
use crate::template::{self, EnvironmentActivation, EnvironmentTemplate, KnownApplicability};

/// One Environment Template attached to a submission, with an optional
/// label naming the document in messages.
///
/// Without a label the document is named `EnvironmentTemplate[i]`, its
/// 0-based attachment index. A label, typically the file path the template
/// was read from, replaces that name, so an error path reads
/// `conda.yaml -> environment` instead of
/// `EnvironmentTemplate[0] -> environment`.
///
/// Job creation rejects a label that could not name its document
/// unambiguously, before any other check: one longer than
/// [`MAX_LABEL_LEN`](Self::MAX_LABEL_LEN) bytes; an empty one; one with a
/// control or format character (Unicode general categories `Cc` and `Cf`)
/// or a separator other than U+0020 SPACE (`Zs`, `Zl`, `Zp`); one that
/// starts or ends with a space or `->`, or contains ` -> ` (which separate
/// the elements of an error path); `JobTemplate`; another attachment's
/// label; and `EnvironmentTemplate[j]`, the positional name of another
/// attachment `j` that has no label. Labels are caller-trusted queue
/// configuration, so look-alike characters, such as confusables and
/// `Default_Ignorable_Code_Point` fillers (U+3164 HANGUL FILLER), and
/// private-use and unassigned code points are accepted.
#[derive(Debug, Clone, Copy)]
pub struct AttachedEnvironmentTemplate<'a> {
    /// The decoded, validated template.
    pub template: &'a EnvironmentTemplate,
    /// How to name this document in messages; `None` for the positional
    /// default.
    pub label: Option<&'a str>,
}

impl<'a> AttachedEnvironmentTemplate<'a> {
    /// The longest label, in bytes, that job creation accepts.
    ///
    /// Long enough for a file path relative to a queue's configuration, or
    /// most absolute ones (Windows' classic `MAX_PATH` is 260 characters).
    /// A label is copied into each Step's status row, `superseded_by`,
    /// values entry and discarded requirement for its document, and into
    /// messages, so without a cap the size of a Job and of its errors grows
    /// as Steps times attachments times label length.
    pub const MAX_LABEL_LEN: usize = 1024;

    /// Attach `template` with the positional default name.
    #[must_use]
    pub fn new(template: &'a EnvironmentTemplate) -> Self {
        Self {
            template,
            label: None,
        }
    }

    /// Name this document `label` in messages.
    #[must_use]
    pub fn with_label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }
}

impl<'a> From<&'a EnvironmentTemplate> for AttachedEnvironmentTemplate<'a> {
    fn from(template: &'a EnvironmentTemplate) -> Self {
        Self::new(template)
    }
}

/// Check the labels of `attached`
/// ([`AttachedEnvironmentTemplate`]), in attachment order: the first one
/// that could not name its document unambiguously is a
/// `ModelError::DecodeValidation`, the form of the job-creation pipeline's
/// other caller-argument errors (`preprocess_job_parameters`' template
/// directory), naming the attachment by its index.
pub(super) fn check_labels(attached: &[AttachedEnvironmentTemplate<'_>]) -> Result<(), ModelError> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (i, att) in attached.iter().enumerate() {
        let Some(label) = att.label else {
            continue;
        };
        let problem = label_problem(label, i, attached).or_else(|| {
            seen.get(label)
                .map(|j| format!("is '{label}', the label of attached Environment Template {j}"))
        });
        if let Some(problem) = problem {
            return Err(ModelError::DecodeValidation(format!(
                "The label of attached Environment Template {i} {problem}."
            )));
        }
        seen.insert(label, i);
    }
    Ok(())
}

/// What is wrong with `label`, the label of attachment `index` of
/// `attached`, on its own: `None` when it can name its document. The
/// length is checked first, so the other checks read at most
/// [`MAX_LABEL_LEN`](AttachedEnvironmentTemplate::MAX_LABEL_LEN) bytes.
///
/// A label is text a reader takes for the document's name, so it may not
/// hold control (Unicode general category `Cc`, which includes U+0085),
/// format (`Cf`, such as U+200B ZERO WIDTH SPACE and U+202E RIGHT-TO-LEFT
/// OVERRIDE) or separator (`Zs`, `Zl`, `Zp`) characters other than U+0020
/// SPACE, which may not start or end it. Nor may it start or end with
/// `->`, or contain ` -> `, which separate the elements of an error path.
/// Labels are caller-trusted queue configuration: look-alike characters,
/// such as confusables and `Default_Ignorable_Code_Point` fillers (U+3164
/// HANGUL FILLER), and private-use (`Co`) and unassigned (`Cn`) code
/// points, are accepted.
fn label_problem(
    label: &str,
    index: usize,
    attached: &[AttachedEnvironmentTemplate<'_>],
) -> Option<String> {
    let max = AttachedEnvironmentTemplate::MAX_LABEL_LEN;
    if label.len() > max {
        return Some(format!(
            "is {} bytes long, more than the limit of {max} bytes",
            label.len()
        ));
    }
    if label.is_empty() {
        return Some("is empty".to_string());
    }
    let character = |kind: &str, c: char| {
        Some(format!(
            "contains the {kind} character U+{:04X}",
            u32::from(c)
        ))
    };
    for c in label.chars() {
        if c.is_control() {
            return character("control", c);
        }
        if is_format_character(c) {
            return character("format", c);
        }
        if c.is_whitespace() && c != ' ' {
            return character("separator", c);
        }
    }
    if label.starts_with(' ') || label.ends_with(' ') {
        return Some("starts or ends with a space".to_string());
    }
    if label.contains(" -> ") {
        return Some("contains ' -> ', which separates the elements of an error path".to_string());
    }
    if label.starts_with("->") || label.ends_with("->") {
        return Some(
            "starts or ends with '->', which separates the elements of an error path".to_string(),
        );
    }
    if label == "JobTemplate" {
        return Some("is 'JobTemplate', the name of the Job Template in error paths".to_string());
    }
    // `EnvironmentTemplate[j]` names attachment `j` only when `j` has no
    // label; any other spelling, such as `EnvironmentTemplate[01]`, names
    // no document.
    let positional = label
        .strip_prefix("EnvironmentTemplate[")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|digits| digits.parse::<usize>().ok())
        .filter(|j| {
            *j != index
                && attached.get(*j).is_some_and(|a| a.label.is_none())
                && label == format!("EnvironmentTemplate[{j}]")
        });
    positional.map(|j| {
        format!("is '{label}', the name of attached Environment Template {j} without a label")
    })
}

/// Whether `c` is a format character, Unicode general category `Cf`, which
/// Rust's standard library does not classify.
///
/// The ranges are the `Cf` code points of Unicode 16.0.0 (the same set as
/// 15.0.0), the version openjd-expr's Unicode tables are pinned to,
/// generated with CPython 3.14's `unicodedata` as `tests::REJECTED` says.
/// They are a subset of openjd-expr's `NONPRINTABLE`
/// (`crates/openjd-expr/src/functions/unicode_tables.rs`, the code points
/// `repr_py` escapes), which is crate-private; `tests` checks every `char`
/// against it through `ExprValue::repr_python`, so regenerating either
/// table on another Unicode version fails there.
fn is_format_character(c: char) -> bool {
    const FORMAT: &[(u32, u32)] = &[
        (0x00AD, 0x00AD),
        (0x0600, 0x0605),
        (0x061C, 0x061C),
        (0x06DD, 0x06DD),
        (0x070F, 0x070F),
        (0x0890, 0x0891),
        (0x08E2, 0x08E2),
        (0x180E, 0x180E),
        (0x200B, 0x200F),
        (0x202A, 0x202E),
        (0x2060, 0x2064),
        (0x2066, 0x206F),
        (0xFEFF, 0xFEFF),
        (0xFFF9, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0001, 0xE0001),
        (0xE0020, 0xE007F),
    ];
    let c = u32::from(c);
    FORMAT.iter().any(|&(lo, hi)| (lo..=hi).contains(&c))
}

/// The document of attachment `index`, as statuses and values name it.
pub(super) fn attached_document(
    index: usize,
    attached: &AttachedEnvironmentTemplate<'_>,
) -> job::Document {
    job::Document::EnvironmentTemplate {
        index,
        label: attached.label.map(str::to_string),
    }
}

/// The path prefix naming attachment `index` in error paths: its label,
/// or `EnvironmentTemplate[i]`.
pub(super) fn attached_path(
    index: usize,
    attached: &AttachedEnvironmentTemplate<'_>,
) -> Vec<PathElement> {
    match attached.label {
        Some(label) => vec![PathElement::Field(label.to_string())],
        None => vec![
            PathElement::Field("EnvironmentTemplate".to_string()),
            PathElement::Index(index),
        ],
    }
}

/// What an `environment:` entry's name refers to (§3.2.1): an index into
/// the Environments of the Job ([`Submission::candidates`](super::Submission::candidates)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EntryTarget {
    /// The first `jobEnvironments` entry of that name; it is never
    /// resolved against the attachments (§3.2.1, first paragraph).
    JobEnvironment(usize),
    /// The one attachment of that name (item 1).
    Attached(usize),
    /// Two or more attachments, in attachment order (item 3).
    Ambiguous(Vec<usize>),
    /// None (item 2).
    Absent,
}

impl EntryTarget {
    /// The Environments the entry refers to: one, several for a name two or
    /// more attachments define, or none.
    pub(crate) fn targets(&self) -> &[usize] {
        match self {
            Self::JobEnvironment(c) | Self::Attached(c) => std::slice::from_ref(c),
            Self::Ambiguous(many) => many,
            Self::Absent => &[],
        }
    }

    /// The one Environment the entry refers to, if it refers to exactly
    /// one.
    pub(crate) fn single(&self) -> Option<usize> {
        match self {
            Self::JobEnvironment(c) | Self::Attached(c) => Some(*c),
            Self::Ambiguous(_) | Self::Absent => None,
        }
    }
}

/// The attachments of a submission, set up for resolving `environment:`
/// entries against them and for the conditions they alone decide.
pub(crate) struct Attachments {
    /// How many there are; they are Environments `0..len` of the Job.
    len: usize,
    /// Each attachment's document name, for the lists of attachments in
    /// messages, which are capped like every list there, since labels are
    /// caller-supplied and may be long.
    doc_names: Vec<String>,
    /// Each `jobEnvironments` name's first entry, as an index into the
    /// Environments of the Job.
    job: HashMap<String, usize>,
    /// The attachments of each name, in attachment order.
    attached: HashMap<String, Vec<usize>>,
    /// Attachments no enabled entry can reach: every attachment when the
    /// Job Template does not list `ENV_PARAMS`, so it has no
    /// `environment:` entries (§3.2 item 3); else one named like a
    /// `jobEnvironments` entry (§3.2.1 item 4), which no entry reaches, or like another
    /// attachment (item 3), which only a disabled entry reaches, to decline
    /// it. Their missing parameters are not reported for each Step
    /// ([`missing_parameters`](Self::missing_parameters)), but once, at the
    /// attachment ([`unreachable_required`](Self::unreachable_required)).
    unreachable: HashSet<usize>,
    /// For each unreachable attachment that applies to a Step with no entry
    /// for it (`ALWAYS` or `BY_DEFAULT`) and has parameters without a
    /// `default`: the attachment, the path, and the message, which
    /// [`report_unreachable`](Self::report_unreachable) reports where it
    /// applies to some Step that is not stopped (§3.2 constraint 7).
    unreachable_required: Vec<(usize, Vec<PathElement>, String)>,
}

impl Attachments {
    /// Index the Environments of the Job, `candidates`, the first
    /// `attached` of which are the attachments, each with its document's
    /// name and whether that document lists `ENV_PARAMS`, in a Job
    /// Template that lists `ENV_PARAMS` exactly when `job_lists_env_params`.
    pub(crate) fn new(
        candidates: &[super::Candidate<'_>],
        attached: usize,
        job_lists_env_params: bool,
    ) -> Self {
        let (own, job_envs) = candidates.split_at(attached);
        let mut job = HashMap::new();
        for (k, c) in job_envs.iter().enumerate() {
            job.entry(c.environment.name.clone())
                .or_insert(attached + k);
        }
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (d, c) in own.iter().enumerate() {
            by_name
                .entry(c.environment.name.clone())
                .or_default()
                .push(d);
        }
        let doc_names: Vec<String> = own.iter().map(|c| c.document.to_string()).collect();
        let mut unreachable = HashSet::new();
        let mut unreachable_required = Vec::new();
        for (d, c) in own.iter().enumerate() {
            let env = c.environment;
            let same_name = &by_name[&env.name];
            let named_like_job = job.contains_key(&env.name);
            if job_lists_env_params && !named_like_job && same_name.len() < 2 {
                continue;
            }
            unreachable.insert(d);
            let required = required_names(env);
            if required.is_empty()
                || env.applies(c.lists_env_params, template::KnownEntry::Absent)
                    != KnownApplicability::Applies
            {
                continue;
            }
            let required_list = capped_name_list(required.iter().copied(), required.len());
            let path = path_field(&c.path, "envParameterDefinitions");
            let message = if !job_lists_env_params {
                format!(
                    "Environment '{}' is attached to a Job Template that does not list \
                     ENV_PARAMS, so no 'environment:' dependency can reach it (Template Schemas \
                     §3.2 item 3), and it has parameters without a default that no Step can \
                     supply: {required_list}. {}, and the submission is rejected (§3.2.1).",
                    env.name,
                    applies_phrase(env, false)
                )
            } else if named_like_job {
                format!(
                    "Environment '{}' has the same name as a jobEnvironments entry of the Job \
                     Template, so no 'environment:' dependency can reach it (Template Schemas \
                     §3.2.1 item 4), and it has parameters without a default that no Step can \
                     supply: {required_list}. {}, and the submission is rejected (§3.2.1).",
                    env.name,
                    applies_phrase(env, false)
                )
            } else {
                format!(
                    "Environment '{}' is defined by {} attached Environment Templates ({}), so \
                     no enabled 'environment:' dependency can reach it (Template Schemas §3.2.1 \
                     item 3), and it has parameters without a default that no Step can supply: \
                     {required_list}. {}, and the submission is rejected (§3.2.1).",
                    env.name,
                    same_name.len(),
                    capped_name_list(
                        same_name.iter().map(|d| doc_names[*d].as_str()),
                        same_name.len()
                    ),
                    applies_phrase(env, true)
                )
            };
            unreachable_required.push((d, path, message));
        }
        Self {
            len: attached,
            doc_names,
            job,
            attached: by_name,
            unreachable,
            unreachable_required,
        }
    }

    /// What an entry naming `name` refers to: a `jobEnvironments` entry first,
    /// then the attachments of that name (§3.2.1).
    pub(crate) fn resolve(&self, name: &str) -> EntryTarget {
        if let Some(&c) = self.job.get(name) {
            return EntryTarget::JobEnvironment(c);
        }
        match self.attached.get(name).map_or(&[][..], Vec::as_slice) {
            [] => EntryTarget::Absent,
            [d] => EntryTarget::Attached(*d),
            many => EntryTarget::Ambiguous(many.to_vec()),
        }
    }

    /// Report what an enabled entry naming `environment` resolved to
    /// (`target`, §3.2.1 items 1–3) at `env_path`, its `environment` key:
    /// an error for a required one that names nothing, and for a name two
    /// or more attachments define. Returns whether it is an optional one
    /// that names nothing, which has no effect.
    pub(crate) fn report_entry(
        &self,
        target: &EntryTarget,
        environment: &str,
        required: bool,
        env_path: &[PathElement],
        errors: &mut ValidationErrors,
    ) -> bool {
        match target {
            EntryTarget::Absent if !required => true,
            EntryTarget::Absent => {
                let attached_list = if self.doc_names.is_empty() {
                    "no Environment Template is attached".to_string()
                } else {
                    format!(
                        "none of the attached Environment Templates ({}) defines it",
                        capped_name_list(
                            self.doc_names.iter().map(String::as_str),
                            self.doc_names.len()
                        )
                    )
                };
                errors.add(
                    env_path,
                    format!(
                        "names Environment '{environment}', which is not a jobEnvironments entry \
                         of the Job Template, and {attached_list}. The entry is required; set \
                         'required: false' if the Step can run without the Environment \
                         (Template Schemas §3.2.1 item 2)."
                    ),
                );
                false
            }
            EntryTarget::Ambiguous(many) => {
                errors.add(
                    env_path,
                    format!(
                        "names Environment '{environment}', which {} attached Environment \
                         Templates define ({}); an entry must match exactly one (Template \
                         Schemas §3.2.1 item 3).",
                        many.len(),
                        capped_name_list(
                            many.iter().map(|d| self.doc_names[*d].as_str()),
                            many.len()
                        )
                    ),
                );
                false
            }
            EntryTarget::JobEnvironment(_) | EntryTarget::Attached(_) => false,
        }
    }

    /// Whether Environment `c` of the Job is an attachment.
    pub(crate) fn is_attached(&self, c: usize) -> bool {
        c < self.len
    }

    /// Whether attachment `doc` is unreachable by every enabled entry
    /// ([`unreachable`](Self::unreachable)), so its missing parameters are
    /// reported once, at the attachment, and not for each Step.
    pub(crate) fn is_unreachable(&self, doc: usize) -> bool {
        self.unreachable.contains(&doc)
    }

    /// Report, through `add`, the attachment-level error of each
    /// unreachable attachment with parameters no Step can supply
    /// ([`unreachable_required`](Self::unreachable_required)) for which
    /// `applies(doc)` holds: it applies to some Step that is not stopped.
    pub(crate) fn report_unreachable(
        &self,
        applies: impl Fn(usize) -> bool,
        mut add: impl FnMut(usize, &[PathElement], String),
    ) {
        for (doc, path, message) in &self.unreachable_required {
            if applies(*doc) {
                add(*doc, path, message.clone());
            }
        }
    }
}

/// How the unreachable-attachment messages say that `env` applies to the
/// Steps (§3.2 constraint 7), whatever its `enableIf` or `exclusiveGroup`.
/// `declinable` says whether a disabled entry can decline it (an
/// ambiguous name, §3.2.1 item 3, in a Job Template that lists
/// `ENV_PARAMS`), in which case it is reported only where some Step does
/// not.
fn applies_phrase(env: &template::Environment, declinable: bool) -> &'static str {
    let decided_alone = env.enable_if.is_some() || env.effective_exclusive_group().is_some();
    match (env.activation(), declinable, decided_alone) {
        (EnvironmentActivation::ByDefault, true, true) => {
            "Its activation is BY_DEFAULT, so it applies to every Step that does not decline it \
             with a disabled entry, whatever its enableIf and exclusiveGroup (§3.2 constraint \
             7), and at least one Step does not decline it"
        }
        (EnvironmentActivation::ByDefault, true, false) => {
            "Its activation is BY_DEFAULT, so it applies to every Step that does not decline it \
             with a disabled entry, and at least one Step does not decline it"
        }
        (EnvironmentActivation::ByDefault, false, true) => {
            "Its activation is BY_DEFAULT, so it applies to every Step whatever its enableIf \
             and exclusiveGroup (§3.2 constraint 7)"
        }
        (EnvironmentActivation::ByDefault, false, false) => {
            "Its activation is BY_DEFAULT, so every Session enters it"
        }
        // An `ON_REQUEST` one applies to no Step without an entry, so it has
        // no such error.
        (EnvironmentActivation::Always | EnvironmentActivation::OnRequest, _, _) => {
            "Its activation is ALWAYS, so every Session enters it"
        }
    }
}

/// The names of `env`'s parameters without a `default`, once each.
fn required_names(env: &template::Environment) -> Vec<&str> {
    let mut seen = HashSet::new();
    env.env_parameter_definitions
        .iter()
        .flatten()
        .filter(|d| seen.insert(d.name()) && d.default.is_none())
        .map(|d| d.name())
        .collect()
}

/// The error, at the Step, for the parameters without a `default`,
/// `names`, that a Step does not supply for `env`, an attached Environment
/// labelled `label` that has the name of a `stepEnvironments` entry of the
/// Step (§3.2.1 item 5): no entry of the Step can reach it, so it applies
/// to the Step only by its `activation` (§3.2 constraint 7), and the
/// constraint 7 advice to supply them could not be followed.
pub(crate) fn named_like_step_environment_message(
    env: &template::Environment,
    label: &str,
    names: &[&str],
) -> String {
    format!(
        "cannot supply the parameters without a default of Environment {label}: {}. It has the \
         same name as a stepEnvironments entry of this Step, so no 'environment:' dependency of \
         this Step can reach it (Template Schemas §3.2.1 item 5), and its activation is {}, so \
         it applies to this Step (§3.2 constraint 7).",
        capped_name_list(names.iter().copied(), names.len()),
        env.activation().as_str()
    )
}

/// The constraint 7 reason for attached Environments, which completes
/// [`missing_parameters_message`](crate::template::validate_v2023_09::env_params::missing_parameters_message).
pub(crate) const EVERY_ATTACHED_ENVIRONMENT: &str =
    "every attached Environment with activation ALWAYS, each one with \
     activation BY_DEFAULT that the Step does not decline, and each one \
     with activation ON_REQUEST that the Step requests; Template Schemas §3.2.1";

#[cfg(test)]
mod tests {
    use super::*;
    use openjd_expr::ExprValue;

    /// The code points of Unicode 16.0.0's general categories `Cc`, `Cf`,
    /// `Zs` (less U+0020), `Zl` and `Zp`, with the kind of character the
    /// label rule names. Generated with CPython 3.14's `unicodedata`
    /// (`unidata_version` 16.0.0, the version of openjd-expr's tables):
    ///
    /// ```text
    /// import unicodedata as u
    /// kind = {'Cc': 'control', 'Cf': 'format', 'Zs': 'separator',
    ///         'Zl': 'separator', 'Zp': 'separator'}
    /// rows, s = [], None
    /// for cp in range(0x110001):
    ///     k = kind.get(u.category(chr(cp))) if cp < 0x110000 and cp != 0x20 else None
    ///     if s and (k != s[2] or cp != s[1] + 1): rows.append(s); s = None
    ///     if k: s = (s[0], cp, k) if s else (cp, cp, k)
    /// for a, b, k in rows: print(f'(0x{a:04X}, 0x{b:04X}, "{k}"),')
    /// ```
    const REJECTED: &[(u32, u32, &str)] = &[
        (0x0000, 0x001F, "control"),
        (0x007F, 0x009F, "control"),
        (0x00A0, 0x00A0, "separator"),
        (0x00AD, 0x00AD, "format"),
        (0x0600, 0x0605, "format"),
        (0x061C, 0x061C, "format"),
        (0x06DD, 0x06DD, "format"),
        (0x070F, 0x070F, "format"),
        (0x0890, 0x0891, "format"),
        (0x08E2, 0x08E2, "format"),
        (0x1680, 0x1680, "separator"),
        (0x180E, 0x180E, "format"),
        (0x2000, 0x200A, "separator"),
        (0x200B, 0x200F, "format"),
        (0x2028, 0x2029, "separator"),
        (0x202A, 0x202E, "format"),
        (0x202F, 0x202F, "separator"),
        (0x205F, 0x205F, "separator"),
        (0x2060, 0x2064, "format"),
        (0x2066, 0x206F, "format"),
        (0x3000, 0x3000, "separator"),
        (0xFEFF, 0xFEFF, "format"),
        (0xFFF9, 0xFFFB, "format"),
        (0x110BD, 0x110BD, "format"),
        (0x110CD, 0x110CD, "format"),
        (0x13430, 0x1343F, "format"),
        (0x1BCA0, 0x1BCA3, "format"),
        (0x1D173, 0x1D17A, "format"),
        (0xE0001, 0xE0001, "format"),
        (0xE0020, 0xE007F, "format"),
    ];

    /// The number of code points of Unicode 16.0.0's categories `Co`
    /// (private use) and `Cn` (unassigned), from the same `unicodedata`:
    /// `sum(u.category(chr(cp)) in ('Co', 'Cn') for cp in range(0x110000))`.
    const PRIVATE_USE_AND_UNASSIGNED: usize = 957_001;

    /// The label rule rejects exactly [`REJECTED`], naming each character's
    /// kind, and accepts every other `char`. Checked against openjd-expr's
    /// printability table through its public API (`repr_python` escapes a
    /// code point exactly when it is in `NONPRINTABLE`, category `C*` or
    /// `Z*` less U+0020): every rejected character is one it escapes, and
    /// the characters it escapes that the rule accepts number exactly the
    /// `Co` and `Cn` code points, the rest of `C*` (`Cs` is not a `char`).
    #[test]
    fn a_label_rejects_exactly_control_format_and_separator_characters() {
        let mut accepted_escaped = 0usize;
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            let cp = u32::from(c);
            let kind = REJECTED
                .iter()
                .find(|(lo, hi, _)| (*lo..=*hi).contains(&cp))
                .map(|(_, _, kind)| *kind);
            let problem = label_problem(&format!("a{c}b"), 0, &[]);
            assert_eq!(
                problem,
                kind.map(|k| format!("contains the {k} character U+{cp:04X}")),
                "U+{cp:04X}"
            );
            let escaped = !matches!(c, '\'' | '\\')
                && ExprValue::String(c.to_string()).repr_python() != format!("ExprValue('{c}')");
            if kind.is_some() {
                assert!(
                    escaped,
                    "U+{cp:04X} is rejected but printable for openjd-expr"
                );
            } else if escaped {
                accepted_escaped += 1;
            }
        }
        assert_eq!(
            accepted_escaped, PRIVATE_USE_AND_UNASSIGNED,
            "openjd-expr's NONPRINTABLE is not Unicode 16.0.0's C* and Z* less U+0020: \
             regenerate REJECTED, PRIVATE_USE_AND_UNASSIGNED and is_format_character \
             on its version"
        );
    }
}
