//! Durable observations tied to the claim and the original paste fence.
use super::*;
use crate::provider_prompt::receipt_transcript;
use crate::send_guard::key::input_digest;

/// The longest prompt whose layout the record keeps; `store::read` caps a file.
const LAYOUT_CHARS: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claude {
    runtime: String,
    fingerprint: String,
    dispatched_at: i64,
    pub(super) turn: activity::PromptTurnBaseline,
    stranded_attempt: String,
    // A missing baseline rules out proof, but the paste still competes.
    #[serde(skip_serializing_if = "Option::is_none")]
    trimmed_shell_sha256: Option<String>,
    pub(super) transcript: Option<receipt_transcript::Baseline>,
    /// Where the prompt has spaces and newlines, with every other character
    /// masked. Absent for longer prompts and records written without it.
    pub(super) layout: Option<String>,
}

fn layout_of(text: &str) -> Option<String> {
    (text.chars().count() <= LAYOUT_CHARS).then(|| {
        text.chars()
            .map(|c| if matches!(c, ' ' | '\n') { c } else { '.' })
            .collect()
    })
}

/// The prompt that drawn composer rows would come from, if every row break
/// stood for the whitespace recorded at that place. Claude's own breaks and a
/// person's look the same here, so this never admits a key: it only tells a
/// wrapped draft that may be the prompt from someone else's.
pub(super) fn drawn_reading(layout: &str, rendered: &str) -> Option<String> {
    let layout: Vec<char> = layout.chars().collect();
    let rows: Vec<&str> = rendered
        .split('\n')
        .map(|row| row.trim_end_matches(' '))
        .collect();
    let mut reading = String::new();
    let mut position = 0;
    for (index, row) in rows.iter().enumerate() {
        // A blank row belongs to the break before the next written row.
        if row.is_empty() && index + 1 < rows.len() {
            continue;
        }
        if index > 0 {
            let hidden = layout
                .get(position..)?
                .iter()
                .take_while(|mark| **mark != '.')
                .count();
            let shown = row.len() - row.trim_start_matches(' ').len();
            let take = hidden.saturating_sub(shown);
            reading.extend(&layout[position..position + take]);
            position += take;
        }
        reading.push_str(row);
        position += row.chars().count();
    }
    Some(reading)
}

pub(crate) fn capture_claude(
    context: &CliContext,
    record: &SessionRecord,
    request_id: Option<&str>,
    text: &str,
    require_idle: bool,
    stranded: &crate::send::stranded::Record,
) -> Result<(), CliError> {
    let launch = record.runtime.as_ref().ok_or_else(store::evidence_error)?;
    let command = owner_commands::parse(text).is_some();
    let baseline = if command {
        receipt_transcript::Baseline::capture_command(record)
    } else {
        receipt_transcript::Baseline::capture(record, text)
    };
    let Some(request_id) = request_id else {
        // Keep the dispatch boundary even after another paste replaces
        // stranded-input. An unkeyed attempt can compete but has no receipt.
        let path = unkeyed_path(context, record, stranded);
        return store::persist_once(&path, &baseline)?
            .then_some(())
            .ok_or_else(store::evidence_error);
    };
    let receipt = Receipt::unknown(
        record.id.clone(),
        launch.launch_id.clone(),
        request_id.into(),
    );
    let claim = store::claim_payload(context, &receipt)
        .filter(|claim| match &claim.claude_command {
            Some(digest) => command && *digest == stranded.input_sha256,
            None => !command && claim.matches(text, require_idle),
        })
        .ok_or_else(store::evidence_error)?;
    let evidence = Claude {
        runtime: runtime_binding(record),
        fingerprint: claim.fingerprint,
        dispatched_at: jiff::Timestamp::now().as_second(),
        turn: activity::prompt_turn_baseline(context, record),
        stranded_attempt: stranded.attempt_id().to_owned(),
        trimmed_shell_sha256: stranded.trimmed_shell_sha256.clone(),
        transcript: baseline,
        layout: layout_of(text),
    };
    let path = store::path(context, &receipt).with_extension("claude");
    if !store::persist_once(&path, &evidence)? {
        return Err(store::evidence_error());
    }
    Ok(())
}

fn unkeyed_prefix(runtime: &str, input: &str) -> String {
    format!("prompt-unkeyed-{}-", store::digest(&(runtime, input)))
}

