//! Publication point: the private index. Stage one complete pair document,
//! sync it, then replace the index and finish the rename. The index digest
//! selects the committed copy even when the process stops between renames.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
};
const DIR: &str = "handover-pairs";
const INDEX: &str = "handover-index.json";
const STAGE: &str = "handover-next.json";
const SCHEMA: &str = "agent-session.handover-pair.v2";
const INDEX_SCHEMA: &str = "agent-session.handover-index.v2";
const ACTIVE: usize = 16;
const RETAINED: usize = 256;
const DIRECTION: usize = 1024 + 256 + 1;
// Client and decoded binding twice (operation and runtime identities),
// plus fixed UUIDs, timestamps, digests, four bounded roles and JSON syntax.
const MAX_EFFECT: usize = 2 * (64 + 6) * 1024 + 4096;
const PAIR_BYTES: u64 = 2 * DIRECTION as u64 * (MAX_EFFECT as u64 + 1) + 1024;
const INDEX_BYTES: u64 = 8 * 1024 * 1024;
// One prepare intent and one decision per slot, plus completion scans.
// Keep both directions available even after routine log rotation.
pub(crate) const AUDIT_ENTRY: u64 = 80 * 1024;
pub(crate) const AUDIT_SLOTS: usize = DIRECTION;
pub(crate) const AUDIT_BYTES: u64 = 2 * 3 * DIRECTION as u64 * AUDIT_ENTRY + 1024;
const RESERVATION: u64 = PAIR_BYTES + AUDIT_BYTES;

fn limit() -> CliError {
    CliError::unavailable(
        "handover-evidence-unavailable",
        "Participant storage capacity is unavailable",
        Some(serde_json::json!({"cause":"limit-exceeded"})),
    )
}

#[cfg(test)]
thread_local! {static AVAILABLE:std::cell::Cell<Option<u64>>=const{std::cell::Cell::new(None)};}
#[cfg(test)]
pub(crate) fn available_for_test(bytes: Option<u64>) {
    AVAILABLE.set(bytes);
}
#[cfg(test)]
pub(crate) fn admission_space() -> u64 {
    2 * RESERVATION + 2 * INDEX_BYTES
}

fn available(root: &Path) -> Result<u64, CliError> {
    #[cfg(test)]
    if let Some(n) = AVAILABLE.get() {
        return Ok(n);
    }
    use std::os::fd::AsRawFd;
    let dir = File::open(root).map_err(|_| unavailable())?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: dir stays open and the output buffer is correctly sized.
    if unsafe { libc::fstatvfs(dir.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(unavailable());
    }
    // SAFETY: fstatvfs initialized the buffer on success.
    let info = unsafe { info.assume_init() };
    // statvfs field widths differ across supported Unix targets.
    let bytes = u128::from(info.f_bavail) * u128::from(info.f_frsize);
    Ok(u64::try_from(bytes).unwrap_or(u64::MAX))
}

fn endpoint_key(i: &Identity) -> String {
    coordination::digest_bytes(
        &serde_json::json!([i.machine, i.session_id, i.session_created_at])
            .to_string()
            .into_bytes(),
    )
}

#[derive(Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Pins {
    endpoints: BTreeSet<String>,
    brokers: BTreeSet<String>,
    blocked: BTreeSet<String>,
    rows: BTreeSet<String>,
}

