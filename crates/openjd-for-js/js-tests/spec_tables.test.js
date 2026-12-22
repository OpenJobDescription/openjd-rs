// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

// The `Step` and `Environment` tables of specs/openjd-for-js/spec.md
// against `Job.toJSON()`: the tables name exactly the keys `toJSON()`
// gives, each with the type its values have, and a type ends in
// `| undefined` exactly for a key some Step or Environment leaves
// `undefined`.

import { describe, it, expect, beforeAll } from "vitest";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { getModule } from "./helpers.js";

const SPEC = join(
  dirname(fileURLToPath(import.meta.url)),
  "..",
  "..",
  "..",
  "specs",
  "openjd-for-js",
  "spec.md",
);

/// The rows of the table under the heading "#### `name`": a map from each
/// key to its type (the first code span of the Type cell) and whether that
/// type ends in `| undefined`. A table line that is not a row of that form,
/// a repeated key, or a missing header or separator fails the test.
function specTable(name) {
  const lines = readFileSync(SPEC, "utf8").split("\n");
  const start = lines.indexOf(`#### \`${name}\``);
  expect(start, `heading for ${name}`).toBeGreaterThanOrEqual(0);
  const end = lines.findIndex((l, i) => i > start && l.startsWith("#"));
  const section = lines.slice(start + 1, end < 0 ? undefined : end);
  const first = section.findIndex((l) => l.startsWith("|"));
  expect(section[first], `${name} table header`).toBe("| Property | Type |");
  expect(section[first + 1], `${name} table separator`).toBe("|----------|------|");
  const rows = new Map();
  for (const line of section.slice(first + 2)) {
    if (!line.startsWith("|")) break;
    const row = line.match(/^\| `([A-Za-z]+)` \| `([^`]+)`.* \|$/);
    expect(row, `${name} row '${line}' has a key and a type`).not.toBeNull();
    expect(rows.has(row[1]), `${name} key '${row[1]}' is listed once`).toBe(false);
    const optional = /\\\| undefined$/.test(row[2]);
    rows.set(row[1], { optional, type: row[2].replace(/ \\\| undefined$/, "") });
  }
  expect(rows.size, `rows of ${name}`).toBeGreaterThan(0);
  return rows;
}

/// Split `text` at top-level commas (not inside `{}`, `<>` or `[]`).
function splitTop(text) {
  const parts = [];
  let depth = 0;
  let current = "";
  for (const c of text) {
    if ("{<[".includes(c)) depth++;
    if ("}>]".includes(c)) depth--;
    if (c === "," && depth === 0) {
      parts.push(current.trim());
      current = "";
    } else {
      current += c;
    }
  }
  if (current.trim()) parts.push(current.trim());
  return parts;
}

/// Whether `value` has the spec type `type`, as the Step section defines
/// the forms.
function hasType(value, type) {
  if (type === "string") return typeof value === "string";
  if (type === "Map" || type.startsWith("Map<")) return value instanceof Map;
  if (type.endsWith("[]")) {
    const element = type.slice(0, -2);
    return Array.isArray(value) && value.every((v) => hasType(v, element));
  }
  const isObject =
    typeof value === "object" && value !== null && !Array.isArray(value) && !(value instanceof Map);
  if (type.startsWith("{") && type.endsWith("}")) {
    if (!isObject) return false;
    const fields = new Map(
      splitTop(type.slice(1, -1)).map((f) => {
        const [key, fieldType] = f.split(/:\s*/);
        return [key, fieldType];
      }),
    );
    return Object.entries(value).every(
      ([k, v]) =>
        fields.has(k) && (v === undefined || fields.get(k) === undefined || hasType(v, fields.get(k))),
    );
  }
  if (/^[A-Z][A-Za-z]*$/.test(type)) return isObject;
  throw new Error(`unknown spec type '${type}'`);
}

/// Check `objects` against the table `name`.
function checkAgainst(name, objects) {
  const table = specTable(name);
  for (const object of objects) {
    for (const key of Object.keys(object)) {
      expect(table.has(key), `${name} key '${key}' is in the table`).toBe(true);
    }
  }
  for (const [key, { optional, type }] of table) {
    const values = objects.map((o) => o[key]);
    const someUndefined = values.some((v) => v === undefined);
    const defined = values.filter((v) => v !== undefined);
    expect(defined.length, `${name}.${key} has a value for some probe`).toBeGreaterThan(0);
    expect(optional, `${name}.${key} is typed '| undefined'`).toBe(someUndefined);
    for (const v of defined) {
      expect(hasType(v, type), `${name}.${key} has type '${type}'`).toBe(true);
    }
  }
}

const MINIMAL = {
  specificationVersion: "jobtemplate-2023-09",
  name: "J",
  steps: [{ name: "S", script: { actions: { onRun: { command: "x" } } } }],
};

// Every optional key of a Step and an Environment with a value.
const FULL = {
  specificationVersion: "jobtemplate-2023-09",
  extensions: ["ENV_PARAMS", "EXPR", "FEATURE_BUNDLE_1"],
  name: "J",
  parameterDefinitions: [{ name: "Gpus", type: "STRING", default: "" }],
  jobEnvironments: [
    {
      name: "E",
      description: "e",
      envParameterDefinitions: [{ name: "V", type: "STRING", default: "x" }],
      script: { actions: { onEnter: { command: "x", args: ["{{Job.Name}}"] } } },
      variables: { X: "{{Env.Param.V}}" },
    },
  ],
  steps: [
    { name: "A", script: { actions: { onRun: { command: "x" } } } },
    {
      name: "B",
      description: "b",
      parameterSpace: { taskParameterDefinitions: [{ name: "N", type: "INT", range: "1-2" }] },
      stepEnvironments: [
        { name: "SV", variables: { Y: "y" } },
        { name: "SS", script: { actions: { onEnter: { command: "x" } } } },
      ],
      hostRequirements: {
        amounts: [
          { name: "amount.worker.vcpu", min: 1 },
          { name: "amount.worker.gpu", min: "{{ 1 if Param.Gpus != '' else None }}" },
        ],
      },
      dependencies: [{ dependsOn: "A" }, { environment: "E", parameters: { V: "y" } }],
      script: { actions: { onRun: { command: "x", args: ["{{Task.Param.N}}"] } } },
    },
  ],
};

describe("spec.md's Step and Environment tables", () => {
  let mod;
  beforeAll(async () => {
    mod = await getModule();
  });

  /// The Steps of the Job `template` creates, from `toJSON()`.
  function steps(template) {
    const decoded = mod.decodeJobTemplate(JSON.stringify(template));
    const opts = new mod.PathParameterOptions("/tmpl", "/cwd");
    const job = mod.createJob(decoded, {}, opts);
    const json = job.toJSON();
    job.free();
    opts.free();
    decoded.free();
    return json;
  }

  it("match toJSON() for a minimal and a full Step and their Environments", () => {
    const minimal = steps(MINIMAL);
    const full = steps(FULL);
    const allSteps = [...minimal.steps, ...full.steps];
    checkAgainst("Step", allSteps);
    const environments = [
      ...(full.jobEnvironments ?? []),
      ...allSteps.flatMap((s) => s.stepEnvironments ?? []),
    ];
    expect(environments.length).toBe(3);
    checkAgainst("Environment", environments);
  });
});
