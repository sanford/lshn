//! The interactive reader: stories on the left, the selected one on the
//! right (title, article, then comments), and the story full screen.

mod act;
mod compose;
mod copy;
mod menu;
mod mouse;
mod nav;
mod outline;
mod picker;
mod themes;

use crate::article::{Article, Source};
use crate::doc::Doc;
use crate::fetch::{self, Done, Fetcher, Got, Job, Waiting};
use crate::hn::{self, Comment, Feed, Story, User};
use crate::omarchy::Follow;
use crate::store::{self, Cache, Marked, Seen, SeenStore};
use crate::story::{self, Comments};
use crate::theme::{Choice, Mode, Theme};
use crate::{safe, wrap};
use image::DynamicImage;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Padding, Paragraph};
use ratatui::{DefaultTerminal, Frame};
use ratatui_image::picker::Picker;
use std::collections::{HashMap, HashSet};
use std::io;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often to draw with nothing new to show: the ages, in minutes, go on.
const REDRAW: Duration = Duration::from_secs(60);

/// Stories fetched ahead of the selection, so the list fills in before
/// it's scrolled to.
const LIST_AHEAD: usize = 40;
/// Stories either side of the selection whose article and comments are
/// fetched ahead, so they're there when selected.
const PREFETCH_BEHIND: usize = 2;
const PREFETCH_AHEAD: usize = 5;
/// A terminal this wide shows the list beside the story, whether previewing
/// it or reading it after `Tab`; narrower, there's only room for one pane.
const WIDE: u16 = 80;
/// How long the picture waits for scrolling to stop before it's drawn.
const FIGURE_SETTLE: Duration = Duration::from_millis(150);

/// How stories are shown.
pub struct Settings {
    /// The widest to wrap text.
    pub max_width: Option<usize>,
    /// Scroll and click with the mouse. (Selecting text then needs a
    /// modifier key in most terminals.)
    pub mouse: bool,
    /// Open stories with the outline pane beside them.
    pub outline: bool,
    /// How many lines `j` and `k` scroll.
    pub scroll: usize,
    /// Show articles' first pictures.
    pub images: bool,
    /// Draw stories' titles big, where the terminal can.
    pub big_titles: bool,
    /// The theme asked for, by flag or config.
    pub choice: Choice,
    /// Colors come from Omarchy's theme, and follow it.
    pub omarchy: bool,
    /// The list to start with.
    pub feed: Feed,
    /// Sites and words whose stories aren't listed.
    pub mute: Vec<String>,
    /// A story, comment or someone's page to open at the start.
    pub open: Option<crate::hn::Link>,
    /// Your username, from the config, for the replies to you.
    pub user: Option<String>,
}

/// A symbol no cell drawn has: see `frame`.
const NOT_ON_SCREEN: &str = "\u{FFFF}";

pub fn run(theme: Theme, settings: Settings) -> io::Result<()> {
    // Previewing `auto` in the theme picker needs the terminal's background,
    // and it can't be asked once the screen is ours.
    let terminal_dark = match settings.choice {
        Choice::Mode(Mode::Auto) if !settings.omarchy => theme.dark,
        _ if theme.color && !settings.omarchy => crate::theme::detect_dark(),
        _ => true,
    };
    let dir = store::dir();
    let cache = Cache::new(dir.as_deref());
    cache.prune();
    let seen = SeenStore::load(dir.as_deref(), now());
    let saved = Marked::load(dir.as_deref(), "saved", None, now());
    let hid = Marked::load(dir.as_deref(), "hidden", Some(store::KEEP_HIDDEN), now());
    let mut app = App::new(theme, settings.max_width, Fetcher::start(cache), seen);
    app.choice = settings.choice;
    app.terminal_dark = terminal_dark;
    if settings.omarchy {
        app.follow = Follow::start();
    }
    app.omarchy = settings.omarchy;
    app.mouse_on = settings.mouse;
    app.outline_pane = settings.outline;
    app.scroll = settings.scroll;
    app.mute = settings.mute;
    app.saved = saved;
    app.hid = hid;
    app.me = settings.user;
    // Whether there are new replies, for the header: if who you are is
    // known without the keyring, which may ask to be unlocked.
    if let Some(me) = app.known_me() {
        app.send(Job::Replies(me), false);
    }
    app.open_feed(settings.feed);
    if let Some(link) = settings.open {
        app.open_hn(link);
    }
    let mut terminal = ratatui::init();
    if settings.images {
        app.picker = picker();
        if let Some(picker) = &app.picker {
            let cell = picker.font_size();
            crate::figure::set_cell(cell.width, cell.height);
        }
    }
    if settings.big_titles && crate::sizing::detect() {
        crate::sizing::enable();
    }
    // A terminal may print some of the questions it doesn't know: draw the
    // whole screen afresh over them.
    terminal.clear()?;
    set_mouse(app.mouse_on, true);
    set_paste(true);
    if app.mouse_on {
        // ratatui's panic hook restores the terminal, but doesn't know
        // about the mouse: turn it off first, or the shell gets mouse codes.
        let restore = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            set_mouse(true, false);
            restore(info);
        }));
    }
    set_title_kept(true);
    let result = app.run(&mut terminal);
    set_mouse(app.mouse_on, false);
    set_paste(false);
    set_title_kept(false);
    ratatui::restore();
    result
}

/// Keeps the window's title as it was, to put back when lshn's done with
/// it (`on` false), as xterm's way of saving it has terminals do. Done with,
/// lshn's progress goes too.
fn set_title_kept(on: bool) {
    let mut out = io::stdout();
    let code = if on { "\x1b[22;0t" } else { "\x1b[23;0t" };
    let _ = io::Write::write_all(&mut out, code.as_bytes());
    if !on && shows_progress() {
        let _ = io::Write::write_all(&mut out, b"\x1b]9;4;0;\x07");
    }
    let _ = io::Write::flush(&mut out);
}

/// Whether the terminal shows progress in its tab (ConEmu's OSC 9;4).
/// Only those known to: to others (Kitty, older iTerm2s) an OSC 9 is a
/// notification, to pop up on the desktop.
fn shows_progress() -> bool {
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    if std::env::var_os("WT_SESSION").is_some() || std::env::var_os("ConEmuPID").is_some() {
        return true;
    }
    if var("TERM").contains("ghostty") || var("TERM_PROGRAM") == "ghostty" {
        return true;
    }
    // iTerm2 from 3.6.
    if var("TERM_PROGRAM") == "iTerm.app" {
        let version: Vec<u32> = var("TERM_PROGRAM_VERSION")
            .split('.')
            .map_while(|n| n.parse().ok())
            .collect();
        return version.as_slice() >= [3, 6].as_slice();
    }
    false
}

/// How the terminal can draw pictures, and its cell size in pixels. Asked
/// after the screen's ours and before reading keys, and briefly: a terminal
/// that doesn't answer holds up the start, and whatever's typed meanwhile is
/// lost. tmux passes on neither the question nor pictures, unless set up
/// to, so there it's half blocks without asking.
fn picker() -> Option<Picker> {
    use ratatui_image::picker::cap_parser::QueryStdioOptions;
    use ratatui_image::picker::{Capability, ProtocolType};
    if std::env::var_os("TMUX").is_some() {
        return Some(Picker::halfblocks());
    }
    let mut picker = Picker::from_query_stdio_with_options(QueryStdioOptions {
        timeout_ms: 250,
        ..QueryStdioOptions::default()
    })
    .ok()?;
    // A terminal that names itself in TERM is that one: Kitty, say,
    // started from iTerm2 inherits iTerm2's TERM_PROGRAM and LC_TERMINAL.
    // What it said it can do stands.
    if own_term() {
        return Some(picker);
    }
    // Which terminal this is. iTerm2's variables outlive it: a terminal
    // started from iTerm2 (Terminal.app, say) inherits its LC_TERMINAL, so
    // that only counts when nothing else says (over ssh, say).
    let program = std::env::var("TERM_PROGRAM").ok();
    let iterm = match &program {
        Some(p) => p.contains("iTerm"),
        None => std::env::var("LC_TERMINAL").is_ok_and(|v| v.contains("iTerm")),
    };
    if iterm {
        // iTerm2 says it can do Sixel too, and that's what gets picked. Newer
        // ones draw Kitty's, sent once and then only placed, so they move
        // with the text; in older ones, its own are what it draws best.
        let kitty = picker.capabilities().contains(&Capability::Kitty);
        picker.set_protocol_type(if kitty {
            ProtocolType::Kitty
        } else {
            ProtocolType::Iterm2
        });
    } else if picker.protocol_type() == ProtocolType::Iterm2
        && program.is_some_and(|p| !ITERM_LIKE.iter().any(|t| p.contains(t)))
    {
        // Guessed from iTerm2's leftover variables, in a terminal that says
        // it's something else.
        return None;
    }
    Some(picker)
}

/// Whether the terminal says which it is in TERM, or as Kitty does, a
/// variable of its own: then TERM_PROGRAM may be another's, inherited.
fn own_term() -> bool {
    let term = std::env::var("TERM").unwrap_or_default();
    ["kitty", "ghostty", "wezterm"]
        .iter()
        .any(|t| term.contains(t))
        || std::env::var_os("KITTY_WINDOW_ID").is_some()
}

/// Terminals that draw iTerm2's pictures, by what they call themselves in
/// `TERM_PROGRAM`: those ratatui-image counts.
const ITERM_LIKE: &[&str] = &[
    "iTerm",
    "WezTerm",
    "mintty",
    "vscode",
    "Tabby",
    "Hyper",
    "rio",
    "Bobcat",
    "WarpTerminal",
];

/// Stops lshn, as Ctrl-Z does outside raw mode, till the shell continues it
/// with `fg`.
fn stop() {
    #[cfg(unix)]
    // SAFETY: raise only sends a signal to this process.
    unsafe {
        libc::raise(libc::SIGTSTP);
    }
}

/// Asks the terminal to send what's pasted as one piece (bracketed paste),
/// rather than as keys, or not.
fn set_paste(on: bool) {
    use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
    use ratatui::crossterm::execute;
    let _ = if on {
        execute!(io::stdout(), EnableBracketedPaste)
    } else {
        execute!(io::stdout(), DisableBracketedPaste)
    };
}

/// Turns mouse reporting on or off, if lshn uses the mouse.
fn set_mouse(used: bool, on: bool) {
    use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
    use ratatui::crossterm::execute;
    if used {
        let _ = if on {
            execute!(io::stdout(), EnableMouseCapture)
        } else {
            execute!(io::stdout(), DisableMouseCapture)
        };
    }
}

/// What a click in the header does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderHit {
    /// `lshn`: back to the list.
    Home,
    /// A tab: what its key does.
    Key(char),
    /// `esc Back`: back where the last link was followed from.
    Back,
}

#[derive(PartialEq, Eq)]
enum Focus {
    List,
    Reader,
}

/// What's been asked of the fetcher, so nothing's asked twice.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Asked {
    Feed(Feed),
    Story(u64),
    Thread(u64),
    Article(Source),
    Figure(Source, usize),
}

/// A story that passes the filter, with the positions of the matched
/// characters in its title.
struct Shown {
    id: u64,
    hits: Vec<u32>,
}

/// A story's document: the list's preview, or the full one.
type DocKey = (u64, bool);

struct App {
    theme: Rc<Theme>,
    /// The theme shown: what was asked for, or what's being previewed.
    choice: Choice,
    /// The theme and choice from before the theme picker opened, while it's
    /// open.
    theme_before: Option<(Rc<Theme>, Choice)>,
    terminal_dark: bool,
    omarchy: bool,
    follow: Option<Follow>,
    max_width: Option<usize>,

    fetcher: Fetcher,
    asked: HashSet<Asked>,
    /// Jobs asked for and not yet back.
    waiting: Waiting,
    feed: Feed,
    /// A search of HN, whose results are the list instead of the feed's.
    search: Option<hn::Search>,
    /// The list's stories, in order, once it's loaded.
    ids: Option<Vec<u64>>,
    feed_error: Option<String>,
    stories: HashMap<u64, Story>,
    /// Stories that couldn't be loaded, or are dead or deleted.
    gone: HashSet<u64>,
    /// Sites and words whose stories aren't listed.
    mute: Vec<String>,
    /// Stories saved to read later, and hidden from the lists.
    saved: Marked,
    hid: Marked,
    /// The hidden stories are listed, to bring them back.
    show_hidden: bool,
    /// Your username, from the config.
    me: Option<String>,
    /// The replies to someone (you), and who.
    replies: Option<Result<crate::hn::Replies, String>>,
    replies_for: Option<String>,
    /// The newest reply to you seen before, and the one the replies page
    /// marks new from: the same, until it's been shown.
    replies_seen: u64,
    replies_mark: u64,
    threads: HashMap<u64, Result<Vec<Comment>, String>>,
    articles: HashMap<Source, Article>,
    /// Articles' pictures, by whose article and place in it.
    figures: HashMap<(Source, usize), DynamicImage>,
    /// Articles whose every picture has been asked for, not just the first.
    pictured: HashSet<Source>,
    /// Comments folded to their header, by id.
    folded: HashSet<u64>,
    /// How the terminal draws pictures, once asked; `None` if it isn't to.
    picker: Option<Picker>,
    /// The story's pictures made ready to draw, by story, picture, columns
    /// and rows.
    drawn: HashMap<(Source, usize, usize, usize), crate::figure::Drawn>,
    /// Pictures to send the terminal, or free, after this frame.
    to_send: Vec<String>,
    /// Where the pictures were last put (story, how far it's scrolled),
    /// and when they moved.
    figure_at: Option<(Source, usize)>,
    figure_moved: Option<Instant>,
    /// Moving fast: an older iTerm2's pictures are soft till it stops.
    figure_moving: bool,
    docs: HashMap<DocKey, Doc>,
    users: HashMap<String, Result<User, String>>,
    page_docs: HashMap<nav::Page, Doc>,
    /// A page shown in the reader in place of the story.
    page: Option<nav::Page>,
    /// What the terminal's been told: its window's title, and whether
    /// something's loading.
    told: Option<(String, bool)>,
    /// Where following links came from, to go back to.
    history: Vec<nav::Back>,
    /// Pages opened in the browser this time, whose links are dimmed.
    visited: HashSet<String>,
    /// A story an HN link was followed to, to open once it's loaded.
    opening: Option<u64>,
    /// The comment to go to in the story being opened.
    opening_at: Option<u64>,
    /// Whether you're logged in to HN.
    auth: act::Auth,
    /// What's waiting for you to log in.
    pending: Option<act::Action>,
    /// A reply to write in the editor, once the key's handled.
    editing: Option<Box<act::Compose>>,
    /// The draft of a reply being posted, to delete once it is.
    posting: Option<std::path::PathBuf>,
    /// The stories you've read, and how much of each thread you'd seen.
    seen: SeenStore,
    /// For the story being read: the newest comment seen before it was
    /// opened, so what's new stays marked while it's read, though `seen`
    /// has moved on.
    marks: HashMap<u64, Option<u64>>,

