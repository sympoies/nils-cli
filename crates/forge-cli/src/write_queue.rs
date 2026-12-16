//! Durable queue of writes that the provider rate-limited.
//!
//! A rate-limited write is never retried in place. It becomes a job that keeps the
//! original arguments and the principal it was authorized as; the caller is told the
//! job id. The job id is a digest of the job's content, so queueing the same write
//! twice names one job. Files that a call would have sent (`--input`, `--body-file`,
//! `--notes-file`, `-F key=@path`) are copied into the job, because the operation
//! deletes its temporary payload files once it returns.
use crate::backend::{BackendCall, BackendProgram};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

pub(crate) mod store;

const SCHEMA: &str = "forge-cli.write-queue.job.v1";
/// Total size of the payload files one job may carry.
const MAX_PAYLOAD_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Job {
    pub schema_version: String,
    pub id: String,
    pub principal: String,
    pub host: String,
    /// Empty for an organization-level target.
    pub repo: String,
    pub operation: String,
    pub command: Option<String>,
    pub caller_site: Option<String>,
    pub program: String,
    /// The original argument vector, with payload file arguments pointing at the copy
    /// inside the job.
    pub argv: Vec<String>,
    /// The files copied into the job, in the order of their copies `payloads/<id>/<n>`.
    pub payloads: Vec<PayloadRef>,
    /// Unix seconds; the job is not sent before this.
    pub not_before: i64,
    pub created_at: i64,
    pub attempts: u32,
}

/// One payload file argument: where it sits in `argv`, the text kept in front of the
/// path, and the SHA-256 of the bytes that were copied.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PayloadRef {
    pub index: usize,
    pub prefix: String,
    pub digest: String,
}

/// The id of a job: a digest of its content, with payload paths replaced by their
/// digests so that the id does not depend on where the files were.
fn job_id(principal: &str, host: &str, repo: &str, canonical_argv: &[String]) -> String {
    let content = serde_json::json!({
        "schema": SCHEMA,
        "principal": principal,
        "host": host,
        "repo": repo,
        "program": "gh",
        "argv": canonical_argv,
    });
    hex(&Sha256::digest(content.to_string().as_bytes()))[..32].to_string()
}

/// The terminal record of a job that was sent or given up on.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Done {
    pub job: Job,
    /// `succeeded` or `failed`.
    pub outcome: String,
    pub error_kind: Option<String>,
    pub finished_at: i64,
}

/// Whether `id` has the shape of a job id (so it names no path).
pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

