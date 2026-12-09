//! `fuli status`: whether the background service runs and how it is doing, then one line per
//! client saying whether it is installed, whether FULI is connected to it right now, and what
//! FULI can do with it.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use fuli_clients::setup_plan::HooksState;
use fuli_clients::{Capabilities, Client, registry};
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

/// Whether FULI is set up in a client, read from the client's own files right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    /// Everything `fuli setup` would write is already there.
    Connected,
    /// Something of FULI's is there, but `fuli setup` would still change it.
    Outdated,
    NotConnected,
    /// FULI has no setup for this client, or its files could not be read.
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClientRow {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    pub connection: Connection,
    pub capabilities: Capabilities,
    /// Whether FULI's hooks run there now: a client can need more than FULI's files.
    pub hooks: HooksState,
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
    let home = fuli_clients::process::home_dir();
    let bin = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let clients = registry::capability_table()
        .into_iter()
        .map(|(id, name, capabilities)| ClientRow {
            id,
            name,
            installed: installed.contains(id),
            connection: registry::get(id)
                .map_or(Connection::Unknown, |c| connection(c, &home, &bin)),
            capabilities,
            hooks: registry::get(id)
                .and_then(|c| c.setup())
                .map_or(HooksState::WITH_THE_CONNECTION, |s| s.hooks_state(&home)),
        })
        .collect();
    Report {
        service: service_state(ctx),
        clients,
    }
}