    filter: String,
    typing: bool,
    matcher: Matcher,
    shown: Vec<Shown>,
    list: ListState,
    /// Rows the list has room for (a story can take more than one).
    list_rows: usize,
    /// How many rows each story in the list took, at the last draw.
    list_heights: Vec<usize>,
    /// Where the list's rows were drawn (empty when it isn't shown).
    list_area: Rect,

    focus: Focus,
    /// The story open full screen.
    reading: Option<u64>,
    /// Keep the list on screen while reading.
    list_in_reader: bool,
    /// The story selected when the reader was left for the list.
    left_on: Option<u64>,
    /// What clicking the header does, at the last draw: its row, and the
    /// columns of `lshn`, of each tab and of `esc Back`, with what each
    /// does.
    header_hits: (u16, Vec<(u16, u16, HeaderHit)>),
    /// Whether a story's been chosen in the list since it opened: till
    /// then, a newer list (fetched, after the cached one) starts at the top.
    chose: bool,
    /// The width stories and the list share, at the last draw.
    body_width: u16,
    /// Where `C` came to the comments from, to go back to.
    before_comments: HashMap<DocKey, usize>,
    /// Show the outline pane beside the story while reading.
    outline_pane: bool,
    /// How many lines `j` and `k` scroll.
    scroll: usize,
    /// Where the outline pane's rows were drawn (empty when it isn't shown).
    outline_area: Rect,
    outline_list: ListState,
    /// The outline pane has the keyboard: the heading selected in it, and
    /// where the document was when it took the keyboard.
    outline_focus: Option<(usize, usize)>,
    /// Text typed after `/` in the outline, narrowing its headings.
    outline_filter: Option<String>,
    /// `o` opened the pane just while it has the keyboard.
    outline_temporary: bool,
    help: bool,
    /// A prompt or popup that has the keyboard.
    prompt: Option<nav::Prompt>,
    /// The last search of a document, for `C-s` on an empty prompt.
    last_search: String,
    /// A message for the footer, until the next key.
    flash: Option<String>,
    /// The mouse is in use.
    mouse_on: bool,
    /// The left button, while it's down on the text.
    press: Option<mouse::Press>,
    /// The last click on the text, to count two or three in a row.
    click: Option<mouse::Click>,
    /// Where a drag is held past the edge of the text, which scrolls on.
    drag_edge: Option<(u16, u16)>,
    /// Ctrl-Z was pressed: stop, once the key's handled.
    suspend: bool,
    /// Where big titles were drawn last frame.
    big_drawn: Vec<Rect>,
    /// Draw the screen again from scratch.
    redraw: bool,
}

impl App {
    fn new(theme: Theme, max_width: Option<usize>, fetcher: Fetcher, seen: SeenStore) -> App {
        App {
            theme: Rc::new(theme),
            choice: Choice::Mode(Mode::Auto),
            theme_before: None,
            terminal_dark: true,
            omarchy: false,
            follow: None,
            max_width,
            fetcher,
            asked: HashSet::new(),
            visited: HashSet::new(),
            waiting: Waiting::default(),
            feed: Feed::Top,
            search: None,
            ids: None,
            feed_error: None,
            stories: HashMap::new(),
            gone: HashSet::new(),
            mute: Vec::new(),
            saved: Marked::load(None, "saved", None, 0),
            hid: Marked::load(None, "hidden", None, 0),
            show_hidden: false,
            me: None,
            replies: None,
            replies_for: None,
            replies_seen: 0,
            replies_mark: 0,
            threads: HashMap::new(),
            articles: HashMap::new(),
            figures: HashMap::new(),
            pictured: HashSet::new(),
            folded: HashSet::new(),
            picker: None,
            drawn: HashMap::new(),
            to_send: Vec::new(),
            figure_at: None,
            figure_moved: None,
            figure_moving: false,
            docs: HashMap::new(),
            users: HashMap::new(),
            page_docs: HashMap::new(),
            page: None,
            told: None,
            history: Vec::new(),
            opening: None,
            opening_at: None,
            auth: act::Auth::Unknown,
            pending: None,
            editing: None,
            posting: None,
            seen,
            marks: HashMap::new(),
            filter: String::new(),
            typing: false,
            matcher: Matcher::new(Config::DEFAULT),
            shown: Vec::new(),
            list: ListState::default(),
            list_rows: 0,
            list_heights: Vec::new(),
            list_area: Rect::default(),
            focus: Focus::List,
            reading: None,
            list_in_reader: false,
            left_on: None,
            header_hits: (0, Vec::new()),
            chose: false,
            body_width: 0,
            before_comments: HashMap::new(),
            outline_pane: false,
            scroll: 2,
            outline_area: Rect::default(),
            outline_list: ListState::default(),
            outline_focus: None,
            outline_filter: None,
            outline_temporary: false,
            help: false,
            prompt: None,
            last_search: String::new(),
            flash: None,
            mouse_on: false,
            press: None,
            click: None,
            drag_edge: None,
            suspend: false,
            big_drawn: Vec::new(),
            redraw: false,
        }
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        // Something's changed since the last frame. Drawing only then keeps
        // an idle lshn from using the processor, or an SSH connection.
        let mut stale = true;
        let mut drawn = Instant::now();
        let mut spun = None;
        loop {
            stale |= self.receive();
            if let Some(draft) = self.editing.take() {
                self.edit_reply(terminal, draft)?;
                stale = true;
            }
            stale |= self.restyle();
            self.preview_theme();
            self.prefetch();
            stale |= self.drag_on();
            // While something's fetched, a spinner turns.
            let spin = self.waiting.any().then(fetch::spinner);
            stale |= std::mem::replace(&mut spun, spin) != spin;
            // And now and then, to keep the ages current.
            stale |= self.figure_moving || drawn.elapsed() >= REDRAW;
            if std::mem::take(&mut stale) {
                self.frame(terminal)?;
                drawn = Instant::now();
            }
            // While fetching, wake up often to show what's come; otherwise
            // now and then, for the theme and the ages.
            let wait = if self.waiting.any() || self.figure_moving {
                Duration::from_millis(30)
            } else if self.drag_edge.is_some() {
                Duration::from_millis(50)
            } else {
                Duration::from_secs(1)
            };
            if !event::poll(wait)? {
                continue;
            }
            // Everything that's waiting, then one frame: a key held down
            // doesn't queue up frames to catch up on.
            loop {
                let event = event::read()?;
                // The mouse only moving over it changes nothing.
                stale |= !matches!(&event, Event::Mouse(m) if m.kind == MouseEventKind::Moved);
                match event {
                    Event::Key(key) if key.kind == KeyEventKind::Press && self.key(key) => {
                        return Ok(());
                    }
                    Event::Mouse(m) => {
                        // A press or the wheel, not the button coming up
                        // after a click, which would clear what it said.
                        if !matches!(
                            m.kind,
                            MouseEventKind::Up(_) | MouseEventKind::Moved | MouseEventKind::Drag(_)
                        ) {
                            self.flash = None;
                        }
                        self.mouse(m);
                    }
                    Event::Paste(text) => self.paste(&text),
                    _ => {} // Resizes redraw at the top of the loop.
                }
                if self.editing.is_some() || self.suspend || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
            if std::mem::take(&mut self.suspend) {
                self.hand_over(terminal, stop)?;
                stale = true;
            }
        }
    }

    /// Draws the screen, all at once: without that, a terminal can show a
    /// frame half drawn, which shows most while pictures scroll. When big
    /// titles have moved, draws it again from scratch, since the terminal
    /// clears the whole of one when any of it is written over.
    fn frame(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
        use ratatui::crossterm::{execute, queue};
        queue!(io::stdout(), BeginSynchronizedUpdate)?;
        terminal.draw(|f| self.draw(f))?;
        if std::mem::take(&mut self.redraw) {
            // Every cell again, but without clearing the screen: that would
            // take Kitty's pictures with it, which are sent only once. What
            // ratatui takes to be on screen is made something that never
            // is, so nothing is left out as unchanged.
            terminal.swap_buffers();
            for cell in &mut terminal.current_buffer_mut().content {
                cell.set_symbol(NOT_ON_SCREEN);
            }
            terminal.swap_buffers();
            terminal.draw(|f| self.draw(f))?;
        }
        // Kitty's pictures, sent once whatever is drawn over them: shown
        // with the rest when the update ends.
        let mut out = io::stdout();
        for send in self.to_send.drain(..) {
            io::Write::write_all(&mut out, send.as_bytes())?;
        }
        execute!(out, EndSynchronizedUpdate)?;
        self.tell_terminal();
        Ok(())
    }

    /// Tells the terminal what's on screen, for its window's title, and
    /// whether something's loading, for those that show that in their tab.
    fn tell_terminal(&mut self) {
        let now = (self.window_title(), self.loading());
        if self.told.as_ref() == Some(&now) {
            return;
        }
        let mut out = io::stdout();
        if self.told.as_ref().is_none_or(|(title, _)| *title != now.0) {
            let title: String = now.0.chars().filter(|&c| !safe::is_unsafe(c)).collect();
            let _ =
                ratatui::crossterm::execute!(out, ratatui::crossterm::terminal::SetTitle(title));
        }
        if self.told.as_ref().map(|(_, l)| *l) != Some(now.1) && shows_progress() {
            // Busy for as long as it takes, or not.
            let state = if now.1 { 3 } else { 0 };
            let _ = io::Write::write_all(&mut out, format!("\x1b]9;4;{state};\x07").as_bytes());
            let _ = io::Write::flush(&mut out);
        }
        self.told = Some(now);
    }

    /// The window's title: the story or page being read, or the list.
    fn window_title(&self) -> String {
        let reading = self.focus == Focus::Reader;
        let title = match &self.page {
            Some(nav::Page::User(name)) if reading => name.clone(),
            Some(nav::Page::Replies) if reading => "Replies".into(),
            Some(nav::Page::Web(url)) if reading => {
                match self.articles.get(&Source::Page(url.clone())) {
                    Some(crate::article::Article::Text { title, .. }) if !title.is_empty() => {
                        title.clone()
                    }
                    _ => hn::domain(url).unwrap_or_else(|| url.clone()),
                }
            }
            _ if reading => match self.reading.and_then(|id| self.stories.get(&id)) {
                Some(story) => story.title.clone(),
                None => String::new(),
            },
            _ => String::new(),
        };
        if title.is_empty() {
            match &self.search {
                Some(search) => format!("lshn · “{}”", search.query),
                None => format!("lshn · {}", self.feed.name()),
            }
        } else {
            format!("{title} · lshn")
        }
    }

    /// Whether what's wanted now is still coming: the list, a story
    /// being opened, or the article on screen.
    fn loading(&self) -> bool {
        let article = self.current_source().is_some_and(|source| {
            !self.articles.contains_key(&source)
                && self.asked.contains(&Asked::Article(source.clone()))
        });
        self.ids.is_none() && self.feed_error.is_none() || self.opening.is_some() || article
    }

    /// Gives the terminal back as it was while `f` runs, then takes it
    /// again. Its pictures are gone with the screen: they're sent again.
    fn hand_over<T>(
        &mut self,
        terminal: &mut DefaultTerminal,
        f: impl FnOnce() -> T,
    ) -> io::Result<T> {
        set_mouse(self.mouse_on, false);
        set_paste(false);
        set_title_kept(false);
        ratatui::restore();
        let result = f();
        *terminal = ratatui::init();
        set_title_kept(true);
        self.told = None;
        set_mouse(self.mouse_on, true);
        set_paste(true);
        terminal.clear()?;
        let forgotten = self.drawn.drain().filter_map(|(_, drawn)| drawn.forget());
        self.to_send.extend(forgotten);
        Ok(result)
    }

    /// Hands the fetcher a job, counting it until it's done.
    fn send(&mut self, job: Job, urgent: bool) {
        self.waiting.start(job.kind());
        self.fetcher.push(job, urgent);
    }

    /// Asks the fetcher for something, unless it's been asked already.
    fn ask(&mut self, what: Asked, job: Job, urgent: bool) {
        if self.asked.insert(what) {
            self.send(job, urgent);
        } else if urgent {
            // Maybe still waiting behind prefetches: move it up.
            self.fetcher.hurry(&job);
        }
    }

    fn open_feed(&mut self, feed: Feed) {
        self.feed = feed;
        self.search = None;
        self.ids = None;
        self.feed_error = None;
        self.filter.clear();
        self.typing = false;
        if feed == Feed::Saved {
            self.ids = Some(self.saved.newest_first());
        } else {
            self.asked.remove(&Asked::Feed(feed));
            self.ask(Asked::Feed(feed), Job::Feed(feed), true);
        }
        self.chose = false;
        self.refresh();
        self.list.select(None);
        *self.list.offset_mut() = 0;
    }

    /// Lists the stories a search finds.
    fn search_hn(&mut self, search: hn::Search) {
        self.search = Some(search.clone());
        self.ids = None;
        self.feed_error = None;
        self.filter.clear();
        self.typing = false;
        self.focus = Focus::List;
        self.send(Job::Search(search), true);
        self.chose = false;
        self.refresh();
        self.list.select(None);
        *self.list.offset_mut() = 0;
    }

    /// What the list is: a feed's name, or "Search".
    fn list_name(&self) -> &'static str {
        match self.search {
            Some(_) => "Search",
            None => self.feed.name(),
        }
    }

    /// Fetches everything again, keeping what's shown until it's replaced.
    /// Articles don't change, so they stay.
    fn reload(&mut self) {
        self.asked.retain(|a| matches!(a, Asked::Article(_)));
        self.gone.clear();
        match self.search.clone() {
            Some(search) => self.send(Job::Search(search), true),
            None if self.feed == Feed::Saved => {
                self.ids = Some(self.saved.newest_first());
                self.refresh();
            }
            None => {
                let feed = self.feed;
                self.ask(Asked::Feed(feed), Job::Feed(feed), true);
            }
        }
        self.flash = Some(format!("Reloading {}…", self.list_name()));
    }

