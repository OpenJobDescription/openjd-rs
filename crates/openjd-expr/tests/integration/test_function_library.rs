// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Tests for FunctionLibrary public API: dispatch phases, error messages,
//! method vs function coercion, host context, and type derivation.

use openjd_expr::function_library::{EvalContext, FunctionLibrary, PortableRegex};
use openjd_expr::value::Float64;
use openjd_expr::*;

// ── Helpers ──

fn eval(expr: &str) -> ExprValue {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(&SymbolTable::new()))
        .unwrap()
}

#[allow(dead_code)]
fn eval_with(expr: &str, st: &SymbolTable) -> ExprValue {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(st))
        .unwrap()
}

#[allow(dead_code)]
fn eval_err_with(expr: &str, st: &SymbolTable) -> String {
    ParsedExpression::new(expr)
        .and_then(|p| p.evaluate(st))
        .unwrap_err()
        .to_string()
}

struct MockCtx;
impl EvalContext for MockCtx {
    fn path_format(&self) -> PathFormat {
        PathFormat::Posix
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

fn custom_add(
    _ctx: &mut dyn EvalContext,
    args: &[ExprValue],
) -> Result<ExprValue, ExpressionError> {
    match (&args[0], &args[1]) {
        (ExprValue::Int(a), ExprValue::Int(b)) => Ok(ExprValue::Int(a * 100 + b)),
        _ => Err(ExpressionError::new("custom_add requires ints")),
    }
}

fn identity(_ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
    Ok(args[0].clone())
}

fn add_float(_ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
    match (&args[0], &args[1]) {
        (ExprValue::Float(a), ExprValue::Float(b)) => {
            Ok(ExprValue::Float(Float64::new(a.value() + b.value())?))
        }
        _ => Err(ExpressionError::type_error("type error")),
    }
}

// ── Evaluator integration (original 2 tests) ──

#[test]
fn library_function_called_from_evaluator() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("custom_add", "(int, int) -> int", custom_add)
        .unwrap();

    let parsed = ParsedExpression::new("custom_add(3, 7)").unwrap();
    let st = SymbolTable::new();
    let result = parsed.with_library(&lib).evaluate(&[&st]).unwrap();
    assert_eq!(result, ExprValue::Int(307));
}

#[test]
fn library_function_with_unresolved() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("custom_add", "(int, int) -> int", custom_add)
        .unwrap();

    let mut st = SymbolTable::new();
    st.set("X", ExprValue::unresolved(ExprType::INT)).unwrap();
    let parsed = ParsedExpression::new("custom_add(X, 7)").unwrap();
    let result = parsed.with_library(&lib).evaluate(&[&st]).unwrap();
    assert!(result.is_unresolved());
    assert_eq!(
        result.expr_type(),
        ExprType::unresolved(ExprType::INT).unwrap()
    );
}

// ── 3-phase dispatch via call() ──

#[test]
fn phase1_exact_match_preferred_over_coercion() {
    // When both exact and coerced matches exist, exact wins
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int, int) -> int", custom_add)
        .unwrap(); // exact: returns a*100+b
    lib.register_sig("f", "(float, float) -> float", add_float)
        .unwrap(); // coerced would go here
    let mut ctx = MockCtx;
    let r = lib
        .call("f", &[ExprValue::Int(2), ExprValue::Int(3)], &mut ctx)
        .unwrap();
    assert_eq!(r, ExprValue::Int(203)); // proves exact match ran, not coerced
}

#[test]
fn phase2_coercion_int_to_float() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(float, float) -> float", add_float)
        .unwrap();
    let mut ctx = MockCtx;
    // No exact (int,int) match → coerce both ints to float
    let r = lib
        .call("f", &[ExprValue::Int(2), ExprValue::Int(3)], &mut ctx)
        .unwrap();
    assert_eq!(r, ExprValue::Float(Float64::new(5.0).unwrap()));
}

#[test]
fn phase2_coercion_path_to_string() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(string) -> string", identity)
        .unwrap();
    let mut ctx = MockCtx;
    let path = ExprValue::new_path("/tmp/test", PathFormat::Posix);
    let r = lib.call("f", &[path], &mut ctx).unwrap();
    assert_eq!(r, ExprValue::String("/tmp/test".into()));
}

#[test]
fn phase3_generic_match() {
    fn first(_ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        args[0]
            .list_get(0)
            .ok_or_else(|| ExpressionError::new("empty"))
    }
    let mut lib = FunctionLibrary::new();
    lib.register_sig("first", "(list[T1]) -> T1", first)
        .unwrap();
    let mut ctx = MockCtx;
    let list = ExprValue::make_list(vec![ExprValue::Int(42)], ExprType::INT).unwrap();
    let r = lib.call("first", &[list], &mut ctx).unwrap();
    assert_eq!(r, ExprValue::Int(42));
}

#[test]
fn phase3_generic_with_coercion() {
    // Generic signature where arg needs coercion before matching
    fn list_of(
        _ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        ExprValue::make_list(vec![args[0].clone()], args[0].expr_type())
    }
    let mut lib = FunctionLibrary::new();
    // Only accepts (float) → list[float], but we'll pass int
    lib.register_sig("list_of", "(float) -> list[float]", list_of)
        .unwrap();
    let mut ctx = MockCtx;
    let r = lib.call("list_of", &[ExprValue::Int(5)], &mut ctx).unwrap();
    assert!(r.is_list());
}

// ── call_method: skip receiver coercion ──

#[test]
fn call_method_skips_receiver_coercion() {
    // Method call should NOT coerce the receiver (first arg)
    let mut lib = FunctionLibrary::new();
    lib.register_sig("upper", "(string) -> string", identity)
        .unwrap();
    let mut ctx = MockCtx;
    // path.upper() as method → should fail because path receiver can't be coerced
    let path = ExprValue::new_path("/tmp", PathFormat::Posix);
    let r = lib.call_method("upper", &[path], &mut ctx);
    assert!(r.is_err());
    assert!(r
        .unwrap_err()
        .to_string()
        .contains("not available for path"));
}

#[test]
fn call_method_coerces_non_receiver_args() {
    // Method call SHOULD coerce non-receiver args
    fn concat(
        _ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        match (&args[0], &args[1]) {
            (ExprValue::String(a), ExprValue::String(b)) => {
                Ok(ExprValue::String(format!("{a}{b}")))
            }
            _ => Err(ExpressionError::type_error("type error")),
        }
    }
    let mut lib = FunctionLibrary::new();
    lib.register_sig("concat", "(string, string) -> string", concat)
        .unwrap();
    let mut ctx = MockCtx;
    // "hello".concat(path) → path coerced to string for second arg
    let path = ExprValue::new_path("/tmp", PathFormat::Posix);
    let r = lib
        .call_method(
            "concat",
            &[ExprValue::String("hello".into()), path],
            &mut ctx,
        )
        .unwrap();
    assert_eq!(r, ExprValue::String("hello/tmp".into()));
}

