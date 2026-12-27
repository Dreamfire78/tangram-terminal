//! Closing rules for tabs and windows:
//!
//! - Closing a block never closes its tab; an empty tab stays (with a hint).
//! - Explicitly closing the last tab of a window closes the window; closing the last window
//!   quits the program.
//! - Terminals ask before they close as `window.confirm_close_terminal` says: never, if a program runs in the shell (default), or always. This
//!   holds for every way of closing (block, tab, window, quitting); a tab or window lists all
//!   its terminals that ask in one question. A shell that ended (`exit`) never asks. How
//!   "a program runs" is found: [`activity_of`].
//! - Quitting the program (`app:quit`) ends all windows at once; unlike closing them
//!   one by one, all of them are restored at the next start.
//! - Quitting while durable sessions run on their hosts always asks about them, as the last question (`sessquit.rs`).
//! - Files with unsaved changes are named in the same question, with "Speichern /
//!   Nicht speichern / Abbrechen"; closing a single block asks only for them.
//! - Closing a main window also closes its detached windows: those whose block came from one of its tabs ([`owned_detached`]); the last
//!   main window takes all of them and ends the program (so they come back at the next
//!   start, like after quitting). The question lists these windows ("Alle schließen /
//!   Abbrechen") and is always asked, also without running programs.
//! - Closing the last main window while detached windows are open asks first with three
//!   buttons: "Alle Fenster schließen" (as above), "Abgedockte
//!   Fenster offen lassen" (only the main window closes, the program runs on until the last
//!   detached window is closed, [`keep_detached`]) and "Abbrechen". `app:quit` is not asked
//!   this way.

use tangram_config::{CloseTerminalGuard, PRODUCT_NAME};
use tangram_layout::{BlockId, BlockSpec, Connection, FileView, Session, TabId, WindowId};

use tangram_term::{InputLine, PromptState};

use tangram_i18n::{Lang, Text, t};

use crate::block::{BlockView, LinkState};

/// What the user asked to close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseTarget {
    Tab(TabId),
    Window(WindowId),
    /// The whole program, asked for in this window (where a question is shown).
    App(WindowId),
    /// One block (asks for unsaved files and for terminals).
    Block(BlockId),
}

/// What closing will actually do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClosePlan {
    /// The effective target: closing the last tab of a window closes the window.
    pub target: CloseTarget,
    /// The window it happens in (where a question is shown).
    pub window: WindowId,
    /// Blocks whose terminals end.
    pub blocks: Vec<BlockId>,
    /// This is the last window: the program ends.
    pub quits: bool,
    /// Detached windows that close along with a main window (their blocks are in `blocks`).
    pub detached: Vec<WindowId>,
    /// The detached windows stay open: only the (last) main window closes and the program goes on.
    pub keep_detached: bool,
    /// The question "close all or keep the detached windows?" was answered (it comes once).
    pub detached_asked: bool,
    /// The question about the durable sessions that run on was asked (only when the program ends; it comes last).
    pub sessions_asked: bool,
}

/// A pending "really close?" question in a window.
#[derive(Debug, Clone)]
pub(crate) struct Confirm {
    pub plan: ClosePlan,
    pub text: Text,
    /// Blocks with unsaved files: the question offers "Speichern".
    pub unsaved: Vec<BlockId>,
    /// The button that Enter presses (index from the left); terminals that ask start on
    /// "Abbrechen", so that a stray Enter does not end a program.
    pub cursor: usize,
    /// Keys are only answered from the second frame on (the key that opened the question may
    /// still be in the first one).
    pub seen: bool,
    /// Blocks with a durable session that still runs: the question offers "Beenden" /
    /// "Weiterlaufen lassen" / "Abbrechen".
    pub durable: Vec<BlockId>,
    /// Running file transfers in the blocks that go: this is the question "Übertragung läuft –
    /// abbrechen und schließen?" ("Abbrechen und schließen" / "Weiterlaufen lassen"). It comes first; the other
    /// questions follow when this one is confirmed.
    pub transfers: usize,
    /// This is the question "Alle Fenster schließen / Abgedockte Fenster offen lassen / Abbrechen".
    pub detached_choice: bool,
    /// This is the question about durable sessions when the program quits (`sessquit.rs`).
    pub quit: Option<crate::sessquit::QuitStep>,
    /// A line of that question that is highlighted: where shells as root run.
    pub root: Option<Text>,
}

impl Confirm {
    /// How many buttons the question has; the last one is the one Esc presses.
    pub(crate) fn buttons(&self) -> usize {
        match self.quit {
            Some(crate::sessquit::QuitStep::Ask) => 3,
            Some(crate::sessquit::QuitStep::Ending) => 1,
            None if self.detached_choice => 3,
            None if self.transfers > 0 || (self.unsaved.is_empty() && self.durable.is_empty()) => 2,
            None => 3,
        }
    }
}

/// Works out what closing `target` means; `None` if it does not exist (any more).
pub(crate) fn plan(session: &Session, target: CloseTarget) -> Option<ClosePlan> {
    let (window, target) = match target {
        CloseTarget::Tab(tab) => {
            let window = session.window_of_tab(tab)?;
            let last = session.window(window)?.tabs.len() <= 1;
            let target = if last {
                CloseTarget::Window(window)
            } else {
                CloseTarget::Tab(tab)
            };
            (window, target)
        }
        CloseTarget::Window(w) | CloseTarget::App(w) => (session.window(w)?.id, target),
        CloseTarget::Block(b) => (session.locate_block(b)?.0, target),
    };
    let blocks = match target {
        CloseTarget::Tab(tab) => session.tab(tab)?.blocks(),
        CloseTarget::Window(w) => session
            .window(w)?
            .tabs
            .iter()
            .flat_map(|t| t.blocks())
            .collect(),
        CloseTarget::App(_) => session.blocks.keys().copied().collect(),
        CloseTarget::Block(b) => vec![b],
    };
    let mut blocks = blocks;
    let detached = match target {
        CloseTarget::Window(w) => owned_detached(session, w),
        _ => Vec::new(),
    };
    for d in &detached {
        if let Some(dw) = session.window(*d) {
            blocks.extend(dw.tabs.iter().flat_map(|t| t.blocks()));
        }
    }
    let quits = match target {
        CloseTarget::Tab(_) | CloseTarget::Block(_) => false,
        CloseTarget::Window(w) => closes_program(session, w),
        CloseTarget::App(_) => true,
    };
    Some(ClosePlan {
        target,
        window,
        blocks,
        quits,
        detached,
        keep_detached: false,
        detached_asked: false,
        sessions_asked: false,
    })
}

/// Whether closing `plan` asks "close all or keep the detached windows" first: the last main
/// window goes while detached windows are open (and it was not asked yet).
pub(crate) fn asks_detached_choice(plan: &ClosePlan) -> bool {
    plan.quits
        && !plan.detached.is_empty()
        && !plan.detached_asked
        && matches!(plan.target, CloseTarget::Window(_))
}

