// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Function library: signature-based multiple dispatch for expression evaluation.

use crate::error::{ExpressionError, ExpressionErrorKind};

fn friendly_op_name(name: &str) -> Option<&'static str> {
    match name {
        "__add__" => Some("+"),
        "__sub__" => Some("-"),
        "__mul__" => Some("*"),
        "__truediv__" => Some("/"),
        "__floordiv__" => Some("//"),
        "__mod__" => Some("%"),
        "__pow__" => Some("**"),
        "__neg__" => Some("-"),
        "__pos__" => Some("+"),
        "__eq__" => Some("=="),
        "__ne__" => Some("!="),
        "__lt__" => Some("<"),
        "__le__" => Some("<="),
        "__gt__" => Some(">"),
        "__ge__" => Some(">="),
        "__contains__" => Some("in"),
        "__not_contains__" => Some("not in"),
        _ => None,
    }
}

use crate::types::ExprType;
use crate::value::ExprValue;
use std::collections::HashMap;
use std::sync::Arc;

/// Type alias for a boxed function implementation.
///
/// Uses `Arc<dyn Fn>` rather than a bare `fn` pointer so that closures
/// (capturing environment) can be registered alongside plain functions.
/// `Arc` (not `Box`) keeps `FunctionLibrary` `Clone`.
pub type FunctionImpl = Arc<
    dyn Fn(&mut dyn EvalContext, &[ExprValue]) -> Result<ExprValue, ExpressionError> + Send + Sync,
>;

/// A registered function overload.
#[derive(Clone)]
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub struct FunctionEntry {
    pub signature: ExprType, // TypeCode::Signature
    pub implementation: FunctionImpl,
}

/// Trait for the evaluator context that function implementations can access.
#[allow(
    missing_docs,
    reason = "missing-docs burn-down: predates the lint; document these items, then delete this attribute"
)]
pub trait EvalContext {
    fn path_format(&self) -> crate::path_mapping::PathFormat;
    fn count_op(&mut self) -> Result<(), ExpressionError>;
    fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError>;
    fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError>;
    /// Pre-check that an allocation of `bytes` would not exceed the memory limit.
    /// Call before large allocations to avoid temporarily exceeding the limit.
    fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError>;
    /// Charge `bytes` to the memory budget until the function now running
    /// returns, failing as [`Self::check_memory`] does when they don't fit.
    /// [`compile_regex`] and [`PortableRegex::compile`] call it with the
    /// compiled regex's estimated size, so a regex a function compiles is
    /// charged while the function can hold it. The evaluator keeps the
    /// charge and releases it when the function returns; the default only
    /// checks. A custom context that accounts memory implements it to keep
    /// the charge. It doesn't track memory a host function keeps after it
    /// returns, such as a regex it stores, which is the host's own.
    fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
        self.check_memory(bytes)
    }
    /// Compile `pattern` for a host function, unvalidated. The default
    /// compiles on every call through [`compile_regex`], which charges
    /// [`Self::count_ops`] an estimate of the parse's and the compile's
    /// cost and [`Self::check_memory`] the parse's memory first, and
    /// compiles with a 1 MiB compiled-program size limit.
    ///
    /// An implementer may override this to cache compiled regexes. To keep
    /// the operation charges, an override compiles each cache miss through
    /// [`compile_regex`]. The evaluator also charges each hit the compile's
    /// operations, so its operation count doesn't depend on what it caches;
    /// no count is public for a host regex, so a custom host cache can't,
    /// and its counts depend on its cache. The entries it keeps
    /// are its own memory, outside the expression's memory budget: no
    /// estimate of a host regex's size is public. The built-in regex
    /// functions don't call this: their hook is
    /// [`Self::get_or_compile_portable_regex`].
    fn get_or_compile_regex(&mut self, pattern: &str) -> Result<regex::Regex, ExpressionError> {
        compile_regex(self, pattern)
    }
    /// Validate and compile `pattern` for a built-in regex function: check
    /// that it stays within the expression language's regex dialect, then
    /// compile it (as `^(?:pattern)` with `anchored`, for `re_match`).
    ///
    /// The default is [`PortableRegex::compile`], which charges every call.
    /// The evaluator overrides this to cache the result under the pattern
    /// and `anchored`, charging a miss as the default does; a hit isn't
    /// validated or compiled again, but is charged the compile's operations,
    /// a conservative lookup charge that keeps the operation count the same
    /// whatever is cached.
    ///
    /// This is the hook for caching the built-in functions' regexes;
    /// [`Self::get_or_compile_regex`] is the one for host functions', and
    /// neither calls the other. An override that caches keys its entries by
    /// both `pattern` and `anchored`, which compile different regexes,
    /// compiles each miss through [`PortableRegex::compile`], and returns a
    /// clone of the cached [`PortableRegex`] on a hit, charging
    /// [`EvalContext::count_ops`] its [`PortableRegex::compile_ops`] and
    /// checking [`PortableRegex::compile_memory`] as that method says, so
    /// every lookup is charged the same, hit or miss, and a miss once. It
    /// owns its entries' memory: to keep them within a memory limit, it
    /// charges each entry's [`PortableRegex::estimated_entry_bytes`] while
    /// it keeps the entry, admits an entry only when that fits, and
    /// releases the charge when it drops one. [`PortableRegex::compile`]
    /// also holds the entry's size with [`Self::hold_call_memory`] for the
    /// rest of the call; a cache that keeps the entry takes that hold over
    /// as the entry's charge, rather than charging the entry beside it. A
    /// context that wraps another forwards `hold_call_memory`. A built-in function holds the
    /// returned `PortableRegex` for the rest of its call and makes further
    /// memory checks, so a cache drops an entry, and releases its charge,
    /// only between function calls. In the evaluator, a `PortableRegex` a
    /// host function keeps after it returns keeps its entry cached and
    /// charged for the rest of the evaluation. A `PortableRegex` can only be
    /// built by `PortableRegex::compile`.
    ///
    /// # Errors
    ///
    /// "Empty regex pattern is not allowed", an "Unsupported regex feature"
    /// or "Invalid regex pattern" error for what the dialect excludes, an
    /// "Invalid regex" error from the compile (such as the size limit), or
    /// the error [`Self::count_ops`] or [`Self::check_memory`] returns.
    fn get_or_compile_portable_regex(
        &mut self,
        pattern: &str,
        anchored: bool,
    ) -> Result<PortableRegex, ExpressionError> {
        PortableRegex::compile(self, pattern, anchored)
    }
}

/// Compile `pattern` with a 1 MiB compiled-program size limit, charging
/// `ctx` first: [`EvalContext::count_ops`] an estimate of the parse's and
/// the compile's operations, and [`EvalContext::check_memory`] the parse's
/// memory and then the build's (the compiled regex's estimated size, at
/// least 1 MiB, with the literal prefilters it may keep, plus the
/// compiler's working state), so a compile the budgets can't pay for never
/// starts.
///
/// After the compile, it holds the regex's estimated size, prefilters
/// included, with
/// [`EvalContext::hold_call_memory`] for the rest of the running function.
///
/// This is the default [`EvalContext::get_or_compile_regex`]. An override
/// that caches compiled regexes calls it on each cache miss, so a miss is
/// charged as the default charges every call;
/// the entries it keeps are its own memory.
///
/// # Errors
///
/// An "Invalid regex" error from the compile (such as the size limit), or
/// the error [`EvalContext::count_ops`] or [`EvalContext::check_memory`]
/// returns.
pub fn compile_regex<C: EvalContext + ?Sized>(
    ctx: &mut C,
    pattern: &str,
) -> Result<regex::Regex, ExpressionError> {
    let (re, cost, _) = crate::functions::regex::compile_regex(ctx, pattern)?;
    ctx.hold_call_memory(cost.entry_bytes)?;
    Ok(re)
}

/// A compiled regex for the built-in regex functions: a pattern validated
/// against the expression language's regex dialect, compiled, together
/// with what a search with it costs the budgets.
///
/// Built-in functions obtain one from
/// [`EvalContext::get_or_compile_portable_regex`] and charge each search
/// before running it. Its fields are private, and the only constructor is
/// [`Self::compile`]. Cloning one is cheap and shares the compiled regex.
#[derive(Debug, Clone)]
pub struct PortableRegex {
    entry: Arc<crate::functions::regex::PortableEntry>,
}