impl Pins {
    fn of(store: &Store) -> Self {
        let mut pins = Self::default();
        if store.released {
            return pins;
        }
        for e in store
            .effects
            .iter()
            .chain(&store.rollback)
            .filter(|e| e.state != State::Aborted)
        {
            let op = &e.operation;
            for i in op.endpoints() {
                pins.endpoints.insert(endpoint_key(i));
                if i.machine == e.machine {
                    pins.brokers.insert(i.session_id.clone());
                }
            }
            if e.state == State::Prepared {
                pins.blocked.extend(
                    op.local(&e.machine)
                        .map(|i| coordination::digest_bytes(i.session_id.as_bytes())),
                );
                if op.source.machine == e.machine
                    && let Some(row) = &op.row
                {
                    pins.rows.insert(row.source_message_id.clone());
                }
            }
        }
        pins
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    digest: String,
    bytes: u64,
    pins: Pins,
    first_key: String,
    last_key: String,
}

impl Entry {
    fn active(&self) -> bool {
        !self.pins.endpoints.is_empty()
    }
    fn matches(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.bytes && coordination::digest_bytes(bytes) == self.digest
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    schema_version: String,
    latest: String,
    pairs: BTreeMap<String, Entry>,
    checksum: String,
}

fn valid_id(h: &str) -> bool {
    uuid::Uuid::parse_str(h).is_ok_and(|id| id.get_version_num() == 7 && id.to_string() == h)
}

fn directory(root: &Path) -> Result<bool, CliError> {
    match fs::symlink_metadata(root.join(DIR)) {
        Ok(m) if m.is_dir() && m.mode() & 0o077 == 0 && m.uid() == unsafe { libc::geteuid() } => {
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(reconcile()),
    }
}

impl Index {
    fn checksum(&self) -> Result<String, CliError> {
        let bytes = serde_json::to_vec(&(&self.latest, &self.pairs)).map_err(|_| reconcile())?;
        Ok(coordination::digest_bytes(&bytes))
    }

    pub(super) fn read(root: &Path) -> Result<Self, CliError> {
        // No released predecessor writes a document. An artifact at its
        // location must be reconciled, never silently adopted or skipped.
        if !matches!(fs::symlink_metadata(root.join("handover.json")),Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(reconcile());
        }
        let index = match coordination::read_private_file(&root.join(INDEX), INDEX_BYTES) {
            Ok(bytes) => {
                let i: Self = serde_json::from_slice(&bytes).map_err(|_| reconcile())?;
                if i.schema_version != INDEX_SCHEMA
                    || i.checksum != i.checksum()?
                    || !i.pairs.contains_key(&i.latest)
                    || i.pairs.len() > RETAINED
                    || i.pairs.values().filter(|p| p.active()).count() > ACTIVE
                    || i.pairs
                        .iter()
                        .any(|(h, p)| !valid_id(h) || p.bytes > PAIR_BYTES || p.digest.len() != 64)
                {
                    return Err(reconcile());
                }
                i
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self {
                schema_version: INDEX_SCHEMA.into(),
                latest: String::new(),
                checksum: String::new(),
                pairs: BTreeMap::new(),
            },
            _ => return Err(reconcile()),
        };
        // Only inventory names here. Registry maintenance never loads a
        // partition, and absent documents cannot remove pins from the index.
        if directory(root)? {
            for file in fs::read_dir(root.join(DIR)).map_err(|_| reconcile())? {
                let name = file
                    .map_err(|_| reconcile())?
                    .file_name()
                    .into_string()
                    .map_err(|_| reconcile())?;
                if !index.pairs.contains_key(&name) {
                    return Err(reconcile());
                }
            }
        }
        Ok(index)
    }

    pub(super) fn retains_row(
        &self,
        root: &Path,
        id: &str,
        registry: &coordination::Registry,
    ) -> Result<bool, CliError> {
        for (h, p) in &self.pairs {
            if p.pins.rows.contains(id) {
                let store = self.load(root, h)?;
                return Ok(store.effects.iter().any(|e| {
                    e.state == State::Prepared
                        && e.operation.row.as_ref().is_some_and(|r| {
                            r.source_message_id == id
                                && r.matches(registry, &e.operation.source, None)
                        })
                }));
            }
        }
        Ok(false)
    }

    pub(super) fn retention(&self) -> Retention {
        let mut keep = Retention::default();
        for p in self.pairs.values() {
            keep.brokers.extend(p.pins.brokers.iter().cloned());
            keep.rows.extend(p.pins.rows.iter().cloned());
        }
        keep
    }

    pub(super) fn binding(&self, root: &Path, id: &str) -> Result<Option<String>, CliError> {
        let key = coordination::digest_bytes(id.as_bytes());
        let mut bound = None;
        for (h, p) in &self.pairs {
            if p.pins.blocked.contains(&key) {
                return Err(reconcile());
            }
            if p.pins.brokers.contains(id) {
                self.load(root, h)?;
                if bound.replace(h.clone()).is_some() {
                    return Err(reconcile());
                }
            }
        }
        Ok(bound)
    }

    // K and effect UUIDs remain globally unique, including tombstones.
    // Ordered UUIDv7 ranges skip histories that cannot contain either key.
    fn check_keys(&self, root: &Path, op: &Operation) -> Result<(), CliError> {
        for (h, p) in &self.pairs {
            if h == &op.handover_id
                || ![&op.request_id, &op.effect_id]
                    .into_iter()
                    .any(|k| &p.first_key <= k && k <= &p.last_key)
            {
                continue;
            }
            let other = self.load(root, h)?;
            if other.effects.iter().chain(&other.rollback).any(|e| {
                e.operation.request_id == op.request_id || e.operation.effect_id == op.effect_id
            }) {
                return Err(conflict());
            }
        }
        Ok(())
    }

    pub(super) fn check_other_pairs(&self, op: &Operation, machine: &str) -> Result<(), CliError> {
        for (h, p) in &self.pairs {
            if h == &op.handover_id {
                continue;
            }
            if op
                .endpoints()
                .into_iter()
                .any(|i| p.pins.endpoints.contains(&endpoint_key(i)))
            {
                return Err(conflict());
            }
            if op.local(machine).any(|i| {
                p.pins
                    .blocked
                    .contains(&coordination::digest_bytes(i.session_id.as_bytes()))
            }) {
                return Err(reconcile());
            }
        }
        Ok(())
    }

    fn admit(&self, root: &Path, h: &str, entry: &Entry) -> Result<(), CliError> {
        let old = self.pairs.get(h);
        if old.is_none() && self.pairs.len() >= RETAINED {
            return Err(limit());
        }
        if old.is_some_and(Entry::active) {
            return Ok(());
        }
        let active = self.pairs.values().filter(|p| p.active());
        if entry.active() && active.clone().count() >= ACTIVE {
            return Err(limit());
        }
        // Reserve the unwritten balance of each live pair, plus scratch
        // space for one serialized replacement and the atomic index swap.
        let required = active.map(|e| RESERVATION - e.bytes).sum::<u64>()
            + RESERVATION
            + 2 * INDEX_BYTES
            + if entry.active() {
                RESERVATION - old.map_or(0, |e| e.bytes)
            } else {
                entry.bytes
            };
        if available(root)? < required {
            return Err(limit());
        }
        Ok(())
    }

    fn load(&self, root: &Path, h: &str) -> Result<Store, CliError> {
        let Some(entry) = self.pairs.get(h) else {
            return Ok(Store::empty());
        };
        let read = |path: &Path| {
            coordination::read_private_file(path, PAIR_BYTES)
                .ok()
                .filter(|b| entry.matches(b))
        };
        let bytes = read(&root.join(DIR).join(h))
            .or_else(|| {
                if self.latest == h {
                    read(&root.join(STAGE))
                } else {
                    None
                }
            })
            .ok_or_else(reconcile)?;
        let store: Store = serde_json::from_slice(&bytes).map_err(|_| reconcile())?;
        if store.schema_version != SCHEMA || !store.valid(h) || Pins::of(&store) != entry.pins {
            return Err(reconcile());
        }
        Ok(store)
    }

    // Only a committed stage can replace a partition. A crash before the
    // index rename leaves an inert stage, overwritten by the next writer.
    fn finish(&self, root: &Path) -> Result<(), CliError> {
        let stage = root.join(STAGE);
        let bytes = match coordination::read_private_file(&stage, PAIR_BYTES) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            _ => return Err(reconcile()),
        };
        if self
            .pairs
            .get(&self.latest)
            .is_some_and(|entry| entry.matches(&bytes))
        {
            sync(root)?;
            fs::rename(stage, root.join(DIR).join(&self.latest)).map_err(|_| reconcile())?;
            sync(&root.join(DIR))?;
            sync(root)?;
        }
        Ok(())
    }
}

pub(super) fn sync_decision(root: &Path) -> Result<(), CliError> {
    if directory(root)? {
        sync(&root.join(DIR))?;
    }
    sync(root)
}

fn sync(dir: &Path) -> Result<(), CliError> {
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| reconcile())
}

impl Store {
    fn empty() -> Self {
        Self {
            schema_version: SCHEMA.into(),
            effects: vec![],
            rollback: vec![],
            released: false,
        }
    }