fn unkeyed_path(
    context: &CliContext,
    record: &SessionRecord,
    input: &crate::send::stranded::Record,
) -> std::path::PathBuf {
    let runtime = runtime_binding(record);
    let mut prefix = unkeyed_prefix(&runtime, &input.input_sha256);
    // Keep both runtime-bound hashes searchable even if no transcript
    // could be pinned and a later paste replaces stranded input.
    if let Some(trimmed) = &input.trimmed_shell_sha256 {
        prefix = format!("{}+{prefix}", unkeyed_prefix(&runtime, trimmed));
    }
    crate::session_dir(context, &record.id).join(format!("{prefix}{}.claude", input.attempt_id()))
}

pub(in crate::serve) fn remember_unkeyed_queue(
    context: &CliContext,
    record: &SessionRecord,
    input: &crate::send::stranded::Record,
) -> Result<(), CliError> {
    let path = unkeyed_path(context, record, input).with_extension("claude-queue");
    store::persist_once(&path, &true).map(|_| ())
}

pub(in crate::serve) fn remember_queue(
    context: &CliContext,
    session_id: String,
    launch: String,
    request_id: String,
) -> Result<(), CliError> {
    let receipt = Receipt::unknown(session_id, launch, request_id);
    let evidence = Claude::load(context, &receipt).ok_or_else(store::evidence_error)?;
    let path = store::path(context, &receipt).with_extension("claude-queue");
    store::persist_once(&path, &evidence.fingerprint).map(|_| ())
}

// Only a row with no leading command whitespace can represent a trimmed
// paste. A single space can also be checked directly against an exact hash.
fn spaced_input(text: &str) -> Option<String> {
    let command = text.strip_prefix('!')?;
    (!command.is_empty() && !command.starts_with(char::is_whitespace))
        .then(|| format!("! {command}"))
}

fn matches_input(trimmed: Option<&str>, text: &str, exact: impl Fn(&str) -> bool) -> bool {
    exact(text)
        || spaced_input(text).is_some_and(|spaced| {
            exact(&spaced) || trimmed.is_some_and(|digest| digest == input_digest(text))
        })
}

impl Claude {
    pub(super) fn load(context: &CliContext, receipt: &Receipt) -> Option<Self> {
        store::read_json(&store::path(context, receipt).with_extension("claude"))
    }

    pub(super) fn dispatch_time(
        &self,
        context: &CliContext,
        receipt: &Receipt,
    ) -> Option<jiff::Timestamp> {
        dispatch_time(context, receipt, "claude", self.dispatched_at)
    }

    pub(super) fn owned_input(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        text: &str,
    ) -> Option<crate::send::stranded::Record> {
        crate::send::stranded::load(context, record).filter(|stranded| {
            stranded.active()
                && stranded.attempt_id() == self.stranded_attempt
                && stranded.input_sha256 == crate::send_guard::key::input_digest(text)
        })
    }

    pub(super) fn observe(
        &self,
        context: &CliContext,
        receipt: &Receipt,
        record: &SessionRecord,
        matches: impl Fn(&str) -> bool,
    ) -> Option<receipt_transcript::Observation> {
        let mut observed = receipt_transcript::Observation::default();
        self.transcript.as_ref()?.scan_into(
            record,
            self.dispatch_time(context, receipt)?,
            None,
            |text| matches_input(self.trimmed_shell_sha256.as_deref(), text, &matches),
            &mut observed,
        )?;
        Some(observed)
    }

