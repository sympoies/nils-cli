//! Request receipts retain the original native preconditions, digests and
//! progress. The target index identifies the last request to attempt a step.
//! Neither file contains authority answers or request payloads.
use super::*;
use crate::coordination;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: String,
    binding: String,
    target: Target,
    managed: bool,
    parent: Option<crate::lineage::SessionRef>,
    parent_revision: u64,
    generations: Vec<u64>,
    attempted: bool,
    confirmed: Vec<String>,
}

fn read(path: &Path) -> Result<Option<Record>> {
    let bytes = match coordination::read_private_file(path, 4096) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(uncertain()),
        Ok(bytes) => bytes,
    };
    let record: Record = serde_json::from_slice(&bytes).map_err(|_| uncertain())?;
    if record.schema_version != "agent-session.lifecycle-operation.v1" {
        return Err(uncertain());
    }
    Ok(Some(record))
}

fn persist(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::write_private_file(path, bytes).map_err(|_| uncertain())?;
    File::open(path.parent().unwrap())
        .and_then(|dir| dir.sync_all())
        .map_err(|_| uncertain())
}

fn request(context: &CliContext, key: &str) -> Result<(File, PathBuf, Option<Record>)> {
    let lock = coordination::lock_private_store(context, &format!("writer-{key}.lock"))
        .map_err(|_| missing("operation-busy"))?;
    let dir = context.state_dir.join("lifecycle-operations");
    super::super::private_dir(&dir).map_err(|_| missing("receipt-directory"))?;
    let path = dir.join(format!("{key}.json"));
    let record = read(&path)?;
    Ok((lock, path, record))
}

impl Record {
    fn verify(&self, op: &Operation) -> Result<()> {
        if self.binding != digest(op) {
            return Err(Refusal {
                outcome: Outcome::Denied,
                code: "request-conflict",
            });
        }
        if self.confirmed.len() > op.steps().len() {
            return Err(uncertain());
        }
        for (saved, step) in self.confirmed.iter().zip(op.steps()) {
            if *saved != digest(&Proof::expected(op, *step)?) {
                return Err(uncertain());
            }
        }
        Ok(())
    }
}

pub(super) fn original(context: &CliContext, key: &str) -> Result<Option<Target>> {
    Ok(request(context, &digest(&key))?.2.map(|r| r.target))
}

impl Operation {
    /// Reconstruct from caller identity and the original preconditions. The
    /// current record may already have changed or been removed by this request.
    pub(crate) fn for_target(
        context: &CliContext,
        actor: Principal,
        request_id: &str,
        expected: Target,
        change: Change,
    ) -> Result<Operation> {
        Self::existing(context, actor, request_id, expected, change, String::new())
    }

    pub(super) fn existing(
        context: &CliContext,
        actor: Principal,
        request_id: &str,
        expected: Target,
        change: Change,
        parameters: String,
    ) -> Result<Operation> {
        let (_lock, _, record) = request(context, &digest(&request_id))?;
        if let Some(record) = record {
            let op = Operation {
                actor: actor.0,
                request_id: request_id.into(),
                target: expected,
                parameters,
                capacity: None,
                managed: record.managed,
                parent: record.parent.clone(),
                parent_revision: record.parent_revision,
                change,
            };
            record.verify(&op)?;
            return Ok(op);
        }
        let current =
            crate::load_session_record(context, &expected.session_id).map_err(|_| changed())?;
        if Target::from_record(&current)? != expected {
            return Err(changed());
        }
        let mut op = Operation::new(actor, request_id, &current, change)?;
        op.parameters = parameters;
        Ok(op)
    }
}

pub(super) struct Store {
    _request_lock: File,
    _target_lock: File,
    key: String,
    index: PathBuf,
    path: PathBuf,
    record: Option<Record>,
}

impl Store {
    pub(super) fn open(context: &CliContext, op: &Operation) -> Result<Self> {
        let key = digest(&op.request_id);
        let (request_lock, path, record) = request(context, &key)?;
        if let Some(r) = &record {
            r.verify(op)?;
        }
        let target = digest(&op.target);
        let target_lock =
            coordination::lock_private_store(context, &format!("writer-target-{target}.lock"))
                .map_err(|_| missing("operation-busy"))?;
        let index = path.with_file_name(format!("target-{target}"));
        // Writers of the indexed receipt must hold this same target lock.
        // Read it directly, without ever nesting two request locks.
        match coordination::read_private_file(&index, 64) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(uncertain()),
            Ok(bytes) => {
                let owner = std::str::from_utf8(&bytes).map_err(|_| uncertain())?;
                if owner.len() != 64 || !owner.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(uncertain());
                }
                if owner != key {
                    let previous = read(&path.with_file_name(format!("{owner}.json")))?
                        .ok_or_else(uncertain)?;
                    if previous.attempted {
                        return Err(uncertain());
                    }
                } else if record.is_none() {
                    return Err(uncertain());
                }
            }
        }
        Ok(Self {
            _request_lock: request_lock,
            _target_lock: target_lock,
            key,
            index,
            path,
            record,
        })
    }

    fn persist(&self) -> Result<()> {
        let bytes = serde_json::to_vec(self.record.as_ref().ok_or_else(uncertain)?)
            .map_err(|_| uncertain())?;
        persist(&self.path, &bytes)
    }

    pub(super) fn position(&self, op: &Operation) -> Result<usize> {
        let Some(r) = &self.record else { return Ok(0) };
        if r.attempted {
            return Err(uncertain());
        }
        if r.confirmed.len() == op.steps().len() {
            return Err(Refusal {
                outcome: Outcome::Complete,
                code: "confirmed",
            });
        }
        Ok(r.confirmed.len())
    }

    pub(super) fn check(&self, op: &Operation, position: usize, generations: &[u64]) -> Result<()> {
        if self.position(op)? != position
            || self
                .record
                .as_ref()
                .is_none_or(|r| r.generations != generations)
        {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn intent(
        &mut self,
        op: &Operation,
        position: usize,
        generations: &[u64],
    ) -> Result<()> {
        if self.record.is_some() {
            return self.check(op, position, generations);
        }
        if position != 0 {
            return Err(uncertain());
        }
        self.record = Some(Record {
            schema_version: "agent-session.lifecycle-operation.v1".into(),
            binding: digest(op),
            target: op.target.clone(),
            managed: op.managed,
            parent: op.parent.clone(),
            parent_revision: op.parent_revision,
            generations: generations.to_vec(),
            attempted: false,
            confirmed: vec![],
        });
        self.persist()
    }

    pub(super) fn attempt(&mut self, recheck: impl FnOnce() -> Result<()>) -> Result<()> {
        // Publish the pointer first. Only the request receipt changes at
        // confirmation, so a crash cannot leave two conflicting outcomes.
        persist(&self.index, self.key.as_bytes())?;
        self.record.as_mut().ok_or_else(uncertain)?.attempted = true;
        self.persist()?;
        if let Err(error) = recheck() {
            // The callback has not started. A crash before this durable
            // cancellation still leaves the attempt fenced.
            self.record.as_mut().ok_or_else(uncertain)?.attempted = false;
            self.persist()?;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn confirm(&mut self, ctx: &CliContext, op: &Operation, proof: Proof) -> Result<()> {
        let record = self.record.as_mut().ok_or_else(uncertain)?;
        let step = op
            .steps()
            .get(record.confirmed.len())
            .ok_or_else(uncertain)?;
        if !record.attempted {
            return Err(uncertain());
        }
        proof.verify(ctx, op, *step)?;
        record.confirmed.push(digest(&proof));
        record.attempted = false;
        self.persist()
    }
}
