// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Expression parsing using the ruff Python parser.

use crate::error::ExpressionError;
use crate::eval::op_table::{CmpOpSpec, OpSpec, OperatorTable};
use crate::profile::{ExprProfile, SyntaxFeature};
use ruff_python_ast as ast;
use ruff_python_parser;
use std::collections::HashMap;

/// A parsed expression ready for evaluation.
#[derive(Debug, Clone)]
#[must_use]
pub struct ParsedExpression {
    pub(crate) ast: ast::Expr,
    pub(crate) expr: String,
    #[allow(dead_code)] // preserves original untrimmed input for potential future use
    source: String,
    pub(crate) keyword_renames: HashMap<String, String>,
    pub(crate) accessed_symbols: HashSet<String>,
    pub(crate) called_functions: HashSet<String>,
    pub(crate) local_bindings: HashSet<String>,
}

impl ParsedExpression {
    /// The trimmed expression string.
    pub fn expression(&self) -> &str {
        &self.expr
    }

    /// Symbol names accessed by this expression (e.g. `Param.Name`).
    pub fn accessed_symbols(&self) -> &HashSet<String> {
        &self.accessed_symbols
    }

    /// Function names called by this expression (e.g. `len`, `upper`).
    pub fn called_functions(&self) -> &HashSet<String> {
        &self.called_functions
    }

    /// Loop variable names bound by list comprehensions in this expression.
    pub fn local_bindings(&self) -> &HashSet<String> {
        &self.local_bindings
    }
}

use std::collections::HashSet;

/// Python keywords that may appear as attribute names in OpenJD expressions.
const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// Characters a placeholder may start with, and characters it may continue
/// with: ASCII only, so a placeholder has the keyword's byte length.
const PLACEHOLDER_START: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_";
const PLACEHOLDER_CONTINUE: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_";

/// Choose a placeholder for `keyword`: an ASCII identifier of the same byte
/// length that is not a Python keyword and not in `used`. Returns `None` only
/// when every such identifier is taken.
///
/// The first choice replaces the keyword's first character, trying `a` to
/// `z`: `if` becomes `af`, `def` becomes `aef`, and `is` becomes `bs` (`as`
/// is a keyword). When all 26 are taken, every identifier of that length is
/// tried in order. Each candidate costs one set lookup, and at most
/// `used.len()` of them are taken and `PYTHON_KEYWORDS.len()` are keywords,
/// so the wider search stops within one more candidate than that. Running out needs
/// every two-character identifier (about 3,300) in one expression, so only
/// the two-letter keywords can ever reach it.
fn make_replacement(keyword: &str, used: &HashSet<String>) -> Option<String> {
    let free = |candidate: &str| !used.contains(candidate) && !PYTHON_KEYWORDS.contains(&candidate);
    let tail = &keyword[1..];
    if let Some(first) = (b'a'..=b'z')
        .map(|c| format!("{}{tail}", c as char))
        .find(|candidate| free(candidate))
    {
        return Some(first);
    }
    // Every identifier of this length, as an odometer over the digits of
    // `index`: position 0 counts through PLACEHOLDER_START, the rest through
    // PLACEHOLDER_CONTINUE.
    let len = keyword.len();
    let mut index = vec![0usize; len];
    loop {
        let candidate: String = index
            .iter()
            .enumerate()
            .map(|(pos, &i)| {
                let alphabet = if pos == 0 {
                    PLACEHOLDER_START
                } else {
                    PLACEHOLDER_CONTINUE
                };
                alphabet[i] as char
            })
            .collect();
        if free(&candidate) {
            return Some(candidate);
        }
        // Advance the last position, carrying into earlier ones.
        let mut pos = len;
        loop {
            if pos == 0 {
                return None;
            }
            pos -= 1;
            let base = if pos == 0 {
                PLACEHOLDER_START.len()
            } else {
                PLACEHOLDER_CONTINUE.len()
            };
            index[pos] += 1;
            if index[pos] < base {
                break;
            }
            index[pos] = 0;
        }
    }
}

/// Rename every contextual keyword in `source` — a Python keyword used as
/// an attribute name, as in `Param.if` — to a same-length placeholder
/// identifier, recording each mapping in `renames`, and return the renamed
/// text. Same-length placeholders keep every offset in the text unchanged.
///
/// The text is tokenized once with the parser's own lexer, in the same
/// `mode` the parser will use. A keyword token is renamed when it is exactly
/// a Python keyword and directly follows a `.` token, with nothing between
/// them. The lexer marks string literals, so keyword-like text inside a
/// literal (`'a.class'`) is never rewritten. This is one linear pass; the
/// earlier approach re-parsed the whole expression once per keyword, which
/// was quadratic (64 KB of `a.if.if...` took 89 s, #489).
///
/// The evaluator maps a placeholder back wherever it appears as a name, so a
/// placeholder must differ from every name in the parsed expression. The
/// same pass therefore collects each identifier and keyword token as the
/// parser will see it: the parser NFKC-normalizes non-ASCII identifiers, so
/// fullwidth `ｂｓ` and the ligature `ﬀ` are the names `bs` and `ff`. The
/// raw text alone doesn't show those. Placeholders are chosen against that
/// set, and each one joins it, so different keywords get different
/// placeholders. Repeated accesses (`A.class + B.class`) share one entry.
///
/// Fails only when no identifier of a keyword's length is free (see
/// [`make_replacement`]).
fn rename_contextual_keywords(
    source: &str,
    mode: ruff_python_parser::Mode,
    renames: &mut HashMap<String, String>,
) -> Result<String, ExpressionError> {
    use ruff_python_ast::token::TokenKind;
    use unicode_normalization::UnicodeNormalization;

    // Collect the ranges first: the lexer borrows `source`.
    let mut keyword_ranges = Vec::new();
    let mut name_tokens = Vec::new();
    let mut lexer = ruff_python_parser::lexer::lex(source, mode);
    let mut prev_dot_end = None;
    loop {
        let kind = lexer.next_token();
        if kind == TokenKind::EndOfFile {
            break;
        }
        let range = lexer.current_range();
        if kind == TokenKind::Identifier || kind.is_keyword() {
            let non_ascii = lexer.current_flags().is_non_ascii_identifier();
            name_tokens.push((range, non_ascii));
        }
        if kind.is_keyword() && prev_dot_end == Some(range.start()) {
            let token = &source[range];
            if PYTHON_KEYWORDS.contains(&token) {
                keyword_ranges.push(range);
            }
        }
        prev_dot_end = (kind == TokenKind::Dot).then(|| range.end());
    }
    if keyword_ranges.is_empty() {
        return Ok(source.to_string());
    }

    let mut used: HashSet<String> = name_tokens
        .into_iter()
        .map(|(range, non_ascii)| {
            let text = &source[range];
            if non_ascii {
                // Same crate and normalization as ruff_python_parser, so the two
                // can't disagree.
                text.nfkc().collect()
            } else {
                text.to_string()
            }
        })
        .collect();
    let mut renamed = source.to_string();
    for range in keyword_ranges {
        let token = &source[range];
        let existing = renames
            .iter()
            .find(|(_, original)| original.as_str() == token)
            .map(|(placeholder, _)| placeholder.clone());
        let replacement = match existing {
            Some(placeholder) => placeholder,
            None => {
                let placeholder = make_replacement(token, &used).ok_or_else(|| {
                    ExpressionError::new(format!(
                        "Cannot parse the attribute '{token}': the expression uses nearly \
                         every {}-character name, so the keyword can't be renamed for parsing",
                        token.len()
                    ))
                    .with_span(
                        source,
                        range.start().to_usize(),
                        range.end().to_usize(),
                    )
                })?;
                used.insert(placeholder.clone());
                renames.insert(placeholder.clone(), token.to_string());
                placeholder
            }
        };
        debug_assert_eq!(replacement.len(), token.len());
        renamed.replace_range(
            range.start().to_usize()..range.end().to_usize(),
            &replacement,
        );
    }
    Ok(renamed)
}

