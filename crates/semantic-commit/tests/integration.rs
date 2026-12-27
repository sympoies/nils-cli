// Consolidated integration test target.
// Each former `tests/*.rs` is declared as a submodule here so the crate
// links one integration test binary instead of many. This keeps the
// dev-loop link phase O(crates) instead of O(test-files).

#[path = "integration/commit.rs"]
mod commit;
#[path = "integration/common.rs"]
pub mod common;
#[path = "integration/completion_outside_repo.rs"]
mod completion_outside_repo;
#[path = "integration/default_branch.rs"]
mod default_branch;
#[path = "integration/default_branch_contract.rs"]
mod default_branch_contract;
#[path = "integration/exit_codes.rs"]
mod exit_codes;
#[path = "integration/rebase_fixture.rs"]
mod identity_fixture;
#[path = "integration/rebase.rs"]
mod rebase;
#[path = "integration/rebase_policy.rs"]
mod rebase_policy;
#[path = "integration/staged_context.rs"]
mod staged_context;
#[path = "integration/target_parity.rs"]
mod target_parity;
