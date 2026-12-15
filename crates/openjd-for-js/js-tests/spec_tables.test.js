// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

// The `Step` and `Environment` tables of specs/openjd-for-js/spec.md
// against `Job.toJSON()`: the tables name exactly the keys `toJSON()`
// gives, a type ending in `| undefined` is that of a key some Step or
// Environment leaves `undefined`, and every other key always has a value.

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
/// key to whether its type (the first code span of the Type cell) ends in
/// `| undefined`.
function specTable(name) {
  const lines = readFileSync(SPEC, "utf8").split("\n");
  const start = lines.indexOf(`#### \`${name}\``);
  expect(start, `heading for ${name}`).toBeGreaterThanOrEqual(0);
  const rows = new Map();
  for (const line of lines.slice(start + 1)) {
    if (line.startsWith("#")) break;
    const row = line.match(/^\| `([A-Za-z]+)` \| `([^`]*)`/);
    if (row) rows.set(row[1], /\\\| undefined$/.test(row[2]));
  }
  expect(rows.size, `rows of ${name}`).toBeGreaterThan(0);
  return rows;
}

/// Check `objects` against the table `name`.
function checkAgainst(name, objects) {
  const table = specTable(name);
  for (const object of objects) {
    for (const key of Object.keys(object)) {
      expect(table.has(key), `${name} key '${key}' is in the table`).toBe(true);
    }
  }
  for (const [key, optional] of table) {
    const values = objects.map((o) => o[key]);
    const someUndefined = values.some((v) => v === undefined);
    const someDefined = values.some((v) => v !== undefined);
    expect(someDefined, `${name}.${key} has a value for some probe`).toBe(true);
    expect(optional, `${name}.${key} is typed '| undefined'`).toBe(someUndefined);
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
