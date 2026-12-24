// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Expression evaluator with memory-bounded and operation-bounded execution.
//!
//! Walks the Python AST produced by `ruff_python_parser` and evaluates it
//! against a symbol table, mirroring the Python `Evaluator` class in
//! `openjd.expr._eval._evaluator`.

use ruff_python_ast as ast;

use crate::error::{write_caret_line, ExpressionError, ExpressionErrorKind};
use crate::eval::op_table::OperatorTable;
use crate::path_mapping::PathFormat;
use crate::symbol_table::SymbolTable;
use crate::value::{ExprValue, Float64};

/// Append the `"  <expr>\n  <caret-line>\n"` block for a sub-error to
/// `msg`. No-op if the sub-error has no attached source.
///
/// Used by `eval_ifexp` to render both branches of a failing ternary.
/// `trailing_newline = true` keeps the final newline, `false` strips it
/// (so the very last sub-error doesn't add a dangling blank line).
fn append_sub_error(msg: &mut String, err: &ExpressionError, is_last: bool) {
    let Some(src) = err.expr() else {
        return;
    };
    msg.push_str("  ");
    msg.push_str(src);
    msg.push('\n');
    if let (Some(col), Some(end)) = (err.col_offset(), err.end_col_offset()) {
        msg.push_str("  ");
        let caret_off = err.caret_offset().unwrap_or(0);
        let _ = write_caret_line(msg, col, end, caret_off);
        if !is_last {
            msg.push('\n');
        }
    }
}

/// Outcome of evaluating a sub-expression whose failure an enclosing
/// construct may absorb (see [`Evaluator::eval_speculative`]).
enum Speculative<T = ExprValue> {
    /// Evaluated to a value; a returned `ExprValue` is tracked.
    Value(T),
    /// Failed with a value error that the caller absorbs. The
    /// evaluator's live footprint has been reset to what it was before
    /// the attempt; the spend (peak memory, operation count) stands.
    Absorbed(ExpressionError),
}

/// A value an `and`/`or` with an unresolved operand might return at run
/// time (see [`Evaluator::eval_boolop`]).
enum BoolOpOutcome {
    /// Exactly this value. Deduced from an unresolved `bool`, `nulltype`,
    /// or unknown-typed operand that decides the result — `or` returns a
    /// `bool` only as `true`, `and` returns any decider only as `false` or
    /// `null`. Not tracked: it exists only to compare outcomes.
    Exact(ExprValue),
    /// Some value of this type: an unresolved operand that may be
    /// returned. Never `unresolved[T]` itself.
    Typed(ExprType),
}

/// Result of [`Evaluator::eval_boolop_outcomes`].
enum BoolOpEval {
    /// The result is known: this value, tracked.
    Value(ExprValue),
    /// The result is unknown until run time; it is one of `outcomes`.
    /// Nothing is tracked. A nested `and`/`or` operand passes this list
    /// to its parent instead of merging it into one union type, so the
    /// parent still knows that, say, the `bool` of `Flag and 1` can only
    /// be `false` (`Flag and 1 or 0` → `unresolved[int]`).
    Outcomes {
        /// Every value the operator could return. Never empty.
        outcomes: Vec<BoolOpOutcome>,
        /// Whether an operand's value error was absorbed (it might
        /// otherwise have been returned), which rules out a concrete
        /// result in an enclosing `and`/`or`.
        absorbed: bool,
    },
}

/// Whether the concrete operand `val` decides an `and`/`or` when reached:
/// `or` returns the first operand that is neither `null` nor `false`,
/// `and` the first that is. EXPR treats only `null` and `false` as falsy.
fn boolop_decides(op: ast::BoolOp, val: &ExprValue) -> bool {
    let falsy = matches!(val, ExprValue::Null | ExprValue::Bool(false));
    match op {
        ast::BoolOp::And => falsy,
        ast::BoolOp::Or => !falsy,
    }
}

/// Record what an unresolved, **non-last** `and`/`or` operand of type
/// `constraint` could return, and report whether it can let evaluation
/// pass on to the next operand.
///
/// Each member of `constraint` (one, or each member of a union) is
/// classified by the values it denotes:
///
/// | Member | `or` returns it as | `or` passes on | `and` returns it as | `and` passes on |
/// |--------|--------------------|----------------|---------------------|-----------------|
/// | `nulltype` | — | yes | exactly `null` | no |
/// | `bool` | exactly `true` | yes (`false`) | exactly `false` | yes (`true`) |
/// | `any`, a type variable | `any` | yes | exactly `false` or `null` | yes |
/// | `noreturn` | — | no | — | no |
/// | any other type `T` | `T` | no | — | yes |
///
/// A `false` return means every value of `constraint` decides the
/// operator (or none returns), so at run time no later operand is ever
/// evaluated.
fn unresolved_boolop_outcomes(
    op: ast::BoolOp,
    constraint: &ExprType,
    outcomes: &mut Vec<BoolOpOutcome>,
) -> bool {
    use crate::types::TypeCode;
    let members = if constraint.code() == TypeCode::Union {
        constraint.params()
    } else {
        std::slice::from_ref(constraint)
    };
    let mut passes = false;
    for member in members {
        match (member.code(), op) {
            (TypeCode::NoReturn, _) => {}
            (TypeCode::NullType, ast::BoolOp::Or) => passes = true,
            (TypeCode::NullType, ast::BoolOp::And) => {
                outcomes.push(BoolOpOutcome::Exact(ExprValue::Null));
            }
            (TypeCode::Bool, ast::BoolOp::Or) => {
                outcomes.push(BoolOpOutcome::Exact(ExprValue::Bool(true)));
                passes = true;
            }
            (TypeCode::Bool, ast::BoolOp::And) => {
                outcomes.push(BoolOpOutcome::Exact(ExprValue::Bool(false)));
                passes = true;
            }
            (
                TypeCode::Any
                | TypeCode::Unresolved
                | TypeCode::TypeVarT
                | TypeCode::TypeVarT1
                | TypeCode::TypeVarT2
                | TypeCode::TypeVarT3,
                _,
            ) => {
                match op {
                    ast::BoolOp::Or => outcomes.push(BoolOpOutcome::Typed(ExprType::ANY)),
                    ast::BoolOp::And => {
                        outcomes.push(BoolOpOutcome::Exact(ExprValue::Bool(false)));
                        outcomes.push(BoolOpOutcome::Exact(ExprValue::Null));
                    }
                }
                passes = true;
            }
            (_, ast::BoolOp::Or) => outcomes.push(BoolOpOutcome::Typed(member.clone())),
            (_, ast::BoolOp::And) => passes = true,
        }
    }
    passes
}

/// Whether `a` and `b` are the same value: of the same type, equal, and,
/// for a float, written with the same text (2026-02 §1.3.4), element by
/// element in a list. A conditional with an unknown condition whose
/// branches give the same value has that value
/// ([`Evaluator::eval_ifexp`]). Values of different types are never the
/// same, so `1 if U else 1.0` stays unresolved. Paths compare by their
/// text: every path an evaluation produces has the evaluator's path
/// format, since a symbol of another format is rejected when it is read.
/// Each element comparison is bounded by the lists the branches already
/// built and charged for.
fn identical(a: &ExprValue, b: &ExprValue) -> bool {
    if a.expr_type() != b.expr_type() {
        return false;
    }
    match (a, b) {
        // `Float64` equality compares the value and the text it renders.
        (ExprValue::Float(x), ExprValue::Float(y)) => x == y,
        (ExprValue::ListFloat(x), ExprValue::ListFloat(y)) => x == y,
        (ExprValue::ListList(x, _, _), ExprValue::ListList(y, _, _)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(ex, ey)| identical(ex, ey))
        }
        _ => a.equals(b),
    }
}

/// Default memory limit: 100 million bytes.
pub const DEFAULT_MEMORY_LIMIT: usize = 100_000_000; // 100 million bytes per spec

/// Default operation limit: 10 million.
pub const DEFAULT_OPERATION_LIMIT: usize = 10_000_000;

/// Bytes of a value that one operation pays for. Processing a string adds
/// `ceil(len / STRING_BYTES_PER_OP)` operations (`count_string_ops`), and
/// reading a variable adds `floor(memory_size / STRING_BYTES_PER_OP)` for
/// the copy it returns (`Evaluator::charge_read`).
const STRING_BYTES_PER_OP: usize = 256;

/// Maximum number of distinct regex patterns that may be cached per evaluation.
///
/// When the cap is reached, a miss first evicts the releasable entry cached
/// first (in insertion order, not by use); only when every entry is leased
/// or lent is the new regex used uncached, charged until its function
/// returns (see `RegexCache`).  Thirty-two entries
/// is generous for any legitimate template (most use 1–3 distinct patterns)
/// while bounding the number of compiled regexes an evaluation holds; their
/// memory is charged to the memory budget (see
/// `functions::regex::cost::regex_compile_cost`).
const MAX_REGEX_CACHE_ENTRIES: usize = 32;

/// Per-regex compiled-program size limit passed to `RegexBuilder::size_limit`.
/// Set to 1 MiB, a tenth of the `regex` crate's default.  The memory
/// budget (not the per-regex limit) is the primary defense against cache
/// growth; this limit rejects adversarial NFA patterns, and stops their
/// compile, before they consume excessive compile time and memory. It does
/// not bound a multi-literal prefilter, which the crate can build without a
/// program (see `functions::regex::prefilter::charge_prefilters`).
pub(crate) const REGEX_SIZE_LIMIT: usize = 1 << 20; // 1 MiB

/// The key of a compiled regex in the evaluator's cache.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RegexKey {
    /// A pattern `get_or_compile_regex` compiled as given, unvalidated.
    Host(String),
    /// A pattern `get_or_compile_portable_regex` validated and compiled,
    /// as given (`anchored` false) or as `^(?:pattern)` (`anchored` true).
    /// Keyed by the pattern as given, so `re_match('x', P)` never hits an
    /// entry another function compiled for the string `^(?:P)`.
    Portable { pattern: String, anchored: bool },
}

/// A cache key's parts, which lookups borrow: its kind (0 for a host
/// pattern, 1 and 2 for a portable one, unanchored and anchored) and its
/// pattern. The cache's map is looked up through it, so a lookup allocates
/// nothing; only a miss makes the owned [`RegexKey`] it inserts.
trait RegexKeyView {
    fn parts(&self) -> (u8, &str);
}

impl RegexKeyView for RegexKey {
    fn parts(&self) -> (u8, &str) {
        match self {
            RegexKey::Host(pattern) => (0, pattern),
            RegexKey::Portable { pattern, anchored } => (1 + u8::from(*anchored), pattern),
        }
    }
}

/// A borrowed [`RegexKeyView`] of a pattern being looked up.
struct RegexKeyRef<'a>(u8, &'a str);

impl RegexKeyView for RegexKeyRef<'_> {
    fn parts(&self) -> (u8, &str) {
        (self.0, self.1)
    }
}

impl RegexKeyRef<'_> {
    fn host(pattern: &str) -> RegexKeyRef<'_> {
        RegexKeyRef(0, pattern)
    }

    fn portable(pattern: &str, anchored: bool) -> RegexKeyRef<'_> {
        RegexKeyRef(1 + u8::from(anchored), pattern)
    }
}

impl std::hash::Hash for dyn RegexKeyView + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl PartialEq for dyn RegexKeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn RegexKeyView + '_ {}

/// Hashed as its [`RegexKeyView`] parts, so a borrowed view finds it.
impl std::hash::Hash for RegexKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.parts().hash(state);
    }
}

impl<'a> std::borrow::Borrow<dyn RegexKeyView + 'a> for RegexKey {
    fn borrow(&self) -> &(dyn RegexKeyView + 'a) {
        self
    }
}

/// A compiled regex the evaluator's cache keeps.
#[derive(Debug)]
enum CachedRegex {
    /// From `get_or_compile_regex`, with its compile's largest memory
    /// check, which each hit makes again. Each hit returns a clone of the
    /// regex, which shares its compiled program, and the cache cannot tell
    /// when a host function drops a clone.
    Host(regex::Regex, usize),
    /// From `get_or_compile_portable_regex`. Each hit returns a
    /// [`PortableRegex`](crate::function_library::PortableRegex) holding
    /// this `Arc`, and the built-in functions search only through one, so
    /// the cache owns the entry's compiled program alone exactly when it
    /// holds the last reference.
    Portable(std::sync::Arc<crate::functions::regex::PortableEntry>),
}

/// The evaluator's cache of compiled regexes and the memory charged for
/// them.
///
/// The charge is part of the evaluation's memory use, but the cache is
/// reclaimable: a charge that would exceed the memory limit with entries
/// cached first evicts the entries it can release (see
/// [`Self::evict_releasable`]). Every compiled regex a function holds is
/// charged, cached or not (see `Evaluator::regex_lent_bytes`), so whether
/// an evaluation fits its memory limit does not depend on what it cached.
///
/// `check_memory` takes `&self`, so the map and the byte count are behind
/// a mutex and an atomic, which keep the evaluator `Send` and `Sync`.
#[derive(Debug, Default)]
struct RegexCache {
    entries: std::sync::Mutex<std::collections::HashMap<RegexKey, (CachedRegex, usize, u64)>>,
    bytes: std::sync::atomic::AtomicUsize,
    /// The insertion count, which orders the entries for
    /// [`Self::evict_oldest_releasable`].
    inserted: std::sync::atomic::AtomicU64,
}