impl PortableRegex {
    /// Validate `pattern` for the built-in regex functions and compile it
    /// (as `^(?:pattern)` with `anchored`), charging `ctx` before each
    /// expensive step: the pattern's length and parse to
    /// [`EvalContext::count_ops`] and [`EvalContext::check_memory`], the
    /// compile's estimated operations, the build's memory (the compiled
    /// regex's [`Self::estimated_entry_bytes`] plus the compiler's working
    /// state; [`Self::compile_memory`] is the largest check) to
    /// `check_memory`, and, for a pattern
    /// with a capture group, the program units of the automaton its search
    /// cost is read from; then it holds [`Self::estimated_entry_bytes`]
    /// with [`EvalContext::hold_call_memory`] for the rest of the running
    /// function. A cache in [`EvalContext::get_or_compile_portable_regex`]
    /// calls this on each miss.
    ///
    /// # Errors
    ///
    /// As for [`EvalContext::get_or_compile_portable_regex`].
    pub fn compile<C: EvalContext + ?Sized>(
        ctx: &mut C,
        pattern: &str,
        anchored: bool,
    ) -> Result<PortableRegex, ExpressionError> {
        let (re, cost) = crate::functions::regex::compile_portable_regex(ctx, pattern, anchored)?;
        ctx.hold_call_memory(cost.entry_bytes)?;
        Ok(re)
    }

    /// The pattern the regex was compiled from: the validated pattern, or
    /// `^(?:pattern)` for an anchored one.
    pub fn as_str(&self) -> &str {
        &self.entry.pattern
    }

    /// The memory to charge while the compiled regex is retained, such as
    /// in a cache: an estimate of its heap, at least 1 MiB, with the literal
    /// prefilters it may keep, plus the pattern as compiled. [`Self::compile`] projects it, with the compiler's
    /// working state, before building the regex, and holds it after. A custom
    /// cache in [`EvalContext::get_or_compile_portable_regex`] charges it
    /// for each entry it keeps, and releases it when it drops the entry.
    pub fn estimated_entry_bytes(&self) -> usize {
        self.entry.entry_bytes
    }

    /// The operations [`Self::compile`] charged for this regex. Every lookup
    /// that returns it is charged this many: [`Self::compile`] charges them
    /// on a miss, and a cache in
    /// [`EvalContext::get_or_compile_portable_regex`] charges them with
    /// [`EvalContext::count_ops`] on a hit, so the operation count doesn't
    /// depend on what is cached. A miss is not charged twice.
    pub fn compile_ops(&self) -> usize {
        self.entry.charges.ops
    }

    /// The largest memory check [`Self::compile`] made for this regex,
    /// with the regex not yet charged: at least
    /// [`Self::estimated_entry_bytes`]. A lookup is checked against it, so
    /// a hit fits exactly when a miss of the same pattern would: a cache
    /// that returns this regex on a hit, with its entry charged, checks
    /// `compile_memory() - estimated_entry_bytes()` with
    /// [`EvalContext::check_memory`] before returning it. The entries it
    /// keeps charged still count against later checks; the evaluator's
    /// cache releases unused entries when a check would otherwise fail.
    pub fn compile_memory(&self) -> usize {
        self.entry.charges.peak_bytes
    }

    pub(crate) fn new(
        pattern: String,
        regex: regex_automata::meta::Regex,
        search: crate::functions::regex::RegexSearchCost,
        entry_bytes: usize,
        charges: crate::functions::regex::CompileCharges,
    ) -> PortableRegex {
        PortableRegex {
            entry: Arc::new(crate::functions::regex::PortableEntry {
                pattern,
                regex,
                search,
                entry_bytes,
                charges,
            }),
        }
    }

    pub(crate) fn from_entry(entry: Arc<crate::functions::regex::PortableEntry>) -> PortableRegex {
        PortableRegex { entry }
    }

    pub(crate) fn entry(&self) -> &Arc<crate::functions::regex::PortableEntry> {
        &self.entry
    }
}

/// Registry of functions available in expressions.
#[derive(Clone, Default)]
pub struct FunctionLibrary {
    // Overload lists are shared between clones and copied on first write,
    // so deriving a profile's library from the default one is cheap.
    functions: HashMap<String, Arc<Vec<FunctionEntry>>>,
}

impl FunctionLibrary {
    /// Create an empty library with no functions registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a function overload with an `ExprType::Signature`.
    ///
    /// Accepts either a bare `fn` pointer or a closure — anything implementing
    /// `Fn(&mut dyn EvalContext, &[ExprValue]) -> Result<ExprValue, ExpressionError>`
    /// with `Send + Sync + 'static`. Closures enable wrapping host state
    /// (e.g., AWS clients, config) without plumbing it through `EvalContext`.
    pub fn register<F>(&mut self, name: &str, signature: ExprType, implementation: F)
    where
        F: Fn(&mut dyn EvalContext, &[ExprValue]) -> Result<ExprValue, ExpressionError>
            + Send
            + Sync
            + 'static,
    {
        Arc::make_mut(self.functions.entry(name.to_string()).or_default()).push(FunctionEntry {
            signature,
            implementation: Arc::new(implementation),
        });
    }

    /// Register from spec notation: `lib.register_sig("len", "(list[T1]) -> int", len_list)`
    ///
    /// Returns `Err` if `sig_str` cannot be parsed as a valid type
    /// signature. The function is **not** registered on failure.
    pub fn register_sig<F>(
        &mut self,
        name: &str,
        sig_str: &str,
        implementation: F,
    ) -> Result<(), String>
    where
        F: Fn(&mut dyn EvalContext, &[ExprValue]) -> Result<ExprValue, ExpressionError>
            + Send
            + Sync
            + 'static,
    {
        let signature = ExprType::parse(sig_str)?;
        self.register(name, signature, implementation);
        Ok(())
    }

    /// The message for a subscript or slice that no `__getitem__`
    /// signature takes, given the receiver's type followed by the index's
    /// (one argument) or the three bounds' (three arguments), as written.
    /// Users write `x[i]` and `x[a:b:c]`, never `__getitem__`, so the
    /// message names the receiver's type and, when the receiver takes a
    /// subscript of this form, the index or bounds that do not fit:
    ///
    /// - `Cannot subscript type int` for a receiver no signature of the
    ///   call's arity takes (with a library that has no slice signatures
    ///   for it, a slice of a `string` is refused the same way, and with a
    ///   library that has no `__getitem__`, every subscript);
    /// - `Cannot subscript type list[int] with index of type string`;
    /// - `Cannot subscript type list[int] with slice bounds of type string,
    ///   nulltype, nulltype`.
    ///
    /// Whether the receiver takes a subscript of this form is
    /// [`subscript_takes_receiver`](Self::subscript_takes_receiver), the test
    /// the evaluator's receiver check uses, so the evaluator and the dispatch
    /// agree on which case a call is.
    pub(crate) fn subscript_error_message(&self, arg_types: &[ExprType]) -> String {
        let Some((receiver, rest)) = arg_types.split_first() else {
            return "Cannot subscript".to_string();
        };
        if !self.subscript_takes_receiver(receiver, arg_types.len()) || rest.is_empty() {
            return format!("Cannot subscript type {receiver}");
        }
        let rest: Vec<String> = rest.iter().map(|t| t.to_string()).collect();
        if rest.len() == 1 {
            format!(
                "Cannot subscript type {receiver} with index of type {}",
                rest[0]
            )
        } else {
            format!(
                "Cannot subscript type {receiver} with slice bounds of type {}",
                rest.join(", ")
            )
        }
    }

    /// Whether some `__getitem__` signature of `arity` parameters (the
    /// receiver, then one index or three slice bounds) takes `receiver`
    /// without coercion, whatever its index or bounds. The receiver is
    /// matched with the signature's own index and bound types (their type
    /// variables erased to `any`), so a library whose index is not an `int`
    /// is judged by its own signatures.
    pub(crate) fn subscript_takes_receiver(&self, receiver: &ExprType, arity: usize) -> bool {
        self.get_signatures("__getitem__").iter().any(|entry| {
            let params = entry.signature.sig_params();
            if params.len() != arity {
                return false;
            }
            let mut probe = Vec::with_capacity(arity);
            probe.push(receiver.clone());
            // A type variable in an index is erased, so the receiver binding
            // it first (`(list[T1], T1)`) cannot make the probe fail.
            for p in &params[1..] {
                match p.erase_type_vars() {
                    Ok(t) => probe.push(t),
                    Err(_) => return false,
                }
            }
            entry.signature.match_call(&probe).is_some()
        })
    }