#[test]
fn call_as_function_coerces_all_args() {
    // Function call (not method) SHOULD coerce all args including first
    let mut lib = FunctionLibrary::new();
    lib.register_sig("upper", "(string) -> string", identity)
        .unwrap();
    let mut ctx = MockCtx;
    let path = ExprValue::new_path("/tmp", PathFormat::Posix);
    let r = lib.call("upper", &[path], &mut ctx).unwrap();
    assert_eq!(r, ExprValue::String("/tmp".into()));
}

// ── Error messages ──

#[test]
fn error_wrong_arg_count() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int, int) -> int", custom_add)
        .unwrap();
    let mut ctx = MockCtx;
    let e = lib
        .call("f", &[ExprValue::Int(1)], &mut ctx)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("takes 2") && e.contains("1 were given"),
        "got: {e}"
    );
}

#[test]
fn error_wrong_arg_count_multiple_arities() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int) -> int", identity).unwrap();
    lib.register_sig("f", "(int, int, int) -> int", identity)
        .unwrap();
    let mut ctx = MockCtx;
    let e = lib
        .call("f", &[ExprValue::Int(1), ExprValue::Int(2)], &mut ctx)
        .unwrap_err()
        .to_string();
    assert!(e.contains("1, 3") && e.contains("2 were given"), "got: {e}");
}

#[test]
fn error_unknown_function() {
    let lib = FunctionLibrary::new();
    let mut ctx = MockCtx;
    let e = lib
        .call("nonexistent", &[ExprValue::Int(1)], &mut ctx)
        .unwrap_err()
        .to_string();
    assert!(e.contains("nonexistent"), "got: {e}");
}

#[test]
fn error_operator_type_mismatch() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("__add__", "(int, int) -> int", custom_add)
        .unwrap();
    let mut ctx = MockCtx;
    let e = lib
        .call(
            "__add__",
            &[ExprValue::String("a".into()), ExprValue::Int(1)],
            &mut ctx,
        )
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("'+'") && e.contains("string") && e.contains("int"),
        "got: {e}"
    );
}

#[test]
fn error_method_wrong_receiver_type() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("upper", "(string) -> string", identity)
        .unwrap();
    let mut ctx = MockCtx;
    let e = lib
        .call_method("upper", &[ExprValue::Int(42)], &mut ctx)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("not available for int") && e.contains("string"),
        "got: {e}"
    );
}

#[test]
fn error_no_matching_signature() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int) -> int", identity).unwrap();
    let mut ctx = MockCtx;
    let e = lib
        .call("f", &[ExprValue::String("x".into())], &mut ctx)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("No matching signature") && e.contains("f(string)"),
        "got: {e}"
    );
}

// ── Unresolved dispatch ──

#[test]
fn unresolved_exact_match_returns_unresolved() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int, int) -> string", identity)
        .unwrap();
    let mut ctx = MockCtx;
    let r = lib
        .call(
            "f",
            &[ExprValue::unresolved(ExprType::INT), ExprValue::Int(1)],
            &mut ctx,
        )
        .unwrap();
    assert!(r.is_unresolved());
    assert_eq!(
        r.expr_type(),
        ExprType::unresolved(ExprType::STRING).unwrap()
    );
}

#[test]
fn unresolved_coerced_match_returns_unresolved() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(float, float) -> float", add_float)
        .unwrap();
    let mut ctx = MockCtx;
    // unresolved(int) + float → coerce → unresolved(float)
    let r = lib
        .call(
            "f",
            &[
                ExprValue::unresolved(ExprType::INT),
                ExprValue::Float(Float64::new(1.0).unwrap()),
            ],
            &mut ctx,
        )
        .unwrap();
    assert!(r.is_unresolved());
    assert_eq!(
        r.expr_type(),
        ExprType::unresolved(ExprType::FLOAT).unwrap()
    );
}

#[test]
fn unresolved_generic_returns_substituted_type() {
    fn first(_ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        Ok(args[0].clone())
    }
    let mut lib = FunctionLibrary::new();
    lib.register_sig("first", "(list[T1]) -> T1", first)
        .unwrap();
    let mut ctx = MockCtx;
    let r = lib
        .call(
            "first",
            &[ExprValue::unresolved(
                ExprType::list(ExprType::STRING).unwrap(),
            )],
            &mut ctx,
        )
        .unwrap();
    assert!(r.is_unresolved());
    assert_eq!(
        r.expr_type(),
        ExprType::unresolved(ExprType::STRING).unwrap()
    );
}

// ── derive_return_type ──

#[test]
fn derive_return_type_no_match_returns_none() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int) -> int", identity).unwrap();
    assert_eq!(
        lib.derive_return_type("f", &[ExprType::STRING]).unwrap(),
        None
    );
}

#[test]
fn derive_return_type_unknown_function_returns_none() {
    let lib = FunctionLibrary::new();
    assert_eq!(
        lib.derive_return_type("nonexistent", &[ExprType::INT])
            .unwrap(),
        None
    );
}

#[test]
fn derive_return_type_with_coercion() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(float) -> float", identity).unwrap();
    // int → coerce to float
    assert_eq!(
        lib.derive_return_type("f", &[ExprType::INT]).unwrap(),
        Some(ExprType::FLOAT)
    );
}

#[test]
fn derive_return_type_generic_substitution() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("first", "(list[T1]) -> T1", identity)
        .unwrap();
    assert_eq!(
        lib.derive_return_type("first", &[ExprType::list(ExprType::PATH).unwrap()])
            .unwrap(),
        Some(ExprType::PATH)
    );
}

#[test]
fn derive_return_type_union_expansion() {
    let mut lib = FunctionLibrary::new();
    lib.register_sig("f", "(int) -> string", identity).unwrap();
    lib.register_sig("f", "(float) -> path", identity).unwrap();
    let union_arg = ExprType::union(vec![ExprType::INT, ExprType::FLOAT]).unwrap();
    let result = lib.derive_return_type("f", &[union_arg]).unwrap().unwrap();
    assert_eq!(
        result,
        ExprType::union(vec![ExprType::PATH, ExprType::STRING]).unwrap()
    );
}

// ── host context ──

#[test]
fn with_host_context_enables_apply_path_mapping() {
    let lib = FunctionLibrary::for_profile(&ExprProfile::current().with_host_context(
        HostContext::with_rules(Vec::<openjd_expr::PathMappingRule>::new()).unwrap(),
    ));
    assert!(!lib.get_signatures("apply_path_mapping").is_empty());
}

#[test]
fn without_host_context_no_apply_path_mapping() {
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    assert!(lib.get_signatures("apply_path_mapping").is_empty());
}

#[test]
fn with_unresolved_host_context_has_signatures() {
    let lib = FunctionLibrary::for_profile(
        &ExprProfile::current().with_host_context(HostContext::Unresolved),
    );
    assert!(!lib.get_signatures("apply_path_mapping").is_empty());
}

// ── merge ──

