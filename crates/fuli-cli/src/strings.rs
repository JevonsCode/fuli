//! Every word a person reads from the `fuli` command, in Chinese and English. Plain words:
//! no internal names, no enum names. The product is always written `FULI`.

use std::path::Path;

use fuli_clients::ClientError;
use fuli_clients::setup_plan::SetupNote;
use fuli_ipc::UiLifecycleState;

use crate::args::ArgError;
use fuli_domain::lang::Lang;

#[derive(Debug, Clone, Copy)]
pub struct Strings {
    lang: Lang,
}

const HELP_EN: &str = "\
FULI keeps memory for the AI clients you work with.

Usage: fuli <command> [options]

Commands:
  status [--json]        Show whether FULI is running and which clients it works with
  start                  Start FULI's background service
  stop                   Stop FULI's background service
  open [page]            Open the FULI window
  setup                  Show what connecting FULI to your clients would change
      --client <id> | --all            Which clients (default: every one installed here)
      --apply | --undo | --uninstall   Make the change, take back the last one, or remove FULI
      --home <folder>                  Use another home folder
      --json                           Print the result as JSON
  call <tool> [json]     Call one FULI tool and print its answer
      --client <id>  --session <id>
  version                Show the version
  help                   Show this help

Run by your clients (fuli setup puts these in place):
  hook --client <id> --event <event>
  mcp [--client <id>] [--session <id>]

For every command:
  --ipc-name <name>      Talk to the background service under this name
  --data-dir <folder>    Use this data folder
";

const HELP_ZH: &str = "\
FULI 为你使用的 AI 客户端记住事情。

用法：fuli <命令> [选项]

命令：
  status [--json]        看 FULI 是否在运行，以及能配合哪些客户端
  start                  启动 FULI 后台服务
  stop                   停止 FULI 后台服务
  open [页面]            打开 FULI 窗口
  setup                  查看把 FULI 接入客户端会改动什么
      --client <名字> | --all          选哪些客户端（默认：本机装了的全部）
      --apply | --undo | --uninstall   执行改动、撤回上一次改动，或移除 FULI
      --home <文件夹>                  使用另一个用户文件夹
      --json                           以 JSON 输出结果
  call <工具> [json]     调用一个 FULI 工具并显示结果
      --client <名字>  --session <编号>
  version                显示版本
  help                   显示本帮助

由客户端自动运行（fuli setup 会配置好）：
  hook --client <名字> --event <事件>
  mcp [--client <名字>] [--session <编号>]

所有命令都可用：
  --ipc-name <名字>      连接这个名字的后台服务
  --data-dir <文件夹>    使用这个数据文件夹
";

impl Strings {
    pub fn new(lang: Lang) -> Self {
        Self { lang }
    }

    fn pick(&self, zh: &str, en: &str) -> String {
        match self.lang {
            Lang::Zh => zh.to_string(),
            Lang::En => en.to_string(),
        }
    }

    pub fn help(&self) -> String {
        self.pick(HELP_ZH, HELP_EN)
    }

    pub fn version(&self) -> String {
        format!(
            "FULI {}",
            fuli_domain::version::name(env!("CARGO_PKG_VERSION"))
        )
    }

    // Wrong command lines.

    pub fn arg_error(&self, err: &ArgError) -> String {
        let detail = match (err, self.lang) {
            (ArgError::UnknownCommand(c), Lang::Zh) => format!("没有 `{c}` 这个命令。"),
            (ArgError::UnknownCommand(c), Lang::En) => format!("There is no `{c}` command."),
            (ArgError::UnknownOption(o), Lang::Zh) => format!("不认识的选项 `{o}`。"),
            (ArgError::UnknownOption(o), Lang::En) => format!("Unknown option `{o}`."),
            (ArgError::MissingValue(o), Lang::Zh) => format!("`{o}` 后面需要一个值。"),
            (ArgError::MissingValue(o), Lang::En) => format!("`{o}` needs a value after it."),
            (ArgError::Unexpected(a), Lang::Zh) => format!("多余的内容 `{a}`。"),
            (ArgError::Unexpected(a), Lang::En) => format!("Did not expect `{a}` here."),
            (ArgError::MissingArgument(what), Lang::Zh) => format!("缺少 {what}。"),
            (ArgError::MissingArgument(what), Lang::En) => format!("Missing {what}."),
            (ArgError::Conflicting(a, b), Lang::Zh) => format!("`{a}` 和 `{b}` 只能选一个。"),
            (ArgError::Conflicting(a, b), Lang::En) => {
                format!("Use either `{a}` or `{b}`, not both.")
            }
            (ArgError::BadJson(e), Lang::Zh) => format!("工具参数不是有效的 JSON：{e}"),
            (ArgError::BadJson(e), Lang::En) => {
                format!("The tool arguments are not valid JSON: {e}")
            }
        };
        format!(
            "{detail}\n{}",
            self.pick(
                "运行 `fuli help` 查看可用命令。",
                "Run `fuli help` to see the commands."
            )
        )
    }