    /// Get all entries for a function name.
    pub fn get_signatures(&self, name: &str) -> &[FunctionEntry] {
        self.functions
            .get(name)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Replace the implementation of every overload of `name` whose
    /// signature satisfies `matches` with one that returns
    /// `unresolved[R]`, `R` being that overload's return type. Use it only
    /// for overloads with a concrete return type: a type variable in `R`
    /// would not be bound. `R` is joined with the return types of the
    /// overloads with the same parameters, as static typing joins them. The
    /// signatures stay as they are, so type checking is unchanged; only a
    /// call with concrete arguments, which would otherwise be evaluated,
    /// gives an unresolved value instead. A name with no overloads is left
    /// alone.
    pub(crate) fn make_unresolved(&mut self, name: &str, matches: impl Fn(&ExprType) -> bool) {
        let Some(entries) = self.functions.get_mut(name) else {
            return;
        };
        if !entries.iter().any(|e| matches(&e.signature)) {
            return;
        }
        let returns: Vec<Option<ExprType>> = entries
            .iter()
            .map(|e| {
                matches(&e.signature).then(|| {
                    same_parameters_overloads_return_type(entries.iter(), e, &HashMap::new())
                        .expect("a concrete return type substitutes without deepening")
                })
            })
            .collect();
        for (entry, ret) in Arc::make_mut(entries).iter_mut().zip(returns) {
            if let Some(ret) = ret {
                entry.implementation = Arc::new(move |_, _| Ok(ExprValue::unresolved(ret.clone())));
            }
        }
    }

    /// Merge another library's registrations into this one.
    #[must_use]
    pub fn merge(mut self, other: FunctionLibrary) -> Self {
        for (name, entries) in other.functions {
            Arc::make_mut(self.functions.entry(name).or_default())
                .extend(Arc::unwrap_or_clone(entries));
        }
        self
    }

    /// Get all registered function names.
    pub fn function_names(&self) -> impl Iterator<Item = &str> {
        self.functions.keys().map(|s| s.as_str())
    }

    /// Dispatch a function call: exact → coerced → generic. With an
    /// unresolved argument the call is type-only (it is not evaluated): an
    /// argument whose type is a union, or a list whose element type is one,
    /// is typed by each of its forms, the result being the union of the
    /// return types of the combinations that match (past 64 combinations,
    /// as [`Self::derive_return_type`] types the arguments as they are),
    /// each typed by the signature it matches and every other signature
    /// with the same parameters. A call with an argument of unknown type (`any`, a bare type variable)
    /// is `any`, except a list concatenation, which has the operands'
    /// common element type or `list[any]`. A call that matches no
    /// signature is `any` rather than an error when an argument is of
    /// unknown type or holds a type variable (`list[T1]`) and a signature
    /// takes as many arguments.
    pub fn call(
        &self,
        name: &str,
        args: &[ExprValue],
        ctx: &mut dyn EvalContext,
    ) -> Result<ExprValue, ExpressionError> {
        self.call_inner(name, args, ctx, false)
    }

    /// Dispatch a method call (skip receiver coercion on first arg).
    pub fn call_method(
        &self,
        name: &str,
        args: &[ExprValue],
        ctx: &mut dyn EvalContext,
    ) -> Result<ExprValue, ExpressionError> {
        self.call_inner(name, args, ctx, true)
    }

    fn call_inner(
        &self,
        name: &str,
        args: &[ExprValue],
        ctx: &mut dyn EvalContext,
        skip_receiver_coercion: bool,
    ) -> Result<ExprValue, ExpressionError> {
        let entries = self.get_signatures(name);
        if entries.is_empty() && name == "__getitem__" && matches!(args.len(), 2 | 4) {
            let arg_types: Vec<ExprType> = args.iter().map(|a| a.expr_type()).collect();
            return Err(ExpressionError::new(
                self.subscript_error_message(&arg_types),
            ));
        }
        if entries.is_empty() {
            return Err(ExpressionError::from_kind(
                ExpressionErrorKind::UnknownFunction {
                    name: name.to_string(),
                },
            ));
        }
        let arg_types: Vec<ExprType> = args
            .iter()
            .map(|a| {
                let t = a.expr_type();
                if t.code() == crate::types::TypeCode::Unresolved && !t.params().is_empty() {
                    t.params()[0].clone() // unwrap unresolved for matching
                } else {
                    t
                }
            })
            .collect();
        let any_unresolved = args.iter().any(|a| a.is_unresolved());

        // An unresolved argument makes the call type-only: its result is
        // the signature's return type. The phases are applied to the
        // types, with arguments matched by their forms
        // (`unresolved_return_type`). Past `MAX_FORM_COMBINATIONS` the call
        // is typed as `derive_return_type` types the arguments as they
        // are: a top-level union by every signature one of its members
        // matches, which covers the one a run's value selects.
        if any_unresolved {
            // A type variable in an argument's type is one static typing
            // left unbound: the argument holds values of unknown type. It
            // is typed as `any`, so the signature's own variables cannot
            // capture it (`flatten(list[list[T1]]) -> list[T1]` would bind
            // its `T1` to an argument's `list[T1]`, typing `flatten` of a
            // `list[T1]` as `list[list[T1]]`).
            let typing_args = arg_types
                .iter()
                .map(ExprType::erase_type_vars)
                .collect::<Result<Vec<_>, _>>()?;
            let ret = match form_combinations(&typing_args)? {
                Some(combinations) => unresolved_return_type(
                    name,
                    entries,
                    &combinations,
                    &typing_args,
                    skip_receiver_coercion,
                )?,
                None => self.derive_return_type(name, &typing_args)?,
            };
            if let Some(ret) = ret {
                return Ok(ExprValue::unresolved(ret));
            }
            // An argument of unknown type (`any`, or a type variable), or
            // one holding a type variable at any depth (`list[T1]`, the
            // `flatten` of a `list[any]`: a list of elements of unknown
            // type), that matches no signature of its arity says nothing
            // of the value a run passes: `flatten([x]).upper()` with
            // `x: any` is `any`. A wrong argument count is still an error.
            if arg_types
                .iter()
                .any(|t| is_unknown_type(t) || t.is_symbolic())
                && entries
                    .iter()
                    .any(|e| e.signature.sig_params().len() == arg_types.len())
            {
                return Ok(ExprValue::unresolved(ExprType::ANY));
            }
        }

        // Phase 1: exact match (non-generic)
        for entry in entries {
            if entry.signature.is_symbolic() {
                continue;
            }
            if !any_unresolved && entry.signature.match_call(&arg_types).is_some() {
                return (entry.implementation)(ctx, args);
            }
        }

        // Phase 2: coerced match (non-generic)
        for entry in entries {
            if entry.signature.is_symbolic() || any_unresolved {
                continue;
            }
            if let Some(coerced) = try_coerce_args(
                args,
                &arg_types,
                entry.signature.sig_params(),
                skip_receiver_coercion,
            ) {
                return (entry.implementation)(ctx, &coerced);
            }
        }

        // Phase 3: generic match
        for entry in entries {
            if !entry.signature.is_symbolic() || any_unresolved {
                continue;
            }
            if entry.signature.match_call(&arg_types).is_some() {
                return (entry.implementation)(ctx, args);
            }
            // Try with coercion for generics too
            if let Some(coerced_types) = try_coerce_types(
                &arg_types,
                entry.signature.sig_params(),
                skip_receiver_coercion,
            ) {
                if entry.signature.match_call(&coerced_types).is_some() {
                    let coerced = coerce_values(args, &coerced_types);
                    return (entry.implementation)(ctx, &coerced);
                }
            }
        }

        // Build helpful error message
        let n_args = arg_types.len();
        let valid_arities: Vec<usize> = entries
            .iter()
            .map(|e| e.signature.sig_params().len())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();

        // A subscript is written `x[i]` or `x[a:b:c]`, so its refusal names
        // types, not `__getitem__` or its arity.
        if name == "__getitem__" && matches!(n_args, 2 | 4) {
            return Err(ExpressionError::new(
                self.subscript_error_message(&arg_types),
            ));
        }

        // Check if it's a wrong arg count issue
        if !valid_arities.contains(&n_args) {
            let arity_str = if valid_arities.len() == 1 {
                format!("{}", valid_arities[0])
            } else {
                valid_arities
                    .iter()
                    .map(|a| a.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let plural = if valid_arities.len() > 1 {
                "arguments"
            } else {
                "argument(s)"
            };
            return Err(ExpressionError::new(format!(
                "{name}() takes {arity_str} {plural}, but {n_args} were given"
            )));
        }

        // Check if it's a receiver type mismatch (method on wrong type)
        if skip_receiver_coercion && !arg_types.is_empty() {
            let receiver_type = &arg_types[0];
            let valid_types: Vec<String> = entries
                .iter()
                .filter(|e| e.signature.sig_params().len() == n_args)
                .filter_map(|e| {
                    let first = e.signature.sig_params().first()?;
                    if first.is_symbolic() {
                        None
                    } else {
                        Some(first.to_string())
                    }
                })
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            if !valid_types.is_empty() {
                return Err(ExpressionError::new(format!(
                    "{name}() is not available for {receiver_type}. Available for: {}",
                    valid_types.join(", ")
                )));
            }
        }

        let type_strs: Vec<String> = arg_types.iter().map(|t| t.to_string()).collect();
        let display_name = friendly_op_name(name);
        // Membership is dispatched container-first, the reverse of the source
        // order, and a list-vs-list mismatch prints two identical types
        // ("list[int] and list[int]"). Name the roles instead.
        if let (Some(op @ ("in" | "not in")), [container, item]) =
            (display_name, arg_types.as_slice())
        {
            if let Some(msg) = membership_mismatch_message(op, container, item) {
                return Err(ExpressionError::new(msg));
            }
        }
        if let Some(op) = display_name {
            Err(ExpressionError::new(format!(
                "Cannot use '{}' operator with {}",
                op,
                type_strs.join(" and ")
            )))
        } else {
            Err(ExpressionError::new(format!(
                "No matching signature for {}({})",
                name,
                type_strs.join(", ")
            )))
        }
    }

    /// Derive the return type without evaluation (for static type checking).
    /// An argument's type variables, at any depth, are typed as `any`.
    /// An argument whose type is a union, or a list whose element type is
    /// one, is typed by its forms (`int | string` as `int` and `string`,
    /// `list[int | nulltype]` as `list[int]` and `list[nulltype]`): the
    /// result is the union of the return types of the combinations of forms
    /// that match, or `Ok(None)` when none does. Signatures with the same
    /// parameters, between which dispatch cannot choose, give the union of
    /// their return types (`re_findall` is
    /// `list[string] | list[list[string]]`).
    /// A list concatenation of known element types (a `range_expr` counting
    /// as a `list[int]`) has their common element type, as concatenating
    /// values gives, of unknown ones (or an operand of unknown type)
    /// `list[any]`, and of no common type the signature's type (`list[T3]`,
    /// or `list[T2]` for the range overloads). Any other call with an
    /// argument of unknown type (`any`, a bare type variable) that matches a
    /// signature is `any`; one that matches none is `Ok(None)` here (`call`
    /// types it `any` when a signature has its arity).
    ///
    /// Returns [`ExpressionErrorKind::TypeTooDeep`] if the return type
    /// would be deeper than [`MAX_TYPE_DEPTH`](crate::MAX_TYPE_DEPTH), as it
    /// can be when a signature's return type wraps a type variable bound to
    /// a deep argument type.
    pub fn derive_return_type(
        &self,
        name: &str,
        arg_types: &[ExprType],
    ) -> Result<Option<ExprType>, ExpressionError> {
        // An argument's type variables are values of unknown type, typed
        // as `any` so the signature's own variables cannot capture them,
        // as `call` types them.
        let arg_types = arg_types
            .iter()
            .map(ExprType::erase_type_vars)
            .collect::<Result<Vec<_>, _>>()?;
        let arg_types = arg_types.as_slice();
        // Past `MAX_FORM_COMBINATIONS` the arguments are typed as they are.
        match form_combinations(arg_types)? {
            Some(combinations) if combinations.len() > 1 => {
                let mut returns = Vec::new();
                for c in &combinations {
                    if let Some(r) = self.derive_form_return_type(name, c)? {
                        returns.push(r);
                    }
                }
                if returns.is_empty() {
                    return Ok(None);
                }
                let ret = crate::types::merge_list_union(ExprType::union(returns)?)?;
                concat_return_type(name, arg_types, ret).map(Some)
            }
            Some(combinations) => self.derive_form_return_type(name, &combinations[0]),
            None => self.derive_form_return_type(name, arg_types),
        }
    }

    /// [`Self::derive_return_type`] for one combination of forms.
    fn derive_form_return_type(
        &self,
        name: &str,
        arg_types: &[ExprType],
    ) -> Result<Option<ExprType>, ExpressionError> {
        match self.derive_return_type_by_signature(name, arg_types)? {
            Some(ret) => refined_return_type(name, arg_types, ret).map(Some),
            None => Ok(None),
        }
    }

    fn derive_return_type_by_signature(
        &self,
        name: &str,
        arg_types: &[ExprType],
    ) -> Result<Option<ExprType>, ExpressionError> {
        // Fast path: if no union args, try exact match first (matches Python's singleton optimization)
        let has_unions = arg_types
            .iter()
            .any(|t| t.code() == crate::types::TypeCode::Union);
        if !has_unions {
            let entries = self.get_signatures(name);
            for entry in entries {
                if empty_list_overload_mismatch(entry, arg_types) {
                    continue;
                }
                if let Some(bindings) = entry.signature.match_call(arg_types) {
                    return same_parameters_overloads_return_type(entries, entry, &bindings)
                        .map(Some);
                }
            }
            // Try coercion
            for entry in entries {
                if empty_list_overload_mismatch(entry, arg_types) {
                    continue;
                }
                if let Some(coerced) =
                    try_coerce_types(arg_types, entry.signature.sig_params(), false)
                {
                    if let Some(bindings) = entry.signature.match_call(&coerced) {
                        return same_parameters_overloads_return_type(entries, entry, &bindings)
                            .map(Some);
                    }
                }
            }
            return Ok(None);
        }

        // Union path: flatten each arg's types into sets, then recurse per-signature.
        // This prunes early: if arg 0 doesn't match a signature's param 0, we skip
        // all combinations involving that arg type without expanding further args.
        let arg_type_sets: Vec<Vec<ExprType>> = arg_types
            .iter()
            .map(|t| {
                if t.code() == crate::types::TypeCode::Union {
                    let mut members = t.params().to_vec();
                    // Apply implicit coercions: int→float, path→string
                    let mut coerced = Vec::new();
                    for m in &members {
                        if m.code() == crate::types::TypeCode::Int {
                            coerced.push(ExprType::FLOAT);
                        } else if m.code() == crate::types::TypeCode::Path {
                            coerced.push(ExprType::STRING);
                        }
                    }
                    for c in coerced {
                        if !members.contains(&c) {
                            members.push(c);
                        }
                    }
                    members
                } else {
                    let mut members = vec![t.clone()];
                    if t.code() == crate::types::TypeCode::Int {
                        members.push(ExprType::FLOAT);
                    } else if t.code() == crate::types::TypeCode::Path {
                        members.push(ExprType::STRING);
                    }
                    members
                }
            })
            .collect();

        let mut result_types = Vec::new();
        for entry in self.get_signatures(name) {
            let sig_params = entry.signature.sig_params();
            if sig_params.len() != arg_type_sets.len() {
                continue;
            }
            Self::match_signature_recursive(
                &entry.signature,
                sig_params,
                &arg_type_sets,
                0,
                HashMap::new(),
                HashMap::new(),
                &mut result_types,
            )?;
        }

        if result_types.is_empty() {
            return Ok(None);
        }
        result_types.sort_by_key(|a| a.to_string());
        result_types.dedup();
        if result_types.len() == 1 {
            Ok(result_types.into_iter().next())
        } else {
            ExprType::union(result_types).map(Some)
        }
    }

    /// Recursively match a signature against argument type sets, pruning
    /// non-matching branches early instead of expanding the full Cartesian product.
    fn match_signature_recursive(
        sig: &ExprType,
        sig_params: &[ExprType],
        arg_type_sets: &[Vec<ExprType>],
        idx: usize,
        bindings: HashMap<crate::types::TypeCode, ExprType>,
        weak: HashMap<crate::types::TypeCode, ExprType>,
        result_types: &mut Vec<ExprType>,
    ) -> Result<(), ExpressionError> {
        if idx == arg_type_sets.len() {
            let mut all = bindings;
            crate::types::apply_weak_bindings(&mut all, weak);
            result_types.push(sig.sig_return().substitute(&all)?);
            return Ok(());
        }
        let param = &sig_params[idx];
        for arg_type in &arg_type_sets[idx] {
            if let Some(new_binds) = param.match_type(arg_type) {
                let mut merged = bindings.clone();
                let mut merged_weak = weak.clone();
                // The empty list binds a `list[<var>]` parameter only weakly,
                // exactly as `ExprType::match_call` does.
                let target = if crate::types::is_empty_list_against_list_var(param, arg_type) {
                    &mut merged_weak
                } else {
                    &mut merged
                };
                let mut conflict = false;
                for (k, v) in new_binds {
                    if crate::types::merge_binding(target, k, v).is_none() {
                        conflict = true;
                        break;
                    }
                }
                if !conflict {
                    Self::match_signature_recursive(
                        sig,
                        sig_params,
                        arg_type_sets,
                        idx + 1,
                        merged,
                        merged_weak,
                        result_types,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Get the type of a property access.
    ///
    /// Returns `Ok(None)` if no type has the property, and
    /// [`ExpressionErrorKind::TypeTooDeep`] as
    /// [`derive_return_type`](Self::derive_return_type) does.
    pub fn get_property_type(
        &self,
        base_type: &ExprType,
        property_name: &str,
    ) -> Result<Option<ExprType>, ExpressionError> {
        self.derive_return_type(
            &format!("__property_{property_name}__"),
            std::slice::from_ref(base_type),
        )
    }
}

/// The diagnostic for `item in container` when no `__contains__` signature
/// matches and the container is a list or a range expression. Returns `None`
/// for other containers (a string haystack keeps the generic message).
fn membership_mismatch_message(op: &str, container: &ExprType, item: &ExprType) -> Option<String> {
    match container.code() {
        crate::types::TypeCode::List => {
            let elem = container.params().first()?;
            Some(format!(
                "Cannot use '{op}' operator: item of type {item} is not compatible with the element type {elem} of {container}"
            ))
        }
        crate::types::TypeCode::RangeExpr => Some(format!(
            "Cannot use '{op}' operator: item of type {item} is not compatible with a range_expr container, which holds int values"
        )),
        _ => None,
    }
}

/// Implicit coercion rules: int→float, path→string.
fn can_coerce(from: &ExprType, to: &ExprType) -> bool {
    (from.code() == crate::types::TypeCode::Int && to.code() == crate::types::TypeCode::Float)
        || (from.code() == crate::types::TypeCode::Path
            && to.code() == crate::types::TypeCode::String)
}

/// Most combinations of list forms a call is typed by; past this the
/// call is typed from the argument types as they are, without expanding
/// their forms.
const MAX_FORM_COMBINATIONS: usize = 64;

/// The type of a list concatenation (`__add__` of two lists, or of a list
/// and a `range_expr`, which concatenates as a `list[int]`) whose signature
/// leaves its result's element type unbound (`list[T3]`, `list[T2]`): the
/// common element type (2026-02 §2.1.3), by the join a list literal
/// holding both lists uses, as concatenating the values does
/// (`list[list[int]] + list[list[float]]` is `list[list[float]]`). An
/// operand that is a union of list types reads as the one list type it
/// equals (`list[string] | list[nulltype]` as `list[string | nulltype]`,
/// [`crate::types::merge_list_union`]). An operand whose element type is
/// not known (it holds `any`, `unresolved`, or a type variable) makes it
/// `list[any]`: the values decide. Any other call, or operands with no
/// common type, keep `ret`.
///
/// A call typed by forms is refined both per combination of forms and, by
/// this, for the arguments as a whole: a form with no common type
/// (`list[int] + list[string]`, a run that always fails) leaves a type
/// variable that the whole operands' join replaces
/// (`list[int | nulltype] + list[string]` is `list[string]`).
fn concat_return_type(
    name: &str,
    arg_types: &[ExprType],
    ret: ExprType,
) -> Result<ExprType, ExpressionError> {
    let as_list = |t: &ExprType| -> Result<ExprType, ExpressionError> {
        let t = match (t.code(), t.params()) {
            (crate::types::TypeCode::Unresolved, [inner]) => inner.clone(),
            _ => t.clone(),
        };
        Ok(match t.code() {
            crate::types::TypeCode::RangeExpr => ExprType::fixed(ExprType::list(ExprType::INT)),
            // An operand of unknown type, which a run that succeeds has as
            // a list of unknown elements. (Arguments' type variables reach
            // here as `any`.)
            crate::types::TypeCode::Any => ExprType::fixed(ExprType::list(ExprType::ANY)),
            crate::types::TypeCode::Union => crate::types::merge_list_union(t)?,
            _ => t,
        })
    };
    let [left, right] = arg_types else {
        return Ok(ret);
    };
    if name != "__add__" || !ret.is_symbolic() {
        return Ok(ret);
    }
    let (left, right) = (as_list(left)?, as_list(right)?);
    if !left.is_list() || !right.is_list() {
        return Ok(ret);
    }
    // `any` joins as `any`, and `unresolved` reads as its constraint: an
    // operand of unknown elements gives `list[any]`.
    fn unknown(t: &ExprType) -> bool {
        matches!(
            t.code(),
            crate::types::TypeCode::Any | crate::types::TypeCode::Unresolved
        ) || t.params().iter().any(unknown)
    }
    if unknown(&left) || unknown(&right) {
        return Ok(ExprType::fixed(ExprType::list(ExprType::ANY)));
    }
    // Joining two lists' element types can build a type deeper than either
    // side, past the limit for operands below it
    // (`concatenation_join_past_the_limit_is_an_error`).
    Ok(crate::types::join_list_element(&left, &right)?.unwrap_or(ret))
}

/// The return type of a type-only call that matched a signature as `ret`,
/// refined from the argument types: a list concatenation's element type
/// ([`concat_return_type`]); otherwise `any` when an argument's type is not
/// known (`any`; a type variable in an argument reaches typing as `any`).
/// Such an argument matches the first signature in the
/// dispatch order (`any[0]` matches `__getitem__(string, int)`), which says
/// nothing of the value a run passes, so the result may be any type.
fn refined_return_type(
    name: &str,
    arg_types: &[ExprType],
    ret: ExprType,
) -> Result<ExprType, ExpressionError> {
    let concat = concat_return_type(name, arg_types, ret.clone())?;
    if concat != ret {
        return Ok(concat);
    }
    Ok(if arg_types.iter().any(is_unknown_type) {
        ExprType::ANY
    } else {
        ret
    })
}

/// Whether an argument's type is not known: `any` (a type variable in an
/// argument reaches typing as `any`, [`ExprType::erase_type_vars`]).
fn is_unknown_type(t: &ExprType) -> bool {
    t.code() == crate::types::TypeCode::Any
}

/// The combinations of the arguments' list forms
/// ([`crate::types::list_forms`]): one argument list per way of picking a
/// form for each argument. `None` past [`MAX_FORM_COMBINATIONS`].
fn form_combinations(
    arg_types: &[ExprType],
) -> Result<Option<Vec<Vec<ExprType>>>, ExpressionError> {
    let forms = arg_types
        .iter()
        .map(crate::types::list_forms)
        .collect::<Result<Vec<_>, _>>()?;
    let Some(count) = forms
        .iter()
        .try_fold(1usize, |n, f| n.checked_mul(f.len()))
        .filter(|n| *n <= MAX_FORM_COMBINATIONS)
    else {
        return Ok(None);
    };
    Ok(Some(
        (0..count)
            .map(|i| {
                let mut rest = i;
                forms
                    .iter()
                    .map(|f| {
                        let t = f[rest % f.len()].clone();
                        rest /= f.len();
                        t
                    })
                    .collect()
            })
            .collect(),
    ))
}

/// The return type of a call with an unresolved argument, typed from the
/// argument types by the same phases [`FunctionLibrary::call`] applies
/// to values (exact, coerced, then generic) and refined by
/// [`refined_return_type`], or `None` when no signature matches.
///
/// An argument whose type is a union, or a list whose element type is
/// one, stands for one type per form (2026-02 Expression Language §1.2.1:
/// `list[int | nulltype]` is a `list[int]` or the empty `list[nulltype]`,
/// and `list[int] | list[string]` is a `list[int]` or a `list[string]`),
/// so the call is typed for each of `combinations` ([`form_combinations`]
/// of `arg_types`): the result is the union of the return types of the
/// combinations that match, a union of list types read as one list type
/// (`list[int] | list[nulltype]` is `list[int | nulltype]`). It is `None`
/// when no combination matches.
fn unresolved_return_type(
    name: &str,
    entries: &[FunctionEntry],
    combinations: &[Vec<ExprType>],
    arg_types: &[ExprType],
    skip_receiver_coercion: bool,
) -> Result<Option<ExprType>, ExpressionError> {
    let form_return_type = |args: &[ExprType]| -> Result<Option<ExprType>, ExpressionError> {
        match phase_return_type(entries, args, skip_receiver_coercion)? {
            Some(ret) => refined_return_type(name, args, ret).map(Some),
            None => Ok(None),
        }
    };
    if let [only] = combinations {
        return form_return_type(only);
    }
    let mut returns = Vec::new();
    for c in combinations {
        if let Some(r) = form_return_type(c)? {
            returns.push(r);
        }
    }
    if returns.is_empty() {
        return Ok(None);
    }
    let ret = crate::types::merge_list_union(ExprType::union(returns)?)?;
    concat_return_type(name, arg_types, ret).map(Some)
}

/// Whether `entry` has a `list[nulltype]` parameter whose argument is not
/// known to be the empty list.
///
/// Such an overload (`__getitem__(list[nulltype], int) -> noreturn`,
/// `sum(list[nulltype]) -> int`) specializes a general one for the empty
/// list. Signature matching lets an argument of unknown element type
/// (`list[T3]`, `list[any]`, `any`) match it, but only an argument that is
/// the empty list selects it at run time; any other may be non-empty and
/// takes the general overload. So at the type level it applies only to an
/// argument of type `list[nulltype]` — the empty form of a list with a
/// union element type, or an empty literal.
fn empty_list_overload_mismatch(entry: &FunctionEntry, arg_types: &[ExprType]) -> bool {
    static EMPTY: std::sync::LazyLock<ExprType> =
        std::sync::LazyLock::new(|| ExprType::fixed(ExprType::list(ExprType::NULLTYPE)));
    let empty = &*EMPTY;
    entry
        .signature
        .sig_params()
        .iter()
        .zip(arg_types)
        .any(|(p, a)| p == empty && a != empty)
}

/// The return type of the first signature the dispatch phases match for
/// `arg_types`, applied to types, joined with those of the signatures with
/// the same parameters ([`same_parameters_overloads_return_type`]).
fn phase_return_type(
    entries: &[FunctionEntry],
    arg_types: &[ExprType],
    skip_receiver_coercion: bool,
) -> Result<Option<ExprType>, ExpressionError> {
    let entries: Vec<&FunctionEntry> = entries
        .iter()
        .filter(|e| !empty_list_overload_mismatch(e, arg_types))
        .collect();
    let entries = entries.as_slice();
    let no_bindings = HashMap::new();
    // Phase 1: exact match (non-generic)
    for entry in entries {
        if !entry.signature.is_symbolic() && entry.signature.match_call(arg_types).is_some() {
            return same_parameters_overloads_return_type(
                entries.iter().copied(),
                entry,
                &no_bindings,
            )
            .map(Some);
        }
    }
    // Phase 2: coerced match (non-generic)
    for entry in entries {
        if !entry.signature.is_symbolic()
            && try_coerce_types(
                arg_types,
                entry.signature.sig_params(),
                skip_receiver_coercion,
            )
            .is_some()
        {
            return same_parameters_overloads_return_type(
                entries.iter().copied(),
                entry,
                &no_bindings,
            )
            .map(Some);
        }
    }
    // Phase 3: generic match, then generic with coercion
    for entry in entries {
        if !entry.signature.is_symbolic() {
            continue;
        }
        if let Some(bindings) = entry.signature.match_call(arg_types) {
            return same_parameters_overloads_return_type(
                entries.iter().copied(),
                entry,
                &bindings,
            )
            .map(Some);
        }
        if let Some(coerced) = try_coerce_types(
            arg_types,
            entry.signature.sig_params(),
            skip_receiver_coercion,
        ) {
            if let Some(bindings) = entry.signature.match_call(&coerced) {
                return same_parameters_overloads_return_type(
                    entries.iter().copied(),
                    entry,
                    &bindings,
                )
                .map(Some);
            }
        }
    }
    Ok(None)
}

/// The return type of the overload `chosen` with `bindings`, joined with
/// those of the other overloads in `entries` that have the same parameters.
/// Dispatch cannot choose between such overloads from the argument types,
/// so a run may return any of them: `re_findall` gives a `list[string]` or a
/// `list[list[string]]` depending on the pattern's groups (2026-02 §2.2.5,
/// which types it `list[string] | list[list[string]]`). Static typing of a
/// call takes the first overload that matches, in [`phase_return_type`] and
/// in [`FunctionLibrary::derive_return_type`], and
/// [`FunctionLibrary::make_unresolved`] types a concrete call by its
/// overload; all three join through this.
///
/// Returns [`ExpressionErrorKind::TypeTooDeep`] if a return type would be
/// deeper than [`MAX_TYPE_DEPTH`](crate::MAX_TYPE_DEPTH).
fn same_parameters_overloads_return_type<'e>(
    entries: impl IntoIterator<Item = &'e FunctionEntry>,
    chosen: &FunctionEntry,
    bindings: &HashMap<crate::types::TypeCode, ExprType>,
) -> Result<ExprType, ExpressionError> {
    let params = chosen.signature.sig_params();
    let mut returns = vec![chosen.signature.sig_return().substitute(bindings)?];
    for entry in entries {
        if std::ptr::eq(entry, chosen) || entry.signature.sig_params() != params {
            continue;
        }
        let ret = entry.signature.sig_return().substitute(bindings)?;
        if !returns.contains(&ret) {
            returns.push(ret);
        }
    }
    if returns.len() == 1 {
        Ok(returns.remove(0))
    } else {
        ExprType::union(returns)
    }
}

/// Try to coerce argument types to match parameter types.
fn try_coerce_types(
    arg_types: &[ExprType],
    param_types: &[ExprType],
    skip_first: bool,
) -> Option<Vec<ExprType>> {
    if arg_types.len() != param_types.len() {
        return None;
    }
    let mut coerced = Vec::with_capacity(arg_types.len());
    for (i, (at, pt)) in arg_types.iter().zip(param_types.iter()).enumerate() {
        if at == pt || pt.code() == crate::types::TypeCode::Any {
            coerced.push(at.clone());
        } else if can_coerce(at, pt) && !(skip_first && i == 0) {
            coerced.push(pt.clone());
        } else if pt.is_symbolic() {
            coerced.push(at.clone());
        } else {
            return None;
        }
    }
    Some(coerced)
}

/// Try to coerce argument values to match parameter types.
fn try_coerce_args(
    args: &[ExprValue],
    arg_types: &[ExprType],
    param_types: &[ExprType],
    skip_first: bool,
) -> Option<Vec<ExprValue>> {
    if args.len() != param_types.len() {
        return None;
    }
    let mut coerced = Vec::with_capacity(args.len());
    let mut any_changed = false;
    for (i, (at, pt)) in arg_types.iter().zip(param_types.iter()).enumerate() {
        if at == pt {
            coerced.push(args[i].clone());
        } else if can_coerce(at, pt) && !(skip_first && i == 0) {
            any_changed = true;
            match (&args[i], pt.code()) {
                (ExprValue::Int(v), crate::types::TypeCode::Float) => {
                    coerced.push(ExprValue::Float(
                        crate::value::Float64::new(*v as f64).unwrap(),
                    ));
                }
                (ExprValue::Path { value, .. }, crate::types::TypeCode::String) => {
                    coerced.push(ExprValue::String(value.clone()));
                }
                _ => return None,
            }
        } else {
            return None;
        }
    }
    if any_changed {
        Some(coerced)
    } else {
        None
    }
}

/// Coerce values to match target types (for generic dispatch after type matching).
fn coerce_values(args: &[ExprValue], target_types: &[ExprType]) -> Vec<ExprValue> {
    args.iter()
        .zip(target_types.iter())
        .map(|(a, t)| {
            if can_coerce(&a.expr_type(), t) {
                match (a, t.code()) {
                    (ExprValue::Int(v), crate::types::TypeCode::Float) => {
                        ExprValue::Float(crate::value::Float64::new(*v as f64).unwrap())
                    }
                    (ExprValue::Path { value, .. }, crate::types::TypeCode::String) => {
                        ExprValue::String(value.clone())
                    }
                    _ => a.clone(),
                }
            } else {
                a.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ExprType;

    fn dummy_impl(
        _ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        Ok(args.first().cloned().unwrap_or(ExprValue::Null))
    }

    #[test]
    fn register_and_get() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("len", "(string) -> int", dummy_impl)
            .unwrap();
        lib.register_sig("len", "(list[T1]) -> int", dummy_impl)
            .unwrap();
        assert_eq!(lib.get_signatures("len").len(), 2);
        assert_eq!(lib.get_signatures("missing").len(), 0);
    }

    #[test]
    fn merge_libraries() {
        let mut a = FunctionLibrary::new();
        a.register_sig("foo", "(int) -> int", dummy_impl).unwrap();
        let mut b = FunctionLibrary::new();
        b.register_sig("bar", "(string) -> string", dummy_impl)
            .unwrap();
        b.register_sig("foo", "(float) -> float", dummy_impl)
            .unwrap();
        let merged = a.merge(b);
        assert_eq!(merged.get_signatures("foo").len(), 2);
        assert_eq!(merged.get_signatures("bar").len(), 1);
    }

    #[test]
    fn register_sig_parses() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__getitem__", "(list[T1], int) -> T1", dummy_impl)
            .unwrap();
        let sigs = lib.get_signatures("__getitem__");
        assert_eq!(sigs.len(), 1);
        assert!(sigs[0].signature.is_symbolic());
    }

    #[test]
    fn function_names() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("alpha", "(int) -> int", dummy_impl)
            .unwrap();
        lib.register_sig("beta", "(int) -> int", dummy_impl)
            .unwrap();
        let names: Vec<&str> = lib.function_names().collect();
        assert!(names.contains(&"alpha"));
        assert!(names.contains(&"beta"));
    }

    // -- Dispatch tests --

    struct MockCtx;
    impl EvalContext for MockCtx {
        fn path_format(&self) -> crate::path_mapping::PathFormat {
            crate::path_mapping::PathFormat::Posix
        }
        fn count_op(&mut self) -> Result<(), ExpressionError> {
            Ok(())
        }
        fn count_ops(&mut self, _n: usize) -> Result<(), ExpressionError> {
            Ok(())
        }
        fn count_string_ops(&mut self, _len: usize) -> Result<(), ExpressionError> {
            Ok(())
        }
        fn check_memory(&self, _bytes: usize) -> Result<(), ExpressionError> {
            Ok(())
        }
    }

    fn add_int(
        _ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        match (&args[0], &args[1]) {
            (ExprValue::Int(a), ExprValue::Int(b)) => Ok(ExprValue::Int(a + b)),
            _ => Err(ExpressionError::type_error("type error")),
        }
    }

    fn add_float(
        _ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        match (&args[0], &args[1]) {
            (ExprValue::Float(a), ExprValue::Float(b)) => Ok(ExprValue::Float(
                crate::value::Float64::new(a.value() + b.value())?,
            )),
            _ => Err(ExpressionError::type_error("type error")),
        }
    }

    fn list_len(
        _ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        Ok(ExprValue::Int(args[0].list_len().unwrap_or(0) as i64))
    }

    #[test]
    fn dispatch_exact_match() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(int, int) -> int", add_int)
            .unwrap();
        lib.register_sig("__add__", "(float, float) -> float", add_float)
            .unwrap();
        let mut ctx = MockCtx;
        let r = lib
            .call("__add__", &[ExprValue::Int(2), ExprValue::Int(3)], &mut ctx)
            .unwrap();
        assert_eq!(r, ExprValue::Int(5));
    }

    #[test]
    fn dispatch_coerced_match() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(float, float) -> float", add_float)
            .unwrap();
        let mut ctx = MockCtx;
        // int + float → coerce int to float
        let r = lib
            .call(
                "__add__",
                &[
                    ExprValue::Int(2),
                    ExprValue::Float(crate::value::Float64::new(3.0).unwrap()),
                ],
                &mut ctx,
            )
            .unwrap();
        assert!(matches!(r, ExprValue::Float(_)));
    }

    #[test]
    fn dispatch_generic_match() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("len", "(list[T1]) -> int", list_len)
            .unwrap();
        let mut ctx = MockCtx;
        let list = ExprValue::make_list(vec![ExprValue::Int(1), ExprValue::Int(2)], ExprType::INT)
            .unwrap();
        let r = lib.call("len", &[list], &mut ctx).unwrap();
        assert_eq!(r, ExprValue::Int(2));
    }

    #[test]
    fn dispatch_unresolved_returns_unresolved() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(int, int) -> int", add_int)
            .unwrap();
        let mut ctx = MockCtx;
        let r = lib
            .call(
                "__add__",
                &[ExprValue::unresolved(ExprType::INT), ExprValue::Int(1)],
                &mut ctx,
            )
            .unwrap();
        assert!(r.is_unresolved());
        assert_eq!(r.expr_type(), ExprType::unresolved(ExprType::INT).unwrap());
    }

    #[test]
    fn dispatch_no_match_errors() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(int, int) -> int", add_int)
            .unwrap();
        let mut ctx = MockCtx;
        let r = lib.call(
            "__add__",
            &[ExprValue::String("a".into()), ExprValue::Int(1)],
            &mut ctx,
        );
        assert!(r.is_err());
    }

    #[test]
    fn dispatch_unknown_function_errors() {
        let lib = FunctionLibrary::new();
        let mut ctx = MockCtx;
        let r = lib.call("nonexistent", &[ExprValue::Int(1)], &mut ctx);
        assert!(r.is_err());
    }

    #[test]
    fn derive_return_type_exact() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(int, int) -> int", add_int)
            .unwrap();
        assert_eq!(
            lib.derive_return_type("__add__", &[ExprType::INT, ExprType::INT])
                .unwrap(),
            Some(ExprType::INT)
        );
    }

    #[test]
    fn overloads_with_the_same_parameters_type_a_call_with_every_return_type() {
        // `re_findall` returns `list[string]` or `list[list[string]]`
        // depending on the pattern; dispatch cannot tell from the argument
        // types, so the call is typed with both, whether static typing
        // derives it or calls it with an unresolved argument, exactly,
        // with a coercion (`path` to `string`), or generically.
        let mut lib = FunctionLibrary::new();
        lib.register_sig("f", "(string, string) -> list[string]", dummy_impl)
            .unwrap();
        lib.register_sig("f", "(string, string) -> list[list[string]]", dummy_impl)
            .unwrap();
        lib.register_sig("f", "(int) -> int", dummy_impl).unwrap();
        lib.register_sig("g", "(list[T1]) -> T1", dummy_impl)
            .unwrap();
        lib.register_sig("g", "(list[T1]) -> list[T1]", dummy_impl)
            .unwrap();
        lib.register_sig("h", "(list[T1], string) -> T1", dummy_impl)
            .unwrap();
        lib.register_sig("h", "(list[T1], string) -> list[T1]", dummy_impl)
            .unwrap();
        let both = ExprType::parse("list[string] | list[list[string]]").unwrap();
        for args in [
            [ExprType::STRING, ExprType::STRING],
            [ExprType::PATH, ExprType::STRING],
        ] {
            assert_eq!(
                lib.derive_return_type("f", &args).unwrap(),
                Some(both.clone()),
                "{args:?}"
            );
            let unresolved: Vec<ExprValue> =
                args.iter().cloned().map(ExprValue::unresolved).collect();
            assert_eq!(
                lib.call("f", &unresolved, &mut MockCtx)
                    .unwrap()
                    .expr_type(),
                ExprType::fixed(ExprType::unresolved(both.clone())),
                "{args:?}"
            );
        }
        // A different parameter list is not joined.
        assert_eq!(
            lib.derive_return_type("f", &[ExprType::INT]).unwrap(),
            Some(ExprType::INT)
        );
        let list_int = ExprType::list(ExprType::INT).unwrap();
        let generic = ExprType::parse("int | list[int]").unwrap();
        assert_eq!(
            lib.derive_return_type("g", std::slice::from_ref(&list_int))
                .unwrap(),
            Some(generic.clone())
        );
        assert_eq!(
            lib.call(
                "g",
                &[ExprValue::unresolved(list_int.clone())],
                &mut MockCtx
            )
            .unwrap()
            .expr_type(),
            ExprType::fixed(ExprType::unresolved(generic.clone()))
        );
        // Generic with a coercion (`path` to `string`).
        let h_args = [list_int, ExprType::PATH];
        assert_eq!(
            lib.derive_return_type("h", &h_args).unwrap(),
            Some(generic.clone())
        );
        let unresolved: Vec<ExprValue> =
            h_args.iter().cloned().map(ExprValue::unresolved).collect();
        assert_eq!(
            lib.call("h", &unresolved, &mut MockCtx)
                .unwrap()
                .expr_type(),
            ExprType::fixed(ExprType::unresolved(generic))
        );
    }

    #[test]
    fn make_unresolved_joins_overloads_with_the_same_parameters() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("f", "(string) -> list[string]", dummy_impl)
            .unwrap();
        lib.register_sig("f", "(string) -> list[list[string]]", dummy_impl)
            .unwrap();
        lib.register_sig("f", "(int) -> int", dummy_impl).unwrap();
        lib.make_unresolved("f", |_| true);
        let call = |arg: ExprValue| lib.call("f", &[arg], &mut MockCtx).unwrap().expr_type();
        assert_eq!(
            call(ExprValue::String("a".into())),
            ExprType::fixed(ExprType::unresolved(
                ExprType::parse("list[string] | list[list[string]]").unwrap()
            ))
        );
        assert_eq!(
            call(ExprValue::Int(1)),
            ExprType::fixed(ExprType::unresolved(ExprType::INT))
        );
    }