impl RegexCache {
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<RegexKey, (CachedRegex, usize, u64)>>
    {
        // The lock is held only for map lookups, inserts and `retain` with
        // the releasable predicate (an `Arc::strong_count` and a
        // `HashSet::contains`), none of which panic, so a poisoned lock
        // still holds a consistent map.
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The memory charged for the cached entries.
    fn bytes(&self) -> usize {
        self.bytes.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn len(&self) -> usize {
        self.lock().len()
    }

    /// The host entry under `key`: a clone of its regex, its compile's
    /// largest memory check, its charge and its insertion order.
    fn get_host(&self, key: &RegexKeyRef<'_>) -> Option<(regex::Regex, usize, usize, u64)> {
        match self.lock().get(key as &dyn RegexKeyView) {
            Some((CachedRegex::Host(re, peak_bytes), bytes, order)) => {
                Some((re.clone(), *peak_bytes, *bytes, *order))
            }
            _ => None,
        }
    }

    fn get_portable(
        &self,
        key: &RegexKeyRef<'_>,
    ) -> Option<crate::function_library::PortableRegex> {
        match self.lock().get(key as &dyn RegexKeyView) {
            Some((CachedRegex::Portable(entry), _, _)) => Some(
                crate::function_library::PortableRegex::from_entry(entry.clone()),
            ),
            _ => None,
        }
    }

    /// Insert an entry, and return its insertion order.
    fn insert(&self, key: RegexKey, value: CachedRegex, bytes: usize) -> u64 {
        let order = self
            .inserted
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.lock().insert(key, (value, bytes, order));
        self.bytes
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        order
    }

    /// Drop the entries `release` selects and release their charge.
    fn evict(&self, release: impl Fn(&CachedRegex, u64) -> bool) {
        let mut entries = self.lock();
        let mut released = 0usize;
        entries.retain(|_, (value, bytes, order)| {
            let drop = release(value, *order);
            if drop {
                released = released.saturating_add(*bytes);
            }
            !drop
        });
        self.bytes
            .fetch_sub(released, std::sync::atomic::Ordering::Relaxed);
    }

    /// Drop the entries whose compiled program dropping them frees, and
    /// release their charge: a portable entry when the cache holds the
    /// last reference to it (the built-in functions search only through a
    /// `PortableRegex` they hold), and a host entry whose insertion order is
    /// not in `lent`, the host regexes `get_or_compile_regex` gave a clone
    /// of to the running function. A clone a host function stores past its own
    /// call is the host's memory, like anything else it allocates.
    fn evict_releasable(&self, lent: &std::collections::HashSet<u64>) {
        self.evict(|value, order| Self::releasable(value, order, lent));
    }

    fn releasable(value: &CachedRegex, order: u64, lent: &std::collections::HashSet<u64>) -> bool {
        match value {
            CachedRegex::Portable(entry) => std::sync::Arc::strong_count(entry) == 1,
            CachedRegex::Host(..) => !lent.contains(&order),
        }
    }

    /// Drop the releasable entry (see [`Self::evict_releasable`]) cached
    /// first, if there is one, and release its charge.
    fn evict_oldest_releasable(&self, lent: &std::collections::HashSet<u64>) {
        let oldest = self
            .lock()
            .values()
            .filter(|(value, _, order)| Self::releasable(value, *order, lent))
            .map(|(_, _, order)| *order)
            .min();
        if let Some(oldest) = oldest {
            self.evict(|_, order| order == oldest);
        }
    }
}

/// Result of expression evaluation.
#[derive(Debug)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct EvalResult {
    pub value: ExprValue,
    pub peak_memory: usize,
    pub operation_count: usize,
}

/// Expression evaluator with resource bounds.
///
/// Walks a parsed Python AST and evaluates it against symbol tables, using a
/// function library for operator and function dispatch. Tracks memory and
/// operation counts to enforce configurable resource limits.
///
/// # Builder Pattern
///
/// `Evaluator` is crate-private. The public API exposes equivalent builder
/// methods on [`ParsedExpression`](super::ParsedExpression) that return a
/// [`EvalBuilder`](super::EvalBuilder), e.g.
///
/// ```
/// use openjd_expr::{ParsedExpression, SymbolTable, PathFormat, ExprValue};
///
/// let parsed = ParsedExpression::new("Param.Frame * 2").unwrap();
/// let mut symtab = SymbolTable::new();
/// symtab.set("Param.Frame", 5).unwrap();
///
/// let result = parsed
///     .with_path_format(PathFormat::Posix)
///     .with_memory_limit(50_000_000)
///     .with_operation_limit(1_000_000)
///     .evaluate(&[&symtab])
///     .unwrap();
/// assert_eq!(result, ExprValue::Int(10));
/// ```
pub struct Evaluator<'a> {
    symtabs: &'a [&'a SymbolTable],
    path_format: PathFormat,
    expr_source: Option<&'a str>,
    memory_limit: usize,
    operation_limit: usize,
    current_memory: usize,
    peak_memory: usize,
    operation_count: usize,
    /// Current recursion depth of the evaluate/evaluate_inner call chain.
    /// Bounded by [`MAX_EXPRESSION_DEPTH`](super::parse::MAX_EXPRESSION_DEPTH)
    /// to prevent stack exhaustion on deeply-nested ASTs that slipped past
    /// the parse-phase depth check (e.g., left-associative binop chains).
    recursion_depth: usize,
    keyword_renames: &'a std::collections::HashMap<String, String>,
    library: &'a crate::function_library::FunctionLibrary,
    /// Target type for the expression's final result. Consumed only at the
    /// root [`evaluate`](Self::evaluate) entry point; recursion threads the
    /// target explicitly through `eval_node` so a caller's target can never
    /// leak into operand evaluation (RFC 0005 propagation rules).
    target_type: Option<crate::types::ExprType>,
    /// Compiled regexes, charged to the memory budget on top of
    /// `current_memory` (see [`RegexCache`]).
    regex_cache: RegexCache,
    /// The insertion orders of the cached host regexes
    /// `get_or_compile_regex` has given the running function a clone of,
    /// which keeps an entry's compiled program alive. Cleared when each
    /// function returns.
    regex_lent: std::collections::HashSet<u64>,
    /// The charge for the compiled regexes the running function holds that
    /// are not cached, and anything else it holds with `hold_call_memory`,
    /// released when it returns.
    regex_lent_bytes: usize,
    /// The failure typing the last comprehension over unknown elements
    /// absorbed (2026-02 §1.3.7), keyed by the comprehension node's
    /// address. Indexing that comprehension directly names it as the
    /// reason the list is always empty.
    absorbed_listcomp_failure: Option<(usize, ExpressionError)>,
}

static EMPTY_KEYWORD_RENAMES: std::sync::LazyLock<std::collections::HashMap<String, String>> =
    std::sync::LazyLock::new(std::collections::HashMap::new);

/// Whether an index or slice bound of type `t` may be an `int` in a run: an
/// `int`, a type a run's value may make one (`any`, a type variable), or a
/// union with such a member.
fn index_can_be_int(t: &ExprType) -> bool {
    let one = |t: &ExprType| {
        *t == ExprType::INT
            || t.code() == crate::types::TypeCode::Unresolved
            || t.code() == crate::types::TypeCode::Any
            || is_type_variable(t)
    };
    one(t) || (t.code() == crate::types::TypeCode::Union && t.params().iter().any(one))
}