    /// Takes in whatever the fetcher has sent back. A cached copy shows
    /// until the fetched one replaces it; if fetching fails, the cached
    /// copy stays. Returns whether there was anything.
    fn receive(&mut self) -> bool {
        let mut news = false;
        let mut list_changed = false;
        while let Ok(Done { got, last }) = self.fetcher.done.try_recv() {
            news = true;
            if last {
                self.waiting.finish(got.kind());
            }
            match got {
                Got::Feed(feed, result) if feed == self.feed && self.search.is_none() => {
                    match result {
                        Ok(ids) => {
                            self.ids = Some(ids);
                            self.feed_error = None;
                        }
                        Err(e) if self.ids.is_some() => {
                            self.flash = Some(format!("Showing the list from before: {e}"));
                        }
                        Err(e) => self.feed_error = Some(e),
                    }
                    list_changed = true;
                }
                Got::Feed(..) => {}
                Got::Search(search, result) if self.search.as_ref() == Some(&search) => {
                    match result {
                        Ok(ids) => self.ids = Some(ids),
                        Err(e) => self.feed_error = Some(e),
                    }
                    list_changed = true;
                }
                Got::Search(..) => {}
                // A link to an HN item that isn't a story: a comment, say.
                Got::Story(id, Ok(story)) if story.title.is_empty() => {
                    if self.opening == Some(id) && last {
                        if story.parent.is_some() {
                            // A comment: to its story, and there to it.
                            self.send(Job::StoryOf(id), true);
                        } else {
                            self.opening = None;
                            self.open_outside(&crate::hn::item_url(id));
                        }
                    }
                }
                Got::StoryOf(comment, result) if self.opening == Some(comment) => {
                    self.opening = None;
                    match result {
                        Ok(story) => self.open_comment(story, comment),
                        Err(e) => self.flash = Some(format!("Couldn't open it: {e}")),
                    }
                }
                Got::StoryOf(..) => {}
                Got::Story(id, Ok(story)) if !story.dead && !story.deleted => {
                    self.stories.insert(id, story);
                    if self.opening == Some(id) {
                        self.opening = None;
                        self.flash = None;
                        self.open_story_page(id);
                        if let Some(comment) = self.opening_at.take() {
                            self.doc((id, false)).go_to_comment(comment);
                        }
                    }
                    self.rebuild(id);
                    if self.reading == Some(id) {
                        self.note_seen(id);
                    }
                    list_changed = true;
                }
                Got::Story(id, Err(e)) if self.opening == Some(id) && last => {
                    self.opening = None;
                    self.flash = Some(format!("Couldn't open it: {e}"));
                }
                Got::Story(id, Err(_)) if self.stories.contains_key(&id) => {}
                Got::Story(id, _) => {
                    self.gone.insert(id);
                    list_changed = true;
                }
                Got::Thread(id, Err(_)) if matches!(self.threads.get(&id), Some(Ok(_))) => {}
                Got::Thread(id, result) => {
                    self.threads.insert(id, result);
                    self.rebuild(id);
                    if last {
                        self.missing_comment(id);
                    }
                    if self.reading == Some(id) {
                        self.note_seen(id);
                    }
                }
                Got::User(name, result) => {
                    let failed = result.is_err();
                    if !(failed && matches!(self.users.get(&name), Some(Ok(_)))) {
                        self.users.insert(name.clone(), result);
                    }
                    self.rebuild_page(&nav::Page::User(name));
                }
                Got::Replies(name, result) => {
                    if self.replies_for.as_ref().is_some_and(|n| *n != name) {
                        continue;
                    }
                    if self.replies_for.is_none() {
                        self.replies_seen = store::replies_seen(store::dir().as_deref(), &name);
                        self.replies_mark = self.replies_seen;
                        self.replies_for = Some(name);
                    }
                    if !(result.is_err() && matches!(self.replies, Some(Ok(_)))) {
                        self.replies = Some(result);
                    }
                    self.show_replies_update();
                }
                Got::LoggedIn(result) => self.logged_in(result),
                Got::Upvoted(result) => self.upvoted(result),
                Got::ReplyForm(id, result) => self.got_reply_form(id, result),
                Got::Posted(story, result) => self.posted(story, result),
                Got::Article(source, article) => {
                    // The first picture of every article fetched; the rest
                    // once it's read.
                    if let (Some(_), Some(md)) = (&self.picker, article.md())
                        && let Some(first) = crate::figure::all(md).into_iter().next()
                    {
                        let urgent = self.current_source().as_ref() == Some(&source);
                        let job = Job::Figure(source.clone(), 0, first.url);
                        self.ask(Asked::Figure(source.clone(), 0), job, urgent);
                    }
                    self.articles.insert(source.clone(), article);
                    self.rebuild_source(&source);
                }
                Got::Figure(source, index, Ok(picture)) => {
                    self.figures.insert((source.clone(), index), picture);
                    self.rebuild_source(&source);
                }
                Got::Figure(_, _, Err(_)) => {}
            }
        }
        if list_changed {
            self.refresh();
        }
        news
    }

    /// Remembers that story `id` has been read, as far as its comments go
    /// now.
    fn note_seen(&mut self, id: u64) {
        let Some(story) = self.stories.get(&id) else {
            return;
        };
        let before = self.seen.stories.get(&id).copied().unwrap_or_default();
        let newest = match self.threads.get(&id) {
            Some(Ok(comments)) => comments.iter().map(|c| c.newest()).max().unwrap_or(0),
            _ => 0,
        };
        let seen = Seen {
            at: now(),
            newest: newest.max(before.newest),
            count: story.descendants,
        };
        if seen != before {
            self.seen.stories.insert(id, seen);
            self.seen.save();
        }
    }

    /// Marks the selected story read, or unread again: its comments all
    /// new, next time.
    fn toggle_seen(&mut self) {
        let Some((id, _)) = self.current_key() else {
            return;
        };
        if self.seen.stories.remove(&id).is_some() {
            self.seen.save();
            self.flash = Some("Marked unread".into());
        } else {
            self.note_seen(id);
            self.flash = Some("Marked read".into());
        }
        self.marks.remove(&id);
        self.rebuild(id);
    }

    /// Opens story `id` in the reader, and leaves the one that was there:
    /// its comments stop being marked new.
    fn start_reading(&mut self, id: u64) {
        if let Some(before) = self.reading.filter(|&r| r != id) {
            self.marks.remove(&before);
            self.rebuild(before);
        }
        let seen = self.seen.stories.get(&id).map(|s| s.newest);
        self.marks.entry(id).or_insert(seen);
        self.reading = Some(id);
        self.note_seen(id);
    }

    /// Asks for the stories around the selection: the list's rows, and the
    /// comments and articles of the stories nearest it, the selected one
    /// first.
    /// All the pictures of the article being read, once it's here: the
    /// first of every article is fetched with it.
    fn fetch_pictures(&mut self) {
        let reading = match &self.page {
            Some(nav::Page::Web(url)) => Some(Source::Page(url.clone())),
            Some(_) => None,
            None => self.reading.map(Source::Story),
        };
        let Some(source) = reading.filter(|s| self.picker.is_some() && !self.pictured.contains(s))
        else {
            return;
        };
        let Some(Article::Text { md, .. }) = self.articles.get(&source) else {
            return;
        };
        let found = crate::figure::all(md);
        self.pictured.insert(source.clone());
        // Each to the front, so the last asked is fetched first.
        for (i, found) in found.into_iter().enumerate().skip(1).rev() {
            self.ask(
                Asked::Figure(source.clone(), i),
                Job::Figure(source.clone(), i, found.url),
                true,
            );
        }
    }

    fn prefetch(&mut self) {
        self.fetch_pictures();
        let Some(ids) = self.ids.clone() else { return };
        let sel = self.list.selected().unwrap_or(0);
        let selected_id = self.selected_id();
        // The rows on screen, and those a little way below; all of them
        // while filtering, so the filter sees every title.
        let first = self.list.offset().min(ids.len());
        let end = (sel + LIST_AHEAD)
            .max(first + self.list_rows)
            .min(ids.len());
        let (first, end) = if self.filter.is_empty() {
            (first, end)
        } else {
            (0, ids.len())
        };
        for &id in &ids[first..end] {
            if !self.stories.contains_key(&id) {
                self.ask(Asked::Story(id), Job::Story(id), false);
            }
        }
        // The selected story's, then its neighbours' (in the list as shown).
        let near: Vec<u64> = {
            let lo = sel.saturating_sub(PREFETCH_BEHIND);
            let hi = (sel + PREFETCH_AHEAD + 1).min(self.shown.len());
            self.shown[lo.min(hi)..hi].iter().map(|s| s.id).collect()
        };
        for id in selected_id.into_iter().chain(self.reading).chain(near) {
            let urgent = Some(id) == selected_id || Some(id) == self.reading;
            let Some(story) = self.stories.get(&id) else {
                self.ask(Asked::Story(id), Job::Story(id), urgent);
                continue;
            };
            let url = story.url.clone();
            let kids = story.kids.clone();
            // Comments come quickly and articles slowly: asking for the
            // article first puts the comments in front of it.
            if let Some(url) = url {
                self.ask(
                    Asked::Article(Source::Story(id)),
                    Job::Article(Source::Story(id), url),
                    urgent,
                );
            }
            self.ask(Asked::Thread(id), Job::Thread(id, kids), urgent);
        }
    }

    fn selected_id(&self) -> Option<u64> {
        Some(self.shown.get(self.list.selected()?)?.id)
    }

    /// The story's document as it stands.
    fn markdown(&self, id: u64, preview: bool) -> String {
        let Some(story) = self.stories.get(&id) else {
            return "*Loading…*".into();
        };
        let comments = match self.threads.get(&id) {
            None => Comments::Loading,
            Some(Ok(c)) => Comments::Loaded(c),
            Some(Err(e)) => Comments::Failed(e),
        };
        let seen = match self.marks.get(&id) {
            Some(&marked) => marked,
            None => self.seen.stories.get(&id).map(|s| s.newest),
        };
        let source = Source::Story(id);
        let pictures = |i| self.figures.get(&(source.clone(), i));
        let marks = story::Marks {
            seen,
            folded: &self.folded,
        };
        story::markdown(
            story,
            self.articles.get(&source),
            comments,
            preview,
            now(),
            marks,
            &pictures,
        )
    }

    /// Brings the documents showing `source`'s article up to date.
    fn rebuild_source(&mut self, source: &Source) {
        match source {
            Source::Story(id) => self.rebuild(*id),
            Source::Page(url) => self.rebuild_page(&nav::Page::Web(url.clone())),
        }
    }

    /// Brings a page's document up to date with what's been fetched.
    fn rebuild_page(&mut self, page: &nav::Page) {
        if self.page_docs.contains_key(page) {
            let md = self.page_markdown(page);
            self.page_docs.get_mut(page).unwrap().replace(md);
        }
    }

    /// Whose article is on screen: the story's, or a web page's.
    fn current_source(&self) -> Option<Source> {
        if self.focus == Focus::Reader || self.kept() {
            match &self.page {
                Some(nav::Page::Web(url)) => return Some(Source::Page(url.clone())),
                Some(_) => return None,
                None => {}
            }
        }
        self.current_key().map(|(id, _)| Source::Story(id))
    }

    /// Brings a story's documents up to date with what's been fetched.
    fn rebuild(&mut self, id: u64) {
        for preview in [true, false] {
            if self.docs.contains_key(&(id, preview)) {
                let md = self.markdown(id, preview);
                self.docs.get_mut(&(id, preview)).unwrap().replace(md);
            }
        }
    }

    fn doc(&mut self, key: DocKey) -> &mut Doc {
        if !self.docs.contains_key(&key) {
            let doc = Doc::new(self.markdown(key.0, key.1));
            self.docs.insert(key, doc);
        }
        self.docs.get_mut(&key).unwrap()
    }

    /// The document on screen: the story being read, or else the selected
    /// one's preview.
    fn current_key(&self) -> Option<DocKey> {
        match self.focus {
            Focus::Reader => self.reading.map(|id| (id, false)),
            _ if self.kept() => self.reading.map(|id| (id, false)),
            // The story being read stays whole, and where it was, while
            // it's selected; the others show their previews.
            Focus::List => self.selected_id().map(|id| (id, Some(id) != self.reading)),
        }
    }

    fn current(&mut self) -> Option<&mut Doc> {
        if (self.focus == Focus::Reader || self.kept())
            && let Some(page) = self.page.clone()
        {
            return Some(self.page_doc(&page));
        }
        let key = self.current_key()?;
        Some(self.doc(key))
    }

    /// The target of the link `j` and `k` are on, in a comment, or the
    /// reading band, in the article.
    fn focused_link(&mut self) -> Option<String> {
        if self.focus != Focus::Reader {
            return None;
        }
        Some(self.current()?.focused_link()?.url)
    }

    /// The comment the cursor's on, reading a story.
    fn cursor_comment(&mut self) -> Option<u64> {
        if self.page.is_some() && (self.focus == Focus::Reader || self.kept()) {
            return None;
        }
        self.current()?.focused().map(|c| c.id)
    }

    fn toggle_fold(&mut self, id: u64) {
        if !self.folded.remove(&id) {
            self.folded.insert(id);
        }
        if let Some((story, _)) = self.current_key() {
            self.rebuild(story);
        }
    }

    /// Every top-level comment folded: the threads, one line each.
    fn fold_threads(&mut self) {
        let Some((story, _)) = self.current_key() else {
            return;
        };
        if let Some(Ok(comments)) = self.threads.get(&story) {
            self.folded.extend(comments.iter().map(|c| c.id));
        }
        self.rebuild(story);
    }