    #[test]
    fn derive_return_type_generic() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__getitem__", "(list[T1], int) -> T1", dummy_impl)
            .unwrap();
        assert_eq!(
            lib.derive_return_type(
                "__getitem__",
                &[ExprType::list(ExprType::STRING).unwrap(), ExprType::INT]
            )
            .unwrap(),
            Some(ExprType::STRING)
        );
    }

    #[test]
    fn derive_return_type_coerced() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(float, float) -> float", add_float)
            .unwrap();
        // int + float → coerce → float
        assert_eq!(
            lib.derive_return_type("__add__", &[ExprType::INT, ExprType::FLOAT])
                .unwrap(),
            Some(ExprType::FLOAT)
        );
    }

    #[test]
    fn derive_return_type_union_args() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__add__", "(int, int) -> int", add_int)
            .unwrap();
        lib.register_sig("__add__", "(float, float) -> float", add_float)
            .unwrap();
        // (int | float) + int → int (from int+int) | float (from float coerced)
        let union_arg = ExprType::union(vec![ExprType::INT, ExprType::FLOAT]).unwrap();
        let result = lib
            .derive_return_type("__add__", &[union_arg, ExprType::INT])
            .unwrap()
            .unwrap();
        assert_eq!(
            result,
            ExprType::union(vec![ExprType::INT, ExprType::FLOAT]).unwrap()
        );
    }

    #[test]
    fn derive_return_type_union_collapses_to_single() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("len", "(string) -> int", dummy_impl)
            .unwrap();
        lib.register_sig("len", "(list[T1]) -> int", dummy_impl)
            .unwrap();
        // len(string | list[int]) → int (both return int)
        let union_arg = ExprType::union(vec![
            ExprType::STRING,
            ExprType::list(ExprType::INT).unwrap(),
        ])
        .unwrap();
        assert_eq!(
            lib.derive_return_type("len", &[union_arg]).unwrap(),
            Some(ExprType::INT)
        );
    }

    #[test]
    fn derive_return_type_types_every_combination_of_forms() {
        // Each argument with several forms (a union, or a list with a union
        // element type) multiplies the combinations, and each combination
        // picks one form per argument.
        let tp = |s: &str| ExprType::parse(s).unwrap();
        let mut lib = FunctionLibrary::new();
        lib.register_sig("f", "(int, list[int]) -> int", dummy_impl)
            .unwrap();
        lib.register_sig("f", "(int, list[string]) -> string", dummy_impl)
            .unwrap();
        // A later argument's forms.
        assert_eq!(
            lib.derive_return_type("f", &[ExprType::INT, tp("list[int | string]")])
                .unwrap(),
            Some(tp("int | string"))
        );
        let mut lib = FunctionLibrary::new();
        for sig in [
            "(list[int], list[int]) -> int",
            "(list[int], list[string]) -> string",
            "(list[string], list[int]) -> path",
            "(list[string], list[string]) -> bool",
        ] {
            lib.register_sig("g", sig, dummy_impl).unwrap();
        }
        // Two arguments of two forms each: all four combinations.
        assert_eq!(
            lib.derive_return_type(
                "g",
                &[tp("list[int | string]"), tp("list[int] | list[string]")]
            )
            .unwrap(),
            Some(tp("bool | int | path | string"))
        );
        // Combinations that match no signature contribute nothing.
        assert_eq!(
            lib.derive_return_type("g", &[tp("list[int] | int"), tp("list[string] | path")])
                .unwrap(),
            Some(ExprType::STRING)
        );
    }

    #[test]
    fn derive_return_type_refines_only_list_concatenation() {
        // A function other than `__add__` whose return type leaves a type
        // variable unbound keeps it: only concatenation takes the operands'
        // common element type.
        let mut lib = FunctionLibrary::new();
        lib.register_sig("h", "(list[T1], list[T2]) -> list[T3]", dummy_impl)
            .unwrap();
        assert_eq!(
            lib.derive_return_type(
                "h",
                &[
                    ExprType::list(ExprType::INT).unwrap(),
                    ExprType::list(ExprType::FLOAT).unwrap()
                ]
            )
            .unwrap(),
            Some(ExprType::parse("list[T3]").unwrap())
        );
    }

    #[test]
    fn derive_return_type_past_the_form_cap_coerces_union_members() {
        // Past 64 combinations of forms, a union argument is typed by every
        // signature one of its members matches, each member also standing
        // for the type it coerces to (`int` as `float`, `path` as
        // `string`). Five members, three arguments: 125 combinations.
        let tp = |s: &str| ExprType::parse(s).unwrap();
        let mut lib = FunctionLibrary::new();
        lib.register_sig("f", "(float, float, float) -> float", dummy_impl)
            .unwrap();
        lib.register_sig("g", "(string, string, string) -> string", dummy_impl)
            .unwrap();
        let u = tp("int | bool | list[int] | range_expr | list[string]");
        assert_eq!(
            lib.derive_return_type("f", &[u.clone(), u.clone(), u])
                .unwrap(),
            Some(ExprType::FLOAT)
        );
        let p = tp("path | bool | list[int] | range_expr | list[string]");
        assert_eq!(
            lib.derive_return_type("g", &[p.clone(), p.clone(), p])
                .unwrap(),
            Some(ExprType::STRING)
        );
    }

    #[test]
    fn get_property_type_path() {
        let mut lib = FunctionLibrary::new();
        lib.register_sig("__property_name__", "(path) -> string", dummy_impl)
            .unwrap();
        lib.register_sig("__property_parent__", "(path) -> path", dummy_impl)
            .unwrap();
        assert_eq!(
            lib.get_property_type(&ExprType::PATH, "name").unwrap(),
            Some(ExprType::STRING)
        );
        assert_eq!(
            lib.get_property_type(&ExprType::PATH, "parent").unwrap(),
            Some(ExprType::PATH)
        );
        assert_eq!(lib.get_property_type(&ExprType::INT, "name").unwrap(), None);
    }
}