    // A later paste can replace the stranded-input record without changing
    // who could have produced this turn. Check the immutable dispatch files
    // under the session lock, including attempts already confirmed by a hook.
    fn owns_turn_window(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        receipt: &Receipt,
        turn: &receipt_transcript::Turn,
        observed: &receipt_transcript::Observation,
    ) -> Option<bool> {
        let latest = crate::send::stranded::load(context, record);
        let original = self.transcript.as_ref()?;
        let dispatch = self.dispatch_time(context, receipt)?;
        let own_path = store::path(context, receipt).with_extension("claude");
        let digest = input_digest(&turn.text);
        let spaced = spaced_input(&turn.text).map(|text| input_digest(&text));
        let unkeyed = unkeyed_prefix(&self.runtime, &digest);
        let spaced_prefix = spaced
            .as_ref()
            .map(|hash| unkeyed_prefix(&self.runtime, hash));
        let mut untracked = latest.as_ref().filter(|input| {
            input.attempt_id() != self.stranded_attempt
                && (input.input_sha256 == digest
                    || spaced.as_ref() == Some(&input.input_sha256)
                    || input.trimmed_shell_sha256.as_ref() == Some(&digest))
        });
        let mut drained = std::collections::HashSet::new();
        let mut trimmed_drain = None;
        for entry in std::fs::read_dir(own_path.parent()?).ok()? {
            let path = entry.ok()?.path();
            if path.extension().is_none_or(|ext| ext != "claude") || path == own_path {
                continue;
            }
            let name = path.file_stem()?.to_str()?;
            let (trimmed, exact) = name.split_once('+').unwrap_or(("", name));
            let unkeyed_attempt = exact
                .strip_prefix(&unkeyed)
                .or_else(|| exact.strip_prefix(spaced_prefix.as_deref()?))
                .or_else(|| {
                    (trimmed == unkeyed).then_some(())?;
                    Some(exact.strip_prefix("prompt-unkeyed-")?.split_once('-')?.1)
                });
            if unkeyed_attempt.is_none() && !name.starts_with("prompt-receipt-") {
                continue;
            }
            let modified = std::fs::symlink_metadata(&path).ok()?.modified().ok()?;
            let modified = jiff::Timestamp::try_from(modified).ok()?;
            let earlier = modified < dispatch;
            let (baseline, confirmed_queue, prior_claim) = if let Some(attempt) = unkeyed_attempt {
                untracked = untracked.filter(|input| input.attempt_id() != attempt);
                let confirmed = earlier && path.with_extension("claude-queue").try_exists().ok()?;
                (
                    store::read_json::<Option<receipt_transcript::Baseline>>(&path)?,
                    confirmed,
                    None,
                )
            } else {
                let other: Self = store::read_json(&path)?;
                if other.runtime != self.runtime {
                    continue;
                }
                untracked = untracked.filter(|input| input.attempt_id() != other.stranded_attempt);
                let other_receipt = store::claimed_receipt(&path.with_extension("json"))?;
                let claim = store::claim_payload(context, &other_receipt)?;
                if !matches_input(other.trimmed_shell_sha256.as_deref(), &turn.text, |text| {
                    claim.matches_claude(text)
                }) {
                    continue;
                }
                let confirmed = earlier
                    && (other.saw_queue(context, &other_receipt)
                        || store::lookup_finished(context, &other_receipt).is_some_and(|r| {
                            r.receipt.delivery_proof == Some(DeliveryProof::QueueSighting)
                        }));
                (
                    other.transcript,
                    confirmed,
                    Some((claim, other.trimmed_shell_sha256)),
                )
            };
            if !earlier {
                if !baseline?.already_contains(turn) {
                    return Some(false);
                }
                continue;
            }
            // The enqueue may have arrived after the wait, without a lookup
            // to publish it. Check the window even without a saved sighting.
            let mut prior = receipt_transcript::Observation::default();
            let complete = baseline.and_then(|baseline| {
                baseline.scan_into(
                    record,
                    modified,
                    Some(original),
                    |text| {
                        if !turn.text.starts_with('!') {
                            return text == turn.text;
                        }
                        // A prior row must match that paste. The current row
                        // may have lost whitespace that the earlier one kept.
                        match &prior_claim {
                            Some((claim, digest)) => {
                                matches_input(digest.as_deref(), text, |candidate| {
                                    claim.matches_claude(candidate)
                                })
                            }
                            None => matches_input(None, text, |candidate| {
                                let prefix =
                                    unkeyed_prefix(&self.runtime, &input_digest(candidate));
                                exact.starts_with(&prefix) || trimmed == prefix
                            }),
                        }
                    },
                    &mut prior,
                )
            });
            // Shell and slash commands need distinct input rows even when
            // neither paste was queued.
            if !original.is_command()
                && !turn.text.starts_with('!')
                && !confirmed_queue
                && prior.queue.is_none()
            {
                continue;
            }
            complete?;
            if prior.drained_by_attachment(observed) {
                continue;
            }
            let prior = prior.turn?;
            if !drained.insert(prior.id.clone()) {
                return Some(false);
            }
            if prior.text != turn.text && spaced_input(&prior.text).is_some() {
                trimmed_drain = Some(prior);
            }
        }
        // Raw terminal input may have only a stranded-input record.
        if untracked.is_some() {
            return Some(false);
        }
        // A preserved row can exclude a spelling that could still own a
        // trimmed drain. Check distinct drains for that wider set once.
        // A fully trimmed command cannot lose any more leading whitespace.
        if spaced.is_none()
            && let Some(prior) = trimmed_drain
        {
            return self.owns_turn_window(context, record, receipt, &prior, observed);
        }
        Some(true)
    }

