//! The seven pages, their names on the command line, and the handle the window frame
//! keeps for each page it has opened.

use fuli_ui_kit::{Locale, icons};
use gpui_kit::{AnyElement, AnyView, App, AppContext as _, Context, Entity, Render, Window};

use crate::ui::Ui;

pub mod board;
pub mod bots;
pub mod calls;
pub mod choice_filter;
pub mod frame;
pub mod memory;
pub mod names;
pub mod nods;
pub mod offline;
pub mod projects;
pub mod said;
pub mod settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Board,
    Projects,
    Bots,
    Nods,
    Memory,
    Calls,
    Settings,
}

impl Page {
    pub const ALL: [Page; 7] = [
        Page::Board,
        Page::Projects,
        Page::Bots,
        Page::Nods,
        Page::Memory,
        Page::Calls,
        Page::Settings,
    ];

    /// The page a `--page` name means. The service and older callers use a few spellings.
    pub fn from_name(name: &str) -> Option<Page> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "board" | "progress" => Page::Board,
            "projects" | "project" => Page::Projects,
            "bots" | "bot" => Page::Bots,
            "nods" | "proposals" | "waiting" | "review" => Page::Nods,
            "memory" | "knowledge" | "habits" => Page::Memory,
            "calls" | "log" | "calllog" => Page::Calls,
            "settings" => Page::Settings,
            _ => return None,
        })
    }

    pub fn title(self, l: Locale) -> &'static str {
        match self {
            Page::Board => l.s("nav.board"),
            Page::Projects => l.s("nav.projects"),
            Page::Bots => l.s("nav.bots"),
            Page::Nods => l.s("nav.nods"),
            Page::Memory => l.s("nav.memory"),
            Page::Calls => l.s("nav.calls"),
            Page::Settings => l.s("nav.settings"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Page::Board => icons::BOARD,
            Page::Projects => icons::PROJECTS,
            Page::Bots => icons::BOTS,
            Page::Nods => icons::NODS,
            Page::Memory => icons::MEMORY,
            Page::Calls => icons::CALLS,
            Page::Settings => icons::SETTINGS,
        }
    }
}

/// What the frame needs from every page.
pub trait PageView: Render + Sized {
    /// The drawer or dialog the page has open, drawn by the frame above everything.
    fn overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement>;
    /// Read everything again (the page was shown again, or the service came back).
    fn reload(&mut self, cx: &mut Context<Self>);
    /// Something was written while the page is on screen (a bot reported progress,
    /// tidying finished). A page that others change reads again without a loading sign;
    /// the rest stay as they are until the person comes back to them.
    fn refresh(&mut self, _cx: &mut Context<Self>) {}
    /// The page has its data; tests check every page loads against a fake service.
    #[cfg(test)]
    fn ready(&self) -> bool;
}

/// One opened page.
pub enum Opened {
    Board(Entity<board::BoardPage>),
    Projects(Entity<projects::ProjectsPage>),
    Bots(Entity<bots::BotsPage>),
    Nods(Entity<nods::NodsPage>),
    Memory(Entity<memory::MemoryPage>),
    Calls(Entity<calls::CallsPage>),
    Settings(Entity<settings::SettingsPage>),
}

/// Runs the same expression on whichever page entity `$opened` holds.
macro_rules! each_page {
    ($opened:expr, $page:ident => $body:expr) => {
        match $opened {
            Opened::Board($page) => $body,
            Opened::Projects($page) => $body,
            Opened::Bots($page) => $body,
            Opened::Nods($page) => $body,
            Opened::Memory($page) => $body,
            Opened::Calls($page) => $body,
            Opened::Settings($page) => $body,
        }
    };
}

impl Opened {
    pub fn open(page: Page, ui: &Ui, open_first: bool, window: &mut Window, cx: &mut App) -> Self {
        let ui = ui.clone();
        match page {
            Page::Board => {
                Opened::Board(cx.new(|cx| board::BoardPage::new(ui, open_first, window, cx)))
            }
            Page::Projects => Opened::Projects(cx.new(|cx| projects::ProjectsPage::new(ui, cx))),
            Page::Bots => Opened::Bots(cx.new(|cx| bots::BotsPage::new(ui, window, cx))),
            Page::Nods => Opened::Nods(cx.new(|cx| nods::NodsPage::new(ui, cx))),
            Page::Memory => Opened::Memory(cx.new(|cx| memory::MemoryPage::new(ui, window, cx))),
            Page::Calls => Opened::Calls(cx.new(|cx| calls::CallsPage::new(ui, window, cx))),
            Page::Settings => Opened::Settings(cx.new(|cx| settings::SettingsPage::new(ui, cx))),
        }
    }

    pub fn view(&self) -> AnyView {
        each_page!(self, page => page.clone().into())
    }

    pub fn overlay(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        each_page!(self, page => page.update(cx, |p, cx| p.overlay(window, cx)))
    }

    #[cfg(test)]
    pub fn ready(&self, cx: &App) -> bool {
        each_page!(self, page => page.read(cx).ready())
    }

    pub fn reload(&self, cx: &mut App) {
        each_page!(self, page => page.update(cx, |p, cx| p.reload(cx)))
    }

    pub fn refresh(&self, cx: &mut App) {
        each_page!(self, page => page.update(cx, |p, cx| p.refresh(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_a_name_a_title_and_an_icon() {
        for page in Page::ALL {
            let name = format!("{page:?}").to_ascii_lowercase();
            assert_eq!(Page::from_name(&name), Some(page), "{name}");
            for l in Locale::ALL {
                assert!(!page.title(l).contains('.'), "{page:?} has no title");
            }
            assert!(icons::ALL.contains(&page.icon()));
        }
        assert_eq!(Page::from_name(" Knowledge "), Some(Page::Memory));
        assert_eq!(Page::from_name("elsewhere"), None);
    }
}
