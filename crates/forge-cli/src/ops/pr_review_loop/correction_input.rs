use super::*;
use serde::Deserialize;

pub(super) struct ObservationInput {
    pub review: Option<serde_json::Value>,
    evidence_valid: bool,
    pub observations: Vec<review_state::ReviewFindingObservation>,
    acceptance: Option<review_state::acceptance::AcceptanceRequest>,
    correction: Option<review_state::correction::CorrectionRequest>,
    supersession: Option<review_state::supersession::SupersessionRequest>,
    rebase: Option<review_state::rebase::RebaseRequest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CorrectionEnvelope {
    schema_version: String,
    correction: review_state::correction::CorrectionRequest,
    findings: serde_json::Value,
}

impl ObservationInput {
    pub fn is_supersession(&self) -> bool {
        self.supersession.is_some()
    }

    pub fn is_acceptance(&self) -> bool {
        self.acceptance.is_some()
    }

    pub fn is_receipt(&self) -> bool {
        self.acceptance.is_some()
            || self.correction.is_some()
            || self.supersession.is_some()
            || self.rebase.is_some()
    }

    pub fn read(path: &str) -> Result<Self, ForgeError> {
        let value = read_findings_value(path)?;
        Self::parse(&value)
    }

    pub fn check_evidence(
        &self,
        previous: Option<&review_state::ReviewLoopState>,
    ) -> Result<(), ForgeError> {
        // A changed head cannot dispose an open blocker by merely changing
        // its severity or the blocking flag. Require an explicit disposition.
        let downgraded = self.observations.iter().any(|row| {
            let key = row
                .root_cause_fingerprint
                .as_ref()
                .unwrap_or(&row.fingerprint);
            !row.blocking
                && row.status == review_state::ReviewFindingStatus::Open
                && previous.and_then(|s| s.findings.get(key)).is_some_and(|f| {
                    f.status == review_state::ReviewFindingStatus::Open && f.blocking
                })
        });
        if !self.evidence_valid || downgraded {
            return Err(ForgeError::validation(
                schema_err(),
                "review_finding_evidence_invalid",
                "open blockers require nonempty input_or_state and wrong_result strings and cannot be downgraded while open",
                None,
            ));
        }
        Ok(())
    }

    pub fn parse(value: &serde_json::Value) -> Result<Self, ForgeError> {
        let mut input = Self::parse_rows(value)?;
        input.review = value
            .get("review")
            .or_else(|| value.get("data")?.get("review"))
            .cloned();
        input.evidence_valid = valid_evidence(value, &input.observations);
        if let Some(request) = &input.acceptance {
            input.evidence_valid &= valid_evidence(
                &value["acceptance"]["attempted_findings"],
                &request.attempted_findings,
            );
        }
        if let Some(proof) = input
            .correction
            .as_ref()
            .and_then(|request| request.attempted_findings.as_ref())
        {
            input.evidence_valid &=
                valid_evidence(&value["correction"]["attempted_findings"], proof);
        }
        Ok(input)
    }

    fn parse_rows(value: &serde_json::Value) -> Result<Self, ForgeError> {
        if value.get("acceptance").is_some()
            || value.get("schema_version").and_then(|v| v.as_str())
                == Some(review_state::acceptance::INPUT_SCHEMA)
        {
            let (request, observations) = super::acceptance_input::parse(value)?;
            return Ok(Self {
                review: None,
                evidence_valid: false,
                observations,
                acceptance: Some(request),
                correction: None,
                supersession: None,
                rebase: None,
            });
        }
        if value.get("rebase").is_some()
            || value.get("schema_version").and_then(|v| v.as_str())
                == Some(review_state::rebase::INPUT_SCHEMA)
        {
            return Ok(Self {
                review: None,
                evidence_valid: false,
                observations: Vec::new(),
                acceptance: None,
                correction: None,
                supersession: None,
                rebase: Some(super::rebase_input::parse(value)?),
            });
        }
        if value.get("supersession").is_some()
            || value.get("schema_version").and_then(|v| v.as_str())
                == Some(review_state::supersession::INPUT_SCHEMA)
        {
            let envelope: super::supersession_input::SupersessionEnvelope =
                serde_json::from_value(value.clone()).map_err(|_| {
                    review_state::supersession::invalid("invalid supersession envelope fields")
                })?;
            if envelope.schema_version != review_state::supersession::INPUT_SCHEMA {
                return Err(review_state::supersession::invalid(
                    "unsupported supersession input schema",
                ));
            }
            envelope.supersession.validate()?;
            return Ok(Self {
                review: None,
                evidence_valid: false,
                observations: observations_from_value(&envelope.findings)?,
                acceptance: None,
                correction: None,
                supersession: Some(envelope.supersession),
                rebase: None,
            });
        }
        if value.get("correction").is_some()
            || value.get("schema_version").and_then(|v| v.as_str())
                == Some(review_state::correction::INPUT_SCHEMA)
        {
            // Parse optional proof rows through the same ordinary row parser,
            // retaining aliases while normalizing input key names for the receipt.
            let mut value = value.clone();
            if let Some(proof) = value
                .get_mut("correction")
                .and_then(|c| c.get_mut("attempted_findings"))
                && !proof.is_null()
            {
                *proof = serde_json::to_value(observations_from_value(proof)?).map_err(|_| {
                    review_state::correction::invalid("cannot encode attempted findings proof")
                })?;
            }
            let envelope: CorrectionEnvelope = serde_json::from_value(value).map_err(|_| {
                review_state::correction::invalid("invalid correction envelope fields")
            })?;
            if envelope.schema_version != review_state::correction::INPUT_SCHEMA {
                return Err(review_state::correction::invalid(
                    "unsupported correction input schema",
                ));
            }
            envelope.correction.validate()?;
            Ok(Self {
                review: None,
                evidence_valid: false,
                observations: observations_from_value(&envelope.findings)?,
                acceptance: None,
                correction: Some(envelope.correction),
                supersession: None,
                rebase: None,
            })
        } else {
            Ok(Self {
                review: None,
                evidence_valid: false,
                observations: observations_from_value(value)?,
                acceptance: None,
                correction: None,
                supersession: None,
                rebase: None,
            })
        }
    }