    pub(super) fn confirm_observation(
        &self,
        context: &CliContext,
        record: &SessionRecord,
        current: &ResultRecord,
        observed: Option<&receipt_transcript::Observation>,
    ) -> Result<Option<ResultRecord>, CliError> {
        let receipt = &current.receipt;
        let queue = observed.and_then(|obs| obs.queue.as_ref());
        if let Some(observed) = observed
            && let Some(turn) = observed.turn.as_ref()
            && self.owns_turn_window(context, record, receipt, turn, observed) == Some(true)
        {
            if let Some(queue) = queue
                && !reserve_queue(context, &self.stranded_attempt, queue)?
            {
                return Ok(None);
            }
            if !bind_turn(context, receipt, turn)? {
                return Ok(None);
            }
            return store::publish(
                context,
                current,
                Some(turn.id.clone()),
                Some(turn.conversation.clone()),
                DeliveryProof::TranscriptMatch,
            )
            .map(Some);
        }
        if !self.saw_queue(context, receipt) {
            let Some(queue) = queue else { return Ok(None) };
            if !bind_queue(context, record, &self.stranded_attempt, queue)? {
                return Ok(None);
            }
        }

        store::publish(context, current, None, None, DeliveryProof::QueueSighting).map(Some)
    }

    pub(super) fn saw_queue(&self, context: &CliContext, receipt: &Receipt) -> bool {
        let path = store::path(context, receipt).with_extension("claude-queue");
        store::read_json::<String>(&path).as_ref() == Some(&self.fingerprint)
    }

    pub(super) fn matches(
        &self,
        record: &SessionRecord,
        receipt: &Receipt,
        claim: &store::Payload,
    ) -> bool {
        record.agent == "claude"
            && record
                .runtime
                .as_ref()
                .is_some_and(|runtime| runtime.launch_id == receipt.session_incarnation)
            && self.fingerprint == claim.fingerprint
            && self.runtime == runtime_binding(record)
    }
}

/// Coarse filesystem clocks (such as Linux `CLOCK_REALTIME_COARSE`) can lag
/// the precise wall clock by a timer tick (1-10 ms, plus minor scheduling
/// jitter). Allow a small lag across a second boundary without lowering the
/// returned freshness floor below `recorded_at`.
const MAX_MTIME_CLOCK_LAG: jiff::SignedDuration = jiff::SignedDuration::from_millis(100);

fn dispatch_time(
    context: &CliContext,
    receipt: &Receipt,
    file_extension: &str,
    recorded_at: i64,
) -> Option<jiff::Timestamp> {
    // The immutable evidence file was installed before input reached the
    // transport. Its mtime retains the fractional part of the dispatch bound.
    let recorded = jiff::Timestamp::from_second(recorded_at).ok()?;
    let path = store::path(context, receipt).with_extension(file_extension);
    let metadata = std::fs::symlink_metadata(path).ok()?;
    let timestamp = jiff::Timestamp::try_from(metadata.modified().ok()?).ok()?;
    (metadata.is_file() && recorded.duration_since(timestamp) <= MAX_MTIME_CLOCK_LAG)
        .then(|| timestamp.max(recorded))
}

fn runtime_binding(record: &SessionRecord) -> String {
    store::digest(&(
        &record.id,
        &record.created_at,
        &record.tmux_session,
        record.runtime.as_ref().map(|runtime| {
            (
                &runtime.kind,
                &runtime.launch_id,
                runtime.generation,
                &runtime.tmux_session,
            )
        }),
        record
            .provider_resume
            .as_ref()
            .map(|resume| (&resume.provider, &resume.session_id)),
    ))
}