/// Parse a Python expression, handling contextual keywords (Python keywords
/// used as attribute names after '.').
///
/// Like the Python implementation, keywords after `.` are renamed to
/// same-length identifiers before parsing (preserving every offset), and the
/// renames are recorded so the evaluator can map back.
impl ParsedExpression {
    /// Parse an expression using the "latest" profile
    /// ([`ExprProfile::latest`]): the current revision with *every* known
    /// extension enabled.
    ///
    /// **This constructor is intentionally unstable across crate
    /// versions.** The set of accepted syntax, functions, and types
    /// grows as new extensions and revisions land. Use it for ad-hoc
    /// parsing, prototyping, or when the source of the expression is
    /// known to target the newest capabilities.
    ///
    /// For stability across crate versions, build a profile with an
    /// explicit revision and extension set and use
    /// [`with_profile`](Self::with_profile).
    pub fn new(expr: &str) -> Result<ParsedExpression, ExpressionError> {
        Self::with_profile(expr, &ExprProfile::latest())
    }

    /// Parse an expression under a caller-supplied profile.
    ///
    /// The profile governs which syntax features the parser accepts
    /// (determined by its revision and enabled extensions) and — once
    /// expression-level extensions exist — which functions and types
    /// are in scope. An expression that parses successfully under one
    /// profile may fail to parse under another; conversely, a template
    /// that pinned a specific revision at decode time will continue to
    /// parse identically across crate upgrades if it is re-parsed
    /// against the same profile.
    ///
    /// # Examples
    ///
    /// ```
    /// use openjd_expr::{ExprProfile, ParsedExpression};
    ///
    /// // Stable: this call will parse the same expression the same way
    /// // regardless of future crate versions.
    /// let profile = ExprProfile::current();
    /// let parsed = ParsedExpression::with_profile("1 + 2", &profile)
    ///     .expect("parses");
    /// # let _ = parsed;
    /// ```
    pub fn with_profile(
        expr: &str,
        profile: &ExprProfile,
    ) -> Result<ParsedExpression, ExpressionError> {
        let expr_str = expr.trim();
        if expr_str.is_empty() {
            return Err(ExpressionError::new("Empty expression"));
        }

        // Hard cap on parser input length. A recursive-descent parser can
        // recurse at most once per input character, so the cap bounds the
        // stack the parser (growing its own with `stacker`) and the worker
        // thread need, and the parser's work. Inputs exceeding this size are
        // rejected without invoking the parser at all. On wasm32 the cap is
        // much lower, because it is what bounds the engine's call stack (see
        // `MAX_PARSE_INPUT_LEN`).
        if expr_str.len() > MAX_PARSE_INPUT_LEN {
            return Err(ExpressionError::new(format!(
                "Expression source length ({} bytes) exceeds maximum allowed ({} bytes{})",
                expr_str.len(),
                MAX_PARSE_INPUT_LEN,
                if cfg!(target_arch = "wasm32") {
                    " in WebAssembly builds"
                } else {
                    ""
                }
            )));
        }

        // Short-input fast path: a recursive-descent parser cannot recurse
        // more times than there are input characters to consume, and the
        // ruff parser's empirical overflow threshold on Rust's default
        // 2 MB thread stack is well above `FAST_PATH_INPUT_LEN`. Any
        // source at or below that length is safe to parse on the current
        // thread regardless of shape. The structural depth walker still
        // catches excessive AST depth that might arise from the parser's
        // own node-building patterns.
        //
        // wasm32 can't spawn threads, so every input parses on the current
        // thread there. The wasm32 `MAX_PARSE_INPUT_LEN` keeps that safe.
        if expr_str.len() <= FAST_PATH_INPUT_LEN || cfg!(target_arch = "wasm32") {
            return parse_inner(expr, expr_str, profile);
        }

        // Longer inputs could drive the parser's recursive descent past
        // the thread's default stack (Rust cannot recover from stack
        // overflow — it aborts the process). Run the parse + structural
        // validation + symbol collection on a dedicated thread with an
        // enlarged stack. The depth walker still rejects inputs whose AST
        // exceeds `MAX_EXPRESSION_DEPTH`, so this thread allocation is
        // purely about surviving long enough to apply that check.
        let expr_owned = expr.to_string();
        let profile_owned = profile.clone();
        let handle = std::thread::Builder::new()
            .name("openjd-expr-parse".into())
            .stack_size(PARSER_THREAD_STACK_SIZE)
            .spawn(move || {
                let expr_str = expr_owned.trim();
                parse_inner(&expr_owned, expr_str, &profile_owned)
            })
            .map_err(|e| ExpressionError::new(format!("Failed to spawn parser thread: {e}")))?;
        match handle.join() {
            Ok(result) => result,
            Err(_) => Err(ExpressionError::new(
                "Parser thread panicked while parsing expression",
            )),
        }
    }

    /// Evaluate this parsed expression against a single symbol table.
    ///
    /// Convenience shortcut that returns just the value. See
    /// [`evaluate_with_metrics`](Self::evaluate_with_metrics) to also
    /// observe resource usage.
    pub fn evaluate(
        &self,
        values: &crate::symbol_table::SymbolTable,
    ) -> Result<crate::value::ExprValue, crate::error::ExpressionError> {
        EvalBuilder::new(self).evaluate(&[values])
    }

    /// Evaluate this parsed expression and return the value alongside
    /// resource-usage metrics.
    ///
    /// Convenience shortcut equivalent to
    /// `parsed.with_*(default).evaluate_with_metrics(&symtabs)` — call this
    /// when you don't need any `with_*` configuration.
    pub fn evaluate_with_metrics(
        &self,
        symtabs: &[&crate::symbol_table::SymbolTable],
    ) -> Result<crate::eval::EvalResult, crate::error::ExpressionError> {
        EvalBuilder::new(self).evaluate_with_metrics(symtabs)
    }

    /// Start a configured evaluation using the [`EvalBuilder`].
    pub fn with_library<'a>(
        &'a self,
        library: &'a crate::function_library::FunctionLibrary,
    ) -> EvalBuilder<'a> {
        EvalBuilder::new(self).with_library(library)
    }

    /// Start a configured evaluation with a memory limit.
    pub fn with_memory_limit(&self, limit: usize) -> EvalBuilder<'_> {
        EvalBuilder::new(self).with_memory_limit(limit)
    }

    /// Start a configured evaluation with an operation limit.
    pub fn with_operation_limit(&self, limit: usize) -> EvalBuilder<'_> {
        EvalBuilder::new(self).with_operation_limit(limit)
    }

    /// Start a configured evaluation with an explicit path format.
    pub fn with_path_format(&self, format: crate::path_mapping::PathFormat) -> EvalBuilder<'_> {
        EvalBuilder::new(self).with_path_format(format)
    }

    /// Start a configured evaluation with a target type for coercion.
    pub fn with_target_type<'a>(
        &'a self,
        target_type: &'a crate::types::ExprType,
    ) -> EvalBuilder<'a> {
        EvalBuilder::new(self).with_target_type(target_type)
    }

    /// Create an Evaluator pre-configured with this expression's internal
    /// state (keyword renames, source context).
    ///
    /// Private: called only by [`EvalBuilder::build_evaluator`].
    /// The public API routes through `with_*(...).evaluate(&symtabs)` on
    /// `ParsedExpression` / `EvalBuilder`.
    fn evaluator<'a>(
        &'a self,
        symtabs: &'a [&'a crate::symbol_table::SymbolTable],
    ) -> crate::eval::Evaluator<'a> {
        crate::eval::Evaluator::new(symtabs)
            .with_keyword_renames(&self.keyword_renames)
            .with_expr_source(&self.expr)
    }

    /// If this expression is a simple dotted name (e.g. `Param.Name`),
    /// return it as a string. Returns `None` for anything more complex
    /// (arithmetic, function calls, subscripts, etc.).
    ///
    /// This reads the AST, which keeps no parentheses or comments, so
    /// `(Param.Name)` also returns `Some("Param.Name")`. To check that an
    /// interpolation is written as a bare reference, as a template without
    /// the EXPR extension requires, use
    /// [`FormatString::has_complex_expressions`](crate::FormatString::has_complex_expressions).
    pub fn as_name_lookup(&self) -> Option<&str> {
        if self.called_functions.is_empty()
            && self.local_bindings.is_empty()
            && self.accessed_symbols.len() == 1
        {
            // Verify the AST is actually just an attribute chain / bare name
            if build_symbol_name(&self.ast, &self.keyword_renames).is_some() {
                return self.accessed_symbols.iter().next().map(|s| s.as_str());
            }
        }
        None
    }
}

