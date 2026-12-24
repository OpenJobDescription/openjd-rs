import { describe, it, expect, beforeAll } from "vitest";
import { getModule } from "./helpers.js";

let mod;

beforeAll(async () => {
  mod = await getModule();
});

// ── Template Decode & Validate ─────────────────────────────────────

describe("decodeJobTemplate", () => {
  const VALID_TEMPLATE = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "TestJob",
    steps: [
      {
        name: "Render",
        script: {
          actions: { onRun: { command: "echo", args: ["hello"] } },
        },
      },
    ],
  });

  it("decodes a valid job template", () => {
    const t = mod.decodeJobTemplate(VALID_TEMPLATE);
    expect(t.name).toBe("TestJob");
    expect(t.specificationVersion).toBe("jobtemplate-2023-09");
    expect(t.stepCount).toBe(1);
    t.free();
  });

  it("throws on invalid template", () => {
    expect(() => mod.decodeJobTemplate("{}")).toThrow();
  });

  it("throws on invalid YAML", () => {
    expect(() => mod.decodeJobTemplate("{{{{")).toThrow();
  });
});

describe("decodeEnvironmentTemplate", () => {
  const VALID_ENV = JSON.stringify({
    specificationVersion: "environment-2023-09",
    environment: {
      name: "TestEnv",
      variables: { FOO: "bar" },
    },
  });

  it("decodes a valid environment template", () => {
    const t = mod.decodeEnvironmentTemplate(VALID_ENV);
    expect(t.specificationVersion).toBe("environment-2023-09");
    t.free();
  });
});

describe("DocumentType", () => {
  it("is exported as an enum with Yaml and Json variants", () => {
    expect(mod.DocumentType.Yaml).toBeDefined();
    expect(mod.DocumentType.Json).toBeDefined();
    expect(mod.DocumentType.Yaml).not.toBe(mod.DocumentType.Json);
  });
});

describe("decodeJobTemplate with explicit format", () => {
  const VALID_JOB_YAML = `
specificationVersion: jobtemplate-2023-09
name: FromYaml
steps:
  - name: S
    script:
      actions:
        onRun:
          command: x
`;

  it("defaults to YAML (matches Python default)", () => {
    const t = mod.decodeJobTemplate(VALID_JOB_YAML);
    expect(t.name).toBe("FromYaml");
    t.free();
  });

  it("DocumentType.Yaml accepts JSON (superset)", () => {
    const json = JSON.stringify({
      specificationVersion: "jobtemplate-2023-09",
      name: "FromJson",
      steps: [
        { name: "S", script: { actions: { onRun: { command: "x" } } } },
      ],
    });
    const t = mod.decodeJobTemplate(json, mod.DocumentType.Yaml);
    expect(t.name).toBe("FromJson");
    t.free();
  });

  it("DocumentType.Json rejects YAML-only syntax", () => {
    expect(() =>
      mod.decodeJobTemplate(VALID_JOB_YAML, mod.DocumentType.Json)
    ).toThrow(/valid JSON/);
  });
});

// F2 regression guard: the YAML parser must enforce the project-wide
// MAX_DOCUMENT_DEPTH budget, not run unbounded into stack exhaustion.
describe("decodeJobTemplate depth budget (F2)", () => {
  it("rejects pathologically deep YAML without crashing the host", () => {
    let doc = "";
    for (let i = 0; i < 200; i++) {
      doc += "  ".repeat(i) + "a:\n";
    }
    for (let i = 0; i < 200; i++) {
      doc += "  ".repeat(200 - 1 - i) + "  b: 1\n";
    }
    // The exact error wording isn't what matters here — either a depth
    // budget error or a missing-specificationVersion error is fine.
    // What matters is that the call returns synchronously with an
    // error, rather than taking down the WASM instance.
    expect(() => mod.decodeJobTemplate(doc, mod.DocumentType.Yaml)).toThrow();
  });
});

// A YAML writer emits one anchor for an object that many steps share
// (openjd-rs#451), and the YAML parser takes any number of aliases of it.
describe("decodeJobTemplate YAML aliases", () => {
  it("accepts one anchor aliased by 199 steps", () => {
    let doc = "specificationVersion: jobtemplate-2023-09\nname: J\nsteps:\n";
    for (let i = 0; i < 200; i++) {
      doc += `- name: S${i}\n  script:\n    actions:\n      onRun:\n        command: x\n`;
      doc +=
        i === 0
          ? "  stepEnvironments: &e\n  - name: E\n    variables:\n      V: v\n"
          : "  stepEnvironments: *e\n";
    }
    const t = mod.decodeJobTemplate(doc, mod.DocumentType.Yaml);
    expect(t.stepCount).toBe(200);
    t.free();
  });
});

describe("decodeJobTemplateFromObject", () => {
  it("accepts a pre-parsed JS object (parity with Python *_dict)", () => {
    const obj = {
      specificationVersion: "jobtemplate-2023-09",
      name: "FromObject",
      steps: [
        { name: "S", script: { actions: { onRun: { command: "x" } } } },
      ],
    };
    const t = mod.decodeJobTemplateFromObject(obj);
    expect(t.name).toBe("FromObject");
    t.free();
  });

  it("rejects a non-object input", () => {
    expect(() => mod.decodeJobTemplateFromObject([])).toThrow();
  });
});

describe("decodeEnvironmentTemplateFromObject", () => {
  it("accepts a pre-parsed JS object", () => {
    const obj = {
      specificationVersion: "environment-2023-09",
      environment: { name: "E", variables: { FOO: "bar" } },
    };
    const t = mod.decodeEnvironmentTemplateFromObject(obj);
    expect(t.specificationVersion).toBe("environment-2023-09");
    t.free();
  });
});

// ── Expression Engine ──────────────────────────────────────────────

describe("ExprValue", () => {
  it("creates string value", () => {
    const v = mod.ExprValue.string("hello");
    expect(v.toString()).toBe("hello");
    expect(v.type).toBe("string");
    v.free();
  });

  it("creates int value", () => {
    const v = mod.ExprValue.int(42n);
    expect(v.toString()).toBe("42");
    expect(v.type).toBe("int");
    v.free();
  });

  it("creates float value", () => {
    const v = mod.ExprValue.float(3.14);
    expect(v.type).toBe("float");
    v.free();
  });

  it("creates bool value", () => {
    const v = mod.ExprValue.bool(true);
    expect(v.toString()).toBe("true");
    expect(v.type).toBe("bool");
    v.free();
  });

  it("creates path value", () => {
    const v = mod.ExprValue.path("/tmp/test", mod.PathFormat.Posix);
    expect(v.type).toBe("path");
    v.free();
  });
});

describe("SymbolTable", () => {
  it("set and get string values", () => {
    const st = new mod.SymbolTable();
    st.setString("Param.Frames", "1-10");
    expect(st.has("Param.Frames")).toBe(true);
    expect(st.has("Param.Missing")).toBe(false);

    const v = st.get("Param.Frames");
    expect(v.toString()).toBe("1-10");
    v.free();
    st.free();
  });

  it("set ExprValue", () => {
    const st = new mod.SymbolTable();
    const val = mod.ExprValue.int(42n);
    st.set("Param.Count", val);
    const got = st.get("Param.Count");
    expect(got.toString()).toBe("42");
    got.free();
    val.free();
    st.free();
  });

  it("allPaths returns all symbol paths", () => {
    const st = new mod.SymbolTable();
    st.setString("Param.A", "1");
    st.setString("Param.B", "2");
    const paths = st.allPaths();
    expect(paths).toContain("Param.A");
    expect(paths).toContain("Param.B");
    st.free();
  });
});

describe("FormatString", () => {
  it("parses and resolves a format string", () => {
    const fs = new mod.FormatString("{{Param.Dir}}/output.exr");
    expect(fs.isLiteral).toBe(false);
    expect(fs.references).toContain("Param.Dir");

    const st = new mod.SymbolTable();
    st.setString("Param.Dir", "/renders");
    const resolved = fs.resolve(st);
    expect(resolved).toBe("/renders/output.exr");

    fs.free();
    st.free();
  });

  it("literal format string", () => {
    const fs = new mod.FormatString("no interpolation");
    expect(fs.isLiteral).toBe(true);
    expect(fs.references).toEqual([]);
    fs.free();
  });
});

describe("ParsedExpression", () => {
  it("parses and evaluates an expression", () => {
    const expr = mod.parseExpression("Param.X");
    expect(expr.expression).toBe("Param.X");
    expect(expr.accessedSymbols).toContain("Param.X");

    const st = new mod.SymbolTable();
    st.setString("Param.X", "hello");
    const result = expr.evaluate(st);
    expect(result.toString()).toBe("hello");

    result.free();
    st.free();
    expr.free();
  });
});

describe("evaluateExpression", () => {
  it("evaluates a simple expression", () => {
    const st = new mod.SymbolTable();
    st.setString("Param.Name", "world");
    const result = mod.evaluateExpression("Param.Name", st);
    expect(result.toString()).toBe("world");
    result.free();
    st.free();
  });
});

describe("escapeFormatString", () => {
  it("escapes double braces", () => {
    // Single braces are not special in format strings, only {{ and }} are
    expect(mod.escapeFormatString("hello")).toBe("hello");
    // Test that it's callable and returns a string
    const result = mod.escapeFormatString("test {{ value }}");
    expect(typeof result).toBe("string");
  });

  it("leaves plain strings alone", () => {
    expect(mod.escapeFormatString("hello")).toBe("hello");
  });
});

describe("parseRangeExpr", () => {
  it("parses a simple range", () => {
    const result = mod.parseRangeExpr("1-5");
    expect(Array.from(result)).toEqual([1n, 2n, 3n, 4n, 5n]);
  });

  it("parses a range with step", () => {
    const result = mod.parseRangeExpr("1-10:3");
    expect(Array.from(result)).toEqual([1n, 4n, 7n, 10n]);
  });

  it("refuses to materialize more values than the operation limit", () => {
    expect(() => mod.parseRangeExpr("1-10000001")).toThrow(
      new Error("Range expression has too many elements to materialize (10000001 > 10000000)")
    );
    // The exact count, past what a wasm32 usize can hold.
    expect(() => mod.parseRangeExpr("1-5000000000")).toThrow(
      new Error("Range expression has too many elements to materialize (5000000000 > 10000000)")
    );
  });
});