#[test]
fn merge_combines_overloads() {
    let mut a = FunctionLibrary::new();
    a.register_sig("f", "(int) -> int", identity).unwrap();
    let mut b = FunctionLibrary::new();
    b.register_sig("f", "(string) -> string", identity).unwrap();
    let merged = a.merge(b);
    assert_eq!(merged.get_signatures("f").len(), 2);
}

#[test]
fn merge_preserves_distinct_functions() {
    let mut a = FunctionLibrary::new();
    a.register_sig("foo", "(int) -> int", identity).unwrap();
    let mut b = FunctionLibrary::new();
    b.register_sig("bar", "(int) -> int", identity).unwrap();
    let merged = a.merge(b);
    assert_eq!(merged.get_signatures("foo").len(), 1);
    assert_eq!(merged.get_signatures("bar").len(), 1);
}

// ── End-to-end dispatch through evaluator ──

#[test]
fn evaluator_method_call_skips_receiver_coercion() {
    // path.startswith() should fail — startswith is for string, not path
    let mut st = SymbolTable::new();
    st.set("P", ExprValue::new_path("/tmp/test", PathFormat::Posix))
        .unwrap();
    let parsed = ParsedExpression::new("P.startswith('/tmp')").unwrap();
    let symtabs = [&st];
    let e = parsed
        .with_path_format(PathFormat::Posix)
        .evaluate(&symtabs)
        .unwrap_err()
        .to_string();
    assert!(e.contains("not available for path"), "got: {e}");
}

#[test]
fn evaluator_function_call_coerces_path_to_string() {
    // startswith(path, str) as function call should coerce path → string
    let mut st = SymbolTable::new();
    st.set("P", ExprValue::new_path("/tmp/test", PathFormat::Posix))
        .unwrap();
    let parsed = ParsedExpression::new("startswith(P, '/tmp')").unwrap();
    assert_eq!(
        parsed
            .with_path_format(PathFormat::Posix)
            .evaluate(&[&st])
            .unwrap(),
        ExprValue::Bool(true)
    );
}

#[test]
fn evaluator_int_float_coercion_in_arithmetic() {
    // 1 + 2.5 → coerce int to float
    assert_eq!(
        eval("1 + 2.5"),
        ExprValue::Float(Float64::new(3.5).unwrap())
    );
}

#[test]
fn evaluator_multiple_overloads_select_correct() {
    // len() works on string, list, path, range — each is a different overload
    assert_eq!(eval("len('hello')"), ExprValue::Int(5));
    assert_eq!(eval("len([1, 2, 3])"), ExprValue::Int(3));
    assert_eq!(eval("len(range_expr('1-10'))"), ExprValue::Int(10));
}

// ── Refactor coverage: closure-based function registration ──

#[test]
fn register_accepts_bare_fn() {
    // Bare `fn` still works unchanged.
    fn double_int(_: &mut dyn EvalContext, a: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        match &a[0] {
            ExprValue::Int(n) => Ok(ExprValue::Int(n * 2)),
            _ => Err(ExpressionError::type_error("expected int")),
        }
    }

    let mut lib = FunctionLibrary::new();
    lib.register_sig("double", "(int) -> int", double_int)
        .unwrap();

    let mut ctx = MockCtx;
    let r = lib.call("double", &[ExprValue::Int(21)], &mut ctx).unwrap();
    assert!(matches!(r, ExprValue::Int(42)));
}

#[test]
fn register_accepts_closure_with_captured_state() {
    // Closures that capture `Send + Sync + 'static` state can now be registered.
    // This is the motivating use case for the Arc<dyn Fn> change.
    use std::sync::Arc;
    let offset: Arc<i64> = Arc::new(100);
    let offset_cloned = Arc::clone(&offset);

    let mut lib = FunctionLibrary::new();
    lib.register_sig(
        "add_offset",
        "(int) -> int",
        move |_ctx: &mut dyn EvalContext, a: &[ExprValue]| match &a[0] {
            ExprValue::Int(n) => Ok(ExprValue::Int(n + *offset_cloned)),
            _ => Err(ExpressionError::type_error("expected int")),
        },
    )
    .unwrap();

    let mut ctx = MockCtx;
    let r = lib
        .call("add_offset", &[ExprValue::Int(5)], &mut ctx)
        .unwrap();
    assert!(matches!(r, ExprValue::Int(105)));
    // offset is still live via the Arc in the FunctionLibrary.
    assert_eq!(*offset, 100);
}

#[test]
fn function_library_stays_clone_after_closure_registration() {
    // The Arc<dyn Fn> change preserved Clone on FunctionLibrary.
    let mut lib = FunctionLibrary::new();
    lib.register_sig(
        "id",
        "(int) -> int",
        |_: &mut dyn EvalContext, a: &[ExprValue]| Ok(a[0].clone()),
    )
    .unwrap();
    let cloned = lib.clone();

    let mut ctx = MockCtx;
    let r_orig = lib.call("id", &[ExprValue::Int(7)], &mut ctx).unwrap();
    let r_clone = cloned.call("id", &[ExprValue::Int(7)], &mut ctx).unwrap();
    assert!(matches!(r_orig, ExprValue::Int(7)));
    assert!(matches!(r_clone, ExprValue::Int(7)));
}

#[test]
fn function_library_is_send_sync_with_closure_impl() {
    // Verify the library can cross thread boundaries with a closure-registered
    // function — this would fail to compile if Arc<dyn Fn> weren't Send + Sync.
    fn assert_send_sync<T: Send + Sync>(_: &T) {}
    let mut lib = FunctionLibrary::new();
    lib.register_sig(
        "k",
        "(int) -> int",
        |_: &mut dyn EvalContext, _: &[ExprValue]| Ok(ExprValue::Int(0)),
    )
    .unwrap();
    assert_send_sync(&lib);
}

// ── End-to-end integration: external crate users registering custom functions ──
//
// These tests exercise the full public API path an external crate would use
// to add a custom function: build a FunctionLibrary, register an
// `impl Fn(&mut dyn EvalContext, &[ExprValue]) -> Result<_, _>`, and
// evaluate a ParsedExpression through `with_library(&lib).evaluate(&[&st])`.
// This is the path our own openjd-model and openjd-sessions use, and what
// any third-party extension would do.

#[test]
fn external_custom_fn_evaluates_via_with_library() {
    fn triple(_: &mut dyn EvalContext, a: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        match &a[0] {
            ExprValue::Int(n) => Ok(ExprValue::Int(n * 3)),
            _ => Err(ExpressionError::type_error("triple expects int")),
        }
    }
    // Start from the default library so `+`, literals, etc. still work.
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("triple", "(int) -> int", triple).unwrap();

    let parsed = ParsedExpression::new("triple(7) + 1").unwrap();
    let r = parsed
        .with_library(&lib)
        .evaluate(&[&SymbolTable::new()])
        .unwrap();
    assert_eq!(r, ExprValue::Int(22));
}