/// A builder bound to a [`ParsedExpression`] that defers choosing symbol
/// tables until [`evaluate`](Self::evaluate) is called.
///
/// Obtained from `parsed.with_*(...)` on a [`ParsedExpression`]. Every
/// `with_*` method is chainable. The terminal `evaluate(&symtabs)` and
/// `evaluate_with_metrics(&symtabs)` methods build an internal evaluator
/// from the captured configuration and run it.
///
/// ```
/// use openjd_expr::{ExprValue, ParsedExpression, PathFormat, SymbolTable};
///
/// let parsed = ParsedExpression::new("Param.Frame * 2").unwrap();
/// let mut st = SymbolTable::new();
/// st.set("Param.Frame", 5).unwrap();
///
/// let value = parsed
///     .with_path_format(PathFormat::Posix)
///     .with_memory_limit(50_000_000)
///     .evaluate(&[&st])
///     .unwrap();
/// assert_eq!(value, ExprValue::Int(10));
/// ```
#[must_use]
pub struct EvalBuilder<'a> {
    parsed: &'a ParsedExpression,
    library: Option<&'a crate::function_library::FunctionLibrary>,
    memory_limit: Option<usize>,
    operation_limit: Option<usize>,
    path_format: Option<crate::path_mapping::PathFormat>,
    target_type: Option<&'a crate::types::ExprType>,
}

impl<'a> EvalBuilder<'a> {
    fn new(parsed: &'a ParsedExpression) -> Self {
        Self {
            parsed,
            library: None,
            memory_limit: None,
            operation_limit: None,
            path_format: None,
            target_type: None,
        }
    }

    /// Use the given function library instead of the default one.
    pub fn with_library(mut self, library: &'a crate::function_library::FunctionLibrary) -> Self {
        self.library = Some(library);
        self
    }

    /// Cap evaluation memory (bytes). Default: [`DEFAULT_MEMORY_LIMIT`](crate::DEFAULT_MEMORY_LIMIT).
    pub fn with_memory_limit(mut self, limit: usize) -> Self {
        self.memory_limit = Some(limit);
        self
    }

    /// Cap evaluation operations. Default: [`DEFAULT_OPERATION_LIMIT`](crate::DEFAULT_OPERATION_LIMIT).
    pub fn with_operation_limit(mut self, limit: usize) -> Self {
        self.operation_limit = Some(limit);
        self
    }

    /// Normalize path values according to `format`. Default: host-native.
    pub fn with_path_format(mut self, format: crate::path_mapping::PathFormat) -> Self {
        self.path_format = Some(format);
        self
    }

    /// Coerce the final value toward `target_type`. Default: no coercion.
    pub fn with_target_type(mut self, target_type: &'a crate::types::ExprType) -> Self {
        self.target_type = Some(target_type);
        self
    }

    /// Build the configured evaluator against the supplied symbol tables.
    ///
    /// Private helper shared by `evaluate` and `evaluate_with_metrics`.
    fn build_evaluator(
        &self,
        symtabs: &'a [&'a crate::symbol_table::SymbolTable],
    ) -> crate::eval::Evaluator<'a> {
        let mut ev = self.parsed.evaluator(symtabs);
        if let Some(lib) = self.library {
            ev = ev.with_library(lib);
        }
        if let Some(limit) = self.memory_limit {
            ev = ev.with_memory_limit(limit);
        }
        if let Some(limit) = self.operation_limit {
            ev = ev.with_operation_limit(limit);
        }
        if let Some(fmt) = self.path_format {
            ev = ev.with_path_format(fmt);
        }
        if let Some(tt) = self.target_type {
            ev = ev.with_target_type(tt);
        }
        ev
    }

    /// Evaluate against the supplied symbol tables and return the resulting value.
    pub fn evaluate(
        self,
        symtabs: &'a [&'a crate::symbol_table::SymbolTable],
    ) -> Result<crate::value::ExprValue, crate::error::ExpressionError> {
        let mut ev = self.build_evaluator(symtabs);
        ev.evaluate(&self.parsed.ast)
    }

    /// Evaluate and return the value alongside resource-usage metrics.
    pub fn evaluate_with_metrics(
        self,
        symtabs: &'a [&'a crate::symbol_table::SymbolTable],
    ) -> Result<crate::eval::EvalResult, crate::error::ExpressionError> {
        let mut ev = self.build_evaluator(symtabs);
        let value = ev.evaluate(&self.parsed.ast)?;
        Ok(crate::eval::EvalResult {
            value,
            peak_memory: ev.peak_memory(),
            operation_count: ev.operation_count(),
        })
    }
}

/// Build a dotted symbol name from an attribute chain, resolving keyword renames.
fn build_symbol_name(expr: &ast::Expr, renames: &HashMap<String, String>) -> Option<String> {
    match expr {
        ast::Expr::Name(n) => {
            let name = n.id.as_str();
            Some(
                renames
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| name.to_string()),
            )
        }
        ast::Expr::Attribute(a) => {
            let base = build_symbol_name(&a.value, renames)?;
            let attr = a.attr.as_str();
            let attr_resolved = renames
                .get(attr)
                .cloned()
                .unwrap_or_else(|| attr.to_string());
            Some(format!("{base}.{attr_resolved}"))
        }
        _ => None,
    }
}

/// Maximum permitted AST nesting depth.
///
/// Applied during structural validation (parse phase) and during evaluation
/// to prevent stack exhaustion on pathological inputs such as
/// `((((...1...))))` or long left-associative binop chains like
/// `1+1+...+1` that produce a deep AST even when the source is short.
///
/// A limit of 64 is well above any legitimate template expression: the
/// spec already caps list nesting at 2 and list comprehensions at a
/// single generator, and real-world expressions rarely exceed ~10
/// levels of nesting. Exceeding this limit raises
/// [`ExpressionErrorKind::ExpressionTooDeep`](crate::ExpressionErrorKind::ExpressionTooDeep).
///
/// See `specs/expr/parser.md` (Depth limit) and `specs/expr/evaluator.md`
/// (Depth limit) for the rationale.
pub const MAX_EXPRESSION_DEPTH: usize = 64;

/// Input-length threshold below which [`ParsedExpression::new`] parses on
/// the current thread instead of spawning a worker thread. On wasm32, which
/// can't spawn threads, every input parses on the current thread.
///
/// A recursive-descent parser cannot recurse more times than there are
/// input characters to consume, and the ruff parser's empirical overflow
/// threshold on the default 2 MB Rust thread stack is well above this
/// value in release builds (≥ 500 frames observed). 200 characters
/// leaves a comfortable safety margin in both release and debug profiles
/// while keeping the vast majority of real template expressions — which
/// are typically well under 100 characters — on the fast path.
///
/// This is deliberately separate from [`MAX_EXPRESSION_DEPTH`]: the depth
/// limit is a semantic abuse ceiling on AST nesting, while this threshold
/// is a pragmatic tuning knob for parser stack-safety on the caller's
/// thread.
const FAST_PATH_INPUT_LEN: usize = 200;