    pub fn unknown_client(&self, id: &str) -> String {
        match self.lang {
            Lang::Zh => format!("FULI 不认识 `{id}` 这个客户端。"),
            Lang::En => format!("FULI does not know a client called `{id}`."),
        }
    }

    pub fn unknown_tool(&self, name: &str) -> String {
        match self.lang {
            Lang::Zh => format!("FULI 没有 `{name}` 这个工具。"),
            Lang::En => format!("FULI has no tool called `{name}`."),
        }
    }

    // The background service.

    pub fn not_running(&self) -> String {
        self.pick(
            "FULI 后台服务没有启动。运行 `fuli start` 启动它。",
            "FULI's background service is not running. Start it with `fuli start`.",
        )
    }

    pub fn no_answer(&self, detail: &str) -> String {
        match self.lang {
            Lang::Zh => format!("FULI 后台服务没有正常回应：{detail}"),
            Lang::En => format!("FULI's background service did not answer properly: {detail}"),
        }
    }

    pub fn service_missing(&self, path: &Path) -> String {
        match self.lang {
            Lang::Zh => format!(
                "找不到 FULI 后台服务程序（应在 {}）。请重新安装 FULI。",
                path.display()
            ),
            Lang::En => format!(
                "FULI's background service program is missing (expected at {}). Please reinstall FULI.",
                path.display()
            ),
        }
    }

    pub fn service_spawn_failed(&self, path: &Path, err: &std::io::Error) -> String {
        match self.lang {
            Lang::Zh => format!("无法启动 FULI 后台服务（{}）：{err}", path.display()),
            Lang::En => format!(
                "Could not start FULI's background service ({}): {err}",
                path.display()
            ),
        }
    }

    pub fn started_but_silent(&self) -> String {
        self.pick(
            "FULI 后台服务已启动，但还没有回应。稍后运行 `fuli status` 再看看。",
            "FULI's background service was started but is not answering yet. Check again with `fuli status` in a moment.",
        )
    }

    pub fn already_running(&self) -> String {
        self.pick(
            "FULI 后台服务已经在运行。",
            "FULI's background service is already running.",
        )
    }

    pub fn started(&self) -> String {
        self.pick(
            "FULI 后台服务已启动。",
            "FULI's background service is running now.",
        )
    }

    pub fn stopped(&self) -> String {
        self.pick(
            "FULI 后台服务已停止。",
            "FULI's background service has stopped.",
        )
    }

    pub fn was_not_running(&self) -> String {
        self.pick(
            "FULI 后台服务本来就没有运行。",
            "FULI's background service was not running.",
        )
    }

    pub fn window_opened(&self, already_open: bool) -> String {
        match (already_open, self.lang) {
            (true, Lang::Zh) => "FULI 窗口已经打开，已切到前面。".into(),
            (true, Lang::En) => "The FULI window was already open; it is in front now.".into(),
            (false, Lang::Zh) => "已打开 FULI 窗口。".into(),
            (false, Lang::En) => "Opened the FULI window.".into(),
        }
    }

    pub fn unexpected_reply(&self) -> String {
        self.pick(
            "FULI 后台服务的回答出乎意料，请更新 FULI。",
            "FULI's background service gave an unexpected answer. Please update FULI.",
        )
    }

    // Status.

    pub fn status_running(&self) -> String {
        self.pick("FULI 正在运行。", "FULI is running.")
    }

    /// Label column of the status block.
    pub fn status_labels(&self) -> [String; 6] {
        match self.lang {
            Lang::Zh => ["版本", "进程", "内存", "已运行", "数据库", "窗口"].map(String::from),
            Lang::En => [
                "Version",
                "Process",
                "Memory",
                "Running for",
                "Database",
                "Window",
            ]
            .map(String::from),
        }
    }

    pub fn window_state(&self, state: UiLifecycleState) -> String {
        match state {
            UiLifecycleState::Stopped => self.pick("未打开", "closed"),
            UiLifecycleState::Running => self.pick("已打开", "open"),
            UiLifecycleState::GraceClosing => self.pick("正在关闭", "closing"),
        }
    }