#[test]
fn external_closure_fn_with_captured_state_evaluates() {
    // Closure captures a scale factor; verify end-to-end that the captured
    // state survives through the evaluator, not just a direct lib.call.
    use std::sync::Arc;
    let scale: Arc<i64> = Arc::new(10);
    let scale_cloned = Arc::clone(&scale);

    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig(
        "scaled",
        "(int) -> int",
        move |_ctx: &mut dyn EvalContext, a: &[ExprValue]| match &a[0] {
            ExprValue::Int(n) => Ok(ExprValue::Int(n * *scale_cloned)),
            _ => Err(ExpressionError::type_error("scaled expects int")),
        },
    )
    .unwrap();

    let parsed = ParsedExpression::new("scaled(5) + scaled(2)").unwrap();
    let r = parsed
        .with_library(&lib)
        .evaluate(&[&SymbolTable::new()])
        .unwrap();
    assert_eq!(r, ExprValue::Int(70));
    drop(scale); // original Arc drop is safe; lib still holds its clone.
}

#[test]
fn external_custom_fn_reads_path_format_from_evalcontext() {
    use std::sync::{Arc, Mutex};
    // Confirm that an external function accessing `ctx.path_format()` sees the
    // value the user configured via `.with_path_format(...)` on the builder.
    let seen: Arc<Mutex<Option<openjd_expr::PathFormat>>> = Arc::new(Mutex::new(None));
    let seen_cloned = Arc::clone(&seen);

    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig(
        "probe",
        "(int) -> int",
        move |ctx: &mut dyn EvalContext, a: &[ExprValue]| {
            *seen_cloned.lock().unwrap() = Some(ctx.path_format());
            Ok(a[0].clone())
        },
    )
    .unwrap();

    let parsed = ParsedExpression::new("probe(1)").unwrap();
    let _ = parsed
        .with_library(&lib)
        .with_path_format(openjd_expr::PathFormat::Windows)
        .evaluate(&[&SymbolTable::new()])
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        Some(openjd_expr::PathFormat::Windows)
    );
}

#[test]
fn external_custom_fn_error_propagates_through_evaluator() {
    fn always_fail(_: &mut dyn EvalContext, _: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        Err(ExpressionError::new("boom"))
    }
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("always_fail", "(int) -> int", always_fail)
        .unwrap();

    let parsed = ParsedExpression::new("always_fail(1)").unwrap();
    let err = parsed
        .with_library(&lib)
        .evaluate(&[&SymbolTable::new()])
        .unwrap_err();
    // Evaluator attaches source + caret to the bare error so the user sees
    // where the failure occurred in their expression.
    let msg = err.to_string();
    assert!(msg.contains("boom"), "missing message: {msg}");
    assert!(msg.contains("always_fail(1)"), "missing source: {msg}");
    assert!(msg.contains('^'), "missing caret: {msg}");
}

#[test]
fn external_custom_fn_respects_operation_limit_via_count_op() {
    // An external function that calls `ctx.count_op()` inside a tight loop
    // gets properly cut off when the user sets a tight operation limit.
    fn busy_loop(ctx: &mut dyn EvalContext, _: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        for _ in 0..1_000_000 {
            ctx.count_op()?;
        }
        Ok(ExprValue::Int(0))
    }
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("busy_loop", "(int) -> int", busy_loop)
        .unwrap();

    let parsed = ParsedExpression::new("busy_loop(0)").unwrap();
    let err = parsed
        .with_library(&lib)
        .with_operation_limit(100)
        .evaluate(&[&SymbolTable::new()])
        .unwrap_err();
    assert!(matches!(
        err.kind(),
        openjd_expr::ExpressionErrorKind::OperationLimitExceeded { .. }
    ));
}

// === F2: register_sig must return Result, not panic on bad signatures ===

#[test]
fn register_sig_valid_signature_succeeds() {
    let mut lib = FunctionLibrary::new();
    let result = lib.register_sig("len", "(string) -> int", |_, args| {
        Ok(args.first().cloned().unwrap_or(ExprValue::Null))
    });
    assert!(result.is_ok());
    assert_eq!(lib.get_signatures("len").len(), 1);
}

#[test]
fn register_sig_invalid_signature_returns_error() {
    let mut lib = FunctionLibrary::new();
    let result = lib.register_sig("bad", "not a valid signature!!!", |_, _| {
        Ok(ExprValue::Null)
    });
    assert!(result.is_err(), "malformed signature should return Err");
    // The function should NOT be registered
    assert_eq!(lib.get_signatures("bad").len(), 0);
}

#[test]
fn register_sig_empty_signature_returns_error() {
    let mut lib = FunctionLibrary::new();
    let result = lib.register_sig("bad", "", |_, _| Ok(ExprValue::Null));
    assert!(result.is_err());
}

/// A library and its clone do not share registrations: registering on one,
/// or merging into it, leaves the other as it was.
#[test]
fn cloned_library_registrations_are_independent() {
    fn one(_: &mut dyn EvalContext, _: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        Ok(ExprValue::Int(1))
    }
    let mut base = FunctionLibrary::new();
    base.register_sig("f", "(int) -> int", one).unwrap();
    let mut copy = base.clone();
    copy.register_sig("f", "(string) -> int", one).unwrap();
    copy.register_sig("g", "() -> int", one).unwrap();
    assert_eq!(base.get_signatures("f").len(), 1);
    assert!(base.get_signatures("g").is_empty());
    assert_eq!(copy.get_signatures("f").len(), 2);

    let mut extra = FunctionLibrary::new();
    extra.register_sig("f", "(float) -> int", one).unwrap();
    let merged = base.clone().merge(extra);
    assert_eq!(merged.get_signatures("f").len(), 2);
    assert_eq!(base.get_signatures("f").len(), 1);
}

/// Each host-context library is derived from the shared built-in library
/// without changing it: the template-scope library keeps the concrete
/// `path` implementation and has no `apply_path_mapping`.
#[test]
fn host_context_libraries_do_not_change_the_template_library() {
    let unresolved = ExprProfile::current().with_host_context(HostContext::Unresolved);
    let _ = FunctionLibrary::for_profile(&unresolved);
    let rules =
        ExprProfile::current().with_host_context(HostContext::with_rules(Vec::new()).unwrap());
    let _ = FunctionLibrary::for_profile(&rules);
    let template = FunctionLibrary::for_profile(&ExprProfile::current());
    assert!(template.get_signatures("apply_path_mapping").is_empty());
    let parsed = ParsedExpression::new("path('/a/b').name").unwrap();
    let value = parsed
        .with_library(&template)
        .evaluate(&[&SymbolTable::new()])
        .unwrap();
    assert_eq!(value, ExprValue::String("b".into()));
}

// ── Default get_or_compile_regex ──