    /// Re-filters the list, keeping the same story selected.
    fn refresh(&mut self) {
        let keep = self.selected_id().filter(|_| self.chose);
        let ids = self.ids.as_deref().unwrap_or_default();
        let listed: Vec<u64> = ids.iter().copied().filter(|&id| !self.hidden(id)).collect();
        if self.filter.is_empty() {
            self.shown = listed
                .into_iter()
                .map(|id| Shown {
                    id,
                    hits: Vec::new(),
                })
                .collect();
        } else {
            // Each word, anywhere in the title: fuzzier finds too much
            // in titles as long as these.
            let pattern = Pattern::new(
                &self.filter,
                CaseMatching::Smart,
                Normalization::Smart,
                AtomKind::Substring,
            );
            let mut buf = Vec::new();
            let mut scored = Vec::new();
            for id in listed {
                let Some(story) = self.stories.get(&id) else {
                    continue;
                };
                let mut hits = Vec::new();
                let hay = Utf32Str::new(&story.title, &mut buf);
                if let Some(score) = pattern.indices(hay, &mut self.matcher, &mut hits) {
                    hits.sort_unstable();
                    hits.dedup();
                    scored.push((score, Shown { id, hits }));
                }
            }
            // Best first; HN's order among equals.
            scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            self.shown = scored.into_iter().map(|(_, s)| s).collect();
        }
        let index = keep.and_then(|id| self.shown.iter().position(|s| s.id == id));
        // One that's gone (hidden, say): the one that took its place.
        let near = self
            .list
            .selected()
            .filter(|_| keep.is_some())
            .map(|i| i.min(self.shown.len().saturating_sub(1)));
        self.list.select(
            index
                .or(near)
                .or((!self.shown.is_empty()).then_some(0))
                .filter(|_| !self.shown.is_empty()),
        );
    }

    /// Switches to the Omarchy theme's new colors, if it has changed.
    /// Returns whether it had.
    fn restyle(&mut self) -> bool {
        let Some(palette) = self.follow.as_ref().and_then(Follow::changed) else {
            return false;
        };
        // Following is only on with color.
        self.set_theme(Rc::new(Theme::new(Mode::Auto, true, Some(&palette))));
        true
    }

    fn set_theme(&mut self, theme: Rc<Theme>) {
        self.theme = theme;
        for doc in self.docs.values_mut() {
            doc.restyle();
        }
    }

    fn select_by(&mut self, delta: isize) {
        if self.shown.is_empty() {
            return;
        }
        let i = self
            .list
            .selected()
            .unwrap_or(0)
            .saturating_add_signed(delta);
        self.list.select(Some(i.min(self.shown.len() - 1)));
        self.chose = true;
    }

    /// Opens the selected story full screen, where the preview was: at the
    /// same comment, or the same part of the article.
    fn read_selected(&mut self) {
        let Some(id) = self.selected_id() else { return };
        self.chose = true;
        if self.kept() || self.reading == Some(id) {
            // Back to what was being read, links followed and all.
            self.focus = Focus::Reader;
            return;
        }
        // Another story: a fresh start, with nothing to go back to.
        self.history.clear();
        self.page = None;
        let preview = self.doc((id, true));
        let in_comments = comments_line(preview).is_some_and(|line| preview.top() >= line);
        let heading = preview
            .current_heading()
            .map(|i| preview.headings()[i].slug.clone());
        let place = preview.place().filter(|_| preview.top() > 0);
        self.start_reading(id);
        self.focus = Focus::Reader;
        let full = self.doc((id, false));
        match (in_comments, heading, place) {
            (true, Some(slug), _) => full.go_to_anchor(&slug),
            (false, _, Some(place)) => full.keep_place(place),
            _ => {}
        }
    }

    /// `>` `<`: the next or previous story. Reading, it opens there and
    /// then; in the list, it's the same as moving.
    fn next_story(&mut self, delta: isize) {
        let before = self.list.selected();
        self.select_by(delta);
        if self.list.selected() == before {
            self.flash = Some(
                if delta > 0 {
                    "Last story"
                } else {
                    "First story"
                }
                .into(),
            );
            return;
        }
        if self.focus == Focus::Reader {
            self.read_selected();
        }
    }

    /// `Tab`: from the list to the story and back. On a wide terminal
    /// both stay on screen, and `Tab` just moves between them; otherwise
    /// the story has the screen to itself.
    fn switch_view(&mut self) {
        match self.focus {
            Focus::List => {
                self.read_selected();
                self.list_in_reader = self.body_width >= WIDE;
            }
            Focus::Reader => self.leave_reader(),
        }
    }

    /// From the reader to the list. What was being read stays beside it
    /// until another story's selected.
    fn leave_reader(&mut self) {
        self.focus = Focus::List;
        self.left_on = self.selected_id();
    }

    /// In the list, with the reader's page still beside it: nothing else
    /// has been selected since leaving it.
    fn kept(&self) -> bool {
        self.focus == Focus::List && self.left_on.is_some() && self.left_on == self.selected_id()
    }

    /// `C`: to the comments, and back to where that came from.
    fn toggle_comments(&mut self) {
        if self.focus == Focus::Reader && self.page.is_some() {
            self.flash = Some("No comments on this page".into());
            return;
        }
        let Some(key) = self.current_key() else {
            return;
        };
        let back = self.before_comments.get(&key).copied();
        let doc = self.doc(key);
        let Some(line) = comments_line(doc) else {
            self.flash = Some("Still loading".into());
            return;
        };
        let top = doc.top();
        if top < line {
            doc.jump_to(line);
            self.before_comments.insert(key, top);
        } else {
            doc.jump_to(back.unwrap_or(0));
            self.before_comments.remove(&key);
        }
    }

    /// `w`: the story's link in the browser (or its HN page, with `W` or
    /// when it has no link).
    fn open_in_browser(&mut self, hn_page: bool) {
        // On a link in a comment or the reading band, that link.
        if !hn_page && let Some(url) = self.focused_link() {
            return match crate::hn::link(&url) {
                Some(_) => self.follow(&url),
                None => self.open_outside_now(&url),
            };
        }
        let reader_shown = self.focus == Focus::Reader || self.kept();
        if let (true, Some(page)) = (reader_shown, &self.page) {
            let url = match page {
                nav::Page::User(name) => crate::hn::user_url(name),
                nav::Page::Replies => {
                    crate::hn::threads_url(self.replies_for.as_deref().unwrap_or_default())
                }
                nav::Page::Web(url) => url.clone(),
            };
            return self.open_outside_now(&url);
        }
        let id = match self.current_key() {
            Some((id, _)) => Some(id),
            None => self.selected_id(),
        };
        let Some(story) = id.and_then(|id| self.stories.get(&id)) else {
            return;
        };
        let url = match &story.url {
            Some(url) if !hn_page => url.clone(),
            _ => story.hn_url(),
        };
        self.open_outside_now(&url);
    }

    /// Opens a web page in the browser, without asking: for `w`, where
    /// it's the story's own link.
    fn open_outside_now(&mut self, url: &str) {
        match crate::open::web(url) {
            Ok(target) => {
                self.flash = Some(match crate::open::open(&target) {
                    Ok(()) => {
                        self.visited.insert(target.target.clone());
                        format!("Opened {}", target.target)
                    }
                    Err(e) => format!("Couldn't open {}: {e}", target.target),
                });
            }
            Err(why) => self.flash = Some(why),
        }
    }

    /// Once story `id`'s thread is here: if the comment it was opened at
    /// isn't in it (dead, say, or too new for HN's search), says so, and
    /// goes to the comments.
    fn missing_comment(&mut self, id: u64) {
        let Some(Ok(thread)) = self.threads.get(&id) else {
            return;
        };
        let Some(doc) = self.docs.get(&(id, false)) else {
            return;
        };
        let Some(comment) = doc.pending_comment() else {
            return;
        };
        if act::find(thread, comment).is_some() {
            return;
        }
        let doc = self.docs.get_mut(&(id, false)).unwrap();
        let line = comments_line(doc);
        doc.give_up_comment(line);
        self.flash =
            Some("That comment isn't in the thread HN's search has: dead, or too new".into());
    }

    /// Who you are, if it's known without asking the keyring: from the
    /// config, the login, or the last one.
    fn known_me(&self) -> Option<String> {
        if let Some(me) = &self.me {
            return Some(me.clone());
        }
        if let act::Auth::In(s) = &self.auth {
            return Some(s.user().to_string());
        }
        store::user(store::dir().as_deref())
    }

    /// The reply to you with id `id`, if it's one.
    pub(super) fn reply_to_you(&self, id: u64) -> Option<&crate::hn::Reply> {
        let Some(Ok(replies)) = &self.replies else {
            return None;
        };
        replies.replies.iter().find(|r| r.id == id)
    }

    /// How many replies to you are new.
    fn new_replies(&self) -> usize {
        let Some(Ok(replies)) = &self.replies else {
            return 0;
        };
        replies
            .replies
            .iter()
            .filter(|r| r.id > self.replies_seen)
            .count()
    }

    fn replies_shown(&self) -> bool {
        (self.focus == Focus::Reader || self.kept()) && self.page == Some(nav::Page::Replies)
    }

    /// `i`: the replies to you.
    fn replies_key(&mut self) {
        if self.known_me().is_none() {
            self.find_login();
        }
        let Some(me) = self.known_me() else {
            self.flash = Some(
                "Whose replies? L logs in, or user = \"you\" in ~/.lshn/config.toml says".into(),
            );
            return;
        };
        if self.replies_for.as_ref() != Some(&me) {
            self.replies = None;
            self.replies_seen = store::replies_seen(store::dir().as_deref(), &me);
            self.replies_for = Some(me.clone());
        }
        self.replies_mark = self.replies_seen;
        self.page_docs.remove(&nav::Page::Replies);
        self.open_page(nav::Page::Replies);
        // Fetched afresh each time: it's what's new that's wanted.
        self.send(Job::Replies(me), true);
        self.show_replies_update();
    }

    /// The replies page, again, with what's come; and once it's been
    /// shown, they're not new any more, though it keeps marking them.
    fn show_replies_update(&mut self) {
        self.rebuild_page(&nav::Page::Replies);
        if !self.replies_shown() {
            return;
        }
        let newest = match &self.replies {
            Some(Ok(r)) => r.replies.iter().map(|r| r.id).max().unwrap_or(0),
            _ => 0,
        };
        if newest > self.replies_seen
            && let Some(me) = &self.replies_for
        {
            self.replies_seen = newest;
            store::set_replies_seen(store::dir().as_deref(), me, newest);
        }
    }

    fn replies_markdown(&self) -> String {
        let me = self.replies_for.as_deref().unwrap_or("you");
        story::replies_markdown(me, self.replies.as_ref(), self.replies_mark, now())
    }

    /// What's pasted: into the reply box as it is; where something's being
    /// typed on one line (a search, the filter, the login), as if typed;
    /// anywhere else, nowhere, so it can't act as keys.
    fn paste(&mut self, text: &str) {
        if let Some(nav::Prompt::Compose(c)) = &mut self.prompt {
            c.text.paste(text);
            return;
        }
        let typing = self.typing
            || matches!(
                self.prompt,
                Some(
                    nav::Prompt::Search { .. }
                        | nav::Prompt::SearchHn { .. }
                        | nav::Prompt::LoginUser { .. }
                        | nav::Prompt::LoginPassword { .. }
                        | nav::Prompt::Passphrase { .. }
                )
            );
        if !typing {
            return;
        }
        for c in text.chars().filter(|c| !c.is_control()) {
            self.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
    }

    /// The story `S` and `x` act on: the one being read, or in the list,
    /// the selected one.
    fn story_here(&self) -> Option<u64> {
        let reader_shown = self.focus == Focus::Reader || self.kept();
        match self.current_key() {
            _ if reader_shown && self.page.is_some() => None,
            Some((id, _)) if reader_shown => Some(id),
            _ => self.selected_id(),
        }
    }

    /// `S`: saves the story to read later, or no longer.
    fn save_key(&mut self) {
        let Some(id) = self.story_here() else {
            self.flash = Some("No story here to save".into());
            return;
        };
        let title = self
            .stories
            .get(&id)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        self.flash = Some(if self.saved.toggle(id, now()) {
            format!("Saved “{}”: 7 lists what's saved", safe::printable(&title))
        } else {
            format!("No longer saved: “{}”", safe::printable(&title))
        });
    }

    /// `x`: hides the story from the lists, or brings it back.
    fn hide_key(&mut self) {
        let Some(id) = self.story_here() else {
            self.flash = Some("No story here to hide".into());
            return;
        };
        let title = self
            .stories
            .get(&id)
            .map(|s| s.title.clone())
            .unwrap_or_default();
        self.flash = Some(if self.hid.toggle(id, now()) {
            format!("Hid “{}”: X shows what's hidden", safe::printable(&title))
        } else {
            format!("Back in the lists: “{}”", safe::printable(&title))
        });
        self.refresh();
    }

    /// Keys that work the same in the list and the reader.
    fn view_key(&mut self, key: KeyEvent, ctrl: bool) -> bool {
        match key.code {
            KeyCode::Tab => self.switch_view(),
            KeyCode::Char('s') if !ctrl => {
                self.prompt = Some(nav::Prompt::SearchHn {
                    search: self.search.clone().unwrap_or_default(),
                });
            }
            KeyCode::Char('>') => self.next_story(1),
            KeyCode::Char('<') => self.next_story(-1),
            KeyCode::Char('C') => self.toggle_comments(),
            KeyCode::Char('c') if !ctrl => self.open_copy(),
            KeyCode::Char('w') if !ctrl => self.open_in_browser(false),
            KeyCode::Char('W') => self.open_in_browser(true),
            KeyCode::Char('R') => self.reload(),
            KeyCode::Char('r') if !ctrl => self.reply_key(),
            KeyCode::Char('v') if !ctrl => self.upvote_key(),
            KeyCode::Char('L') => self.login_key(),
            KeyCode::Char('O') if self.focus == Focus::Reader => self.focus_outline(false),
            KeyCode::Char('O') => self.outline_pane = !self.outline_pane,
            KeyCode::Char('t') if !ctrl => self.open_themes(),
            KeyCode::Char('S') => self.save_key(),
            KeyCode::Char('i') if !ctrl => self.replies_key(),
            KeyCode::Char('x') if !ctrl => self.hide_key(),
            KeyCode::Char('X') => {
                self.show_hidden = !self.show_hidden;
                self.flash = Some(match (self.show_hidden, self.hid.stories.len()) {
                    (true, 0) => "Nothing's hidden".into(),
                    (true, n) => {
                        format!("Showing the {n} hidden: x brings one back; X hides them again")
                    }
                    (false, _) => "Hiding the hidden ones again".into(),
                });
                self.refresh();
            }
            KeyCode::Char(c @ '1'..='7') => {
                let feed = Feed::ALL[c as usize - '1' as usize];
                self.focus = Focus::List;
                if feed != self.feed || self.search.is_some() {
                    self.open_feed(feed);
                }
            }
            _ => return false,
        }
        true
    }

    /// Handles a key. Returns true to quit.
    fn key(&mut self, key: KeyEvent) -> bool {
        let key = emacs(key);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            // A reply being written is kept, not lost.
            if let Some(nav::Prompt::Compose(c)) = self.prompt.take() {
                self.keep_reply(&c);
            }
            return true;
        }
        if ctrl && key.code == KeyCode::Char('z') && cfg!(unix) {
            self.suspend = true;
            return false;
        }
        self.flash = None;
        // What was copied by dragging stays shown until the next key.
        if !matches!(self.prompt, Some(nav::Prompt::Select { .. }))
            && let Some(doc) = self.current()
        {
            doc.selection = None;
        }
        if self.help {
            self.help = false;
            return false;
        }
        if let Some(prompt) = self.prompt.take() {
            return self.prompt_key(prompt, key, ctrl);
        }
        if self.typing {
            self.filter_key(key, ctrl);
            return false;
        }
        if self.outline_focus.is_some() {
            if self.focus == Focus::Reader && self.outline_pane {
                return self.outline_key(key);
            }
            self.leave_outline();
        }
        match key.code {
            KeyCode::Char('Q') => return true,
            KeyCode::Char('?') => self.help = true,
            _ if self.view_key(key, ctrl) => {}
            _ if self.focus == Focus::List => return self.list_key(key, ctrl),
            _ => return self.reader_key(key, ctrl),
        }
        false
    }

