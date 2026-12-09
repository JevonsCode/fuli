//! The command line the background service starts the window with:
//! `fuli-ui --data-dir <path> --ipc-name <name> [--page <page>]`.

use crate::pages::Page;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// The pipe name of the service to talk to.
    pub ipc_name: String,
    /// The page to show first.
    pub page: Page,
    /// Development aid, not shown in help: open the first item of the first page once it
    /// has loaded, so a screenshot can show an open drawer.
    pub open_first: bool,
}

/// Reads the arguments (without the program name). Both `--name value` and
/// `--name=value` work. `--data-dir` is accepted and ignored: the window reads nothing
/// from disk, everything comes from the service.
pub fn parse(raw: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut ipc_name = None;
    let mut page = Page::Board;
    let mut open_first = false;
    let mut tokens = raw.into_iter();
    while let Some(token) = tokens.next() {
        let (name, inline) = match token.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_string(), Some(value.to_string()))
            }
            _ => (token.clone(), None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| tokens.next())
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name.as_str() {
            "--data-dir" => {
                value("--data-dir")?;
            }
            "--ipc-name" => ipc_name = Some(value("--ipc-name")?),
            // An unknown page name falls back to the board rather than refusing to open.
            "--page" => page = Page::from_name(&value("--page")?).unwrap_or(Page::Board),
            "--open-first" => open_first = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(Args {
        ipc_name: fuli_ipc::resolve_ipc_name(ipc_name.as_deref()),
        page,
        open_first,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> Result<Args, String> {
        parse(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn the_services_command_line_is_read_in_either_spelling() {
        let args = run("--data-dir C:/tmp/d --ipc-name fuli-ui-dev-1 --page calls").unwrap();
        assert_eq!(args.ipc_name, "fuli-ui-dev-1");
        assert_eq!(args.page, Page::Calls);
        assert!(!args.open_first);

        let args = run("--ipc-name=fuli-ui-dev-2 --page=settings --open-first").unwrap();
        assert_eq!(args.ipc_name, "fuli-ui-dev-2");
        assert_eq!(args.page, Page::Settings);
        assert!(args.open_first);
    }

    #[test]
    fn the_board_is_the_default_and_unknown_pages_fall_back_to_it() {
        assert_eq!(run("--ipc-name p").unwrap().page, Page::Board);
        assert_eq!(
            run("--ipc-name p --page nowhere").unwrap().page,
            Page::Board
        );
        assert_eq!(
            run("--page proposals --ipc-name p").unwrap().page,
            Page::Nods
        );
    }

    #[test]
    fn missing_values_and_unknown_flags_are_refused() {
        assert!(run("--ipc-name").unwrap_err().contains("--ipc-name"));
        assert!(run("--page").is_err());
        assert!(run("--data-dir= --ipc-name p").is_err());
        assert!(run("--frobnicate").unwrap_err().contains("--frobnicate"));
    }
}