/// A context that records the operations charged to it and refuses them
/// past `limit`.
struct CountingCtx {
    ops: usize,
    limit: usize,
    /// The `n` of each `count_ops` call, in order.
    calls: Vec<usize>,
}
impl EvalContext for CountingCtx {
    fn path_format(&self) -> PathFormat {
        PathFormat::Posix
    }
    fn count_op(&mut self) -> Result<(), ExpressionError> {
        self.count_ops(1)
    }
    fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
        self.calls.push(n);
        self.ops += n;
        if self.ops > self.limit {
            Err(ExpressionError::new("over the test limit"))
        } else {
            Ok(())
        }
    }
    fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
        self.count_ops(len.div_ceil(256))
    }
    fn check_memory(&self, _bytes: usize) -> Result<(), ExpressionError> {
        Ok(())
    }
}

/// The default `get_or_compile_regex` charges the compile's estimated cost:
/// 64 plus 10,101 program units for `(?:a{100}){100}`, and its nesting,
/// every call, since it doesn't cache.
#[test]
fn default_get_or_compile_regex_charges_compile_cost() {
    let mut ctx = CountingCtx {
        ops: 0,
        limit: usize::MAX,
        calls: Vec::new(),
    };
    let re = ctx.get_or_compile_regex("(?:a{100}){100}").unwrap();
    assert!(!re.is_match("b"));
    assert_eq!(ctx.ops, 10_173);
    // 64 + the 15-byte length before the pattern is parsed, then its
    // translation's ranges (no classes, so 0) and nesting (15 bytes at
    // depth 1, ceil(15 × 2 / 4) = 8), then its fold walk (0), then the rest
    // of the 10,101 units.
    assert_eq!(ctx.calls, [79, 8, 0, 10_086]);
    ctx.get_or_compile_regex("(?:a{100}){100}").unwrap();
    assert_eq!(ctx.ops, 2 * 10_173);
}

/// The default `get_or_compile_regex` charges, after the program's units,
/// the literal extraction and prefilter the regex crate builds for the
/// pattern: for `[a-j]{2}`, 1,800, 268 for extracting its prefixes again
/// for the prefilter's memory, and nothing for reverse-inner candidates (see `exact_regex_prefilter_ops`).
#[test]
fn default_get_or_compile_regex_charges_the_prefilter() {
    let mut ctx = CountingCtx {
        ops: 0,
        limit: usize::MAX,
        calls: Vec::new(),
    };
    ctx.get_or_compile_regex("[a-j]{2}").unwrap();
    assert_eq!(ctx.calls[ctx.calls.len() - 3..], [1800, 268, 0]);
}

/// The charge comes before the compile, so a context that refuses it gets
/// its own error back, and an invalid pattern is charged one unit and
/// reported by the compile.
#[test]
fn default_get_or_compile_regex_charges_before_compiling() {
    let mut ctx = CountingCtx {
        ops: 0,
        limit: 10_000,
        calls: Vec::new(),
    };
    let e = ctx.get_or_compile_regex("(?:a{100}){100}").unwrap_err();
    assert_eq!(e.to_string(), "over the test limit");
    let mut ctx = CountingCtx {
        ops: 0,
        limit: usize::MAX,
        calls: Vec::new(),
    };
    let e = ctx.get_or_compile_regex("(").unwrap_err();
    assert_eq!(
        e.to_string(),
        "Invalid regex: regex parse error:\n    (\n    ^\nerror: unclosed group"
    );
    assert_eq!(ctx.ops, 65);
}

/// A pattern that parses but doesn't translate is reported by the compile
/// too, after its translation is charged.
#[test]
fn default_get_or_compile_regex_reports_translation_errors() {
    let mut ctx = CountingCtx {
        ops: 0,
        limit: usize::MAX,
        calls: Vec::new(),
    };
    let e = ctx.get_or_compile_regex(r"\p{Foo}").unwrap_err();
    assert_eq!(
        e.to_string(),
        "Invalid regex: regex parse error:\n    \\p{Foo}\n    ^^^^^^^\nerror: Unicode property not found"
    );
    // 64 + 7, then the assumed 8,192 ranges of a property class and the
    // 7 bytes' nesting (ceil(7 / 4) = 2), no fold walk, then nothing more
    // for the one unit of a pattern with no HIR.
    assert_eq!(ctx.calls, [71, 2 * 512 + 2, 0, 0]);
}

/// A pattern a host function compiled through `get_or_compile_regex`,
/// which doesn't validate, does not let a regex function skip validating it.
#[test]
fn regex_functions_validate_a_pattern_a_host_function_cached() {
    fn compile(
        ctx: &mut dyn EvalContext,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        let ExprValue::String(p) = &args[0] else {
            return Err(ExpressionError::new("compile requires a string"));
        };
        ctx.get_or_compile_regex(p)?;
        Ok(ExprValue::Bool(true))
    }
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("compile", "(string) -> bool", compile)
        .unwrap();
    let st = SymbolTable::new();
    let host_only = ParsedExpression::new(r"compile(r'a\z')")
        .unwrap()
        .with_library(&lib)
        .evaluate(&[&st]);
    assert_eq!(host_only.unwrap(), ExprValue::Bool(true));
    let e = ParsedExpression::new(r"[compile(r'a\z'), re_search('a', r'a\z') == null]")
        .unwrap()
        .with_library(&lib)
        .evaluate(&[&st])
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "Unsupported regex feature: end-of-string anchor \\z\n\
         \x20 [compile(r'a\\z'), re_search('a', r'a\\z') == null]\n\
         \x20                   ^~~~~~~~~~~~~~~~~~~~~~"
    );
}

/// The default `get_or_compile_portable_regex` validates and compiles in
/// one pass: 64 + the 20-byte `^(?:...)` before parsing, then the
/// translation (no classes, so no ranges or fold walk, and the nesting of
/// `^(?:...)`, 20 bytes at depth 2: 20 × 3 / 4 = 15), then the rest of the
/// compile's estimate. It doesn't call `get_or_compile_regex`.
#[test]
fn default_get_or_compile_portable_regex_validates_then_compiles() {
    let mut ctx = CountingCtx {
        ops: 0,
        limit: usize::MAX,
        calls: Vec::new(),
    };
    let re = ctx
        .get_or_compile_portable_regex("(?:a{100}){100}", true)
        .unwrap();
    assert_eq!(re.as_str(), "^(?:(?:a{100}){100})");
    assert_eq!(ctx.calls, [84, 15, 0, 10_104 - 20]);
    let e = ctx
        .get_or_compile_portable_regex(r"a\z", false)
        .unwrap_err();
    assert_eq!(
        e.message(),
        "Unsupported regex feature: end-of-string anchor \\z"
    );
}