/// The plan for "Abgedockte Fenster offen lassen": only the main window of `plan` closes with its
/// own blocks, the detached windows and their blocks stay, the program does not end.
pub(crate) fn keep_detached(session: &Session, plan: &ClosePlan) -> ClosePlan {
    let mut out = plan.clone();
    if let CloseTarget::Window(w) = plan.target
        && let Some(win) = session.window(w)
    {
        out.blocks = win.tabs.iter().flat_map(|t| t.blocks()).collect();
    }
    out.detached = Vec::new();
    out.quits = false;
    out.keep_detached = true;
    out.detached_asked = true;
    out
}

/// Whether closing window `w` ends the program: it is the last main window (detached windows
/// do not count, they close with it), or a detached window that is the only window left.
pub(crate) fn closes_program(session: &Session, w: WindowId) -> bool {
    match session.window(w) {
        Some(win) if win.is_detached() => session.windows.len() <= 1,
        Some(_) => !session
            .windows
            .iter()
            .any(|o| o.id != w && !o.is_detached()),
        None => false,
    }
}

/// The detached windows that close together with main window `w`: those whose origin tab (the
/// tab the block was detached from) is in `w` now. The last main window takes all of them,
/// also those whose origin tab is gone. Empty for a detached window.
pub(crate) fn owned_detached(session: &Session, w: WindowId) -> Vec<WindowId> {
    if session.window(w).is_none_or(|win| win.is_detached()) {
        return Vec::new();
    }
    let last_main = closes_program(session, w);
    session
        .windows
        .iter()
        .filter(|d| {
            d.detached.is_some_and(|det| {
                last_main || det.origin.and_then(|t| session.window_of_tab(t)) == Some(w)
            })
        })
        .map(|d| d.id)
        .collect()
}

/// What kind of block `spec` is, for the list of windows that close along. A file block whose
/// spec says "Auto" is a "file" (the app asks its view for more).
pub(crate) fn kind_label(spec: &BlockSpec) -> Text {
    use t::closing as c;
    match spec {
        BlockSpec::Terminal { connection, .. } => match connection {
            Connection::Local => c::kind_terminal(),
            Connection::Wsl { .. } => c::kind_wsl(),
            Connection::Ssh { .. } => c::kind_ssh(),
        },
        BlockSpec::Connections { .. } => c::kind_connections(),
        BlockSpec::Rdp { .. } => c::kind_rdp(),
        BlockSpec::Directory { .. } => c::kind_directory(),
        BlockSpec::System { .. } => c::kind_system(),
        BlockSpec::Processes { .. } => c::kind_processes(),
        BlockSpec::Log { .. } | BlockSpec::Stream { .. } => c::kind_log(),
        BlockSpec::File { file, .. } => match file.view {
            FileView::Editor => c::kind_editor(),
            FileView::Markdown => c::kind_markdown(),
            FileView::Table => c::kind_table(),
            FileView::Image => c::kind_image(),
            FileView::Log | FileView::Stream => c::kind_log(),
            FileView::Info | FileView::Auto => c::kind_file(),
        },
        BlockSpec::Unknown => c::kind_block(),
    }
}

/// A block title without the "unsaved" dot of a file view (the question says so itself).
pub(crate) fn plain_title(title: &str) -> String {
    title.trim_start_matches(['●', ' ']).to_owned()
}

/// Longest title shown in a close question (characters).
const QUESTION_TITLE_MAX: usize = 40;

/// A block title for the close question: without the dot of a file view, and shortened if it is
/// long. A title that starts with a path (cmd shows its executable or command line there, e.g.
/// `C:\Windows\System32\cmd.exe - ping host`) is reduced to the program name (and an ellipsis
/// if more follows); any other long title is cut with an ellipsis.
pub(crate) fn question_title(title: &str) -> String {
    let t = plain_title(title);
    let t = t.trim().trim_start_matches('"');
    let seps = ['\\', '/'];
    if t.starts_with(seps) || t.as_bytes().get(1..3) == Some(b":\\") {
        // The program ends at ".exe" (the path may contain spaces); without it, at the first space.
        let end = t
            .to_ascii_lowercase()
            .find(".exe")
            .map(|i| i + 4)
            .unwrap_or_else(|| t.find(' ').unwrap_or(t.len()));
        let name = t[..end]
            .trim_end_matches('"')
            .rsplit(seps)
            .next()
            .unwrap_or("");
        let rest = t[end..].trim_matches([' ', '"']);
        if !name.is_empty() {
            return if rest.is_empty() {
                name.to_owned()
            } else {
                format!("{name} …")
            };
        }
    }
    if t.chars().count() > QUESTION_TITLE_MAX {
        let cut: String = t.chars().take(QUESTION_TITLE_MAX - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        t.to_owned()
    }
}

/// The list of detached windows that close along: one line per window with kind and name of
/// its block (`entries`). Always complete (no "and N more"). For the last main window it is the
/// question with the choice, so a hint on both buttons follows.
pub(crate) fn detached_text(plan: &ClosePlan, entries: &[(Text, String)]) -> Text {
    let head = if plan.quits {
        t::closing::detached_quit()
    } else {
        t::closing::detached(entries.len())
    };
    let lines = entries.iter().map(|(kind, name)| {
        let name = name.trim();
        // No "Terminal – Terminal": the kind in either language counts as the same name.
        let same = [Lang::En, Lang::De]
            .iter()
            .any(|l| kind.resolve_in(*l).eq_ignore_ascii_case(name));
        if name.is_empty() || same {
            t::closing::detached_entry(kind)
        } else {
            t::closing::detached_entry_named(kind, name)
        }
    });
    let list = std::iter::once(head)
        .chain(lines)
        .reduce(t::closing::lines)
        .unwrap_or_else(|| Text::data(""));
    if plan.quits {
        let hint = t::closing::detached_quit_hint(
            t::window::close_all_windows(),
            PRODUCT_NAME,
            t::window::keep_detached(),
        );
        t::closing::paragraphs(list, hint)
    } else {
        list
    }
}

/// Joins two paragraphs (an empty line between them).
pub(crate) fn paragraphs(first: Text, second: Text) -> Text {
    t::closing::paragraphs(first, second)
}

/// The texts one below the other (empty: an empty text).
pub(crate) fn join_lines(lines: impl IntoIterator<Item = Text>) -> Text {
    lines
        .into_iter()
        .reduce(t::closing::lines)
        .unwrap_or_else(|| Text::data(""))
}

/// What a terminal block is doing, for the question before closing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TermActivity {
    /// The shell (or the connection) has ended: closing loses nothing, never asks.
    Ended,
    /// The shell waits at its prompt, the input line is free.
    Idle,
    /// Programs run in the shell (names from the process table, e.g. `PING.EXE`). The list is
    /// empty if the shell's prompt marks say a command runs but no process shows (a built-in
    /// such as `Start-Sleep`).
    Running(Vec<String>),
    /// Cannot tell (a WSL or SSH shell without a prompt in sight): counts as running, so the
    /// question comes once too often rather than once too rarely.
    Unknown,
}