thread_local! { static REPLAYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// Whether this thread is replaying a queued job, whose own rate limit must not queue it
/// a second time.
pub(crate) fn replaying() -> bool {
    REPLAYING.with(std::cell::Cell::get)
}

pub(crate) struct Replaying(bool);

pub(crate) fn enter_replay() -> Replaying {
    Replaying(REPLAYING.with(|r| r.replace(true)))
}

impl Drop for Replaying {
    fn drop(&mut self) {
        REPLAYING.with(|r| r.set(self.0));
    }
}

impl Job {
    /// The identity target the job was queued for.
    pub(crate) fn target(
        &self,
    ) -> nils_common::forge_identity::Result<nils_common::forge_identity::Target> {
        use nils_common::forge_identity::Target;
        if self.repo.is_empty() {
            Target::cross_repository(&self.host)
        } else if let Some(org) = self.repo.strip_suffix('/') {
            Target::organization(&self.host, org)
        } else {
            Target::new(&self.host, &self.repo)
        }
    }

    /// Check that the job and its payload copies are what was queued: the id must be the
    /// digest of the content, every payload argument must name this job's own copy, and
    /// every copy must hold the bytes that were snapshotted. Anything else is refused,
    /// so an altered or half-written job is never sent.
    pub(crate) fn verify(&self, store: &store::Store) -> Result<(), &'static str> {
        const INVALID: &str = "write_queue_job_invalid";
        if self.schema_version != SCHEMA || !valid_id(&self.id) {
            return Err(INVALID);
        }
        let mut canonical = self.argv.clone();
        for (n, payload) in self.payloads.iter().enumerate() {
            let copy = store.payload_dir(&self.id).join(n.to_string());
            let slot = canonical.get_mut(payload.index).ok_or(INVALID)?;
            if *slot != format!("{}{}", payload.prefix, copy.display()) {
                return Err(INVALID);
            }
            *slot = format!("{}@payload:{}", payload.prefix, payload.digest);
            let bytes = store::read_private(&copy, MAX_PAYLOAD_BYTES).map_err(|_| INVALID)?;
            if hex(&Sha256::digest(&bytes)) != payload.digest {
                return Err(INVALID);
            }
        }
        if job_id(&self.principal, &self.host, &self.repo, &canonical) != self.id {
            return Err(INVALID);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn fixture(id: &str) -> Self {
        Self {
            schema_version: SCHEMA.to_string(),
            id: id.to_string(),
            principal: "worker".to_string(),
            host: "github.com".to_string(),
            repo: "sandbox/widget".to_string(),
            operation: "api_write".to_string(),
            command: None,
            caller_site: None,
            program: "gh".to_string(),
            argv: vec!["api".to_string()],
            payloads: Vec::new(),
            not_before: 10,
            created_at: 1,
            attempts: 0,
        }
    }
}

/// Why a write could not be queued; the caller then gets the original error.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The call cannot be replayed faithfully (stdin, unreadable or oversized
    /// payload, a secret in its arguments, a non-GitHub backend, a release upload).
    Unsupported,
    /// The store or the audit stream could not be written.
    Unavailable,
}

/// A payload file argument of a call: the argument that holds the path, and the
/// text in front of it that must be kept (`key=@`, `--input=`).
struct PayloadArg {
    index: usize,
    prefix: String,
    path: String,
}

fn payload_args(argv: &[String]) -> Result<Vec<PayloadArg>, Refusal> {
    let mut found = Vec::new();
    let mut index = 0;
    while index < argv.len() {
        let arg = argv[index].as_str();
        let mut take = |path_index: usize, prefix: String, path: &str| {
            if path == "-" || path == "@-" {
                return Err(Refusal::Unsupported);
            }
            found.push(PayloadArg {
                index: path_index,
                prefix,
                path: path.to_string(),
            });
            Ok(())
        };
        match arg {
            "--input" | "--body-file" | "--notes-file" => {
                if let Some(path) = argv.get(index + 1) {
                    take(index + 1, String::new(), path)?;
                    index += 1;
                }
            }
            "-F" | "--field" => {
                if let Some(value) = argv.get(index + 1) {
                    if let Some((key, path)) = value.split_once("=@") {
                        take(index + 1, format!("{key}=@"), path)?;
                    }
                    index += 1;
                }
            }
            _ => {
                for flag in ["--input=", "--body-file=", "--notes-file="] {
                    if let Some(path) = arg.strip_prefix(flag) {
                        take(index, flag.to_string(), path)?;
                    }
                }
                if let Some(value) = arg.strip_prefix("--field=")
                    && let Some((key, path)) = value.split_once("=@")
                {
                    take(index, format!("--field={key}=@"), path)?;
                }
            }
        }
        index += 1;
    }
    Ok(found)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `argv` sends a change. A read made inside a write command, such as an
/// existence guard, is not a write and is never queued.
pub(crate) fn mutates(argv: &[String]) -> bool {
    match argv.first().map(String::as_str) {
        Some("api") => {
            let mut method = None;
            let mut has_body = false;
            let mut iter = argv.iter().skip(1);
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "-X" | "--method" => method = iter.next().map(String::as_str),
                    "-f" | "-F" | "--field" | "--raw-field" | "--input" => has_body = true,
                    other => {
                        if let Some(value) = other.strip_prefix("--method=") {
                            method = Some(value);
                        }
                        has_body |= ["--field=", "--raw-field=", "--input="]
                            .iter()
                            .any(|flag| other.starts_with(flag));
                    }
                }
            }
            match method {
                Some(method) => !method.eq_ignore_ascii_case("GET"),
                // `gh api` sends a request body with POST unless told otherwise.
                None => has_body,
            }
        }
        Some("search") | None => false,
        Some(_) => !matches!(
            argv.get(1).map(String::as_str),
            Some("view" | "list" | "status" | "diff" | "checks" | "get" | "watch")
        ),
    }
}

/// What `enqueue` needs to know about who the write runs as.
pub(crate) struct Actor<'a> {
    pub principal: &'a str,
    pub target: &'a nils_common::forge_identity::Target,
}