describe("range_expr values", () => {
  // Template Schemas §3.4.1.1.1: a range_expr is written in its canonical
  // form, which depends only on its values.
  it("writes the canonical form through toString and the JSON transport", () => {
    const st = new mod.SymbolTable();
    const r = mod.evaluateExpression("range_expr('19-18:-5,13-18')", st);
    expect(r.type).toBe("range_expr");
    expect(r.toString()).toBe("13-19");
    // The JSON transport form carries the same string.
    const json = r.toJSON();
    expect(json.get("type")).toBe("range_expr");
    expect(json.get("value")).toBe("13-19");
    r.free();
    const s = mod.evaluateExpression("string(range_expr([1, 3, 5, 7, 9]))", st);
    expect(s.toString()).toBe("1-9:2");
    s.free();
    st.free();
  });

  it("compares range_expr values by their values", () => {
    const st = new mod.SymbolTable();
    const r = mod.evaluateExpression(
      "range_expr('1,3,5,7,9') == range_expr('1-9:2')",
      st
    );
    expect(r.toString()).toBe("true");
    r.free();
    st.free();
  });
});

describe("getDefaultLibrary", () => {
  it("returns a FunctionLibrary", () => {
    const lib = mod.getDefaultLibrary();
    expect(lib).toBeDefined();
    lib.free();
  });
});

describe("FunctionLibrary.withPathMappingRules", () => {
  it("maps paths with the rule that has the most components", () => {
    const lib = mod.FunctionLibrary.withPathMappingRules([
      new mod.PathMappingRule(mod.PathFormat.Posix, "/mnt", "/all"),
      new mod.PathMappingRule(mod.PathFormat.Posix, "/mnt/a", "/a"),
    ]);
    const st = new mod.SymbolTable();
    const parsed = mod.parseExpression("apply_path_mapping('/mnt/a/f.txt')");
    const v = parsed.evaluate(st, lib);
    expect(v.toString()).toBe("/a/f.txt");
    v.free();
    parsed.free();
    st.free();
    lib.free();
  });

  it("is borrowed, not used up, by evaluate and evaluateExpression", () => {
    const lib = mod.FunctionLibrary.withPathMappingRules([
      new mod.PathMappingRule(mod.PathFormat.Posix, "/mnt", "/local"),
    ]);
    const st = new mod.SymbolTable();
    const parsed = mod.parseExpression("apply_path_mapping('/mnt/f.txt')");
    const opts = { operationLimit: 100_000 };
    const results = [
      parsed.evaluate(st, lib),
      parsed.evaluate(st, lib, opts),
      mod.evaluateExpression("apply_path_mapping('/mnt/g.txt')", st, lib),
      mod.evaluateExpression("apply_path_mapping('/mnt/g.txt')", st, lib, opts),
    ];
    expect(results.map((r) => r.toString())).toEqual([
      "/local/f.txt",
      "/local/f.txt",
      "/local/g.txt",
      "/local/g.txt",
    ]);
    results.forEach((r) => r.free());
    parsed.free();
    st.free();
    // The caller still owns the library, so freeing it works.
    expect(() => lib.free()).not.toThrow();
  });

  it("leaves the caller's PathMappingRule objects usable", () => {
    const rule = new mod.PathMappingRule(mod.PathFormat.Posix, "/mnt", "/local");
    const first = mod.FunctionLibrary.withPathMappingRules([rule]);
    const second = mod.FunctionLibrary.withPathMappingRules([rule]);
    const st = new mod.SymbolTable();
    const v = mod.evaluateExpression("apply_path_mapping('/mnt/f')", st, second);
    expect(v.toString()).toBe("/local/f");
    v.free();
    st.free();
    first.free();
    second.free();
    expect(() => rule.free()).not.toThrow();
  });

  it("treats a null or omitted library as the default library", () => {
    const st = new mod.SymbolTable();
    const parsed = mod.parseExpression("1 + 1");
    for (const r of [
      parsed.evaluate(st),
      parsed.evaluate(st, null),
      parsed.evaluate(st, undefined, { operationLimit: 1_000 }),
      mod.evaluateExpression("1 + 1", st, null),
    ]) {
      expect(r.toString()).toBe("2");
      r.free();
    }
    parsed.free();
    st.free();
  });

  it("rejects a library argument that is not a FunctionLibrary", () => {
    const st = new mod.SymbolTable();
    const parsed = mod.parseExpression("1 + 1");
    expect(() => parsed.evaluate(st, {})).toThrow("expected instance of FunctionLibrary");
    expect(() => mod.evaluateExpression("1", st, {})).toThrow(
      "expected instance of FunctionLibrary",
    );
    parsed.free();
    st.free();
  });

  it("rejects a freed library before calling into wasm", () => {
    const st = new mod.SymbolTable();
    const parsed = mod.parseExpression("1 + 1");
    const lib = mod.getDefaultLibrary();
    lib.free();
    const forged = Object.create(mod.FunctionLibrary.prototype);
    for (const bad of [lib, forged]) {
      for (const [call, caller] of [
        [() => parsed.evaluate(st, bad), "ParsedExpression.evaluate"],
        [() => parsed.evaluate(st, bad, { operationLimit: 10 }), "ParsedExpression.evaluate"],
        [() => mod.evaluateExpression("1 + 1", st, bad), "evaluateExpression"],
      ]) {
        let error;
        try {
          call();
        } catch (e) {
          error = e;
        }
        expect(error).toBeInstanceOf(TypeError);
        expect(error.message).toBe(`${caller}: lib has been freed`);
      }
    }
    // Inside wasm, the error left `parsed` marked as borrowed, so freeing
    // it threw "attempted to take ownership of Rust value while it was
    // borrowed".
    expect(() => parsed.free()).not.toThrow();
    st.free();
  });

  it("survives many calls with a freed library", () => {
    // Inside wasm, call 8,187 failed with "memory access out of bounds".
    const st = new mod.SymbolTable();
    const parsed = mod.parseExpression("1 + 1");
    const lib = mod.getDefaultLibrary();
    lib.free();
    for (let n = 0; n < 30_000; n++) {
      expect(() => parsed.evaluate(st, lib)).toThrow(TypeError);
      expect(() => mod.evaluateExpression("1 + 1", st, lib)).toThrow(TypeError);
    }
    const good = mod.getDefaultLibrary();
    const r = parsed.evaluate(st, good);
    expect(r.toString()).toBe("2");
    r.free();
    good.free();
    parsed.free();
    st.free();
  });
  it("rejects an argument that is not an iterable of live PathMappingRules", () => {
    const rule = new mod.PathMappingRule(mod.PathFormat.Posix, "/mnt", "/local");
    const freed = new mod.PathMappingRule(mod.PathFormat.Posix, "/b", "/y");
    freed.free();
    const forged = Object.create(mod.PathMappingRule.prototype);
    const fakePointer = Object.create(mod.PathMappingRule.prototype);
    fakePointer.__wbg_ptr = "x";
    const freedDuringIteration = () => {
      const victim = new mod.PathMappingRule(mod.PathFormat.Posix, "/v", "/w");
      return (function* () {
        yield victim;
        victim.free();
        yield rule;
      })();
    };
    const prefix = "FunctionLibrary.withPathMappingRules: ";
    const cases = [
      ...[undefined, null, 5, {}, rule].map((arg) => [
        arg,
        "rules must be an array (or other iterable) of PathMappingRule",
      ]),
      [[rule, {}], "rules[1] is not a PathMappingRule"],
      [[null], "rules[0] is not a PathMappingRule"],
      [[freed], "rules[0] has been freed"],
      [[rule, forged], "rules[1] has been freed"],
      [[fakePointer], "rules[0] has been freed"],
      [freedDuringIteration(), "rules[0] has been freed"],
    ];
    for (const [arg, message] of cases) {
      let error;
      try {
        mod.FunctionLibrary.withPathMappingRules(arg);
      } catch (e) {
        error = e;
      }
      expect(error).toBeInstanceOf(TypeError);
      expect(error.message).toBe(prefix + message);
    }
    // A rejected call leaves the caller's rule usable.
    const lib = mod.FunctionLibrary.withPathMappingRules(new Set([rule]));
    const st = new mod.SymbolTable();
    const v = mod.evaluateExpression("apply_path_mapping('/mnt/f')", st, lib);
    expect(v.toString()).toBe("/local/f");
    v.free();
    st.free();
    lib.free();
    rule.free();
  });

  it("survives many rejected calls", () => {
    // A wasm-bindgen error thrown from inside wasm (a wrong-typed element in
    // the rules array, or a freed rule) left the wasm heap inconsistent, and
    // some thousands of them failed with "memory access out of bounds".
    const a = new mod.PathMappingRule(mod.PathFormat.Posix, "/a", "/x");
    const b = new mod.PathMappingRule(mod.PathFormat.Posix, "/b", "/y");
    const freed = new mod.PathMappingRule(mod.PathFormat.Posix, "/c", "/z");
    freed.free();
    const forged = Object.create(mod.PathMappingRule.prototype);
    const bad = [[{}, a, b], [a, {}, b], [a, b, {}], [a, freed], [freed, a], [a, forged]];
    // Frees a rule it already yielded, after the element check saw it live.
    const freesWhileIterating = () => {
      const victim = new mod.PathMappingRule(mod.PathFormat.Posix, "/v", "/w");
      return (function* () {
        yield a;
        yield victim;
        victim.free();
        yield b;
      })();
    };
    for (let n = 0; n < 30_000; n++) {
      for (const rules of [...bad, freesWhileIterating()]) {
        expect(() => mod.FunctionLibrary.withPathMappingRules(rules)).toThrow(TypeError);
      }
    }
    const lib = mod.FunctionLibrary.withPathMappingRules([a, b]);
    const st = new mod.SymbolTable();
    const v = mod.evaluateExpression("apply_path_mapping('/b/f')", st, lib);
    expect(v.toString()).toBe("/y/f");
    v.free();
    st.free();
    lib.free();
    a.free();
    b.free();
  });

  it("throws for a relative source path, naming the rule", () => {
    expect(() =>
      mod.FunctionLibrary.withPathMappingRules([
        new mod.PathMappingRule(mod.PathFormat.Posix, "/ok", "/a"),
        new mod.PathMappingRule(mod.PathFormat.Posix, "relative", "/b"),
      ]),
    ).toThrow(
      "path mapping rule 1: source_path 'relative' must be an absolute POSIX path, starting with '/'",
    );
  });
});

