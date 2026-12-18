use std::sync::Arc;

use crate::{
    script::{
        entry_baseline::ScriptEntryBaseline,
        replay::ReplayJournal,
        story::{ScriptBootstrap, StoryProgram},
    },
    storage::UserSettings,
    vfs::VfsResource,
};

mod candidate;
mod divergence;
mod history;
mod presentation;

use candidate::{CandidateRun, ReplayCandidate};
pub(crate) use candidate::PreparedRecovery;
pub(crate) use divergence::{DivergenceReason, RecoveryMode, RecoveryOutcome, ReplayOrigin};
pub(crate) use history::{PreparedHistory, SavedHistorySource};
pub(crate) use presentation::RecoveredPresentation;

/// Orchestrates replay recovery:
/// 1. Rejects saves requiring an exact actor-exit checkpoint in both `Strict` and `Soft` modes.
/// 2. If a valid `ScriptEntryBaseline` is present, attempts local replay via
///    `ReplayCandidate::from_entry` (with widening retries).
/// 3. If no valid baseline exists or local entry import fails, falls back to
///    full replay via `ReplayCandidate::from_session`.
/// 4. On dirty/unsafe divergence in `Soft` mode, deterministically rewinds a
///    fresh candidate from the same origin up to `last_safe_boundary`, or
///    restarts cleanly at the entry baseline if no safe boundary was reached
///    (failing cleanly if the entry itself would reproduce a fatal error).
pub(crate) fn prepare(
    vfs: &VfsResource,
    bootstrap: ScriptBootstrap,
    settings: &UserSettings,
    program: Option<StoryProgram>,
    saved_history: SavedHistorySource<'_>,
    mode: RecoveryMode,
) -> Result<PreparedRecovery, String> {
    if bootstrap.requires_exit_checkpoint {
        return Err(
            "the journal has no elapsed time for the saved actor exit; a matching VM checkpoint is required"
                .into(),
        );
    }
    let journal = bootstrap
        .replay
        .as_ref()
        .ok_or("save has no replay journal")?;

    // Prefer local replay from the script-entry baseline when available and
    // schema-compatible. If local baseline validation or import fails, fall
    // back cleanly to full session replay.
    let mut local_import_error: Option<String> = None;
    if let Some(baseline) = bootstrap.entry_baseline.as_ref() {
        match ReplayCandidate::from_entry(
            vfs,
            baseline,
            journal,
            settings,
            saved_history_clone_ref(&saved_history),
            program.as_ref(),
        ) {
            Ok(candidate) => {
                return run_candidate_with_fallback(
                    vfs,
                    Some(baseline),
                    &bootstrap,
                    journal,
                    settings,
                    program.as_ref(),
                    saved_history,
                    mode,
                    candidate,
                );
            }
            Err(error) => {
                local_import_error = Some(error);
            }
        }
    }

    let candidate = ReplayCandidate::from_session(
        vfs,
        journal,
        settings,
        program.as_ref(),
        &bootstrap.ui_registry,
    )
    .map_err(|session_error| match local_import_error {
        Some(local_error) => format!(
            "local entry recovery unavailable ({local_error}); full replay failed: {session_error}"
        ),
        None => session_error,
    })?;

    run_candidate_with_fallback(
        vfs,
        None,
        &bootstrap,
        journal,
        settings,
        program.as_ref(),
        saved_history,
        mode,
        candidate,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_candidate_with_fallback(
    vfs: &VfsResource,
    baseline: Option<&Arc<ScriptEntryBaseline>>,
    bootstrap: &ScriptBootstrap,
    journal: &ReplayJournal,
    settings: &UserSettings,
    program: Option<&StoryProgram>,
    saved_history: SavedHistorySource<'_>,
    mode: RecoveryMode,
    candidate: ReplayCandidate,
) -> Result<PreparedRecovery, String> {
    let origin = candidate.origin;
    match candidate.run(vfs, journal, settings, mode, None)? {
        CandidateRun::Ready(recovery) => Ok(recovery),
        CandidateRun::Rewind { target, reason } => {
            debug_assert_eq!(mode, RecoveryMode::Soft);
            // Bounded deterministic rewind attempt to the last verified safe
            // boundary from a fresh candidate at the same origin.
            if let Some(safe) = target {
                let fresh = rebuild_candidate(
                    vfs,
                    baseline,
                    bootstrap,
                    journal,
                    settings,
                    program,
                    saved_history_clone_ref(&saved_history),
                )?;
                if let Ok(CandidateRun::Ready(recovery)) =
                    fresh.run(vfs, journal, settings, mode, Some((&safe, reason.clone())))
                {
                    return Ok(recovery);
                }
            }

            // No usable safe boundary was reached (or rewind could not
            // reproduce it). Refuse entry restart if the entry itself failed
            // fatally before any interaction.
            if reason.is_fatal_at_entry() {
                return Err(format!(
                    "cannot recover from {origin} because entry fails before a safe interaction: {reason}"
                ));
            }
            let pristine = rebuild_candidate(
                vfs,
                baseline,
                bootstrap,
                journal,
                settings,
                program,
                saved_history,
            )?;
            pristine.finalize_entry_restart(journal, reason)
        }
    }
}

fn rebuild_candidate(
    vfs: &VfsResource,
    baseline: Option<&Arc<ScriptEntryBaseline>>,
    bootstrap: &ScriptBootstrap,
    journal: &ReplayJournal,
    settings: &UserSettings,
    program: Option<&StoryProgram>,
    saved_history: SavedHistorySource<'_>,
) -> Result<ReplayCandidate, String> {
    match baseline {
        Some(baseline) => ReplayCandidate::from_entry(
            vfs,
            baseline,
            journal,
            settings,
            saved_history,
            program,
        ),
        None => ReplayCandidate::from_session(
            vfs,
            journal,
            settings,
            program,
            &bootstrap.ui_registry,
        ),
    }
}

fn saved_history_clone_ref<'a>(source: &SavedHistorySource<'a>) -> SavedHistorySource<'a> {
    SavedHistorySource {
        entries: source.entries,
        records: source.records,
        seek_points: source.seek_points,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod recovery_tests;