    pub fn duration(&self, secs: u64) -> String {
        let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
        match (self.lang, h, m) {
            (Lang::Zh, 0, 0) => format!("{s} 秒"),
            (Lang::Zh, 0, _) => format!("{m} 分钟"),
            (Lang::Zh, _, _) => format!("{h} 小时 {m} 分钟"),
            (Lang::En, 0, 0) => format!("{s} s"),
            (Lang::En, 0, _) => format!("{m} min"),
            (Lang::En, _, _) => format!("{h} h {m} min"),
        }
    }

    pub fn clients_header(&self) -> String {
        self.pick("客户端：", "Clients:")
    }

    pub fn installed(&self, yes: bool) -> String {
        match yes {
            true => self.pick("已安装", "installed"),
            false => self.pick("未安装", "not installed"),
        }
    }

    pub fn connection(&self, state: crate::status::Connection) -> String {
        use crate::status::Connection::*;
        match state {
            Connected => self.pick("已接入", "connected"),
            Outdated => self.pick("要重新接入", "needs setup again"),
            NotConnected => self.pick("未接入", "not connected"),
            Unknown => "-".to_string(),
        }
    }

    /// Names for what FULI can do with a client: hooks, MCP, waking, one-shot.
    pub fn capability_names(&self) -> [String; 4] {
        match self.lang {
            Lang::Zh => ["钩子", "MCP", "唤醒", "一次性调用"].map(String::from),
            Lang::En => ["hooks", "MCP", "waking", "one-shot"].map(String::from),
        }
    }

    pub fn nothing_yet(&self) -> String {
        self.pick("暂不支持", "nothing yet")
    }