    fn filter_key(&mut self, key: KeyEvent, ctrl: bool) {
        match key.code {
            KeyCode::Down => return self.select_by(1),
            KeyCode::Up => return self.select_by(-1),
            KeyCode::Enter => return self.typing = false,
            KeyCode::Esc => {
                self.typing = false;
                self.filter.clear();
            }
            KeyCode::Backspace => {
                if self.filter.pop().is_none() {
                    self.typing = false;
                }
            }
            KeyCode::Char(c) if !ctrl => self.filter.push(c),
            _ => return,
        }
        self.refresh();
        // The best match.
        self.list.select((!self.shown.is_empty()).then_some(0));
    }

    fn list_key(&mut self, key: KeyEvent, ctrl: bool) -> bool {
        let page = self.list_rows.max(1) as isize;
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('d') if ctrl => self.select_by(page / 2),
            KeyCode::Char('u') if ctrl => self.select_by(-page / 2),
            KeyCode::Char('J') => self.select_by(page),
            KeyCode::Char('K') => self.select_by(-page),
            KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => self.select_by(page),
            KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => self.select_by(-page),
            KeyCode::Char('j') | KeyCode::Down => self.select_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.select_by(-1),
            KeyCode::PageDown => self.select_by(page),
            KeyCode::PageUp => self.select_by(-page),
            KeyCode::Char('g') | KeyCode::Home => self.select_by(isize::MIN / 2),
            KeyCode::Char('G') | KeyCode::End => self.select_by(isize::MAX / 2),
            // Enter, full screen; `l` and `→`, to the right, as `Tab`.
            KeyCode::Enter => {
                self.read_selected();
                self.list_in_reader = false;
            }
            KeyCode::Char('l') | KeyCode::Right => self.switch_view(),
            KeyCode::Char('m') => self.toggle_seen(),
            KeyCode::Char('/') => self.typing = true,
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.refresh();
            }
            KeyCode::Esc => return true,
            // Page through the preview without opening it.
            KeyCode::Char(' ') => {
                if let Some(doc) = self.current() {
                    doc.scroll_by(doc.page());
                }
            }
            KeyCode::Char('b') => {
                if let Some(doc) = self.current() {
                    doc.scroll_by(-doc.page());
                }
            }
            // The rest of the story keys work on the preview too.
            _ => {
                let search = matches!(key.code, KeyCode::Char('s' | 'r'));
                if !ctrl || search {
                    self.nav_key(key);
                }
            }
        }
        false
    }

    fn reader_key(&mut self, key: KeyEvent, ctrl: bool) -> bool {
        // Enter: on a link, follows it; otherwise, the story beside the
        // list to full screen, and full screen back to the list, where it
        // was, with the story beside it.
        if key.code == KeyCode::Enter
            && let Some(url) = self.focused_link()
        {
            self.follow(&url);
            return false;
        }
        if key.code == KeyCode::Enter {
            if self.list_in_reader && self.body_width >= WIDE {
                self.list_in_reader = false;
            } else {
                self.leave_reader();
            }
            return false;
        }
        // Of the Ctrl keys, only Emacs's searches are for getting around.
        let search = matches!(key.code, KeyCode::Char('s' | 'r'));
        if (!ctrl || search) && self.nav_key(key) {
            return false;
        }
        match key.code {
            KeyCode::Char('q') => return true,
            // Back where a link was followed from, then to the list. Esc
            // never quits from here: that's for the list, so a Left too
            // many never loses your place.
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => {
                // Off a link in a comment first.
                if self.current().is_some_and(Doc::clear_link) {
                    return false;
                }
                if !self.go_back() {
                    self.leave_reader();
                }
                return false;
            }
            KeyCode::Char('\\') => {
                self.list_in_reader = !self.list_in_reader;
                return false;
            }
            // On a comment, Space folds it; `F` and `E` fold every thread
            // and unfold everything.
            KeyCode::Char(' ') if self.cursor_comment().is_some() => {
                if let Some(id) = self.cursor_comment() {
                    self.toggle_fold(id);
                }
                return false;
            }
            KeyCode::Char('F') => {
                self.fold_threads();
                return false;
            }
            KeyCode::Char('E') => {
                if let Some((story, _)) = self.current_key() {
                    self.folded.clear();
                    self.rebuild(story);
                }
                return false;
            }
            // What ↑ and ↓ do in the list: the next and previous story.
            // ⌃J ⌃K keep your hands on the home row.
            KeyCode::Down
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) =>
            {
                self.next_story(1);
                return false;
            }
            KeyCode::Up
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) =>
            {
                self.next_story(-1);
                return false;
            }
            KeyCode::Char('j') if ctrl => {
                self.next_story(1);
                return false;
            }
            KeyCode::Char('k') if ctrl => {
                self.next_story(-1);
                return false;
            }
            _ => {}
        }
        let lines = self.scroll;
        let Some(doc) = self.current() else {
            return false;
        };
        let page = doc.page();
        let half = (page / 2).max(1);
        match key.code {
            KeyCode::Char('J') => doc.scroll_by(page),
            KeyCode::Char('K') => doc.scroll_by(-page),
            KeyCode::Char('d') if ctrl => doc.scroll_by(half),
            KeyCode::Char('u') if ctrl => doc.scroll_by(-half),
            KeyCode::Char('f') if ctrl => doc.scroll_by(page),
            KeyCode::Char('b') if ctrl => doc.scroll_by(-page),
            // By line in the article, by comment in the comments.
            KeyCode::Char('j') | KeyCode::Down => doc.step(true, lines),
            KeyCode::Char('k') | KeyCode::Up => doc.step(false, lines),
            KeyCode::Char('d') => doc.scroll_by(half),
            KeyCode::Char('u') => doc.scroll_by(-half),
            KeyCode::Char(' ') | KeyCode::PageDown => doc.scroll_by(page),
            KeyCode::Char('b') | KeyCode::PageUp => doc.scroll_by(-page),
            KeyCode::Char('g') | KeyCode::Home => doc.scroll_to_top(),
            KeyCode::Char('G') | KeyCode::End => doc.scroll_to_bottom(),
            _ => {}
        }
        false
    }

    fn draw(&mut self, f: &mut Frame) {
        let [header, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(f.area());

        self.list_area = Rect::default();
        let reader_only = self.focus == Focus::Reader && !self.list_in_reader;
        self.body_width = body.width;
        let narrow = body.width < WIDE;
        if reader_only || (narrow && self.focus == Focus::Reader) {
            // A column of margin on each side.
            let area = Rect {
                x: body.x + 1,
                width: body.width.saturating_sub(2),
                ..body
            };
            self.draw_doc(f, area);
        } else if narrow {
            self.draw_list(f, body);
        } else {
            // Wide enough for the titles, up to 2/5 of the screen: the
            // story beside it is what's read, so it keeps the most room.
            // Longer titles wrap rather than lose their ends.
            let widest = self
                .shown
                .iter()
                .filter_map(|s| self.stories.get(&s.id))
                .map(|story| wrap::width(&story.title))
                .max()
                .unwrap_or(0);
            let want = widest + 5; // borders, the dot and margins
            let cap = usize::from(body.width) * 2 / 5;
            let list_w = want.clamp(30, cap.max(30)) as u16;
            let [list_area, doc_area] =
                Layout::horizontal([Constraint::Length(list_w), Constraint::Min(0)]).areas(body);
            self.draw_list(f, list_area);
            self.draw_preview(f, doc_area);
        }

        // After the document, so it's laid out.
        self.draw_header(f, header);
        self.draw_footer(f, footer);
        self.draw_picker(f);
        self.draw_compose(f);
        if let Some(nav::Prompt::Menu(menu)) = &mut self.prompt {
            menu.draw(f);
        }
        if self.help {
            draw_help(f);
        }
        self.theme.paint(f.buffer_mut());
        // Last, so it's drawn with the colors on screen, over what's still
        // there to see.
        let big = crate::sizing::apply(f.buffer_mut());
        if big != self.big_drawn {
            self.big_drawn = big;
            self.redraw = true;
        }
    }

    fn draw_header(&mut self, f: &mut Frame, area: Rect) {
        let mut title = vec![" lshn ".bold(), Span::raw(" ")];
        for (i, feed) in Feed::ALL.iter().enumerate() {
            let name = format!("{} {}", i + 1, feed.name());
            title.push(if *feed == self.feed && self.search.is_none() {
                Span::raw(name).bold().underlined()
            } else {
                Span::raw(name).dim()
            });
            title.push(Span::raw("  "));
        }
        title.push(match &self.search {
            Some(search) => {
                let mut name = format!("s “{}”", safe::printable(&search.query));
                if search.newest {
                    name.push_str(" newest");
                }
                if search.since != hn::Since::Ever {
                    name.push_str(&format!(" {}", search.since.name()));
                }
                Span::raw(name).bold().underlined()
            }
            None => Span::raw("s Search").dim(),
        });
        title.push(Span::raw("  "));
        title.push(match self.new_replies() {
            _ if self.replies_shown() => Span::raw("i Replies").bold().underlined(),
            0 => Span::raw("i Replies").dim(),
            1 => Span::raw("i 1 new reply").yellow().bold(),
            n => Span::raw(format!("i {n} new replies")).yellow().bold(),
        });
        title.push(Span::raw("  "));
        // After following a link, the way back, to click.
        let back = self.focus == Focus::Reader && !self.history.is_empty();
        if back {
            title.push(Span::raw("esc Back").bold());
            title.push(Span::raw("  "));
        }
        // `lshn`, then each tab, by its key: where they are, to click.
        let keys = [HeaderHit::Home]
            .into_iter()
            .chain(
                (1..=Feed::ALL.len() as u32)
                    .filter_map(|n| char::from_digit(n, 10))
                    .map(HeaderHit::Key),
            )
            .chain([HeaderHit::Key('s'), HeaderHit::Key('i')])
            .chain(back.then_some(HeaderHit::Back));
        let mut x = area.x;
        let mut hits = Vec::new();
        let mut spans = title.iter().map(|s| s.width() as u16);
        for key in keys {
            let w = spans.next().unwrap_or_default();
            hits.push((x, x + w, key));
            x += w + spans.next().unwrap_or_default();
        }
        self.header_hits = (area.y, hits);
        let used: usize = title.iter().map(|s| s.width()).sum();
        // Reading: which section the top of the screen is in.
        let section: Vec<String> = match self.focus {
            Focus::Reader => self
                .current()
                .map(|d| d.section().iter().map(|s| s.to_string()).collect())
                .unwrap_or_default(),
            Focus::List => Vec::new(),
        };
        // The story's title is already on screen; the trail is what's under it.
        let section = section.get(1..).unwrap_or_default();
        let room = usize::from(area.width).saturating_sub(used + 3);
        // Full screen, what's still coming for the story goes at the right.
        let reader_only = self.focus == Focus::Reader && !self.list_in_reader;
        let coming = self.coming().filter(|_| reader_only).unwrap_or_default();
        let coming_w = wrap::width(&coming);
        let room = room.saturating_sub(coming_w + usize::from(coming_w > 0) * 2);
        if let Some(trail) = section_trail(section, room) {
            title.push(Span::raw("§ ").dim());
            title.push(Span::raw(trail));
        }
        let [title_area, coming_area] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(coming_w as u16 + 1)])
                .areas(area);
        f.render_widget(Paragraph::new(Line::from(title)), title_area);
        f.render_widget(Paragraph::new(Line::from(coming).dim()), coming_area);
    }

    /// What's still coming for the story (or page) on screen: "⠹ comments
    /// · article". `None` once it's all there.
    fn coming(&self) -> Option<String> {
        let reader = self.focus == Focus::Reader || self.kept();
        let mut parts = Vec::new();
        if let (true, Some(page)) = (reader, &self.page) {
            match page {
                nav::Page::Replies if self.replies.is_none() => parts.push("replies"),
                nav::Page::User(name) if !self.users.contains_key(name) => parts.push("their page"),
                nav::Page::Web(url) if !self.articles.contains_key(&Source::Page(url.clone())) => {
                    parts.push("page")
                }
                _ => {}
            }
        } else {
            let (id, _) = self.current_key()?;
            match self.stories.get(&id) {
                None => parts.push("story"),
                Some(story) => {
                    if !self.threads.contains_key(&id) {
                        parts.push("comments");
                    }
                    if story.url.is_some() && !self.articles.contains_key(&Source::Story(id)) {
                        parts.push("article");
                    }
                }
            }
        }
        (!parts.is_empty()).then(|| format!("{} {}", fetch::spinner(), parts.join(" · ")))
    }

    fn pane(&self, title: impl Into<Line<'static>>, focused: bool) -> Block<'static> {
        // In the theme's accent, if it has one; dim without the keyboard.
        let border = self
            .theme
            .frame
            .map_or(Style::new(), |c| Style::new().fg(c));
        let border = if focused { border } else { border.dim() };
        Block::bordered().title(title).border_style(border)
    }

    fn draw_list(&mut self, f: &mut Frame, area: Rect) {
        let total = self.ids.as_ref().map(|ids| ids.len() - self.gone_in_feed());
        let count = match total {
            None => format!(" {} ", self.list_name()),
            Some(total) if self.filter.is_empty() => format!(" {} ({total}) ", self.list_name()),
            Some(total) => format!(" {} ({} of {total}) ", self.list_name(), self.shown.len()),
        };
        // The filter shows on the list it narrows, not down in the footer.
        let mut title = vec![Span::raw(count)];
        if self.typing || !self.filter.is_empty() {
            title.extend(["/".bold(), Span::raw(self.filter.clone()).yellow()]);
            title.push(if self.typing {
                "▏".slow_blink()
            } else {
                Span::raw("")
            });
            title.push(Span::raw(" "));
        }
        let block = self.pane(Line::from(title), self.focus == Focus::List);
        let inner = block.inner(area);
        self.list_rows = usize::from(inner.height);
        self.list_area = inner;
        let width = usize::from(inner.width);
        let items: Vec<Vec<Line>> = self
            .shown
            .iter()
            .map(|s| {
                let story = self.stories.get(&s.id);
                let seen = self.seen.stories.get(&s.id);
                let mark = if self.hid.contains(s.id) {
                    Mark::Hidden
                } else if self.saved.contains(s.id) {
                    Mark::Saved
                } else {
                    Mark::None
                };
                title_lines(story, &s.hits, seen, mark, width)
            })
            .collect();
        self.list_heights = items.iter().map(Vec::len).collect();
        let items: Vec<ListItem> = items.into_iter().map(ListItem::new).collect();
        let list = List::new(items)
            .block(block)
            .highlight_style(self.list_highlight());
        f.render_stateful_widget(list, area, &mut self.list);

        let msg = match (&self.ids, &self.feed_error) {
            (_, Some(e)) => Some(format!("Couldn't load {}: {e}", self.list_name())),
            (None, None) => Some("Loading…".into()),
            (Some(_), None) if self.shown.is_empty() && !self.filter.is_empty() => {
                Some("Nothing matches".into())
            }
            (Some(_), None) if self.shown.is_empty() && self.search.is_some() => {
                Some("No stories match".into())
            }
            (Some(_), None) if self.shown.is_empty() => Some("No stories".into()),
            _ => None,
        };
        if let Some(msg) = msg {
            f.render_widget(Paragraph::new(format!(" {msg}")).dim(), inner);
        }
    }

    /// The selected story: its title in the theme's accent (HN's orange),
    /// even once it's been read. Reversed, with no colors.
    fn list_highlight(&self) -> Style {
        let style = if self.theme.color {
            // Without a palette, the headings' color.
            Style::new().fg(self.theme.frame.unwrap_or(Color::Magenta))
        } else {
            Style::new().add_modifier(Modifier::REVERSED)
        };
        style.remove_modifier(Modifier::DIM)
    }

    /// Stories in this list that won't be shown.
    fn gone_in_feed(&self) -> usize {
        let ids = self.ids.as_deref().unwrap_or_default();
        ids.iter().filter(|&&id| self.hidden(id)).count()
    }

    /// Whether a story is left out of the list: it's gone, or muted.
    fn hidden(&self, id: u64) -> bool {
        // The saved stories are all listed, hidden or not.
        let saved_list = self.feed == Feed::Saved && self.search.is_none();
        let hid = self.hid.contains(id) && !self.show_hidden && !saved_list;
        hid || self.gone.contains(&id)
            || self
                .stories
                .get(&id)
                .is_some_and(|story| muted(story, &self.mute))
    }

    /// The story's picture, over the room its document left for it.
    fn draw_figure(&mut self, f: &mut Frame) {
        let on_screen = self
            .current_source()
            .filter(|_| self.picker.is_some())
            .and_then(|id| {
                let doc = self.current()?;
                let (area, figures) = doc.figures();
                Some((id, doc.top(), area, figures))
            })
            .filter(|(.., figures)| !figures.is_empty());
        let Some((id, top, area, figures)) = on_screen else {
            // Nothing to wait for.
            self.figure_moving = false;
            return;
        };
        // An iTerm2 without Kitty's pictures has its own sent again whenever
        // they move, a lot for it to keep up with at a key's repeat rate:
        // moving again soon after the last move, they're shown with less
        // detail till things settle. Other terminals keep up (Kitty's are
        // sent once, and only placed after), so theirs move as they are.
        let now = Instant::now();
        let settled = self.figure_moved.is_none_or(|t| now - t >= FIGURE_SETTLE);
        if self.figure_at.as_ref() != Some(&(id.clone(), top)) {
            self.figure_moving = !settled;
            self.figure_at = Some((id.clone(), top));
            self.figure_moved = Some(now);
        } else if settled {
            self.figure_moving = false;
        }
        let Some(picker) = &self.picker else { return };
        // Only this story's are kept ready.
        let to_send = &mut self.to_send;
        self.drawn.retain(|(story, ..), drawn| {
            let keep = *story == id;
            if !keep {
                to_send.extend(drawn.forget());
            }
            keep
        });
        for (figure, y) in figures {
            let key = (id.clone(), figure.index, figure.cols, figure.rows);
            if !self.drawn.contains_key(&key)
                && let Some(picture) = self.figures.get(&(id.clone(), figure.index))
                && let Some(mut drawn) =
                    crate::figure::Drawn::new(picker, picture, figure.cols, figure.rows)
            {
                self.to_send.extend(drawn.take_send());
                self.drawn.insert(key.clone(), drawn);
            }
            let Some(drawn) = self.drawn.get(&key) else {
                continue;
            };
            let moving = self.figure_moving;
            // Centred over the text.
            let x = figure.width.saturating_sub(figure.cols) / 2;
            drawn.draw(f.buffer_mut(), area, x as u16, y, moving);
        }
    }

    fn draw_preview(&mut self, f: &mut Frame, area: Rect) {
        let mut block = self
            .pane("", self.focus == Focus::Reader)
            .padding(Padding::horizontal(1));
        if let Some(coming) = self.coming() {
            block = block.title_top(Line::from(format!(" {coming} ")).dim().right_aligned());
        }
        let inner = block.inner(area);
        f.render_widget(block, area);
        self.draw_doc(f, inner);
    }

    fn draw_doc(&mut self, f: &mut Frame, area: Rect) {
        self.outline_area = Rect::default();
        let mut area = area;
        let mut pane = None;
        if self.outline_pane && self.focus == Focus::Reader {
            let w = Self::outline_width(area.width);
            pane = Some(Rect {
                x: area.right() - w,
                width: w,
                ..area
            });
            // Leave a column for the scrollbar, and one more for air.
            area.width = area.width.saturating_sub(w + 2);
        }
        let mut width = usize::from(area.width);
        if let Some(max) = self.max_width {
            width = width.min(max);
        }
        let theme = Rc::clone(&self.theme);
        // Reading, the comment `r` and `v` would act on stands out.
        let focus = (self.focus == Focus::Reader).then(|| crate::doc::FocusStyle {
            accent: theme.heading(1),
            band: theme.code_bg,
        });
        // Out of `self` while the document has it.
        let visited = std::mem::take(&mut self.visited);
        if let Some(doc) = self.current() {
            doc.show_focus(focus);
            doc.draw(f, area, width, &theme, &visited);
        }
        self.visited = visited;
        self.draw_figure(f);
        // After the document, so it shows the section it's scrolled to.
        if let Some(pane) = pane {
            self.draw_outline_pane(f, pane);
        }
    }

    fn draw_footer(&mut self, f: &mut Frame, area: Rect) {
        if let Some(line) = self.prompt_footer() {
            f.render_widget(Paragraph::new(line), area);
            return;
        }
        if let Some(msg) = &self.flash {
            f.render_widget(Paragraph::new(Line::from(format!(" {msg}")).yellow()), area);
            return;
        }
        // On a link: where it goes, and what to do with it.
        let link = self.focused_link();
        let in_comment = self.current().is_some_and(|d| d.focused().is_some());
        // Who `r` would answer, reading.
        let reply = match self.acting_on() {
            Some(id) if self.stories.contains_key(&id) => "comment".to_string(),
            Some(id) if self.focus == Focus::Reader => match self.said(id).0 {
                who if who.is_empty() => "reply".to_string(),
                who => format!("reply to {who}"),
            },
            _ => "reply".to_string(),
        };
        let keys: Vec<(&str, &str)> = if self.outline_focus.is_some() {
            if self.outline_filter.is_some() {
                vec![("↑↓", "move"), ("⏎", "read here"), ("esc", "clear")]
            } else {
                vec![
                    ("↑↓", "move"),
                    ("/", "filter"),
                    ("⏎", "read here"),
                    ("esc", "back"),
                    ("O", "close"),
                    ("q", "quit"),
                ]
            }
        } else if self.typing {
            // The filter itself shows in the list's border.
            vec![("↑↓", "move"), ("⏎", "done"), ("esc", "clear")]
        } else {
            // Esc clears a search before it goes back.
            let searching = self.current().is_some_and(|d| d.search_status().is_some());
            match self.focus {
                Focus::List => {
                    let mut keys = vec![
                        ("↑↓", "move"),
                        ("→ tab", "read"),
                        ("C", "comments"),
                        ("space", "page"),
                        ("w", "open"),
                        ("/", "filter"),
                        ("1-7", "lists"),
                        ("s", "search"),
                    ];
                    if !self.filter.is_empty() {
                        keys.push(("esc", "clear filter"));
                    }
                    keys.extend([("?", "help"), ("q", "quit")]);
                    keys
                }
                Focus::Reader if link.is_some() && in_comment => vec![
                    ("⏎", "read"),
                    ("w", "browser"),
                    ("c", "copy"),
                    ("↑↓", "next link"),
                    ("esc", "off link"),
                ],
                // The article's band: scrolling moves it on.
                Focus::Reader if link.is_some() => vec![
                    ("⏎", "read"),
                    ("w", "browser"),
                    ("c", "copy"),
                    ("f", "follow"),
                ],
                // A web page: no comments, nothing to reply to.
                Focus::Reader if matches!(self.page, Some(nav::Page::Web(_))) => vec![
                    ("↑↓", "scroll"),
                    ("] [", "headings"),
                    ("/", "search"),
                    ("f", "follow"),
                    ("w", "browser"),
                    ("c", "copy"),
                    if searching {
                        ("esc", "clear search")
                    } else {
                        ("esc", "back")
                    },
                    ("?", "help"),
                ],
                Focus::Reader => vec![
                    ("↑↓", "scroll"),
                    ("C ] [", "comments"),
                    ("r", reply.as_str()),
                    ("^j ^k", "next story"),
                    ("/", "search"),
                    ("f", "follow"),
                    ("w", "open"),
                    ("c", "copy"),
                    // Tab always goes to the list; ← and Esc go back first.
                    match (searching, self.history.is_empty()) {
                        (true, _) => ("esc", "clear search"),
                        (false, true) => ("← tab", "list"),
                        (false, false) => ("←", "back"),
                    },
                    ("?", "help"),
                ],
            }
        };
        let mut spans = vec![Span::raw(" ")];
        for (k, what) in keys {
            spans.push(k.bold());
            spans.push(Span::raw(format!(" {what}  ")).dim());
        }
        // The search's match count, while there is one, then the position.
        let position = self
            .current()
            .map(|d| match d.search_status() {
                Some(matches) => format!("{matches} matches  {}", d.position()),
                None => d.position(),
            })
            .unwrap_or_default();
        let pos_width = wrap::width(&position) as u16 + 1;
        let [keys_area, pos_area] =
            Layout::horizontal([Constraint::Min(0), Constraint::Length(pos_width)]).areas(area);
        // The link's target before the keys, cut short to leave them room:
        // without `https://` and `www.`, so the site shows.
        let room = usize::from(keys_area.width).saturating_sub(wrap::spans_width(&spans) + 2);
        if let Some(url) = link
            && room >= 12
        {
            let short = url.strip_prefix("https://").unwrap_or(&url);
            let short = short.strip_prefix("www.").unwrap_or(short);
            let url = menu::fit(&safe::printable(short), room);
            spans.insert(1, Span::raw(url).underlined());
            spans.insert(2, Span::raw("  "));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), keys_area);
        f.render_widget(
            Paragraph::new(Line::from(format!("{position} ")).dim()).right_aligned(),
            pos_area,
        );
    }
}

