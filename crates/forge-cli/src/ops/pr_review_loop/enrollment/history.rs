//! GitHub ref activity timestamps describe publication, including force pushes.
//! Commit dates and graph ancestry cannot establish when a branch pointed at a SHA.
use super::*;
use serde::Deserialize;
use std::collections::BTreeSet;

const ZERO: &str = "0000000000000000000000000000000000000000";

#[derive(Deserialize)]
struct Update {
    #[serde(rename = "ref")]
    reference: String,
    activity_type: String,
    before: String,
    after: String,
    #[serde(deserialize_with = "timestamp")]
    timestamp: Timestamp,
}

fn timestamp<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
    String::deserialize(d)?
        .parse()
        .map_err(serde::de::Error::custom)
}

pub(super) struct History(Vec<Update>);

fn cursor(headers: &str) -> Option<Option<String>> {
    let mut next = None;
    for line in headers.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.eq_ignore_ascii_case("link") {
            continue;
        }
        for link in value.split(',') {
            let (target, relation) = link.trim().split_once(';')?;
            match relation.trim() {
                "rel=\"prev\"" => continue,
                "rel=\"next\"" if next.is_none() => {}
                _ => return None,
            }
            let url = url::Url::parse(target.trim().strip_prefix('<')?.strip_suffix('>')?).ok()?;
            let token = url
                .query_pairs()
                .find(|(k, v)| k == "after" && !v.is_empty())?
                .1;
            // Keep the original repository and authority on subsequent pages.
            next = Some(url::form_urlencoded::byte_serialize(token.as_bytes()).collect());
        }
    }
    Some(next)
}

fn page(raw: &str) -> Option<(Vec<Update>, Option<String>)> {
    let (headers, body) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))?;
    let mut status = headers.lines().next()?.split_whitespace();
    if !status.next()?.starts_with("HTTP/") || status.next()? != "200" {
        return None;
    }
    let next = cursor(headers)?;
    let rows: Vec<Update> = serde_json::from_str(body).ok()?;
    if rows.is_empty() || rows.len() > 100 || (next.is_some() && rows.len() != 100) {
        return None;
    }
    Some((rows, next))
}

impl History {
    pub(super) fn read<R: BackendRunner>(
        runner: &R,
        ctx: &ProviderContext,
        repo: &str,
        branch: &str,
        tip: &str,
        since: Option<Timestamp>,
    ) -> Result<Self, ForgeError> {
        let reference = format!("refs/heads/{branch}");
        let encoded: String = url::form_urlencoded::byte_serialize(reference.as_bytes()).collect();
        let endpoint = format!("repos/{repo}/activity?ref={encoded}&per_page=100&direction=desc");
        let mut path = endpoint.clone();
        let mut seen = BTreeSet::new();
        let mut history: Vec<Update> = Vec::new();
        loop {
            let mut args = vec![OsString::from("api")];
            ctx.push_github_api_hostname(&mut args);
            args.extend([path.into(), "--include".into()]);
            let output = runner
                .run(&BackendCall::new(BackendProgram::Gh, args))
                .map_err(|_| unavailable())?;
            let (rows, next) = page(&output.stdout).ok_or_else(unavailable)?;
            for row in rows {
                let expected = history.last().map_or(tip, |newer| newer.before.as_str());
                let kind = match row.activity_type.as_str() {
                    "branch_creation" => row.before == ZERO && row.after != ZERO,
                    "branch_deletion" => row.before != ZERO && row.after == ZERO,
                    "push" | "force_push" | "pr_merge" | "merge_queue_merge" => {
                        row.before != ZERO && row.after != ZERO
                    }
                    _ => false,
                };
                if !kind
                    || row.reference != reference
                    || row.after != expected
                    || row.before.len() != 40
                    || !row.before.bytes().all(|b| b.is_ascii_hexdigit())
                    || history
                        .last()
                        .is_some_and(|newer| row.timestamp > newer.timestamp)
                {
                    return Err(unavailable());
                }
                history.push(row);
            }
            let last = history.last().ok_or_else(unavailable)?;
            if next.is_none() && last.before != ZERO {
                return Err(unavailable());
            }
            if since.is_some_and(|start| last.timestamp < start) {
                break;
            }
            let Some(next) = next else {
                break;
            };
            if !seen.insert(next.clone()) {
                return Err(unavailable());
            }
            path = format!("{endpoint}&after={next}");
        }
        Ok(Self(history))
    }

    /// Intersect each publication interval with the writer's possible read
    /// window. A later advance before the comment does not erase an earlier tip.
    pub(super) fn tips(&self, start: Timestamp, end: Timestamp) -> impl Iterator<Item = &str> {
        self.overlapping(start, end, false)
    }

    /// Unbound risk must cover both orders of a publication and a record
    /// with equal timestamps. A tie cannot prove a bound commit was published.
    pub(super) fn possible_tips(
        &self,
        start: Timestamp,
        end: Timestamp,
    ) -> impl Iterator<Item = &str> {
        self.overlapping(start, end, true)
    }