/// A context that caches the built-in functions' regexes in
/// `get_or_compile_portable_regex`, as the trait's contract says: a miss
/// compiles through `PortableRegex::compile` with this context, and a hit
/// returns the cached clone and is charged its `compile_ops`. It records the patterns
/// it is asked for and the operations it is charged, and counts calls to
/// the host hook. With `conforming` false, a miss compiles against a
/// throwaway context instead, which breaks the contract by skipping the
/// charges.
struct CachingCtx {
    asked: Vec<(String, bool)>,
    cache: std::collections::HashMap<(String, bool), PortableRegex>,
    ops: usize,
    host_calls: usize,
    conforming: bool,
}
impl CachingCtx {
    fn new(conforming: bool) -> CachingCtx {
        CachingCtx {
            asked: Vec::new(),
            cache: std::collections::HashMap::new(),
            ops: 0,
            host_calls: 0,
            conforming,
        }
    }
}
impl EvalContext for CachingCtx {
    fn path_format(&self) -> PathFormat {
        PathFormat::Posix
    }
    fn count_op(&mut self) -> Result<(), ExpressionError> {
        self.count_ops(1)
    }
    fn count_ops(&mut self, n: usize) -> Result<(), ExpressionError> {
        self.ops += n;
        Ok(())
    }
    fn count_string_ops(&mut self, len: usize) -> Result<(), ExpressionError> {
        self.count_ops(len.div_ceil(256))
    }
    fn check_memory(&self, _bytes: usize) -> Result<(), ExpressionError> {
        Ok(())
    }
    fn get_or_compile_regex(&mut self, pattern: &str) -> Result<regex::Regex, ExpressionError> {
        self.host_calls += 1;
        openjd_expr::function_library::compile_regex(self, pattern)
    }
    fn get_or_compile_portable_regex(
        &mut self,
        pattern: &str,
        anchored: bool,
    ) -> Result<PortableRegex, ExpressionError> {
        let key = (pattern.to_string(), anchored);
        self.asked.push(key.clone());
        if let Some(re) = self.cache.get(&key).cloned() {
            // This cache charges each hit its compile's operations, which
            // the contract allows, so its count doesn't depend on what it
            // caches.
            self.count_ops(re.compile_ops())?;
            return Ok(re);
        }
        let re = if self.conforming {
            PortableRegex::compile(self, pattern, anchored)?
        } else {
            PortableRegex::compile(
                &mut CountingCtx {
                    ops: 0,
                    limit: usize::MAX,
                    calls: Vec::new(),
                },
                pattern,
                anchored,
            )?
        };
        self.cache.insert(key, re.clone());
        Ok(re)
    }
}

/// A cache that follows the contract charges a miss exactly what the
/// default charges every call, and this one a hit the same, though each pattern,
/// with the capture search's automaton for `(a)(b)`, is compiled once. The built-in
/// functions use the cache through the portable hook, and never call the
/// host hook.
#[test]
fn a_conforming_custom_cache_charges_each_compile_once() {
    for pattern in ["(?:a{100}){100}", "(a)(b)"] {
        let mut default = CountingCtx {
            ops: 0,
            limit: usize::MAX,
            calls: Vec::new(),
        };
        default
            .get_or_compile_portable_regex(pattern, true)
            .unwrap();
        let mut ctx = CachingCtx::new(true);
        ctx.get_or_compile_portable_regex(pattern, true).unwrap();
        assert_eq!(ctx.ops, default.ops, "{pattern}: a miss");
        let hit = ctx.get_or_compile_portable_regex(pattern, true).unwrap();
        assert_eq!(hit.compile_ops(), default.ops, "{pattern}");
        assert_eq!(ctx.ops, 2 * default.ops, "{pattern}: a hit");
    }
    let mut ctx = CachingCtx::new(true);
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    let a = vec![
        ExprValue::String("ab".into()),
        ExprValue::String("(a)(b)".into()),
    ];
    for _ in 0..2 {
        lib.call("re_search", &a, &mut ctx).unwrap();
    }
    lib.call("re_match", &a, &mut ctx).unwrap();
    assert_eq!(
        ctx.asked,
        [
            ("(a)(b)".to_string(), false),
            ("(a)(b)".to_string(), false),
            ("(a)(b)".to_string(), true)
        ]
    );
    assert_eq!(ctx.cache.len(), 2);
    assert_eq!(ctx.host_calls, 0);
    // The same calls on a context with no cache are charged the same.
    let mut uncached = CountingCtx {
        ops: 0,
        limit: usize::MAX,
        calls: Vec::new(),
    };
    for _ in 0..2 {
        lib.call("re_search", &a, &mut uncached).unwrap();
    }
    lib.call("re_match", &a, &mut uncached).unwrap();
    assert_eq!(ctx.ops, uncached.ops);
}

/// A cache that compiles a miss against another context is not charged for
/// the compile: the contract is what keeps the budgets whole.
#[test]
fn a_custom_cache_that_compiles_elsewhere_is_not_charged_for_compiles() {
    let mut ctx = CachingCtx::new(false);
    ctx.get_or_compile_portable_regex("(?:a{100}){100}", true)
        .unwrap();
    assert_eq!(ctx.ops, 0);
}

// ── Host regexes and the memory limit ──

/// A library with host functions that compile regexes: `hcheck(P, n)`
/// compiles `P` and checks `n` more bytes while holding it; `hbig(P, n)`
/// compiles `P` and returns `n` `x`s, tracked after it returns; `hrep(P,
/// n)` asks for `P` twice, then checks `n` bytes; and the property `P.hp`
/// compiles `P`.
fn host_regex_library() -> FunctionLibrary {
    fn args(a: &[ExprValue]) -> (String, usize) {
        let ExprValue::String(p) = &a[0] else {
            panic!()
        };
        let n = match a.get(1) {
            Some(ExprValue::Int(n)) => usize::try_from(*n).unwrap(),
            _ => 0,
        };
        (p.clone(), n)
    }
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("hcheck", "(string, int) -> int", |ctx, a| {
        let (p, n) = args(a);
        let _re = ctx.get_or_compile_regex(&p)?;
        ctx.check_memory(n)?;
        Ok(ExprValue::Int(1))
    })
    .unwrap();
    lib.register_sig("hbig", "(string, int) -> string", |ctx, a| {
        let (p, n) = args(a);
        ctx.get_or_compile_regex(&p)?;
        ctx.check_memory(n)?;
        Ok(ExprValue::String("x".repeat(n)))
    })
    .unwrap();
    lib.register_sig("hrep", "(string, int) -> int", |ctx, a| {
        let (p, n) = args(a);
        ctx.get_or_compile_regex(&p)?;
        ctx.get_or_compile_regex(&p)?;
        ctx.check_memory(n)?;
        Ok(ExprValue::Int(1))
    })
    .unwrap();
    lib.register_sig("hdirect", "(int) -> int", |ctx, a| {
        let ExprValue::Int(n) = a[0] else { panic!() };
        let held: Vec<regex::Regex> = (0..n)
            .map(|i| {
                openjd_expr::function_library::compile_regex(
                    ctx,
                    &format!("(?:a{{100}}){{100}}z{i}"),
                )
            })
            .collect::<Result<_, _>>()?;
        Ok(ExprValue::Int(i64::try_from(held.len()).unwrap()))
    })
    .unwrap();
    lib.register_sig("pdirect", "(int) -> int", |ctx, a| {
        let ExprValue::Int(n) = a[0] else { panic!() };
        let held: Vec<PortableRegex> = (0..n)
            .map(|i| PortableRegex::compile(ctx, &format!("(?:a{{100}}){{100}}z{i}"), false))
            .collect::<Result<_, _>>()?;
        Ok(ExprValue::Int(i64::try_from(held.len()).unwrap()))
    })
    .unwrap();
    lib.register_sig("__property_hp__", "(string) -> bool", |ctx, a| {
        ctx.get_or_compile_regex(&args(a).0)?;
        Ok(ExprValue::Bool(true))
    })
    .unwrap();
    lib
}