describe("getDefaultMemoryLimit / getDefaultOperationLimit", () => {
  it("returns positive numbers", () => {
    expect(mod.getDefaultMemoryLimit()).toBeGreaterThan(0);
    expect(mod.getDefaultOperationLimit()).toBeGreaterThan(0);
  });
});

// ── Job Creation ───────────────────────────────────────────────────

// A Job Template with a BY_DEFAULT (activation omitted) and an ON_REQUEST
// Job Environment, the second with hostRequirements read from its
// parameter, one Step that requests it (entry enableIf), and one that does
// not.
const ENV_PARAMS_JOB = {
  specificationVersion: "jobtemplate-2023-09",
  extensions: ["ENV_PARAMS", "EXPR", "FEATURE_BUNDLE_1"],
  name: "J",
  jobEnvironments: [
    { name: "Always", variables: { A: "a" } },
    {
      name: "Gpu",
      activation: "ON_REQUEST",
      envParameterDefinitions: [{ name: "Count", type: "INT", default: 1 }],
      hostRequirements: {
        amounts: [{ name: "amount.worker.gpu", min: "{{ Env.Param.Count }}" }],
      },
      variables: { G: "{{ Env.Param.Count }}" },
    },
  ],
  steps: [
    {
      name: "Requester",
      hostRequirements: { amounts: [{ name: "amount.worker.gpu", max: 4 }] },
      dependencies: [
        {
          environment: "Gpu",
          enableIf: "'Gpu' in Job.EnvNames",
          parameters: { Count: "2" },
        },
      ],
      script: { actions: { onRun: { command: "x", args: ["{{ Job.EnvNames }}"] } } },
    },
    {
      name: "Other",
      hostRequirements: { amounts: [{ name: "amount.worker.gpu", max: 4 }] },
      script: { actions: { onRun: { command: "x" } } },
    },
  ],
};

// The start of a Job Template with ENV_PARAMS and EXPR named J.
const ENV_PARAMS_HEAD = {
  specificationVersion: "jobtemplate-2023-09",
  extensions: ["ENV_PARAMS", "EXPR"],
  name: "J",
};

// Decode ENV_PARAMS_HEAD followed by `rest` with ENV_PARAMS and EXPR
// supported, create its Job with POSIX path options, and return the Job's
// JSON steps.
function envParamsJobSteps(rest) {
  const doc = JSON.stringify({ ...ENV_PARAMS_HEAD, ...rest });
  const template = mod.decodeJobTemplate(doc, mod.DocumentType.Json, undefined, [
    "ENV_PARAMS",
    "EXPR",
  ]);
  const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
  const job = mod.createJob(template, {}, opts);
  const steps = job.toJSON().steps;
  // The statuses are the only record of the Job Environments a Step
  // enters; `entered` is what `Job.enteredJobEnvironments` gives, by name.
  steps.forEach((step, i) => {
    expect("enteredJobEnvironments" in step).toBe(false);
    step.entered = job.enteredJobEnvironments(i).map((e) => e.environment);
  });
  job.free();
  opts.free();
  template.free();
  return steps;
}