/// Build, record and publish the job for a rate-limited `call`. `record` runs once the
/// job id is known and before anything is stored; a job whose record could not be
/// written is not queued.
pub(crate) fn enqueue(
    call: &BackendCall,
    actor: &Actor<'_>,
    not_before: i64,
    record: impl FnOnce(&Job) -> bool,
) -> Result<Job, Refusal> {
    if call.program != BackendProgram::Gh {
        return Err(Refusal::Unsupported);
    }
    let argv: Vec<String> = call
        .argv
        .iter()
        .map(|arg| arg.to_str().map(str::to_string))
        .collect::<Option<_>>()
        .ok_or(Refusal::Unsupported)?;
    if argv.first().map(String::as_str) == Some("release")
        && matches!(argv.get(1).map(String::as_str), Some("create" | "upload"))
    {
        return Err(Refusal::Unsupported);
    }
    if argv
        .iter()
        .any(|arg| nils_common::redact::token_secret_regex().is_match(arg))
    {
        return Err(Refusal::Unsupported);
    }
    let host = call.resolved_host().unwrap_or("github.com").to_string();
    let args = payload_args(&argv)?;
    let mut payloads = Vec::new();
    let mut refs = Vec::new();
    let mut canonical = argv.clone();
    let mut total = 0;
    for arg in &args {
        let path = Path::new(&arg.path);
        let metadata = fs::metadata(path).map_err(|_| Refusal::Unsupported)?;
        total += metadata.len();
        if !metadata.is_file() || total > MAX_PAYLOAD_BYTES {
            return Err(Refusal::Unsupported);
        }
        let bytes = fs::read(path).map_err(|_| Refusal::Unsupported)?;
        let digest = hex(&Sha256::digest(&bytes));
        canonical[arg.index] = format!("{}@payload:{digest}", arg.prefix);
        refs.push(PayloadRef {
            index: arg.index,
            prefix: arg.prefix.clone(),
            digest,
        });
        payloads.push(bytes);
    }
    let id = job_id(actor.principal, &host, &actor.target.repo, &canonical);
    let store = store::Store::open().map_err(|_| Refusal::Unavailable)?;
    let mut stored_argv = argv;
    for (n, arg) in args.iter().enumerate() {
        let copy = store.payload_dir(&id).join(n.to_string());
        stored_argv[arg.index] = format!("{}{}", arg.prefix, copy.display());
    }
    let job = Job {
        schema_version: SCHEMA.to_string(),
        id,
        principal: actor.principal.to_string(),
        host,
        repo: actor.target.repo.clone(),
        operation: "api_write".to_string(),
        command: nils_common::forge_identity::caller_site::command(),
        caller_site: nils_common::forge_identity::caller_site::current(),
        program: "gh".to_string(),
        argv: stored_argv,
        payloads: refs,
        not_before,
        created_at: jiff::Timestamp::now().as_second(),
        attempts: 0,
    };
    if !record(&job) {
        return Err(Refusal::Unavailable);
    }
    store.put(&job, &payloads).map_err(|_| Refusal::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn file_arguments_are_found_in_every_spelling_and_stdin_is_refused() {
        let found = payload_args(&argv(&[
            "api",
            "x",
            "--input",
            "a.json",
            "-F",
            "body=@b.txt",
            "--body-file=c.md",
            "-f",
            "plain=@not-a-file-flag",
        ]))
        .unwrap();
        let seen: Vec<_> = found
            .iter()
            .map(|arg| (arg.index, arg.prefix.as_str(), arg.path.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (3, "", "a.json"),
                (5, "body=@", "b.txt"),
                (6, "--body-file=", "c.md")
            ]
        );
        for stdin in [
            &["api", "--input", "-"][..],
            &["api", "-F", "body=@-"][..],
            &["pr", "comment", "--body-file=-"][..],
        ] {
            assert_eq!(payload_args(&argv(stdin)).err(), Some(Refusal::Unsupported));
        }
    }

    #[test]
    fn a_write_that_cannot_be_replayed_faithfully_is_refused_before_anything_is_stored() {
        let target =
            nils_common::forge_identity::Target::new("github.com", "sandbox/widget").unwrap();
        let actor = Actor {
            principal: "worker",
            target: &target,
        };
        let gh = |parts: &[&str]| BackendCall::new(BackendProgram::Gh, parts.iter().copied());
        let missing = gh(&["api", "x", "--input", "/nonexistent/payload.json"]);
        let stdin = gh(&["api", "x", "--input", "-"]);
        let upload = gh(&["release", "upload", "v1", "asset.bin"]);
        // Assembled at run time so that no token-shaped literal sits in the source.
        let token = format!("note={}_{}", "ghp", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R8");
        let secret = gh(&["api", "x", "-f", &token]);
        let glab = BackendCall::new(BackendProgram::Glab, ["api", "x"]);
        for call in [missing, stdin, upload, secret, glab] {
            let result = enqueue(&call, &actor, 1, |_| panic!("nothing is recorded"));
            assert_eq!(result.err(), Some(Refusal::Unsupported));
        }
    }

    #[test]
    fn payload_files_are_copied_into_the_job_and_the_arguments_rewritten() {
        let lock = nils_test_support::GlobalStateLock::new();
        let state = tempfile::tempdir().unwrap();
        let _env = nils_test_support::EnvGuard::set(
            &lock,
            "XDG_STATE_HOME",
            state.path().to_str().unwrap(),
        );
        let work = tempfile::tempdir().unwrap();
        let input = work.path().join("payload.json");
        fs::write(&input, r#"{"body":"queued"}"#).unwrap();
        let field = work.path().join("note.txt");
        fs::write(&field, "note").unwrap();
        let target =
            nils_common::forge_identity::Target::new("github.com", "sandbox/widget").unwrap();
        let actor = Actor {
            principal: "worker",
            target: &target,
        };
        let call = |input: &Path| {
            BackendCall::new(
                BackendProgram::Gh,
                [
                    "api".to_string(),
                    "repos/sandbox/widget/issues/1/comments".to_string(),
                    "--input".to_string(),
                    input.display().to_string(),
                    "-F".to_string(),
                    format!("note=@{}", field.display()),
                ],
            )
        };
        let job = enqueue(&call(&input), &actor, 5, |_| true).unwrap();
        // The operation deletes its temporary file once it returns.
        fs::remove_file(&input).unwrap();
        fs::remove_file(&field).unwrap();
        let copy = state
            .path()
            .join("forge-cli/write-queue/payloads")
            .join(&job.id);
        assert_eq!(
            fs::read_to_string(copy.join("0")).unwrap(),
            r#"{"body":"queued"}"#
        );
        assert_eq!(fs::read_to_string(copy.join("1")).unwrap(), "note");
        assert_eq!(job.argv[3], copy.join("0").display().to_string());
        assert_eq!(job.argv[5], format!("note=@{}", copy.join("1").display()));
        assert_eq!(job.payloads.len(), 2);
        assert!(job.verify(&store::Store::open().unwrap()).is_ok());
        // The same content at another path is the same job.
        let again = work.path().join("again.json");
        fs::write(&again, r#"{"body":"queued"}"#).unwrap();
        fs::write(&field, "note").unwrap();
        assert_eq!(
            enqueue(&call(&again), &actor, 9, |_| true).unwrap().id,
            job.id
        );
    }

    #[test]
    fn only_a_call_that_sends_a_change_mutates() {
        let argv = |parts: &[&str]| parts.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        for write in [
            &["api", "repos/o/r/issues/1/comments", "-f", "body=x"][..],
            &[
                "api",
                "repos/o/r/issues/1",
                "--method",
                "PATCH",
                "--input",
                "p.json",
            ][..],
            &["api", "repos/o/r/issues/1", "-X", "DELETE"][..],
            &["issue", "comment", "1", "--body", "x"][..],
            &["pr", "merge", "1"][..],
        ] {
            assert!(mutates(&argv(write)), "{write:?}");
        }
        for read in [
            &["api", "repos/o/r/pulls/1", "--jq", ".number"][..],
            &[
                "api",
                "repos/o/r/pulls/1",
                "--method",
                "GET",
                "-f",
                "per_page=1",
            ][..],
            &["pr", "view", "1"][..],
            &["issue", "list"][..],
            &["search", "issues", "x"][..],
        ] {
            assert!(!mutates(&argv(read)), "{read:?}");
        }
    }

    #[test]
    fn a_job_is_verified_against_its_id_and_its_payload_copies() {
        let lock = nils_test_support::GlobalStateLock::new();
        let state = tempfile::tempdir().unwrap();
        let _env = nils_test_support::EnvGuard::set(
            &lock,
            "XDG_STATE_HOME",
            state.path().to_str().unwrap(),
        );
        let work = tempfile::tempdir().unwrap();
        let input = work.path().join("payload.json");
        fs::write(&input, "original").unwrap();
        let target =
            nils_common::forge_identity::Target::new("github.com", "sandbox/widget").unwrap();
        let actor = Actor {
            principal: "worker",
            target: &target,
        };
        let call = BackendCall::new(
            BackendProgram::Gh,
            [
                "api".to_string(),
                "repos/sandbox/widget/issues/1/comments".to_string(),
                "--input".to_string(),
                input.display().to_string(),
            ],
        );
        let job = enqueue(&call, &actor, 5, |_| true).unwrap();
        let store = store::Store::open().unwrap();
        assert_eq!(job.verify(&store), Ok(()));
        // An altered argument no longer matches the id.
        let mut changed = job.clone();
        changed.argv[1] = "repos/sandbox/other/issues/1/comments".to_string();
        assert!(changed.verify(&store).is_err());
        // A payload argument that points anywhere but this job's own copy is refused.
        let mut redirected = job.clone();
        redirected.argv[3] = "/etc/hosts".to_string();
        assert!(redirected.verify(&store).is_err());
        // A copy whose bytes changed, or that is gone, is refused.
        let copy = store.payload_dir(&job.id).join("0");
        fs::write(&copy, "altered").unwrap();
        assert!(job.verify(&store).is_err());
        fs::remove_file(&copy).unwrap();
        assert!(job.verify(&store).is_err());
    }
}