fn host_eval(lib: &FunctionLibrary, expr: &str, mem: usize) -> Result<ExprValue, ExpressionError> {
    ParsedExpression::new(expr).and_then(|p| {
        p.with_library(lib)
            .with_memory_limit(mem)
            .evaluate_with_metrics(&[&SymbolTable::new()])
            .map(|r| r.value)
    })
}

/// Host regexes are charged while live and released when no function holds
/// them, so success is monotonic in the memory limit; only the entry a
/// running function was lent is pinned.
#[test]
fn host_regexes_keep_success_monotonic_in_the_memory_limit() {
    let lib = host_regex_library();
    for (expr, first) in [
        (
            "[hcheck('a', 0), hcheck('b', 0), hcheck('a', 600000)]",
            1_660_000,
        ),
        ("[hcheck('a', 0), hcheck('a', 600000)]", 1_660_000),
        (
            "len([hbig('a' + string(i), 400000) for i in range(3)])",
            2_260_000,
        ),
        ("'cd'.hp and len('x' * 2621440) > 0", 2_640_000),
    ] {
        let mut at = None;
        for mem in (200_000..=3_400_000).step_by(20_000) {
            match (host_eval(&lib, expr, mem), at) {
                (Ok(_), None) => at = Some(mem),
                (Err(e), Some(a)) => panic!("{expr}: succeeds at {a}, fails at {mem}: {e}"),
                _ => {}
            }
        }
        println!("FIRST {expr}: {at:?}");
        assert_eq!(at, Some(first), "{expr}");
    }
}

/// With the cache full of releasable entries, a pattern a host function
/// asks for twice is cached (evicting the entry cached first) and charged
/// once, whatever the limit.
#[test]
fn a_full_cache_makes_room_for_a_host_pattern() {
    let lib = host_regex_library();
    let expr = "[len([re_search('x', 'y' + string(i)) == null for i in range(32)]), \
                len('x' * 8000000), hrep('p', 40000000)]";
    let mut at = None;
    for mem in (40_000_000..=44_000_000).step_by(50_000) {
        match (host_eval(&lib, expr, mem), at) {
            (Ok(_), None) => at = Some(mem),
            (Err(e), Some(a)) => panic!("succeeds at {a}, fails at {mem}: {e}"),
            _ => {}
        }
    }
    assert_eq!(at, Some(41_050_000));
}

/// A conforming custom cache can keep its entries within a memory limit by
/// charging each one's estimated size: the estimate is what the compile
/// projected before building the regex.
#[test]
fn a_custom_cache_can_charge_its_entries_estimated_size() {
    #[derive(Default)]
    struct Recording(std::cell::RefCell<Vec<usize>>);
    impl EvalContext for Recording {
        fn path_format(&self) -> PathFormat {
            PathFormat::Posix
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
        fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
            self.0.borrow_mut().push(bytes);
            Ok(())
        }
    }
    for (pattern, anchored) in [("(?:a{100}){100}", false), ("(a)(b)", true)] {
        let mut ctx = Recording::default();
        let re = PortableRegex::compile(&mut ctx, pattern, anchored).unwrap();
        assert!(re.estimated_entry_bytes() > 1 << 20, "{pattern}");
        assert!(
            ctx.0.borrow().contains(&re.estimated_entry_bytes()),
            "{pattern}: projected {:?}",
            ctx.0.borrow()
        );
    }
    let mut ctx = Recording::default();
    let re = PortableRegex::compile(&mut ctx, "(?:a{100}){100}", false).unwrap();
    assert_eq!(re.estimated_entry_bytes(), 1_616_175);
}

/// A host function's regexes compiled through the public compiles are held
/// for the rest of its call, so it can hold only what fits: one
/// 1,616,817-byte regex under a 4.5 MB limit (its build is projected at
/// 3.64 MB), not two. The charge is released
/// when it returns.
#[test]
fn regexes_a_host_function_compiles_are_held_until_it_returns() {
    let lib = host_regex_library();
    for f in ["hdirect", "pdirect"] {
        assert_eq!(
            host_eval(&lib, &format!("{f}(1)"), 4_500_000).unwrap(),
            ExprValue::Int(1)
        );
        let e = host_eval(&lib, &format!("{f}(2)"), 4_500_000).unwrap_err();
        assert!(
            e.to_string().starts_with("Expression memory usage ("),
            "{f}: {e}"
        );
        // Released after each call: calls one after another each fit.
        let v = host_eval(&lib, &format!("[{f}(1), {f}(1), {f}(1)]"), 4_500_000).unwrap();
        assert_eq!(v.to_display_string(), "[1, 1, 1]", "{f}");
    }
}

/// A custom context without a cache holds the regex a built-in compiles
/// through `hold_call_memory`, at its estimated size.
#[test]
fn a_custom_context_is_asked_to_hold_a_compiled_regex() {
    #[derive(Default)]
    struct Holding(usize);
    impl EvalContext for Holding {
        fn path_format(&self) -> PathFormat {
            PathFormat::Posix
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
        fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
            self.0 += bytes;
            Ok(())
        }
    }
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    let mut ctx = Holding::default();
    let args = [
        ExprValue::String("aab".into()),
        ExprValue::String("(?:a{100}){100}|(b)".into()),
    ];
    lib.call("re_findall", &args, &mut ctx).unwrap();
    let estimate = PortableRegex::compile(&mut Holding::default(), "(?:a{100}){100}|(b)", false)
        .unwrap()
        .estimated_entry_bytes();
    assert_eq!(ctx.0, estimate);
}