impl<'a> Evaluator<'a> {
    /// Create a new evaluator with default settings.
    ///
    /// Symbol tables are searched in order during name resolution.
    /// Use [`super::ParsedExpression::evaluator`] instead when evaluating a parsed
    /// expression, as it pre-configures keyword renames and source context.
    pub fn new(symtabs: &'a [&'a SymbolTable]) -> Self {
        Self {
            symtabs,
            path_format: PathFormat::host(),
            expr_source: None,
            memory_limit: DEFAULT_MEMORY_LIMIT,
            operation_limit: DEFAULT_OPERATION_LIMIT,
            current_memory: 0,
            peak_memory: 0,
            operation_count: 0,
            recursion_depth: 0,
            keyword_renames: &EMPTY_KEYWORD_RENAMES,
            // The evaluator stores a borrow, so we need a &'static
            // FunctionLibrary. The public `for_profile` API returns an
            // `Arc<FunctionLibrary>`; switching the evaluator to hold
            // the Arc would ripple through its public API, so here we
            // reach into the crate-private static that backs the
            // `ExprProfile::current()` profile anyway.
            library: &crate::default_library::DEFAULT_LIBRARY,
            target_type: None,
            regex_cache: RegexCache::default(),
            regex_lent: std::collections::HashSet::new(),
            regex_lent_bytes: 0,
            absorbed_listcomp_failure: None,
        }
    }

    /// Set a custom function library for operator and function dispatch.
    ///
    /// Default: [`FunctionLibrary::for_profile`](crate::FunctionLibrary::for_profile)
    /// with the current revision's [`ExprProfile`](crate::ExprProfile),
    /// which includes all built-in functions. Use a custom library to add
    /// host-context functions or restrict available operations.
    #[must_use]
    pub fn with_library(mut self, library: &'a crate::function_library::FunctionLibrary) -> Self {
        self.library = library;
        self
    }

    /// Set the maximum memory (in bytes) that evaluation may consume.
    ///
    /// Default: [`DEFAULT_MEMORY_LIMIT`] (100 MB). Every intermediate value
    /// is tracked; exceeding this limit returns
    /// [`MemoryLimitExceeded`](crate::ExpressionErrorKind::MemoryLimitExceeded).
    #[must_use]
    pub fn with_memory_limit(mut self, limit: usize) -> Self {
        self.memory_limit = limit;
        self
    }

    /// Set the maximum number of operations that evaluation may perform.
    ///
    /// Default: [`DEFAULT_OPERATION_LIMIT`] (10M). Each function call costs 1,
    /// list iterations cost N, string processing costs ceil(len/256), and
    /// reading a variable costs floor(memory_size/256) for the copy it
    /// returns.
    /// Exceeding this limit returns
    /// [`OperationLimitExceeded`](crate::ExpressionErrorKind::OperationLimitExceeded).
    #[must_use]
    pub fn with_operation_limit(mut self, limit: usize) -> Self {
        self.operation_limit = limit;
        self
    }

    /// Set the path format for path operations and validation.
    ///
    /// Default: host-native format ([`PathFormat::host()`]). Controls how
    /// path properties (`.name`, `.parent`, etc.), path construction, and
    /// `apply_path_mapping` behave. Also validates that `Path` values in the
    /// symbol table match this format.
    #[must_use]
    pub fn with_path_format(mut self, format: PathFormat) -> Self {
        self.path_format = format;
        self
    }

    /// Set the target type for context-dependent coercion.
    ///
    /// When set, influences how empty list literals infer their element type
    /// and how mixed-type expressions are coerced. Used internally by the
    /// model layer when the expected type of a template field is known.
    #[must_use]
    pub fn with_target_type(mut self, t: &crate::types::ExprType) -> Self {
        self.target_type = Some(t.clone());
        self
    }

    /// Set the original expression source text for error messages.
    ///
    /// When set, errors include the source text with caret positioning.
    /// Automatically configured by [`super::ParsedExpression::evaluator`].
    #[must_use]
    pub fn with_expr_source(mut self, source: &'a str) -> Self {
        self.expr_source = Some(source);
        self
    }

    /// Set keyword rename mappings for Python keyword attribute access.
    ///
    /// Maps renamed identifiers back to their original names (e.g.,
    /// `if_` → `if`) so that `Param.if` works despite `if` being a Python
    /// keyword. Automatically configured by [`super::ParsedExpression::evaluator`].
    #[must_use]
    pub fn with_keyword_renames(
        mut self,
        renames: &'a std::collections::HashMap<String, String>,
    ) -> Self {
        self.keyword_renames = renames;
        self
    }

    pub fn peak_memory(&self) -> usize {
        self.peak_memory
    }
    pub fn operation_count(&self) -> usize {
        self.operation_count
    }

    /// Evaluate the root AST expression node.
    ///
    /// The configured `target_type` (if any) applies to this root node's
    /// result. Recursion into child nodes goes through [`Self::eval_node`]
    /// with an explicit target, which is `None` (unconstrained) unless the
    /// RFC 0005 propagation rules say the child inherits or derives one.
    pub fn evaluate(&mut self, node: &ast::Expr) -> Result<ExprValue, ExpressionError> {
        let target = self.target_type.clone();
        self.eval_node(node, target.as_ref())
    }

    /// Evaluate `node` with an explicit target type for its result.
    ///
    /// This is the per-node target-type propagation primitive defined by
    /// RFC 0005 §"Target Type Propagation Rules". The target applies to
    /// **this node's result only**: after `evaluate_inner` returns, the
    /// value is coerced toward `target` via [`ExprValue::coerce`], and the
    /// memory tracking is updated to the coerced value's size.
    ///
    /// Children are evaluated with `target = None` (unconstrained) by
    /// default — a caller's `target_type=string` request must not leak
    /// into operand evaluation. The only slots that receive a non-`None`
    /// target are the ones RFC 0005 lists as inheriting or deriving one:
    /// `IfExp.body`/`orelse` (parent target), `List` and `ListComp`
    /// elements (element type extracted from a `list[T]` parent target),
    /// and function-call arguments (targets computed from candidate
    /// signatures — see [`Self::call_arg_targets`]).
    ///
    /// RFC 0005 nominally says `IfExp.test` should be evaluated with
    /// `{BOOL}`, subscript indices with `{INT}`, and comprehension
    /// conditions with `{BOOL}`, but the evaluator enforces those with
    /// explicit type checks whose error messages are friendlier than the
    /// equivalent coercion failures, so those slots use `None` too.
    fn eval_node(
        &mut self,
        node: &ast::Expr,
        target: Option<&crate::types::ExprType>,
    ) -> Result<ExprValue, ExpressionError> {
        match self.in_node(node, |s| s.evaluate_inner(node, target)) {
            Ok(val) => {
                if let Some(tt) = target {
                    // Coercion can change the value's size (int -> string,
                    // list[int] -> list[string]), and later releases use
                    // the coerced value's size. Release the value at the
                    // size it was tracked at, then track the coerced one.
                    // If coercion fails the value is gone, so it stays
                    // released.
                    self.release(&val);
                    let coerced = val.coerce_keeping_kind(tt, self.path_format).map_err(|e| {
                        if let Some(src) = &self.expr_source {
                            e.with_node(src, node)
                        } else {
                            e
                        }
                    })?;
                    self.track(coerced).map_err(|e| {
                        if let Some(src) = &self.expr_source {
                            e.with_node(src, node)
                        } else {
                            e
                        }
                    })
                } else {
                    Ok(val)
                }
            }
            other => other,
        }
    }

    /// Run `f`, which evaluates `node`, under the recursion-depth bound,
    /// and attach `node`'s caret context to an error that has none.
    /// [`Self::eval_node`] evaluates every sub-node through this; the one
    /// other caller, [`Self::eval_boolop_operand`], uses it to evaluate a
    /// nested `and`/`or` to its outcome list rather than to a value.
    fn in_node<T>(
        &mut self,
        node: &ast::Expr,
        f: impl FnOnce(&mut Self) -> Result<T, ExpressionError>,
    ) -> Result<T, ExpressionError> {
        // Bound recursion depth so deep ASTs (e.g., left-associative
        // binop chains produced from short sources like "1+1+1+...+1")
        // cannot exhaust the stack. This is the single chokepoint: every
        // sub-node evaluation goes through here, so incrementing here
        // covers all recursive descent paths.
        //
        // See `specs/expr/evaluator.md` (Depth limit) for the rationale.
        self.recursion_depth += 1;
        if self.recursion_depth > super::parse::MAX_EXPRESSION_DEPTH {
            self.recursion_depth -= 1;
            let err = ExpressionError::expression_too_deep(
                self.recursion_depth + 1,
                super::parse::MAX_EXPRESSION_DEPTH,
            );
            return Err(match self.expr_source {
                Some(src) => err.with_node(src, node),
                None => err,
            });
        }
        let result = f(self);
        self.recursion_depth -= 1;
        // Attach caret context to any error that doesn't already have it
        match result {
            Err(e) if e.expr().is_none() => {
                if let Some(src) = &self.expr_source {
                    Err(e.with_node(src, node))
                } else {
                    Err(e)
                }
            }
            other => other,
        }
    }

    /// Dispatch on AST node type.
    ///
    /// `target` is forwarded only to the node kinds whose children inherit
    /// or derive a target per RFC 0005: `If` (branches inherit the parent
    /// target), `List`/`ListComp` (elements derive the element type of a
    /// `list[T]` target), and `Call` (arguments derive targets from
    /// candidate signatures). Every other node evaluates its children
    /// unconstrained; the caller ([`Self::eval_node`]) coerces the node's
    /// own result.
    fn evaluate_inner(
        &mut self,
        node: &ast::Expr,
        target: Option<&crate::types::ExprType>,
    ) -> Result<ExprValue, ExpressionError> {
        match node {
            ast::Expr::NumberLiteral(n) => self.eval_number(n),
            ast::Expr::StringLiteral(s) => self.eval_string(s),
            ast::Expr::BooleanLiteral(b) => self.track(ExprValue::Bool(b.value)),
            ast::Expr::NoneLiteral(_) => self.track(ExprValue::Null),
            ast::Expr::Name(n) => self.eval_name(n),
            ast::Expr::Attribute(a) => self.eval_attribute(a),
            ast::Expr::BinOp(b) => self.eval_binop(b),
            ast::Expr::UnaryOp(u) => self.eval_unaryop(u),
            ast::Expr::BoolOp(b) => self.eval_boolop(b),
            ast::Expr::Compare(c) => self.eval_compare(c),
            ast::Expr::If(i) => self.eval_ifexp(i, target),
            ast::Expr::Call(c) => self.eval_call(c, target),
            ast::Expr::List(l) => self.eval_list(l, target),
            ast::Expr::Subscript(s) => self.eval_subscript(s),
            ast::Expr::ListComp(lc) => self.eval_listcomp(lc, target),
            ast::Expr::Slice(s) => self.eval_slice(s),
            ast::Expr::Starred(_) => Err(ExpressionError::unsupported(
                "Star unpacking is not supported",
            )),
            ast::Expr::Lambda(_) => Err(ExpressionError::unsupported(
                "Lambda expressions are not supported",
            )),
            ast::Expr::Dict(_) => Err(ExpressionError::unsupported(
                "Dict literals are not supported",
            )),
            ast::Expr::Set(_) => Err(ExpressionError::unsupported(
                "Set literals are not supported",
            )),
            ast::Expr::DictComp(_) => Err(ExpressionError::unsupported(
                "Dict comprehensions are not supported",
            )),
            ast::Expr::SetComp(_) => Err(ExpressionError::unsupported(
                "Set comprehensions are not supported",
            )),
            ast::Expr::Generator(_) => Err(ExpressionError::unsupported(
                "Generator expressions are not supported",
            )),
            ast::Expr::Await(_) => Err(ExpressionError::unsupported(
                "Await expressions are not supported",
            )),
            ast::Expr::FString(_) => Err(ExpressionError::unsupported(
                "f-strings are not supported; use string concatenation",
            )),
            ast::Expr::BytesLiteral(_) => Err(ExpressionError::unsupported(
                "Byte strings are not supported",
            )),
            ast::Expr::EllipsisLiteral(_) => {
                Err(ExpressionError::unsupported("Ellipsis is not supported"))
            }
            ast::Expr::Tuple(_) => Err(ExpressionError::unsupported(
                "Tuple literals are not supported",
            )),
            ast::Expr::Named(_) => Err(ExpressionError::unsupported(
                "Walrus operator (:=) is not supported",
            )),
            _ => Err(ExpressionError::unsupported("Unsupported expression type")),
        }
    }

    fn count_op(&mut self) -> Result<(), ExpressionError> {
        self.operation_count = self.operation_count.saturating_add(1);
        if over_budget(self.operation_count, self.operation_limit) {
            Err(ExpressionError::from_kind(
                ExpressionErrorKind::OperationLimitExceeded {
                    count: self.operation_count,
                    limit: self.operation_limit,
                },
            ))
        } else {
            Ok(())
        }
    }

    /// Collect all available symbol names from all symbol tables.
    fn collect_symbol_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for symtab in self.symtabs {
            names.extend(symtab.all_paths(""));
        }
        names.sort();
        names.dedup();
        names
    }

    fn track(&mut self, value: ExprValue) -> Result<ExprValue, ExpressionError> {
        // Check for infinity/NaN in float results
        if let ExprValue::Float(f) = &value {
            if f.value().is_infinite() {
                return Err(ExpressionError::float_error(
                    "Float operation produced infinity",
                ));
            }
            if f.value().is_nan() {
                return Err(ExpressionError::float_error("Float operation produced NaN"));
            }
        }
        self.current_memory += value.memory_size();
        if over_budget(self.charged_memory(), self.memory_limit) {
            self.regex_cache.evict_releasable(&self.regex_lent);
        }
        self.note_peak();
        if over_budget(self.charged_memory(), self.memory_limit) {
            Err(ExpressionError::from_kind(
                ExpressionErrorKind::MemoryLimitExceeded {
                    used: self.charged_memory(),
                    limit: self.memory_limit,
                },
            ))
        } else {
            Ok(value)
        }
    }

    fn release(&mut self, value: &ExprValue) {
        let size = value.memory_size();
        self.current_memory = self.current_memory.saturating_sub(size);
    }

    /// Call a library function. The arguments are consumed by the call,
    /// so they are released from the live footprint whether the call
    /// succeeds or fails; a successful result is tracked. Releasing on
    /// failure matters when an enclosing construct absorbs the error and
    /// keeps evaluating (see `eval_speculative`): the operands are gone
    /// and must not stay charged. `eval_call` releases its arguments
    /// before dispatch for the same reason.
    ///
    /// The operation-count check before the call is the one exit that
    /// does not release. It fails only with a budget error, which is
    /// never absorbed, so the footprint is not read afterwards.
    fn dispatch_released(
        &mut self,
        name: &str,
        args: Vec<ExprValue>,
    ) -> Result<ExprValue, ExpressionError> {
        self.count_op()?;
        let input_size: usize = args.iter().map(|a| a.memory_size()).sum();
        let lib = self.library;
        let result = lib.call(name, &args, self);
        self.release_lent_regexes();
        self.current_memory = self.current_memory.saturating_sub(input_size);
        self.track(result?)
    }

    /// `node` builds the AST node the error is positioned on; it runs only
    /// when the call fails, so a successful call does not clone the AST.
    fn dispatch_with_node(
        &mut self,
        name: &str,
        args: Vec<ExprValue>,
        node: impl FnOnce() -> ast::Expr,
    ) -> Result<ExprValue, ExpressionError> {
        self.dispatch_released(name, args).map_err(|e| {
            if let Some(src) = self.expr_source {
                e.with_node(src, &node())
            } else {
                e
            }
        })
    }

    /// Like `dispatch_with_node` but uses a `TextRange` for error positioning,
    /// avoiding the need to clone an AST node just for error context.
    fn dispatch_with_span(
        &mut self,
        name: &str,
        args: Vec<ExprValue>,
        range: ruff_text_size::TextRange,
    ) -> Result<ExprValue, ExpressionError> {
        self.dispatch_released(name, args).map_err(|e| {
            if let Some(src) = self.expr_source {
                e.with_span(src, range.start().to_usize(), range.end().to_usize())
            } else {
                e
            }
        })
    }

    fn eval_number(&mut self, n: &ast::ExprNumberLiteral) -> Result<ExprValue, ExpressionError> {
        match &n.value {
            ast::Number::Int(i) => {
                let val: i64 = i.as_i64().ok_or_else(ExpressionError::integer_overflow)?;
                self.track(ExprValue::Int(val))
            }
            ast::Number::Float(f) => {
                if f.is_infinite() {
                    return Err(ExpressionError::float_error(
                        "Float operation produced infinity",
                    ));
                }
                if f.is_nan() {
                    return Err(ExpressionError::float_error("Float operation produced NaN"));
                }
                // Preserve original source text for passthrough (e.g., "1.5e3", "3.500")
                let original = self.expr_source.as_ref().and_then(|src| {
                    // AST offsets are byte offsets into the expression text.
                    let s = src.get(n.range.start().to_usize()..n.range.end().to_usize())?;
                    // Don't preserve malformed forms like "3." or ".5" or
                    // underscore-containing. Requiring the slice to round-trip
                    // to the value is a backstop against any offset mismatch:
                    // a bad slice falls back to default formatting instead of
                    // silently displaying the wrong text.
                    if s.ends_with('.')
                        || s.starts_with('.')
                        || s.contains('_')
                        || s.parse::<f64>().ok() != Some(*f)
                    {
                        None
                    } else {
                        Some(s.to_string())
                    }
                });
                self.track(ExprValue::Float(if let Some(s) = original {
                    Float64::with_str(*f, s)?
                } else {
                    Float64::new(*f)?
                }))
            }
            ast::Number::Complex { .. } => Err(ExpressionError::unsupported(
                "Complex numbers are not supported",
            )),
        }
    }

    fn eval_string(&mut self, s: &ast::ExprStringLiteral) -> Result<ExprValue, ExpressionError> {
        // Reject u'...' prefix (Python 2 compat, not supported in EXPR)
        for part in &s.value {
            if matches!(
                part.flags.prefix(),
                ast::str_prefix::StringLiteralPrefix::Unicode
            ) {
                return Err(ExpressionError::new(
                    "Unicode string prefix u'...' is not supported. Use '...' or \"...\" instead.",
                ));
            }
        }
        self.track(ExprValue::String(s.value.to_string()))
    }

    fn check_path_format(&self, value: &ExprValue, name: &str) -> Result<(), ExpressionError> {
        match value {
            ExprValue::Path { format, .. } if *format != self.path_format => {
                Err(ExpressionError::new(format!(
                    "Path format mismatch for '{name}': value has {format:?} but evaluator uses {:?}",
                    self.path_format
                )))
            }
            ExprValue::ListPath(items, fmt, _) if !items.is_empty() && *fmt != self.path_format => {
                Err(ExpressionError::new(format!(
                    "Path format mismatch for '{name}': value has {fmt:?} but evaluator uses {:?}",
                    self.path_format
                )))
            }
            _ => Ok(()),
        }
    }

    /// Charge a read of `value` for the copy the read returns, before the
    /// copy is made: one operation for each whole [`STRING_BYTES_PER_OP`]
    /// bytes of its `memory_size()`, the measure the memory limit uses. A
    /// value under that size, such as a number or a short string, adds
    /// nothing, since copying it costs less than an operation.
    fn charge_read(&mut self, value: &ExprValue) -> Result<(), ExpressionError> {
        match value.memory_size() / STRING_BYTES_PER_OP {
            0 => Ok(()),
            ops => crate::function_library::EvalContext::count_ops(self, ops),
        }
    }

    fn eval_name(&mut self, n: &ast::ExprName) -> Result<ExprValue, ExpressionError> {
        let name = n.id.as_str();
        match name {
            "True" | "true" => return self.track(ExprValue::Bool(true)),
            "False" | "false" => return self.track(ExprValue::Bool(false)),
            "None" | "null" => return self.track(ExprValue::Null),
            _ => {}
        }
        for symtab in self.symtabs.iter().rev() {
            if let Some(val) = symtab.get_value(name) {
                self.charge_read(val)?;
                self.check_path_format(val, name)?;
                return self.track(val.clone());
            }
        }
        let available = self.collect_symbol_names();
        let suggestion = crate::edit_distance::suggest_closest(
            name,
            &available.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
        );
        Err(ExpressionError::from_kind(
            ExpressionErrorKind::UndefinedVariable {
                name: name.to_string(),
                suggestion,
            },
        ))
    }

    fn eval_attribute(&mut self, a: &ast::ExprAttribute) -> Result<ExprValue, ExpressionError> {
        // Try full dotted path lookup, resolving keyword renames
        let dotted_path = build_dotted_name_from_attr(a);
        if let Some(ref path) = dotted_path {
            let resolved = resolve_keyword_renames(path, self.keyword_renames);
            for symtab in self.symtabs.iter().rev() {
                if let Some(val) = symtab.get_value(&resolved) {
                    self.count_op()?;
                    self.charge_read(val)?;
                    self.check_path_format(val, &resolved)?;
                    return self.track(val.clone());
                }
            }
        }
        // Fall back: evaluate the value, then access the attribute via library.
        // If the base is undefined (e.g., "Param" is a subtable, not a value)
        // and we had a dotted path, report the dotted path as undefined with
        // suggestions; any other base error is kept.
        //
        // Both fallback arms below replace the original error with a
        // friendlier one. A budget error is never replaced: the rewritten
        // error would be a value error that an enclosing
        // `eval_speculative` could absorb, and the memory and operations
        // were spent regardless. The dotted path is reported as undefined
        // only when the base failed on an undefined symbol; a base that
        // fails on its value's type (`x.parent.name` with `x: int`) or on
        // a misused member (`x.nam.name`) keeps its own error.
        let value = match self.eval_node(&a.value, None) {
            Ok(v) => v,
            Err(e) if e.contains_budget_error() => return Err(e),
            Err(e)
                if dotted_path.is_some()
                    && matches!(e.kind(), ExpressionErrorKind::UndefinedVariable { .. }) =>
            {
                let path = dotted_path.as_ref().unwrap();
                let available = self.collect_symbol_names();
                let suggestion = crate::edit_distance::suggest_closest(
                    path,
                    &available.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                );
                let src = self.expr_source.unwrap_or("");
                let attr_node = ast::Expr::Attribute(a.clone());
                return Err(
                    ExpressionError::from_kind(ExpressionErrorKind::UndefinedVariable {
                        name: path.clone(),
                        suggestion,
                    })
                    .with_node(src, &attr_node),
                );
            }
            Err(e) => return Err(e),
        };
        let attr = a.attr.as_str();
        let prop_name = format!("__property_{attr}__");
        let attr_node = || ast::Expr::Attribute(a.clone());
        match self.dispatch_with_node(&prop_name, vec![value.clone()], attr_node) {
            Ok(v) => Ok(v),
            Err(e) if e.contains_budget_error() => Err(e),
            Err(_) => {
                let src = self.expr_source.unwrap_or("");
                let val_type = value.expr_type();
                let val_type_str = if val_type.code() == crate::types::TypeCode::Unresolved
                    && !val_type.params().is_empty()
                {
                    val_type.params()[0].to_string()
                } else {
                    val_type.to_string()
                };

                // Check if attr is a known method (not a property). With no
                // type having the property, the name is misused whatever
                // the value.
                {
                    let lib = self.library;
                    if !lib.get_signatures(attr).is_empty() {
                        let message =
                            format!("'{attr}' is a method, not a property. Did you mean {attr}()?");
                        let err = if lib.get_signatures(&prop_name).is_empty() {
                            ExpressionError::from_kind(ExpressionErrorKind::UnknownMember {
                                message,
                            })
                        } else {
                            ExpressionError::new(message)
                        };
                        return Err(err.with_node(src, &attr_node()));
                    }
                }

                // Show available types for this property
                {
                    let lib = self.library;
                    let valid_types: Vec<String> = lib
                        .get_signatures(&prop_name)
                        .iter()
                        .filter_map(|e| e.signature.sig_params().first())
                        .filter(|t: &&crate::types::ExprType| !t.is_symbolic())
                        .map(|t: &crate::types::ExprType| t.to_string())
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    if !valid_types.is_empty() {
                        return Err(ExpressionError::new(format!(
                            "'{attr}' property is not available for {val_type_str}. Available for: {}",
                            valid_types.join(", ")
                        )).with_node(src, &attr_node()));
                    }
                }

                // No type has the property or a method of that name; a
                // property of a generic receiver (`list[T]`), which the
                // listing above leaves out, fails on the value.
                let message = format!("Cannot access attribute '{attr}' on {val_type_str}");
                let err = if self.library.get_signatures(&prop_name).is_empty() {
                    ExpressionError::from_kind(ExpressionErrorKind::UnknownMember { message })
                } else {
                    ExpressionError::new(message)
                };
                Err(err.with_node(src, &attr_node()))
            }
        }
    }

    fn eval_binop(&mut self, b: &ast::ExprBinOp) -> Result<ExprValue, ExpressionError> {
        // Reject unsupported operators early
        let op_name = OperatorTable::current().binop(b.op)?;

        let left = self.eval_node(&b.left, None)?;
        let right = self.eval_node(&b.right, None)?;
        self.dispatch_with_node(op_name, vec![left, right], || ast::Expr::BinOp(b.clone()))
    }

    fn eval_unaryop(&mut self, u: &ast::ExprUnaryOp) -> Result<ExprValue, ExpressionError> {
        self.count_op()?;
        // Reject unsupported operators early
        let op_name = OperatorTable::current().unaryop(u.op)?;
        // Fold -<int literal> to handle INT64_MIN which can't be represented
        // as a positive literal followed by negation (matching Python trick)
        if matches!(u.op, ast::UnaryOp::USub) {
            if let ast::Expr::NumberLiteral(n) = &*u.operand {
                if let ast::Number::Int(i) = &n.value {
                    // Try positive first, then negate
                    if let Some(pos) = i.as_i64() {
                        return self.track(ExprValue::Int(
                            pos.checked_neg()
                                .ok_or_else(ExpressionError::integer_overflow)?,
                        ));
                    }
                    // Handle i64::MAX + 1 = 9223372036854775808 → -i64::MIN
                    if let Some(pos) = i.as_u64() {
                        if pos == 9223372036854775808u64 {
                            return self.track(ExprValue::Int(i64::MIN));
                        }
                    }
                    return Err(ExpressionError::integer_overflow());
                }
            }
        }
        let operand = self.eval_node(&u.operand, None)?;
        self.dispatch_with_node(op_name, vec![operand], || ast::Expr::UnaryOp(u.clone()))
    }

    /// `and` / `or`. EXPR semantics: `or` returns the first operand that
    /// is neither `null` nor `false`, `and` the first that is; failing
    /// that, both return the last operand.
    ///
    /// The result is the value [`Self::eval_boolop_outcomes`] computes,
    /// or, when that is unknown until run time,
    /// `unresolved(union of the outcome types)`
    /// (`Task.Param.I or Param.Z` → `unresolved[int]`,
    /// `Session.HasPathMappingRules and Param.S` →
    /// `unresolved[bool | string]`).
    fn eval_boolop(&mut self, b: &ast::ExprBoolOp) -> Result<ExprValue, ExpressionError> {
        match self.eval_boolop_outcomes(b)? {
            BoolOpEval::Value(val) => Ok(val),
            BoolOpEval::Outcomes { outcomes, .. } => {
                let types = outcomes
                    .into_iter()
                    .map(|o| match o {
                        BoolOpOutcome::Exact(v) => v.expr_type(),
                        BoolOpOutcome::Typed(t) => t,
                    })
                    .collect();
                self.track(ExprValue::unresolved(ExprType::union(types)?))
            }
        }
    }

    /// Evaluate one `and`/`or` operand. A nested `and`/`or` is evaluated
    /// to its outcome list (see [`BoolOpEval::Outcomes`]); any other node
    /// to a value, unconstrained.
    fn eval_boolop_operand(&mut self, node: &ast::Expr) -> Result<BoolOpEval, ExpressionError> {
        match node {
            ast::Expr::BoolOp(inner) => self.in_node(node, |s| s.eval_boolop_outcomes(inner)),
            // RFC 0005: and/or operands evaluate unconstrained. The
            // operator returns one of its operands, so the parent target
            // applies to the *returned* value via this node's own
            // coercion in `eval_node` — not to each operand, which
            // would fail on the discarded ones (`true and 0` with an
            // `int` target must not try to coerce the `true`).
            _ => self.eval_node(node, None).map(BoolOpEval::Value),
        }
    }

    /// The work of [`Self::eval_boolop`].
    ///
    /// Up to the first unresolved operand this is plain short-circuit
    /// evaluation. From it on, the run-time result may be the unresolved
    /// operand itself or any operand after it that evaluation can reach,
    /// so the result is never simply a later concrete operand. Instead the
    /// loop collects every value the operator could return — see
    /// [`unresolved_boolop_outcomes`] for what an unresolved operand
    /// contributes; a nested `and`/`or` operand contributes each of its
    /// own outcomes that would decide this operator (an exact value by
    /// [`boolop_decides`], a type like an unresolved operand of that
    /// type); a reached concrete operand that decides, or the last one,
    /// contributes itself and ends the loop — and returns:
    ///
    /// - that value, concretely, when every outcome is the same value — a
    ///   lone reached concrete operand (`Task.Param.I and Param.N` →
    ///   `Param.N`: an `int` never decides `and`), or one exact `bool` /
    ///   `null` (`Session.HasPathMappingRules and false` → `false`) — and
    ///   no operand was absorbed;
    /// - the first absorbed error, when no outcome is left: every
    ///   operand before it passes on, so every run reaches a failure;
    /// - otherwise [`BoolOpEval::Outcomes`].
    ///
    /// Operands after an unresolved one are evaluated speculatively: a
    /// value error is absorbed (run time may never reach the operand, and
    /// one that is reached fails, returning nothing); a budget error, or a
    /// name that resolves nowhere, propagates. Evaluation stops at an unresolved operand whose type
    /// always decides (`Task.Param.I or …`: an `int` is never falsy), since
    /// run time never evaluates anything after it.
    fn eval_boolop_outcomes(&mut self, b: &ast::ExprBoolOp) -> Result<BoolOpEval, ExpressionError> {
        self.count_op()?;
        let mut seen_unresolved = false;
        // The first value error absorbed in this operator's operands.
        let mut absorbed: Option<ExpressionError> = None;
        // Whether a nested `and`/`or` operand absorbed one.
        let mut nested_absorbed = false;
        let mut outcomes: Vec<BoolOpOutcome> = Vec::new();
        // The reached concrete operand that ends the loop after an
        // unresolved one (it decides, or is last). It stays tracked.
        let mut concrete: Option<ExprValue> = None;
        let last_index = b.values.len().saturating_sub(1);
        for (index, node) in b.values.iter().enumerate() {
            let is_last = index == last_index;
            let operand = if seen_unresolved {
                match self.speculate(|s| s.eval_boolop_operand(node))? {
                    Speculative::Value(operand) => operand,
                    Speculative::Absorbed(e) => {
                        absorbed.get_or_insert(e);
                        continue;
                    }
                }
            } else {
                self.eval_boolop_operand(node)?
            };
            // Whether evaluation can pass on to the next operand.
            let passes = match operand {
                BoolOpEval::Outcomes {
                    outcomes: inner,
                    absorbed: inner_absorbed,
                } => {
                    seen_unresolved = true;
                    nested_absorbed |= inner_absorbed;
                    let mut passes = false;
                    for outcome in inner {
                        match outcome {
                            BoolOpOutcome::Exact(v) => {
                                if is_last || boolop_decides(b.op, &v) {
                                    outcomes.push(BoolOpOutcome::Exact(v));
                                } else {
                                    passes = true;
                                }
                            }
                            BoolOpOutcome::Typed(t) if is_last => {
                                outcomes.push(BoolOpOutcome::Typed(t));
                            }
                            BoolOpOutcome::Typed(t) => {
                                passes |= unresolved_boolop_outcomes(b.op, &t, &mut outcomes);
                            }
                        }
                    }
                    passes
                }
                BoolOpEval::Value(val) if val.is_unresolved() => {
                    // The result carries only types, so the placeholder
                    // is not kept.
                    let constraint = unwrap_unresolved(&val.expr_type());
                    self.release(&val);
                    seen_unresolved = true;
                    if is_last {
                        // The last operand is returned whatever its value.
                        let t = if constraint.code() == crate::types::TypeCode::Unresolved {
                            ExprType::ANY
                        } else {
                            constraint
                        };
                        outcomes.push(BoolOpOutcome::Typed(t));
                        true
                    } else {
                        unresolved_boolop_outcomes(b.op, &constraint, &mut outcomes)
                    }
                }
                BoolOpEval::Value(val) => {
                    if boolop_decides(b.op, &val) || is_last {
                        if !seen_unresolved {
                            return Ok(BoolOpEval::Value(val));
                        }
                        concrete = Some(val);
                        break;
                    }
                    // This operand did not decide the result and is never
                    // returned.
                    self.release(&val);
                    true
                }
            };
            if !passes {
                break;
            }
        }
        if !seen_unresolved {
            // Unreachable: the parser gives a boolop at least two
            // operands, and without an unresolved one the last returns.
            let val = self.track(ExprValue::Bool(matches!(b.op, ast::BoolOp::And)))?;
            return Ok(BoolOpEval::Value(val));
        }
        let any_absorbed = absorbed.is_some() || nested_absorbed;
        // Every possible result is one value: return it concretely. An
        // absorbed operand might have been the one returned, had it not
        // failed, so it rules this out.
        if !any_absorbed {
            // Exact outcomes are only `bool`/`null`; compare variants
            // directly so no cross-type equality can merge them.
            let same = |a: &ExprValue, b: &ExprValue| match (a, b) {
                (ExprValue::Null, ExprValue::Null) => true,
                (ExprValue::Bool(x), ExprValue::Bool(y)) => x == y,
                _ => false,
            };
            let mut exact: Option<&ExprValue> = concrete.as_ref();
            let mut agree = true;
            for outcome in &outcomes {
                match outcome {
                    BoolOpOutcome::Exact(v) => match exact {
                        None => exact = Some(v),
                        Some(e) => agree &= same(e, v),
                    },
                    BoolOpOutcome::Typed(_) => agree = false,
                }
            }
            if agree {
                if let Some(c) = concrete {
                    return Ok(BoolOpEval::Value(c));
                }
                if let Some(v) = exact {
                    let v = v.clone();
                    return Ok(BoolOpEval::Value(self.track(v)?));
                }
            }
        }
        if let Some(c) = concrete {
            // Folded into the outcome list, which tracks nothing.
            self.release(&c);
            outcomes.push(match c {
                ExprValue::Null | ExprValue::Bool(_) => BoolOpOutcome::Exact(c),
                other => BoolOpOutcome::Typed(other.expr_type()),
            });
        } else if outcomes.is_empty() {
            if let Some(e) = absorbed {
                return Err(e);
            }
        }
        Ok(BoolOpEval::Outcomes {
            outcomes,
            absorbed: any_absorbed,
        })
    }

    fn eval_compare(&mut self, c: &ast::ExprCompare) -> Result<ExprValue, ExpressionError> {
        self.count_op()?;
        let table = OperatorTable::current();

        // Reject unsupported operators early
        for op in &c.ops {
            table.cmpop(*op)?;
        }

        // `operands` holds every operand in source order (`a < b <= c` is
        // `[a, b, c]`); the parser always produces at least two.
        let (first, comparators) = c
            .operands
            .split_first()
            .ok_or_else(|| ExpressionError::new("Comparison has no operands"))?;
        let mut left = self.eval_node(first, None)?;
        // An unresolved operand still goes through dispatch: the library
        // matches the operand types against the operator's signatures and
        // returns `unresolved[bool]` on success, so a membership test whose
        // types can never match (`Param.Name in [1, 2]` with a STRING
        // parameter) is refused at validation time rather than on the
        // worker. The ordering operators are `(T1, T2)`, so their cross-type
        // refusal (`Param.Path < 1`) is still a run-time one (see
        // specs/expr/function-library.md).
        let mut seen_unresolved = false;
        let last_index = c.ops.len().saturating_sub(1);
        for (index, (op, right_node)) in c.ops.iter().zip(comparators.iter()).enumerate() {
            let dispatch = table.cmpop(*op)?;
            let op_name = dispatch.dunder;
            let is_last = index == last_index;
            // One link: evaluate its right operand and dispatch. Dispatch
            // consumes and releases both operands. When the chain
            // continues, `right` is also the next link's `left`, so it is
            // cloned first and the clone is tracked below as the value the
            // chain carries. Each operand is therefore charged once and
            // released by the link that consumes it.
            let link = |s: &mut Self,
                        left: ExprValue|
             -> Result<(ExprValue, Option<ExprValue>), ExpressionError> {
                let right = s.eval_node(right_node, None)?;
                let carried = if is_last { None } else { Some(right.clone()) };
                // For 'in'/'not in', container is first arg (right), item is second (left)
                let args = if dispatch.container_first {
                    vec![right, left]
                } else {
                    vec![left, right]
                };
                // Use the compare expression's range for error caret
                // positioning without cloning the entire ExprCompare node.
                use ruff_text_size::Ranged;
                let result_val = s.dispatch_with_span(op_name, args, c.range())?;
                Ok((result_val, carried))
            };
            // A chain is its links joined by `and` (2026-02 §1.3.6): after
            // a link whose result is unresolved, a run may stop at a
            // `false` before reaching the next one, so a later link is
            // evaluated speculatively, as an `and` operand after an
            // unresolved one is. A value error is absorbed: the run that
            // reaches it fails, and one that stops before it is `false`,
            // so the chain is a `bool` not known here. A budget error, or a
            // name that resolves nowhere, propagates.
            let (result_val, carried) = if seen_unresolved {
                let left_size = left.memory_size();
                match self.speculate(|s| link(s, left))? {
                    Speculative::Value(v) => v,
                    Speculative::Absorbed(_) => {
                        // The footprint is reset to before the link, which
                        // still counts the carried `left` the link took.
                        self.current_memory = self.current_memory.saturating_sub(left_size);
                        return self.track(ExprValue::unresolved(ExprType::BOOL));
                    }
                }
            } else {
                link(self, left)?
            };
            let result = match &result_val {
                ExprValue::Bool(b) => *b,
                other => {
                    if other.is_unresolved() {
                        seen_unresolved = true;
                    }
                    true
                }
            };
            self.release(&result_val);
            if !result {
                return self.track(ExprValue::Bool(false));
            }
            match carried {
                // The carried operand stays live for the next link.
                Some(next_left) => left = self.track(next_left)?,
                None => break,
            }
        }
        if seen_unresolved {
            return self.track(ExprValue::unresolved(ExprType::BOOL));
        }
        self.track(ExprValue::Bool(true))
    }

    fn eval_ifexp(
        &mut self,
        i: &ast::ExprIf,
        target: Option<&crate::types::ExprType>,
    ) -> Result<ExprValue, ExpressionError> {
        self.count_op()?;
        // Per RFC 0005, the test of an IfExp is evaluated unconstrained.
        // The explicit bool-compatibility check below validates the type
        // and produces a friendlier "Condition must be a boolean, got X"
        // error than a generic coercion failure would. The branches
        // inherit the parent target.
        let test = self.eval_node(&i.test, None)?;
        if test.is_unresolved() {
            // Check that the unresolved type is compatible with bool (the
            // comprehension filter's rule: a type variable or `any` may be
            // one). A `noreturn` test, which the filter accepts, is
            // rejected here: it fails every run.
            let inner = unwrap_unresolved(&test.expr_type());
            if inner == ExprType::NORETURN || !is_bool_compatible(&inner) {
                let err =
                    ExpressionError::new(format!("Condition must be a boolean, got {}", inner));
                self.release(&test);
                return Err(if let Some(src) = self.expr_source {
                    err.with_node(src, &i.test)
                } else {
                    err
                });
            }
            // Only a condition of type `bool` makes `c if U else c` give
            // `c`: one of type `any` or a type variable may be no boolean,
            // which a run rejects.
            let test_is_bool = inner == ExprType::BOOL;
            self.release(&test);
            // Evaluate both branches speculatively. A budget error in
            // either propagates immediately. A value error is absorbed,
            // because a runtime with the test resolved may never take
            // that branch. The result is an `Unresolved` carrying only a
            // type, so every branch value is released.
            let body = self.eval_speculative(&i.body, target)?;
            let orelse = self.eval_speculative(&i.orelse, target)?;
            match (body, orelse) {
                (Speculative::Absorbed(be), Speculative::Absorbed(oe)) => {
                    let mut msg = format!(
                        "Both branches fail in the if/else:\n  if-branch: {}\n",
                        be.message()
                    );
                    append_sub_error(&mut msg, &be, false);
                    msg.push_str(&format!("  else-branch: {}\n", oe.message()));
                    append_sub_error(&mut msg, &oe, true);
                    let mut err = ExpressionError::new(msg).with_sub_errors(vec![be, oe]);
                    if let Some(src) = self.expr_source {
                        use ruff_text_size::Ranged;
                        let start = i.range().start().to_usize();
                        let end = i.range().end().to_usize();
                        err.set_source_span(src, start, end, 0);
                    }
                    Err(err)
                }
                (Speculative::Value(b), Speculative::Absorbed(_)) => {
                    let t = unwrap_unresolved(&b.expr_type());
                    self.release(&b);
                    self.track(ExprValue::unresolved(t))
                }
                (Speculative::Absorbed(_), Speculative::Value(o)) => {
                    let t = unwrap_unresolved(&o.expr_type());
                    self.release(&o);
                    self.track(ExprValue::unresolved(t))
                }
                // Both branches give the same known value, which is then
                // the result whichever branch a run takes (2026-02
                // "Conditional Expressions with Unknown Conditions"):
                // `c if U else c` is `c` for an `unresolved[bool]` `U`. The
                // value is kept, so the other branch's is released.
                (Speculative::Value(b), Speculative::Value(o))
                    if test_is_bool
                        && !b.is_unresolved()
                        && !o.is_unresolved()
                        && identical(&b, &o) =>
                {
                    self.release(&o);
                    Ok(b)
                }
                (Speculative::Value(b), Speculative::Value(o)) => {
                    let bt = unwrap_unresolved(&b.expr_type());
                    let ot = unwrap_unresolved(&o.expr_type());
                    self.release(&b);
                    self.release(&o);
                    if bt == ot {
                        self.track(ExprValue::unresolved(bt))
                    } else {
                        self.track(ExprValue::unresolved(ExprType::union(vec![bt, ot])?))
                    }
                }
            }
        } else {
            // Condition must be bool
            if !matches!(&test, ExprValue::Bool(_)) {
                let err = ExpressionError::new(format!(
                    "Condition must be a boolean, got {}",
                    test.expr_type()
                ));
                return Err(if let Some(src) = self.expr_source {
                    err.with_node(src, &i.test)
                } else {
                    err
                });
            }
            // Condition is already validated as Bool above; match directly.
            if matches!(test, ExprValue::Bool(true)) {
                self.release(&test);
                self.eval_node(&i.body, target)
            } else {
                self.release(&test);
                self.eval_node(&i.orelse, target)
            }
        }
    }

    /// Compute the target type for each argument of a function call from
    /// the candidate signatures, per RFC 0005 §"Target Type Propagation
    /// Rules" (`Call (function)`: arguments get typesets computed from
    /// candidate signatures).
    ///
    /// A signature is a candidate when its arity matches and its return
    /// type matches the caller's target. Per the RFC pseudo-code
    /// (`arg_ts = {sig.param_types[i] for sig in candidates}`), each
    /// argument's target is built from the candidates' parameter types
    /// **as written in the signature** — the caller's target is used for
    /// candidate filtering only and is never bound through the return
    /// type into the parameters. `sorted: (list[T1]) -> list[T1]` with a
    /// `list[string]` caller target therefore evaluates its argument with
    /// no target at all: `sorted([10, 2])` sorts numerically and the
    /// *result* coerces to `["2", "10"]`. A target that reached into the
    /// argument would flip the sort order — targets guide coercion of
    /// results, they must not change the computation. (The current Python
    /// release gets this wrong via the same operand-leak bug this module
    /// fixes; it is not a reference for this behavior.)
    ///
    /// Per argument position, one candidate type becomes the target
    /// directly; several become a union (satisfied match-first, like the
    /// RFC's typesets); a symbolic candidate type unconstrains the
    /// position. `list[T1]` constrains the argument to any list type,
    /// which is not a type [`ExprValue::coerce`] can coerce toward, and
    /// dispatch enforces it anyway: `sorted('abc')` fails either way, and
    /// `range_expr` → `list[int]` still happens there.
    ///
    /// With no caller target, no matching candidates, a method call (the
    /// RFC pseudo-code evaluates method arguments unconstrained), or an
    /// operator dunder, every argument is unconstrained.
    fn call_arg_targets(
        &self,
        name: Option<&str>,
        is_method_call: bool,
        target: Option<&crate::types::ExprType>,
        n_args: usize,
    ) -> Vec<Option<crate::types::ExprType>> {
        let unconstrained = vec![None; n_args];
        let (Some(name), Some(target)) = (name, target) else {
            return unconstrained;
        };
        if is_method_call || (name.starts_with("__") && name.ends_with("__")) {
            return unconstrained;
        }
        // Per position: collected candidate types, or None once any
        // candidate contributes a symbolic type. `list[T1]` means any
        // list type — nothing to coerce toward, and dispatch enforces it
        // regardless — so the position is left unconstrained here.
        let mut per_pos: Vec<Option<Vec<ExprType>>> = vec![Some(Vec::new()); n_args];
        let mut any_candidate = false;
        for entry in self.library.get_signatures(name) {
            let params = entry.signature.sig_params();
            if params.len() != n_args {
                continue;
            }
            // The caller's target filters candidates by return type; it
            // is NOT bound through the return type into the parameters.
            if entry.signature.sig_return().match_type(target).is_none() {
                continue;
            }
            any_candidate = true;
            for (i, p) in params.iter().enumerate() {
                if p.is_symbolic() {
                    per_pos[i] = None;
                } else if let Some(types) = &mut per_pos[i] {
                    if !types.contains(p) {
                        types.push(p.clone());
                    }
                }
            }
        }
        if !any_candidate {
            return unconstrained;
        }
        per_pos
            .into_iter()
            .map(|types| {
                let mut types = types?;
                match types.len() {
                    0 => None,
                    1 => Some(types.pop().unwrap()),
                    // Each candidate is a parameter of a signature, so at
                    // most a level below the limit, and the union of them
                    // (flattened) is within it. `ok()` keeps this hint
                    // total; a failure would only leave the position
                    // unconstrained.
                    _ => ExprType::union(types).ok(),
                }
            })
            .collect()
    }

    fn eval_call(
        &mut self,
        c: &ast::ExprCall,
        target: Option<&crate::types::ExprType>,
    ) -> Result<ExprValue, ExpressionError> {
        self.count_op()?;
        // Reject keyword args and **kwargs
        if !c.arguments.keywords.is_empty() {
            return Err(ExpressionError::unsupported(
                "Keyword arguments are not supported",
            ));
        }
        // Get function name and check receiver
        let mut receiver_value: Option<ExprValue> = None;
        let is_method_call;
        let func_name = match &*c.func {
            ast::Expr::Name(n) => {
                is_method_call = false;
                Some(n.id.to_string())
            }
            ast::Expr::Attribute(a) => {
                let receiver = self.eval_node(&a.value, None)?;
                receiver_value = Some(receiver);
                is_method_call = true;
                Some(a.attr.to_string())
            }
            _ => {
                is_method_call = false;
                None
            }
        };
        // Evaluate arguments with signature-derived targets (RFC 0005) —
        // never the caller's target itself, which describes the call's
        // result (`len('abc')` with an `int` target must not try to
        // convert 'abc' to int). See `call_arg_targets` for how the
        // targets are computed; generic parameters like `sorted`'s
        // `list[T1]` stay unconstrained.
        let arg_targets = self.call_arg_targets(
            func_name.as_deref(),
            is_method_call,
            target,
            c.arguments.args.len(),
        );
        let mut args = Vec::new();
        for (arg, arg_target) in c.arguments.args.iter().zip(&arg_targets) {
            args.push(self.eval_node(arg, arg_target.as_ref())?);
        }

        // Normalize call convention: receiver (if any) becomes args[0].
        // After this, every function sees a uniform args list regardless of
        // whether it was called as obj.method(x) or method(obj, x).
        if let Some(recv) = receiver_value {
            args.insert(0, recv);
        }

        let _any_unresolved = args.iter().any(|a| a.is_unresolved());
        // Release args from memory tracking — they're consumed by the function.
        // Done before dispatch so early returns don't leak.
        let args_size: usize = args.iter().map(|a| a.memory_size()).sum();
        self.current_memory = self.current_memory.saturating_sub(args_size);

        // Dispatch through function library
        if let Some(name) = &func_name {
            if name.starts_with("__") && name.ends_with("__") {
                return Err(ExpressionError::new(format!(
                    "Cannot call '{}' directly",
                    name
                )));
            }
            {
                let lib = self.library;
                let result = if is_method_call {
                    lib.call_method(name, &args, self)
                } else {
                    lib.call(name, &args, self)
                };
                self.release_lent_regexes();
                let result = result.map_err(|e| {
                    let src = self.expr_source.unwrap_or("");
                    let call_node = ast::Expr::Call(c.clone());
                    // Like `eval_attribute`'s fallbacks: never replace a
                    // budget error with a value error that an enclosing
                    // `eval_speculative` could absorb.
                    if is_method_call
                        && !e.contains_budget_error()
                        && !lib
                            .get_signatures(&format!("__property_{name}__"))
                            .is_empty()
                    {
                        let message = format!(
                            "'{name}' is a property, not a method. Use .{name} instead of .{name}()"
                        );
                        // No type has a method of that name: misused
                        // whatever the value.
                        let err = if matches!(e.kind(), ExpressionErrorKind::UnknownFunction { .. })
                        {
                            ExpressionError::from_kind(ExpressionErrorKind::UnknownMember {
                                message,
                            })
                        } else {
                            ExpressionError::new(message)
                        };
                        return err.with_node(src, &call_node);
                    }
                    e.with_node(src, &call_node)
                })?;
                self.track(result)
            }
        } else {
            Err(ExpressionError::new("Cannot call non-function expression"))
        }
    }

    fn eval_list(
        &mut self,
        l: &ast::ExprList,
        target: Option<&crate::types::ExprType>,
    ) -> Result<ExprValue, ExpressionError> {
        // RFC 0005: elements derive their target from a `list[T]` parent
        // target (the element type T); any other target shape gives the
        // elements no constraint.
        let list_elem_target = target.and_then(|tt| {
            if tt.code() == crate::types::TypeCode::List && tt.params().len() == 1 {
                Some(tt.params()[0].clone())
            } else {
                None
            }
        });

        let mut elements = Vec::new();
        for elt in &l.elts {
            let val = self.eval_node(elt, list_elem_target.as_ref())?;
            if matches!(&val, ExprValue::Null) {
                return Err(ExpressionError::new("null is not allowed in list literals"));
            }
            elements.push(val);
        }

        // Check nesting depth — max 2 levels (list[list[T]] ok, list[list[list[T]]] not)
        for e in &elements {
            let t = e.expr_type();
            if let Some(inner) = t.list_element_type() {
                if inner.list_element_type().is_some() {
                    return Err(ExpressionError::new(
                        "Lists may be nested at most 2 levels deep",
                    ));
                }
            }
        }
        // The elements were tracked as they were evaluated. From here
        // they are consumed into the list, which is charged as one value
        // (or as a type-only placeholder when any element is
        // unresolved), so release them first. Otherwise the literal would
        // be charged for the list and for every element again, both in
        // the construction pre-check and for as long as the list is
        // held. The error returns above leave the elements charged like
        // any failed sub-expression's operands; an enclosing construct
        // that absorbs the error resets the footprint (see
        // `eval_speculative`).
        for e in &elements {
            self.release(e);
        }
        if elements.iter().any(|e| e.is_unresolved()) {
            let val = unresolved_list_from_elements(&elements, || {
                ExpressionError::new("null is not allowed in list literals")
            })?;
            return self.track(val);
        }
        // If we have a list element target, coerce each element and skip homogeneity check
        if let Some(ref elem_t) = list_elem_target {
            let coerced: Result<Vec<ExprValue>, _> = elements
                .into_iter()
                .map(|e| e.coerce_keeping_kind(elem_t, self.path_format))
                .collect();
            let list = ExprValue::make_list_checked(self, coerced?, elem_t.clone())?;
            return self.track(list);
        }
        // Check type consistency with the shared list-element join, the
        // same one `make_list` and the unresolved hoisting use.
        match crate::types::join_list_element_types(elements.iter().map(ExprValue::expr_type)) {
            Ok(_) => {}
            Err(crate::types::ListJoinError::Conflict(..)) => {
                let types: Vec<ExprType> = elements.iter().map(ExprValue::expr_type).collect();
                return Err(incompatible_list_types_error(&types));
            }
            Err(crate::types::ListJoinError::TooDeep(e)) => return Err(e),
        }
        let elem_type = if elements.is_empty() {
            ExprType::NULLTYPE
        } else {
            elements[0].expr_type()
        };
        let list = ExprValue::make_list_checked(self, elements, elem_type)?;
        self.track(list)
    }

    /// Refuse `value[...]` when no `__getitem__` signature takes the
    /// receiver as it is. The receiver of a subscript or a slice is not
    /// implicitly coerced (2026-02 Expression Language §2.1.7 and §2.1.8
    /// define `__getitem__` for `list`, `range_expr` and `string`, and §1.3.8
    /// says a `path` takes neither; a number or a `bool` does not become a
    /// `string` to reach one), as the receiver of a method call is not
    /// (§1.2.4). The decision is the library's: the receiver's type is
    /// matched against the first parameter of its `__getitem__` signatures
    /// of the call's arity (`args`: the receiver, then the index or the three
    /// bounds), with the signatures' own index types and without coercion
    /// (`FunctionLibrary::subscript_takes_receiver`). Deciding at the type
    /// gives a concrete receiver and an unresolved one of the same type the
    /// same decision, so `openjd check` refuses what a run would. (A concrete
    /// list, string or range_expr is left to the dispatch, so with a library
    /// that lacks an arity, the dispatch's message names the same type:
    /// `Cannot subscript type string`.) It runs after
    /// the checks of the index and bounds themselves (an undefined name, a
    /// zero step, an index that cannot be an integer), so those come first,
    /// for every receiver. The index and bounds are then checked by the
    /// dispatch itself, with their usual coercions. Only signatures are
    /// matched; no return type is built, so this cannot fail on a type that
    /// is too deep.
    ///
    /// A union receiver passes when one of its members does, and the result
    /// is then typed from those members only: the returned `Some` is the
    /// receiver narrowed to them, so `X[0]` with `X` a `path | list[int]` is
    /// `int`, not the `int | string` a coerced `path` member would add. A
    /// dispatch error after narrowing names the narrowed receiver (`Cannot
    /// subscript type list[int] with index of type string` for `X['a']`),
    /// the member whose signature the index fails. An
    /// `any` receiver passes because the signatures' type variables match
    /// it. A concrete list, string or range_expr is not checked here: the
    /// dispatch decides it by the same signatures.
    ///
    /// The message is the one a run gives, built by
    /// `FunctionLibrary::subscript_error_message` for both: `Cannot
    /// subscript type int`, naming the receiver's type as written. On
    /// refusal the operands are released, as a failed dispatch releases them.
    fn check_subscript_receiver(
        &mut self,
        args: &[&ExprValue],
    ) -> Result<Option<ExprValue>, ExpressionError> {
        let value = args[0];
        if value.is_list() || matches!(value, ExprValue::String(_) | ExprValue::RangeExpr(_)) {
            return Ok(None);
        }
        let receiver = unwrap_unresolved(&value.expr_type());
        let members = if receiver.code() == crate::types::TypeCode::Union {
            receiver.params().to_vec()
        } else {
            vec![receiver.clone()]
        };
        let subscriptable =
            |form: &ExprType| self.library.subscript_takes_receiver(form, args.len());
        let passing: Vec<ExprType> = members
            .iter()
            .filter(|m| subscriptable(m))
            .cloned()
            .collect();
        if passing.len() == members.len() {
            return Ok(None);
        }
        if !passing.is_empty() {
            let narrowed = ExprValue::unresolved(ExprType::union(passing)?);
            self.release(value);
            return self.track(narrowed).map(Some);
        }
        let types: Vec<ExprType> = args
            .iter()
            .map(|a| unwrap_unresolved(&a.expr_type()))
            .collect();
        let message = self.library.subscript_error_message(&types);
        for operand in args {
            self.release(operand);
        }
        Err(ExpressionError::new(message))
    }

    fn eval_subscript(&mut self, s: &ast::ExprSubscript) -> Result<ExprValue, ExpressionError> {
        self.count_op()?;
        // RFC 0005: the receiver and the index/slice bounds evaluate
        // unconstrained. The caller's target describes the subscript's
        // *result* (`[10, 20, 30][0]` with an `int` target must not try
        // to coerce the `list[int]` receiver or the index to int).
        let value = self.eval_node(&s.value, None)?;

        // Handle slice syntax: value[start:stop:step]
        if let ast::Expr::Slice(sl) = &*s.slice {
            // An omitted bound is passed to dispatch as a `Null`
            // placeholder. Dispatch releases every operand, so the
            // placeholder must be tracked like an evaluated bound;
            // otherwise the release would subtract bytes that were never
            // added.
            let start = match &sl.lower {
                Some(e) => self.eval_node(e, None)?,
                None => self.track(ExprValue::Null)?,
            };
            let stop = match &sl.upper {
                Some(e) => self.eval_node(e, None)?,
                None => self.track(ExprValue::Null)?,
            };
            let step = match &sl.step {
                Some(e) => self.eval_node(e, None)?,
                None => self.track(ExprValue::Null)?,
            };

            if let ExprValue::Int(0) = &step {
                return Err(ExpressionError::new("Slice step cannot be zero"));
            }
            let value = match self.check_subscript_receiver(&[&value, &start, &stop, &step])? {
                Some(narrowed) => narrowed,
                None => value,
            };

            // An unresolved bound with a concrete list or string receiver
            // gives the receiver's own type: a slice of a `list[T]` is a
            // `list[T]` whichever bounds a run has. The operands are
            // discarded, so they are released before the result is
            // tracked; this is a success path, so nothing else would reset
            // the memory tracking. An unresolved receiver, and a concrete
            // `range_expr` with an unresolved bound, are typed by the
            // library's `__getitem__` signatures below, as a single index
            // is, so `r[::-1]` of an unresolved `range_expr` is
            // `range_expr | list[int]`, as a run gives.
            let bound_unresolved =
                start.is_unresolved() || stop.is_unresolved() || step.is_unresolved();
            // Only bounds a run may pass take the shortcut: `[1, 2][0:Y]`
            // with `Y` a `string` goes to the dispatch, which refuses it as a
            // run with `Y = 'a'` does.
            let bounds_fit = [&start, &stop, &step].iter().all(|b| {
                let t = unwrap_unresolved(&b.expr_type());
                t == ExprType::NULLTYPE || index_can_be_int(&t)
            });
            let unresolved_result = if value.is_unresolved() || !bound_unresolved || !bounds_fit {
                None
            } else if value.is_list() {
                let elem_type = value.list_elem_type().unwrap();
                Some(ExprValue::unresolved(ExprType::list(elem_type.clone())?))
            } else if matches!(&value, ExprValue::String(_)) {
                Some(ExprValue::unresolved(ExprType::STRING))
            } else {
                None
            };
            if let Some(result) = unresolved_result {
                for operand in [&value, &start, &stop, &step] {
                    self.release(operand);
                }
                return self.track(result);
            }

            // Dispatch 4-arg __getitem__ through the library
            return self.dispatch_with_node("__getitem__", vec![value, start, stop, step], || {
                ast::Expr::Subscript(s.clone())
            });
        }

        let slice = self.eval_node(&s.slice, None)?;

        // Check index type for unresolved values
        if slice.is_unresolved() {
            let inner = unwrap_unresolved(&slice.expr_type());
            // An integer, or a type a run's value may make one: `any`, a
            // type variable, or a union with such a member.
            if !index_can_be_int(&inner) {
                // The message a run gives for a value of this type. A union
                // receiver is named by its members that take a subscript,
                // the ones a run's value could reach the index with.
                let mut receiver = unwrap_unresolved(&value.expr_type());
                if receiver.code() == crate::types::TypeCode::Union {
                    let takes: Vec<ExprType> = receiver
                        .params()
                        .iter()
                        .filter(|m| self.library.subscript_takes_receiver(m, 2))
                        .cloned()
                        .collect();
                    if !takes.is_empty() {
                        receiver = ExprType::union(takes)?;
                    }
                }
                let mut err = ExpressionError::new(
                    self.library
                        .subscript_error_message(&[receiver, inner.clone()]),
                );
                if let Some(src) = self.expr_source {
                    use ruff_text_size::Ranged;
                    let start = s.value.range().start().to_usize();
                    let end = s.range().end().to_usize();
                    let left_end = s.value.range().end().to_usize();
                    err.set_source_span(src, start, end, left_end - start);
                }
                return Err(err);
            }
        }
        // Decided on the receiver as written, before a union is narrowed to
        // its subscriptable members: `int | list[nulltype]` is not always
        // the empty list, though its only subscriptable member is.
        let empty_list = ExprType::fixed(ExprType::list(ExprType::NULLTYPE));
        let receiver_always_empty =
            crate::types::list_forms(&unwrap_unresolved(&value.expr_type()))?
                .iter()
                .all(|f| *f == empty_list);
        let value = match self.check_subscript_receiver(&[&value, &slice])? {
            Some(narrowed) => narrowed,
            None => value,
        };

        // Single-index access: dispatch through library
        let result = self.dispatch_with_node("__getitem__", vec![value, slice], || {
            ast::Expr::Subscript(s.clone())
        })?;
        // Typed `noreturn` with a receiver every form of which is the empty
        // list (`__getitem__(list[nulltype], int)`): indexing it fails on
        // every run. Report it here, where it happens, rather than as a
        // `noreturn` operand of whatever uses the element. (A concrete index
        // into a concrete empty list fails in dispatch with the list's
        // length.) A comprehension that is always empty because a run that
        // keeps an element fails says how.
        if receiver_always_empty
            && result.expr_type() == ExprType::fixed(ExprType::unresolved(ExprType::NORETURN))
        {
            let cause = match (s.value.as_ref(), &self.absorbed_listcomp_failure) {
                (ast::Expr::ListComp(lc), Some((id, e)))
                    if *id == std::ptr::from_ref(lc) as usize =>
                {
                    format!(", since a run that keeps an element fails: {}", e.message())
                }
                _ => String::new(),
            };
            let err = ExpressionError::index_out_of_bounds(format!(
                "Index out of bounds: the list is always empty{cause}"
            ));
            return Err(match self.expr_source {
                Some(src) => err.with_node(src, &ast::Expr::Subscript(s.clone())),
                None => err,
            });
        }
        Ok(result)
    }

    /// Create a child evaluator with an extra symbol table for local scope.
    /// The child shares resource counters with the parent; callers must
    /// propagate counters back after the child returns.
    fn child_evaluator<'b>(&self, symtabs: &'b [&'b SymbolTable]) -> Evaluator<'b>
    where
        'a: 'b,
    {
        Evaluator {
            symtabs,
            path_format: self.path_format,
            expr_source: self.expr_source,
            memory_limit: self.memory_limit,
            operation_limit: self.operation_limit,
            current_memory: self.current_memory,
            peak_memory: self.peak_memory,
            operation_count: self.operation_count,
            recursion_depth: self.recursion_depth,
            keyword_renames: self.keyword_renames,
            library: self.library,
            target_type: None,
            regex_cache: RegexCache::default(),
            regex_lent: std::collections::HashSet::new(),
            regex_lent_bytes: 0,
            absorbed_listcomp_failure: None,
        }
    }

    /// Absorb a child's *spend* — peak memory and operation count —
    /// while resetting the *live footprint* to `baseline`. Every exit
    /// from a comprehension iteration goes through this: the child's
    /// tracked values never survive it. A child that spent memory and
    /// operations has spent them whether or not it succeeded; if an
    /// enclosing construct absorbs a failure (an unresolved-test
    /// conditional or boolop) and continues, the parent's peak and op
    /// count must include that spend or every absorbed failure evaluates
    /// under-metered. But the child's *tracked* values — the body's
    /// intermediates and result, the failed sub-expression's operands —
    /// are dropped with it (a pushed element is charged separately, once,
    /// by `BudgetedVec`), so `current_memory` must not carry them
    /// forward: the enclosing construct keeps evaluating on this
    /// evaluator, and a stale footprint would charge every later
    /// allocation for memory that is not live.
    ///
    /// The regex cache lent to the child by [`Self::lend_regex_cache`]
    /// comes back here too, before the reset. The cache's charge is kept
    /// apart from `current_memory` (see [`RegexCache`]), so the reset
    /// leaves the entries the child cached, and their charge, in place.
    fn absorb_spend_and_reset(&mut self, child: &mut Evaluator, baseline: usize) {
        self.peak_memory = child.peak_memory;
        self.operation_count = child.operation_count;
        self.regex_cache = std::mem::take(&mut child.regex_cache);
        self.reset_footprint(baseline);
    }

    /// Move the regex cache, with its charge, into `child` for the duration
    /// of a comprehension scope. Every exit hands it back through
    /// [`Self::absorb_spend_and_reset`].
    fn lend_regex_cache(&mut self, child: &mut Evaluator) {
        child.regex_cache = std::mem::take(&mut self.regex_cache);
    }

    /// The live footprint of the values, for a later
    /// [`Self::reset_footprint`]. It excludes the regex cache's charge,
    /// which is kept apart because the cache is cumulative for the whole
    /// evaluation.
    fn footprint_baseline(&self) -> usize {
        self.current_memory
    }

    /// Reset the live footprint of the values to a
    /// [`Self::footprint_baseline`].
    fn reset_footprint(&mut self, baseline: usize) {
        self.current_memory = baseline;
    }

    /// The memory charged now: the live values, the regex cache, and the
    /// uncached regexes the running function holds.
    fn charged_memory(&self) -> usize {
        self.current_memory
            .saturating_add(self.regex_cache.bytes())
            .saturating_add(self.regex_lent_bytes)
    }

    /// Release what the function that just returned held: its uncached
    /// regexes' charge, and the pin on the host entries it was lent.
    fn release_lent_regexes(&mut self) {
        self.regex_lent.clear();
        self.regex_lent_bytes = 0;
    }

    /// Raise `peak_memory` to [`Self::charged_memory`].
    fn note_peak(&mut self) {
        let charged = self.charged_memory();
        if charged > self.peak_memory {
            self.peak_memory = charged;
        }
    }

    /// Evaluate `node` where the caller may absorb a failure: the
    /// branches of an unresolved-test conditional, the operands of a
    /// boolop after an unresolved one, the links of a chained comparison
    /// after an unresolved one, or a comprehension's filter and body typed
    /// over an unresolved iterable or filter (through [`Self::speculate`]).
    /// All three absorption rules live here so that every absorbing
    /// construct applies them:
    ///
    /// - A budget error (`MemoryLimitExceeded` / `OperationLimitExceeded`,
    ///   directly or inside a compound error's sub-errors) is returned as
    ///   `Err`. The memory and operations were spent regardless of what
    ///   a runtime would skip. So is `TypeTooDeep`: the sub-expression has
    ///   no type to absorb.
    /// - A name that resolves nowhere (an undefined symbol, an unknown
    ///   function, or a method or property that no type has;
    ///   [`ExpressionError::is_independent_of_values`]) is returned as `Err`
    ///   too: it does not depend on any value, so every run that evaluates
    ///   the sub-expression fails on it.
    /// - Any other value error is returned as `Absorbed`, and the live footprint
    ///   is reset to what it was before the attempt. The failed
    ///   sub-expression's values are gone. Peak memory and the operation
    ///   count keep what the attempt consumed.
    ///
    /// The caller decides what an absorbed failure means: an `Unresolved`
    /// result, a short-circuit, a compound error, an unknown `bool` (a
    /// chained comparison), or a comprehension of type `list[nulltype]`.
    fn eval_speculative(
        &mut self,
        node: &ast::Expr,
        target: Option<&crate::types::ExprType>,
    ) -> Result<Speculative, ExpressionError> {
        self.speculate(|s| s.eval_node(node, target))
    }

    /// [`Self::eval_speculative`] for an arbitrary evaluation `f` (a
    /// nested `and`/`or` evaluated to its outcomes, a chained comparison's
    /// link, or a comprehension's filter and body typed once), with the
    /// same absorption rules.
    fn speculate<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, ExpressionError>,
    ) -> Result<Speculative<T>, ExpressionError> {
        let baseline = self.footprint_baseline();
        match f(self) {
            Ok(v) => Ok(Speculative::Value(v)),
            Err(e) if e.is_independent_of_values() => Err(e),
            Err(e) => {
                self.reset_footprint(baseline);
                Ok(Speculative::Absorbed(e))
            }
        }
    }

    /// Conclude a list comprehension whose result cannot be computed at
    /// this stage — because the iterable is unresolved, or because the
    /// filter evaluated to an unresolved condition on a concrete
    /// element (per-element inclusion is undecidable, so the whole
    /// comprehension is unknown). Binds the loop variable to
    /// `Unresolved(elem_type)` and types the filter and body once
    /// (2026-02 Expression Language §1.3.7).
    ///
    /// The run may keep no element, so the result covers both outcomes:
    /// `unresolved(list[T | nulltype])` for a body of type `T`
    /// ([`crate::types::comprehension_list_type`]). A filter or body that
    /// fails to type — a type error, a value error on concrete operands, a
    /// non-boolean filter — fails on every run that evaluates it, so the
    /// only run that can succeed keeps no element: the result is
    /// `unresolved(list[nulltype])`, not an error. The failure surfaces at
    /// the stage whose values reach it. Budget exceedances, and names that
    /// resolve nowhere (an undefined symbol, an unknown function, or a
    /// method or property that no type has), propagate: neither depends on
    /// the values.
    fn eval_listcomp_unresolved(
        &mut self,
        lc: &ast::ExprListComp,
        if_clause: Option<&ast::Expr>,
        var_name: &str,
        elem_type: ExprType,
    ) -> Result<ExprValue, ExpressionError> {
        // Nothing the child tracks survives this function: the loop
        // variable is a placeholder and the filter/body values are
        // evaluated only for their types. Every exit resets to here.
        let memory_baseline = self.footprint_baseline();
        let mut tmp = crate::symbol_table::SymbolTable::new();
        tmp.set(var_name, ExprValue::unresolved(elem_type))
            .map_err(|e| ExpressionError::new(e.to_string()))?;
        let mut combined: Vec<&SymbolTable> = self.symtabs.to_vec();
        combined.push(&tmp);
        let mut child = self.child_evaluator(&combined);
        self.lend_regex_cache(&mut child);
        let body_type = child.speculate(|c| c.listcomp_body_type(lc, if_clause));
        self.absorb_spend_and_reset(&mut child, memory_baseline);
        let list_type = match body_type? {
            Speculative::Value(t) => crate::types::comprehension_list_type(&t)?,
            Speculative::Absorbed(e) => {
                self.absorbed_listcomp_failure = Some((std::ptr::from_ref(lc) as usize, e));
                ExprType::fixed(ExprType::list(ExprType::NULLTYPE))
            }
        };
        self.track(ExprValue::unresolved(list_type))
    }

    /// A comprehension over an unresolved iterable that no run binds the
    /// loop variable for ([`crate::types::ComprehensionVar::NeverBound`]):
    /// each run's iterable is the empty list or cannot be iterated (`null`
    /// cannot). The filter and body are still type-checked, with the loop
    /// variable bound to `any`, so that a name that resolves nowhere in
    /// them is reported (2026-02 Static Type Checking, Names that Resolve
    /// Nowhere); their other failures and their type say nothing of a run.
    /// The result is `error`, the error every run reports, or else the
    /// empty list (`list[nulltype]`), the value a run whose iterable is the
    /// empty list gives (§1.3.7).
    fn eval_listcomp_never_bound(
        &mut self,
        lc: &ast::ExprListComp,
        if_clause: Option<&ast::Expr>,
        var_name: &str,
        error: Option<ExpressionError>,
    ) -> Result<ExprValue, ExpressionError> {
        let memory_baseline = self.footprint_baseline();
        self.eval_listcomp_unresolved(lc, if_clause, var_name, ExprType::ANY)?;
        self.reset_footprint(memory_baseline);
        // A failure of the body with `any` is not why the list is empty.
        if matches!(&self.absorbed_listcomp_failure,
            Some((id, _)) if *id == std::ptr::from_ref(lc) as usize)
        {
            self.absorbed_listcomp_failure = None;
        }
        match error {
            Some(e) => Err(e),
            None => self.track(ExprValue::unresolved(ExprType::fixed(ExprType::list(
                ExprType::NULLTYPE,
            )))),
        }
    }

    /// Type a comprehension's filter (it must be bool-compatible) and then
    /// its body, with the loop variable already bound; the body's type.
    fn listcomp_body_type(
        &mut self,
        lc: &ast::ExprListComp,
        if_clause: Option<&ast::Expr>,
    ) -> Result<ExprType, ExpressionError> {
        if let Some(if_clause) = if_clause {
            let cond = self.evaluate(if_clause)?;
            if !is_bool_compatible(&cond.expr_type()) {
                return Err(ExpressionError::new(format!(
                    "List comprehension filter must be a boolean, got {}",
                    unwrap_unresolved(&cond.expr_type())
                )));
            }
        }
        Ok(self.evaluate(&lc.elt)?.expr_type())
    }

    /// The loop variable for a comprehension over the unresolved (or
    /// filter-unresolved) `iterable` ([`crate::types::comprehension_var`]).
    /// An unresolved iterable whose type cannot be iterated gives
    /// `NeverBound` there (2026-02 §1.3.7); a concrete one fails in
    /// `eval_listcomp`.
    fn comprehension_var_of(
        &self,
        iterable: &ExprValue,
    ) -> Result<crate::types::ComprehensionVar, ExpressionError> {
        crate::types::comprehension_var(&iterable.expr_type())
    }

    fn eval_listcomp(
        &mut self,
        lc: &ast::ExprListComp,
        target: Option<&crate::types::ExprType>,
    ) -> Result<ExprValue, ExpressionError> {
        // Validate restrictions
        if lc.generators.len() != 1 {
            return Err(ExpressionError::unsupported(
                "Multiple 'for' clauses in list comprehensions are not supported",
            ));
        }
        let gen = &lc.generators[0];
        if gen.ifs.len() > 1 {
            return Err(ExpressionError::unsupported(
                "Multiple 'if' clauses in a list comprehension are not supported; combine with 'and'",
            ));
        }
        if !matches!(&gen.target, ast::Expr::Name(_)) {
            return Err(ExpressionError::unsupported(
                "Tuple unpacking in list comprehension is not supported",
            ));
        }
        if let ast::Expr::Name(n) = &gen.target {
            let var_name = n.id.as_str();
            if !var_name.is_empty() && !var_name.starts_with(|c: char| c.is_lowercase() || c == '_')
            {
                return Err(ExpressionError::new(format!(
                    "Loop variable '{var_name}' must start with a lowercase letter or underscore"
                )));
            }
        }

        // RFC 0005: the iterable evaluates unconstrained; the element
        // expression derives its target from a `list[T]` parent target
        // (same rule as list literals). Filter conditions use an explicit
        // bool check instead of a `{BOOL}` target for friendlier errors.
        let elem_target = target.and_then(|tt| {
            if tt.code() == crate::types::TypeCode::List && tt.params().len() == 1 {
                Some(tt.params()[0].clone())
            } else {
                None
            }
        });
        // Footprint before the iterable is tracked. Every exit that
        // abandons the comprehension — an error an enclosing construct
        // may absorb — resets to *this*: the iterable is consumed by the
        // comprehension and its charge must not outlive it. (The
        // per-iteration baseline captured inside the loop still includes
        // the iterable; the success path releases it explicitly after
        // the loop.)
        let comprehension_baseline = self.footprint_baseline();
        let iterable = self.eval_node(&gen.iter, None)?;
        let var_name = match &gen.target {
            ast::Expr::Name(n) => n.id.to_string(),
            _ => unreachable!(),
        };

        // Unresolved iterable: per-element evaluation is impossible, so
        // the comprehension as a whole is unknown. The iterable is
        // consumed here like everywhere else below.
        if iterable.is_unresolved() {
            self.reset_footprint(comprehension_baseline);
            return match self.comprehension_var_of(&iterable)? {
                crate::types::ComprehensionVar::Typed(elem_type) => {
                    self.eval_listcomp_unresolved(lc, gen.ifs.first(), &var_name, elem_type)
                }
                // The iterable can only be `[]`: the body never runs and
                // is not type-checked (§1.3.7).
                crate::types::ComprehensionVar::EmptyOnly => self.track(ExprValue::unresolved(
                    ExprType::fixed(ExprType::list(ExprType::NULLTYPE)),
                )),
                crate::types::ComprehensionVar::NeverBound {
                    reports_cannot_iterate,
                } => {
                    let error = reports_cannot_iterate
                        .then(|| crate::types::cannot_iterate_error(&iterable.expr_type()));
                    self.eval_listcomp_never_bound(lc, gen.ifs.first(), &var_name, error)
                }
            };
        }

        // Iterate the iterable in place — lists via a borrowing ListIter
        // (elements were already tracked when the list was built; each
        // yielded clone is transient), ranges lazily (a symbolic range's
        // element count is bounded only by the range value domain, up to
        // ~2^63, so materializing it up front could not be held to the
        // memory limit). Neither branch copies the iterable's storage.
        // The per-item loop below charges +1 op per element for both.
        let iter: Box<dyn Iterator<Item = ExprValue> + '_> =
            if let Some(list_iter) = iterable.list_iter() {
                Box::new(list_iter)
            } else if let ExprValue::RangeExpr(r) = &iterable {
                Box::new(r.iter().map(ExprValue::Int))
            } else {
                // A type error an enclosing construct may absorb — the
                // iterable's charge must not outlive the comprehension.
                self.reset_footprint(comprehension_baseline);
                return Err(crate::types::cannot_iterate_error(&iterable.expr_type()));
            };

        // Evaluate each element with a child scope. Each iteration's
        // memory baseline is saved and restored: the child's transients
        // (loop-variable clones, intermediates) are gone by the loop end,
        // and the finished list is tracked exactly once by
        // make_list_checked. BudgetedVec bounds the growing result,
        // including projected capacity growth, before each push.
        let mut result = crate::budgeted_vec::BudgetedVec::new();
        let base_symtabs: Vec<&SymbolTable> = self.symtabs.to_vec();
        // Set when a filter condition evaluates to an unresolved value:
        // per-element inclusion is undecidable, so the loop stops and the
        // comprehension concludes unresolved (below, after the borrowing
        // iterator is dropped). The elements before it were evaluated in
        // order, and a failure among them was already an error.
        let mut filter_unresolved = false;
        for item in iter {
            self.count_op()?;
            let memory_baseline = self.footprint_baseline();
            let mut tmp = crate::symbol_table::SymbolTable::new();
            tmp.set(&var_name, item)
                .map_err(|e| ExpressionError::new(e.to_string()))?;
            let mut combined = base_symtabs.clone();
            combined.push(&tmp);
            let mut child = self.child_evaluator(&combined);
            // The result built so far is live while the body runs, so the
            // body's checks see it. The parent's footprint doesn't hold it,
            // and resets to `memory_baseline` when the child settles, so it
            // is charged once: here for the body, and by `result`'s own
            // check for the push.
            child.current_memory = child.current_memory.saturating_add(result.held_bytes());
            self.lend_regex_cache(&mut child);
            let mut include = true;
            if let Some(if_clause) = gen.ifs.first() {
                let cond = match child.evaluate(if_clause) {
                    Ok(c) => c,
                    Err(e) => {
                        // The child's spend counts even though it
                        // failed, but its tracked values are dropped
                        // with it (see `absorb_spend_and_reset`), and so
                        // is the iterable — the comprehension is
                        // abandoned. The regex cache comes back.
                        self.absorb_spend_and_reset(&mut child, comprehension_baseline);
                        return Err(e);
                    }
                };
                if let ExprValue::Bool(b) = cond {
                    include = b;
                } else if cond.is_unresolved() && is_bool_compatible(&cond.expr_type()) {
                    // E.g. `Param.*` bound but the filter references
                    // `Task.*`/`Session.*` at job creation. The
                    // accumulated elements are abandoned — BudgetedVec
                    // only pre-checks the budget; the finished list
                    // would be tracked by make_list_checked, which is
                    // never reached. The remaining elements are not
                    // evaluated (§1.3.7): typing the comprehension as a
                    // whole decides its result, and evaluating them would
                    // cost what a run that short-circuits the filter does
                    // not.
                    self.absorb_spend_and_reset(&mut child, memory_baseline);
                    filter_unresolved = true;
                    break;
                } else {
                    self.absorb_spend_and_reset(&mut child, comprehension_baseline);
                    let err = ExpressionError::new(format!(
                        "List comprehension filter must be a boolean, got {}",
                        unwrap_unresolved(&cond.expr_type())
                    ));
                    return Err(if let Some(src) = self.expr_source {
                        err.with_node(src, if_clause)
                    } else {
                        err
                    });
                }
            }
            let elt = if include {
                match child.eval_node(&lc.elt, elem_target.as_ref()) {
                    Ok(v) => Some(v),
                    Err(e) => {
                        self.absorb_spend_and_reset(&mut child, comprehension_baseline);
                        return Err(e);
                    }
                }
            } else {
                None
            };
            // Hand the child's spend and the regex cache back before the
            // push's budget pre-check, so an exit there leaves the
            // parent's peak/op counters current. The footprint resets to
            // the iteration baseline: the child's tracked values — the
            // body's intermediates and its result (`eval_name` tracks
            // the clone it returns for `x`; the loop variable's own slot
            // in the temp symtab is never tracked) — do not survive the
            // iteration, and the element about to be pushed is charged
            // once, by BudgetedVec's pre-check, not again through the
            // child's footprint.
            self.absorb_spend_and_reset(&mut child, memory_baseline);
            if let Some(elt) = elt {
                if let Err(e) = result.push(self, elt) {
                    // Only a budget exceedance can land here, which no
                    // enclosing construct absorbs — but the exit drops
                    // the iterable like every other, so account for it
                    // the same way.
                    self.reset_footprint(comprehension_baseline);
                    return Err(e);
                }
            }
        }
        // The iterable is consumed by the comprehension: release its
        // tracked memory now that iteration is done (the borrowing
        // iterators above held it until the loop ended).
        // Its charge is released, so it is dropped too, keeping only its
        // type, before any later check that doesn't see it.
        self.release(&iterable);
        let iterable_var = self.comprehension_var_of(&iterable);
        drop(iterable);
        if filter_unresolved {
            // The elements built so far are abandoned: drop them before
            // typing the body, whose checks don't see them.
            drop(result);
            // Conclude exactly as the unresolved-iterable path does.
            // The body's type is derived with the loop variable
            // *unresolved*, not the concrete element that triggered the
            // bail-out: evaluating the body on a concrete element the
            // runtime filter may exclude could raise a spurious value
            // error (e.g. `[1 // f for f in [0, 1] if f > Task.Param.N]`
            // must not divide by zero here).
            return match iterable_var? {
                crate::types::ComprehensionVar::Typed(elem_type) => {
                    self.eval_listcomp_unresolved(lc, gen.ifs.first(), &var_name, elem_type)
                }
                // `EmptyOnly` and `NeverBound` cannot happen here: the
                // iterable is a concrete list or `range_expr` an element of
                // which reached the filter. The arms keep the match total
                // without a panic.
                crate::types::ComprehensionVar::EmptyOnly
                | crate::types::ComprehensionVar::NeverBound { .. } => self.track(
                    ExprValue::unresolved(ExprType::fixed(ExprType::list(ExprType::NULLTYPE))),
                ),
            };
        }
        let result = result.into_vec();
        // A filter that kept nothing (or an empty iterable): the body
        // never ran, so nothing types the elements — the untyped empty
        // list (§1.3.7).
        if result.is_empty() {
            let empty = ExprValue::make_list_checked(self, result, ExprType::NULLTYPE)?;
            return self.track(empty);
        }

        // Check nesting depth
        for e in &result {
            let t = e.expr_type();
            if let Some(inner) = t.list_element_type() {
                if inner.list_element_type().is_some() {
                    return Err(ExpressionError::new(
                        "Lists may be nested at most 2 levels deep",
                    ));
                }
            }
        }
        // A body referencing an unresolved symbol produces unresolved
        // elements even when the iterable is concrete (e.g.
        // `[Param.X + i for i in [1, 2]]` during validation). Hoist to a
        // top-level unresolved(list[T]), exactly as eval_list does —
        // make_list rejects unresolved elements.
        if result.iter().any(|e| e.is_unresolved()) {
            let val = unresolved_list_from_elements(&result, || {
                ExpressionError::type_error("Cannot create list from null elements")
            })?;
            return self.track(val);
        }
        let elem_type = result[0].expr_type();
        let list = ExprValue::make_list_checked(self, result, elem_type)?;
        self.track(list)
    }

    fn eval_slice(&mut self, s: &ast::ExprSlice) -> Result<ExprValue, ExpressionError> {
        if let Some(step) = &s.step {
            let step_val = self.eval_node(step, None)?;
            if let ExprValue::Int(0) = step_val {
                return Err(ExpressionError::new("Slice step cannot be zero"));
            }
        }
        self.track(ExprValue::unresolved(ExprType::INT))
    }
}