/// Maximum permitted source length (in bytes) for a single
/// [`ParsedExpression`]. An absolute cap independent of any AST-shape
/// analysis: the parser's recursive descent can recurse at most once per
/// input byte, so bounding input length bounds its worst-case stack use.
/// It also bounds the parser's work: parse time is roughly linear in input
/// length, except for unclosed nested f-strings, which are quadratic (about
/// 0.5 s at this cap in a release build). See
/// `tests/integration/test_parser_work_bound.rs`.
///
/// Realistic template expressions are well under 1 KB; 64 KB is two
/// orders of magnitude above that.
///
/// On wasm32 the cap is 512 bytes. wasm32 can't spawn the parser thread, so
/// the parser runs on the caller's stack, and the parser's `stacker` feature
/// can't help there: it moves only the shadow stack in linear memory, while
/// each recursion level also takes a frame on the WebAssembly engine's own
/// call stack, which nothing can grow. Overflowing that stack throws a JS
/// `RangeError` out of the middle of the parse, which leaves the module's
/// state inconsistent. Measured in Node.js 24 in a release build, the
/// costliest 512-byte inputs (unclosed `{` or `(`) need about 600 KB of
/// engine stack once the module is warmed up, which fits V8's default
/// 984 KB with about 1.6 times to spare. See `specs/expr/parser.md` (Depth
/// Limit, "wasm32").
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_PARSE_INPUT_LEN: usize = 64 * 1024;
/// Maximum permitted source length (in bytes) for a single
/// [`ParsedExpression`]: 512 bytes in a wasm32 build, where the parser runs
/// on the caller's stack and the WebAssembly engine's call stack, which
/// can't be grown, bounds how deep it can recurse. Other targets allow
/// 64 KB. See `specs/expr/parser.md` (Depth Limit).
#[cfg(target_arch = "wasm32")]
pub const MAX_PARSE_INPUT_LEN: usize = 512;

/// Stack size for the parser thread used when the source string is longer
/// than [`FAST_PATH_INPUT_LEN`]. On its own, 32 MB does not cover every
/// input up to [`MAX_PARSE_INPUT_LEN`]: the parser recurses once per nested
/// bracket or prefix operator, and 64 KB of `-` overflows it even in a
/// release build. The parser's `stacker` feature (enabled in `Cargo.toml`)
/// grows the stack on the heap past that point. The 32 MB also covers this
/// crate's own AST walkers. The allocation is a one-time reservation per
/// parse and is reclaimed when the thread ends.
const PARSER_THREAD_STACK_SIZE: usize = 32 * 1024 * 1024;

/// The actual parse: renames contextual keywords, runs the ruff parser, and
/// wires up the resulting AST into a `ParsedExpression`. Factored out of
/// [`ParsedExpression::new`] so it can be invoked either on the current
/// thread (short inputs) or on a stack-enlarged worker thread (long inputs),
/// without duplicating the body.
///
/// Every step is linear in the source length: one lexer pass for the
/// keyword renames, one parse, and AST walks bounded by
/// [`MAX_EXPRESSION_DEPTH`]. In particular nothing re-parses the source per
/// keyword or per error, which made `a.if.if...` quadratic (#489).
fn parse_inner(
    raw: &str,
    expr_str: &str,
    profile: &ExprProfile,
) -> Result<ParsedExpression, ExpressionError> {
    // A multi-line expression is parsed as if it were inside parentheses,
    // which gives it Python's implicit line continuation. The parser's
    // parenthesized mode does this without adding a `(` to the text, so
    // every offset it reports, in AST ranges and errors alike, is an offset
    // into `expr_str` itself.
    let mode = if expr_str.contains('\n') {
        ruff_python_parser::Mode::ParenthesizedExpression
    } else {
        ruff_python_parser::Mode::Expression
    };

    let mut keyword_renames: HashMap<String, String> = HashMap::new();
    let source = rename_contextual_keywords(expr_str, mode, &mut keyword_renames)?;

    let parsed = match mode {
        ruff_python_parser::Mode::ParenthesizedExpression => {
            ruff_python_parser::parse_parenthesized_expression_range(
                &source,
                ruff_text_size::TextRange::up_to(ruff_text_size::TextSize::of(source.as_str())),
            )
        }
        _ => ruff_python_parser::parse_expression(&source),
    };
    let mut expr_node = match parsed {
        Ok(parsed) => parsed.into_expr(),
        Err(e) => return Err(syntax_error(&e, expr_str)),
    };

    // Structural validation (matches Python implementation)
    validate_structure(&expr_node, expr_str, profile)?;
    // Only a CR needs this pass, so skip the AST walk without one. It runs
    // after `validate_structure`, which bounds the AST's depth.
    // The keyword renames don't touch string literals, so the text as
    // written serves for both the literals and any caret.
    if expr_str.contains('\r') {
        normalize_string_line_breaks(&mut expr_node, expr_str)?;
    }
    let mut accessed_symbols = HashSet::new();
    let mut called_functions = HashSet::new();
    let mut local_bindings = HashSet::new();
    collect_symbols(
        &expr_node,
        &keyword_renames,
        &mut accessed_symbols,
        &mut called_functions,
        &mut local_bindings,
    );
    // Check for nested comprehension variable shadowing
    check_comprehension_shadowing(&expr_node, &HashSet::new(), expr_str)?;
    Ok(ParsedExpression {
        ast: expr_node,
        source: raw.to_string(),
        expr: expr_str.to_string(),
        keyword_renames,
        accessed_symbols,
        called_functions,
        local_bindings,
    })
}

/// Convert a ruff parse error into an [`ExpressionError`] with a caret into
/// `source`. Pass the expression text as written, not the keyword-renamed
/// text the parser saw: the renames keep every offset unchanged, and the
/// author should see `Param.if`, not its placeholder.
fn syntax_error(e: &ruff_python_parser::ParseError, source: &str) -> ExpressionError {
    let msg = format!(
        "Syntax error: {}",
        syntax_error_message(&e.error, e.location, source)
    );
    let start = e.location.start().to_usize().min(source.len());
    let end = e.location.end().to_usize().min(source.len());
    // A zero-width range (such as end of input) has nothing to underline, so
    // underline the line it is on: the whole expression when it is one line,
    // and otherwise the line where the error is (for end of input, the last
    // line), since the caret display shows only the line its span starts on.
    let (col, end_col) = if start == end {
        let line_start = source[..start].rfind('\n').map_or(0, |i| i + 1);
        let line_end = source[start..]
            .find('\n')
            .map_or(source.len(), |i| start + i);
        (line_start, line_end)
    } else {
        (start, end)
    };
    ExpressionError::new(msg).with_span(source, col, end_col.max(col + 1))
}

/// The text of a ruff parse error, with two repairs where ruff's text means
/// nothing to a template author, each worded as CPython words it:
/// - an unrecognized character that doesn't print (a non-breaking space, a
///   control character) is named by code point instead of printed;
/// - for a `0x`, `0o` or `0b` prefix with no digits, ruff's lexer reports
///   the `Debug` form of Rust's `ParseIntError` (`ParseIntError { kind:
///   Empty }`); the literal is named instead.
fn syntax_error_message(
    error: &ruff_python_parser::ParseErrorType,
    location: ruff_text_size::TextRange,
    source: &str,
) -> String {
    use ruff_python_parser::{LexicalErrorType, ParseErrorType};
    if let ParseErrorType::Lexical(LexicalErrorType::UnrecognizedToken { tok }) = error {
        // ruff prints the character itself, which is invisible for a
        // non-breaking space or a control character. Name it, as CPython
        // does, using CPython's own definition of printable.
        if crate::py_escape::is_non_printable(*tok) {
            return format!("invalid non-printable character U+{:04X}", u32::from(*tok));
        }
    }
    if let ParseErrorType::Lexical(LexicalErrorType::OtherError(text)) = error {
        if text.starts_with("ParseIntError") {
            let radix = source
                .get(location.start().to_usize()..)
                .and_then(|t| t.as_bytes().get(1))
                .map(u8::to_ascii_lowercase);
            let kind = match radix {
                Some(b'x') => "hexadecimal",
                Some(b'o') => "octal",
                Some(b'b') => "binary",
                _ => "number",
            };
            return format!("invalid {kind} literal");
        }
    }
    error.to_string()
}