/// A custom context that accounts memory: holds last until the call
/// returns (`end_call`), and a cache, when `caching`, keeps entries,
/// taking over the compile's hold as an entry's charge.
struct Accounting {
    limit: usize,
    held: std::cell::Cell<usize>,
    cache_bytes: usize,
    caching: bool,
    cache: std::collections::HashMap<(String, bool), PortableRegex>,
}
impl Accounting {
    fn new(limit: usize, caching: bool) -> Accounting {
        Accounting {
            limit,
            held: std::cell::Cell::new(0),
            cache_bytes: 0,
            caching,
            cache: std::collections::HashMap::new(),
        }
    }
    fn end_call(&mut self) {
        self.held.set(0);
    }
}
impl EvalContext for Accounting {
    fn path_format(&self) -> PathFormat {
        PathFormat::Posix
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
    fn check_memory(&self, bytes: usize) -> Result<(), ExpressionError> {
        if self.held.get() + self.cache_bytes + bytes > self.limit {
            Err(ExpressionError::new("over"))
        } else {
            Ok(())
        }
    }
    fn hold_call_memory(&mut self, bytes: usize) -> Result<(), ExpressionError> {
        self.check_memory(bytes)?;
        self.held.set(self.held.get() + bytes);
        Ok(())
    }
    fn get_or_compile_portable_regex(
        &mut self,
        pattern: &str,
        anchored: bool,
    ) -> Result<PortableRegex, ExpressionError> {
        let key = (pattern.to_string(), anchored);
        if let Some(re) = self.cache.get(&key).cloned() {
            self.count_ops(re.compile_ops())?;
            return Ok(re);
        }
        let re = PortableRegex::compile(self, pattern, anchored)?;
        if self.caching {
            // The compile's hold becomes the entry's charge.
            self.held.set(self.held.get() - re.estimated_entry_bytes());
            self.cache_bytes += re.estimated_entry_bytes();
            self.cache.insert(key, re.clone());
        }
        Ok(re)
    }
}

/// A cache that takes over the compile's hold as its entry's charge needs
/// the same memory as no cache: each pattern's first limit that runs is
/// the same.
#[test]
fn a_custom_cache_taking_over_the_hold_needs_no_more_memory() {
    let lib = FunctionLibrary::for_profile(&ExprProfile::current());
    for pattern in ["(a)", "(a)(b)(c)(d)(e)(f)", "(?:a{100}){100}|(b)"] {
        let first = |caching: bool| {
            (1_000_000..=4_000_000).step_by(10_000).find(|&limit| {
                let mut ctx = Accounting::new(limit, caching);
                let args = [
                    ExprValue::String("a".repeat(2000)),
                    ExprValue::String(pattern.into()),
                ];
                let ok = lib.call("re_search", &args, &mut ctx).is_ok();
                ctx.end_call();
                ok
            })
        };
        assert_eq!(first(true), first(false), "{pattern}");
    }
}

/// A host function's own `hold_call_memory` call is checked like
/// `check_memory`, counted in the peak, and released when it returns.
#[test]
fn a_host_functions_held_memory_is_charged_for_its_call() {
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("hold", "(int) -> int", |ctx, a| {
        let ExprValue::Int(n) = a[0] else { panic!() };
        ctx.hold_call_memory(usize::try_from(n).unwrap())?;
        ctx.check_memory(1)?;
        Ok(ExprValue::Int(1))
    })
    .unwrap();
    let run = |expr: &str, mem: usize| {
        ParsedExpression::new(expr).and_then(|p| {
            p.with_library(&lib)
                .with_memory_limit(mem)
                .evaluate_with_metrics(&[&SymbolTable::new()])
        })
    };
    let e = run("hold(200000000)", 100_000_000).unwrap_err();
    assert_eq!(
        e.to_string().lines().next().unwrap(),
        "Expression memory usage (200000000 bytes) exceeded limit (100000000 bytes)"
    );
    // The held bytes are in the peak, and a later check in the call sees them.
    let r = run("hold(50000000)", 100_000_000).unwrap();
    assert_eq!(r.peak_memory, 50_000_000);
    let e = run("hold(100000000)", 100_000_000).unwrap_err();
    assert_eq!(
        e.to_string().lines().next().unwrap(),
        "Expression memory usage (100000001 bytes) exceeded limit (100000000 bytes)"
    );
    // Released when the function returns: two in turn fit.
    let r = run("[hold(60000000), hold(60000000)]", 100_000_000).unwrap();
    assert_eq!(r.value.to_display_string(), "[1, 1]");
}

/// A host pattern's translation is charged for the codepoints its
/// case-insensitive class folds: a negated POSIX class folds its
/// complement over all of Unicode.
#[test]
fn host_patterns_are_charged_for_folding_a_negated_posix_class() {
    let ops = |pattern: &str| {
        let mut ctx = CountingCtx {
            ops: 0,
            limit: usize::MAX,
            calls: Vec::new(),
        };
        ctx.get_or_compile_regex(pattern).unwrap();
        ctx.ops
    };
    assert!(
        ops("(?i)[[:^alpha:]x]") > 250_000,
        "{}",
        ops("(?i)[[:^alpha:]x]")
    );
    assert!(
        ops("(?i)[[:alpha:]x]") < 1_000,
        "{}",
        ops("(?i)[[:alpha:]x]")
    );
}

/// A host cache hit is checked against its compile's largest projection,
/// beside its own charge, as a miss is: whether the lookup fits doesn't
/// depend on whether the pattern is still cached.
#[test]
fn host_regex_cache_hits_are_checked_like_misses() {
    let lib = host_regex_library();
    let p = format!("[{}]", "a".repeat(20000));
    let qs: Vec<String> = (0..31).map(|i| format!("hcheck('q{i}', 0)")).collect();
    let expr = format!(
        "[hcheck('{p}', 0)] + [{}] + [hcheck('{p}', 1500000)] + [hcheck('w', 0)] \
         + [len(['c' * 27000000 == string(hcheck('{p}', 0))])]",
        qs.join(", ")
    );
    let mut at = None;
    for mem in (27_000_000..=45_000_000).step_by(200_000) {
        match (host_eval(&lib, &expr, mem), at) {
            (Ok(_), None) => at = Some(mem),
            (Err(e), Some(a)) => panic!("succeeds at {a}, fails at {mem}: {e}"),
            _ => {}
        }
    }
    assert!(at.is_some());
}

/// A host function that looks a pattern up twice while holding the first
/// result: the second lookup is a hit on an entry that can't be evicted,
/// and its memory check leaves the entry out, since the cache charges it
/// already.
#[test]
fn held_portable_regex_hit_is_not_charged_its_entry_again() {
    fn twice(ctx: &mut dyn EvalContext, args: &[ExprValue]) -> Result<ExprValue, ExpressionError> {
        let ExprValue::String(p) = &args[0] else {
            return Err(ExpressionError::new("twice requires a string"));
        };
        let first = ctx.get_or_compile_portable_regex(p, false)?;
        let second = ctx.get_or_compile_portable_regex(p, false)?;
        Ok(ExprValue::Bool(first.as_str() == second.as_str()))
    }
    let mut lib = (*FunctionLibrary::for_profile(&ExprProfile::current())).clone();
    lib.register_sig("twice", "(string) -> bool", twice)
        .unwrap();
    let parsed = ParsedExpression::new("twice('(?:a{100}){100}')").unwrap();
    let st = SymbolTable::new();
    let run = |limit: usize| {
        parsed
            .with_library(&lib)
            .with_memory_limit(limit)
            .evaluate(&[&st])
    };
    // Charging the entry again would need 5,252,550.
    assert_eq!(run(3_636_375).unwrap(), ExprValue::Bool(true));
    assert_eq!(
        run(3_636_374).unwrap_err().message(),
        "Expression memory usage (3636375 bytes) exceeded limit (3636374 bytes)"
    );
}
