//! Coverage and repair distributions use authenticated, validated chains.
//! One row per merged PR. Never substitute zero for missing evidence.
use super::*;
use crate::cli::{PrListArgs, PrReviewLoopStatsArgs, PrStateFilter};
use crate::ops::{pr_list, review_risk};
use review_state::tier::RiskTier;
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA: &str = "pr.review-loop.stats";

#[derive(Debug, Serialize, Default)]
struct Report {
    selected: usize,
    recorded: usize,
    replayed: usize,
    untiered: usize,
    missing_ledger: usize,
    unavailable: usize,
    by_tier: BTreeMap<String, Distribution>,
    rows: Vec<Row>,
}

#[derive(Debug, Serialize, Default)]
struct Distribution {
    prs: usize,
    repair_rounds: BTreeMap<u32, usize>,
    stops: usize,
    prs_with_stops: usize,
}

#[derive(Debug, Serialize)]
struct Row {
    number: u64,
    source: &'static str,
    tier: Option<RiskTier>,
    repair_rounds: Option<u32>,
    stops: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay: Option<review_risk::Replay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'static str>,
}

pub(super) fn tier_label(tier: RiskTier) -> &'static str {
    match tier {
        RiskTier::None => "none",
        RiskTier::Low => "low",
        RiskTier::Medium => "medium",
        RiskTier::High => "high",
    }
}

fn ledger_row(number: u64, chain: &review_state::ReviewStateChain) -> Row {
    let mut rounds = None;
    let mut stops = BTreeSet::new();
    for row in &chain.records {
        if let Some(state) = review_state::acceptance::record_state(row) {
            rounds = Some(state.round.max(rounds.unwrap_or(0)));
            if let Some(stop) = &state.hard_stop {
                stops.insert(&stop.proposal_digest);
            }
        }
    }
    let tier = chain.last_tier().map(|tier| tier.effective);
    Row {
        number,
        source: if tier.is_some() {
            "recorded"
        } else if rounds.is_some() {
            "untiered"
        } else {
            "missing_ledger"
        },
        tier,
        repair_rounds: rounds,
        stops: stops.len(),
        replay: None,
        error: None,
    }
}

impl Report {
    fn push(&mut self, row: Row) {
        self.selected += 1;
        if row.repair_rounds.is_none() && row.source != "unavailable" {
            self.missing_ledger += 1;
        }
        match row.source {
            "recorded" => self.recorded += 1,
            "replayed" => self.replayed += 1,
            "untiered" => self.untiered += 1,
            _ => (),
        }
        if row.error.is_some() {
            self.unavailable += 1;
        }
        if let Some(tier) = row.tier {
            let bucket = self.by_tier.entry(tier_label(tier).into()).or_default();
            bucket.prs += 1;
            if let Some(rounds) = row.repair_rounds {
                *bucket.repair_rounds.entry(rounds).or_default() += 1;
            }
            bucket.stops += row.stops;
            bucket.prs_with_stops += usize::from(row.stops != 0);
        }
        self.rows.push(row);
    }
}

pub fn run(
    global: &GlobalFlags,
    args: PrReviewLoopStatsArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let ctx = resolve_context(global, &git_remote_url)?;
    if args.pr.len() > 100 {
        return Err(review_risk::invalid(
            "specify at most 100 pull request numbers",
        ));
    }
    if global.dry_run {
        return emit_dry_run(
            &ctx,
            "read merged pull requests and validated ledger comments",
            SCHEMA,
            format,
        );
    }
    let runner = default_runner();
    let mut numbers = args.pr.into_iter().collect::<BTreeSet<_>>();
    if let Some(limit) = args.limit {
        let list = pr_list::compute(
            &runner,
            &ctx,
            &PrListArgs {
                state: PrStateFilter::Merged,
                author: None,
                head: None,
                base: None,
                limit,
            },
        )?;
        numbers.extend(
            list.items
                .into_iter()
                .take(limit as usize)
                .map(|pr| pr.number),
        );
    }
    let mut report = Report::default();
    for number in numbers {
        let row = match read_row(&runner, &ctx, number, args.replay) {
            Ok(row) => row,
            Err(error) => Row {
                number,
                source: "unavailable",
                tier: None,
                repair_rounds: None,
                stops: 0,
                replay: None,
                error: Some(error.kind()),
            },
        };
        report.push(row);
    }
    Ok(emit_success(
        schema_version_for(BINARY, SCHEMA, SCHEMA_VERSION),
        report,
        format,
        render,
    ))
}

fn read_row<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    number: u64,
    replay: bool,
) -> Result<Row, ForgeError> {
    let (view, repository) = resolve_pr(runner, ctx, number)?;
    if view.number != number || view.state != "merged" {
        return Err(review_risk::invalid(
            "statistics require a merged pull request",
        ));
    }
    let ledger = pr_review::read_review_loop_state_view(runner, ctx, &repository, number)?;
    let mut row = ledger_row(number, &ledger.chain);
    if replay && row.tier.is_none() {
        let mut context = ctx.clone();
        context.repo = Some(repository);
        match review_risk::replay(
            runner,
            &context,
            number,
            view.head_sha.as_deref().unwrap_or_default(),
        ) {
            Ok(result) => {
                row.tier = Some(result.tier);
                row.source = "replayed";
                row.replay = Some(result);
            }
            Err(error) => row.error = Some(error.kind()),
        }
    }
    Ok(row)
}

fn render(report: &Report) {
    println!(
        "Merged PRs {}  recorded {}  replayed {}  untiered {}  missing ledger {}  unavailable {}",
        report.selected,
        report.recorded,
        report.replayed,
        report.untiered,
        report.missing_ledger,
        report.unavailable
    );
    for (tier, d) in &report.by_tier {
        println!(
            "{tier}: {} PRs, {} stops on {} PRs, repair rounds {:?}",
            d.prs, d.stops, d.prs_with_stops, d.repair_rounds
        );
    }
    for row in &report.rows {
        println!(
            "#{} {} {} rounds={} stops={} {}",
            row.number,
            row.source,
            row.tier.map(tier_label).unwrap_or("unknown"),
            row.repair_rounds
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into()),
            row.stops,
            row.error.unwrap_or("")
        );
    }
}