/// Whether a saturating budget counter at `value` is over `limit`.
///
/// The operation counter and the projected memory saturate at
/// `usize::MAX` rather than wrap, so a counter at `usize::MAX` may stand
/// for a larger true count: on a 32-bit target (wasm32) a range charge of
/// 2^32 or more saturates there. Such a counter is treated as over every
/// limit, `usize::MAX` included, so the largest limit a caller can set on
/// a 32-bit target still rejects a charge that a 64-bit target counts
/// exactly and rejects. A true count of exactly `usize::MAX` is rejected
/// too, and reported as "at least", which splits the targets at that one
/// count: on a 32-bit target `sum(range_expr('1-4294967293'))` charges
/// exactly 4294967295 and is rejected under a limit of 4294967295, while a
/// 64-bit target accepts it under the same limit.
pub(crate) fn over_budget(value: usize, limit: usize) -> bool {
    value > limit || value == usize::MAX
}

/// Try to build a dotted name from an attribute chain.
/// Applies keyword renames to restore original names.
impl<'a> crate::function_library::EvalContext for Evaluator<'a> {
    fn path_format(&self) -> PathFormat {
        self.path_format
    }
    fn count_op(&mut self) -> Result<(), ExpressionError> {
        self.operation_count = self.operation_count.saturating_add(1);
        if over_budget(self.operation_count, self.operation_limit) {
            Err(ExpressionError::from_kind(
                ExpressionErrorKind::OperationLimitExceeded {
                    count: self.operation_count,
                    limit: self.operation_limit,
                },
            ))
        } else {
            Ok(())
        }
    }
    fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
        self.operation_count = self.operation_count.saturating_add(n);
        if over_budget(self.operation_count, self.operation_limit) {
            Err(ExpressionError::from_kind(
                ExpressionErrorKind::OperationLimitExceeded {
                    count: self.operation_count,
                    limit: self.operation_limit,
                },
            ))
        } else {
            Ok(())
        }
    }
    fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
        let ops = len.div_ceil(STRING_BYTES_PER_OP);
        self.operation_count = self.operation_count.saturating_add(ops);
        if over_budget(self.operation_count, self.operation_limit) {
            Err(ExpressionError::from_kind(
                ExpressionErrorKind::OperationLimitExceeded {
                    count: self.operation_count,
                    limit: self.operation_limit,
                },
            ))
        } else {
            Ok(())
        }
    }
    fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
        let projected = |this: &Self| this.charged_memory().saturating_add(bytes);
        if over_budget(projected(self), self.memory_limit) && self.regex_cache.bytes() > 0 {
            self.regex_cache.evict_releasable(&self.regex_lent);
        }
        let projected = projected(self);
        if over_budget(projected, self.memory_limit) {
            Err(ExpressionError::from_kind(
                ExpressionErrorKind::MemoryLimitExceeded {
                    used: projected,
                    limit: self.memory_limit,
                },
            ))
        } else {
            Ok(())
        }
    }
    fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
        self.check_memory(bytes)?;
        self.regex_lent_bytes = self.regex_lent_bytes.saturating_add(bytes);
        self.note_peak();
        Ok(())
    }
    fn get_or_compile_regex(&mut self, pattern: &str) -> Result<regex::Regex, ExpressionError> {
        let key = RegexKeyRef::host(pattern);
        // A hit is charged nothing, but is checked against its compile's
        // largest memory check beside the regex's own charge, as the miss
        // was, so whether the lookup fits doesn't depend on what is cached
        // (see `get_or_compile_portable_regex`).
        // The check can't evict this entry, which is lent to the running
        // function first, so the second lookup finds it.
        if let Some((_, peak_bytes, bytes, order)) = self.regex_cache.get_host(&key) {
            self.regex_lent.insert(order);
            self.check_memory(peak_bytes.saturating_sub(bytes))?;
            if let Some((re, _, _, _)) = self.regex_cache.get_host(&key) {
                return Ok(re);
            }
        }
        let (re, cost, charges) = crate::functions::regex::compile_regex(self, pattern)?;
        if let Some(order) = self.retain_regex(
            RegexKey::Host(pattern.to_string()),
            CachedRegex::Host(re.clone(), charges.peak_bytes),
            cost.entry_bytes,
        )? {
            self.regex_lent.insert(order);
        }
        Ok(re)
    }
    fn get_or_compile_portable_regex(
        &mut self,
        pattern: &str,
        anchored: bool,
    ) -> Result<crate::function_library::PortableRegex, ExpressionError> {
        let key = RegexKeyRef::portable(pattern, anchored);
        // A hit was validated and compiled when it missed, and isn't
        // validated, compiled or charged again: only a miss is charged the
        // compile's operations and memory. A hit is checked against the
        // miss's largest memory check, less the entry's own charge, which
        // the cache holds, so whether a lookup fits the memory limit
        // doesn't depend on what is cached. The check, made without a
        // lease, may evict the entry, which makes this lookup a miss.
        //
        // Which lookups hit is the same on every run of one expression
        // with the same inputs and limits: the cache keeps at most
        // `MAX_REGEX_CACHE_ENTRIES`, evicts the releasable entry cached
        // first when it is full, and otherwise evicts only when a memory
        // check, itself deterministic, would fail.
        let check = self.regex_cache.get_portable(&key).map(|re| {
            re.compile_memory()
                .saturating_sub(re.estimated_entry_bytes())
        });
        if let Some(check) = check {
            self.check_memory(check)?;
            if let Some(re) = self.regex_cache.get_portable(&key) {
                return Ok(re);
            }
        }
        let (portable, cost) =
            crate::functions::regex::compile_portable_regex(self, pattern, anchored)?;
        self.retain_regex(
            RegexKey::Portable {
                pattern: pattern.to_string(),
                anchored,
            },
            CachedRegex::Portable(portable.entry().clone()),
            cost.entry_bytes,
        )?;
        Ok(portable)
    }
}