/// Reject a `\u` or `\U` escape whose value is a surrogate code point
/// (U+D800 to U+DFFF) in a non-raw string literal (Expression Language
/// §1.1.5). A string can't hold a surrogate, and ruff's lexer replaces one
/// with U+FFFD without saying so, where CPython keeps it. The parser has
/// already checked every escape's syntax, so this pass only finds where each
/// escape starts and reads the hex digits after `\u` and `\U`.
fn reject_surrogate_escapes(
    part: &ast::StringLiteral,
    source: &str,
) -> Result<(), ExpressionError> {
    if part.flags.prefix().is_raw() {
        return Ok(());
    }
    let start = part.content_range().start().to_usize();
    let end = part.content_range().end().to_usize();
    let Some(content) = source.get(start..end) else {
        return Ok(());
    };
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        let digits = match bytes.get(i + 1) {
            Some(b'u') => 4,
            Some(b'U') => 8,
            // Any other escape, including `\\`, is two bytes long as far as
            // finding the next escape goes: what follows its second byte
            // (octal or hex digits, `{name}`) never holds a backslash.
            _ => {
                i += 2;
                continue;
            }
        };
        let escape_end = i + 2 + digits;
        if let Some(value) = content
            .get(i + 2..escape_end)
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        {
            if (0xD800..=0xDFFF).contains(&value) {
                let escape = &content[i..escape_end];
                return Err(ExpressionError::new(format!(
                    "Syntax error: {escape} is a surrogate code point, which a string can't hold"
                ))
                .with_span(source, start + i, start + escape_end));
            }
        }
        i = escape_end;
    }
    Ok(())
}

/// Give every string literal the value CPython gives it when a CR LF or a
/// lone CR is written inside it (Expression Language §1.1.5): CPython reads
/// source with universal newlines, so each of those line breaks is one LF
/// before any escape is decoded. ruff's lexer keeps them as written. A CR
/// that an escape produces (`'\r'`, `'\x0d'`) isn't a line break in the
/// source, so it stays.
///
/// The source text isn't rewritten, so every offset the parser reported,
/// and every caret built from one, still points into the text as written.
/// Instead each literal part whose source holds a CR is decoded again, by
/// parsing that part alone with its line breaks made LF. That keeps ruff's
/// decoding of every escape, including a backslash before the line break,
/// which continues the line in a non-raw string and stays in a raw one.
fn normalize_string_line_breaks(expr: &mut ast::Expr, source: &str) -> Result<(), ExpressionError> {
    use ast::visitor::transformer::{walk_expr, Transformer};
    use std::cell::RefCell;

    struct Normalizer<'s> {
        source: &'s str,
        error: RefCell<Option<ExpressionError>>,
    }

    impl Normalizer<'_> {
        /// The part's value with its source line breaks read as LF, or
        /// `None` if its source has no CR.
        fn decode(&self, part: &ast::StringLiteral) -> Result<Option<Box<str>>, ExpressionError> {
            let start = part.range.start().to_usize();
            let end = part.range.end().to_usize();
            let Some(text) = self.source.get(start..end) else {
                return Ok(None);
            };
            if !text.contains('\r') {
                return Ok(None);
            }
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            // The part already lexed as a string literal, and making each
            // line break LF can't end it early or start an escape, so this
            // parse doesn't fail, and no test can reach the error below. It
            // stays as a guard: if the parse did fail, keeping the CR would
            // give a wrong value without saying so.
            match ruff_python_parser::parse_expression(&normalized).map(|p| p.into_expr()) {
                Ok(ast::Expr::StringLiteral(s)) if !s.value.is_implicit_concatenated() => {
                    Ok(Some(s.value.to_str().into()))
                }
                _ => Err(ExpressionError::new(
                    "Internal error: a string literal with a line break in it could not be decoded",
                )
                .with_span(self.source, start, end)),
            }
        }
    }

    impl Transformer for Normalizer<'_> {
        fn visit_expr(&self, expr: &mut ast::Expr) {
            if self.error.borrow().is_some() {
                return;
            }
            let ast::Expr::StringLiteral(s) = expr else {
                walk_expr(self, expr);
                return;
            };
            let mut parts: Vec<ast::StringLiteral> = s.value.iter().cloned().collect();
            let mut changed = false;
            for part in &mut parts {
                match self.decode(part) {
                    Ok(Some(value)) => {
                        part.value = value;
                        changed = true;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        *self.error.borrow_mut() = Some(e);
                        return;
                    }
                }
            }
            // Rebuild the value rather than edit its parts in place: an
            // implicitly concatenated value caches the joined string.
            if changed {
                s.value = if parts.len() == 1 {
                    ast::StringLiteralValue::single(parts.remove(0))
                } else {
                    ast::StringLiteralValue::concatenated(parts)
                };
            }
        }
    }

    let normalizer = Normalizer {
        source,
        error: RefCell::new(None),
    };
    normalizer.visit_expr(expr);
    match normalizer.error.into_inner() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Validate structural constraints on the AST that can't be caught by the parser.
fn validate_structure(
    node: &ast::Expr,
    source: &str,
    profile: &ExprProfile,
) -> Result<(), ExpressionError> {
    validate_structure_inner(node, source, 0, profile)
}