    fn valid(&self, h: &str) -> bool {
        !self.effects.is_empty()
            && self.effects.len() <= DIRECTION
            && self.rollback.len() <= DIRECTION
            && self.effects.iter().chain(&self.rollback).all(|e| {
                e.state != State::Absent
                    && !e.machine.is_empty()
                    && e.operation.handover_id == h
                    && e.prepared_at.is_some() == e.lifecycle_enforced.is_some()
                    && (e.state == State::Prepared) == e.decided_at.is_none()
                    && (!self.released || e.state != State::Prepared)
                    && (e.state == State::Aborted
                        || e.prepared_at.is_some()
                            && !e.runtimes.is_empty()
                            && e.operation
                                .local(&e.machine)
                                .eq(e.runtimes.iter().map(|r| &r.identity)))
            })
    }

    pub(super) fn read(root: &Path, h: &str) -> Result<Self, CliError> {
        if !valid_id(h) {
            return Err(conflict());
        }
        Index::read(root)?.load(root, h)
    }

    pub(super) fn for_request(root: &Path, op: &Operation) -> Result<Self, CliError> {
        let index = Index::read(root)?;
        let store = index.load(root, &op.handover_id)?;
        if !store
            .effects
            .iter()
            .any(|e| e.operation.effect_id == op.effect_id)
        {
            index.check_keys(root, op)?;
        }
        Ok(store)
    }