impl Evaluator<'_> {
    /// Charge a compiled regex the running function now holds,
    /// `entry_cost`, for as long as it is live: cache it under `key` with
    /// the charge when the cache has room, after evicting the releasable
    /// entry cached first if the cache is full, or else charge it until the
    /// function returns. The charge is checked first, which may evict
    /// releasable entries; the compile's build projection, at least the
    /// entry's charge, has just passed beside the same charges, so for the
    /// evaluator's own compiles it is a guard that doesn't fail.
    /// Returns the entry's insertion order when it was cached.
    ///
    /// `regex::Regex` does not expose its heap size, so the charge is the
    /// estimate from `regex_compile_cost`: at least `REGEX_SIZE_LIMIT`, and
    /// more for a pattern whose HIR describes a larger compiled program.
    fn retain_regex(
        &mut self,
        key: RegexKey,
        value: CachedRegex,
        entry_cost: usize,
    ) -> Result<Option<u64>, ExpressionError> {
        use crate::function_library::EvalContext;
        self.check_memory(entry_cost)?;
        if self.regex_cache.len() >= MAX_REGEX_CACHE_ENTRIES {
            self.regex_cache.evict_oldest_releasable(&self.regex_lent);
        }
        let order = if self.regex_cache.len() < MAX_REGEX_CACHE_ENTRIES {
            Some(self.regex_cache.insert(key, value, entry_cost))
        } else {
            self.regex_lent_bytes = self.regex_lent_bytes.saturating_add(entry_cost);
            None
        };
        self.note_peak();
        Ok(order)
    }
}