fn validate_structure_inner(
    node: &ast::Expr,
    source: &str,
    depth: usize,
    profile: &ExprProfile,
) -> Result<(), ExpressionError> {
    if depth > MAX_EXPRESSION_DEPTH {
        return Err(
            ExpressionError::expression_too_deep(depth, MAX_EXPRESSION_DEPTH)
                .with_node(source, node),
        );
    }
    fn err(msg: &str, source: &str, node: &ast::Expr) -> Result<(), ExpressionError> {
        Err(ExpressionError::new(msg).with_node(source, node))
    }
    match node {
        ast::Expr::ListComp(lc) => {
            if lc.generators.len() > 1 && !profile.allows_syntax(SyntaxFeature::MultipleForClauses)
            {
                return Err(ExpressionError::new(
                    "Multiple 'for' clauses in list comprehensions are not supported",
                )
                .with_span(source, 0, source.len()));
            }
            for gen in &lc.generators {
                if matches!(&gen.target, ast::Expr::Tuple(_))
                    && !profile.allows_syntax(SyntaxFeature::TupleUnpackingInComprehension)
                {
                    return Err(ExpressionError::new(
                        "Tuple unpacking in list comprehension is not supported",
                    )
                    .with_node(source, &gen.target));
                }
                // Any other target is not a loop variable, and is not walked.
                if !matches!(&gen.target, ast::Expr::Name(_) | ast::Expr::Tuple(_)) {
                    return Err(ExpressionError::new(
                        "The loop variable of a list comprehension must be a single name",
                    )
                    .with_node(source, &gen.target));
                }
                if gen.ifs.len() > 1 && !profile.allows_syntax(SyntaxFeature::MultipleIfClauses) {
                    return Err(ExpressionError::new(
                        "Multiple 'if' clauses in a list comprehension are not supported; combine with 'and'",
                    ).with_span(source, 0, source.len()));
                }
                if let ast::Expr::Name(n) = &gen.target {
                    let name = n.id.as_str();
                    if !name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
                        return Err(ExpressionError::new(format!(
                            "Loop variable '{}' must start with a lowercase letter or underscore",
                            name
                        ))
                        .with_node(source, &gen.target));
                    }
                }
            }
            validate_structure_inner(&lc.elt, source, depth + 1, profile)?;
            for gen in &lc.generators {
                validate_structure_inner(&gen.iter, source, depth + 1, profile)?;
                for if_clause in &gen.ifs {
                    validate_structure_inner(if_clause, source, depth + 1, profile)?;
                }
            }
        }
        ast::Expr::BinOp(b) => {
            if let OpSpec::Gated { feature, message } = OperatorTable::current().binop_spec(b.op) {
                if !profile.allows_syntax(feature) {
                    return err(message, source, node);
                }
            }
            validate_structure_inner(&b.left, source, depth + 1, profile)?;
            validate_structure_inner(&b.right, source, depth + 1, profile)?;
        }
        ast::Expr::UnaryOp(u) => {
            if let OpSpec::Gated { feature, message } = OperatorTable::current().unaryop_spec(u.op)
            {
                if !profile.allows_syntax(feature) {
                    return err(message, source, node);
                }
            }
            validate_structure_inner(&u.operand, source, depth + 1, profile)?;
        }
        ast::Expr::BoolOp(b) => {
            for v in &b.values {
                validate_structure_inner(v, source, depth + 1, profile)?;
            }
        }
        ast::Expr::Compare(c) => {
            for op in &c.ops {
                if let CmpOpSpec::Gated { feature, message } =
                    OperatorTable::current().cmpop_spec(*op)
                {
                    if !profile.allows_syntax(feature) {
                        return err(message, source, node);
                    }
                }
            }
            // Chained comparisons (1<2<3<...) also grow without bound via the
            // operator list; treat each comparison link as +1 depth to catch
            // `1<2<3<...<N` patterns that would otherwise be O(N) wide but
            // shallow in terms of recursion. `ops.len()` is the number of
            // operands after the first (`operands.len() == ops.len() + 1`).
            if c.ops.len() > MAX_EXPRESSION_DEPTH {
                return Err(ExpressionError::expression_too_deep(
                    c.ops.len(),
                    MAX_EXPRESSION_DEPTH,
                )
                .with_node(source, node));
            }
            for operand in &c.operands {
                validate_structure_inner(operand, source, depth + 1, profile)?;
            }
        }
        ast::Expr::If(i) => {
            validate_structure_inner(&i.test, source, depth + 1, profile)?;
            validate_structure_inner(&i.body, source, depth + 1, profile)?;
            validate_structure_inner(&i.orelse, source, depth + 1, profile)?;
        }
        ast::Expr::Call(c) => {
            validate_structure_inner(&c.func, source, depth + 1, profile)?;
            for arg in &c.arguments.args {
                validate_structure_inner(arg, source, depth + 1, profile)?;
            }
            if !c.arguments.keywords.is_empty()
                && !profile.allows_syntax(SyntaxFeature::KeywordArguments)
            {
                return err("Keyword arguments are not supported", source, node);
            }
        }
        ast::Expr::List(l) => {
            for elt in &l.elts {
                validate_structure_inner(elt, source, depth + 1, profile)?;
            }
        }
        ast::Expr::Subscript(s) => {
            validate_structure_inner(&s.value, source, depth + 1, profile)?;
            validate_structure_inner(&s.slice, source, depth + 1, profile)?;
        }
        // The evaluator evaluates slice bounds straight from the subscript,
        // so a bound sits at the slice's own depth, not one level below it.
        ast::Expr::Slice(sl) => {
            for bound in [&sl.lower, &sl.upper, &sl.step].into_iter().flatten() {
                validate_structure_inner(bound, source, depth, profile)?;
            }
        }
        ast::Expr::Attribute(a) => {
            validate_structure_inner(&a.value, source, depth + 1, profile)?;
        }
        ast::Expr::StringLiteral(s) => {
            for part in &s.value {
                reject_surrogate_escapes(part, source)?;
                if matches!(
                    part.flags.prefix(),
                    ruff_python_ast::str_prefix::StringLiteralPrefix::Unicode
                ) && !profile.allows_syntax(SyntaxFeature::UnicodeStringPrefix)
                {
                    return Err(ExpressionError::new(
                        "Unicode string prefix u'...' is not supported. Use '...' or \"...\" instead."
                    ).with_node(source, &ast::Expr::StringLiteral(s.clone())));
                }
            }
        }
        ast::Expr::BytesLiteral(b) if !profile.allows_syntax(SyntaxFeature::BytesLiteral) => {
            return Err(ExpressionError::new(
                "Byte strings (b'...') are not supported. Use '...' or \"...\" instead.",
            )
            .with_node(source, &ast::Expr::BytesLiteral(b.clone())));
        }
        // Unsupported expression types
        ast::Expr::Named(_) if !profile.allows_syntax(SyntaxFeature::Walrus) => {
            return err("Walrus operator (:=) is not supported", source, node)
        }
        ast::Expr::Lambda(_) if !profile.allows_syntax(SyntaxFeature::Lambda) => {
            return err("Lambda expressions are not supported", source, node)
        }
        ast::Expr::Tuple(_) if !profile.allows_syntax(SyntaxFeature::TupleLiteral) => {
            return err(
                "Tuple literals are not supported; use a list instead",
                source,
                node,
            )
        }
        ast::Expr::Dict(_) if !profile.allows_syntax(SyntaxFeature::DictLiteral) => {
            return err("Dict literals are not supported", source, node)
        }
        ast::Expr::Set(_) if !profile.allows_syntax(SyntaxFeature::SetLiteral) => {
            return err("Set literals are not supported", source, node)
        }
        ast::Expr::DictComp(_) if !profile.allows_syntax(SyntaxFeature::DictComprehension) => {
            return err(
                "Dict comprehensions are not supported; only list comprehensions are allowed",
                source,
                node,
            )
        }
        ast::Expr::SetComp(_) if !profile.allows_syntax(SyntaxFeature::SetComprehension) => {
            return err(
                "Set comprehensions are not supported; only list comprehensions are allowed",
                source,
                node,
            )
        }
        ast::Expr::Generator(_) if !profile.allows_syntax(SyntaxFeature::GeneratorExpression) => {
            return err(
                "Generator expressions are not supported; use a list comprehension",
                source,
                node,
            )
        }
        ast::Expr::FString(_) if !profile.allows_syntax(SyntaxFeature::FString) => {
            return err(
                "f-strings are not supported; use string concatenation",
                source,
                node,
            )
        }
        ast::Expr::TString(_) if !profile.allows_syntax(SyntaxFeature::TString) => {
            return err(
                "t-strings are not supported; use string concatenation",
                source,
                node,
            )
        }
        ast::Expr::EllipsisLiteral(_) if !profile.allows_syntax(SyntaxFeature::Ellipsis) => {
            return err("Ellipsis (...) is not supported", source, node)
        }
        ast::Expr::Starred(_) if !profile.allows_syntax(SyntaxFeature::Starred) => {
            return err("Star expressions are not supported", source, node)
        }
        ast::Expr::Await(_) if !profile.allows_syntax(SyntaxFeature::Await) => {
            return err("Await expressions are not supported", source, node)
        }
        ast::Expr::Yield(_) | ast::Expr::YieldFrom(_)
            if !profile.allows_syntax(SyntaxFeature::Yield) =>
        {
            return err("Yield expressions are not supported", source, node)
        }
        ast::Expr::NumberLiteral(n)
            if matches!(n.value, ast::Number::Complex { .. })
                && !profile.allows_syntax(SyntaxFeature::ComplexLiteral) =>
        {
            return err("Complex numbers are not supported", source, node)
        }
        // Leaves with nothing to check.
        ast::Expr::NumberLiteral(_)
        | ast::Expr::BooleanLiteral(_)
        | ast::Expr::NoneLiteral(_)
        | ast::Expr::Name(_) => {}
        // Syntax the profile allows. No wildcard arm, so that a new AST node is
        // a compile error here rather than syntax that parses unchecked.
        ast::Expr::BytesLiteral(_)
        | ast::Expr::Named(_)
        | ast::Expr::Lambda(_)
        | ast::Expr::Tuple(_)
        | ast::Expr::Dict(_)
        | ast::Expr::Set(_)
        | ast::Expr::DictComp(_)
        | ast::Expr::SetComp(_)
        | ast::Expr::Generator(_)
        | ast::Expr::FString(_)
        | ast::Expr::TString(_)
        | ast::Expr::EllipsisLiteral(_)
        | ast::Expr::Starred(_)
        | ast::Expr::Await(_)
        | ast::Expr::Yield(_)
        | ast::Expr::YieldFrom(_) => {}
        // `parse_inner` never uses the parser's IPython mode, the only source of
        // this node.
        ast::Expr::IpyEscapeCommand(_) => {
            return err("IPython escapes are not supported", source, node)
        }
    }
    Ok(())
}

