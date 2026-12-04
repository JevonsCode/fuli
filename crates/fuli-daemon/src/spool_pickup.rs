//! Takes in the hook events that were written to disk while the service was not running.

use fuli_domain::paths;
use fuli_ipc::{IpcRequest, spool};

use crate::app::App;

/// Handles every waiting event, oldest first, and returns how many were taken in.
/// An event handled twice is harmless: its id was seen.
pub fn drain(app: &App) -> usize {
    let dir = paths::spool_dir(app.data_dir());
    let Ok(waiting) = spool::pending(&dir) else {
        return 0;
    };
    let mut taken = 0;
    for event in waiting {
        // Only hook events are ever spooled; anything else in the folder is not replayed.
        if matches!(event.request, IpcRequest::Hook { .. }) {
            app.handle(event.request.clone());
            taken += 1;
        }
        let _ = spool::remove(&event);
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::test_event;
    use fuli_clients::HookEventKind;
    use fuli_ipc::TraceCtx;

    #[test]
    fn waiting_events_are_recorded_once_and_the_folder_is_emptied() {
        let data_dir = std::env::temp_dir().join(format!(
            "fuli-daemon-test-spool-{}-{}",
            std::process::id(),
            fuli_domain::new_id()
        ));
        let app = App::in_memory(&data_dir).unwrap();
        let dir = paths::spool_dir(&data_dir);
        let hook = |id: &str, kind, text: &str| IpcRequest::Hook {
            event_id: id.into(),
            event: test_event("codex", kind, "s1", "/w", text),
            trace: TraceCtx::default(),
            received_at: "2026-12-05T08:00:00Z".into(),
        };
        spool::write_event(
            &dir,
            &hook("ev-1", HookEventKind::PromptSubmit, "first question"),
        )
        .unwrap();
        spool::write_event(&dir, &hook("ev-2", HookEventKind::Stop, "first answer")).unwrap();
        // The same prompt spooled twice (the command retried).
        spool::write_event(
            &dir,
            &hook("ev-1", HookEventKind::PromptSubmit, "first question"),
        )
        .unwrap();
        spool::write_event(&dir, &IpcRequest::Shutdown).unwrap();

        assert_eq!(drain(&app), 3);
        assert!(spool::pending(&dir).unwrap().is_empty());
        assert_eq!(drain(&app), 0);
        let turns = app.store().episodes_of_session("codex", "s1", 10).unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].reply, "first answer");
        assert!(
            !app.is_shutting_down(),
            "a spooled shutdown is not replayed"
        );
        std::fs::remove_dir_all(&data_dir).unwrap();
    }
}