describe("createJob", () => {
  const TEMPLATE_WITH_PARAMS = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "{{Param.JobName}}",
    parameterDefinitions: [
      { name: "JobName", type: "STRING", default: "DefaultJob" },
    ],
    steps: [
      {
        name: "Render",
        script: {
          actions: {
            onRun: { command: "echo", args: ["{{Param.JobName}}"] },
          },
        },
      },
    ],
  });

  it("creates a job with default parameters", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_PARAMS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    expect(job.name).toBe("DefaultJob");
    expect(job.stepCount).toBe(1);
    expect(job.stepNames).toEqual(["Render"]);
    job.free();
    opts.free();
    template.free();
  });

  it("creates a job with custom parameters", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_PARAMS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, { JobName: "MyJob" }, opts);
    expect(job.name).toBe("MyJob");
    job.free();
    opts.free();
    template.free();
  });

  it("a Job without Environment parameters has no new Step keys", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_PARAMS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    const step = job.toJSON().steps[0];
    expect("environmentParameters" in step).toBe(false);
    expect("enteredJobEnvironments" in step).toBe(false);
    expect("environmentStatuses" in step).toBe(false);
    // Without statuses, the Step enters every Job Environment: none here.
    expect(job.enteredJobEnvironments(0)).toEqual([]);
    expect(() => job.enteredJobEnvironments(1)).toThrow(
      "step index 1 is out of range for a Job with 1 Steps",
    );
    // A number that names no Step throws, whatever its form: wasm-bindgen
    // would wrap it modulo 2^32 as a `usize`.
    for (const index of [-1, 1.5, 2 ** 32, 2 ** 32 + 1, 2 ** 53, NaN, Infinity]) {
      expect(() => job.enteredJobEnvironments(index)).toThrow(
        `step index ${index} is out of range for a Job with 1 Steps`,
      );
    }
    for (const index of ["0", 0n, null, undefined]) {
      expect(() => job.enteredJobEnvironments(index)).toThrow("step index must be a number");
    }
    // A fractional index below the Step count throws too: it is not read
    // as the Step it truncates to.
    const three = JSON.parse(TEMPLATE_WITH_PARAMS);
    three.steps = ["A", "B", "C"].map((name) => ({ ...three.steps[0], name }));
    const threeTemplate = mod.decodeJobTemplate(JSON.stringify(three));
    const threeJob = mod.createJob(threeTemplate, {}, opts);
    expect(threeJob.enteredJobEnvironments(2)).toEqual([]);
    for (const index of [0.5, 1.25, 2.9]) {
      expect(() => threeJob.enteredJobEnvironments(index)).toThrow(
        `step index ${index} is out of range for a Job with 3 Steps`,
      );
    }
    threeJob.free();
    threeTemplate.free();
    job.free();
    opts.free();
    template.free();
  });

  it("stores a RANGE_EXPR effective value in canonical form", () => {
    // Template Schemas §3.2.2: RANGE_EXPR values are equal when they have the
    // same canonical form, so `1-9:2` and `1,3,5,7,9`, which denote the same
    // integers, are both stored as `1-9:2`.
    const steps = envParamsJobSteps({
      jobEnvironments: [
        {
          name: "E",
          envParameterDefinitions: [{ name: "R", type: "RANGE_EXPR", default: "1-3" }],
          variables: { V: "{{Env.Param.R}}" },
        },
      ],
      steps: [
        {
          name: "Run",
          dependencies: [{ environment: "E", parameters: { R: "1-9:2" } }],
          script: { actions: { onRun: { command: "x" } } },
        },
        {
          name: "Odd",
          dependencies: [{ environment: "E", parameters: { R: "1,3,5,7,9" } }],
          script: { actions: { onRun: { command: "x" } } },
        },
      ],
    });
    const values = steps.map((s) => Object.fromEntries(s.environmentParameters[0].values[0]).value);
    expect(values).toEqual(["1-9:2", "1-9:2"]);
  });

  it("a Step that declines a BY_DEFAULT Job Environment lists the ones it enters", () => {
    // Template Schemas §3.2 item 3.2: a disabled entry declines a BY_DEFAULT
    // Environment, so the Step's Sessions do not enter it. A Step without
    // an entry enters every Job Environment, so it lists none.
    const steps = envParamsJobSteps({
      jobEnvironments: [{ name: "Lic", variables: { V: "x" } }],
      steps: [
        {
          name: "Declines",
          dependencies: [{ environment: "Lic", enableIf: false }],
          script: { actions: { onRun: { command: "x" } } },
        },
        {
          name: "Plain",
          script: { actions: { onRun: { command: "x" } } },
        },
      ],
    });
    const [declines, plain] = steps;
    expect(declines.entered).toEqual([]);
    expect(plain.entered).toEqual(["Lic"]);
  });

  it("a Step enters only the first Job Environment of an exclusiveGroup", () => {
    // Template Schemas §4 item 7: B is superseded by A, which disables it
    // for the Step, so its values are not checked and the Step's Sessions
    // do not enter it. It still applies to the Step, so the Step supplies
    // its parameter without a default (§3.2 constraint 7).
    const steps = envParamsJobSteps({
      jobEnvironments: [
        { name: "A", exclusiveGroup: "G", variables: { V: "a" } },
        {
          name: "B",
          exclusiveGroup: "G",
          envParameterDefinitions: [{ name: "P", type: "INT", minValue: 5 }],
          variables: { V: "b" },
        },
      ],
      steps: [
        {
          name: "S",
          dependencies: [{ environment: "B", parameters: { P: 1 } }],
          script: { actions: { onRun: { command: "x" } } },
        },
      ],
    });
    const [step] = steps;
    expect(step.entered).toEqual(["A"]);
    expect("environmentParameters" in step).toBe(false);
  });

  it("carries ENV_PARAMS effective values on each Step", () => {
    const steps = envParamsJobSteps({
      jobEnvironments: [
        {
          name: "E",
          envParameterDefinitions: [{ name: "N", type: "INT", default: 1 }],
          variables: { V: "{{Env.Param.N}}" },
        },
      ],
      steps: [
        {
          name: "S",
          dependencies: [
            { environment: "E", parameters: { N: "2" } },
            { environment: "Absent", required: false },
          ],
          script: { actions: { onRun: { command: "x" } } },
        },
      ],
    });
    const [step] = steps;
    expect(step.environmentParameters).toHaveLength(1);
    const [entry] = step.environmentParameters;
    expect(entry.document).toEqual({ kind: "JobTemplate" });
    expect(entry.environment).toBe("E");
    // A symbol-table entry is a serde_json object, which serde-wasm-bindgen
    // delivers as a Map, as it does for `resolvedSymTab`.
    expect(entry.values.map((e) => Object.fromEntries(e))).toEqual([
      { name: "N", type: "int", value: "2" },
    ]);
    // createJob resolves against no Environment Templates, so the
    // optional external entry is dropped, and the Step enters every Job
    // Environment.
    expect(step.entered).toEqual(["E"]);
    expect(step.environmentStatuses.optionalEntriesNotFound).toEqual([
      { stepTemplateDependencyIndex: 1, environment: "Absent" },
    ]);
  });

  it("uses ENV_PARAMS PATH values as given, with POSIX path operations", () => {
    // Template Schemas §4.5 item 3: a PATH value need not
    // be absolute, and Environment parameter format strings evaluate with
    // POSIX semantics (Expression Language §1.2.1), whatever pathFormat is.
    // allowUriPathValues stays false: it applies to Job Parameters only.
    const doc = JSON.stringify({
      ...ENV_PARAMS_HEAD,
      jobEnvironments: [
        {
          name: "E",
          envParameterDefinitions: [
            { name: "Rel", type: "PATH", default: "tools\\bin" },
            { name: "Joined", type: "PATH", default: "{{ path('C:/a') / 'b' }}" },
            { name: "Mixed", type: "LIST[PATH]", default: ["/x", "C:y", "\\z"] },
            { name: "Empty", type: "PATH", default: "" },
            { name: "Uri", type: "PATH", default: "s3://b/k" },
          ],
          variables: { V: "{{Env.Param.Rel}}" },
        },
      ],
      steps: [{ name: "S", script: { actions: { onRun: { command: "x" } } } }],
    });
    const template = mod.decodeJobTemplate(doc, mod.DocumentType.Json, undefined, [
      "ENV_PARAMS",
      "EXPR",
    ]);
    for (const [format, dir, cwd] of [
      [mod.PathFormat.Posix, "/tmpl", "/cwd"],
      [mod.PathFormat.Windows, "C:\\tmpl", "C:\\cwd"],
    ]) {
      const opts = new mod.PathParameterOptions(dir, cwd);
      opts.pathFormat = format;
      const job = mod.createJob(template, {}, opts);
      const [entry] = job.toJSON().steps[0].environmentParameters;
      expect(entry.values.map((e) => Object.fromEntries(e))).toEqual([
        { name: "Empty", type: "path", value: "" },
        { name: "Joined", type: "path", value: "C:/a/b" },
        { name: "Mixed", type: "list[path]", value: ["/x", "C:y", "\\z"] },
        { name: "Rel", type: "path", value: "tools\\bin" },
        { name: "Uri", type: "path", value: "s3://b/k" },
      ]);
      job.free();
      opts.free();
    }
    template.free();
  });

  it("decodes ENV_PARAMS activation, hostRequirements, enableIf, but not ALWAYS disabled", () => {
    const doc = JSON.stringify(ENV_PARAMS_JOB);
    const template = mod.decodeJobTemplate(doc, mod.DocumentType.Json);
    expect(template.stepCount).toBe(2);
    template.free();
    // ENV_PARAMS is in the default supported extensions; without it the
    // template is rejected.
    expect(mod.getSupportedExtensions()).toContain("ENV_PARAMS");
    expect(() =>
      mod.decodeJobTemplate(doc, mod.DocumentType.Json, undefined, [
        "EXPR",
        "FEATURE_BUNDLE_1",
      ]),
    ).toThrow(
      "Model validation error: 1 validation error for JobTemplate\n" +
        "extensions:\n\tUnsupported extension names: ENV_PARAMS",
    );
    // Template Schemas §4 item 4: ALWAYS, BY_DEFAULT, and ON_REQUEST.
    for (const value of ["ALWAYS", "BY_DEFAULT", "ON_REQUEST"]) {
      const doc = structuredClone(ENV_PARAMS_JOB);
      doc.jobEnvironments[0].activation = value;
      mod.decodeJobTemplate(JSON.stringify(doc)).free();
    }
    // §4 item 4, §3.2.2 item 6: an ALWAYS Environment cannot be disabled.
    const alwaysOff = structuredClone(ENV_PARAMS_JOB);
    alwaysOff.jobEnvironments[0].activation = "ALWAYS";
    alwaysOff.jobEnvironments[0].enableIf = false;
    expect(() => mod.decodeJobTemplate(JSON.stringify(alwaysOff))).toThrow(
      "Model validation error: 1 validation error for JobTemplate\n" +
        "jobEnvironments[0] -> enableIf:\n\tEnvironment 'Always' has activation ALWAYS, so it " +
        "cannot be disabled, but its enableIf is false for every Step (Template Schemas §4 " +
        "item 4).",
    );
  });

  it("rejects ENV_PARAMS without EXPR and the field names before the ENV_PARAMS renames", () => {
    // Template Schemas §1.1 item 3 (§1.2 item 3 for an Environment
    // Template): a document that lists ENV_PARAMS must also list EXPR.
    const job = JSON.stringify({
      specificationVersion: "jobtemplate-2023-09",
      extensions: ["ENV_PARAMS"],
      name: "J",
      steps: [{ name: "S", script: { actions: { onRun: { command: "x" } } } }],
    });
    expect(() => mod.decodeJobTemplate(job, mod.DocumentType.Json)).toThrow(
      "Model validation error: 1 validation error for JobTemplate\n" +
        "extensions:\n\tENV_PARAMS requires EXPR; both must be listed in the template's " +
        "`extensions` (Template Schemas §1.1 item 3).",
    );
    const env = JSON.stringify({
      specificationVersion: "environment-2023-09",
      extensions: ["ENV_PARAMS"],
      environment: { name: "E", variables: { V: "v" } },
    });
    expect(() => mod.decodeEnvironmentTemplate(env, mod.DocumentType.Json)).toThrow(
      "Model validation error: 1 validation error for EnvironmentTemplate\n" +
        "extensions:\n\tENV_PARAMS requires EXPR; both must be listed in the template's " +
        "`extensions` (Template Schemas §1.2 item 3).",
    );
    for (const [field, value] of [
      ["runScope", "ALL"],
      ["parameterDefinitions", [{ name: "N", type: "INT", default: 1 }]],
    ]) {
      const doc = structuredClone(ENV_PARAMS_JOB);
      doc.jobEnvironments[0][field] = value;
      expect(() => mod.decodeJobTemplate(JSON.stringify(doc))).toThrow(
        `Validation error: 'jobtemplate-2023-09' failed checks: jobEnvironments[0] -> ${field}: ` +
          `unknown field \`${field}\`, ` +
          "expected one of `name`, `description`, `envParameterDefinitions`, `activation`, " +
          "`hostRequirements`, `enableIf`, `exclusiveGroup`, `script`, `variables`",
      );
    }
    // The value is case-sensitive, and ALL and ONLY_REQUESTED are unknown.
    for (const value of ["ALL", "ONLY_REQUESTED", "always", "by_default"]) {
      const doc = structuredClone(ENV_PARAMS_JOB);
      doc.jobEnvironments[0].activation = value;
      expect(() => mod.decodeJobTemplate(JSON.stringify(doc))).toThrow(
        "Validation error: 'jobtemplate-2023-09' failed checks: jobEnvironments[0] -> activation: " +
          `unknown variant \`${value}\`, ` +
          "expected one of `ALWAYS`, `BY_DEFAULT`, `ON_REQUEST`",
      );
    }
  });

  it("decodes enableIf as an expression field of type bool", () => {
    // A JSON boolean is a scalar used as written; a string is one
    // expression, never a scalar, so "false" is evaluated at job creation.
    for (const [enableIf, entersGpu] of [
      [false, false],
      ["false", false],
      ["'Gpu' in Job.EnvNames", true],
    ]) {
      const doc = structuredClone(ENV_PARAMS_JOB);
      doc.steps[0].dependencies[0].enableIf = enableIf;
      const template = mod.decodeJobTemplate(JSON.stringify(doc));
      const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
      const job = mod.createJob(template, {}, opts);
      expect(job.enteredJobEnvironments(0).map((e) => e.environment)).toEqual(
        entersGpu ? ["Always", "Gpu"] : ["Always"],
      );
      job.free();
      opts.free();
      template.free();
    }
    // Template Schemas §7.6: no {{ }}, no conversion to bool, no null.
    for (const [enableIf, message] of [
      [
        "{{ true }}",
        "\tInvalid expression: Set literals are not supported. An expression field takes an " +
          "expression without '{{ }}' (Template Schemas §7.6).\n  {{ true }}\n  ^~~~~~~~~~",
      ],
      [
        "Job.Name",
        "\thas type string, which does not fit type bool; an expression field converts no " +
          "type except int to float (Template Schemas §7.6).",
      ],
      [
        1,
        "\tthe integer scalar 1 does not fit type bool: an expression field of type bool " +
          "takes a boolean scalar or a string holding one expression (Template Schemas §7.6).",
      ],
      [
        null,
        "\tmust not be null: an expression field of type bool takes a boolean scalar or a " +
          "string holding one expression (Template Schemas §7.6).",
      ],
    ]) {
      const doc = structuredClone(ENV_PARAMS_JOB);
      doc.steps[0].dependencies[0].enableIf = enableIf;
      expect(() => mod.decodeJobTemplate(JSON.stringify(doc))).toThrow(
        "Model validation error: 1 validation error for JobTemplate\n" +
          "steps[0] -> dependencies[0] -> enableIf:\n" +
          message,
      );
    }
  });

  it("applies an Environment's own enableIf per Step", () => {
    // Template Schemas §4 item 6: an expression field of type bool on the
    // Environment, decided per Step with its effective values. Gpu becomes
    // BY_DEFAULT, enabled only for a Count other than its default 1.
    const doc = structuredClone(ENV_PARAMS_JOB);
    delete doc.jobEnvironments[1].activation;
    doc.jobEnvironments[1].enableIf = "Env.Param.Count != 1";
    const template = mod.decodeJobTemplate(JSON.stringify(doc));
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    const [, other] = job.toJSON().steps;
    // Requester supplies Count 2 and enters both; Other takes the default,
    // for which Gpu is disabled: it enters Always only, has no values for
    // Gpu, and none of its host requirements.
    expect(job.enteredJobEnvironments(0).map((r) => r.environment)).toEqual(["Always", "Gpu"]);
    expect(job.enteredJobEnvironments(1).map((r) => r.environment)).toEqual(["Always"]);
    job.free();
    expect("environmentParameters" in other).toBe(false);
    expect(other.hostRequirements.amounts).toEqual([
      { name: "amount.worker.gpu", max: 4 },
    ]);
    opts.free();
    template.free();
    // The §7.6 rules apply to it, with its path.
    doc.jobEnvironments[1].enableIf = 1;
    expect(() => mod.decodeJobTemplate(JSON.stringify(doc))).toThrow(
      "Model validation error: 1 validation error for JobTemplate\n" +
        "jobEnvironments[1] -> enableIf:\n" +
        "\tthe integer scalar 1 does not fit type bool: an expression field of type bool " +
        "takes a boolean scalar or a string holding one expression (Template Schemas §7.6).",
    );
  });

  it("gives each Step its Environment set and combined host requirements", () => {
    const template = mod.decodeJobTemplate(JSON.stringify(ENV_PARAMS_JOB));
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    const json = job.toJSON();
    const [requester, other] = json.steps;
    // Requester enters both Job Environments; Other does not request the
    // ON_REQUEST one.
    expect(job.enteredJobEnvironments(0).map((r) => r.environment)).toEqual(["Always", "Gpu"]);
    expect(job.enteredJobEnvironments(1)).toEqual([
      { document: { kind: "JobTemplate" }, environment: "Always" },
    ]);
    job.free();
    // Combined host requirements (Template Schemas §3.3.3): the Step's own
    // max with the Environment's min, resolved with the Step's value.
    expect(requester.hostRequirements).toEqual({
      amounts: [{ name: "amount.worker.gpu", min: 2, max: 4 }],
      attributes: undefined,
    });
    // Other does not enter Gpu, so it keeps its own requirements.
    expect(other.hostRequirements).toEqual({
      amounts: [{ name: "amount.worker.gpu", min: undefined, max: 4 }],
      attributes: undefined,
    });
    // Job.EnvNames lists every Job Environment, whatever its activation.
    const envNames = requester.resolvedSymTab
      .map((e) => Object.fromEntries(e))
      .find((e) => e.name === "Job.EnvNames");
    expect(envNames).toEqual({
      name: "Job.EnvNames",
      type: "list[string]",
      value: ["Always", "Gpu"],
    });
    opts.free();
    template.free();
  });

  it("rejects conflicting combined host requirements", () => {
    const doc = structuredClone(ENV_PARAMS_JOB);
    doc.steps[0].hostRequirements.amounts[0].max = 1;
    const template = mod.decodeJobTemplate(JSON.stringify(doc));
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    expect(() => mod.createJob(template, {}, opts)).toThrow(
      "Model validation error: 1 validation error for JobTemplate\n" +
        "steps[0]:\n" +
        "\tStep 'Requester': no host can satisfy the combined host requirements for " +
        "amount 'amount.worker.gpu': jobEnvironments[1] -> " +
        "hostRequirements (Environment 'Gpu') requires min 2, and " +
        "steps[0] -> hostRequirements requires max 1. Template Schemas §3.3.3.",
    );
    opts.free();
    template.free();
  });

  it("job.toJSON() returns a JS object", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_PARAMS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, { JobName: "JsonTest" }, opts);
    const json = job.toJSON();
    expect(json.name).toBe("JsonTest");
    expect(json.steps).toHaveLength(1);
    expect(json.steps[0].name).toBe("Render");
    job.free();
    opts.free();
    template.free();
  });
});