impl TermActivity {
    /// A program runs (or may run) in the shell.
    pub(crate) fn busy(&self) -> bool {
        matches!(self, Self::Running(_) | Self::Unknown)
    }
}

/// What the terminal of `view` (a block with `connection`) is doing.
///
/// - Local shells (PowerShell, cmd, bash: [`tangram_term::shell_integration::kind_of`]): their child processes ([`tangram_pty::child_programs`], read once on demand,
///   a few milliseconds); a shell without children is idle. Built-in commands of a shell
///   (`Start-Sleep` in PowerShell) start no process; they are seen only through the shell's
///   OSC 133 marks ([`local_activity_marked`]; PowerShell and bash send them, cmd not).
///   With marks in WSL/SSH blocks the marks decide before the screen ([`remote_activity`]).
/// - WSL and SSH: the Linux processes are not visible from here (`wsl.exe` has no children
///   for them, SSH has no local process at all), so the screen decides
///   ([`screen_activity`]). An SSH block that is still connecting or asking for a password is
///   idle (no program runs yet).
pub(crate) fn activity_of(view: &BlockView, connection: &Connection) -> TermActivity {
    let Some(term) = view.term.as_ref().filter(|t| t.is_running()) else {
        return TermActivity::Ended;
    };
    let shell = term
        .command()
        .is_some_and(|c| tangram_term::shell_integration::kind_of(&c.program).is_some());
    let marks = term.prompt_state();
    match connection {
        Connection::Local if shell => local_activity_marked(
            marks,
            term.process_id().and_then(tangram_pty::child_programs),
        ),
        // Another program as the block's command (`ssh.exe host`, `wsl.exe`, `nu`): what it
        // started runs; otherwise its marks or its screen tell whether it waits at a prompt.
        Connection::Local => match term.process_id().and_then(tangram_pty::child_programs) {
            Some(list) if !list.is_empty() => TermActivity::Running(list),
            _ => remote_activity(marks, &term.input_line()),
        },
        // An SSH block that is still connecting (or waiting for a password) runs no program
        // yet; one whose connection is gone has nothing to lose.
        Connection::Ssh { .. } => match view.link_state(false) {
            Some(LinkState::Connected) | None => remote_activity(marks, &term.input_line()),
            Some(LinkState::Disconnected) => TermActivity::Ended,
            Some(LinkState::Connecting | LinkState::Waiting) => TermActivity::Idle,
        },
        Connection::Wsl { .. } => remote_activity(marks, &term.input_line()),
    }
}

/// A local shell from its child processes and its prompt marks: a child process or a
/// mark "command runs" (built-ins such as `Start-Sleep` have no process) means running; with
/// neither, an idle mark or no children means idle. Without marks this is [`local_activity`].
pub(crate) fn local_activity_marked(
    marks: PromptState,
    children: Option<Vec<String>>,
) -> TermActivity {
    match (marks, children) {
        (_, Some(list)) if !list.is_empty() => TermActivity::Running(list),
        (PromptState::Running, _) => TermActivity::Running(Vec::new()),
        (PromptState::Idle, None) => TermActivity::Idle,
        (_, children) => local_activity(children),
    }
}

/// A shell whose processes cannot be seen (WSL, SSH, other programs): the prompt marks decide
/// if there are any ("idle" only while no full-screen program shows, which a shell prompt mark
/// cannot see), otherwise the screen ([`screen_activity`]).
pub(crate) fn remote_activity(marks: PromptState, line: &InputLine) -> TermActivity {
    match marks {
        PromptState::Running => TermActivity::Running(Vec::new()),
        PromptState::Idle if line.alt_screen => TermActivity::Unknown,
        PromptState::Idle => TermActivity::Idle,
        PromptState::Unknown => screen_activity(line),
    }
}

/// A terminal block in what is being closed, with what it is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermEntry {
    pub block: BlockId,
    /// Its title as the header shows it (profile name, connection, or what the shell set).
    pub title: String,
    pub activity: TermActivity,
}

/// Whether closing a terminal doing `activity` asks first under the setting `mode`.
pub(crate) fn asks(mode: CloseTerminalGuard, activity: &TermActivity) -> bool {
    match (mode, activity) {
        (_, TermActivity::Ended) | (CloseTerminalGuard::Never, _) => false,
        (CloseTerminalGuard::Always, _) => true,
        (CloseTerminalGuard::Running, a) => a.busy(),
    }
}

/// A local shell from its child processes (`None`: the process table cannot be read, which
/// counts as running).
pub(crate) fn local_activity(children: Option<Vec<String>>) -> TermActivity {
    match children {
        Some(list) if list.is_empty() => TermActivity::Idle,
        Some(list) => TermActivity::Running(list),
        None => TermActivity::Unknown,
    }
}

/// A shell whose processes cannot be seen (WSL, SSH), from the screen: idle only if the text
/// left of the cursor clearly ends in a shell prompt ([`looks_like_prompt`]) and no
/// full-screen program shows; everything else counts as unknown (asks).
pub(crate) fn screen_activity(line: &InputLine) -> TermActivity {
    if !line.alt_screen && looks_like_prompt(&line.before_cursor) {
        TermActivity::Idle
    } else {
        TermActivity::Unknown
    }
}

/// Whether `before_cursor` (the text of the cursor's line left of the cursor) is a shell prompt
/// waiting for input: it ends in `$ `, `# `, `% ` or `❯ ` (bash, sh, zsh, root shells,
/// starship) or is a PowerShell/cmd prompt (`PS C:\x> `, `PS /home/x> `, `C:\x>`). `45% `
/// (progress output) is no zsh prompt. Not: an empty line (output
/// of a running program such as `ping`), questions like `Password: `, typed but not yet sent
/// input, and other `>` prompts (`>>> ` of Python, `mysql> `, the `> ` of a continued line),
/// which belong to programs.
pub(crate) fn looks_like_prompt(before_cursor: &str) -> bool {
    let text = before_cursor.trim_start();
    if let Some(rest) = text.strip_suffix(' ') {
        // Exactly one space after the prompt sign: the cursor waits right behind it.
        let mut back = rest.chars().rev();
        let sign = back.next();
        let before = back.next();
        // `45% ` is progress output, not a prompt.
        let digit = before.is_some_and(|c| c.is_ascii_digit());
        if matches!(sign, Some('$' | '#' | '❯')) || (sign == Some('%') && !digit) {
            return true;
        }
    }
    let prompt = text.strip_suffix(' ').unwrap_or(text);
    let Some(path) = prompt.strip_suffix('>') else {
        return false;
    };
    if path.starts_with("PS ") {
        return true;
    }
    let mut chars = path.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(d), Some(':'), Some('\\')) if d.is_ascii_alphabetic()
    )
}