/// Whether `story` is from a muted site ("example.com", or anything under
/// it), or has a muted word in its title. Words match whole, ignoring case:
/// "ai" doesn't mute "Hawaii".
fn muted(story: &Story, mute: &[String]) -> bool {
    let domain = story.domain().unwrap_or_default();
    let title = story.title.to_lowercase();
    let words: Vec<&str> = title
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    mute.iter().any(|m| {
        let m = m.trim().to_lowercase();
        if m.is_empty() {
            return false;
        }
        let site = !m.contains(' ') && m.contains('.');
        if site {
            return domain == m || domain.ends_with(&format!(".{m}"));
        }
        // A phrase: its words, in order, somewhere in the title.
        let phrase: Vec<&str> = m.split_whitespace().collect();
        words.windows(phrase.len()).any(|w| w == phrase.as_slice())
    })
}

/// `path` with the home directory shown as `~`.
pub fn display_path(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display())
        };
    }
    path.display().to_string()
}

/// The line the comments start on, once the document's laid out.
fn comments_line(doc: &Doc) -> Option<usize> {
    doc.headings()
        .iter()
        .find(|h| h.level == 2 && h.text.starts_with(story::COMMENTS_HEADING))
        .map(|h| h.line)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A story's title in the list, after a dot, with filter matches
/// highlighted, wrapped at spaces to fit `width`: titles are what the list is for, so they're
/// never cut short. (The rest of what's known about a story is at the top
/// of its page.)
/// What's shown by a story's title: that you saved it, or hid it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Saved,
    Hidden,
}

