use std::thread;
use std::time::Duration;

use calloop::channel::Sender;
use niri_ipc::socket::Socket;
use niri_ipc::{Action, Event, Request, Response, Workspace, WorkspaceReferenceArg};

/// Workspaces state mirrored from niri's IPC event stream.
#[derive(Debug, Default)]
pub struct NiriState {
    pub workspaces: Vec<Workspace>,
}

impl NiriState {
    /// Apply an event. Returns true when something the bar displays changed.
    pub fn on_event(&mut self, event: Event) -> bool {
        match event {
            Event::WorkspacesChanged { workspaces } => {
                self.workspaces = workspaces;
                true
            }
            Event::WorkspaceActivated { id, focused } => {
                let output = self
                    .workspaces
                    .iter()
                    .find(|w| w.id == id)
                    .and_then(|w| w.output.clone());
                if focused {
                    for ws in &mut self.workspaces {
                        ws.is_focused = ws.id == id;
                    }
                }
                for ws in &mut self.workspaces {
                    if ws.output == output {
                        ws.is_active = ws.id == id;
                    }
                }
                true
            }
            Event::WorkspaceUrgencyChanged { id, urgent } => {
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == id) {
                    ws.is_urgent = urgent;
                }
                true
            }
            Event::WorkspaceActiveWindowChanged {
                workspace_id,
                active_window_id,
            } => {
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
                    ws.active_window_id = active_window_id;
                }
                false
            }
            _ => false,
        }
    }

    /// Workspaces on the given output, sorted by index.
    pub fn workspaces_on(&self, output: &str) -> Vec<&Workspace> {
        let mut list: Vec<&Workspace> = self
            .workspaces
            .iter()
            .filter(|w| w.output.as_deref() == Some(output))
            .collect();
        list.sort_by_key(|w| w.idx);
        list
    }
}

/// Background thread that subscribes to niri's event stream and forwards
/// events to the UI thread. Reconnects automatically if niri restarts.
pub fn spawn_event_thread(tx: Sender<Event>) {
    let _ = thread::Builder::new()
        .name("niri-events".into())
        .spawn(move || {
            loop {
                if let Ok(mut socket) = Socket::connect() {
                    if matches!(socket.send(Request::EventStream), Ok(Ok(Response::Handled))) {
                        let mut read_event = socket.read_events();
                        loop {
                            match read_event() {
                                Ok(event) => {
                                    if tx.send(event).is_err() {
                                        return;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    }
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
}

/// Send a one-shot action to niri over a fresh connection.
pub fn send_action(action: Action) -> bool {
    let result = Socket::connect().and_then(|mut s| s.send(Request::Action(action)));
    match result {
        Ok(Ok(_)) => true,
        Ok(Err(msg)) => {
            eprintln!("happy-shell: niri rejected action: {msg}");
            false
        }
        Err(err) => {
            eprintln!("happy-shell: niri action failed: {err}");
            false
        }
    }
}

/// Name of the output that currently has focus (used to place popups).
pub fn focused_output_name() -> Option<String> {
    let mut socket = Socket::connect().ok()?;
    match socket.send(Request::FocusedOutput) {
        Ok(Ok(Response::FocusedOutput(Some(output)))) => Some(output.name),
        _ => None,
    }
}

pub fn focus_workspace(id: u64) {
    send_action(Action::FocusWorkspace {
        reference: WorkspaceReferenceArg::Id(id),
        skip_animation: false,
    });
}

/// Human-readable label for a workspace: its name or its index.
pub fn workspace_label(ws: &Workspace) -> String {
    ws.name.clone().unwrap_or_else(|| ws.idx.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: u64, idx: u8, output: &str, focused: bool) -> Workspace {
        Workspace {
            id,
            idx,
            name: None,
            output: Some(output.to_string()),
            is_urgent: false,
            is_active: focused,
            is_focused: focused,
            active_window_id: None,
        }
    }

    #[test]
    fn lists_workspaces_per_output_sorted_by_idx() {
        let mut state = NiriState {
            workspaces: vec![
                ws(2, 1, "HDMI-A-2", false),
                ws(4, 2, "eDP-1", false),
                ws(1, 1, "eDP-1", true),
                ws(3, 2, "HDMI-A-2", false),
            ],
        };
        let on_edp: Vec<u64> = state.workspaces_on("eDP-1").iter().map(|w| w.id).collect();
        assert_eq!(on_edp, vec![1, 4]);
        let on_hdmi: Vec<u64> = state
            .workspaces_on("HDMI-A-2")
            .iter()
            .map(|w| w.id)
            .collect();
        assert_eq!(on_hdmi, vec![2, 3]);
        assert!(state.workspaces_on("DP-1").is_empty());

        // Activating another workspace on the same output updates focus.
        state.on_event(Event::WorkspaceActivated {
            id: 4,
            focused: true,
        });
        let on_edp: Vec<u64> = state.workspaces_on("eDP-1").iter().map(|w| w.id).collect();
        assert_eq!(on_edp, vec![1, 4]);
        assert!(
            state
                .workspaces
                .iter()
                .find(|w| w.id == 4)
                .unwrap()
                .is_focused
        );
        assert!(
            !state
                .workspaces
                .iter()
                .find(|w| w.id == 1)
                .unwrap()
                .is_focused
        );
        assert!(
            !state
                .workspaces
                .iter()
                .find(|w| w.id == 1)
                .unwrap()
                .is_active
        );
    }
}