/// Whether a comprehension filter of type `t` can be a boolean: `bool`,
/// `any`, an unconstrained `unresolved`, a type variable (a type static
/// typing leaves unbound, such as that of a symbol bound to one),
/// `noreturn` (a filter that never
/// gives a value fails the run itself), or a union with such a member
/// (`unresolved[T]` is read as `T`).
fn is_bool_compatible(t: &ExprType) -> bool {
    let t = unwrap_unresolved(t);
    let can_be_bool = |m: &ExprType| {
        *m == ExprType::BOOL
            || matches!(
                m.code(),
                crate::types::TypeCode::Unresolved
                    | crate::types::TypeCode::Any
                    | crate::types::TypeCode::NoReturn
                    | crate::types::TypeCode::TypeVarT
                    | crate::types::TypeCode::TypeVarT1
                    | crate::types::TypeCode::TypeVarT2
                    | crate::types::TypeCode::TypeVarT3
            )
    };
    can_be_bool(&t)
        || (t.code() == crate::types::TypeCode::Union && t.params().iter().any(can_be_bool))
}

/// Whether `t` is a bare type variable (`T`, `T1`, `T2`, `T3`): a type left
/// unbound by static typing (a symbol bound to one; a call types its
/// arguments' type variables as `any`), which says nothing of the value a
/// run has.
fn is_type_variable(t: &ExprType) -> bool {
    matches!(
        t.code(),
        crate::types::TypeCode::TypeVarT
            | crate::types::TypeCode::TypeVarT1
            | crate::types::TypeCode::TypeVarT2
            | crate::types::TypeCode::TypeVarT3
    )
}