    pub fn evaluate<'a, R: BackendRunner>(
        &self,
        runner: &R,
        ctx: &ProviderContext,
        repository: &str,
        chain: &'a review_state::ReviewStateChain,
        args: &PrReviewLoopObserveArgs,
        tier: Option<&review_state::tier::TierEvidence>,
    ) -> (
        Option<std::borrow::Cow<'a, review_state::ReviewLoopState>>,
        Result<review_state::ReviewLoopTransition, ForgeError>,
    ) {
        let previous = match review_state::tier::observation_previous(chain, tier)
            .map(|state| review_state::grant::extension_state(&chain.records, state))
            .transpose()
        {
            Ok(previous) => previous,
            Err(error) => return (None, Err(error)),
        };
        let result = self
            .transition(runner, ctx, repository, chain, args, previous.as_deref())
            .map(|transition| {
                review_state::tier::observation_genesis(
                    transition,
                    tier.filter(|_| previous.is_none()),
                )
            });
        // The last permitted review counts even if it leaves a blocker. Bind
        // the stop to that reviewed inventory so resumption consumes no round.
        if !self.is_receipt()
            && tier.is_some_and(|t| t.review_loop)
            && let Ok(transition) = &result
        {
            let state = &transition.state;
            if state.round >= state.budget.max_repair_rounds
                && state
                    .findings
                    .values()
                    .any(|f| f.blocking && f.status == review_state::ReviewFindingStatus::Open)
            {
                return (
                    Some(std::borrow::Cow::Owned(state.clone())),
                    Err(ForgeError::validation(
                        schema_err(),
                        "review_round_limit_exceeded",
                        "the final permitted repair left blocking findings open",
                        None,
                    )),
                );
            }
        }
        (previous, result)
    }

    fn transition<R: BackendRunner>(
        &self,
        runner: &R,
        ctx: &ProviderContext,
        repository: &str,
        chain: &review_state::ReviewStateChain,
        args: &PrReviewLoopObserveArgs,
        previous: Option<&review_state::ReviewLoopState>,
    ) -> Result<review_state::ReviewLoopTransition, ForgeError> {
        if let Some(request) = &self.acceptance {
            return super::acceptance_input::transition(
                runner,
                ctx,
                repository,
                chain,
                args,
                request,
                &self.observations,
            );
        }
        if let Some(request) = &self.rebase {
            return super::rebase_input::transition(runner, ctx, chain, args, request);
        }
        if let Some(request) = &self.supersession {
            if args.body.is_some() || args.body_file.is_some() {
                return Err(review_state::supersession::invalid(
                    "supersession is a stop receipt and cannot carry a delivery outcome",
                ));
            }
            return super::supersession_input::transition(
                runner,
                ctx,
                repository,
                chain,
                args,
                request,
                &self.observations,
            );
        }
        match &self.correction {
            Some(request) => review_state::correction::apply(
                chain,
                &args.expected_head,
                args.expected_state.as_deref(),
                request,
                &self.observations,
            ),
            None => {
                review_state::observe_review_loop(previous, &args.expected_head, &self.observations)
            }
        }
    }
}

fn valid_evidence(
    value: &serde_json::Value,
    observations: &[review_state::ReviewFindingObservation],
) -> bool {
    let inner = value.get("data").unwrap_or(value);
    let rows = inner.get("findings").unwrap_or(inner).as_array();
    observations.iter().enumerate().all(|(index, finding)| {
        if !finding.blocking || finding.status != review_state::ReviewFindingStatus::Open {
            return true;
        }
        let Some(row) = rows.and_then(|rows| rows.get(index)) else {
            return false;
        };
        let primary = row.get("primary").unwrap_or(row);
        ["input_or_state", "wrong_result"].iter().all(|key| {
            primary
                .get(key)
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
        })
    })
}