    pub fn list_separator(&self) -> &'static str {
        match self.lang {
            Lang::Zh => "、",
            Lang::En => ", ",
        }
    }

    // Setup.

    pub fn change_label(&self, kind: fuli_clients::setup_plan::ChangeKind) -> String {
        use fuli_clients::setup_plan::ChangeKind;
        match kind {
            ChangeKind::Create => self.pick("新建", "create"),
            ChangeKind::Modify => self.pick("修改", "change"),
            ChangeKind::Delete => self.pick("删除", "delete"),
        }
    }

    pub fn run_label(&self) -> String {
        self.pick("运行", "run")
    }

    pub fn nothing_to_change(&self) -> String {
        self.pick("无需改动", "nothing to change")
    }

    pub fn preview_hint(&self) -> String {
        self.pick(
            "以上只是预览。运行 `fuli setup --apply` 执行这些改动。",
            "This is a preview. Run `fuli setup --apply` to make these changes.",
        )
    }

    pub fn applied(&self) -> String {
        self.pick("已完成", "done")
    }

    pub fn undone(&self) -> String {
        self.pick("已撤回上一次改动", "took back the last change")
    }

    pub fn nothing_to_undo(&self) -> String {
        self.pick("没有可以撤回的改动", "there is no change to take back")
    }

    pub fn backup_kept(&self, path: &Path) -> String {
        match self.lang {
            Lang::Zh => format!("原文件已备份到 {}", path.display()),
            Lang::En => format!("the old file is kept at {}", path.display()),
        }
    }

    pub fn no_setup(&self, client: &str) -> String {
        match self.lang {
            Lang::Zh => format!("{client}：FULI 暂时还不能自动接入"),
            Lang::En => format!("{client}: FULI cannot connect itself to this client yet"),
        }
    }

    pub fn no_clients_found(&self) -> String {
        self.pick(
            "这台电脑上没有找到 FULI 能接入的客户端。",
            "No client FULI can connect to was found on this computer.",
        )
    }

    pub fn setup_note(&self, note: SetupNote) -> String {
        match note {
            SetupNote::CodexTrustNewHooks => self.pick(
                "Codex 要你先信任新的钩子才会运行它：桌面端在 设置 → Hooks 里点 Trust，命令行里输入 /hooks。",
                "Codex runs a new hook only after you trust it: Settings → Hooks → Trust in the app, /hooks in the CLI.",
            ),
            SetupNote::RestartOpenCode => self.pick(
                "OpenCode 下次启动时才会加载 FULI；已打开的 OpenCode 需要重启。",
                "OpenCode loads FULI the next time it starts; restart any OpenCode that is open.",
            ),
            SetupNote::RestartPi => self.pick(
                "pi 下次启动时才会加载 FULI；已打开的 pi 里输入 /reload。",
                "pi loads FULI the next time it starts; type /reload in a pi that is open.",
            ),
            SetupNote::AntigravityNewConversation => self.pick(
                "Antigravity 在新对话里才会用上 FULI 的钩子；已打开的对话不变。",
                "Antigravity uses FULI's hooks in new conversations; open ones stay as they are.",
            ),
            SetupNote::RestartDsh => self.pick(
                "DSH 下次启动时才会加载 FULI；已打开的 DSH 需要重启。",
                "DSH loads FULI the next time it starts; restart any DSH that is open.",
            ),
            SetupNote::DshStartOnceFirst => self.pick(
                "DSH 还没启动过，没有可写入的设置文件。先打开一次 DSH，再运行 fuli setup。",
                "DSH has not been started yet, so it has no settings file. Open DSH once, then run fuli setup again.",
            ),
            SetupNote::DshHookBridgeMissing => self.pick(
                "有的 DSH 配置没装 DeepSeek 的钩子桥（@deepseek-ai/dsh-hooks-claude-code），那里能用 FULI 的工具，但不记录对话。装好后再运行 fuli setup。",
                "Some DSH profiles lack DeepSeek's hook bridge (@deepseek-ai/dsh-hooks-claude-code): FULI's tools work there, but turns are not recorded. Install it, then run fuli setup again.",
            ),
            SetupNote::DshHookBridgeTheirOwn => self.pick(
                "有的 DSH 配置已用你自己的条目加载钩子桥，FULI 没再加一份：那里能用 FULI 的工具，但不记录对话。要记录，删掉你那条钩子桥条目后再运行 fuli setup。",
                "Some DSH profiles already load the hook bridge from your own entry, so FULI added no second one: its tools work there, but turns are not recorded. To record them, remove your bridge entry and run fuli setup again.",
            ),
        }
    }

    pub fn setup_failed(&self, client: &str, err: &ClientError) -> String {
        let reason = match (err, self.lang) {
            (ClientError::Conflict { path }, Lang::Zh) => format!(
                "{} 在预览之后被改过，为安全起见什么也没写。请再运行一次。",
                path.display()
            ),
            (ClientError::Conflict { path }, Lang::En) => format!(
                "{} changed since it was read, so nothing was written. Please run it again.",
                path.display()
            ),
            (ClientError::ForeignFile { path }, Lang::Zh) => {
                format!("{} 不是 FULI 写的，没有动它。", path.display())
            }
            (ClientError::ForeignFile { path }, Lang::En) => {
                format!(
                    "{} was not written by FULI, so it was left alone.",
                    path.display()
                )
            }
            (ClientError::InvalidConfig { path, reason }, Lang::Zh) => {
                format!("看不懂 {} 的内容（{reason}），没有动它。", path.display())
            }
            (ClientError::InvalidConfig { path, reason }, Lang::En) => format!(
                "Could not read {} ({reason}), so it was left alone.",
                path.display()
            ),
            (other, _) => other.to_string(),
        };
        match self.lang {
            Lang::Zh => format!("{client}：没能完成。{reason}"),
            Lang::En => format!("{client}: could not finish. {reason}"),
        }
    }

    pub fn setup_record_unreadable(&self, path: &Path) -> String {
        match self.lang {
            Lang::Zh => format!("上一次改动的记录 {} 读不出来，无法撤回。", path.display()),
            Lang::En => format!(
                "The record of the last change ({}) cannot be read, so it cannot be taken back.",
                path.display()
            ),
        }
    }

    pub fn setup_record_not_saved(&self, path: &Path, err: &std::io::Error) -> String {
        match self.lang {
            Lang::Zh => format!(
                "改动已完成，但记录没能保存到 {}（{err}），之后无法用 --undo 撤回。",
                path.display()
            ),
            Lang::En => format!(
                "The change is made, but its record could not be saved to {} ({err}); --undo will not be able to take it back.",
                path.display()
            ),
        }
    }

    pub fn own_path_unknown(&self) -> String {
        self.pick(
            "找不到 fuli 程序自己的位置，请用 --fuli-bin 指定。",
            "Could not tell where this fuli program is; give it with --fuli-bin.",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_languages_say_the_same_things_in_plain_words() {
        for lang in [Lang::Zh, Lang::En] {
            let s = Strings::new(lang);
            assert!(s.help().contains("fuli setup"));
            assert!(s.not_running().contains("fuli start"));
            for word in ["daemon", "Daemon", "unreachable", "IpcResponse", "Fuli "] {
                assert!(!s.help().contains(word), "{word}");
                assert!(!s.not_running().contains(word), "{word}");
            }
        }
        assert_eq!(Strings::new(Lang::En).duration(59), "59 s");
        assert_eq!(Strings::new(Lang::En).duration(3 * 3600 + 120), "3 h 2 min");
        assert_eq!(Strings::new(Lang::Zh).duration(600), "10 分钟");
    }
}