// ── Step Dependency Graph ──────────────────────────────────────────

describe("StepDependencyGraph", () => {
  const MULTI_STEP = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "MultiStep",
    steps: [
      {
        name: "Composite",
        script: { actions: { onRun: { command: "composite" } } },
        dependencies: [{ dependsOn: "Render" }],
      },
      {
        name: "Render",
        script: { actions: { onRun: { command: "render" } } },
      },
    ],
  });

  it("returns topological order", () => {
    const template = mod.decodeJobTemplate(MULTI_STEP);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    const graph = new mod.StepDependencyGraph(job);
    const order = graph.topologicalOrder();
    expect(order.indexOf("Render")).toBeLessThan(order.indexOf("Composite"));
    graph.free();
    job.free();
    opts.free();
    template.free();
  });

  it("orders a step: entry (ENV_PARAMS) as a dependsOn entry", () => {
    const doc = JSON.parse(MULTI_STEP);
    doc.extensions = ["ENV_PARAMS", "EXPR"];
    doc.steps[0].dependencies = [{ step: "Render" }];
    const template = mod.decodeJobTemplate(JSON.stringify(doc));
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    // The Job has no `step` key: the entry is a `dependsOn` there.
    expect(job.toJSON().steps[0].dependencies).toEqual([{ dependsOn: "Render" }]);
    const graph = new mod.StepDependencyGraph(job);
    const order = graph.topologicalOrder();
    expect(order.indexOf("Render")).toBeLessThan(order.indexOf("Composite"));
    graph.free();
    job.free();
    opts.free();
    template.free();
  });

  it("rejects a step: entry without ENV_PARAMS", () => {
    const doc = JSON.parse(MULTI_STEP);
    doc.steps[0].dependencies = [{ step: "Render" }];
    expect(() => mod.decodeJobTemplate(JSON.stringify(doc))).toThrow(
      "Model validation error: 1 validation error for JobTemplate\n" +
        "steps[0] -> dependencies[0]:\n" +
        "\tthe 'step' form of a dependency requires the ENV_PARAMS extension.",
    );
  });
});

// ── Merge Parameter Definitions ────────────────────────────────────

describe("mergeJobParameterDefinitions", () => {
  it("returns parameter definitions", () => {
    const template = mod.decodeJobTemplate(
      JSON.stringify({
        specificationVersion: "jobtemplate-2023-09",
        name: "Test",
        parameterDefinitions: [
          { name: "Frames", type: "STRING", default: "1-10" },
          { name: "Quality", type: "INT", default: 5 },
        ],
        steps: [
          {
            name: "S1",
            script: { actions: { onRun: { command: "echo" } } },
          },
        ],
      })
    );
    const merged = mod.mergeJobParameterDefinitions(template);
    expect(merged).toHaveLength(2);
    // Verify it's an array of objects (structure may vary)
    expect(merged[0]).toBeDefined();
    expect(merged[1]).toBeDefined();
    template.free();
  });
});

// ── Evaluate Let Bindings ──────────────────────────────────────────

describe("evaluateLetBindings", () => {
  it("evaluates let bindings with expression references", () => {
    const st = new mod.SymbolTable();
    st.setString("Param.X", "hello");
    // RHS of let binding is an expression, result stored at top level
    const result = mod.evaluateLetBindings(["Y=Param.X"], st);
    // allPaths should include the new binding
    const paths = result.allPaths();
    expect(paths.some((p) => p.includes("Y"))).toBe(true);
    result.free();
    st.free();
  });
});

// ── PathParameterOptions ───────────────────────────────────────────

describe("PathParameterOptions", () => {
  it("constructor sets required fields and safe defaults", () => {
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    expect(opts.jobTemplateDir).toBe("/tmpl");
    expect(opts.currentWorkingDir).toBe("/cwd");
    // PathFormat.Posix matches openjd_expr::PathFormat::host() on wasm32.
    expect(opts.pathFormat).toBe(mod.PathFormat.Posix);
    expect(opts.allowTemplateDirWalkUp).toBe(false);
    expect(opts.allowUriPathValues).toBe(false);
    opts.free();
  });

  it("setters update fields", () => {
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    opts.jobTemplateDir = "/other";
    opts.currentWorkingDir = "/wd";
    opts.pathFormat = mod.PathFormat.Windows;
    opts.allowTemplateDirWalkUp = true;
    opts.allowUriPathValues = true;

    expect(opts.jobTemplateDir).toBe("/other");
    expect(opts.currentWorkingDir).toBe("/wd");
    expect(opts.pathFormat).toBe(mod.PathFormat.Windows);
    expect(opts.allowTemplateDirWalkUp).toBe(true);
    expect(opts.allowUriPathValues).toBe(true);
    opts.free();
  });

  it("PathFormat exposes Uri variant (parity with Rust)", () => {
    expect(mod.PathFormat.Uri).toBeDefined();
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    opts.pathFormat = mod.PathFormat.Uri;
    expect(opts.pathFormat).toBe(mod.PathFormat.Uri);
    opts.free();
  });
});

// ── F1 regression guards: PATH-default walk-up protection ─────────

describe("createJob PATH default walk-up protection", () => {
  const TEMPLATE_ABS_PATH_DEFAULT = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    parameterDefinitions: [
      { name: "Out", type: "PATH", default: "/etc/passwd" },
    ],
    steps: [
      { name: "S", script: { actions: { onRun: { command: "x" } } } },
    ],
  });

  it("rejects absolute PATH default with default options (F1)", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_ABS_PATH_DEFAULT);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    expect(() => mod.createJob(template, {}, opts)).toThrow(/absolute path/);
    opts.free();
    template.free();
  });

  it("accepts absolute PATH default when allowTemplateDirWalkUp=true", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_ABS_PATH_DEFAULT);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    opts.allowTemplateDirWalkUp = true;
    const job = mod.createJob(template, {}, opts);
    expect(job.name).toBe("T");
    job.free();
    opts.free();
    template.free();
  });
});

describe("createJob URI path value protection", () => {
  const TEMPLATE_URI_PATH_DEFAULT = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    extensions: ["EXPR"],
    parameterDefinitions: [
      { name: "Out", type: "PATH", default: "s3://bucket/key" },
    ],
    steps: [
      { name: "S", script: { actions: { onRun: { command: "x" } } } },
    ],
  });

  it("rejects URI PATH default with default options (F3)", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_URI_PATH_DEFAULT);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    expect(() => mod.createJob(template, {}, opts)).toThrow(
      /URI path values are not permitted/
    );
    opts.free();
    template.free();
  });

  it("accepts URI PATH default when allowUriPathValues=true", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_URI_PATH_DEFAULT);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    opts.allowUriPathValues = true;
    const job = mod.createJob(template, {}, opts);
    expect(job.name).toBe("T");
    job.free();
    opts.free();
    template.free();
  });
});

