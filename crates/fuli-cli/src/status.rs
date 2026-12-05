//! `fuli status`: whether the background service runs and how it is doing, then one line per
//! client saying whether it is installed and what FULI can do with it.

use std::collections::HashSet;
use std::io::Write;

use fuli_clients::{Capabilities, registry};
use fuli_ipc::{IpcResponse, MemorySnapshot, UiLifecycleState};
use serde_json::{Value, json};

use crate::context::Context;
use crate::daemon_ctl;
use crate::strings::Strings;

/// What the service said about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceState {
    pub version: String,
    pub pid: u32,
    pub memory: MemorySnapshot,
    pub uptime_secs: u64,
    pub db_path: String,
    pub window: UiLifecycleState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClientRow {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// `None` when the service is not running.
    pub service: Option<ServiceState>,
    pub clients: Vec<ClientRow>,
}

pub fn run(ctx: &Context, json: bool, out: &mut dyn Write) -> i32 {
    let report = gather(ctx);
    let text = if json {
        serde_json::to_string_pretty(&to_json(&report)).unwrap_or_default() + "\n"
    } else {
        render(&Strings::new(ctx.lang), &report)
    };
    let _ = out.write_all(text.as_bytes());
    0
}

fn gather(ctx: &Context) -> Report {
    let installed: HashSet<&str> = registry::installed().iter().map(|c| c.info().id).collect();
    let clients = registry::capability_table()
        .into_iter()
        .map(|(id, name, capabilities)| ClientRow {
            id,
            name,
            installed: installed.contains(id),
            capabilities,
        })
        .collect();
    Report {
        service: service_state(ctx),
        clients,
    }
}

fn service_state(ctx: &Context) -> Option<ServiceState> {
    match daemon_ctl::ping(ctx) {
        Ok(IpcResponse::Pong {
            version,
            pid,
            memory,
            ui_state,
            uptime_secs,
            db_path,
            ..
        }) => Some(ServiceState {
            version,
            pid,
            memory,
            uptime_secs,
            db_path,
            window: ui_state,
        }),
        _ => None,
    }
}

/// hooks, MCP, waking, one-shot — in that order.
fn supports(c: &Capabilities) -> [bool; 4] {
    [
        c.hook_prompt || c.hook_stop,
        c.mcp,
        c.streaming,
        c.one_shot_json,
    ]
}

pub fn render(strings: &Strings, report: &Report) -> String {
    let mut text = String::new();
    match &report.service {
        None => text += &format!("{}\n", strings.not_running()),
        Some(s) => {
            text += &format!("{}\n", strings.status_running());
            let values = [
                s.version.clone(),
                s.pid.to_string(),
                format!("{:.1} MiB", s.memory.private_mib()),
                strings.duration(s.uptime_secs),
                s.db_path.clone(),
                strings.window_state(s.window),
            ];
            for (label, value) in strings.status_labels().iter().zip(values) {
                text += &format!("  {:<12}{value}\n", label);
            }
        }
    }
    text += &format!("{}\n", strings.clients_header());
    let names = strings.capability_names();
    let name_width = report
        .clients
        .iter()
        .map(|c| c.name.len())
        .max()
        .unwrap_or(0);
    for row in &report.clients {
        let can: Vec<&str> = supports(&row.capabilities)
            .iter()
            .zip(&names)
            .filter(|(yes, _)| **yes)
            .map(|(_, name)| name.as_str())
            .collect();
        let can = if can.is_empty() {
            strings.nothing_yet()
        } else {
            can.join(strings.list_separator())
        };
        text += &format!(
            "  {:<name_width$}  {:<14}{can}\n",
            row.name,
            strings.installed(row.installed)
        );
    }
    text
}