/// At most three names, then "and N more"; `quote`: each name in quotation marks of the language.
pub(crate) fn short_list(names: &[String], quote: bool) -> Text {
    let q = |n: &String| {
        if quote {
            t::closing::quoted(n)
        } else {
            Text::data(n.clone())
        }
    };
    let join = |names: &[String]| {
        names
            .iter()
            .map(q)
            .reduce(t::closing::list)
            .unwrap_or_else(|| Text::data(""))
    };
    if names.len() > 4 {
        let rest = names.len() - 3;
        t::closing::list_more(rest, join(&names[..3]))
    } else {
        join(names)
    }
}

/// The programs of `entries` that will end (an unknown one counts as one).
fn program_count(entries: &[TermEntry]) -> usize {
    entries
        .iter()
        .map(|e| match &e.activity {
            TermActivity::Running(p) => p.len().max(1),
            TermActivity::Unknown => 1,
            _ => 0,
        })
        .sum()
}

/// The question before closing one terminal block (names the block and what runs).
pub(crate) fn block_guard_text(entry: &TermEntry) -> Text {
    let title = question_title(&entry.title);
    match &entry.activity {
        // Running according to the shell's prompt marks, without a process to name.
        TermActivity::Running(p) if p.is_empty() => t::closing::block_command(title),
        TermActivity::Running(p) => t::closing::block_programs(p.len(), short_list(p, true), title),
        TermActivity::Unknown => t::closing::block_unknown(title),
        TermActivity::Idle | TermActivity::Ended => t::closing::block_idle(title),
    }
}

/// The question before closing a tab, a window or the program with terminals that ask
/// (`entries`, never empty): one line per block, so that there is a single question.
pub(crate) fn guard_text(session: &Session, plan: &ClosePlan, entries: &[TermEntry]) -> Text {
    use t::closing as c;
    let busy = entries.iter().filter(|e| e.activity.busy()).count();
    let programs = program_count(entries);
    let one = programs == 1;
    let here = if plan.detached.is_empty() {
        c::place_window()
    } else {
        c::place_windows()
    };
    let place = match plan.target {
        CloseTarget::Tab(tab) => {
            let name = session.tab(tab).map_or("", |t| t.name.as_str());
            c::place_tab(name)
        }
        CloseTarget::App(_) if session.windows.len() > 1 => c::place_app(PRODUCT_NAME),
        _ => here,
    };
    let what = if busy == 0 {
        if entries.len() == 1 {
            c::what_terminal()
        } else {
            c::what_terminals()
        }
    } else if busy < entries.len() {
        c::what_terminals()
    } else if one {
        c::what_program()
    } else {
        c::what_programs()
    };
    let lines = entries.iter().map(|e| {
        let title = question_title(&e.title);
        match &e.activity {
            TermActivity::Running(p) if p.is_empty() => c::entry_command(title),
            TermActivity::Running(p) => c::entry_programs(short_list(p, false), title),
            TermActivity::Unknown => c::entry_unknown(title),
            TermActivity::Idle | TermActivity::Ended => c::entry(title),
        }
    });
    let n = programs.max(1);
    let question = match plan.target {
        _ if plan.quits && busy > 0 => c::quit_busy(n, PRODUCT_NAME),
        _ if plan.quits => c::quit(PRODUCT_NAME),
        CloseTarget::Tab(_) if busy > 0 => c::close_tab_busy(n),
        CloseTarget::Tab(_) => c::close_tab(),
        _ if busy > 0 => c::close_window_busy(n),
        _ => c::close_window(),
    };
    std::iter::once(c::head(place, what))
        .chain(lines)
        .chain(std::iter::once(question))
        .reduce(c::lines)
        .unwrap_or_else(|| Text::data(""))
}

/// The question for unsaved files (`names`), followed by `busy` (the question about running
/// programs) if there is one.
pub(crate) fn unsaved_text(plan: &ClosePlan, names: &[String], busy: Option<Text>) -> Text {
    let action = match plan.target {
        CloseTarget::Block(_) => t::closing::save_before_close(),
        _ if plan.quits => t::closing::save_before_quit(),
        _ => t::closing::save_before_close(),
    };
    let text = t::closing::unsaved(names.len(), action, short_list(names, true));
    match busy {
        Some(b) => paragraphs(text, b),
        None => text,
    }
}

/// The question when `n` file transfers run in the blocks that close.
pub(crate) fn transfer_text(n: usize, plan: &ClosePlan) -> Text {
    let place = match plan.target {
        CloseTarget::Block(_) => t::closing::transfer_block(),
        CloseTarget::Tab(_) => t::closing::transfer_tab(),
        CloseTarget::Window(_) => t::closing::transfer_window(),
        CloseTarget::App(_) => t::closing::transfer_app(),
    };
    let end = if plan.quits {
        t::closing::transfer_quit()
    } else {
        t::closing::transfer_close()
    };
    t::closing::transfer(
        end,
        t::window::keep_running(),
        t::closing::transfer_running(n, place),
    )
}

/// The part of the close question about durable sessions: `titles` of the blocks whose session still
/// runs on the target. Asked whenever such a block really goes away (when the program quits they come back at the
/// next start: that has its own question, `sessquit.rs`), also with `confirm_close_terminal = never`.
pub(crate) fn durable_text(titles: &[String], unsaved: bool) -> Text {
    let what = match titles {
        [one] => t::closing::durable_one(plain_title(one)),
        list => t::closing::durable_many(
            short_list(
                &list.iter().map(|t| plain_title(t)).collect::<Vec<_>>(),
                true,
            ),
            list.len(),
        ),
    };
    if unsaved {
        return t::closing::durable_unsaved(what);
    }
    t::closing::durable(t::window::end_session(), t::window::keep_running(), what)
}

/// Whether closing `plan` asks about the durable sessions `live` of its blocks (not when the program ends, which
/// has its own question).
pub(crate) fn asks_durable(plan: &ClosePlan, live: &[BlockId]) -> bool {
    !plan.quits && !live.is_empty()
}