describe("preprocessJobParameters", () => {
  it("applies the same options as createJob (F1 via preprocess)", () => {
    const template = mod.decodeJobTemplate(
      JSON.stringify({
        specificationVersion: "jobtemplate-2023-09",
        name: "T",
        parameterDefinitions: [
          { name: "Out", type: "PATH", default: "/etc/passwd" },
        ],
        steps: [
          { name: "S", script: { actions: { onRun: { command: "x" } } } },
        ],
      })
    );
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    expect(() => mod.preprocessJobParameters(template, {}, opts)).toThrow(
      /absolute path/
    );
    opts.free();
    template.free();
  });
});

// ── CallerLimits ────────────────────────────────────────────────────
//
// CallerLimits is exposed as a plain structural type
// ({ maxTemplateSize: N, maxTaskCount: Nn, ... }) rather than a
// wasm_bindgen class. Callers construct object literals and reuse
// them freely across calls; there is no .free() ceremony.

describe("decodeJobTemplate CallerLimits enforcement (F4)", () => {
  const MINIMAL_TEMPLATE = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    steps: [
      { name: "S1", script: { actions: { onRun: { command: "x" } } } },
      { name: "S2", script: { actions: { onRun: { command: "x" } } } },
    ],
  });

  it("rejects template exceeding maxTemplateSize", () => {
    expect(() =>
      mod.decodeJobTemplate(MINIMAL_TEMPLATE, undefined, {
        maxTemplateSize: 50,
      })
    ).toThrow(/exceeds caller limit/);
  });

  it("accepts template under maxTemplateSize", () => {
    const t = mod.decodeJobTemplate(MINIMAL_TEMPLATE, undefined, {
      maxTemplateSize: 1_000_000,
    });
    expect(t.name).toBe("T");
    t.free();
  });

  it("rejects template exceeding maxStepCount", () => {
    expect(() =>
      mod.decodeJobTemplate(MINIMAL_TEMPLATE, undefined, { maxStepCount: 1 })
    ).toThrow(/[Ss]tep/);
  });

  it("applies maxStepEnvironmentEntries to a Step's environment: entries", () => {
    const doc = JSON.stringify({
      specificationVersion: "jobtemplate-2023-09",
      extensions: ["EXPR", "ENV_PARAMS"],
      name: "T",
      steps: [
        {
          name: "S1",
          dependencies: [
            { environment: "A", required: false },
            { environment: "B", required: false },
          ],
          script: { actions: { onRun: { command: "x" } } },
        },
      ],
    });
    expect(() =>
      mod.decodeJobTemplate(doc, undefined, { maxStepEnvironmentEntries: 1 })
    ).toThrow(
      "steps[0] -> dependencies:\n\texceeds caller limit of 1 'environment' entries (2 entries)."
    );
    const t = mod.decodeJobTemplate(doc, undefined, {
      maxStepEnvironmentEntries: 2,
    });
    expect(t.name).toBe("T");
    t.free();
  });

  it("accepts template when no caller limits are passed (default)", () => {
    const t = mod.decodeJobTemplate(MINIMAL_TEMPLATE);
    expect(t.name).toBe("T");
    t.free();
  });

  it("accepts the same limits object reused across multiple calls", () => {
    const limits = { maxTemplateSize: 1_000_000 };
    const t1 = mod.decodeJobTemplate(MINIMAL_TEMPLATE, undefined, limits);
    const t2 = mod.decodeJobTemplate(MINIMAL_TEMPLATE, undefined, limits);
    expect(t1.name).toBe("T");
    expect(t2.name).toBe("T");
    t1.free();
    t2.free();
  });

  it("accepts maxTaskCount as a BigInt (u64)", () => {
    // maxTaskCount isn't checked by decode, but the deserializer
    // must accept it without complaint for forward compatibility
    // with createJob — same options object often gets reused.
    const t = mod.decodeJobTemplate(MINIMAL_TEMPLATE, undefined, {
      maxTaskCount: 1_000_000n,
    });
    expect(t.name).toBe("T");
    t.free();
  });
});

describe("decodeJobTemplateFromObject CallerLimits enforcement", () => {
  it("rejects object with too many steps", () => {
    const obj = {
      specificationVersion: "jobtemplate-2023-09",
      name: "T",
      steps: [
        { name: "S1", script: { actions: { onRun: { command: "x" } } } },
        { name: "S2", script: { actions: { onRun: { command: "x" } } } },
      ],
    };
    expect(() =>
      mod.decodeJobTemplateFromObject(obj, { maxStepCount: 1 })
    ).toThrow(/[Ss]tep/);
  });
});

describe("createJob CallerLimits enforcement (F4)", () => {
  const TEMPLATE_WITH_TASKS = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    steps: [
      {
        name: "S",
        parameterSpace: {
          taskParameterDefinitions: [
            { name: "F", type: "INT", range: "1-10" },
          ],
        },
        script: { actions: { onRun: { command: "x" } } },
      },
    ],
  });

  it("rejects job exceeding maxTaskCount", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_TASKS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    expect(() =>
      mod.createJob(template, {}, opts, { maxTaskCount: 5n })
    ).toThrow(/[Tt]ask/);
    opts.free();
    template.free();
  });

  it("accepts job under maxTaskCount", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_TASKS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts, { maxTaskCount: 100n });
    expect(job.name).toBe("T");
    job.free();
    opts.free();
    template.free();
  });

  it("accepts job when no caller limits are passed (default)", () => {
    const template = mod.decodeJobTemplate(TEMPLATE_WITH_TASKS);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    expect(job.name).toBe("T");
    job.free();
    opts.free();
    template.free();
  });
});

// ── EvalOptions ─────────────────────────────────────────────────────
//
// EvalOptions is a plain structural type ({ memoryLimit?, operationLimit? })
// passed as the optional trailing argument to evaluateExpression and
// ParsedExpression.evaluate. Omitting it, or passing undefined / {},
// keeps the built-in defaults. Callers can reuse the same options
// literal across calls — there is no .free() ceremony, matching the
// CallerLimits pattern.

describe("evaluateExpression EvalOptions enforcement (F5)", () => {
  it("respects memoryLimit override — rejects memory-blowing expression", () => {
    const st = new mod.SymbolTable();
    expect(() =>
      mod.evaluateExpression("'x' * 1000000", st, undefined, {
        memoryLimit: 1_000,
      })
    ).toThrow(/memory/i);
    st.free();
  });

  it("respects operationLimit override — rejects op-exhausting expression", () => {
    const st = new mod.SymbolTable();
    expect(() =>
      mod.evaluateExpression(
        "sum([i for i in range(10000)])",
        st,
        undefined,
        { operationLimit: 10 }
      )
    ).toThrow(/operation/i);
    st.free();
  });

  it("accepts the same options literal reused across calls", () => {
    const st = new mod.SymbolTable();
    const opts = { memoryLimit: 50_000_000, operationLimit: 1_000_000 };
    const r1 = mod.evaluateExpression("1 + 1", st, undefined, opts);
    const r2 = mod.evaluateExpression("2 + 2", st, undefined, opts);
    expect(r1.toString()).toBe("2");
    expect(r2.toString()).toBe("4");
    r1.free();
    r2.free();
    st.free();
  });

  it("defaults stay in effect when options are omitted", () => {
    const st = new mod.SymbolTable();
    const r = mod.evaluateExpression("sum([i for i in range(100)])", st);
    expect(r.toString()).toBe("4950");
    r.free();
    st.free();
  });

  it("accepts empty options literal as equivalent to undefined", () => {
    const st = new mod.SymbolTable();
    const r = mod.evaluateExpression("1 + 1", st, undefined, {});
    expect(r.toString()).toBe("2");
    r.free();
    st.free();
  });
});

describe("ParsedExpression.evaluate EvalOptions enforcement (F5)", () => {
  it("applies options when a library is passed", () => {
    const st = new mod.SymbolTable();
    const lib = mod.getDefaultLibrary();
    const ops = "sum([i for i in range(100)])";
    const opsError =
      "Expression operation count (11) exceeded limit (10)\n" +
      "  sum([i for i in range(100)])\n" +
      "                  ^~~~~~~~~~";
    const mem = "'x' * 1000000";
    const memError =
      "Expression memory usage (1000088 bytes) exceeded limit (1000 bytes)\n" +
      "  'x' * 1000000\n" +
      "  ~~~~^~~~~~~~~";
    const parsedOps = mod.parseExpression(ops);
    const parsedMem = mod.parseExpression(mem);
    expect(() => parsedOps.evaluate(st, lib, { operationLimit: 10 })).toThrow(opsError);
    expect(() => mod.evaluateExpression(ops, st, lib, { operationLimit: 10 })).toThrow(opsError);
    expect(() => parsedMem.evaluate(st, lib, { memoryLimit: 1_000 })).toThrow(memError);
    expect(() => mod.evaluateExpression(mem, st, lib, { memoryLimit: 1_000 })).toThrow(memError);
    parsedOps.free();
    parsedMem.free();
    lib.free();
    st.free();
  });

  it("respects memoryLimit override", () => {
    const parsed = mod.parseExpression("'x' * 1000000");
    const st = new mod.SymbolTable();
    expect(() =>
      parsed.evaluate(st, undefined, { memoryLimit: 1_000 })
    ).toThrow(/memory/i);
    st.free();
    parsed.free();
  });

  it("accepts default when options are omitted", () => {
    const parsed = mod.parseExpression("2 + 3");
    const st = new mod.SymbolTable();
    const r = parsed.evaluate(st);
    expect(r.toString()).toBe("5");
    r.free();
    st.free();
    parsed.free();
  });

  it("works with a library argument and options together", () => {
    const parsed = mod.parseExpression("1 + 1");
    const st = new mod.SymbolTable();
    const lib = mod.getDefaultLibrary();
    const r = parsed.evaluate(st, lib, {
      memoryLimit: 10_000_000,
      operationLimit: 100_000,
    });
    expect(r.toString()).toBe("2");
    r.free();
    lib.free();
    st.free();
    parsed.free();
  });
});