/// Check that nested comprehensions don't shadow outer comprehension variables.
fn check_comprehension_shadowing(
    node: &ast::Expr,
    outer_scope: &HashSet<String>,
    source: &str,
) -> Result<(), ExpressionError> {
    match node {
        ast::Expr::ListComp(lc) => {
            let mut comp_bindings = HashSet::new();
            for gen in &lc.generators {
                if let ast::Expr::Name(n) = &gen.target {
                    let name = n.id.to_string();
                    if outer_scope.contains(&name) {
                        return Err(ExpressionError::new(
                            format!("List comprehension variable '{}' shadows an outer comprehension variable", name),
                        ).with_span(source, 0, source.len()));
                    }
                    comp_bindings.insert(name);
                }
            }
            let new_scope: HashSet<String> = outer_scope.union(&comp_bindings).cloned().collect();
            check_comprehension_shadowing(&lc.elt, &new_scope, source)?;
            for gen in &lc.generators {
                check_comprehension_shadowing(&gen.iter, outer_scope, source)?;
                for if_clause in &gen.ifs {
                    check_comprehension_shadowing(if_clause, &new_scope, source)?;
                }
            }
        }
        ast::Expr::BinOp(b) => {
            check_comprehension_shadowing(&b.left, outer_scope, source)?;
            check_comprehension_shadowing(&b.right, outer_scope, source)?;
        }
        ast::Expr::UnaryOp(u) => {
            check_comprehension_shadowing(&u.operand, outer_scope, source)?;
        }
        ast::Expr::BoolOp(b) => {
            for v in &b.values {
                check_comprehension_shadowing(v, outer_scope, source)?;
            }
        }
        ast::Expr::Compare(c) => {
            for operand in &c.operands {
                check_comprehension_shadowing(operand, outer_scope, source)?;
            }
        }
        ast::Expr::If(i) => {
            check_comprehension_shadowing(&i.test, outer_scope, source)?;
            check_comprehension_shadowing(&i.body, outer_scope, source)?;
            check_comprehension_shadowing(&i.orelse, outer_scope, source)?;
        }
        ast::Expr::Call(c) => {
            check_comprehension_shadowing(&c.func, outer_scope, source)?;
            for arg in &c.arguments.args {
                check_comprehension_shadowing(arg, outer_scope, source)?;
            }
        }
        ast::Expr::List(l) => {
            for elt in &l.elts {
                check_comprehension_shadowing(elt, outer_scope, source)?;
            }
        }
        ast::Expr::Subscript(s) => {
            check_comprehension_shadowing(&s.value, outer_scope, source)?;
            check_comprehension_shadowing(&s.slice, outer_scope, source)?;
        }
        _ => {}
    }
    Ok(())
}

