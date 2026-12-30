"use strict";

async function report({ github, context, advisories, now = Date.now }) {
  if (advisories.length === 0) return;
  // Include closed records even if a maintainer removed the priority label.
  const existing = await github.paginate(github.rest.issues.listForRepo, {
    ...context.repo, state: "all", per_page: 100,
  }, response => response.data.filter(issue => !issue.pull_request && issue.user?.type === "Bot")
    .map(issue => issue.body?.match(/^<!-- rustsec:(RUSTSEC-\d+-\d+) -->/m)?.[1]).filter(Boolean));
  const seen = new Set(existing);
  for (const { id, package: name, fixed, severity, crates } of advisories) {
    if (seen.has(id)) continue;
    const days = ["High", "Critical"].includes(severity) ? 1 : 3;
    const due = new Date(now() + days * 86400000);
    const code = value => "`" + value.replace(/[`\r\n]/g, " ") + "`";
    const body = [
      `<!-- rustsec:${id} -->`,
      `[${id}](https://rustsec.org/advisories/${id}.html) affects ${code(name)}.`,
      "",
      `- Fixed versions: ${fixed.map(code).join(" or ") || "None listed"}`,
      `- Affected workspace crates: ${crates.map(code).join(", ")}`,
      `- Severity: ${severity}`,
      `- Due: ${due.toISOString()}`,
      "",
      "After the deadline, a maintainer decides how to proceed.",
    ].join("\n");
    await github.rest.issues.create({
      ...context.repo, title: `security: address ${id} in ${name}`, body, labels: ["priority::p1"],
    });
    seen.add(id);
  }
}

module.exports = { report };