// ── Operation counting: a read's charge on wasm32 ──────────────────

describe("Operation counting", () => {
  // specs/expr/evaluator.md, Operation Counting: a read is charged one
  // operation for each whole 256 bytes of the copy it returns, measured the
  // same on every target. Each read of x copies 1,000 strings of 224 bytes,
  // 256 bytes each with the 32 charged for its allocation, so 1,000
  // operations, and the expression counts 3,007 here as on a 64-bit target.
  // A charge by memory size would be 922 a read on wasm32, where a string's
  // header is 12 bytes, and 969 on a 64-bit target.
  it("charges a read the same as a 64-bit target does", () => {
    const st = new mod.SymbolTable();
    const lib = mod.getDefaultLibrary();
    const expr = "[len(x) + len(x) for x in [['a' * 224] * 1000]]";
    expect(() =>
      mod.evaluateExpression(expr, st, lib, { operationLimit: 3006 })
    ).toThrow(
      "Expression operation count (3007) exceeded limit (3006)\n" +
        "  [len(x) + len(x) for x in [['a' * 224] * 1000]]\n" +
        "   ~~~~~~~^~~~~~~~"
    );
    const r = mod.evaluateExpression(expr, st, lib, { operationLimit: 3007 });
    expect(r.toString()).toBe("[2000]");
    r.free();
    lib.free();
    st.free();
  });
});

// ── SymbolTable: dotted-key surface (F6) ────────────────────────────

describe("SymbolTable dotted-key surface (F6)", () => {
  it("rejects nesting under an existing scalar", () => {
    const st = new mod.SymbolTable();
    st.setString("A", "leaf");
    expect(() => st.setString("A.B", "child")).toThrow(/A/);
    st.free();
  });

  it("rejects scalar assignment over an existing subtable", () => {
    const st = new mod.SymbolTable();
    st.setString("Param.Frames", "1-10");
    const v = mod.ExprValue.int(99n);
    expect(() => st.set("Param", v)).toThrow(/Param/);
    v.free();
    st.free();
  });

  it("supports deep nesting round-trip", () => {
    const st = new mod.SymbolTable();
    st.setString("A.B.C", "deep");
    const got = st.get("A.B.C");
    expect(got.toString()).toBe("deep");
    expect(st.has("A.B.C")).toBe(true);
    expect(st.has("A.B")).toBe(false);   // intermediate is a table
    expect(st.has("A")).toBe(false);     // intermediate is a table
    got.free();
    st.free();
  });

  it("overwrites a scalar at the same key", () => {
    const st = new mod.SymbolTable();
    st.setString("Param.X", "old");
    st.setString("Param.X", "new");
    const got = st.get("Param.X");
    expect(got.toString()).toBe("new");
    got.free();
    st.free();
  });

  it("get returns undefined for an unset key", () => {
    const st = new mod.SymbolTable();
    expect(st.get("Missing.Key")).toBeUndefined();
    st.free();
  });
});

// ── getSupportedExtensions + supportedExtensions passthrough (F8) ───

describe("getSupportedExtensions (F8)", () => {
  it("returns the full default allowlist", () => {
    const exts = mod.getSupportedExtensions();
    expect(exts.length).toBe(6);
    expect(exts).toContain("TASK_CHUNKING");
    expect(exts).toContain("REDACTED_ENV_VARS");
    expect(exts).toContain("FEATURE_BUNDLE_1");
    expect(exts).toContain("EXPR");
    expect(exts).toContain("WRAP_ACTIONS");
    expect(exts).toContain("ENV_PARAMS");
  });
});

describe("supportedExtensions enforcement on decode (F8)", () => {
  const TEMPLATE_USING_EXPR = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    extensions: ["EXPR"],
    steps: [
      { name: "S", script: { actions: { onRun: { command: "x" } } } },
    ],
  });

  const TEMPLATE_NO_EXTENSIONS = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    steps: [
      { name: "S", script: { actions: { onRun: { command: "x" } } } },
    ],
  });

  it("default (omitted) accepts EXPR template", () => {
    const t = mod.decodeJobTemplate(TEMPLATE_USING_EXPR);
    expect(t.name).toBe("T");
    t.free();
  });

  it("rejects EXPR template when EXPR is not in the allowlist", () => {
    expect(() =>
      mod.decodeJobTemplate(TEMPLATE_USING_EXPR, undefined, undefined, [
        "TASK_CHUNKING",
      ])
    ).toThrow(/EXPR|extension/i);
  });

  it("empty allowlist accepts a template that uses no extensions", () => {
    const t = mod.decodeJobTemplate(
      TEMPLATE_NO_EXTENSIONS,
      undefined,
      undefined,
      []
    );
    expect(t.name).toBe("T");
    t.free();
  });

  it("empty allowlist rejects an EXPR template", () => {
    expect(() =>
      mod.decodeJobTemplate(TEMPLATE_USING_EXPR, undefined, undefined, [])
    ).toThrow(/EXPR|extension/i);
  });

  it("allowlist containing EXPR accepts EXPR template", () => {
    const t = mod.decodeJobTemplate(
      TEMPLATE_USING_EXPR,
      undefined,
      undefined,
      ["EXPR"]
    );
    expect(t.name).toBe("T");
    t.free();
  });

  it("allowlist derived from getSupportedExtensions accepts all templates", () => {
    const defaults = mod.getSupportedExtensions();
    const t = mod.decodeJobTemplate(
      TEMPLATE_USING_EXPR,
      undefined,
      undefined,
      defaults
    );
    expect(t.name).toBe("T");
    t.free();
  });

  it("accepts the same allowlist array reused across multiple calls", () => {
    const allowlist = mod.getSupportedExtensions();
    const t1 = mod.decodeJobTemplate(TEMPLATE_NO_EXTENSIONS, undefined, undefined, allowlist);
    const t2 = mod.decodeJobTemplate(TEMPLATE_USING_EXPR, undefined, undefined, allowlist);
    expect(t1.name).toBe("T");
    expect(t2.name).toBe("T");
    t1.free();
    t2.free();
  });
});

describe("supportedExtensions on decodeJobTemplateFromObject (F8)", () => {
  it("rejects EXPR template under restricted allowlist", () => {
    const obj = {
      specificationVersion: "jobtemplate-2023-09",
      name: "T",
      extensions: ["EXPR"],
      steps: [
        { name: "S", script: { actions: { onRun: { command: "x" } } } },
      ],
    };
    expect(() =>
      mod.decodeJobTemplateFromObject(obj, undefined, ["TASK_CHUNKING"])
    ).toThrow(/EXPR|extension/i);
  });
});

describe("StepParameterSpaceIterator", () => {
  const TEMPLATE = JSON.stringify({
    specificationVersion: "jobtemplate-2023-09",
    name: "T",
    steps: [
      {
        name: "Frames",
        parameterSpace: {
          taskParameterDefinitions: [{ name: "F", type: "INT", range: "1-3" }],
        },
        script: { actions: { onRun: { command: "x" } } },
      },
      { name: "Bare", script: { actions: { onRun: { command: "x" } } } },
    ],
  });

  const withIter = (stepName, body) => {
    const template = mod.decodeJobTemplate(TEMPLATE);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(template, {}, opts);
    try {
      body(() => new mod.StepParameterSpaceIterator(job, stepName));
    } finally {
      job.free();
      opts.free();
      template.free();
    }
  };

  it("reads a step's tasks by index", () => {
    withIter("Frames", (make) => {
      const iter = make();
      expect(iter.count).toBe(3n);
      expect(iter.names).toEqual(["F"]);
      expect(iter.get(2n).get("F")).toBe("3");
      expect(() => iter.get(3n)).toThrow(new Error("Index 3 out of range"));
      iter.free();
    });
  });

  it("gives a step without a parameter space one task", () => {
    withIter("Bare", (make) => {
      const iter = make();
      expect(iter.count).toBe(1n);
      expect(iter.get(0n).size).toBe(0);
      iter.free();
    });
  });

  it("rejects an unknown step name", () => {
    withIter("Nope", (make) => {
      expect(make).toThrow(new Error("Job has no step named 'Nope'"));
    });
  });
});

// ── Counts above 2^32 (wasm32) ─────────────────────────────────────
//
// WebAssembly is a 32-bit target, so `usize` is 32 bits here. Task, chunk,
// and value counts are 64-bit end to end; these ranges have more values
// than a 32-bit count can hold. Each is built from text, so no test lists
// its values.