/// Unwrap unresolved[T] to T, or return the type as-is if not unresolved.
fn unwrap_unresolved(t: &ExprType) -> ExprType {
    if t.code() == crate::types::TypeCode::Unresolved && !t.params().is_empty() {
        t.params()[0].clone()
    } else {
        t.clone()
    }
}

/// The validation-time result for a list whose elements include an
/// `Unresolved` value: a **top-level** `unresolved(list[T])`, never a list
/// nesting an `Unresolved` — the invariant that makes
/// [`ExprValue::is_unresolved`] a complete concreteness check.
///
/// The element type `T` is the fold of [`crate::types::join_list_element`]
/// over the elements' types (an unresolved element contributes its
/// constraint) — the same join `ExprValue::make_list` applies to the
/// concrete list, so a mix of concrete and unresolved elements is accepted
/// when some resolution of the unresolved ones builds a list, and
/// `T` is the element type that list has (a union when different
/// resolutions give different types). Used by list literal evaluation and
/// by list comprehensions whose body produced unresolved elements;
/// `ExprValue::make_list` itself rejects unresolved elements, since it
/// constructs concrete lists.
fn unresolved_list_from_elements(
    elements: &[ExprValue],
    null_error: fn() -> ExpressionError,
) -> Result<ExprValue, ExpressionError> {
    // An element that is always `null` — a concrete `null` (e.g. a
    // comprehension body yielding `None`) or an unresolved element whose
    // type contributes nothing (`unresolved[nulltype]`, e.g.
    // `None if Session.HasPathMappingRules else None`) — fails every
    // run. Report it with the caller's run-time error: list literals say
    // "null is not allowed in list literals", comprehensions report
    // `ExprValue::make_list`'s "Cannot create list from null elements".
    // Each element as the type it contributes to a built list (`int?`
    // contributes `int`), so the error names the types that conflict.
    let mut types: Vec<ExprType> = Vec::with_capacity(elements.len());
    for e in elements {
        let t = unwrap_unresolved(&e.expr_type());
        match crate::types::list_element_contribution(&t)? {
            Some(c) => types.push(c),
            // A concrete `null` has type `nulltype`, which contributes
            // nothing.
            None => return Err(null_error()),
        }
    }
    let elem_type = match crate::types::join_list_element_types(types.iter().cloned()) {
        Ok(t) => t.unwrap_or(ExprType::NULLTYPE),
        Err(crate::types::ListJoinError::Conflict(..)) => {
            return Err(incompatible_list_types_error(&types))
        }
        Err(crate::types::ListJoinError::TooDeep(e)) => return Err(e),
    };
    Ok(ExprValue::unresolved(ExprType::list(elem_type)?))
}

