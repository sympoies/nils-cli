//! One bounded, private record per caller operation key. The file contains
//! digests and progress only. An authority response is never persisted.
use super::*;
use crate::coordination;
use std::{fs::File, path::PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema_version: String,
    binding: String,
    generations: Vec<u64>,
    attempted: bool,
    confirmed: Vec<String>,
}

pub(super) struct Store {
    _lock: File,
    path: PathBuf,
    record: Option<Record>,
}

impl Store {
    pub(super) fn open(context: &CliContext, op: &Operation) -> Result<Self> {
        let key = digest(&op.request_id);
        let lock = coordination::lock_private_store(context, &format!("writer-{key}.lock"))
            .map_err(|_| missing("operation-busy"))?;
        let dir = context.state_dir.join("lifecycle-operations");
        super::super::private_dir(&dir).map_err(|_| missing("receipt-directory"))?;
        let path = dir.join(format!("{key}.json"));
        let record = match coordination::read_private_file(&path, 4096) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(uncertain()),
            Ok(bytes) => {
                let r: Record = serde_json::from_slice(&bytes).map_err(|_| uncertain())?;
                if r.schema_version != "agent-session.lifecycle-operation.v1"
                    || r.confirmed.len() > op.steps().len()
                {
                    return Err(uncertain());
                }
                if r.binding != digest(op) {
                    return Err(Refusal {
                        outcome: Outcome::Denied,
                        code: "request-conflict",
                    });
                }
                for (saved, step) in r.confirmed.iter().zip(op.steps()) {
                    if *saved != digest(&Proof::expected(op, *step)?) {
                        return Err(uncertain());
                    }
                }
                Some(r)
            }
        };
        Ok(Self {
            _lock: lock,
            path,
            record,
        })
    }

    fn persist(&self) -> Result<()> {
        let bytes = serde_json::to_vec(self.record.as_ref().ok_or_else(uncertain)?)
            .map_err(|_| uncertain())?;
        crate::write_private_file(&self.path, &bytes).map_err(|_| uncertain())?;
        File::open(self.path.parent().unwrap())
            .and_then(|dir| dir.sync_all())
            .map_err(|_| uncertain())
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
            generations: generations.to_vec(),
            attempted: false,
            confirmed: vec![],
        });
        self.persist()
    }

    pub(super) fn attempt(&mut self) -> Result<()> {
        self.record.as_mut().ok_or_else(uncertain)?.attempted = true;
        self.persist()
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