/// Collect accessed symbols, called functions, and local bindings from an AST.
/// Symbol collection is structural: names in call position are functions, not symbols.
fn collect_symbols(
    node: &ast::Expr,
    renames: &HashMap<String, String>,
    symbols: &mut HashSet<String>,
    functions: &mut HashSet<String>,
    locals: &mut HashSet<String>,
) {
    match node {
        ast::Expr::Name(n) => {
            let name = renames
                .get(n.id.as_str())
                .cloned()
                .unwrap_or_else(|| n.id.to_string());
            // Constants are not symbols
            if name == "True"
                || name == "False"
                || name == "None"
                || name == "true"
                || name == "false"
                || name == "null"
            {
                return;
            }
            if !locals.contains(&name) {
                symbols.insert(name);
            }
        }
        ast::Expr::Attribute(a) => {
            // Collect full dotted path as a symbol
            if let Some(full_name) = build_symbol_name(node, renames) {
                let base = full_name.split('.').next().unwrap_or("");
                if !locals.contains(base)
                    && base != "True"
                    && base != "False"
                    && base != "None"
                    && base != "true"
                    && base != "false"
                    && base != "null"
                {
                    symbols.insert(full_name);
                }
            } else {
                // Can't build dotted name (e.g. (1+2).attr) — recurse into value
                collect_symbols(&a.value, renames, symbols, functions, locals);
            }
        }
        ast::Expr::Call(c) => {
            // Function/method calls: the func itself is NOT a symbol reference
            match &*c.func {
                ast::Expr::Name(n) => {
                    // Bare function call: name is a function, not a symbol
                    let name = renames
                        .get(n.id.as_str())
                        .cloned()
                        .unwrap_or_else(|| n.id.to_string());
                    functions.insert(name);
                }
                ast::Expr::Attribute(a) => {
                    // Method call: collect method name as function, recurse into receiver as symbol
                    let method = a.attr.as_str();
                    let method_resolved = renames
                        .get(method)
                        .cloned()
                        .unwrap_or_else(|| method.to_string());
                    functions.insert(method_resolved);
                    // The receiver (a.value) IS a symbol reference
                    collect_symbols(&a.value, renames, symbols, functions, locals);
                }
                _ => collect_symbols(&c.func, renames, symbols, functions, locals),
            }
            for arg in &c.arguments.args {
                collect_symbols(arg, renames, symbols, functions, locals);
            }
        }
        ast::Expr::BinOp(b) => {
            collect_symbols(&b.left, renames, symbols, functions, locals);
            collect_symbols(&b.right, renames, symbols, functions, locals);
        }
        ast::Expr::UnaryOp(u) => {
            collect_symbols(&u.operand, renames, symbols, functions, locals);
        }
        ast::Expr::BoolOp(b) => {
            for v in &b.values {
                collect_symbols(v, renames, symbols, functions, locals);
            }
        }
        ast::Expr::Compare(c) => {
            for operand in &c.operands {
                collect_symbols(operand, renames, symbols, functions, locals);
            }
        }
        ast::Expr::If(i) => {
            collect_symbols(&i.test, renames, symbols, functions, locals);
            collect_symbols(&i.body, renames, symbols, functions, locals);
            collect_symbols(&i.orelse, renames, symbols, functions, locals);
        }
        ast::Expr::List(l) => {
            for elt in &l.elts {
                collect_symbols(elt, renames, symbols, functions, locals);
            }
        }
        ast::Expr::Subscript(s) => {
            collect_symbols(&s.value, renames, symbols, functions, locals);
            collect_symbols(&s.slice, renames, symbols, functions, locals);
        }
        ast::Expr::Slice(s) => {
            if let Some(l) = &s.lower {
                collect_symbols(l, renames, symbols, functions, locals);
            }
            if let Some(u) = &s.upper {
                collect_symbols(u, renames, symbols, functions, locals);
            }
            if let Some(st) = &s.step {
                collect_symbols(st, renames, symbols, functions, locals);
            }
        }
        ast::Expr::ListComp(lc) => {
            // Visit iterables first (before adding loop vars)
            for gen in &lc.generators {
                collect_symbols(&gen.iter, renames, symbols, functions, locals);
            }
            // Add loop variables to local scope
            for gen in &lc.generators {
                if let ast::Expr::Name(n) = &gen.target {
                    locals.insert(n.id.to_string());
                }
            }
            // Visit element expression and filters (with loop vars in scope)
            collect_symbols(&lc.elt, renames, symbols, functions, locals);
            for gen in &lc.generators {
                for if_clause in &gen.ifs {
                    collect_symbols(if_clause, renames, symbols, functions, locals);
                }
            }
            // Note: we don't remove loop vars from locals — they persist for
            // the local_bindings set. This matches Python's collect behavior.
        }
        ast::Expr::Starred(s) => {
            collect_symbols(&s.value, renames, symbols, functions, locals);
        }
        // Literals — no symbols
        ast::Expr::NumberLiteral(_)
        | ast::Expr::StringLiteral(_)
        | ast::Expr::BooleanLiteral(_)
        | ast::Expr::NoneLiteral(_)
        | ast::Expr::EllipsisLiteral(_)
        | ast::Expr::BytesLiteral(_) => {}
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple_arithmetic() {
        let parsed = ParsedExpression::new("1 + 2").unwrap();
        assert!(matches!(parsed.ast, ast::Expr::BinOp(_)));
    }

    #[test]
    fn parse_attribute_access() {
        let parsed = ParsedExpression::new("Param.Name").unwrap();
        assert!(matches!(parsed.ast, ast::Expr::Attribute(_)));
    }

    #[test]
    fn parse_function_call() {
        let parsed = ParsedExpression::new("len(Param.Files)").unwrap();
        assert!(matches!(parsed.ast, ast::Expr::Call(_)));
    }

    #[test]
    fn parse_contextual_keyword_if() {
        let parsed = ParsedExpression::new("Param.if").unwrap();
        assert!(matches!(parsed.ast, ast::Expr::Attribute(_)));
        assert!(!parsed.keyword_renames.is_empty());
    }

    /// Helper: run the rename pass in single-line mode and return the
    /// rewritten source plus every (original, placeholder) pair, sorted.
    fn rename_all(source: &str) -> (String, Vec<(String, String)>) {
        let mut renames = HashMap::new();
        let out =
            rename_contextual_keywords(source, ruff_python_parser::Mode::Expression, &mut renames)
                .unwrap();
        let mut pairs: Vec<_> = renames.into_iter().map(|(p, o)| (o, p)).collect();
        pairs.sort();
        (out, pairs)
    }

    // These exercise `rename_contextual_keywords` directly rather than
    // through evaluation, so they observe exactly which keyword each rename
    // recorded (`assert`, not a truncated `as`), independently of how the
    // evaluator maps placeholders back.
    #[test]
    fn rename_delimits_the_whole_token() {
        // "assert" must be renamed as "assert", not as the keyword "as"
        // followed by leftover "sert".
        let (source, pairs) = rename_all("X.assert");
        assert_eq!(pairs.len(), 1);
        let (original, placeholder) = &pairs[0];
        assert_eq!(original, "assert");
        assert_eq!(placeholder.len(), "assert".len());
        assert_eq!(source, format!("X.{placeholder}"));
    }

    #[test]
    fn rename_renames_a_short_keyword_exactly() {
        // Negative control for the above: "as" on its own is still renamed.
        let (source, pairs) = rename_all("X.as + 1");
        assert_eq!(pairs.len(), 1);
        let (original, placeholder) = &pairs[0];
        assert_eq!(original, "as");
        assert_eq!(source, format!("X.{placeholder} + 1"));
    }

    #[test]
    fn rename_ignores_non_keyword_attributes() {
        // "iffy" starts with the keyword "if" but is a perfectly good
        // attribute name; nothing may be rewritten.
        assert_eq!(rename_all("X.iffy"), ("X.iffy".to_string(), vec![]));
    }

    #[test]
    fn rename_requires_a_directly_preceding_dot() {
        // A bare keyword is a genuine syntax error, not an attribute name,
        // and so is a keyword separated from its `.` by white space.
        assert_eq!(rename_all("1 + class"), ("1 + class".to_string(), vec![]));
        assert_eq!(rename_all("X. class"), ("X. class".to_string(), vec![]));
        // White space before the `.` is fine, as it is for any attribute.
        let (source, pairs) = rename_all("X .class");
        assert_eq!(pairs.len(), 1);
        assert_eq!(source, format!("X .{}", pairs[0].1));
    }

    #[test]
    fn rename_leaves_string_literals_alone() {
        // `.class` inside the literal comes first and must not be touched.
        let (source, pairs) = rename_all("'a.class' + X.class");
        assert_eq!(pairs.len(), 1);
        assert_eq!(source, format!("'a.class' + X.{}", pairs[0].1));
    }

    #[test]
    fn rename_handles_multi_byte_text_and_interpolations() {
        let (source, pairs) = rename_all("'日' + 日.class + f'{X.if}'");
        let names: Vec<_> = pairs.iter().map(|(o, _)| o.as_str()).collect();
        assert_eq!(names, ["class", "if"]);
        assert_eq!(source.len(), "'日' + 日.class + f'{X.if}'".len());
        assert!(source.starts_with("'日' + 日."), "{source}");
    }

    #[test]
    fn rename_shares_and_separates_placeholders() {
        // Repeated accesses share one entry. Different keywords get different
        // placeholders even when the first choice for one ("as" -> "bs") is
        // what another ("is" -> "bs") already took.
        let (source, pairs) = rename_all("A.is + B.as + C.is");
        assert_eq!(pairs.len(), 2);
        let (as_p, is_p) = (&pairs[0].1, &pairs[1].1);
        assert_ne!(as_p, is_p);
        assert_eq!(source, format!("A.{is_p} + B.{as_p} + C.{is_p}"));
    }

    #[test]
    fn rename_avoids_names_the_parser_normalizes() {
        // Fullwidth `ｂｓ` and the ligature `ﬀ` are the names `bs` and `ff` to
        // the parser, so neither may be a placeholder.
        let (source, pairs) = rename_all("X.\u{ff42}\u{ff53} + X.is");
        assert_eq!(pairs, [("is".to_string(), "cs".to_string())]);
        assert_eq!(source, "X.\u{ff42}\u{ff53} + X.cs");
        let (_, pairs) = rename_all("X.af + X.bf + X.cf + X.df + X.ef + X.\u{fb00} + X.if");
        assert_eq!(pairs, [("if".to_string(), "gf".to_string())]);
    }

    #[test]
    fn rename_only_avoids_whole_names() {
        // Text in a literal, or inside a longer name, is not a name the
        // parser sees, so the first choice is still free.
        assert_eq!(
            rename_all("'af' + X.afx + X.if").1,
            [("if".to_string(), "af".to_string())]
        );
    }

    /// Every two-character ASCII identifier, built from character ranges
    /// rather than from the search's own alphabets, so a test catches a
    /// character dropped from them.
    fn all_two_char_identifiers() -> HashSet<String> {
        let start: Vec<char> = ('a'..='z').chain('A'..='Z').chain(['_']).collect();
        let cont: Vec<char> = start.iter().copied().chain('0'..='9').collect();
        let mut all = HashSet::new();
        for &a in &start {
            for &b in &cont {
                all.insert(format!("{a}{b}"));
            }
        }
        all
    }

    #[test]
    fn make_replacement_tries_every_first_letter() {
        // With `af` to `yf` taken, the first-letter search still reaches `zf`.
        let used: HashSet<String> = (b'a'..=b'y').map(|c| format!("{}f", c as char)).collect();
        assert_eq!(make_replacement("if", &used).as_deref(), Some("zf"));
    }

    #[test]
    fn make_replacement_searches_past_the_first_letter() {
        let mut used: HashSet<String> = (b'a'..=b'z').map(|c| format!("{}f", c as char)).collect();
        assert_eq!(make_replacement("if", &used).as_deref(), Some("aa"));
        used.insert("aa".to_string());
        assert_eq!(make_replacement("if", &used).as_deref(), Some("ab"));
        // The search skips keywords: with `aa` to `ar` taken, `as` is next.
        used.extend((b'a'..=b'r').map(|c| format!("a{}", c as char)));
        assert_eq!(make_replacement("if", &used).as_deref(), Some("at"));
        // Longer keywords search the same way.
        let used: HashSet<String> = (b'a'..=b'z')
            .map(|c| format!("{}lass", c as char))
            .collect();
        assert_eq!(make_replacement("class", &used).as_deref(), Some("aaaaa"));
    }

    #[test]
    fn make_replacement_reaches_every_identifier() {
        // Whichever single identifier is left free, the search finds it:
        // uppercase, digits and `_`, in either position.
        let all = all_two_char_identifiers();
        assert_eq!(all.len(), 53 * 63);
        for free in ["aZ", "Za", "a0", "Z9", "_a", "a_", "__"] {
            let mut used = all.clone();
            used.remove(free);
            assert_eq!(make_replacement("if", &used).as_deref(), Some(free));
        }
        // A keyword is never chosen, even when it is the only name left.
        let mut used = all.clone();
        used.remove("as");
        assert_eq!(make_replacement("if", &used), None);
        assert_eq!(make_replacement("if", &all), None);
    }

    #[test]
    fn parse_contextual_keyword_def() {
        let parsed = ParsedExpression::new("Param.def").unwrap();
        assert!(!parsed.keyword_renames.is_empty());
    }

    #[test]
    fn parse_conditional() {
        let parsed = ParsedExpression::new("Param.X if Param.Flag else Param.Y").unwrap();
        assert!(matches!(parsed.ast, ast::Expr::If(_)));
    }

    #[test]
    fn parse_empty_error() {
        assert!(ParsedExpression::new("").is_err());
    }

    #[test]
    fn parse_syntax_error() {
        assert!(ParsedExpression::new("1 +").is_err());
    }

    #[test]
    fn keyword_replacement_same_length() {
        let parsed = ParsedExpression::new("Param.if").unwrap();
        for (replacement, original) in &parsed.keyword_renames {
            assert_eq!(
                replacement.len(),
                original.len(),
                "Replacement '{}' must be same length as original '{}'",
                replacement,
                original
            );
        }
    }
}