    #[cfg(test)]
    pub(super) fn save(&self, root: &Path) -> Result<(), CliError> {
        self.publish(root, &Cell::new(false), || Ok(()))
    }

    pub(super) fn publish(
        &self,
        root: &Path,
        published: &Cell<bool>,
        current: impl Fn() -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        let h = &self
            .effects
            .first()
            .ok_or_else(unavailable)?
            .operation
            .handover_id;
        if !valid_id(h) || !self.valid(h) {
            return Err(limit());
        }
        for e in self.effects.iter().chain(&self.rollback) {
            let reserve = if e.state == State::Prepared { 17 } else { 0 };
            if serde_json::to_vec(e).map_err(|_| unavailable())?.len() + reserve > MAX_EFFECT {
                return Err(limit());
            }
        }
        let bytes = serde_json::to_vec(self).map_err(|_| unavailable())?;
        if bytes.len() as u64 > PAIR_BYTES {
            return Err(limit());
        }
        let mut index = Index::read(root)?;
        let keys = self
            .effects
            .iter()
            .chain(&self.rollback)
            .flat_map(|e| [&e.operation.request_id, &e.operation.effect_id]);
        let entry = Entry {
            digest: coordination::digest_bytes(&bytes),
            bytes: bytes.len() as u64,
            pins: Pins::of(self),
            first_key: keys.clone().min().ok_or_else(unavailable)?.clone(),
            last_key: keys.max().ok_or_else(unavailable)?.clone(),
        };
        index.admit(root, h, &entry)?;
        index.finish(root)?;
        index.pairs.insert(h.clone(), entry);
        index.latest = h.clone();
        index.checksum = index.checksum()?;
        let summary = serde_json::to_vec(&index).map_err(|_| unavailable())?;
        if summary.len() as u64 > INDEX_BYTES {
            return Err(limit());
        }
        if !directory(root)? {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(root.join(DIR))
                .map_err(|_| unavailable())?;
        }
        write_atomic(&root.join(STAGE), &bytes, SECRET_FILE_MODE).map_err(|_| unavailable())?;
        sync(root)?;
        #[cfg(test)]
        if INTERRUPT.get() == Some(false) {
            INTERRUPT.set(None);
            return Err(unavailable());
        }
        // The replacement may be large. Never publish using authorization
        // sampled before serialization or the first directory sync.
        current()?;
        write_atomic(&root.join(INDEX), &summary, SECRET_FILE_MODE).map_err(|_| unavailable())?;
        published.set(true);
        Self::sync(root)?;
        index.finish(root)
    }
}
#[cfg(test)]
mod tests;
