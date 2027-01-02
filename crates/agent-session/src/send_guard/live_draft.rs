//! Exact one-line edits. The caller holds the session record lock throughout.
use super::{Admission, clear::Progress, composer, observation, send_submit};
use crate::CliError;

pub(crate) struct DraftEdit {
    pub(crate) cleared: bool,
    pub(crate) composer_empty: Option<bool>,
}

#[derive(Debug)]
pub(crate) struct DraftRefusal {
    error: CliError,
    pub(crate) composer_empty: Option<bool>,
}

impl DraftRefusal {
    pub(crate) fn code(&self) -> &str {
        self.error.code()
    }
}

fn unavailable() -> CliError {
    CliError::runtime(
        "composer-unobservable",
        "cannot verify one exact composer line",
        None,
    )
}

fn changed() -> CliError {
    CliError::runtime("draft-changed", "the live draft changed", None)
}

impl Admission<'_> {
    /// Read logical text without observing or repairing a stale draft.
    pub(crate) fn read_draft(&self) -> Result<String, CliError> {
        let target = format!("{}:0.0", self.record.tmux_session);
        let pane = super::capture_styled(self.tmux_bin, &target, self.timeout("cleanup")?)
            .ok_or_else(unavailable)?;
        self.check_fork(&pane, "cleanup")?;
        let input = send_submit::exact_composer_observation(&self.record.agent, &pane)
            .map_err(|_| unavailable())?;
        composer::draft_text(
            &self.record.agent,
            &input,
            self.tmux_bin,
            &target,
            self.timeout("cleanup")?,
        )
        .map(str::to_owned)
        .ok_or_else(unavailable)
    }

    /// Saved drafts already own their admission. A client edit supplies a
    /// fresh pane and permission check for every key batch. Only errors before
    /// the first possible effect can be reported as definite refusals.
    pub(crate) fn clear_live_draft(
        &self,
        text: &str,
        guard: Option<&dyn Fn() -> Result<(), CliError>>,
    ) -> Result<DraftEdit, DraftRefusal> {
        let progress = Progress {
            guard,
            ..Default::default()
        };
        let mut sent = false;
        let observed = self.clear(text, false, true, &mut sent, &progress);
        if let Some(error) = progress.refusal.take() {
            return Err(error);
        }
        let empty = observed.as_ref().map(|(input, _)| input.is_empty());
        let verified = observed.is_some_and(|(_, restored)| restored) && empty == Some(true);
        if guard.is_some() && !progress.moved.get() && !verified {
            return Err(DraftRefusal {
                error: if empty.is_some() {
                    changed()
                } else {
                    unavailable()
                },
                composer_empty: empty,
            });
        }
        Ok(DraftEdit {
            cleared: verified && (guard.is_none() || !progress.moved.get() || sent),
            composer_empty: empty,
        })
    }

    pub(super) fn before_edit_key(
        &self,
        progress: &Progress<'_>,
        text: &str,
        end: Option<(usize, usize)>,
    ) -> Result<(), CliError> {
        let Some(guard) = progress.guard else {
            return Ok(());
        };
        let mut composer_empty = None;
        let mut check = || {
            guard()?;
            self.check_preserving_draft("cleanup")?;
            if !progress.moved.get() {
                let current = self.read_draft()?;
                if current != text {
                    composer_empty = Some(current.is_empty());
                    return Err(changed());
                }
            }
            if let Some(endpoint) = end {
                // Re-prove the endpoint inside the response watch. A redraw
                // or a cursor move during the watch invalidates deletion.
                let target = format!("{}:0.0", self.record.tmux_session);
                let (pane, cursor) =
                    observation::pane_and_cursor(self.tmux_bin, &target, self.timeout("cleanup")?)
                        .ok_or_else(unavailable)?;
                self.check_fork(&pane, "cleanup")?;
                let input = send_submit::exact_composer_input(&self.record.agent, &pane)
                    .ok_or_else(unavailable)?;
                if self.record.agent == "claude"
                    && send_submit::claude_edit_row(&pane).as_ref() != progress.claude_row.get()
                {
                    return Err(changed());
                }
                if cursor != endpoint
                    || composer::draft_text(
                        &self.record.agent,
                        &input,
                        self.tmux_bin,
                        &target,
                        self.timeout("cleanup")?,
                    ) != Some(text)
                {
                    return Err(changed());
                }
            }
            Ok(())
        };
        if let Err(error) = check() {
            if !progress.moved.get() {
                progress.refusal.replace(Some(DraftRefusal {
                    error,
                    composer_empty,
                }));
            }
            return Err(unavailable());
        }
        Ok(())
    }
}