describe("task counts above 2^32 (wasm32)", () => {
  const chunkTemplate = (range, defaultTaskCount, rangeConstraint) =>
    JSON.stringify({
      specificationVersion: "jobtemplate-2023-09",
      extensions: ["TASK_CHUNKING"],
      name: "T",
      steps: [
        {
          name: "S",
          parameterSpace: {
            taskParameterDefinitions: [
              {
                name: "F",
                type: "CHUNK[INT]",
                range,
                chunks: { defaultTaskCount, rangeConstraint },
              },
            ],
          },
          script: { actions: { onRun: { command: "x" } } },
        },
      ],
    });

  // Creates the job, runs `body(job)`, and frees everything.
  const withJob = (templateText, limits, body) => {
    const template = mod.decodeJobTemplate(templateText);
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    try {
      const job = mod.createJob(template, {}, opts, limits);
      try {
        body(job);
      } finally {
        job.free();
      }
    } finally {
      opts.free();
      template.free();
    }
  };

  // The chunk strings at `indices`, from the step's parameter space.
  const chunksAt = (job, indices) => {
    const iter = new mod.StepParameterSpaceIterator(job, "S");
    try {
      return { count: iter.count, chunks: indices.map((i) => iter.get(i).get("F")) };
    } finally {
      iter.free();
    }
  };

  it("counts and splits CONTIGUOUS 1-5000000000", () => {
    withJob(chunkTemplate("1-5000000000", 1000000000, "CONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [0n, 1n, 4n])).toEqual({
        count: 5n,
        chunks: ["1-1000000000", "1000000001-2000000000", "4000000001-5000000000"],
      });
    });
  });

  it("counts and splits NONCONTIGUOUS 1-5000000000", () => {
    withJob(chunkTemplate("1-5000000000", 1000000000, "NONCONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [0n, 4n])).toEqual({
        count: 5n,
        chunks: ["1-1000000000", "4000000001-5000000000"],
      });
    });
  });

  it("counts every value of 1-4294967296 as a task", () => {
    withJob(chunkTemplate("1-4294967296", 1, "CONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [0n, 4294967295n])).toEqual({
        count: 4294967296n,
        chunks: ["1-1", "4294967296-4294967296"],
      });
    });
  });

  it("places CONTIGUOUS chunks at offsets of 2^32 and beyond", () => {
    // An offset into an interval past 2^32 wraps a 32-bit usize: index
    // 4294967296 of 1-5000000000 read "705032704-705032704" that way.
    withJob(chunkTemplate("1-5000000000", 1, "CONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [4294967295n, 4294967296n, 4999999999n])).toEqual({
        count: 5000000000n,
        chunks: ["4294967296-4294967296", "4294967297-4294967297", "5000000000-5000000000"],
      });
    });
    withJob(chunkTemplate("1-10000000000", 1000000000, "CONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [4n, 5n, 9n])).toEqual({
        count: 10n,
        chunks: ["4000000001-5000000000", "5000000001-6000000000", "9000000001-10000000000"],
      });
    });
  });

  it("splits 1-4294967296 into two chunks of 2^31", () => {
    withJob(chunkTemplate("1-4294967296", 2147483648, "CONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [0n, 1n])).toEqual({
        count: 2n,
        chunks: ["1-2147483648", "2147483649-4294967296"],
      });
    });
  });

  it("keeps a defaultTaskCount above 2^32", () => {
    withJob(chunkTemplate("1-5000000000", 4294967297, "CONTIGUOUS"), undefined, (job) => {
      expect(chunksAt(job, [0n, 1n])).toEqual({
        count: 2n,
        chunks: ["1-2500000000", "2500000001-5000000000"],
      });
      const chunks = job.toJSON().steps[0].parameterSpace.taskParameterDefinitions.get("F")
        .chunkInt.chunks;
      expect(chunks.defaultTaskCount).toBe(4294967297);
    });
  });

  it("rejects an index past the last task", () => {
    withJob(chunkTemplate("1-4294967296", 1, "CONTIGUOUS"), undefined, (job) => {
      const iter = new mod.StepParameterSpaceIterator(job, "S");
      try {
        expect(() => iter.get(4294967296n)).toThrow(new Error("Index 4294967296 out of range"));
      } finally {
        iter.free();
      }
    });
  });

  it("rejects indices outside u64 instead of wrapping them", () => {
    // A wasm-bindgen u64 parameter would wrap 2^64 to 0 (task 0) and -1 to
    // 2^64 - 1; the index is range-checked as a bigint instead.
    withJob(chunkTemplate("1-5000000000", 1000000000, "CONTIGUOUS"), undefined, (job) => {
      const iter = new mod.StepParameterSpaceIterator(job, "S");
      try {
        expect(() => iter.get(2n ** 64n)).toThrow(new Error("Index 18446744073709551616 out of range"));
        expect(() => iter.get(2n ** 64n + 1n)).toThrow(new Error("Index 18446744073709551617 out of range"));
        expect(() => iter.get(-1n)).toThrow(new Error("Index -1 out of range"));
        expect(() => iter.get(1)).toThrow(new Error("Index must be a bigint"));
      } finally {
        iter.free();
      }
    });
  });

  it("counts a product of parameters beyond 2^32", () => {
    // 100000 x 100000 tasks: a 32-bit usize product overflowed here.
    const template = mod.decodeJobTemplate(
      JSON.stringify({
        specificationVersion: "jobtemplate-2023-09",
        name: "T",
        steps: [
          {
            name: "S",
            parameterSpace: {
              taskParameterDefinitions: [
                { name: "A", type: "INT", range: "1-100000" },
                { name: "B", type: "INT", range: "1-100000" },
              ],
            },
            script: { actions: { onRun: { command: "x" } } },
          },
        ],
      })
    );
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    try {
      const job = mod.createJob(template, {}, opts);
      const iter = new mod.StepParameterSpaceIterator(job, "S");
      expect(iter.count).toBe(10000000000n);
      const last = iter.get(9999999999n);
      expect([last.get("A"), last.get("B")]).toEqual(["100000", "100000"]);
      const middle = iter.get(4294967296n);
      expect([middle.get("A"), middle.get("B")]).toEqual(["42950", "67297"]);
      iter.free();
      job.free();
      expect(() => mod.createJob(template, {}, opts, { maxTaskCount: 1000000n })).toThrow(
        new Error(
          "Model validation error: 1 validation error for Template\n" +
            "Template: Total task count (10000000000) exceeds caller limit of 1000000."
        )
      );
    } finally {
      opts.free();
      template.free();
    }
  });

  it("enforces maxTaskCount on 1-5000000000", () => {
    expect(() =>
      withJob(chunkTemplate("1-5000000000", 1000000000, "CONTIGUOUS"), { maxTaskCount: 1000000n }, () => {})
    ).toThrow(
      new Error(
        "Model validation error: 1 validation error for Template\n" +
          "Template: Total task count (5000000000) exceeds caller limit of 1000000."
      )
    );
  });

  it("enforces maxTaskCount on 1-4294967296", () => {
    expect(() =>
      withJob(chunkTemplate("1-4294967296", 1, "CONTIGUOUS"), { maxTaskCount: 1000000n }, () => {})
    ).toThrow(
      new Error(
        "Model validation error: 1 validation error for Template\n" +
          "Template: Total task count (4294967296) exceeds caller limit of 1000000."
      )
    );
  });

  it("accepts a maxTaskCount equal to the exact task count", () => {
    withJob(chunkTemplate("1-5000000000", 1000000000, "CONTIGUOUS"), { maxTaskCount: 5000000000n }, (job) => {
      expect(job.name).toBe("T");
    });
  });

  // Evaluates `expr` and returns the error message it throws.
  const evalError = (expr) => {
    const st = new mod.SymbolTable();
    try {
      mod.evaluateExpression(expr, st);
      return null;
    } catch (e) {
      return e.message;
    } finally {
      st.free();
    }
  };

  it("charges the operation budget for a list plus a range of 2^32 values", () => {
    // The list's length plus the range's saturated 2^32 - 1 wraps a 32-bit
    // usize to 0 without saturating addition.
    expect(evalError("[1] + range_expr('1-4294967296')")).toBe(
      "Expression operation count (at least 4294967295) exceeded limit (10000000)\n" +
        "  [1] + range_expr('1-4294967296')\n" +
        "  ~~~~^~~~~~~~~~~~~~~~~~~~~~~~~~~~"
    );
    expect(evalError("range_expr('1-4294967296') + [1]")).toBe(
      "Expression operation count (at least 4294967295) exceeded limit (10000000)\n" +
        "  range_expr('1-4294967296') + [1]\n" +
        "  ~~~~~~~~~~~~~~~~~~~~~~~~~~~^~~~~"
    );
  });

  it("reports a range's exact length in an index error", () => {
    expect(evalError("range_expr('1-5000000000')[5000000000]")).toBe(
      "Index 5000000000 out of bounds for range_expr of length 5000000000\n" +
        "  range_expr('1-5000000000')[5000000000]\n" +
        "  ~~~~~~~~~~~~~~~~~~~~~~~~~~^~~~~~~~~~~~"
    );
  });

  it("charges the operation budget for concatenating two ranges of 2^31 values", () => {
    // The two lengths sum to 2^32, which wraps a 32-bit usize to 0, so a
    // wrapping charge would skip the budget (then trap building 2^32 values).
    // The charge saturates at usize::MAX instead, so the count reads "at least".
    const st = new mod.SymbolTable();
    try {
      expect(() =>
        mod.evaluateExpression("range_expr('1-2147483648') + range_expr('1-2147483648')", st)
      ).toThrow(
        new Error(
          "Expression operation count (at least 4294967295) exceeded limit (10000000)\n" +
            "  range_expr('1-2147483648') + range_expr('1-2147483648')\n" +
            "  ~~~~~~~~~~~~~~~~~~~~~~~~~~~^~~~~~~~~~~~~~~~~~~~~~~~~~~~"
        )
      );
    } finally {
      st.free();
    }
  });

  it("rejects a saturated memory projection under the largest limits", () => {
    // 2^27 values fit the operation limit but not the memory limit: the
    // projected size saturates at usize::MAX, which is over every limit.
    // Without that rule this trapped.
    const st = new mod.SymbolTable();
    try {
      expect(() =>
        mod.evaluateExpression("list(range_expr('1-134217728'))", st, undefined, {
          operationLimit: 4294967295,
          memoryLimit: 4294967295,
        })
      ).toThrow(
        new Error(
          "Expression memory usage (at least 4294967295 bytes) exceeded limit (4294967295 bytes)\n" +
            "  list(range_expr('1-134217728'))\n" +
            "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~"
        )
      );
    } finally {
      st.free();
    }
  });

  it("rejects a saturated charge under the largest operation limit", () => {
    // 4294967295 is usize::MAX here, the largest operationLimit a caller
    // can pass. A saturated counter may stand for more, so it is over
    // every limit; a 64-bit build rejects the same input and limit with
    // the exact count. Without that rule this trapped.
    const st = new mod.SymbolTable();
    try {
      for (const [expr, caret] of [
        [
          "range_expr('1-2147483648') + range_expr('1-2147483648')",
          "  ~~~~~~~~~~~~~~~~~~~~~~~~~~~^~~~~~~~~~~~~~~~~~~~~~~~~~~~",
        ],
        ["list(range_expr('1-5000000000'))", "  ^~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~"],
      ]) {
        expect(() =>
          mod.evaluateExpression(expr, st, undefined, { operationLimit: 4294967295 })
        ).toThrow(
          new Error(
            "Expression operation count (at least 4294967295) exceeded limit (4294967295)\n" +
              `  ${expr}\n` +
              caret
          )
        );
      }
    } finally {
      st.free();
    }
  });
});