/// The dispatch fence prevents an older waiter from claiming a later paste.
/// The reservation also covers a delayed attachment for an earlier enqueue.
pub(in crate::serve) fn bind_queue(
    context: &CliContext,
    record: &SessionRecord,
    attempt: &str,
    queue: &receipt_transcript::QueuedPrompt,
) -> Result<bool, CliError> {
    if !crate::send::stranded::load(context, record)
        .is_some_and(|current| current.attempt_id() == attempt)
    {
        return Ok(false);
    }
    reserve_queue(context, attempt, queue)
}

fn reserve_queue(
    context: &CliContext,
    attempt: &str,
    queue: &receipt_transcript::QueuedPrompt,
) -> Result<bool, CliError> {
    let root = context
        .state_dir
        .join("history")
        .join("claude-queue-requests");
    std::fs::create_dir_all(&root).map_err(|_| store::evidence_error())?;
    let path = root.join(&queue.key);
    let owner = store::digest(&attempt);
    Ok(store::persist_once(&path, &owner)?
        || store::read_json::<String>(&path).as_ref() == Some(&owner))
}

/// Reserve one provider turn globally before publishing its receipt. A crash
/// between the two writes permits the owner to finish publishing on replay.
pub(super) fn bind_turn(
    context: &CliContext,
    receipt: &Receipt,
    turn: &receipt_transcript::Turn,
) -> Result<bool, CliError> {
    let root = context
        .state_dir
        .join("history")
        .join("claude-prompt-requests");
    std::fs::create_dir_all(&root).map_err(|_| store::evidence_error())?;
    let key = store::digest(&(&turn.conversation, &turn.id));
    let owner = store::digest(&(
        &receipt.session_id,
        &receipt.session_incarnation,
        &receipt.request_id,
    ));
    let path = root.join(key);
    Ok(store::persist_once(&path, &owner)?
        || store::read_json::<String>(&path).as_ref() == Some(&owner))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Native {
    runtime: String,
    fingerprint: String,
    dispatched_at: i64,
    pub(super) client_id: Option<String>,
    pub(super) agy_transcript: Option<crate::provider_history::agy::DispatchTranscript>,
    /// Names the proof that the bridge keeps for the prompt.
    pub(super) delivery: Option<String>,
}

/// Record the dispatch before the prompt can be written. Returns the token
/// under which the bridge keeps its proof, if this launch supports that.
pub(crate) fn capture_native(
    context: &CliContext,
    record: &SessionRecord,
    request_id: &str,
    client_id: Option<&str>,
) -> Result<Option<String>, CliError> {
    use crate::structured_runtime::delivery;
    let Some(runtime) = native_binding(record) else {
        return Ok(None);
    };
    let launch = record.runtime.as_ref().ok_or_else(store::evidence_error)?;
    let receipt = Receipt::unknown(
        record.id.clone(),
        launch.launch_id.clone(),
        request_id.into(),
    );
    let claim = store::claim_payload(context, &receipt).ok_or_else(store::evidence_error)?;
    let evidence = Native {
        runtime,
        fingerprint: claim.fingerprint,
        dispatched_at: jiff::Timestamp::now().as_second(),
        client_id: client_id.map(str::to_owned),
        agy_transcript: crate::provider_history::agy::DispatchTranscript::capture(record),
        delivery: delivery::supported(record).then(delivery::new_token),
    };
    let path = store::path(context, &receipt).with_extension("native-dispatch");
    if store::persist_once(&path, &evidence)? {
        Ok(evidence.delivery)
    } else {
        Err(store::evidence_error())
    }
}

impl Native {
    pub(super) fn dispatch_time(
        &self,
        context: &CliContext,
        receipt: &Receipt,
    ) -> Option<jiff::Timestamp> {
        dispatch_time(context, receipt, "native-dispatch", self.dispatched_at)
    }

    pub(super) fn load(
        context: &CliContext,
        receipt: &Receipt,
        record: &SessionRecord,
        claim: &store::Payload,
    ) -> Option<Self> {
        let evidence: Self =
            store::read_json(&store::path(context, receipt).with_extension("native-dispatch"))?;
        (evidence.fingerprint == claim.fingerprint && evidence.runtime == native_binding(record)?)
            .then_some(evidence)
    }
}

fn native_binding(record: &SessionRecord) -> Option<String> {
    if crate::structured_runtime::for_record(record).is_some() {
        Some(runtime_binding(record))
    } else {
        reconcile::identity(record)
    }
}