fn title_lines(
    story: Option<&Story>,
    hits: &[u32],
    seen: Option<&Seen>,
    mark: Mark,
    width: usize,
) -> Vec<Line<'static>> {
    let Some(story) = story else {
        return vec![Line::from(format!(" {} ", crate::fetch::spinner())).dim()];
    };
    const INDENT: &str = "   ";
    let hit = Style::new().yellow().bold();
    // Stories you've read fade, and say how many comments they've had
    // since.
    let plain = match (seen, mark) {
        (_, Mark::Hidden) => Style::new().dim().crossed_out(),
        (Some(_), _) => Style::new().dim(),
        _ => Style::new(),
    };
    let title = safe::printable(&story.title);
    let tokens = title_tokens(&title);
    let mut chars: Vec<(char, Style)> = title
        .chars()
        .zip(tokens)
        .enumerate()
        .map(|(i, (c, token))| {
            let style = if hits.binary_search(&(i as u32)).is_ok() {
                hit
            } else {
                plain.patch(token)
            };
            (c, style)
        })
        .collect();
    let new = seen.map_or(0, |s| story.descendants.saturating_sub(s.count));
    if new > 0 {
        chars.push((' ', plain));
        chars.extend(
            format!("+{new}")
                .chars()
                .map(|c| (c, Style::new().yellow())),
        );
    }

    // Break at the last space that fits, or mid-word if a word alone
    // doesn't.
    let mut rows: Vec<&[(char, Style)]> = Vec::new();
    let mut rest = &chars[..];
    while !rest.is_empty() {
        let room = width.saturating_sub(INDENT.len());
        let room = room.max(1);
        let mut used = 0;
        let mut end = rest.len();
        let mut last_space = None;
        for (i, &(c, _)) in rest.iter().enumerate() {
            let w = char_width(c);
            if used + w > room {
                end = i.max(1);
                break;
            }
            if c == ' ' {
                last_space = Some(i);
            }
            used += w;
        }
        // A row that ends just before a space breaks at that space.
        if end < rest.len() && rest[end].0 == ' ' {
            last_space = Some(end);
        }
        if end < rest.len()
            && let Some(space) = last_space.filter(|&s| s > 0)
        {
            rows.push(&rest[..space]);
            rest = &rest[space + 1..];
        } else {
            rows.push(&rest[..end]);
            rest = &rest[end..];
        }
    }

    rows.into_iter()
        .enumerate()
        .map(|(n, row)| {
            // A dot marks where each title starts; the rest of a wrapped
            // title lines up with its text, not the dot.
            let lead = match (n, mark) {
                (0, Mark::Saved) => Span::raw(" ★ ").yellow(),
                (0, Mark::Hidden) => Span::raw(" × ").dim(),
                (0, Mark::None) => Span::raw(" • ").dim(),
                _ => Span::raw(INDENT),
            };
            let mut spans: Vec<Span> = vec![lead];
            for &(c, style) in row {
                match spans.last_mut() {
                    Some(span) if span.style == style => span.content.to_mut().push(c),
                    _ => spans.push(Span::styled(c.to_string(), style)),
                }
            }
            Line::from(spans)
        })
        .collect()
}

/// How each character of a title looks for what it's part of: "Show HN:"
/// and the like at its start, a YC batch, "(YC W24)", a year, "(1987)", or
/// what a link is, "[pdf]". The rest is as it is.
fn title_tokens(title: &str) -> Vec<Style> {
    let chars: Vec<char> = title.chars().collect();
    let mut styles = vec![Style::new(); chars.len()];
    const PREFIXES: [&str; 5] = ["Show HN:", "Ask HN:", "Tell HN:", "Launch HN:", "Thank HN:"];
    if let Some(prefix) = PREFIXES.iter().find(|p| title.starts_with(*p)) {
        for style in &mut styles[..prefix.chars().count()] {
            *style = Style::new().cyan();
        }
    }
    let quiet = Style::new().dim();
    let mut i = 0;
    while i < chars.len() {
        let open = chars[i];
        let close = match open {
            '(' => ')',
            '[' => ']',
            _ => {
                i += 1;
                continue;
            }
        };
        let Some(len) = chars[i + 1..].iter().position(|&c| c == close) else {
            break;
        };
        let inside: String = chars[i + 1..i + 1 + len].iter().collect();
        let style = if open == '(' && yc_batch(&inside) {
            Some(Style::new().magenta())
        } else if year(&inside)
            || (open == '[' && matches!(inside.to_lowercase().as_str(), "pdf" | "video" | "audio"))
        {
            Some(quiet)
        } else {
            None
        };
        if let Some(style) = style {
            for s in &mut styles[i..=i + 1 + len] {
                *s = style;
            }
        }
        i += len + 2;
    }
    styles
}

/// "YC W24": Y Combinator's batches, by season and year.
fn yc_batch(text: &str) -> bool {
    let Some(batch) = text.strip_prefix("YC ") else {
        return false;
    };
    let mut chars = batch.chars();
    chars.next().is_some_and(|c| "WSFXP".contains(c))
        && chars.as_str().len() == 2
        && chars.all(|c| c.is_ascii_digit())
}

/// "1987", or a span of them, "2012-2024": when what's linked to is from.
fn year(text: &str) -> bool {
    let is_year = |y: &str| {
        y.len() == 4
            && y.chars().all(|c| c.is_ascii_digit())
            && (y.starts_with("1") || y.starts_with("20"))
    };
    is_year(text)
        || text
            .split_once(['-', '–'])
            .is_some_and(|(a, b)| is_year(a) && (is_year(b) || b.len() == 2))
}

fn char_width(c: char) -> usize {
    wrap::width(c.encode_utf8(&mut [0; 4]))
}

fn draw_help(f: &mut Frame) {
    /// The keys, by what they're for.
    const SECTIONS: &[(&str, &[(&str, &str)])] = &[
        (
            "Moving",
            &[
                (
                    "↑↓ j k",
                    "Move / scroll; in the comments, comment by comment",
                ),
                ("J K", "Page down / up (⇧↓ ⇧↑ too, in the list)"),
                ("space b", "Page down / up (the preview, in the list)"),
                ("d u", "Half page down / up"),
                ("g G", "Top / bottom"),
                ("^n ^p", "Emacs: down / up"),
                ("^v M-v", "Emacs: page down / up"),
                ("M-< M->", "Emacs: top / bottom (^g: esc)"),
            ],
        ),
        (
            "Stories",
            &[
                ("⏎", "Read the selected story full screen"),
                (
                    "→ l",
                    "To the story, beside the list if there's room (as tab)",
                ),
                (
                    "⏎",
                    "Reading: beside the list, full screen; full screen, back to the list",
                ),
                (
                    "tab",
                    "Between the list and the story (both stay, if there's room)",
                ),
                ("\\", "Show or hide the list while reading"),
                ("esc ← h", "Back to the list (esc quits there)"),
                (
                    "^j ^k ^↓ ^↑",
                    "Next / previous story, reading (⇧↓ ⇧↑ > < too)",
                ),
                ("1-7", "Top, New, Best, Ask, Show, Jobs; Saved"),
                ("/", "Filter the list by title (fuzzy)"),
                (
                    "s",
                    "Search all of HN's stories (⇥ best or newest, ⇧⇥ how far back), or open a link or id",
                ),
                ("i", "Replies to you, to your latest comments and stories"),
            ],
        ),
        (
            "Comments",
            &[
                ("C", "To the comments, and back"),
                (
                    "↓ ↑ j k",
                    "Next / previous comment, or link in it (w opens it)",
                ),
                ("] [", "Next / previous comment (or heading)"),
                ("} {", "Next / previous thread, skipping replies"),
                ("space", "On a comment: fold it and its replies, or unfold"),
                ("F E", "Fold every thread to one line / unfold everything"),
                ("o", "Outline: the text follows as you move (/ filters)"),
                ("O", "Keep the outline open beside the story"),
            ],
        ),
        (
            "Links and searching",
            &[
                (
                    "⏎",
                    "On a highlighted link: read it here, as an article (esc comes back)",
                ),
                (
                    "f",
                    "Follow a link (type the letters shown on it), the same way",
                ),
                (
                    "w W",
                    "Open the story's link (or the highlighted one) / its HN page in the browser",
                ),
                ("/ n N", "Reading: search; next / previous match"),
                ("^s ^r", "Search forward / back; typing: next / previous"),
            ],
        ),
        (
            "Yours",
            &[
                (
                    "v",
                    "Upvote the selected comment, or above the comments, the story; again, unvote",
                ),
                (
                    "r",
                    "Reply to the selected comment, or above the comments, the story (in a box)",
                ),
                (
                    "c",
                    "Copy: the story's link, the comment, the article… (or drag over text)",
                ),
                ("S", "Save the story to read later, or no longer"),
                ("m", "Mark the story read, or unread again (in the list)"),
                (
                    "x X",
                    "Hide the story from the lists, or bring it back / show the hidden",
                ),
                ("L", "Log in to HN, or out"),
            ],
        ),
        (
            "Everything else",
            &[
                ("R", "Reload"),
                ("t", "Pick a color theme"),
                ("^z", "Suspend: fg in the shell comes back"),
                ("q", "Quit"),
                ("Q", "Quit from anywhere"),
            ],
        ),
    ];
    let key_width = SECTIONS
        .iter()
        .flat_map(|(_, keys)| keys.iter())
        .map(|(k, _)| wrap::width(k))
        .max()
        .unwrap_or(0);
    let mut rows: Vec<Line> = Vec::new();
    let mut breaks = Vec::new();
    for (title, keys) in SECTIONS {
        if !rows.is_empty() {
            breaks.push(rows.len());
            rows.push(Line::default());
        }
        rows.push(Line::from(title.bold().underlined()));
        rows.extend(keys.iter().map(|(k, what)| {
            let pad = key_width - wrap::width(k);
            Line::from(vec![
                format!("{k}{}   ", " ".repeat(pad)).bold(),
                Span::raw(*what),
            ])
        }));
    }
    let area = f.area();
    let mut lines = help_columns(rows, &breaks, area);
    lines.push(Line::default());
    lines.push(Line::from("Press any key to close").dim());
    let width = (lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4).min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .title(" Keys ")
                .padding(Padding::horizontal(1)),
        ),
        rect,
    );
}

/// "Comments (187) › alice · 3h ago", dropping outer sections to fit
/// `room` columns.
fn section_trail(section: &[String], room: usize) -> Option<String> {
    for skip in 0..section.len() {
        let mut trail = section[skip..].join(" › ");
        if skip > 0 {
            trail.insert_str(0, "… › ");
        }
        if wrap::width(&trail) <= room {
            return Some(trail);
        }
    }
    // Even the innermost section alone is too long: cut it short, unless
    // there's too little room for that to say anything.
    let last = section.last()?;
    if room < 8 {
        return None;
    }
    let mut trail = String::from("… › ");
    for c in last.chars() {
        if wrap::width(&trail) + wrap::width(c.encode_utf8(&mut [0; 4])) + 1 > room {
            break;
        }
        trail.push(c);
    }
    trail.push('…');
    Some(trail)
}