/// The "List literal contains incompatible types" error, listing each
/// distinct element type once in first-seen order (`int and string`,
/// `int, float, and string`).
fn incompatible_list_types_error(types: &[ExprType]) -> ExpressionError {
    let mut seen: Vec<&ExprType> = Vec::new();
    for t in types {
        if !seen.contains(&t) {
            seen.push(t);
        }
    }
    let strs: Vec<String> = seen.iter().map(|t| t.to_string()).collect();
    let msg = match strs.as_slice() {
        [a, b] => format!("List literal contains incompatible types: {a} and {b}"),
        // Not reached by the callers (a lone type always joins with
        // itself except `nulltype`, which they report as a null error
        // first), but never format an empty "{rest}, and" list.
        [only] => format!("List literal contains incompatible types: {only}"),
        [rest @ .., last] => format!(
            "List literal contains incompatible types: {}, and {last}",
            rest.join(", ")
        ),
        [] => "List literal contains incompatible types".to_string(),
    };
    ExpressionError::new(msg)
}

/// Walks a chain of `ExprAttribute` nodes by reference and returns the dotted
/// name (e.g. `Param.Foo.Bar`), or `None` if the chain does not terminate at a
/// plain `Name`. Avoids cloning the AST.
fn build_dotted_name_from_attr(a: &ast::ExprAttribute) -> Option<String> {
    let mut parts: Vec<&str> = vec![a.attr.as_str()];
    let mut current: &ast::Expr = &a.value;
    loop {
        match current {
            ast::Expr::Name(n) => {
                parts.push(n.id.as_str());
                break;
            }
            ast::Expr::Attribute(attr) => {
                parts.push(attr.attr.as_str());
                current = &attr.value;
            }
            _ => return None,
        }
    }
    parts.reverse();
    Some(parts.join("."))
}

/// Map each placeholder attribute in a dotted path back to the keyword it
/// replaced (`Param.af` back to `Param.if`).
///
/// Whole segments are matched, never substrings: one placeholder can be a
/// prefix of another (`is` and `assert` become `bs` and `bssert`), and
/// replacing `.bs` as a substring turned `Param.bssert` into
/// `Param.isssert` whenever the hash map happened to visit `bs` first. The
/// first segment is never mapped, because only names after a `.` are
/// renamed. No segment the author wrote can equal a placeholder, because
/// `rename_contextual_keywords` chooses each one to differ from every name
/// the parser sees, after NFKC normalization.
fn resolve_keyword_renames(
    name: &str,
    renames: &std::collections::HashMap<String, String>,
) -> String {
    if renames.is_empty() {
        return name.to_string();
    }
    let mut segments = name.split('.');
    let mut result = segments.next().unwrap_or_default().to_string();
    for segment in segments {
        result.push('.');
        result.push_str(renames.get(segment).map_or(segment, String::as_str));
    }
    result
}

use crate::types::ExprType;

#[cfg(test)]
mod tests {
    use super::*;

    fn tp(s: &str) -> ExprType {
        ExprType::parse(s).unwrap()
    }

    #[test]
    fn comprehension_filter_types_that_can_be_a_boolean() {
        for t in [
            "bool",
            "any",
            "unresolved",
            "unresolved[bool]",
            "noreturn",
            "T",
            "T1",
            "T2",
            "T3",
            "bool | int",
            "int | T1",
        ] {
            assert!(is_bool_compatible(&tp(t)), "{t}");
        }
        for t in [
            "int",
            "string",
            "list[bool]",
            "list[T1]",
            "unresolved[int]",
            "int | string",
        ] {
            assert!(!is_bool_compatible(&tp(t)), "{t}");
        }
        // A bare `unresolved` (any type), as `ExprType::new` builds it.
        let bare = ExprType::new(crate::types::TypeCode::Unresolved, vec![]).unwrap();
        assert!(is_bool_compatible(&bare));
    }

    const PORTABLE: usize = (1 << 20) + "(a)b".len();
    const HOST: usize = (1 << 20) + "cd".len();

    /// An evaluator under `limit` that has cached one portable and one host
    /// regex, with the entries' charges.
    ///
    /// Each entry is charged 1 MiB plus its pattern's length.
    fn with_two_entries(limit: usize) -> (Evaluator<'static>, usize) {
        use crate::function_library::EvalContext;
        static TABLES: std::sync::LazyLock<Vec<&'static SymbolTable>> =
            std::sync::LazyLock::new(|| vec![Box::leak(Box::new(SymbolTable::new()))]);
        let mut ev = Evaluator::new(&TABLES).with_memory_limit(limit);
        ev.get_or_compile_portable_regex("(a)b", false).unwrap();
        ev.get_or_compile_regex("cd").unwrap();
        assert_eq!(ev.regex_cache.len(), 2);
        let bytes = ev.regex_cache.bytes();
        assert_eq!(bytes, PORTABLE + HOST);
        assert_eq!(ev.charged_memory(), bytes);
        (ev, bytes)
    }

    #[test]
    fn check_memory_evicts_only_unleased_portable_entries() {
        use crate::function_library::EvalContext;
        let limit = 3 << 20;
        let (ev, _) = with_two_entries(limit);
        let need = limit - HOST;
        // The projection fits only once the portable entry is released.
        ev.check_memory(need).unwrap();
        assert_eq!(ev.regex_cache.len(), 1, "the host entry stays");
        assert_eq!(ev.regex_cache.bytes(), HOST);
        // With no portable entry left, a larger projection fails, and the
        // host entry is still not released.
        let e = ev.check_memory(need + 1).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "Expression memory usage ({} bytes) exceeded limit ({limit} bytes)",
                limit + 1
            )
        );
        assert_eq!(ev.regex_cache.len(), 1);
    }

    #[test]
    fn check_memory_keeps_a_leased_portable_entry_charged() {
        use crate::function_library::EvalContext;
        let limit = 3 << 20;
        let (mut ev, bytes) = with_two_entries(limit);
        let lease = ev.get_or_compile_portable_regex("(a)b", false).unwrap();
        let e = ev.check_memory(limit - HOST).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "Expression memory usage ({} bytes) exceeded limit ({limit} bytes)",
                limit + PORTABLE
            )
        );
        assert_eq!(
            ev.regex_cache.bytes(),
            bytes,
            "the leased entry stays charged"
        );
        drop(lease);
        ev.check_memory(limit - HOST).unwrap();
        assert_eq!(ev.regex_cache.bytes(), HOST);
    }

    #[test]
    fn track_evicts_host_entries_after_a_function_returns() {
        let limit = 3 << 20;
        let (mut ev, bytes) = with_two_entries(limit);
        // As when the function that compiled the host regex has returned.
        ev.release_lent_regexes();
        let value = ExprValue::String("x".repeat(limit - HOST));
        let size = value.memory_size();
        assert!(size > limit - bytes && size <= limit);
        ev.track(value).unwrap();
        assert_eq!(ev.regex_cache.len(), 0);
        assert_eq!(ev.regex_cache.bytes(), 0);
        assert_eq!(ev.charged_memory(), size);
        assert_eq!(
            ev.peak_memory, size,
            "the peak is the value alone, after the eviction"
        );
    }

    #[test]
    fn track_keeps_a_leased_portable_entry_charged() {
        use crate::function_library::EvalContext;
        let limit = 3 << 20;
        let (mut ev, _) = with_two_entries(limit);
        ev.release_lent_regexes();
        let lease = ev.get_or_compile_portable_regex("(a)b", false).unwrap();
        let value = ExprValue::String("x".repeat(limit - HOST));
        let size = value.memory_size();
        let e = ev.track(value).unwrap_err();
        assert_eq!(
            e.to_string(),
            format!(
                "Expression memory usage ({} bytes) exceeded limit ({limit} bytes)",
                size + PORTABLE
            )
        );
        assert_eq!(ev.regex_cache.len(), 1, "only the host entry is released");
        drop(lease);
    }

    #[test]
    fn check_memory_evicts_host_entries_when_no_clone_is_lent() {
        use crate::function_library::EvalContext;
        let limit = 3 << 20;
        let (mut ev, _) = with_two_entries(limit);
        // As when the function that compiled the host regex has returned.
        ev.release_lent_regexes();
        ev.check_memory(limit).unwrap();
        assert_eq!(ev.regex_cache.len(), 0);
        assert_eq!(ev.regex_cache.bytes(), 0);
    }

    #[test]
    fn cache_hits_are_charged_no_operations() {
        use crate::function_library::EvalContext;
        static TABLES: std::sync::LazyLock<Vec<&'static SymbolTable>> =
            std::sync::LazyLock::new(|| vec![Box::leak(Box::new(SymbolTable::new()))]);
        let mut ev = Evaluator::new(&TABLES).with_memory_limit(3 << 20);
        ev.get_or_compile_portable_regex("(a)b", false).unwrap();
        ev.get_or_compile_regex("cd").unwrap();
        let misses = ev.operation_count;
        assert_eq!(ev.get_or_compile_regex("cd").unwrap().as_str(), "cd");
        let hit = ev.get_or_compile_portable_regex("(a)b", false).unwrap();
        assert_eq!(hit.as_str(), "(a)b");
        // A hit is charged no operations, and nothing is compiled.
        assert_eq!(ev.operation_count, misses);
        assert_eq!(ev.regex_cache.len(), 2);
    }

    #[test]
    fn uncached_and_cached_regexes_are_charged_alike() {
        use crate::function_library::EvalContext;
        static TABLES: std::sync::LazyLock<Vec<&'static SymbolTable>> =
            std::sync::LazyLock::new(|| vec![Box::leak(Box::new(SymbolTable::new()))]);
        let limit = 64 << 20;
        // One evaluator caches `(a)b`; the other's cache is full of lent
        // host entries, so it holds `(a)b` uncached.
        let mut cached = Evaluator::new(&TABLES).with_memory_limit(limit);
        let mut full = Evaluator::new(&TABLES).with_memory_limit(limit);
        for i in 0..MAX_REGEX_CACHE_ENTRIES {
            full.get_or_compile_regex(&format!("h{i}")).unwrap();
        }
        let before = (cached.charged_memory(), full.charged_memory());
        let a = cached.get_or_compile_portable_regex("(a)b", false).unwrap();
        let b = full.get_or_compile_portable_regex("(a)b", false).unwrap();
        assert_eq!(cached.regex_cache.len(), 1);
        assert_eq!(full.regex_cache.len(), MAX_REGEX_CACHE_ENTRIES);
        assert_eq!(
            cached.charged_memory() - before.0,
            full.charged_memory() - before.1,
            "the uncached regex is charged what the cached one is"
        );
        assert_eq!(full.regex_lent_bytes, PORTABLE);
        // The uncached charge lasts until the function returns.
        drop((a, b));
        full.release_lent_regexes();
        assert_eq!(full.charged_memory(), before.1);
    }

    #[test]
    fn cache_keys_of_each_kind_are_found_by_their_borrowed_views() {
        use crate::function_library::EvalContext;
        let tables: Vec<&SymbolTable> = vec![];
        let mut ev = Evaluator::new(&tables);
        // The same pattern as a host, an unanchored and an anchored entry:
        // three entries, each found again by a borrowed view of its key.
        ev.get_or_compile_regex("x").unwrap();
        ev.get_or_compile_portable_regex("x", false).unwrap();
        ev.get_or_compile_portable_regex("x", true).unwrap();
        assert_eq!(ev.regex_cache.len(), 3);
        assert!(ev.regex_cache.get_host(&RegexKeyRef::host("x")).is_some());
        assert!(ev
            .regex_cache
            .get_portable(&RegexKeyRef::portable("x", false))
            .is_some());
        let anchored = ev
            .regex_cache
            .get_portable(&RegexKeyRef::portable("x", true));
        assert_eq!(
            anchored.map(|re| re.as_str().to_string()),
            Some("^(?:x)".to_string())
        );
        assert_eq!(
            [
                RegexKey::Host("x".into()).parts(),
                RegexKey::Portable {
                    pattern: "x".into(),
                    anchored: false
                }
                .parts(),
                RegexKey::Portable {
                    pattern: "x".into(),
                    anchored: true
                }
                .parts(),
            ],
            [(0, "x"), (1, "x"), (2, "x")]
        );
    }

    #[test]
    fn cache_admission_evicts_only_releasable_entries() {
        use crate::function_library::EvalContext;
        let has = |ev: &Evaluator, key: RegexKey| ev.regex_cache.lock().contains_key(&key);
        let portable = |p: &str| RegexKey::Portable {
            pattern: p.to_string(),
            anchored: false,
        };
        let (mut ev, _) = with_two_entries(3 << 20);
        // A third entry fits only once the unleased `(a)b` is evicted; the
        // lent host entry `cd` stays.
        ev.get_or_compile_portable_regex("(e)fg", false).unwrap();
        assert!(!has(&ev, portable("(a)b")));
        assert!(has(&ev, RegexKey::Host("cd".into())));
        assert!(has(&ev, portable("(e)fg")));
        assert_eq!(ev.regex_cache.bytes(), HOST + (1 << 20) + 5);
        // With `(e)fg` leased and `cd` lent, nothing can be evicted, and a
        // fourth regex doesn't fit.
        let lease = ev.get_or_compile_portable_regex("(e)fg", false).unwrap();
        let e = ev.get_or_compile_portable_regex("(h)i", false).unwrap_err();
        assert!(
            e.to_string().starts_with("Expression memory usage ("),
            "{e}"
        );
        assert!(has(&ev, portable("(e)fg")));
        drop(lease);
    }
}