/// Label of the button that confirms.
pub(crate) fn confirm_button(plan: &ClosePlan) -> Text {
    if !plan.detached.is_empty() {
        t::closing::close_all()
    } else if plan.quits {
        t::closing::quit_button()
    } else {
        t::closing::close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{BlockSpec, Direction};

    // The texts in German (the wording the tests were written for); `text_follows_the_language`
    // checks English.
    fn de(t: Text) -> String {
        t.resolve_in(Lang::De)
    }
    fn kind_label(spec: &BlockSpec) -> String {
        de(super::kind_label(spec))
    }
    fn detached_text(plan: &ClosePlan, entries: &[(String, String)]) -> String {
        let entries: Vec<(Text, String)> = entries
            .iter()
            .map(|(k, n)| (Text::data(k.clone()), n.clone()))
            .collect();
        de(super::detached_text(plan, &entries))
    }
    fn guard_text(session: &Session, plan: &ClosePlan, entries: &[TermEntry]) -> String {
        de(super::guard_text(session, plan, entries))
    }
    fn unsaved_text(plan: &ClosePlan, names: &[String], busy: Option<&str>) -> String {
        de(super::unsaved_text(plan, names, busy.map(Text::data)))
    }
    fn transfer_text(n: usize, plan: &ClosePlan) -> String {
        de(super::transfer_text(n, plan))
    }
    fn durable_text(titles: &[String], unsaved: bool) -> String {
        de(super::durable_text(titles, unsaved))
    }
    fn block_guard_text(entry: &TermEntry) -> String {
        de(super::block_guard_text(entry))
    }
    fn confirm_button(plan: &ClosePlan) -> String {
        de(super::confirm_button(plan))
    }

    fn term() -> BlockSpec {
        BlockSpec::terminal("powershell")
    }

    #[test]
    fn durable_sessions_ask_only_when_blocks_really_go() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let b = s.split_block(a.block, Direction::Right, term()).unwrap();
        let p = plan(&s, CloseTarget::Block(b)).unwrap();
        assert!(asks_durable(&p, &[b]));
        assert!(!asks_durable(&p, &[]));
        let q = plan(&s, CloseTarget::App(a.window)).unwrap();
        assert!(
            !asks_durable(&q, &[b]),
            "quitting keeps them for the next start"
        );
        let t = durable_text(&["ssh: web".into()], false);
        assert!(
            t.starts_with("„ssh: web“ ist eine dauerhafte Sitzung."),
            "{t}"
        );
        assert!(
            t.contains("Weiterlaufen lassen") && t.contains("Verbindungen-Block"),
            "{t}"
        );
        let t = durable_text(&["ssh: a".into(), "ssh: b".into()], true);
        assert_eq!(
            t,
            "2 Blöcke sind dauerhafte Sitzungen („ssh: a“, „ssh: b“). Sie laufen auf dem entfernten Rechner weiter."
        );
    }

    #[test]
    fn an_empty_window_closes_without_blocks_to_ask_about() {
        let mut s = Session::new();
        let (w, tab) = s.new_empty_window(None);
        for target in [
            CloseTarget::Tab(tab),
            CloseTarget::Window(w),
            CloseTarget::App(w),
        ] {
            let p = plan(&s, target).unwrap();
            assert!(p.blocks.is_empty(), "{target:?}");
            assert!(p.quits, "{target:?}");
        }
    }

    #[test]
    fn last_tab_closes_window_and_last_window_quits() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Right, term()).unwrap();
        let (t2, b3) = s.add_tab(a.window, None, term(), false).unwrap();

        let p = plan(&s, CloseTarget::Tab(t2)).unwrap();
        assert_eq!(p.target, CloseTarget::Tab(t2));
        assert_eq!(
            (p.window, p.blocks.clone(), p.quits),
            (a.window, vec![b3], false)
        );

        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert_eq!(p.blocks, vec![a.block, a2, b3]);
        assert!(p.quits);

        s.close_tab(t2).unwrap();
        // Now the tab is the last one: closing it closes the window, which quits.
        let p = plan(&s, CloseTarget::Tab(a.tab)).unwrap();
        assert_eq!(p.target, CloseTarget::Window(a.window));
        assert!(p.quits);

        let b = s.new_window(None, term());
        let p = plan(&s, CloseTarget::Tab(b.tab)).unwrap();
        assert_eq!(p.target, CloseTarget::Window(b.window));
        assert_eq!(p.window, b.window);
        assert!(!p.quits, "another window is left");

        assert_eq!(plan(&s, CloseTarget::Tab(TabId(999))), None);
        assert_eq!(plan(&s, CloseTarget::Window(WindowId(999))), None);
    }

    #[test]
    fn quitting_covers_all_windows() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let b = s.new_window(None, term());
        let p = plan(&s, CloseTarget::App(b.window)).unwrap();
        assert_eq!(p.target, CloseTarget::App(b.window));
        assert_eq!(p.window, b.window);
        assert_eq!(p.blocks, vec![a.block, b.block]);
        assert!(p.quits);
        assert_eq!(confirm_button(&p), "Beenden");
        let busy = vec![running(a.block, "cmd", &["PING.EXE"])];
        assert_eq!(
            guard_text(&s, &p, &busy),
            "In Tangram Terminal läuft noch ein Programm:\n\
             • cmd – PING.EXE\n\
             Tangram Terminal beenden? Das Programm wird dabei beendet."
        );
        assert_eq!(plan(&s, CloseTarget::App(WindowId(999))), None);
    }

    #[test]
    fn block_plan_and_unsaved_question() {
        let mut s = Session::new();
        let nw = s.new_window(Some("A"), term());
        let p = plan(&s, CloseTarget::Block(nw.block)).unwrap();
        assert_eq!(p.blocks, vec![nw.block]);
        assert_eq!(p.window, nw.window);
        assert!(!p.quits);
        assert_eq!(confirm_button(&p), "Schließen");
        let t = unsaved_text(&p, &["a.md".into()], None);
        assert_eq!(
            t,
            "Ungespeicherte Änderungen in „a.md“. Vor dem Schließen speichern?"
        );
        let q = plan(&s, CloseTarget::App(nw.window)).unwrap();
        let t = unsaved_text(
            &q,
            &["a".into(), "b".into(), "c".into(), "d".into(), "e".into()],
            Some("Programme laufen."),
        );
        assert!(t.contains("„a“, „b“, „c“ und 2 weitere"), "{t}");
        assert!(
            t.contains("Vor dem Beenden speichern?\n\nProgramme laufen."),
            "{t}"
        );
        assert!(plan(&s, CloseTarget::Block(BlockId(999))).is_none());
    }

    #[test]
    fn transfer_question_names_the_target_and_the_count() {
        let mut s = Session::new();
        let nw = s.new_window(Some("A"), term());
        let b = plan(&s, CloseTarget::Block(nw.block)).unwrap();
        let t = transfer_text(1, &b);
        assert!(
            t.starts_with("Übertragung läuft – abbrechen und schließen?\n"),
            "{t}"
        );
        assert!(t.contains("In dem Block läuft eine Übertragung."), "{t}");
        let q = plan(&s, CloseTarget::App(nw.window)).unwrap();
        let t = transfer_text(3, &q);
        assert!(t.contains("In dem Programm laufen 3 Übertragungen."), "{t}");
        assert!(t.contains("Das Programm endet dann"), "{t}");
    }

    #[test]
    fn a_main_window_closes_its_detached_windows() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Right, term()).unwrap();
        let a3 = s.split_block(a.block, Direction::Down, term()).unwrap();
        let b = s.new_window(None, term());
        let b2 = s.split_block(b.block, Direction::Right, term()).unwrap();
        let da = s.detach_block(a2).unwrap();
        let da3 = s.detach_block(a3).unwrap();
        let db = s.detach_block(b2).unwrap();

        // Two main windows: each takes the detached windows that came from its tabs.
        assert_eq!(owned_detached(&s, a.window), vec![da.window, da3.window]);
        assert_eq!(owned_detached(&s, b.window), vec![db.window]);
        assert!(
            owned_detached(&s, da.window).is_empty(),
            "a detached window owns none"
        );
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert_eq!(p.detached, vec![da.window, da3.window]);
        assert_eq!(p.blocks, vec![a.block, a2, a3], "their blocks end too");
        assert!(!p.quits, "window b is left");
        assert_eq!(confirm_button(&p), "Alle schließen");
        // Closing a tab or a detached window takes no other windows along.
        let p = plan(&s, CloseTarget::Window(da.window)).unwrap();
        assert!(p.detached.is_empty() && !p.quits);
        assert_eq!(confirm_button(&p), "Schließen");

        // The origin tab moved to window b: so does the detached window.
        let (t2, _) = s.add_tab(a.window, None, term(), false).unwrap();
        s.move_tab_to_window(a.tab, b.window, 1).unwrap();
        assert_eq!(
            owned_detached(&s, b.window),
            vec![da.window, da3.window, db.window]
        );
        assert!(owned_detached(&s, a.window).is_empty());
        // Without its origin tab a detached window belongs to no window but the last one.
        s.close_tab(a.tab).unwrap();
        assert_eq!(owned_detached(&s, b.window), vec![db.window]);
        assert!(owned_detached(&s, a.window).is_empty());
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert!(p.detached.is_empty() && !p.quits);
        assert_eq!(confirm_button(&p), "Schließen");
        // The last main window takes all of them and ends the program.
        s.close_tab(t2).unwrap();
        assert!(s.window(a.window).is_none());
        assert!(closes_program(&s, b.window));
        let p = plan(&s, CloseTarget::Window(b.window)).unwrap();
        assert_eq!(p.detached, vec![da.window, da3.window, db.window]);
        assert!(p.quits);
        assert_eq!(confirm_button(&p), "Alle schließen");
        // Closing its last tab is closing the window.
        let p = plan(&s, CloseTarget::Tab(b.tab)).unwrap();
        assert_eq!(p.target, CloseTarget::Window(b.window));
        assert_eq!(p.detached.len(), 3);
        assert!(!closes_program(&s, da.window), "other windows are left");
        assert!(!closes_program(&s, WindowId(999)));
    }

    #[test]
    fn the_last_main_window_may_leave_its_detached_windows_open() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Right, term()).unwrap();
        let d = s.detach_block(a2).unwrap();
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert!(p.quits && asks_detached_choice(&p));
        assert_eq!(p.blocks, vec![a.block, a2], "all of them by default");
        // Closing the last tab is closing the window: the same question.
        let q = plan(&s, CloseTarget::Tab(a.tab)).unwrap();
        assert!(asks_detached_choice(&q));
        // Quitting the program and closing a block ask nothing of the kind.
        assert!(!asks_detached_choice(
            &plan(&s, CloseTarget::App(a.window)).unwrap()
        ));
        assert!(!asks_detached_choice(
            &plan(&s, CloseTarget::Block(a.block)).unwrap()
        ));
        // Answered "Alle Fenster schließen": not asked again.
        let mut all = p.clone();
        all.detached_asked = true;
        assert!(!asks_detached_choice(&all));
        assert!(all.quits && all.detached == vec![d.window]);
        // "Offen lassen": only the main window's blocks end, the program goes on.
        let k = keep_detached(&s, &p);
        assert_eq!(k.blocks, vec![a.block]);
        assert!(k.detached.is_empty() && !k.quits && k.keep_detached);
        assert!(!asks_detached_choice(&k));
        // Afterwards the detached window is the last one: closing it ends the program.
        s.close_window(a.window).unwrap();
        assert!(s.window(d.window).is_some());
        assert!(closes_program(&s, d.window));
        let last = plan(&s, CloseTarget::Window(d.window)).unwrap();
        assert!(last.quits && !asks_detached_choice(&last));
        // With a second main window the old question stays: no choice, they close along.
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let a2 = s.split_block(a.block, Direction::Right, term()).unwrap();
        s.detach_block(a2).unwrap();
        s.new_window(None, term());
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert!(!p.quits && !p.detached.is_empty() && !asks_detached_choice(&p));
    }

    #[test]
    fn without_detached_windows_closing_stays_as_before() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert!(p.detached.is_empty());
        assert!(p.quits);
        assert_eq!(confirm_button(&p), "Beenden");
        // A detached window left alone ends the program like any last window.
        let b = s.split_block(a.block, Direction::Right, term()).unwrap();
        let d = s.detach_block(b).unwrap();
        s.close_window(a.window).unwrap();
        assert!(closes_program(&s, d.window));
        assert!(plan(&s, CloseTarget::Window(d.window)).unwrap().quits);
    }

    #[test]
    fn list_of_windows_that_close_along() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let b = s.split_block(a.block, Direction::Right, term()).unwrap();
        s.new_window(None, term());
        s.detach_block(b).unwrap();
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert_eq!(
            detached_text(&p, &[("Editor".into(), "notes.md".into())]),
            "Mit diesem Fenster wird auch dieses abgedockte Fenster geschlossen:\n• Editor – notes.md"
        );
        let entries: Vec<(String, String)> = (0..6)
            .map(|i| ("Terminal".to_owned(), format!("pwsh {i}")))
            .chain([("Prozesse".to_owned(), "Prozesse".to_owned())])
            .collect();
        let t = detached_text(&p, &entries);
        assert!(
            t.starts_with("Mit diesem Fenster werden auch diese abgedockten"),
            "{t}"
        );
        assert!(
            t.contains("• Terminal – pwsh 5\n• Prozesse"),
            "all of them: {t}"
        );
        assert!(!t.contains("weitere"), "{t}");
        assert_eq!(plain_title("● alpha.txt"), "alpha.txt");
        assert_eq!(plain_title("pwsh"), "pwsh");
        let mut q = p.clone();
        q.quits = true;
        let t = detached_text(&q, &entries);
        assert!(
            t.starts_with(
                "Dies ist das letzte Hauptfenster. Diese abgedockten Fenster sind noch offen:"
            ),
            "{t}"
        );
        assert!(
            t.ends_with(
                "„Alle Fenster schließen“ beendet Tangram Terminal. „Abgedockte Fenster offen lassen“ schließt nur das Hauptfenster; Tangram Terminal läuft weiter, bis das letzte abgedockte Fenster geschlossen ist."
            ),
            "{t}"
        );
        // Running programs in these windows.
        let busy = vec![running(BlockId(1), "cmd", &["ping.exe"])];
        assert!(guard_text(&s, &p, &busy).starts_with("In diesen Fenstern läuft noch"));
    }

    #[test]
    fn kinds_of_blocks() {
        use tangram_layout::OpenFile;
        assert_eq!(kind_label(&term()), "Terminal");
        let ssh = BlockSpec::ssh_terminal("h");
        assert_eq!(kind_label(&ssh), "SSH");
        assert_eq!(kind_label(&BlockSpec::directory("C:\\")), "Verzeichnis");
        assert_eq!(kind_label(&BlockSpec::processes()), "Prozesse");
        let mut f = OpenFile::new("C:\\a.md");
        let file = BlockSpec::file(f.clone());
        assert_eq!(kind_label(&file), "Datei");
        f.view = FileView::Editor;
        let file = BlockSpec::file(f);
        assert_eq!(kind_label(&file), "Editor");
    }

    #[test]
    fn empty_tab_plan_has_no_blocks() {
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let (t2, b2) = s.add_tab(a.window, None, term(), false).unwrap();
        s.close_block(b2).unwrap();
        let p = plan(&s, CloseTarget::Tab(t2)).unwrap();
        assert!(p.blocks.is_empty());
    }

    fn running(block: BlockId, title: &str, programs: &[&str]) -> TermEntry {
        TermEntry {
            block,
            title: title.into(),
            activity: TermActivity::Running(programs.iter().map(|p| (*p).to_owned()).collect()),
        }
    }

    fn entry(block: BlockId, title: &str, activity: TermActivity) -> TermEntry {
        TermEntry {
            block,
            title: title.into(),
            activity,
        }
    }

    #[test]
    fn question_names_programs() {
        let mut s = Session::new();
        let a = s.new_window(Some("Build"), term());
        let (_, b2) = s.add_tab(a.window, None, term(), false).unwrap();
        let busy = vec![running(a.block, "Windows PowerShell", &["PING.EXE"])];
        let p = plan(&s, CloseTarget::Tab(a.tab)).unwrap();
        assert_eq!(
            guard_text(&s, &p, &busy),
            "Im Tab „Build“ läuft noch ein Programm:\n\
             • Windows PowerShell – PING.EXE\n\
             Tab schließen und das Programm beenden?"
        );
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        let two = vec![
            busy[0].clone(),
            entry(b2, "ssh: web", TermActivity::Unknown),
        ];
        assert_eq!(
            guard_text(&s, &p, &two),
            "In diesem Fenster laufen noch Programme:\n\
             • Windows PowerShell – PING.EXE\n\
             • ssh: web – möglicherweise läuft ein Programm\n\
             Tangram Terminal beenden? Die Programme werden dabei beendet."
        );
        assert_eq!(confirm_button(&p), "Beenden");
        s.new_window(None, term());
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert!(guard_text(&s, &p, &busy).ends_with("Fenster schließen und das Programm beenden?"));
        assert_eq!(confirm_button(&p), "Schließen");
        let many = vec![running(
            a.block,
            "sh",
            &["p0", "p1", "p2", "p3", "p4", "p5"],
        )];
        assert!(
            guard_text(&s, &p, &many).contains("• sh – p0, p1, p2 und 3 weitere"),
            "{}",
            guard_text(&s, &p, &many)
        );
    }

    #[test]
    fn long_titles_are_shortened_in_the_question() {
        assert_eq!(question_title("Windows PowerShell"), "Windows PowerShell");
        assert_eq!(question_title("● notes.md"), "notes.md");
        assert_eq!(question_title(r"C:\Windows\System32\cmd.exe"), "cmd.exe");
        assert_eq!(
            question_title(r"C:\Program Files\Tools\x.EXE - ping host"),
            "x.EXE …"
        );
        assert_eq!(question_title(r#""C:\Windows\cmd.exe""#), "cmd.exe");
        let long = "a".repeat(80);
        let q = question_title(&long);
        assert_eq!(q.chars().count(), QUESTION_TITLE_MAX);
        assert!(q.ends_with('…'));
        // Not a path: kept (only cut when long).
        assert_eq!(question_title("ssh: C:\\x"), "ssh: C:\\x");
    }

    #[test]
    fn always_lists_idle_terminals_too() {
        let mut s = Session::new();
        let a = s.new_window(Some("Dev"), term());
        let (t2, b2) = s.add_tab(a.window, Some("Zwei"), term(), false).unwrap();
        let b3 = s.split_block(b2, Direction::Right, term()).unwrap();
        let p = plan(&s, CloseTarget::Tab(t2)).unwrap();
        let idle = vec![entry(b2, "cmd", TermActivity::Idle)];
        assert_eq!(
            guard_text(&s, &p, &idle),
            "Im Tab „Zwei“ ist noch ein Terminal geöffnet:\n• cmd\nTab schließen?"
        );
        let mixed = vec![
            entry(b2, "cmd", TermActivity::Idle),
            running(b3, "PowerShell", &["vim.exe"]),
        ];
        assert_eq!(
            guard_text(&s, &p, &mixed),
            "Im Tab „Zwei“ sind noch Terminals geöffnet:\n\
             • cmd\n\
             • PowerShell – vim.exe\n\
             Tab schließen und das Programm beenden?"
        );
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        let both_idle = vec![
            entry(b2, "cmd", TermActivity::Idle),
            entry(b3, "pwsh", TermActivity::Idle),
        ];
        assert_eq!(
            guard_text(&s, &p, &both_idle),
            "In diesem Fenster sind noch Terminals geöffnet:\n• cmd\n• pwsh\nTangram Terminal beenden?"
        );
        s.new_window(None, term());
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert!(guard_text(&s, &p, &both_idle).ends_with("\nFenster schließen?"));
    }

    #[test]
    fn block_question_names_block_and_program() {
        let b = BlockId(1);
        assert_eq!(
            block_guard_text(&running(b, "PowerShell", &["PING.EXE"])),
            "In „PowerShell“ läuft noch „PING.EXE“. Trotzdem schließen?"
        );
        assert_eq!(
            block_guard_text(&running(b, "pwsh", &["ssh.exe", "git.exe"])),
            "In „pwsh“ laufen noch „ssh.exe“, „git.exe“. Trotzdem schließen?"
        );
        assert_eq!(
            block_guard_text(&entry(b, "ssh: web", TermActivity::Unknown)),
            "In „ssh: web“ läuft möglicherweise noch ein Programm. Trotzdem schließen?"
        );
        assert_eq!(
            block_guard_text(&entry(b, "cmd", TermActivity::Idle)),
            "Terminal „cmd“ schließen?"
        );
    }

    #[test]
    fn text_follows_the_language() {
        let en = |t: Text| t.resolve_in(Lang::En);
        let b = BlockId(1);
        assert_eq!(
            en(super::block_guard_text(&running(
                b,
                "PowerShell",
                &["PING.EXE"]
            ))),
            "“PING.EXE” is still running in “PowerShell”. Close anyway?"
        );
        let two = en(super::block_guard_text(&running(
            b,
            "pwsh",
            &["ssh.exe", "git.exe"],
        )));
        assert!(two.contains("are still running in “pwsh”"), "{two}");
        assert_eq!(
            en(super::block_guard_text(&entry(
                b,
                "cmd",
                TermActivity::Idle
            ))),
            "Close terminal “cmd”?"
        );
        let mut s = Session::new();
        let a = s.new_window(None, term());
        let d = s.split_block(a.block, Direction::Right, term()).unwrap();
        s.new_window(None, term());
        s.detach_block(d).unwrap();
        let p = plan(&s, CloseTarget::Window(a.window)).unwrap();
        assert_eq!(en(super::confirm_button(&p)), "Close all");
        let one = [(Text::data("Editor"), "notes.md".to_owned())];
        assert!(
            en(super::detached_text(&p, &one))
                .starts_with("Closing this window also closes this undocked window:")
        );
        let two = [
            (Text::data("Editor"), "a.md".to_owned()),
            (Text::data("Editor"), "b.md".to_owned()),
        ];
        assert!(
            en(super::detached_text(&p, &two))
                .starts_with("Closing this window also closes these undocked windows:")
        );
    }

    #[test]
    fn asking_depends_on_mode_and_activity() {
        use CloseTerminalGuard::{Always, Never, Running};
        let run = TermActivity::Running(vec!["PING.EXE".into()]);
        let cases = [
            (Never, TermActivity::Ended, false),
            (Never, TermActivity::Idle, false),
            (Never, run.clone(), false),
            (Never, TermActivity::Unknown, false),
            (Running, TermActivity::Ended, false),
            (Running, TermActivity::Idle, false),
            (Running, run.clone(), true),
            (Running, TermActivity::Unknown, true),
            (Always, TermActivity::Ended, false),
            (Always, TermActivity::Idle, true),
            (Always, run, true),
            (Always, TermActivity::Unknown, true),
        ];
        for (mode, activity, want) in cases {
            assert_eq!(asks(mode, &activity), want, "{mode:?} {activity:?}");
        }
    }

    #[test]
    fn local_shells_are_judged_by_their_children() {
        assert_eq!(local_activity(Some(Vec::new())), TermActivity::Idle);
        assert_eq!(
            local_activity(Some(vec!["PING.EXE".into()])),
            TermActivity::Running(vec!["PING.EXE".into()])
        );
        assert_eq!(local_activity(None), TermActivity::Unknown);
    }

    #[test]
    fn prompt_marks_decide_for_local_shells_together_with_children() {
        use PromptState::{Idle, Running, Unknown};
        let ping = || Some(vec!["PING.EXE".to_owned()]);
        let ran = TermActivity::Running(vec!["PING.EXE".into()]);
        let cmd = TermActivity::Running(Vec::new());
        // Without marks: as before.
        assert_eq!(
            local_activity_marked(Unknown, Some(Vec::new())),
            TermActivity::Idle
        );
        assert_eq!(local_activity_marked(Unknown, ping()), ran);
        assert_eq!(local_activity_marked(Unknown, None), TermActivity::Unknown);
        // A built-in without a process (`Start-Sleep`): only the mark shows it.
        assert_eq!(local_activity_marked(Running, Some(Vec::new())), cmd);
        assert_eq!(local_activity_marked(Running, None), cmd);
        // Children win over an idle mark (a program started from the prompt, stale marks).
        assert_eq!(local_activity_marked(Idle, ping()), ran);
        assert_eq!(local_activity_marked(Running, ping()), ran);
        // Idle mark: idle, even if the process table is unreadable.
        assert_eq!(
            local_activity_marked(Idle, Some(Vec::new())),
            TermActivity::Idle
        );
        assert_eq!(local_activity_marked(Idle, None), TermActivity::Idle);
        assert!(cmd.busy());
    }

    #[test]
    fn prompt_marks_decide_for_remote_shells_before_the_screen() {
        use PromptState::{Idle, Running, Unknown};
        let line = |alt: bool, text: &str| InputLine {
            alt_screen: alt,
            before_cursor: text.into(),
        };
        // Marks decide even where the screen would not look like a prompt (or does).
        assert_eq!(remote_activity(Idle, &line(false, "")), TermActivity::Idle);
        assert_eq!(
            remote_activity(Running, &line(false, "u@h:~$ ")),
            TermActivity::Running(Vec::new())
        );
        // A full-screen program (vim) shows an idle mark of the shell below it as stale.
        assert_eq!(
            remote_activity(Idle, &line(true, "")),
            TermActivity::Unknown
        );
        // No marks: the screen heuristic.
        assert_eq!(
            remote_activity(Unknown, &line(false, "u@h:~$ ")),
            TermActivity::Idle
        );
        assert_eq!(
            remote_activity(Unknown, &line(false, "")),
            TermActivity::Unknown
        );
    }

    #[test]
    fn a_command_without_a_process_has_its_own_wording() {
        let mut s = Session::new();
        let a = s.new_window(Some("Build"), term());
        let e = running(a.block, "Windows PowerShell", &[]);
        assert_eq!(
            block_guard_text(&e),
            "In „Windows PowerShell“ läuft noch ein Befehl. Trotzdem schließen?"
        );
        let p = plan(&s, CloseTarget::Tab(a.tab)).unwrap();
        let text = guard_text(&s, &p, &[e]);
        assert!(
            text.contains("• Windows PowerShell – läuft ein Befehl"),
            "{text}"
        );
        assert!(text.contains("läuft noch ein Programm"), "{text}");
    }

    #[test]
    fn prompts_are_recognised_on_the_screen() {
        let prompts = [
            "user@host:~$ ",
            "root@host:/etc# ",
            "$ ",
            "host% ",
            "~/src ❯ ",
            "PS C:\\Users\\x> ",
            "PS /home/x> ",
            "C:\\Users\\x>",
            "  user@host:~$ ",
        ];
        for p in prompts {
            assert!(looks_like_prompt(p), "{p:?}");
        }
        let not_prompts = [
            "",
            "          ",
            "64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=0.03 ms",
            "Password: ",
            "[sudo] password for x: ",
            "user@host:~$ ls -l",
            "user@host:~$  ",
            ">>> ",
            "> ",
            "mysql> ",
            "  45% ",
            "[#####",
            "Weiter? [J/n] ",
        ];
        for p in not_prompts {
            assert!(!looks_like_prompt(p), "{p:?}");
        }
    }

    #[test]
    fn remote_shells_are_judged_by_the_screen() {
        let line = |alt: bool, text: &str| InputLine {
            alt_screen: alt,
            before_cursor: text.into(),
        };
        assert_eq!(screen_activity(&line(false, "u@h:~$ ")), TermActivity::Idle);
        assert_eq!(screen_activity(&line(false, "")), TermActivity::Unknown);
        assert_eq!(
            screen_activity(&line(true, "u@h:~$ ")),
            TermActivity::Unknown
        );
        assert_eq!(screen_activity(&line(false, ">>> ")), TermActivity::Unknown);
    }
}