pub fn to_json(report: &Report) -> Value {
    let service = report.service.as_ref().map(|s| {
        json!({
            "version": s.version,
            "pid": s.pid,
            "private_mib": (s.memory.private_mib() * 10.0).round() / 10.0,
            "uptime_secs": s.uptime_secs,
            "db_path": s.db_path,
            "window": s.window,
        })
    });
    let clients: Vec<Value> = report
        .clients
        .iter()
        .map(|c| {
            let [hooks, mcp, waking, one_shot] = supports(&c.capabilities);
            json!({
                "id": c.id,
                "name": c.name,
                "installed": c.installed,
                "hooks": hooks,
                "mcp": mcp,
                "waking": waking,
                "one_shot": one_shot,
            })
        })
        .collect();
    json!({ "running": service.is_some(), "service": service, "clients": clients })
}

#[cfg(test)]
mod tests {
    use std::thread;

    use fuli_ipc::{
        IpcRequest, ListenerExt, bind_listener, cleanup_endpoint, read_frame, write_frame,
    };

    use super::*;
    use crate::context::testing::{TempDir, context};
    use fuli_domain::lang::Lang;

    fn rows() -> Vec<ClientRow> {
        vec![
            ClientRow {
                id: "codex",
                name: "Codex",
                installed: true,
                capabilities: Capabilities {
                    hook_prompt: true,
                    mcp: true,
                    streaming: true,
                    one_shot_json: true,
                    ..Default::default()
                },
            },
            ClientRow {
                id: "dsh",
                name: "DSH",
                installed: false,
                capabilities: Capabilities::default(),
            },
        ]
    }

    #[test]
    fn a_stopped_service_is_said_plainly_and_clients_are_still_listed() {
        let report = Report {
            service: None,
            clients: rows(),
        };
        let text = render(&Strings::new(Lang::En), &report);
        assert!(
            text.starts_with("FULI's background service is not running."),
            "{text}"
        );
        assert!(
            text.contains("Codex  installed     hooks, MCP, waking, one-shot\n"),
            "{text}"
        );
        assert!(
            text.contains("DSH    not installed nothing yet\n"),
            "{text}"
        );
        let zh = render(&Strings::new(Lang::Zh), &report);
        assert!(zh.contains("钩子、MCP、唤醒、一次性调用"), "{zh}");
        let v = to_json(&report);
        assert_eq!(v["running"], false);
        assert_eq!(v["clients"][0]["waking"], true);
        assert_eq!(v["clients"][1]["installed"], false);
    }

    #[test]
    fn a_running_service_reports_itself() {
        let data = TempDir::new("status");
        let ctx = context("status", data.path());
        let listener = bind_listener(&ctx.ipc_name).expect("bind");
        let endpoint = ctx.ipc_name.clone();
        let server = thread::spawn(move || {
            let mut stream = listener.incoming().next().unwrap().expect("accept");
            let req: IpcRequest = read_frame(&mut stream).expect("read");
            assert_eq!(req, IpcRequest::Ping);
            write_frame(
                &mut stream,
                &IpcResponse::Pong {
                    version: "9.9.9".into(),
                    pid: 4242,
                    memory: MemorySnapshot {
                        working_set_bytes: 30 << 20,
                        private_bytes: 12 << 20,
                    },
                    ui_pid: None,
                    ui_state: UiLifecycleState::Stopped,
                    uptime_secs: 7300,
                    db_path: "/data/fuli-next.db".into(),
                },
            )
            .expect("write");
            cleanup_endpoint(&endpoint);
        });
        let report = Report {
            service: service_state(&ctx),
            clients: Vec::new(),
        };
        server.join().unwrap();
        let text = render(&Strings::new(Lang::En), &report);
        for expected in [
            "FULI is running.",
            "Version     9.9.9",
            "Process     4242",
            "Memory      12.0 MiB",
            "Running for 2 h 1 min",
            "Database    /data/fuli-next.db",
            "Window      closed",
        ] {
            assert!(text.contains(expected), "{expected} in {text}");
        }
        assert_eq!(to_json(&report)["service"]["private_mib"], 12.0);
    }
}
