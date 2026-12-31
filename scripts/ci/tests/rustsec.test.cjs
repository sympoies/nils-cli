"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const test = require("node:test");

const advisory = {
  id: "RUSTSEC-2026-0001", package: "example", fixed: [">=1.1.0"],
  crates: ["consumer", "other"], severity: "Medium",
};

test("scheduled checks are serialized, least privilege and report errors", () => {
  const path = ".github/workflows/rustsec.yml";
  assert.ok(fs.existsSync(path), "missing six-hour advisory check");
  const workflow = fs.readFileSync(path, "utf8");
  assert.match(workflow, /cron: "\d+ \*\/6 \* \* \*"/);
  assert.match(workflow, /permissions:\n  contents: read\n  issues: write\n\n/);
  assert.match(workflow, /concurrency:[\s\S]+cancel-in-progress: false/);
  assert.match(workflow, /cargo-deny-audit.sh --report/);
  assert.match(workflow, /if: failure\(\)[\s\S]*::error::/);
  assert.doesNotMatch(workflow, /continue-on-error/);
});

test("one p1 issue per advisory including closed records, with UTC deadlines", async () => {
  const path = ".github/scripts/rustsec.cjs";
  assert.ok(fs.existsSync(path), "missing issue reporter");
  const { report } = require("../../../.github/scripts/rustsec.cjs");
  for (const severity of ["High", "Critical", "Medium", "Unknown"]) {
    const marker = "<!-- rustsec:" + advisory.id + " -->";
    const issues = [
      { user: { type: "Bot" }, pull_request: {}, body: marker },
      { user: { type: "User" }, body: marker },
    ];
    const github = {
      paginate: async (_, options, map) => {
        assert.equal(options.state, "all");
        return map({ data: issues });
      },
      rest: { issues: {
        listForRepo: () => {},
        create: async (issue) => { issues.push({ ...issue, user: { type: "Bot" } }); return { data: issue }; },
      } },
    };
    const now = () => Date.parse("2026-12-30T08:00:00Z");
    const input = { github, context: { repo: {} }, advisories: [{ ...advisory, severity }], now };
    await report(input);
    assert.equal(issues.length, 3);
    const issue = issues[2];
    assert.deepEqual(issue.labels, ["priority::p1"]);
    const day = ["High", "Critical"].includes(severity) ? "2026-12-31" : "2027-01-02";
    for (const field of [advisory.id, "example", ">=1.1.0", "consumer", "other", severity, day + "T08:00:00"]) {
      assert.ok(issue.body.includes(field), field);
    }
    issue.state = "closed";
    await report(input);
    assert.equal(issues.length, 3);
    github.paginate = async () => { throw new Error("unavailable"); };
    await assert.rejects(report(input), /unavailable/);
    assert.equal(issues.length, 3);
  }
});
