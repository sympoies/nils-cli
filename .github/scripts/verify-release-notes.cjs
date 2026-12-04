const fs = require('node:fs');

async function verifyReleaseNotes({ github, context, releaseId }) {
  const notes = fs.readFileSync(`docs/releases/${context.ref.replace('refs/tags/', '')}.md`, 'utf8');
  const heading = notes.split(/\r?\n/).find((line) => /^#{1,6}\s+\S/.test(line));
  if (!heading) throw new Error('Curated release notes have no heading');
  const params = { ...context.repo, release_id: releaseId };
  const hasHeading = (body) => (body || '').split(/\r?\n/).some((line) => line.trimEnd() === heading.trimEnd());
  let { data } = await github.rest.repos.getRelease(params);
  if (!hasHeading(data.body)) {
    await github.rest.repos.updateRelease({ ...params, body: notes });
    ({ data } = await github.rest.repos.getRelease(params));
  }
  if (!hasHeading(data.body)) {
    throw new Error(`Published release body is missing curated heading: ${heading}`);
  }
}

module.exports = { verifyReleaseNotes };