/// Asks the client's own setup what it would still change. Nothing is written.
pub fn connection(client: &dyn Client, home: &Path, fuli_bin: &str) -> Connection {
    let Some(setup) = client.setup() else {
        return Connection::Unknown;
    };
    match setup.install_plan(home, fuli_bin) {
        // The client has nowhere to put FULI yet (DSH before its first start).
        Ok(plan) if plan.waiting_for().is_some() => Connection::NotConnected,
        Ok(plan) if plan.is_noop() => Connection::Connected,
        Ok(_) => match setup.uninstall_plan(home) {
            Ok(plan) if plan.is_noop() => Connection::NotConnected,
            Ok(_) => Connection::Outdated,
            Err(_) => Connection::Unknown,
        },
        Err(_) => Connection::Unknown,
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

/// hooks, MCP, waking, one-shot — in that order. Hooks count only when they run there now.
fn supports(row: &ClientRow) -> [bool; 4] {
    let c = &row.capabilities;
    [
        (c.hook_prompt || c.hook_stop) && row.hooks.running,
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
        let can: Vec<&str> = supports(row)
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
            "  {:<name_width$}  {:<14}{:<18}{can}\n",
            row.name,
            strings.installed(row.installed),
            strings.connection(row.connection)
        );
        if let Some(note) = row.hooks.note {
            text += &format!("  {:<name_width$}  {}\n", "", strings.setup_note(note));
        }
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
            let [hooks, mcp, waking, one_shot] = supports(c);
            json!({
                "id": c.id,
                "name": c.name,
                "installed": c.installed,
                "connection": match c.connection {
                    Connection::Connected => "connected",
                    Connection::Outdated => "outdated",
                    Connection::NotConnected => "not_connected",
                    Connection::Unknown => "unknown",
                },
                "hooks": hooks,
                "mcp": mcp,
                "waking": waking,
                "one_shot": one_shot,
                "note": c.hooks.note,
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
                connection: Connection::Connected,
                capabilities: Capabilities {
                    hook_prompt: true,
                    mcp: true,
                    streaming: true,
                    one_shot_json: true,
                    ..Default::default()
                },
                hooks: HooksState::WITH_THE_CONNECTION,
            },
            ClientRow {
                id: "dsh",
                name: "DSH",
                installed: false,
                connection: Connection::Unknown,
                capabilities: Capabilities::default(),
                hooks: HooksState::WITH_THE_CONNECTION,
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
            text.contains("Codex  installed     connected         hooks, MCP, waking, one-shot\n"),
            "{text}"
        );
        assert!(
            text.contains("DSH    not installed -                 nothing yet\n"),
            "{text}"
        );
        let zh = render(&Strings::new(Lang::Zh), &report);
        assert!(zh.contains("钩子、MCP、唤醒、一次性调用"), "{zh}");
        let v = to_json(&report);
        assert_eq!(v["running"], false);
        assert_eq!(v["clients"][0]["waking"], true);
        assert_eq!(v["clients"][1]["installed"], false);
        assert_eq!(v["clients"][0]["connection"], "connected");
    }

    #[test]
    fn connection_is_read_from_the_clients_own_files() {
        let home = TempDir::new("status-conn");
        let pi = registry::get("pi").unwrap();
        assert_eq!(
            connection(pi, home.path(), "/opt/fuli"),
            Connection::NotConnected
        );
        let plan = pi
            .setup()
            .unwrap()
            .install_plan(home.path(), "/opt/fuli")
            .unwrap();
        for file in &plan.files {
            std::fs::create_dir_all(file.path.parent().unwrap()).unwrap();
            std::fs::write(&file.path, file.after.as_deref().unwrap()).unwrap();
        }
        assert_eq!(
            connection(pi, home.path(), "/opt/fuli"),
            Connection::Connected
        );
        // Another FULI program path: what is there no longer matches.
        assert_eq!(
            connection(pi, home.path(), "/other/fuli"),
            Connection::Outdated
        );
        let kiro = registry::get("kiro").unwrap();
        assert_eq!(
            connection(kiro, home.path(), "/opt/fuli"),
            Connection::Unknown
        );
    }

    #[test]
    fn a_dsh_with_no_profile_yet_is_not_connected() {
        let home = TempDir::new("status-dsh");
        let dsh = registry::get("dsh").unwrap();
        assert_eq!(
            connection(dsh, home.path(), "/opt/fuli"),
            Connection::NotConnected
        );
    }

    #[test]
    fn dsh_lists_its_hooks_and_is_connected_once_its_hooks_are_written() {
        let info = registry::get("dsh").unwrap().info();
        let report = Report {
            service: None,
            clients: vec![ClientRow {
                id: info.id,
                name: info.name,
                installed: true,
                connection: Connection::Connected,
                capabilities: info.capabilities,
                hooks: HooksState::WITH_THE_CONNECTION,
            }],
        };
        let text = render(&Strings::new(Lang::En), &report);
        assert!(
            text.contains("  DSH  installed     connected         hooks, MCP, waking\n"),
            "{text}"
        );
        assert_eq!(to_json(&report)["clients"][0]["hooks"], true);

        // A profile with DeepSeek's hook bridge: connected only with the hooks file written.
        let home = TempDir::new("status-dsh-hooks");
        let profile = home.path().join(".dsh").join("profiles").join("web");
        let bridge = profile.join("node_modules/@deepseek-ai/dsh-hooks-claude-code");
        std::fs::create_dir_all(&bridge).unwrap();
        std::fs::write(bridge.join("package.json"), "{}").unwrap();
        std::fs::write(profile.join("cordis.patch.yml"), "").unwrap();
        let dsh = registry::get("dsh").unwrap();
        let plan = dsh
            .setup()
            .unwrap()
            .install_plan(home.path(), "/opt/fuli")
            .unwrap();
        assert_eq!(plan.files.len(), 2, "the hooks file and the profile");
        assert_eq!(
            connection(dsh, home.path(), "/opt/fuli"),
            Connection::NotConnected
        );
        for file in &plan.files {
            std::fs::write(&file.path, file.after.as_deref().unwrap()).unwrap();
        }
        assert_eq!(
            connection(dsh, home.path(), "/opt/fuli"),
            Connection::Connected
        );
        assert!(dsh.setup().unwrap().hooks_state(home.path()).running);
        std::fs::remove_file(fuli_clients::dsh::hooks_file::path(home.path())).unwrap();
        assert_eq!(
            connection(dsh, home.path(), "/opt/fuli"),
            Connection::Outdated
        );
        assert!(!dsh.setup().unwrap().hooks_state(home.path()).running);
    }

    #[test]
    fn a_dsh_with_no_hook_bridge_anywhere_records_no_turns_and_says_why() {
        let home = TempDir::new("status-dsh-no-bridge");
        let profile = home.path().join(".dsh").join("profiles").join("web");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("cordis.patch.yml"), "- id: a\n").unwrap();
        let dsh = registry::get("dsh").unwrap();
        let setup = dsh.setup().unwrap();
        for file in &setup.install_plan(home.path(), "/opt/fuli").unwrap().files {
            std::fs::write(&file.path, file.after.as_deref().unwrap()).unwrap();
        }
        assert_eq!(
            connection(dsh, home.path(), "/opt/fuli"),
            Connection::Connected,
            "FULI's tools are in"
        );
        let info = dsh.info();
        let report = Report {
            service: None,
            clients: vec![ClientRow {
                id: info.id,
                name: info.name,
                installed: true,
                connection: Connection::Connected,
                capabilities: info.capabilities,
                hooks: setup.hooks_state(home.path()),
            }],
        };
        let text = render(&Strings::new(Lang::En), &report);
        assert!(
            text.contains("  DSH  installed     connected         MCP, waking\n"),
            "{text}"
        );
        assert!(
            text.contains("       Some DSH profiles lack DeepSeek's hook bridge"),
            "{text}"
        );
        let v = to_json(&report);
        assert_eq!(v["clients"][0]["hooks"], false);
        assert_eq!(v["clients"][0]["note"], "dsh_hook_bridge_missing");
        // Every other client's hooks run whenever FULI's files are in place.
        let codex = registry::get("codex").unwrap().setup().unwrap();
        assert_eq!(
            codex.hooks_state(home.path()),
            HooksState::WITH_THE_CONNECTION
        );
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
