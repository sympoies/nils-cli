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
    reverse_check_exemptions: usize,
    replayed: usize,
    untiered: usize,
    missing_ledger: usize,
    unavailable: usize,
    review_time_unavailable: usize,
    undated_stops: usize,
    by_tier: BTreeMap<String, Distribution>,
    replayed_by_tier: BTreeMap<String, Distribution>,
    rows: Vec<Row>,
}

#[derive(Debug, Serialize, Default)]
struct Distribution {
    prs: usize,
    repair_rounds: BTreeMap<u32, usize>,
    stops: usize,
    prs_with_stops: usize,
    review_seconds: Vec<u64>,
    review_time_unavailable: usize,
    undated_stops: usize,
    rounds_unavailable: usize,
    stops_by_day: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
struct Row {
    number: u64,
    reverse_check_exempt: bool,
    review_seconds: Option<u64>,
    stops_by_day: BTreeMap<String, usize>,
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

fn ledger_row(number: u64, ledger: &pr_review::ReviewLoopStateView) -> Row {
    let chain = &ledger.chain;
    let mut stops_by_day = BTreeMap::new();
    let mut first = None;
    let mut last = None;
    let mut missing_time = false;
    let mut extensions = 0;
    let mut rounds = None;
    let mut stops = BTreeSet::new();
    for row in &chain.records {
        if let Some(state) = review_state::acceptance::record_state(row) {
            rounds = Some(state.round.max(rounds.unwrap_or(0)));
            let at = ledger
                .created_at
                .get(&row.record_digest)
                .and_then(|raw| raw.parse::<jiff::Timestamp>().ok());
            if let Some(stop) = &state.hard_stop
                && stops.insert(&stop.proposal_digest)
                && let Some(at) = at
            {
                let day = at.strftime("%Y-%m-%d").to_string();
                *stops_by_day.entry(day).or_default() += 1;
            }
            // Approvals and administrative receipts do not extend review time.
            if matches!(
                row.payload,
                review_state::ReviewStatePayload::ReviewLoop { .. }
            ) && state.extensions.len() == extensions
                && !row.tier.as_ref().is_some_and(|t| t.exemption.is_some())
            {
                if let Some(at) = at {
                    first.get_or_insert(at.as_second());
                    last = Some(at.as_second());
                } else {
                    missing_time = true;
                }
            }
            extensions = state.extensions.len();
        }
    }
    let tier = chain.last_tier().map(|tier| tier.effective);
    Row {
        number,
        reverse_check_exempt: chain
            .records
            .iter()
            .rev()
            .find_map(|row| row.tier.as_ref()?.review.as_ref())
            .is_some_and(|review| review.reverse_exemption.is_some()),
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
        stops_by_day,
        review_seconds: first
            .zip(last)
            .filter(|_| !missing_time)
            .and_then(|(a, b)| u64::try_from(b - a).ok()),
        replay: None,
        error: None,
    }
}

impl Report {
    fn push(&mut self, row: Row) {
        self.selected += 1;
        self.reverse_check_exemptions += usize::from(row.reverse_check_exempt);
        let undated = row.stops - row.stops_by_day.values().sum::<usize>();
        self.undated_stops += undated;
        self.review_time_unavailable += usize::from(row.review_seconds.is_none());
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
            let buckets = if row.source == "replayed" {
                &mut self.replayed_by_tier
            } else {
                &mut self.by_tier
            };
            let bucket = buckets.entry(tier_label(tier).into()).or_default();
            bucket.prs += 1;
            bucket.review_time_unavailable += usize::from(row.review_seconds.is_none());
            bucket.rounds_unavailable += usize::from(row.repair_rounds.is_none());
            bucket.undated_stops += undated;
            if let Some(rounds) = row.repair_rounds {
                *bucket.repair_rounds.entry(rounds).or_default() += 1;
            }
            if let Some(seconds) = row.review_seconds {
                bucket.review_seconds.push(seconds);
            }
            for (day, count) in &row.stops_by_day {
                *bucket.stops_by_day.entry(day.clone()).or_default() += count;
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
                reverse_check_exempt: false,
                tier: None,
                repair_rounds: None,
                stops: 0,
                stops_by_day: BTreeMap::new(),
                review_seconds: None,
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
    let mut row = ledger_row(number, &ledger);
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
    println!(
        "Unavailable review times {}  undated stops {}",
        report.review_time_unavailable, report.undated_stops
    );
    println!(
        "Reverse check exemptions {}",
        report.reverse_check_exemptions
    );
    for (source, buckets) in [
        ("recorded", &report.by_tier),
        ("replayed", &report.replayed_by_tier),
    ] {
        for (tier, d) in buckets {
            println!(
                "{source} {tier}: {} PRs, {} stops on {} PRs, repair rounds {:?}, review seconds {:?}, stops by UTC day {:?}",
                d.prs, d.stops, d.prs_with_stops, d.repair_rounds, d.review_seconds, d.stops_by_day
            );
            println!(
                "unavailable rounds={} times={} undated stops={}",
                d.rounds_unavailable, d.review_time_unavailable, d.undated_stops
            );
        }
    }
    for row in &report.rows {
        println!(
            "#{} {} {} rounds={} stops={} review_seconds={} {}",
            row.number,
            row.source,
            row.tier.map(tier_label).unwrap_or("unknown"),
            row.repair_rounds
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into()),
            row.stops,
            row.review_seconds
                .map(|n| n.to_string())
                .unwrap_or_else(|| "unknown".into()),
            row.error.unwrap_or("")
        );
    }
}