/// The help's rows, in one column, or in two side by side when one is too
/// tall for the screen and two fit across it.
/// `rows` in two columns side by side, when they're too tall for `area`
/// and there's room: split at the blank line of `breaks` nearest halfway,
/// so a section stays whole, or else halfway.
fn help_columns(rows: Vec<Line<'static>>, breaks: &[usize], area: Rect) -> Vec<Line<'static>> {
    // The border and padding, and the blank line and "Press any key" below.
    const FRAME_HEIGHT: usize = 4;
    const FRAME_WIDTH: usize = 4;
    const GAP: usize = 4;
    let column = rows.iter().map(Line::width).max().unwrap_or(0);
    let tall = rows.len() + FRAME_HEIGHT > usize::from(area.height);
    if !tall || 2 * column + GAP + FRAME_WIDTH > usize::from(area.width) {
        return rows;
    }
    // The taller column as short as can be; on a tie, the left the taller.
    let tallest = |b: usize| (b.max(rows.len() - b - 1), std::cmp::Reverse(b));
    let (half, skip) = match breaks.iter().copied().min_by_key(|&b| tallest(b)) {
        Some(b) => (b, 1),
        None => (rows.len().div_ceil(2), 0),
    };
    let mut rows = rows.into_iter();
    let left: Vec<Line> = rows.by_ref().take(half).collect();
    let right: Vec<Line> = rows.skip(skip).collect();
    (0..left.len().max(right.len()))
        .map(|i| {
            let mut line = left.get(i).cloned().unwrap_or_default();
            if let Some(r) = right.get(i) {
                let pad = column - line.width() + GAP;
                line.spans.push(Span::raw(" ".repeat(pad)));
                line.spans.extend(r.spans.clone());
            }
            line
        })
        .collect()
}

/// Emacs's movement keys, as the keys they stand for, so they work
/// wherever those do: C-n C-p for ↓ ↑, C-v M-v for a page, M-< M-> for
/// the ends, and C-g for Esc.
fn emacs(key: KeyEvent) -> KeyEvent {
    let ctrl = key.modifiers == KeyModifiers::CONTROL;
    let alt = key.modifiers.difference(KeyModifiers::SHIFT) == KeyModifiers::ALT;
    let code = match key.code {
        KeyCode::Char('n') if ctrl => KeyCode::Down,
        KeyCode::Char('p') if ctrl => KeyCode::Up,
        KeyCode::Char('v') if ctrl => KeyCode::PageDown,
        KeyCode::Char('v') if alt => KeyCode::PageUp,
        KeyCode::Char('<') if alt => KeyCode::Home,
        KeyCode::Char('>') if alt => KeyCode::End,
        KeyCode::Char('g') if ctrl => KeyCode::Esc,
        _ => return key,
    };
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn section_trail_drops_outer_sections_to_fit() {
        let s: Vec<String> = ["Guide", "Install", "On Windows"].map(String::from).into();
        assert_eq!(
            section_trail(&s, 80).unwrap(),
            "Guide › Install › On Windows"
        );
        assert_eq!(section_trail(&s, 25).unwrap(), "… › Install › On Windows");
        assert_eq!(section_trail(&s, 15).unwrap(), "… › On Windows");
        assert_eq!(section_trail(&s, 10).unwrap(), "… › On Wi…");
        assert_eq!(section_trail(&s, 5), None);
        assert_eq!(section_trail(&[], 80), None);
    }

    #[test]
    fn emacs_keys_stand_for_the_usual_ones() {
        let k = |c, m| emacs(KeyEvent::new(KeyCode::Char(c), m)).code;
        assert_eq!(k('n', KeyModifiers::CONTROL), KeyCode::Down);
        assert_eq!(k('p', KeyModifiers::CONTROL), KeyCode::Up);
        assert_eq!(k('v', KeyModifiers::CONTROL), KeyCode::PageDown);
        assert_eq!(k('v', KeyModifiers::ALT), KeyCode::PageUp);
        assert_eq!(k('>', KeyModifiers::ALT), KeyCode::End);
        assert_eq!(k('g', KeyModifiers::CONTROL), KeyCode::Esc);
        assert_eq!(k('n', KeyModifiers::NONE), KeyCode::Char('n'));
        assert_eq!(k('<', KeyModifiers::SHIFT), KeyCode::Char('<'));
    }

    #[test]
    fn titles_mark_prefixes_batches_and_years() {
        let marked = |title: &str| -> String {
            title
                .chars()
                .zip(title_tokens(title))
                .map(|(c, s)| if s == Style::new() { '.' } else { c })
                .collect()
        };
        assert_eq!(marked("Show HN: Foo (YC W24)"), "Show HN:.....(YC W24)");
        assert_eq!(marked("A paper (1987) [pdf]"), "........(1987).[pdf]");
        assert_eq!(marked("Why (2012-2024) (plain)"), "....(2012-2024)........");
        assert_eq!(
            marked("Not at the start: Ask HN: (YC Q99) (123)"),
            ".".repeat(40)
        );
        assert_eq!(marked("Unclosed (1987"), ".".repeat(14));
    }

    #[test]
    fn help_goes_to_two_columns_only_when_too_short() {
        let rows =
            || -> Vec<Line<'static>> { (0..10).map(|i| Line::from(format!("row {i}"))).collect() };
        let area = |width, height| Rect::new(0, 0, width, height);
        assert_eq!(help_columns(rows(), &[], area(80, 14)).len(), 10);
        let two = help_columns(rows(), &[], area(80, 13));
        assert_eq!(two.len(), 5);
        assert_eq!(text(&two[0]), "row 0    row 5");
        assert_eq!(help_columns(rows(), &[], area(17, 13)).len(), 10);
        // At the break nearest halfway, without its blank line: a section
        // stays whole.
        let two = help_columns(rows(), &[3, 6], area(80, 13));
        assert_eq!(two.len(), 6);
        assert_eq!(text(&two[0]), "row 0    row 7");
        assert_eq!(text(&two[5]), "row 5");
    }

    #[test]
    fn titles_wrap_at_spaces_instead_of_being_cut() {
        let story = Story {
            title: "A rather long title for a story".into(),
            url: Some("https://www.example.com/x".into()),
            ..Story::default()
        };
        let texts = |width| -> Vec<String> {
            title_lines(Some(&story), &[], None, Mark::None, width)
                .iter()
                .map(text)
                .collect()
        };
        assert_eq!(texts(40), [" • A rather long title for a story"]);
        assert_eq!(texts(22), [" • A rather long title", "   for a story"]);
        // A word too long for a row breaks mid-word.
        assert_eq!(texts(6)[..3], [" • A", "   rat", "   her"]);
        assert_eq!(texts(22).concat(), " • A rather long title   for a story");
    }

    #[test]
    fn mutes_sites_and_words() {
        let story = |title: &str, url: &str| Story {
            title: title.into(),
            url: Some(url.into()),
            ..Story::default()
        };
        let mute = ["medium.com".to_string(), "AI".into(), "web3 wallet".into()];
        assert!(muted(&story("x", "https://medium.com/a"), &mute));
        assert!(muted(&story("x", "https://blog.medium.com/a"), &mute));
        assert!(!muted(&story("x", "https://notmedium.com/a"), &mute));
        assert!(muted(&story("The AI boom", "https://a.b"), &mute));
        assert!(muted(&story("Why AI's hype", "https://a.b"), &mute));
        assert!(!muted(&story("Hawaii", "https://a.b"), &mute));
        assert!(muted(
            &story("A Web3 wallet for cats", "https://a.b"),
            &mute
        ));
        assert!(!muted(&story("A wallet for web3", "https://a.b"), &mute));
    }

    #[test]
    fn read_stories_say_how_many_comments_theyve_had_since() {
        let story = Story {
            title: "Title".into(),
            descendants: 12,
            ..Story::default()
        };
        let seen = Seen {
            at: 1,
            newest: 5,
            count: 9,
        };
        let lines = title_lines(Some(&story), &[], Some(&seen), Mark::None, 40);
        assert_eq!(text(&lines[0]), " • Title +3");
        let title = lines[0]
            .spans
            .iter()
            .find(|s| s.content.contains("Title"))
            .unwrap();
        assert!(title.style.add_modifier.contains(Modifier::DIM));
        let caught_up = Seen { count: 12, ..seen };
        assert_eq!(
            text(&title_lines(Some(&story), &[], Some(&caught_up), Mark::None, 40)[0]),
            " • Title"
        );
    }

    /// Reading a story remembers it, and its comments stay marked new
    /// until another story is read.
    #[test]
    fn reading_remembers_and_marks_new_comments_until_you_move_on() {
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        let comment = |id| crate::hn::Comment {
            id,
            by: "x".into(),
            text: "hi".into(),
            ..crate::hn::Comment::default()
        };
        for id in [1, 2] {
            app.stories.insert(
                id,
                Story {
                    id,
                    title: "t".into(),
                    descendants: 2,
                    ..Story::default()
                },
            );
        }
        app.seen.stories.insert(
            1,
            Seen {
                at: 1,
                newest: 100,
                count: 1,
            },
        );
        app.threads.insert(1, Ok(vec![comment(100), comment(200)]));
        app.ids = Some(vec![1, 2]);
        app.refresh();

        app.read_selected();
        assert!(app.markdown(1, false).contains("(2, 1 new)"));
        // Seen now goes up to the newest, but it's still marked while read.
        assert_eq!(app.seen.stories[&1].newest, 200);
        assert_eq!(app.seen.stories[&1].count, 2);
        app.next_story(1);
        assert!(app.seen.stories.contains_key(&2));
        let md = app.markdown(1, false);
        assert!(!md.contains("`new`") && !md.contains("new)"), "{md}");
    }

    /// Following a web link reads it here, as an article; a link in it
    /// reads that too; and Esc, or clicking `esc Back`, comes back a page
    /// at a time.
    #[test]
    fn reads_web_pages_here_and_comes_back() {
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        let url = "https://example.com/post";
        let story = Story {
            id: 1,
            title: "Story".into(),
            url: Some(url.into()),
            ..Story::default()
        };
        app.stories.insert(1, story);
        app.ids = Some(vec![1]);
        app.refresh();
        app.read_selected();
        // The story's own link is the article already shown.
        app.follow(url);
        assert!(app.page.is_none());

        let first = "https://example.org/a";
        app.follow(first);
        assert_eq!(app.page, Some(nav::Page::Web(first.into())));
        assert!(app.visited.contains(first), "dimmed, as opened");
        let md = app.page_markdown(&nav::Page::Web(first.into()));
        assert!(
            md.starts_with("# example\\.org") && md.contains("Loading"),
            "{md}"
        );
        // Its article comes, and shows under its title.
        let article = Article::Text {
            md: "Some text, and [another page](<https://example.net/b>).".into(),
            words: 5,
            title: "A page".into(),
        };
        app.articles.insert(Source::Page(first.into()), article);
        app.rebuild_source(&Source::Page(first.into()));
        let md = app.page_markdown(&nav::Page::Web(first.into()));
        assert!(
            md.starts_with("# A page\n\n[example\\.org](<https://example.org/a>) · 1 min read"),
            "{md}"
        );
        assert!(md.contains("Some text"), "{md}");

        app.follow("https://example.net/b");
        assert_eq!(
            app.page,
            Some(nav::Page::Web("https://example.net/b".into()))
        );
        // Esc back to the first page; clicking `esc Back`, to the story.
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.page, Some(nav::Page::Web(first.into())));
        app.header_hits = (0, vec![(0, 8, HeaderHit::Back)]);
        app.click_header(2, 0);
        assert!(app.page.is_none() && app.reading == Some(1) && app.focus == Focus::Reader);
    }

    /// Following HN links opens stories and people's pages here, and Esc
    /// comes back through them, each where it was, then to the list.
    #[test]
    fn follows_hn_links_and_comes_back() {
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        for id in [1, 2] {
            app.stories.insert(
                id,
                Story {
                    id,
                    title: format!("Story {id}"),
                    ..Story::default()
                },
            );
        }
        app.ids = Some(vec![1]);
        app.refresh();
        app.read_selected();
        app.follow("https://news.ycombinator.com/item?id=2");
        assert_eq!(app.reading, Some(2));
        app.follow("https://news.ycombinator.com/user?id=pg");
        assert_eq!(app.page, Some(nav::Page::User("pg".into())));
        assert!(app.current().is_some());

        // Tab to the list and back keeps the page and the way back.
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(app.focus == Focus::Reader);
        assert_eq!(app.page, Some(nav::Page::User("pg".into())));

        app.key(esc);
        assert!(app.page.is_none() && app.reading == Some(2));
        app.key(esc);
        assert!(app.focus == Focus::Reader && app.reading == Some(1));
        app.key(esc);
        assert!(app.focus == Focus::List);
        // A link to the story on screen goes to its comments, not a new page.
        app.focus = Focus::Reader;
        app.follow("https://news.ycombinator.com/item?id=1");
        assert!(app.history.is_empty());
    }

    /// Enter: from the story beside the list to full screen, and from full
    /// screen back to the list, on the same story, with it beside.
    #[test]
    fn enter_goes_full_screen_and_back() {
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        app.body_width = 160;
        app.ids = Some(vec![1, 2, 3]);
        app.refresh();
        app.select_by(1);
        app.key(tab);
        assert!(app.focus == Focus::Reader && app.list_in_reader);
        app.key(enter);
        assert!(
            app.focus == Focus::Reader && !app.list_in_reader,
            "full screen"
        );
        app.key(enter);
        assert!(app.focus == Focus::List, "back to the list");
        assert_eq!(app.selected_id(), Some(2), "where it was");
        assert_eq!(app.current_key(), Some((2, false)), "the story beside it");
        // l goes back to the right, with the list beside, whatever Enter
        // did before; Enter from the list, full screen.
        let l = KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE);
        app.key(l);
        assert!(
            app.focus == Focus::Reader && app.list_in_reader,
            "beside the list"
        );
        app.key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        assert!(app.focus == Focus::List);
        app.key(enter);
        assert!(
            app.focus == Focus::Reader && !app.list_in_reader,
            "full screen from the list"
        );
        app.key(enter);
        // Too narrow for two panes: the story's alone, so back to the list.
        app.body_width = 70;
        app.list_in_reader = true;
        app.key(tab);
        app.key(enter);
        assert!(app.focus == Focus::List);
    }

    /// A newer list (the fetched one, after the cached one) starts at the
    /// top, till a story's been chosen; then that one stays selected.
    #[test]
    fn a_newer_list_starts_at_the_top_till_one_is_chosen() {
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        app.ids = Some(vec![1, 2, 3]);
        app.refresh();
        assert_eq!(app.selected_id(), Some(1));
        app.ids = Some(vec![5, 1, 2]);
        app.refresh();
        assert_eq!(app.selected_id(), Some(5), "the top, not the old top");
        app.select_by(1);
        app.ids = Some(vec![6, 5, 1]);
        app.refresh();
        assert_eq!(app.selected_id(), Some(1), "the one chosen");
    }

    /// Tab goes back and forth between the list and the story: on a wide
    /// terminal with both on screen, otherwise to the story alone.
    #[test]
    fn tab_switches_views() {
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        for (width, both) in [(WIDE, true), (WIDE - 1, false)] {
            let mut app = App::new(
                Theme::plain(),
                None,
                Fetcher::start(Cache::none()),
                SeenStore::load(None, 0),
            );
            app.body_width = width;
            app.ids = Some(vec![1, 2]);
            app.refresh();
            assert!(!app.key(tab));
            assert!(app.focus == Focus::Reader && app.reading == Some(1));
            assert_eq!(app.list_in_reader, both, "{width}");
            // Back in the list, the story being read stays whole.
            assert!(!app.key(tab));
            assert!(app.focus == Focus::List);
            assert_eq!(app.current_key(), Some((1, false)));
            app.select_by(1);
            assert_eq!(app.current_key(), Some((2, true)));
        }
    }

    /// `>` and `<` go to the next and previous story, opening it when
    /// reading, and stop at the ends.
    #[test]
    fn next_and_previous_story() {
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        app.ids = Some(vec![1, 2, 3]);
        app.refresh();
        app.key(key('>'));
        assert_eq!(app.selected_id(), Some(2));
        assert!(app.focus == Focus::List);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.key(key('>'));
        assert!(app.focus == Focus::Reader && app.reading == Some(3));
        app.key(key('>'));
        assert_eq!(app.reading, Some(3));
        assert_eq!(app.flash.as_deref(), Some("Last story"));
        app.key(key('<'));
        assert_eq!(app.reading, Some(2));
        // Shift and the arrows do the same while reading.
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT));
        assert_eq!(app.reading, Some(1));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(app.reading, Some(2));
        // And Ctrl, with the arrows or on the home row.
        app.key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(app.reading, Some(1));
        app.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(app.reading, Some(2));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL));
        assert_eq!(app.reading, Some(3));
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL));
        assert_eq!(app.reading, Some(2));
    }

    /// Esc and ← go from the story back to the list; only Esc in the list
    /// quits, and ← there does nothing.
    #[test]
    fn left_goes_back_but_never_quits() {
        let mut app = App::new(
            Theme::plain(),
            None,
            Fetcher::start(Cache::none()),
            SeenStore::load(None, 0),
        );
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        app.focus = Focus::Reader;
        assert!(!app.key(key(KeyCode::Left)));
        assert!(app.focus == Focus::List);
        assert!(!app.key(key(KeyCode::Left)));
        assert!(!app.key(key(KeyCode::Left)));
        app.focus = Focus::Reader;
        assert!(!app.key(key(KeyCode::Esc)));
        assert!(app.focus == Focus::List);
        assert!(app.key(key(KeyCode::Esc)));
    }
}