    fn overlapping(
        &self,
        start: Timestamp,
        end: Timestamp,
        include_ties: bool,
    ) -> impl Iterator<Item = &str> {
        self.0.iter().enumerate().filter_map(move |(i, event)| {
            let before = |a, b| a < b || (include_ties && a == b);
            (event.after != ZERO
                && before(event.timestamp, end)
                && (i == 0 || before(start, self.0[i - 1].timestamp)))
            .then_some(event.after.as_str())
        })
    }

    pub(super) fn activation<R: BackendRunner>(
        &self,
        runner: &R,
        ctx: &ProviderContext,
        repo: &str,
    ) -> Result<Timestamp, ForgeError> {
        let current = self.0.first().ok_or_else(unavailable)?;
        let mut enabled = BTreeMap::from([(current.after.as_str(), true)]);
        let mut seen = BTreeSet::new();
        let older = self
            .0
            .iter()
            .rev()
            .map(|r| r.after.as_str())
            .filter(|&sha| sha != ZERO && sha != current.after && seen.insert(sha))
            .collect::<Vec<_>>();
        for chunk in older.chunks(100) {
            let data = configs(runner, ctx, repo, chunk)?;
            for (index, &sha) in chunk.iter().enumerate() {
                enabled.insert(sha, has_section(&data, index, sha).ok_or_else(unavailable)?);
            }
        }
        self.0
            .iter()
            .rev()
            .find(|r| enabled.get(r.after.as_str()) == Some(&true))
            .map(|row| row.timestamp)
            .ok_or_else(unavailable)
    }
}

fn configs<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    ids: &[&str],
) -> Result<Value, ForgeError> {
    let (owner, name) = repo.split_once('/').ok_or_else(unavailable)?;
    // A null path is absence only when the same query resolves its commit.
    let fields = ids.iter().enumerate().map(|(i, sha)| {
        format!(
            r#"r{i}:object(oid:"{sha}"){{... on Commit{{oid}}}}
               c{i}:object(expression:"{sha}:.forge-cli.toml"){{... on Blob{{byteSize isBinary isTruncated text}}}}"#
        )
    }).collect::<Vec<_>>().join(" ");
    let query = format!(
        "query ForgeReviewHistory($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
    );
    let mut args = vec![OsString::from("api"), "graphql".into()];
    ctx.push_github_api_hostname(&mut args);
    for field in [
        format!("query={query}"),
        format!("owner={owner}"),
        format!("name={name}"),
    ] {
        args.extend(["-f".into(), field.into()]);
    }
    let output = runner
        .run(&BackendCall::new(BackendProgram::Gh, args))
        .map_err(|_| unavailable())?;
    let mut data: Value = serde_json::from_str(&output.stdout).map_err(|_| unavailable())?;
    if data.get("errors").is_some() {
        return Err(unavailable());
    }
    data.pointer_mut("/data/repository")
        .map(Value::take)
        .ok_or_else(unavailable)
}

fn has_section(data: &Value, index: usize, sha: &str) -> Option<bool> {
    if data[format!("r{index}")]["oid"] != sha {
        return None;
    }
    let blob = data.get(format!("c{index}"))?;
    if blob.is_null() {
        return Some(false);
    }
    let text = blob["text"].as_str()?;
    if blob["byteSize"] != text.len() || blob["isTruncated"] != false || blob["isBinary"] != false {
        return None;
    }
    Some(
        toml::from_str::<toml::Table>(text)
            .ok()?
            .contains_key("review_loop"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    #[test]
    fn activity_requires_complete_pages_and_a_usable_next_cursor() {
        let update = json!({
            "ref":"refs/heads/main", "activity_type":"push",
            "before":"1".repeat(40), "after":"2".repeat(40),
            "timestamp":"2026-07-20T11:00:00Z"
        });
        let response = |count, param| {
            format!(
                "HTTP/2.0 200 OK\r\nLink: <https://example.org/?{param}>; rel=\"next\", <https://example.org/?before=b>; rel=\"prev\"\r\n\r\n{}",
                json!(vec![&update; count])
            )
        };
        let cursor = "after=a%2Fb%3D";
        assert_eq!(
            page(&response(100, cursor)).unwrap().1.as_deref(),
            Some("a%2Fb%3D")
        );
        assert!(page(&response(99, cursor)).is_none());
        assert!(page(&response(100, "before=b")).is_none());
        assert!(page(&response(100, "after=")).is_none());
    }

    #[test]
    fn a_null_path_requires_the_commit_and_an_explicit_result() {
        let sha = "1".repeat(40);
        let mut data = json!({"r0": {"oid":sha}});
        assert_eq!(has_section(&data, 0, &sha), None);
        data["c0"] = Value::Null;
        assert_eq!(has_section(&data, 0, &sha), Some(false));
        data["r0"] = Value::Null;
        assert_eq!(has_section(&data, 0, &sha), None);
    }
}
