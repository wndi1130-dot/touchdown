use crate::clipboard::Desk;
use crate::goal::{self, Files, Goal, passed, tail};
use crate::input::Input;
use crate::logo;
use crate::markdown::Markdown;
use crate::notify::{self, Terminal};
use crate::picture::{self, Picture};
use crate::screen::{Page, Screen};
use crate::status::{Sign, State};
use crate::style::*;
use crate::worker::{self, Job, Msg, Ready};
use crossterm::event::{
    Event as Term, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::io::Write;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use touchdown_core::agent::{RAN, breakdown, can_go_on, side_question};
use touchdown_core::config::Presets;
use touchdown_core::config::Think;
use touchdown_core::connect::{self, Connected, Field, Login};
use touchdown_core::diff::{Change, DiffLine};
use touchdown_core::fetch::{self, Found};
use touchdown_core::ideas::{Act, Idea, ago};
use touchdown_core::programs::Programs;
use touchdown_core::session::Session;
use touchdown_core::skills::Skill;
use touchdown_core::tools::is_prose;
use touchdown_core::ui::{Member, Status};
use touchdown_core::{Answer, Config, Event, Mode, Options, Outcome, Question, Router};
use touchdown_core::{config, git};
use touchdown_models::catalog::dollars;
use touchdown_models::{Cancel, Kind, Message, Secret};

const COMMANDS: &[(&str, &str)] = &[
    ("/model", "switch model"),
    ("/effort", "how long the model thinks: auto, low, medium or high"),
    ("/login", "add a provider or key, or web search"),
    ("/diff", "everything that changed in this conversation"),
    ("/undo", "take back the last change"),
    ("/continue", "go on after a stop, an error or a limit (F5)"),
    ("/stop", "end an app or server that the agent left open for you"),
    ("/rewind", "go back to an earlier message (esc esc)"),
    ("/copy", "put the last answer on the clipboard"),
    ("/btw", "ask something on the side: /btw why this file?"),
    ("/clear", "start a new conversation"),
    ("/resume", "open an earlier conversation"),
    ("/parallel", "several agents at once: /parallel tests for login and for search"),
    ("/mode", "auto, ask or plan (shift+tab)"),
    ("/cost", "tokens and money used"),
    ("/context", "what fills the model's memory"),
    ("/compact", "shorten a long conversation"),
    ("/skills", "list skills, or add one: /skills add <GitHub link>"),
    ("/brain", "what is remembered about this project"),
    ("/help", "keys and commands"),
    ("/quit", "leave"),
];

/// For `/help`, and for `?` in the empty box.
const KEYS: &[(&str, &str)] = &[
    ("enter", "send · alt+enter, or \\ then enter, adds a line"),
    ("esc", "stop · empty the box · twice: go back to an earlier message"),
    ("f5", "go on after a stop or an error"),
    ("!command", "run a command yourself, without the sandbox; the model sees what it says"),
    ("@file", "add a file or picture · ctrl+v adds a picture from the clipboard"),
    ("↑  ctrl+r", "what you sent before · search in it"),
    ("ctrl+g", "write the message in your editor"),
    ("ctrl+_", "undo in the box · alt+_ brings it back"),
    ("ctrl+u/k/w", "cut the line to the left, to the right, or a word · ctrl+y puts it back"),
    ("alt+d", "cut the word ahead"),
    ("shift+tab", "change the mode"),
    ("ctrl+p", "hide or show the panel"),
    ("ctrl+l", "draw the screen again"),
    ("ctrl+z", "back to the shell; fg returns"),
    ("page up", "scroll, as with the mouse wheel · mark text with the mouse to copy it"),
];

/// How a skill that was called by name is put to the model.
const USE_SKILL: &str = "Use the skill `";
/// A key that comes this soon after another was not pressed by hand: it is part of a paste, in a terminal
/// that does not say so.
const BY_HAND: Duration = Duration::from_millis(20);
const DOTS: usize = 3;
/// Columns of the panel, and how wide a window must be to have one.
const SIDE: usize = 28;
const WIDE: usize = 92;

/// What the terminal is needed for, so that the app has to step aside.
#[derive(Debug, PartialEq)]
pub enum Aside {
    /// The user writes the message in their own editor.
    Editor(String),
    /// Back to the shell until `fg`.
    Shell,
}

struct Running {
    id: u64,
    title: String,
    /// The tool's own name.
    name: String,
    path: Option<String>,
    note: String,
    since: Instant,
    /// What it looks like, for pictures and videos.
    making: Option<Making>,
}

struct Making {
    what: &'static str,
    prompt: String,
    shape: f64,
    label: String,
    done: Option<Picture>,
}

#[derive(Default)]
struct Opening {
    place: String,
    branch: Option<String>,
    root: std::path::PathBuf,
    /// Started with a task: no logo.
    short: bool,
}

struct Asking {
    q: Question,
    reply: mpsc::Sender<Answer>,
    since: Instant,
    /// The user said no and is writing why.
    why: Option<Input>,
}

enum Pick {
    Model,
    Provider,
    Session,
    /// Something that was asked before, to ask it again.
    Asked,
    /// An earlier message to go back to.
    Point,
    /// What goes back with that message: its id and text.
    Back(String, String),
    /// Skills to add.
    Skill(Found),
}

struct Picker {
    what: Pick,
    /// Value and label.
    all: Vec<(String, String)>,
    filter: String,
    at: usize,
}

impl Picker {
    fn shown(&self) -> Vec<&(String, String)> {
        let words: Vec<String> = self.filter.to_lowercase().split_whitespace().map(String::from).collect();
        let has = |t: &str| {
            let t = t.to_lowercase();
            words.iter().all(|w| t.contains(w))
        };
        // These have ids that are not on the screen, so nobody can mean them.
        let hidden = matches!(self.what, Pick::Point | Pick::Session | Pick::Back(..));
        let mut v: Vec<_> =
            self.all.iter().filter(|(v, l)| if hidden { has(l) } else { has(&format!("{v} {l}")) }).collect();
        // A match in the name comes before one in the description.
        if !hidden {
            v.sort_by_cached_key(|(name, _)| !has(name));
        }
        v
    }
}

/// Signing in: one line to fill in after another. Keys never reach the conversation or the input history.
struct Form {
    login: Login,
    /// What is still missing; the first one is being typed.
    left: Vec<Field>,
    input: Input,
    /// What was wrong with the last answer.
    wrong: String,
    /// A key that nobody could check. Enter alone tries it again.
    again: Option<Secret>,
}

/// One conversation: the user's own, or that of a helper.
struct View {
    /// The folder it works in.
    root: std::path::PathBuf,
    /// The rest of the screen, while another conversation is shown.
    page: Page,
    status: Status,
    busy: Option<Instant>,
    activity: String,
    running: Vec<Running>,
    /// A finished picture that is still coming out of the dots.
    revealing: Option<(Picture, Instant)>,
    text: String,
    markdown: Markdown,
    first_text: bool,
    /// What to do next, and which one Enter would choose.
    ideas: Vec<Idea>,
    chosen: Option<usize>,
    goal: Goal,
    files: Files,
    /// Something was changed or tested, so there is something to show beside the conversation.
    playing: bool,
    /// Files read one after the other share a line.
    reads: Vec<String>,
    queued: Vec<String>,
    /// The answer that is being written, and the last whole one.
    answer: String,
    answered: String,
}

impl Default for View {
    fn default() -> Self {
        View {
            root: Default::default(),
            page: Page::default(),
            status: Default::default(),
            busy: Default::default(),
            activity: Default::default(),
            running: Default::default(),
            revealing: Default::default(),
            text: Default::default(),
            markdown: Default::default(),
            first_text: true,
            ideas: Default::default(),
            chosen: Default::default(),
            goal: Default::default(),
            files: Default::default(),
            playing: Default::default(),
            reads: Default::default(),
            queued: Default::default(),
            answer: Default::default(),
            answered: Default::default(),
        }
    }
}

/// A helper and its conversation.
struct Tab {
    who: Member,
    view: View,
    /// When it began. At most four work at once, so some wait.
    since: Option<Instant>,
    /// Whether it went well, how it ended, and how long it took.
    end: Option<(bool, String, u64)>,
    /// What it did last.
    step: String,
}

pub struct App<W: Write> {
    screen: Screen<W>,
    /// The conversation on the screen.
    v: View,
    crew: Vec<Tab>,
    /// 0 is the user's own conversation, 1 the first helper. The one shown has swapped places with `v`.
    now: usize,
    /// Where each tab is, for clicks: first and last column.
    tabs: Vec<(usize, usize)>,
    router: Arc<Router>,
    tx: mpsc::Sender<Msg>,
    jobs: Option<mpsc::Sender<Job>>,
    next_model: worker::Next,
    options: Option<Options>,
    /// The start screen; it stays at the top of the conversation.
    opening: Opening,
    cancel: Cancel,
    /// Apps and servers that stay open for the user.
    programs: Arc<Programs>,
    ready: Option<Ready>,
    /// The last request was stopped or failed, so F5 can go on with it.
    unfinished: bool,
    mode: Mode,
    input: Input,
    /// Sent before the agent was ready.
    waiting: Vec<String>,
    asking: Vec<Asking>,
    picker: Option<Picker>,
    form: Option<Form>,
    /// Rows of the panel that open a file, and the tab it belongs to.
    spots: Vec<(usize, String, usize)>,
    suggest: usize,
    frame: usize,
    leaving: Option<Instant>,
    /// Esc was pressed once with nothing to stop.
    back: Option<Instant>,
    /// Text was just put on the clipboard.
    copied: Option<Instant>,
    desk: Desk,
    terminal: Terminal,
    /// What the terminal shows about the work, for example in its tab.
    sign: Sign,
    /// How the last work ended.
    ended: State,
    /// Whether the terminal has the keyboard. Many say so only when it changes, and some never do.
    focused: Option<bool>,
    /// When the user last did something here.
    active: Instant,
    /// The user was called and has not come back yet.
    called: bool,
    /// A picture is being read from the clipboard.
    pasting: Option<Cancel>,
    spent_before: f64,
    failed: Option<String>,
    /// What the user asked for before any model was connected.
    kept: Option<String>,
    /// The last sign-in, to try again. A key that was typed stays in memory only until it is clear.
    tried: Option<Login>,
    /// When the list of providers opened, until something is known about this computer.
    listed: Option<Instant>,
    last_key: Option<Instant>,
    /// When the key that is handled now was pressed, if that is known.
    typed_at: Option<Instant>,
    /// Set by a key. Whoever owns the terminal does it before the next `draw`.
    pub aside: Option<Aside>,
    pub quit: bool,
}

impl<W: Write> App<W> {
    pub fn new(
        out: W,
        size: (u16, u16),
        router: Arc<Router>,
        options: Options,
        tx: mpsc::Sender<Msg>,
    ) -> Self {
        let mode = options.mode;
        App {
            screen: Screen::new(out, size),
            v: View::default(),
            crew: vec![],
            now: 0,
            tabs: vec![],
            router,
            tx,
            jobs: None,
            next_model: Default::default(),
            options: Some(options),
            opening: Opening::default(),
            cancel: Cancel::default(),
            programs: Default::default(),
            ready: None,
            unfinished: false,
            mode,
            input: Input::default(),
            waiting: vec![],
            asking: vec![],
            picker: None,
            form: None,
            spots: vec![],
            suggest: 0,
            frame: 0,
            leaving: None,
            back: None,
            copied: None,
            // Tests bring their own programs and never read the real clipboard.
            desk: if cfg!(test) { Desk::default() } else { Desk::here() },
            terminal: if cfg!(test) { Terminal::default() } else { Terminal::here() },
            sign: if cfg!(test) { Sign::new(false) } else { Sign::here() },
            ended: State::Idle,
            focused: None,
            active: Instant::now(),
            called: false,
            pasting: None,
            spent_before: 0.0,
            failed: None,
            kept: None,
            tried: None,
            listed: None,
            last_key: None,
            typed_at: None,
            aside: None,
            quit: false,
        }
    }

    pub fn start(&mut self, first: Option<String>) {
        let mut o = self.options.take().expect("started once");
        o.programs = Some(self.programs.clone());
        let place = o.dir.canonicalize().unwrap_or(o.dir.clone());
        let place = clean(&place.display().to_string());
        let place = match std::env::var("HOME") {
            Ok(h) if place == h => "~".into(),
            Ok(h) if h.len() > 1 && place.starts_with(&format!("{h}/")) => format!("~{}", &place[h.len()..]),
            _ => place,
        };
        let root = config::project_root(&o.dir).unwrap_or(o.dir.clone());
        self.v.root = root.clone();
        self.opening = Opening { place, branch: git::branch(&root), root, short: first.is_some() };
        self.draw();
        let next = self.next_model.clone();
        self.jobs = Some(worker::spawn(self.router.clone(), o, self.cancel.clone(), next, self.tx.clone()));
        if let Some(f) = first {
            self.submit(f);
        }
        if !self.router.has_model() && self.picker.is_none() {
            self.pick_provider();
        }
        self.draw();
    }

    // ---- tabs -------------------------------------------------------------------------------

    /// Trades the conversation on the screen for the one kept in that tab.
    fn trade(&mut self, tab: usize) {
        let kept = &mut self.crew[tab].view;
        std::mem::swap(&mut self.v, kept);
        self.screen.swap(&mut self.v.page);
        std::mem::swap(&mut self.v.page, &mut kept.page);
    }

    /// Makes a conversation the current one: 0 is the user's own.
    fn go(&mut self, to: usize) {
        if to == self.now || to > self.crew.len() {
            return;
        }
        if self.now > 0 {
            self.trade(self.now - 1);
        }
        if to > 0 {
            self.trade(to - 1);
        }
        self.now = to;
    }

    /// Does something in another conversation without showing it.
    fn within(&mut self, tab: usize, f: impl FnOnce(&mut Self)) {
        let shown = self.now;
        self.go(tab);
        f(self);
        self.go(shown);
    }

    fn view(&self, tab: usize) -> &View {
        match tab {
            _ if tab == self.now => &self.v,
            0 => &self.crew[self.now - 1].view,
            _ => &self.crew[tab - 1].view,
        }
    }

    /// The conversation on the screen works, or belongs to a helper that is about to start.
    fn works(&self) -> bool {
        self.v.busy.is_some() || self.now > 0 && self.crew[self.now - 1].end.is_none()
    }

    /// The helpers work now, or their work is being combined.
    fn crew_works(&self) -> bool {
        !self.crew.is_empty() && self.view(0).running.iter().any(|r| r.name == "start_agents")
    }

    fn finished(&self) -> usize {
        self.crew.iter().filter(|t| t.end.is_some()).count()
    }

    fn drop_crew(&mut self) {
        self.go(0);
        self.crew.clear();
        self.tabs.clear();
    }

    fn mark(&self, i: usize) -> String {
        let t = &self.crew[i];
        match &t.end {
            _ if self.asking.iter().any(|a| a.q.from == Some(i)) => yellow("?"),
            Some((true, ..)) => green("✓"),
            Some(_) => red("✗"),
            None if t.since.is_none() => dim("·"),
            None => accent("●"),
        }
    }

    fn bar(&mut self) -> Vec<String> {
        self.tabs.clear();
        if self.crew.is_empty() {
            return vec![];
        }
        let cols = self.screen.full - 4;
        let own = if self.view(0).busy.is_none() { format!(" {}", green("✓")) } else { String::new() };
        let names = |long: bool| -> Vec<(String, String)> {
            let mut v = vec![("Main".to_string(), own.clone())];
            v.extend(self.crew.iter().enumerate().map(|(i, t)| {
                let name =
                    if long { format!("{} {}", i + 1, clean(&t.who.name)) } else { format!("{}", i + 1) };
                (name, format!(" {}", self.mark(i)))
            }));
            v
        };
        let size = |v: &[(String, String)]| v.iter().map(|(n, m)| width(n) + width(m) + 3).sum::<usize>();
        let mut all = names(true);
        if size(&all) > cols {
            all = names(false);
        }
        let (mut line, mut at) = (String::new(), 2);
        for (i, (n, m)) in all.iter().enumerate() {
            let label = format!(" {}{m} ", if i == self.now { selected(n) } else { dim(n) });
            let w = width(&label);
            let shown = if i == self.now { band(Band::Chosen, &label, w) } else { None };
            line += &shown.unwrap_or(label);
            line.push(' ');
            self.tabs.push((at, at + w));
            at += w + 1;
        }
        let help = if at + 14 <= cols { dim("← → switches") } else { String::new() };
        let line = format!("  {}", ends(&line, &help, cols));
        match self.screen.rows >= 16 {
            true => vec![line, format!("  {}", dim(&"─".repeat(cols)))],
            false => vec![line],
        }
    }

    /// `48s · $0.004`
    fn bill_of(&self, i: usize) -> String {
        let t = &self.crew[i];
        let secs = t.end.as_ref().map(|e| e.2).or(t.since.map(|s| s.elapsed().as_secs()));
        let s = &self.view(i + 1).status;
        let own = if s.own > 0.0 && !s.plan { format!(" · {}", round(s.own)) } else { String::new() };
        secs.map_or("waits".into(), |s| time(s) + &own)
    }

    /// Every helper with what it does now, for the main conversation.
    fn overview(&self, cols: usize) -> Vec<String> {
        let mut out = vec![];
        let tall = self.crew.len() <= 4 && self.screen.rows >= 24;
        let wide = self.crew.iter().map(|t| width(&clean(&t.who.name))).max().unwrap_or(0);
        for (i, t) in self.crew.iter().enumerate() {
            let step = match &t.end {
                Some((_, words, _)) => clean(words),
                None => t.step.clone(),
            };
            let name = clean(&t.who.name);
            // The states stand in one column.
            let gap = if tall { 0 } else { wide.saturating_sub(width(&name)) };
            let name = format!("{}  {}{}", accent(&(i + 1).to_string()), bold(&name), " ".repeat(gap));
            let step = format!("{} {}", self.mark(i), dim(&step));
            let bill = dim(&self.bill_of(i));
            if tall {
                out.push(format!("  {}", ends(&name, &bill, cols)));
                out.push(format!("     {}", fit(&step, cols.saturating_sub(3))));
                out.push(String::new());
            } else {
                out.push(format!("  {}", ends(&format!("{name}  {step}"), &bill, cols)));
            }
        }
        out
    }

    fn begin_crew(&mut self, members: Vec<Member>) {
        self.drop_crew();
        self.v.playing = true;
        for who in members {
            let view = View { root: who.root.clone(), activity: "Waiting".into(), ..View::default() };
            self.crew.push(Tab { who, view, since: None, end: None, step: "waits".into() });
        }
        for i in 1..=self.crew.len() {
            let task = self.crew[i - 1].who.task.clone();
            self.within(i, |a| a.show_user(&task));
        }
    }

    fn member(&mut self, i: usize, e: Event) {
        let Some(t) = self.crew.get_mut(i) else { return };
        let first = t.since.is_none();
        t.since.get_or_insert_with(Instant::now);
        match &e {
            Event::ToolStart { title, .. } => {
                t.step = clean(title).replace(&format!("{}/", t.who.root.display()), "")
            }
            Event::Thinking => t.step = "Thinking".into(),
            Event::Text(_) => t.step = "Writing".into(),
            _ => {}
        }
        self.within(i + 1, |a| {
            if first {
                a.v.busy = Some(Instant::now());
            }
            a.agent(e)
        });
    }

    fn end_member(&mut self, i: usize, ok: bool, words: String) {
        let Some(t) = self.crew.get_mut(i) else { return };
        let secs = t.since.map_or(0, |s| s.elapsed().as_secs());
        let again = t.end.is_some();
        let secs = t.end.as_ref().map_or(secs, |e| e.2);
        t.end = Some((ok, words.clone(), secs));
        let bill = self.bill_of(i);
        self.within(i + 1, |a| {
            a.end_work();
            a.v.queued.clear();
            let words = capital(&clean(&words));
            let words = if ok { green(&words) } else { yellow(&words) };
            if again {
                return a.say(&words);
            }
            a.screen.gap();
            a.screen
                .add(move |cols, _| vec![format!("  {}", ends(&words, &dim(&bill), cols.saturating_sub(4)))]);
            a.screen.gap();
        });
    }

    pub fn is_moving(&self) -> bool {
        self.view(0).busy.is_some()
            || self.v.busy.is_some()
            || self.ready.is_none()
            || self.leaving.is_some()
            || self.back.is_some()
            || self.v.revealing.is_some()
            || self.copied.is_some()
    }

    /// How long to wait for news before moving what moves. An idle app sleeps.
    pub fn pace(&self) -> Duration {
        let drawing = self.v.revealing.is_some() || self.v.running.iter().any(|r| r.making.is_some());
        Duration::from_millis(if drawing {
            60
        } else if self.is_moving() {
            100
        } else {
            60_000
        })
    }

    pub fn tick(&mut self) {
        self.frame += 1;
        if self.leaving.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            self.leaving = None;
        }
        if self.back.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            self.back = None;
        }
        if self.copied.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) {
            self.copied = None;
        }
        if self.v.revealing.as_ref().is_some_and(|(_, t)| t.elapsed() >= picture::REVEAL) {
            self.settle();
        }
    }

    pub fn leave(&mut self) {
        self.cancel.stop();
        self.go(0);
        if self.v.revealing.is_some() {
            self.settle();
        }
        self.flush_text();
        // Of some providers nobody knows the price, but every conversation can go on.
        let talked = self.saved().is_some_and(|(dir, id)| !Session::points(&dir, &id).is_empty());
        let spent = self.v.status.spent;
        let used =
            if spent > 0.0 { format!("Used {} this session. ", dollars(spent)) } else { String::new() };
        let last = talked.then(|| dim(&format!("{used}Continue later with: touchdown resume")));
        let code = self.sign.end(self.failed.is_some());
        self.screen.finish(self.failed.take().map(|e| red(&e)).or(last));
        self.screen.send(&code.unwrap_or_default());
    }

    /// Waits a moment until the agent has stopped what it started and noted what can be undone.
    pub fn wait_for_the_end(&mut self, rx: &mpsc::Receiver<Msg>) {
        // Nobody answers any more, and that is a no.
        self.asking.clear();
        let end = Instant::now() + Duration::from_secs(5);
        while self.v.busy.is_some() {
            match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(
                    Msg::Done(..)
                    | Msg::Ran(_)
                    | Msg::Say(_)
                    | Msg::Connected(..)
                    | Msg::Tested(..)
                    | Msg::Undone(_),
                ) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        self.programs.close();
        if let Some(u) = self.ready.as_ref().and_then(|r| r.tools.undo.as_ref()) {
            u.settle();
        }
    }

    // ---- start screen -----------------------------------------------------------------------

    /// The logo and the question, then what makes sense to do in this folder.
    fn opening(&self, o: &Opening) -> Vec<String> {
        let cols = self.screen.cols;
        if o.short {
            return vec![];
        }
        let wide = cols.saturating_sub(4).min(76);
        let art = if cols >= 40 && self.screen.rows >= 14 { logo::LOGO } else { [""; 3] };
        let left = art.iter().map(|l| width(l)).max().unwrap_or(0);
        let left = if left > 0 { left + 3 } else { 0 };
        let room = wide.saturating_sub(left);
        let branch = o.branch.as_ref().map_or(String::new(), |b| format!(" on {}", clean(b)));
        let place = tail(&o.place, room.saturating_sub(width(&branch))) + &branch;
        let ask = match self.ready.is_none() {
            // Such as whether to trust the project. Nothing goes on until it is answered.
            true if !self.asking.is_empty() => "One question first",
            true => "Reading the project",
            false => "What is the goal?",
        };
        let words = [String::new(), bold(ask), dim(&place)];
        let lines = art.iter().zip(words).map(|(a, w)| {
            let gap = " ".repeat(left.saturating_sub(width(a)));
            fit(format!("{}{gap}{w}", accent(a)).trim_end(), wide)
        });
        let mut out: Vec<String> = lines.collect();
        // The rows stay when typing hides them, so nothing jumps.
        let ideas = self.offers(wide);
        out.push(String::new());
        if self.screen.rows >= 14 {
            out.push(String::new());
        }
        let blank = 3usize.saturating_sub(ideas.len());
        out.extend(ideas);
        out.extend(std::iter::repeat_n(String::new(), blank));
        // The widest line decides where the middle is.
        let last = out.len() - 1;
        let missing = wide.saturating_sub(width(&out[last]));
        out[last] += &" ".repeat(missing);
        out
    }

    /// Nothing else has the keyboard.
    fn types_goal(&self) -> bool {
        self.picker.is_none() && self.form.is_none() && self.asking.is_empty()
    }

    fn can_choose(&self) -> bool {
        self.v.busy.is_none() && self.input.text.is_empty() && !self.v.ideas.is_empty()
    }

    fn offers(&self, cols: usize) -> Vec<String> {
        if !self.can_choose() {
            return vec![];
        }
        let lines = self.v.ideas.iter().enumerate().map(|(i, idea)| {
            // Enter belongs to the list or the question below while there is one.
            let now = self.v.chosen == Some(i) && self.types_goal();
            let (label, note) = (clean(&idea.label), clean(&idea.note));
            let note = if now { "enter".to_string() } else { note };
            row(&label, &dim(&note), cols, now)
        });
        lines.collect()
    }

    fn choose(&mut self, act: Act) {
        self.v.chosen = None;
        match act {
            Act::Say(t) => {
                self.v.ideas.clear();
                self.v.playing |= self.v.goal.is_known() && t.starts_with("Fix");
                self.submit(t);
            }
            Act::Write(t) => self.input.set(&t),
            Act::Check => {
                self.v.playing = true;
                self.send(Job::Check, "Running the tests");
            }
            Act::Resume(id) => self.send(Job::Resume(id), "Opening"),
            Act::Diff => self.show_changes(""),
            Act::Undo => self.send(Job::Undo, "Undoing"),
            Act::Show(why) => {
                self.v.ideas.clear();
                self.say(&dim(&clean(&why)));
                self.show_changes("");
            }
        }
    }

    // ---- the panel --------------------------------------------------------------------------

    fn has_check(&self) -> bool {
        self.ready.as_ref().is_some_and(|r| r.tools.check.is_some())
    }

    /// What this session cost, if that is known.
    fn bill(&self) -> String {
        // Each agent reports what all of them have spent so far; the highest is the newest.
        let spent = (0..=self.crew.len()).map(|i| self.view(i).status.spent).fold(0.0, f64::max);
        match (self.v.status.plan, spent > 0.0) {
            (true, _) => "ChatGPT plan".into(),
            (_, true) => dollars((spent * 1000.0).ceil() / 1000.0),
            _ => String::new(),
        }
    }

    fn panel(&mut self) -> Vec<String> {
        self.spots.clear();
        let shown = self.router.config.read().unwrap().panel;
        let crew = self.now == 0 && self.crew_works();
        let full = crew || self.has_check() || !self.v.files.0.is_empty();
        let show = self.v.playing && full && shown && self.screen.full >= WIDE && self.screen.rows >= 12;
        self.screen.set_side(if show { SIDE } else { 0 });
        if !show {
            return vec![];
        }
        let (cols, rows) = (SIDE - 4, self.screen.rows - self.screen.top);
        let mut out = vec![String::new()];
        if crew {
            let (done, of) = (self.finished(), self.crew.len());
            let words = format!("{done} of {of} finished");
            out.extend([bold(&words), String::new(), goal::field(done, of, done == of, cols), String::new()]);
        } else if self.now > 0 && self.v.goal.last().is_none() {
            // A helper tests its own part by itself; the whole project is tested at the end.
            let words = match &self.crew[self.now - 1].end {
                Some((true, ..)) => bold(&green("finished")),
                Some(_) => bold(&yellow("not finished")),
                None => bold("working"),
            };
            out.extend([words, String::new()]);
        } else if self.has_check() {
            out.extend([self.v.goal.heading(), String::new(), self.v.goal.field(cols), String::new()]);
            let tests = self.v.goal.tests((rows / 3).max(3));
            if !tests.is_empty() {
                out.extend(tests);
                out.push(String::new());
            }
        }
        // While helpers work, their files count too.
        let mut list: Vec<(String, String, usize)> = vec![];
        for tab in 0..=(if crew { self.crew.len() } else { 0 }) {
            let tab = if crew { tab } else { self.now };
            let files = &self.view(tab).files;
            list.extend(files.0.iter().zip(files.list(cols)).map(|(f, l)| (f.name.clone(), l, tab)));
        }
        if !list.is_empty() {
            out.push(dim("changed"));
            let room = rows.saturating_sub(out.len() + 3).max(1);
            for (name, l, tab) in list.iter().take(room) {
                self.spots.push((out.len(), name.clone(), *tab));
                out.push(l.clone());
            }
            if list.len() > room {
                out.push(dim(&format!("{} more", list.len() - room)));
            }
        }
        out.truncate(rows - 2);
        out.resize(rows - 2, String::new());
        out.push(ends(&dim(&self.bill()), &dim("ctrl+p hides"), cols));
        out
    }

    /// The panel as one line, for small windows and for people who closed it.
    fn folded(&self) -> Option<String> {
        if !self.v.playing || self.screen.side > 0 {
            return None;
        }
        let cols = self.screen.cols.saturating_sub(4);
        let left = if self.now == 0 && self.crew_works() {
            let (done, of) = (self.finished(), self.crew.len());
            format!("{} {done} of {of} finished", goal::field(done, of, done == of, (cols / 4).min(30)))
        } else if self.has_check() {
            format!("{} {}", self.v.goal.field((cols / 4).min(30)), self.v.goal.heading())
        } else {
            String::new()
        };
        let n = self.v.files.0.len();
        let files = match n {
            0 => String::new(),
            1 => "1 file".into(),
            n => format!("{n} files"),
        };
        let right: Vec<String> = [files, self.bill()].into_iter().filter(|s| !s.is_empty()).collect();
        Some(format!("  {}", ends(&left, &dim(&right.join(" · ")), cols)))
    }

    fn turn_panel(&mut self) {
        let show = !self.router.config.read().unwrap().panel;
        self.router.config.write().unwrap().panel = show;
        let home = self.router.home();
        let saved = Config::load(home).and_then(|mut c| {
            c.panel = show;
            c.save(home)
        });
        if let Err(e) = saved {
            self.say(&red(&clean(&e)));
        }
    }

    /// Everything that changed, or only the file with this name.
    fn show_changes(&mut self, name: &str) {
        self.v.files.look_again();
        let chosen: Vec<(String, String, Vec<DiffLine>)> = self
            .v
            .files
            .0
            .iter()
            .filter(|f| f.name.contains(name))
            .map(|f| (clean(&f.name), f.size(), f.diff.clone().unwrap_or_default()))
            .collect();
        if chosen.is_empty() {
            return self.say(&dim("Nothing has changed in this conversation."));
        }
        self.settle();
        for (name, size, diff) in chosen {
            self.screen.add(move |cols, _| {
                let mut lines = vec![step("diff", &name, &size, cols)];
                lines
                    .extend(diff_lines(&diff, 5000, cols.saturating_sub(4)).iter().map(|l| format!("  {l}")));
                lines
            });
            self.screen.gap();
        }
    }

    /// A finished picture joins the conversation, before anything newer.
    fn settle(&mut self) {
        if !self.v.reads.is_empty() {
            let files = std::mem::take(&mut self.v.reads).join(", ");
            self.screen.add(move |cols, _| read_lines(&files, cols));
            self.screen.gap();
        }
        if let Some((p, _)) = self.v.revealing.take() {
            self.screen.add(move |cols, rows| {
                let size = picture::room(p.shape(), cols, rows);
                p.lines(size, 1.0, 0.0).iter().map(|l| format!("  {l}")).collect()
            });
            self.screen.gap();
        }
    }

    /// Without the project's folder in front of paths, which says nothing new.
    fn inside(&self, s: &str) -> String {
        clean(s).replace(&format!("{}/", self.v.root.display()), "")
    }

    // ---- output -----------------------------------------------------------------------------

    fn block(&mut self, first: &str, text: &str) {
        self.settle();
        self.screen.text(first, text);
    }

    fn say(&mut self, text: &str) {
        self.settle();
        self.screen.gap();
        self.block("  ", text);
        self.screen.gap();
    }

    fn text_line(&mut self, l: &str) {
        let shown = self.v.markdown.line(l);
        if shown.is_empty() && self.v.first_text {
            return;
        }
        if std::mem::replace(&mut self.v.first_text, false) {
            self.settle();
            self.screen.gap();
        }
        self.block("  ", &shown);
    }

    /// The answer that was being written is whole, or as far as it got.
    fn end_answer(&mut self) {
        let t = std::mem::take(&mut self.v.answer);
        if !t.trim().is_empty() {
            self.v.answered = t.trim().into();
        }
    }

    fn add_text(&mut self, t: &str) {
        // As it was written, but without codes for the terminal.
        self.v.answer.extend(t.chars().filter(|c| matches!(c, '\n' | '\t') || !c.is_control()));
        self.v.text += &clean(t);
        while let Some(i) = self.v.text.find('\n') {
            let line: String = self.v.text.drain(..=i).collect();
            self.text_line(line.trim_end());
        }
    }

    fn flush_text(&mut self) {
        let rest = std::mem::take(&mut self.v.text);
        if !rest.trim().is_empty() {
            self.text_line(rest.trim_end());
        }
        if !std::mem::replace(&mut self.v.first_text, true) {
            self.screen.gap();
        }
        self.v.markdown = Markdown::default();
    }

    fn show_user(&mut self, t: &str) {
        self.flush_text();
        self.settle();
        self.screen.gap();
        self.block("  ", &clean(t).lines().map(bold).collect::<Vec<_>>().join("\n"));
        self.screen.gap();
    }

    /// Writes a conversation from before onto the screen.
    fn replay(&mut self, history: &[Message]) {
        let Some(tools) = self.ready.as_ref().map(|r| r.tools.clone()) else { return };
        for (i, m) in history.iter().enumerate() {
            match m {
                Message::User { text, .. } if text.starts_with("(Summary of") => {
                    self.say(&dim("Earlier messages are kept as a short summary."));
                }
                Message::User { text, .. } if text.starts_with(RAN) => {
                    let (line, said) = text[RAN.len()..].split_once('\n').unwrap_or_default();
                    self.show_user(&format!("!{line}"));
                    self.show_output(said);
                }
                // Notes that Touchdown wrote for the model.
                Message::User { text, .. }
                    if [
                        "(Automatic",
                        "(From the user's hook",
                        "(The ",
                        "(Your answer",
                        "(Go on where",
                        "(Second look,",
                        "(Touchdown put",
                    ]
                    .iter()
                    .any(|s| text.starts_with(s)) => {}
                Message::User { text, .. } => {
                    let own = text.split("\n\n<file path=").next().unwrap_or(text);
                    let own = own.split(touchdown_core::prompt::NOTE).next().unwrap_or(own);
                    let own = own.split("\n\n(Added by the user's hooks.)").next().unwrap_or(own);
                    self.show_user(own);
                }
                Message::Assistant { text, calls, .. } => {
                    self.add_text(text);
                    self.end_answer();
                    self.flush_text();
                    for c in calls {
                        let args = serde_json::from_str(&c.arguments).unwrap_or_default();
                        let title = clean(&tools.title(&c.name, &args));
                        let said = history[i..].iter().find_map(|m| match m {
                            Message::Tool { id, text, .. } if *id == c.id => Some(text.as_str()),
                            _ => None,
                        });
                        let (verb, rest) = verb(&title);
                        let right = said.and_then(how_it_ended).map_or(String::new(), |w| red(&w));
                        self.screen.add(move |cols, _| vec![step(&verb, &rest, &right, cols)]);
                    }
                    let last = !matches!(history.get(i + 1), Some(Message::Tool { .. }));
                    if !calls.is_empty() && last {
                        self.screen.gap();
                    }
                }
                Message::Tool { .. } => {
                    let next = history.get(i + 1);
                    let more = matches!(next, Some(Message::Tool { .. }))
                        || matches!(next, Some(Message::Assistant { text, calls, .. }) if text.is_empty() && !calls.is_empty());
                    if !more {
                        self.screen.gap();
                    }
                }
            }
        }
    }

    /// The saved conversation, also while the agent is adding to it.
    fn saved(&self) -> Option<(std::path::PathBuf, String)> {
        let r = self.ready.as_ref()?;
        let dir = r.tools.brain.lock().unwrap().dir().to_path_buf();
        Some((dir, self.v.status.session.clone()))
    }

    // ---- messages ---------------------------------------------------------------------------

    pub fn handle(&mut self, m: Msg) {
        // News belongs to the main conversation, whichever is on the screen.
        match m {
            Msg::Term(e) => self.term(e),
            Msg::Typed(e, at) => {
                self.typed_at = Some(at);
                self.term(e);
                self.typed_at = None;
            }
            Msg::Pasted(r) => self.pasted(r),
            Msg::Signal(code) => self.screen.send(&code),
            Msg::Agent(Event::Member(i, e)) => self.member(i, *e),
            Msg::Agent(Event::MemberEnd(i, ok, words)) => self.end_member(i, ok, words),
            Msg::Picture(Some(i), id, p) => self.within(i + 1, |a| a.news(Msg::Picture(None, id, p))),
            m => self.within(0, |a| a.news(m)),
        }
        self.go_on();
    }

    fn news(&mut self, m: Msg) {
        match m {
            Msg::Term(_) | Msg::Typed(..) | Msg::Pasted(_) | Msg::Signal(_) => {}
            Msg::Agent(e) => self.agent(e),
            Msg::Ask(q, reply) => {
                self.asking.push(Asking { q, reply, since: Instant::now(), why: None });
                self.call("needs your answer", 5);
            }
            Msg::Picture(_, id, p) => {
                if let Some(m) =
                    self.v.running.iter_mut().find(|r| r.id == id).and_then(|r| r.making.as_mut())
                {
                    m.done = Some(p);
                }
            }
            Msg::Ready(r) => {
                self.v.status = r.status.clone();
                let mut r = r;
                let (history, shared) = (std::mem::take(&mut r.history), r.shared);
                let earlier = std::mem::take(&mut r.earlier);
                self.ready = Some(r);
                self.v.busy = None;
                self.new_game();
                let root = self.opening.root.clone();
                self.v.files.since(&root, earlier);
                self.v.playing = !self.v.files.0.is_empty();
                self.settle();
                if !history.is_empty() {
                    self.screen.clear();
                    self.replay(&history);
                    self.say(&dim("The conversation goes on here."));
                    if shared {
                        self.say(&dim(touchdown_core::agent::SHARED));
                    }
                }
                for t in std::mem::take(&mut self.waiting) {
                    self.submit(t);
                }
            }
            Msg::Done(r, files) => self.done(r, &files),
            Msg::Ideas(ideas, last) => {
                // Too late once something else is going on.
                if self.v.busy.is_none() && self.screen.is_empty() {
                    self.v.chosen = (!ideas.is_empty()).then_some(0);
                    self.v.ideas = ideas;
                    if let Some(l) = last {
                        self.v.goal.see(l);
                    }
                }
            }
            Msg::Cut(c) => self.cut_short(c),
            Msg::Asked(texts) => self.input.add_older(texts.iter().map(|t| typed(t)).collect()),
            Msg::Tested(ok, ideas) => {
                self.call(if ok { "done, the check passes" } else { "the check still fails" }, 30);
                self.ended = self.end_state(&Ok(if ok { Outcome::Passed } else { Outcome::Failing }));
                self.end_work();
                let words = self.v.goal.words();
                self.say(&if ok { green(&capital(&words)) } else { yellow("The tests do not pass yet.") });
                self.v.ideas = if ok { vec![] } else { ideas };
                self.v.chosen = (!self.v.ideas.is_empty()).then_some(0);
            }
            Msg::Ran(r) => {
                self.call("your command has ended", 30);
                self.end_work();
                self.v.files.look_again();
                match r {
                    Ok(said) => self.show_output(&said),
                    Err(e) => self.say(&red(&clean(&e))),
                }
                // What was sent meanwhile waited for this. After a stop it goes back to the box.
                let left = match (&self.ready, self.cancel.is_stopped()) {
                    (Some(r), false) => r.inbox.lock().unwrap().drain(..).collect::<Vec<_>>().join("\n"),
                    _ => String::new(),
                };
                self.unread();
                self.v.queued.clear();
                self.submit(left);
            }
            Msg::Say(r) => {
                self.end_work();
                self.v.files.look_again();
                match r {
                    Ok(s) => self.say(&clean(&s)),
                    Err(e) => self.say(&red(&here(&e))),
                }
            }
            Msg::Connected(id, r, fresh) => {
                if let Some(f) = fresh {
                    self.v.status = f.status.clone();
                    self.ready = Some(*f);
                }
                self.connected(&id, r);
            }
            Msg::Here(found) => self.found_here(&found),
            Msg::Cleared => {
                self.end_work();
                self.v.answered.clear();
                self.new_game();
                self.screen.clear();
            }
            Msg::Closed => self.quit = true,
            Msg::Undone(r) => {
                if r.is_ok() {
                    self.v.goal.forget();
                }
                self.news(Msg::Say(r));
            }
            Msg::Back(history, note, files) => {
                self.end_work();
                if files {
                    self.v.goal.forget();
                }
                self.v.files.look_again();
                self.screen.clear();
                self.replay(&history);
                self.say(&dim(&clean(&note)));
            }
            Msg::Aside(r) => {
                self.flush_text();
                match r {
                    Ok(t) => {
                        self.block("  ", &dim("On the side:"));
                        for l in clean(&t).lines() {
                            let l = self.v.markdown.line(l);
                            self.block("  ", &l);
                        }
                        self.v.markdown = Markdown::default();
                        self.screen.gap();
                    }
                    Err(e) => self.say(&red(&clean(&e))),
                }
            }
            Msg::Found(r) => match r {
                Ok(f) => {
                    let line = |k: &Skill| {
                        let what = format!("{} · {}", fetch::contents(k), clean(&k.description));
                        format!("{}  {}", bold(&clean(&k.name)), dim(&what))
                    };
                    let mut all: Vec<(String, String)> =
                        f.skills.iter().map(|k| (k.name.clone(), line(k))).collect();
                    if all.len() > 1 {
                        all.insert(0, (String::new(), bold(&format!("All {}", all.len()))));
                    }
                    self.picker = Some(Picker { what: Pick::Skill(f), all, filter: String::new(), at: 0 });
                }
                Err(e) => self.say(&red(&clean(&e))),
            },
            Msg::Trusted(r) => {
                match r {
                    Ok(true) => self.command("skills", ""),
                    Ok(false) => self.say(&dim("They stay off.")),
                    Err(e) => self.say(&red(&clean(&e))),
                };
            }
            Msg::Failed(e) => {
                // Shown after leaving, because the page goes away with the app.
                self.failed = Some(clean(&e));
                self.quit = true;
            }
        }
    }

    /// Whether the user probably looks elsewhere. `after`: seconds of work that make one look away.
    fn is_away(&self, after: u64) -> bool {
        let long = self.v.busy.is_some_and(|b| b.elapsed().as_secs() >= after);
        let idle = self.active.elapsed().as_secs();
        match self.focused {
            Some(false) => true,
            // The window is in front, but perhaps nobody sits there.
            Some(true) => long && idle >= 180,
            None => long && idle >= 5,
        }
    }

    /// Calls the user back, once until they do something here.
    fn call(&mut self, what: &str, after: u64) {
        if self.called || !self.router.config.read().unwrap().notify || !self.is_away(after) {
            return;
        }
        self.called = true;
        let folder = self.opening.root.file_name().unwrap_or_default().to_string_lossy();
        let words = notify::words(&folder, what);
        if !self.terminal.is_slow() {
            return self.screen.send(&self.terminal.code(&words));
        }
        let (terminal, tx) = (self.terminal.clone(), self.tx.clone());
        std::thread::spawn(move || tx.send(Msg::Signal(terminal.code(&words))).is_ok());
    }

    /// Notes that the user is here.
    fn notice_user(&mut self, e: &Term) {
        match e {
            Term::FocusLost => return self.focused = Some(false),
            Term::Resize(..) => return,
            Term::FocusGained => self.focused = Some(true),
            // A window without the keyboard can still be scrolled, but not typed in.
            Term::Key(_) | Term::Paste(_) => self.focused = self.focused.map(|_| true),
            Term::Mouse(_) => {}
        }
        (self.active, self.called) = (Instant::now(), false);
    }

    /// What goes on, for the terminal. It belongs to the main conversation, whichever is on the screen.
    fn state(&self) -> State {
        let chooses = self.picker.is_some() || self.form.is_some();
        match () {
            _ if !self.asking.is_empty() => State::Asking,
            _ if chooses && !self.router.has_model() => State::Login,
            _ if self.view(0).busy.is_some() || !self.waiting.is_empty() => State::Working,
            _ => self.ended,
        }
    }

    /// A state of its own for each end. What the user stopped has not failed.
    fn end_state(&self, r: &Result<Outcome, String>) -> State {
        match r {
            _ if self.cancel.is_stopped() => State::Idle,
            Ok(Outcome::Passed) => State::Passed,
            Ok(Outcome::Builds) => State::Builds,
            Ok(Outcome::Finished) => State::Finished,
            Ok(Outcome::Failing) => State::Failing,
            Ok(Outcome::Stopped) | Err(_) => State::Broken,
        }
    }

    fn new_game(&mut self) {
        self.drop_crew();
        (self.v.goal, self.v.files) = Default::default();
        (self.v.playing, self.v.chosen) = (false, None);
        self.v.ideas.clear();
        self.v.reads.clear();
    }

    fn end_work(&mut self) {
        self.end_answer();
        self.settle();
        self.flush_text();
        self.v.busy = None;
        self.v.running.clear();
        self.v.activity.clear();
    }

    fn done(&mut self, r: Result<Outcome, String>, files: &[String]) {
        let what = match &r {
            Ok(Outcome::Passed) => "done, the check passes",
            Ok(Outcome::Builds) => "done, it builds",
            Ok(Outcome::Finished) => "done",
            Ok(Outcome::Failing) => "the check still fails",
            Ok(Outcome::Stopped) => "stopped",
            Err(_) => "stopped by an error",
        };
        self.call(what, 30);
        self.ended = self.end_state(&r);
        let took = self.v.busy.map_or(0, |b| b.elapsed().as_secs());
        self.end_work();
        let root = self.opening.root.clone();
        self.v.files.named(&root, files);
        self.v.files.look_again();
        self.v.playing |= !files.is_empty();
        let cost = self.v.status.spent - self.spent_before;
        let priced = self.v.status.price_known && !self.v.status.plan;
        let bill = if priced { format!(" · {}", round(cost)) } else { String::new() };
        let end = dim(&format!("{}{bill}", time(took)));
        self.unfinished = match &r {
            Ok(Outcome::Stopped | Outcome::Failing) => true,
            Ok(_) => false,
            Err(e) => can_go_on(e),
        };
        let more = self.unfinished.then(|| {
            let label = if matches!(r, Ok(Outcome::Failing)) { "Keep trying (F5)" } else { "Go on (F5)" };
            Idea::new(label, Act::Say("/continue".into()))
        });
        let words = match &r {
            // Said only when the project's own check really passed.
            Ok(Outcome::Passed) => {
                let said = self.v.goal.last().map_or("the check passes".into(), passed);
                format!("{} {}.", bold(&green("Touchdown.")), capital(&said))
            }
            Ok(Outcome::Finished) => "Done".into(),
            // No tests, so nobody knows whether it does the right thing.
            Ok(Outcome::Builds) => "Done. It builds; there are no tests to say more.".into(),
            Ok(Outcome::Failing) => yellow(
                match self.v.goal.open() {
                    0 => "The check still fails".to_string(),
                    1 => "1 test still fails".into(),
                    n => format!("{n} tests still fail"),
                }
                .as_str(),
            ),
            Ok(Outcome::Stopped) => "Stopped".into(),
            Err(e) => {
                self.v.ideas = more.into_iter().collect();
                return self.end_with_error(e);
            }
        };
        self.screen.gap();
        self.screen.add(move |cols, _| vec![format!("  {}", ends(&words, &end, cols.saturating_sub(4)))]);
        self.screen.gap();
        if !files.is_empty() {
            let undo = self.ready.as_ref().is_some_and(|r| r.tools.undo.is_some());
            let git = self.opening.root.join(".git").exists();
            let say = "Commit what you just changed, with a short message. Leave everything else alone.";
            self.v.ideas = [
                more,
                (git && !self.unfinished).then(|| Idea::new("Commit this", Act::Say(say.into()))),
                Some(Idea::new("Show all changes", Act::Diff)),
                undo.then(|| Idea::new("Undo", Act::Undo)),
            ]
            .into_iter()
            .flatten()
            .collect();
        } else {
            self.v.ideas = more.into_iter().collect();
        }
        self.unread();
        self.v.queued.clear();
    }

    fn end_with_error(&mut self, e: &str) {
        self.say(&red(&here(e)));
        self.unread();
        self.v.queued.clear();
    }

    fn unread(&mut self) {
        // Anything typed but never read goes back to the box instead of being lost.
        if let Some(rd) = &self.ready {
            let left: Vec<String> = rd.inbox.lock().unwrap().drain(..).collect();
            if !left.is_empty() && self.input.text.is_empty() {
                self.input.set(&left.join("\n"));
                self.v.queued.clear();
            }
        }
    }

    fn agent(&mut self, e: Event) {
        match e {
            Event::Text(t) => {
                self.v.activity = "Writing".into();
                self.add_text(&t)
            }
            Event::TextEnd => {
                self.end_answer();
                self.flush_text()
            }
            Event::Thinking => self.v.activity = "Thinking".into(),
            Event::Writing(tool) => {
                self.v.activity = match tool.as_str() {
                    "edit_file" | "write_file" => "Writing code",
                    "shell" => "Preparing a command",
                    _ => "Working",
                }
                .into();
            }
            Event::ToolStart { id, title, name, path } => {
                self.flush_text();
                self.v.running.push(Running {
                    id,
                    title: clean(&title),
                    name,
                    path,
                    note: String::new(),
                    since: Instant::now(),
                    making: None,
                });
            }
            Event::ToolProgress { id, text } => {
                if let Some(r) = self.v.running.iter_mut().find(|r| r.id == id) {
                    r.note = clean(&text);
                }
            }
            Event::Making { id, what, prompt, shape, label } => {
                if let Some(r) = self.v.running.iter_mut().find(|r| r.id == id) {
                    let prompt = clean(&prompt).replace('\n', " ");
                    r.making = Some(Making { what, prompt, shape, label, done: None });
                }
            }
            // Arrives as `Msg::Picture`, made small on the way.
            Event::Picture { .. } => {}
            Event::Checked(c) => {
                self.v.playing = true;
                self.v.goal.see(c);
            }
            Event::ToolEnd { id, title, ok, summary, diff, change, .. } => {
                let at = self.v.running.iter().position(|r| r.id == id);
                let tool = at.map(|i| self.v.running.remove(i));
                if let Some(c) = change {
                    if !is_prose(&c.path) {
                        self.v.goal.changed();
                    }
                    self.v.files.edited(&self.v.root, &c);
                    self.v.playing = true;
                }
                if ok && tool.as_ref().is_some_and(|t| t.name == "read_file") {
                    let path = tool.and_then(|t| t.path).map_or(String::new(), |p| self.inside(&p));
                    if !self.v.reads.contains(&path) {
                        self.v.reads.push(path);
                    }
                    self.v.activity = "Thinking".into();
                    return;
                }
                self.settle();
                if tool.as_ref().is_some_and(|t| t.name == "start_agents") && !self.crew.is_empty() {
                    return self.end_crew(&clean(&summary), ok);
                }
                let made = tool.and_then(|r| r.making?.done);
                self.v.activity = "Thinking".into();
                let (verb, rest) = verb(&self.inside(&title));
                let summary = match summary.as_str() {
                    // The rest of it is meant for the model.
                    touchdown_core::tools::SAID_NO => "You said no.".into(),
                    s => self.inside(s),
                };
                let is_check = title.starts_with("Check");
                let changed = !diff.is_empty();
                self.screen.add(move |cols, _| {
                    let room = cols.saturating_sub(12);
                    let right = match (ok, changed) {
                        (true, true) => sizes(&summary),
                        (true, _) => dim(&summary),
                        _ => red(&summary),
                    };
                    // A failure's reason matters more than keeping it on one line.
                    let mut lines = if ok || width(&rest) + width(&summary) + 2 <= room {
                        vec![step(&verb, &rest, &right, cols)]
                    } else {
                        let reason =
                            wrap(&summary, room).into_iter().map(|l| format!("         {}", red(&l)));
                        std::iter::once(step(&verb, &rest, "", cols)).chain(reason).collect()
                    };
                    let diff = diff_lines(&diff, 14, cols.saturating_sub(4));
                    lines.extend(diff.iter().map(|l| format!("  {l}")));
                    lines
                });
                self.v.revealing = made.map(|p| (p, Instant::now()));
                if changed || self.v.running.is_empty() && is_check {
                    self.screen.gap();
                }
            }
            Event::Retry(why) => {
                self.v.text.clear();
                self.v.answer.clear();
                self.v.first_text = true;
                self.v.activity = clean(&why);
            }
            Event::Notice(n) => {
                self.flush_text();
                self.say(&dim(&clean(&n)));
            }
            Event::Status(s) => self.v.status = s,
            Event::Crew(members) => self.begin_crew(members),
            Event::Changed(c) => {
                let root = self.v.root.clone();
                self.v.files.edited(&root, &c);
                self.v.playing = true;
            }
            Event::Member(..) | Event::MemberEnd(..) => {}
            Event::Steered(t) => {
                self.v.queued.retain(|q| !t.contains(q.as_str()));
                self.show_user(&t);
            }
        }
    }

    /// How each helper ended stays in the conversation.
    fn end_crew(&mut self, summary: &str, ok: bool) {
        self.v.activity = "Thinking".into();
        self.screen.gap();
        for (i, t) in self.crew.iter().enumerate() {
            let words = t.end.as_ref().map_or(String::new(), |e| clean(&e.1));
            let left = format!(
                "{}  {}  {} {}",
                accent(&(i + 1).to_string()),
                bold(&clean(&t.who.name)),
                self.mark(i),
                dim(&words)
            );
            let right = dim(&self.bill_of(i));
            self.screen
                .add(move |cols, _| vec![format!("  {}", ends(&left, &right, cols.saturating_sub(4)))]);
        }
        self.screen.gap();
        let words = capital(summary);
        self.say(&if ok { dim(&words) } else { red(&words) });
    }

    /// One offer about work that was cut off: on the start screen in the list, else as a line.
    fn cut_short(&mut self, c: touchdown_core::checkpoint::CutShort) {
        let title = clean(&c.title);
        let some = |f: &[String]| {
            let more = f.len().saturating_sub(3);
            let names = f[..f.len() - more].iter().map(|f| clean(f)).collect::<Vec<_>>().join(", ");
            if more > 0 { format!("{names} and {more} more") } else { names }
        };
        let start = self.v.busy.is_none() && self.screen.is_empty() && !self.opening.short;
        if c.sure {
            if !start {
                let stay = match c.stay.is_empty() {
                    true => String::new(),
                    false => format!(" These stay, because they may be yours: {}.", some(&c.stay)),
                };
                let files = some(&c.files);
                return self.say(&dim(&format!(
                    "The work on \"{title}\" was cut off. /undo takes back what it did in {files}.{stay}"
                )));
            }
            let n = c.files.len();
            let what = if n == 1 { "1 file".into() } else { format!("{n} files") };
            let stay = if c.stay.is_empty() { "" } else { ", the rest stays" };
            return self.offer_last(Idea {
                note: format!("was cut off · {what}{stay}"),
                ..Idea::new(format!("Take back: {title}"), Act::Undo)
            });
        }
        let root = self.opening.root.clone();
        self.v.files.since(&root, c.old);
        let why = format!(
            "The work on \"{title}\" was cut off. Your own changes since then may be among these, so nothing was taken back."
        );
        if !start {
            return self.say(&dim(&format!("{why} /diff shows them.")));
        }
        self.offer_last(Idea {
            note: "was cut off".into(),
            ..Idea::new(format!("Show what changed: {title}"), Act::Show(why))
        });
    }

    /// The list on the start screen has three places. Enter alone never takes this one.
    fn offer_last(&mut self, idea: Idea) {
        self.v.ideas.truncate(2);
        self.v.ideas.push(idea);
        self.v.chosen = self.v.chosen.map(|c| c.min(self.v.ideas.len() - 1).min(1));
    }

    // ---- commands ---------------------------------------------------------------------------

    fn send(&mut self, job: Job, activity: &str) {
        self.v.busy = Some(Instant::now());
        self.ended = State::Idle;
        self.v.activity = activity.into();
        // Connecting a model is not the work yet, so what was offered still is.
        if !matches!(job, Job::Login(_) | Job::Model(_)) {
            self.v.ideas.clear();
            self.v.chosen = None;
        }
        // Another model, the tests, a command or a shorter history do not change what is left to do.
        if !matches!(job, Job::Login(_) | Job::Model(_) | Job::Check | Job::Own(_) | Job::Shorten) {
            self.unfinished = false;
        }
        self.spent_before = self.v.status.spent;
        // Cleared here, not on the worker, so a stop pressed right after sending is kept.
        self.cancel.reset();
        if let Some(j) = &self.jobs {
            // Taken now: what is chosen from here on is for the message after this one.
            if let Some(m) = self.next_model.lock().unwrap().take() {
                let _ = j.send(Job::Next(m));
            }
            let _ = j.send(job);
        }
    }

    /// Enter with a command that begins with `!`. This is the only way to run one: `submit` is for text of
    /// any origin, and there a `!` means nothing.
    fn run_own(&mut self) {
        if self.view(0).busy.is_some() || self.ready.is_none() {
            // It stays in the box.
            return self.say(&dim("Wait for the current work, or press Esc to stop it."));
        }
        let text = self.input.take();
        let line = text[1..].trim();
        if line.is_empty() {
            return self.say(&dim("Write a command after it: !git status"));
        }
        self.go(0);
        self.screen.up = 0;
        self.show_user(&format!("!{line}"));
        self.send(Job::Own(line.into()), "Running your command");
    }

    fn show_output(&mut self, said: &str) {
        self.block("  ", &clean(said).lines().map(dim).collect::<Vec<_>>().join("\n"));
        self.screen.gap();
    }

    fn submit(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.screen.up = 0;
        // Copied from a website; no model is needed to understand it.
        if fetch::is_line(&text) {
            self.go(0);
            return self.command("skills", &format!("add {text}"));
        }
        if self.now > 0 {
            let here = ["/diff", "/copy", "/help", "/mode", "/cost", "/quit", "/exit"];
            let word = text.split_whitespace().next().unwrap_or("");
            let t = &self.crew[self.now - 1];
            if t.end.is_none() && !text.starts_with('/') {
                t.who.inbox.lock().unwrap().push_back(text.clone());
                return self.v.queued.push(text);
            }
            // A helper that is done cannot answer any more, so the main agent does.
            if !here.contains(&word) {
                self.go(0);
            }
        }
        if let Some(c) =
            text.strip_prefix('/').filter(|c| !c.split_whitespace().next().unwrap_or("").contains('/'))
        {
            let (name, args) = c.split_once(char::is_whitespace).unwrap_or((c, ""));
            return self.command(name, args.trim());
        }
        let Some(r) = &self.ready else {
            self.waiting.push(text);
            return;
        };
        if self.v.busy.is_some() {
            r.inbox.lock().unwrap().push_back(text.clone());
            // In the main conversation the user speaks to everyone.
            let working = self.crew.iter().filter(|t| t.end.is_none());
            working.for_each(|t| t.who.inbox.lock().unwrap().push_back(text.clone()));
            self.v.queued.push(text);
            return;
        }
        if !self.router.has_model() {
            self.kept = Some(text);
            return self.pick_provider();
        }
        self.drop_crew();
        self.v.goal.begin();
        self.show_user(&text);
        self.send(Job::Turn(text), "Thinking");
    }

    /// A goal that was typed before there was a model starts once there is one, or goes back to the input.
    fn go_on(&mut self) {
        let free = self.v.busy.is_none() && self.picker.is_none() && self.form.is_none();
        let Some(text) = self.kept.take_if(|_| free) else { return };
        if self.router.has_model() {
            self.submit(text);
        } else if self.input.text.is_empty() {
            self.input.set(&text);
        }
    }

    fn command(&mut self, name: &str, args: &str) {
        if matches!(name, "quit" | "exit" | "q") {
            self.quit = true;
            return;
        }
        if self.ready.is_none() {
            self.waiting.push(format!("/{name} {args}"));
            return;
        }
        let while_busy = matches!(
            name,
            "help"
                | "cost"
                | "model"
                | "mode"
                | "effort"
                | "skills"
                | "brain"
                | "btw"
                | "context"
                | "diff"
                | "stop"
                | "copy"
        );
        if self.v.busy.is_some() && !while_busy {
            return self.say(&dim("Wait for the current work, or press Esc to stop it."));
        }
        match name {
            "help" => {
                let mut t = String::new();
                for (c, d) in COMMANDS {
                    t += &format!("{} {}\n", code(&format!("{c:<11}")), d);
                }
                t.push('\n');
                for (k, d) in KEYS {
                    t += &format!("{} {}\n", code(&format!("{k:<11}")), d);
                }
                t += "\nYou can type while it works; it reads your message at the next step.";
                self.say(&t);
            }
            "copy" if self.v.answered.is_empty() => self.say(&dim("There is no answer to copy yet.")),
            "copy" => {
                copy(&mut self.screen, self.v.answered.clone());
                self.copied = Some(Instant::now());
            }
            "model" if args.is_empty() => self.pick_model(),
            "model" => self.use_model(args),
            "login" | "connect" => match args.split_whitespace().next() {
                Some(id) => self.login(&id.to_lowercase()),
                None => self.pick_provider(),
            },
            "diff" => self.show_changes(args),
            "undo" => self.send(Job::Undo, "Undoing"),
            "continue" => {
                self.drop_crew();
                self.v.goal.begin();
                self.show_user("/continue");
                self.send(Job::GoOn, "Thinking");
            }
            "effort" => {
                if let Some(t) = Think::parse(args) {
                    self.router.config.write().unwrap().effort = t;
                } else if !args.is_empty() {
                    return self.say(&dim("The choices are auto, low, medium and high."));
                }
                let now = self.router.config.read().unwrap().effort;
                self.say(&dim(match now {
                    Think::Auto => {
                        "Effort auto: as the model does by itself, and high once the check has failed."
                    }
                    Think::Low => {
                        "Effort low: quicker and cheaper. Models that have no such setting ignore it."
                    }
                    Think::Medium => "Effort medium. Models that have no such setting ignore it.",
                    Think::High => {
                        "Effort high: slower and dearer. Models that have no such setting ignore it."
                    }
                }));
            }
            "rewind" => self.pick_point(),
            "btw" if args.is_empty() => {
                self.say(&dim("Write the question after it: /btw why is this file so long?"))
            }
            "btw" => {
                self.flush_text();
                self.block("  ", &dim(&format!("/btw {}", clean(args))));
                self.screen.gap();
                let (tools, s) = (self.ready.as_ref().unwrap().tools.clone(), self.v.status.clone());
                let (tx, q) = (self.tx.clone(), args.to_string());
                std::thread::spawn(move || {
                    let r = side_question(&tools, &s.choice, &s.session, &q, &Cancel::default());
                    let _ = tx.send(Msg::Aside(r));
                });
            }
            "context" => {
                let t = self.context();
                self.say(&t);
            }
            "stop" => {
                let id = args.trim_start_matches('#').parse().ok();
                if self.programs.count() == 0 {
                    return self.say(&dim("No app or server is open. Esc stops the current work."));
                }
                if !args.is_empty() && id.is_none() {
                    let list = self.programs.list().join("\n");
                    return self.say(&dim(&clean(&format!(
                        "/stop ends all of them, /stop 1 only the first:\n{list}"
                    ))));
                }
                // It gets a moment to save its work, and that must not hold up the window.
                let (programs, tx) = (self.programs.clone(), self.tx.clone());
                std::thread::spawn(move || {
                    let said = match programs.stop_for_user(id) {
                        s if s.is_empty() => {
                            format!("There is no such program. Running:\n{}", programs.list().join("\n"))
                        }
                        s => format!("Stopped {}", s.join(", ")),
                    };
                    let _ = tx.send(Msg::Agent(Event::Notice(said)));
                });
            }
            "clear" | "new" => self.send(Job::Clear, ""),
            "compact" => self.send(Job::Shorten, "Shortening"),
            "resume" => {
                let all: Vec<(String, String)> = self
                    .ready
                    .as_ref()
                    .unwrap()
                    .sessions
                    .iter()
                    .map(|s| (s.id.clone(), format!("{:<15} {}", ago(s.time), clean(&s.title))))
                    .collect();
                if all.is_empty() {
                    return self.say(&dim("There are no earlier conversations here."));
                }
                self.picker = Some(Picker { what: Pick::Session, all, filter: args.into(), at: 0 });
            }
            "parallel" => {
                let goals: Vec<String> =
                    args.split('|').map(|g| g.trim().to_string()).filter(|g| !g.is_empty()).collect();
                if goals.is_empty() {
                    return self.say(&dim("Say what to do, in your own words: /parallel tests for login, search and settings. Or just ask for agents in a normal message."));
                }
                if !self.ready.as_ref().unwrap().tools.specs.iter().any(|t| t.name == "start_agents") {
                    return self.say(&dim(
                        "Agents need a git project, because each works in its own copy. Run: git init",
                    ));
                }
                self.submit(match goals.len() {
                    1 => {
                        format!("Split this between several agents that work at the same time: {}", goals[0])
                    }
                    _ => format!(
                        "Give each of these tasks to its own agent, all at the same time:\n- {}",
                        goals.join("\n- ")
                    ),
                });
            }
            "mode" => {
                let m = match args {
                    "auto" => Mode::Auto,
                    "ask" => Mode::Ask,
                    "plan" => Mode::Plan,
                    _ => worker::next_mode(self.mode),
                };
                self.set_mode(m);
                self.say(&dim(match m {
                    Mode::Auto => "Auto: works alone; risky steps are checked by a second model.",
                    Mode::Ask => "Ask: you approve every change.",
                    Mode::Plan => "Plan: reads and plans, changes nothing.",
                }));
            }
            "cost" => {
                let s = &self.v.status;
                let cached = (s.cached * 100).checked_div(s.input).unwrap_or(0);
                let t = format!(
                    "Used {}{} · {} tokens in ({cached}% from cache) · {} out",
                    dollars(self.router.spent()),
                    match (s.price_known, s.plan) {
                        (_, true) =>
                            " (this model uses your ChatGPT plan: https://chatgpt.com/settings/usage)",
                        (true, _) => "",
                        _ => " (plus models without a known price)",
                    },
                    count(s.input),
                    count(s.output)
                );
                self.say(&t);
            }
            "skills" | "skill" => self.skills(args),
            "brain" => {
                let t = {
                    let tools = &self.ready.as_ref().unwrap().tools;
                    // The agent may be using it; a list is not worth waiting for.
                    match tools.brain.try_lock() {
                        Ok(b) => {
                            let notes = b.notes();
                            let list = if notes.is_empty() {
                                "Nothing remembered yet.".into()
                            } else {
                                notes.iter().map(|n| format!("- {}", clean(n))).collect::<Vec<_>>().join("\n")
                            };
                            format!(
                                "{} files mapped. Edit notes in {}\n{list}",
                                b.map().len(),
                                b.dir().join("notes.md").display()
                            )
                        }
                        Err(_) => "Busy; try again in a moment.".into(),
                    }
                };
                self.say(&t);
            }
            _ => {
                let known = self.ready.as_ref().unwrap().tools.skills().iter().any(|s| s.name == name);
                if known {
                    let t = format!("{USE_SKILL}{name}`. {args}");
                    self.show_user(&format!("/{name} {args}"));
                    self.send(Job::Turn(t), "Thinking");
                } else {
                    self.say(&dim(&format!("There is no command /{}. Try /help.", clean(name))));
                }
            }
        }
    }

    fn skills(&mut self, args: &str) {
        const HOW: &str =
            "Add one: /skills add <GitHub link>. Or paste the link in a message and say what it is.";
        let tools = self.ready.as_ref().unwrap().tools.clone();
        let (word, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        match word {
            "" | "list" => {
                let off = tools.refresh_skills();
                let mut t: Vec<String> = tools
                    .skills()
                    .iter()
                    .map(|s| format!("{} {}", code(&format!("/{}", clean(&s.name))), clean(&s.description)))
                    .collect();
                if t.is_empty() {
                    t.push(dim("No skills yet. A skill teaches the agent a task."));
                }
                if !off.is_empty() {
                    let names = clean(&off.join(", "));
                    t.push(yellow(&format!(
                        "New in this project and still off: {names}. Turn on: /skills trust"
                    )));
                }
                self.say(&format!("{}\n\n{}", t.join("\n"), dim(HOW)));
            }
            "add" if rest.trim().is_empty() => self.say(&dim(HOW)),
            "add" => {
                self.say(&dim("Getting the skill"));
                let (tx, text) = (self.tx.clone(), rest.to_string());
                std::thread::spawn(move || {
                    let r = fetch::fetch(tools.router.home(), &text, &[], &Cancel::default());
                    let _ = tx.send(Msg::Found(r));
                });
            }
            "remove" => {
                let r = fetch::remove(tools.router.home(), rest.trim());
                tools.refresh_skills();
                self.say(&match r {
                    Ok(()) => dim(&format!("Removed {}.", clean(rest.trim()))),
                    Err(e) => red(&clean(&e)),
                });
            }
            "trust" => {
                let (tx, home) = (self.tx.clone(), self.router.home().clone());
                std::thread::spawn(move || {
                    let r = worker::trust(&home, &tools.root, &*tools.ui);
                    tools.refresh_skills();
                    let _ = tx.send(Msg::Trusted(r));
                });
            }
            // A bare link after /skills can only mean one thing.
            _ if word.contains('/') || word.starts_with("npx") => self.skills(&format!("add {args}")),
            _ => self.say(&dim("/skills lists them. Also: /skills add, /skills remove <name>")),
        }
    }

    fn add_skills(&mut self, found: &Found, name: &str) {
        let tools = self.ready.as_ref().unwrap().tools.clone();
        let chosen = found.skills.iter().filter(|k| name.is_empty() || k.name == name);
        let mut added = vec![];
        for k in chosen {
            match fetch::install(tools.router.home(), k) {
                Ok(k) => added.push(code(&format!("/{}", clean(&k.name)))),
                Err(e) => self.say(&red(&clean(&e))),
            }
        }
        tools.refresh_skills();
        if !added.is_empty() {
            let it = if added.len() == 1 { "it" } else { "them" };
            let list = added.join(" ");
            self.say(&format!(
                "{} {list}\n{}",
                green("Added"),
                dim(&format!("Use {it} now, or just describe the task."))
            ));
        }
    }

    /// A bar for each part of what the model gets with every request.
    fn context(&self) -> String {
        let Some((dir, id)) = self.saved() else { return String::new() };
        let (system, history) = Session::read(&dir, &id).unwrap_or_default();
        let parts = breakdown(&system, &history, &self.ready.as_ref().unwrap().tools.specs);
        let all: usize = parts.iter().map(|p| p.1).sum();
        let size = self.v.status.context_size.max(1) as usize;
        let mut t = format!(
            "About {} of {} tokens, {}% full\n",
            count(all as u64),
            count(size as u64),
            all * 100 / size
        );
        let most = parts.iter().map(|p| p.1).max().unwrap_or(1).max(1);
        for (name, n) in parts.iter().filter(|p| p.1 > 0) {
            let bar = "█".repeat((n * 20).div_ceil(most));
            t += &format!("{name:<22} {} {}\n", accent(&format!("{bar:<20}")), dim(&count(*n as u64)));
        }
        t + &dim("Estimates. /compact makes room; it also happens by itself.")
    }

    fn pick_point(&mut self) {
        let points = self.saved().map(|(dir, id)| Session::points(&dir, &id)).unwrap_or_default();
        if points.is_empty() {
            return self.say(&dim("There is no earlier message to go back to."));
        }
        // The newest is the most likely one, so it comes first.
        let all = points.into_iter().rev();
        let all = all.map(|p| (p.id, clean(&p.text).replace('\n', " "))).collect();
        self.picker = Some(Picker { what: Pick::Point, all, filter: String::new(), at: 0 });
    }

    /// Everything that was asked in this project, to send it again or change it first.
    fn pick_asked(&mut self) {
        let mut seen = std::collections::HashSet::new();
        // The newest is the most likely one, so it comes first.
        let all = self.input.sent().iter().rev().filter(|t| seen.insert(t.as_str()));
        let label = |t: &str| clean(&t.chars().take(300).collect::<String>()).replace('\n', " ");
        let all: Vec<_> = all.map(|t| (t.clone(), label(t))).collect();
        if all.is_empty() {
            return self.say(&dim("You have not sent anything here yet."));
        }
        self.picker = Some(Picker { what: Pick::Asked, all, filter: String::new(), at: 0 });
    }

    /// Reads a picture from the clipboard, away from the screen because that can take a moment.
    fn paste_picture(&mut self) {
        if self.pasting.is_some() {
            return;
        }
        let cancel = Cancel::default();
        self.pasting = Some(cancel.clone());
        let (desk, router, tx) = (self.desk.clone(), self.router.clone(), self.tx.clone());
        let choice = self.view(0).status.choice.clone();
        std::thread::spawn(move || {
            let r = desk.picture(&cancel).and_then(|b| {
                let b = picture::to_send(b).ok_or("What is on the clipboard cannot be read as a picture.")?;
                let model = router.target(&choice, touchdown_core::router::Level::Balanced).ok();
                match model.filter(|t| !t.info.sees_images) {
                    Some(t) => Err(format!("{} cannot see pictures. Choose another with /model.", t.name())),
                    None => router.pictures.keep(&b).ok_or("This kind of picture cannot be sent.".into()),
                }
            });
            if !cancel.is_stopped() {
                let _ = tx.send(Msg::Pasted(r));
            }
        });
    }

    fn pasted(&mut self, r: Result<String, String>) {
        self.pasting = None;
        match r {
            Ok(name) => {
                let before = &self.input.text[..self.input.at];
                let gap = if before.is_empty() || before.ends_with(char::is_whitespace) { "" } else { " " };
                self.input.insert(&format!("{gap}@{name} "));
            }
            Err(e) => self.say(&yellow(&clean(&e))),
        }
    }

    fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        if let Some(r) = &self.ready {
            *r.tools.mode.write().unwrap() = m;
        }
    }

    fn pick_model(&mut self) {
        let mut all = vec![];
        for (n, d) in [
            ("auto", "balanced, and the best model when stuck"),
            ("fast", "lowest price, often slower"),
            ("balanced", "everyday work"),
            ("best", "hard problems"),
        ] {
            // Without a TensorFactory key these would only fail.
            let Ok(t) = self.router.target(n, touchdown_core::router::Level::Balanced) else { continue };
            all.push((n.to_string(), format!("{n:<44} {}", dim(&format!("{d} · {}", clean(&t.name()))))));
        }
        if !all.is_empty()
            && let Ok(c) = self.router.catalog()
        {
            for m in c.of(Kind::Language).filter(|m| m.available && m.tools) {
                all.push((m.id.clone(), format!("{:<44} {}", clean(&m.id), dim(&m.price_text))));
            }
            let presets = self.router.config.read().unwrap().presets.clone();
            for m in c.models.iter().filter(|m| m.available) {
                if let Some((slot, use_for)) = presets.clone().slot(m.kind, &m.id) {
                    let now = if *slot == m.id { " · in use" } else { "" };
                    let about = dim(&format!("{use_for} · {}{now}", m.price_text));
                    all.push((m.id.clone(), format!("{:<44} {about}", clean(&m.id))));
                }
            }
        }
        for id in self.router.connected() {
            if let Ok(c) = self.router.other_catalog(&id) {
                all.extend(
                    c.models.iter().map(|m| (format!("{id}:{}", m.id), clean(&format!("{id}:{}", m.id)))),
                );
            }
        }
        self.picker = Some(Picker { what: Pick::Model, all, filter: String::new(), at: 0 });
    }

    fn pick_provider(&mut self) {
        let ready = self.router.connected();
        let home = self.router.home();
        let new = !self.router.has_model();
        let about = |id: &str, about: &str| match connect::key_from_env(id) {
            Some((var, _)) => format!("key found in {var}"),
            None if ready.iter().any(|r| r == id) || home.key(id, None).is_some() => "connected".into(),
            None => about.to_string(),
        };
        let mut all: Vec<(String, String)> = connect::PROVIDERS
            .iter()
            .map(|(id, name, what, _)| (id.to_string(), offer(name, &about(id, what))))
            .collect();
        // Searching comes later; without a model there is nothing to search for.
        if !new {
            all.extend(touchdown_models::web::SEARCH.iter().map(|(id, ..)| {
                let what = if *id == "searxng" { "web search on your own server" } else { "web search" };
                (id.to_string(), offer(id, &about(id, what)))
            }));
        }
        let at = if new { connect::likely(|id| connect::key_from_env(id).is_some(), &[]) } else { 0 };
        self.picker = Some(Picker { what: Pick::Provider, all, filter: String::new(), at });
        if new {
            self.listed = Some(Instant::now());
            // Tests say themselves what runs here.
            if !cfg!(test) {
                let tx = self.tx.clone();
                std::thread::spawn(move || drop(tx.send(Msg::Here(connect::here()))));
            }
        }
    }

    /// The list is on the screen already. The choice moves only right after it opened and before the user
    /// did anything, so that Enter never means something else than what was seen.
    fn found_here(&mut self, found: &[(String, bool)]) {
        let fresh = self.listed.take().is_some_and(|t| t.elapsed() < Duration::from_millis(500));
        let Some(p) = self.picker.as_mut().filter(|p| matches!(p.what, Pick::Provider)) else { return };
        for (id, _) in found {
            let known = connect::key_from_env(id).is_some();
            if let Some(row) = p.all.iter_mut().find(|r| r.0 == *id && !known) {
                row.1 = offer(connect::name(id), "running on this computer, free");
            }
        }
        if fresh && p.at == 0 && p.filter.is_empty() {
            p.at = connect::likely(|_| false, found);
        }
    }

    fn login(&mut self, id: &str) {
        let login = Login { id: id.into(), url: None, key: None };
        let mut left = connect::fields(&self.router, id);
        if !self.router.has_model() && connect::key_from_env(id).is_some() {
            left.retain(|f| *f != Field::Key);
        }
        let wrong = match connect::key_from_env(id).filter(|_| left.contains(&Field::Key)) {
            Some((var, _)) => format!("{var} is set in your shell and wins over a key saved here."),
            None => String::new(),
        };
        self.form = Some(Form { login, left, input: Input::default(), wrong, again: None });
        self.fill();
    }

    /// Signs in once nothing is missing.
    fn fill(&mut self) {
        let Some(f) = self.form.take_if(|f| f.left.is_empty()) else { return };
        let Login { id, url, key } = &f.login;
        self.tried = Some(Login { id: id.clone(), url: url.clone(), key: key.clone() });
        let what = if f.login.id == "chatgpt" { "Waiting for your browser" } else { "Connecting" };
        self.send(Job::Login(f.login), what);
    }

    fn form_key(&mut self, k: KeyEvent) {
        let f = self.form.as_mut().unwrap();
        match k.code {
            KeyCode::Esc => {
                self.form = None;
                return;
            }
            KeyCode::Enter => {}
            _ => return edit(&mut f.input, k),
        }
        let text = std::mem::take(&mut f.input).text;
        let text = text.trim();
        let good = match f.left[0] {
            Field::Key if text.is_empty() && f.again.is_some() => {
                f.login.key = f.again.take();
                Ok(())
            }
            Field::Key => connect::read_key(text).map(|k| f.login.key = Some(k)),
            Field::Address => connect::check_address(text)
                .or_else(|e| {
                    // Searches need no key, so your own server may be on the local network.
                    let own = f.login.id == "searxng" && touchdown_models::web::host(text).is_some();
                    if own { Ok(()) } else { Err(e) }
                })
                .map(|_| {
                    f.login.url = Some(text.into());
                    if connect::is_local(text) {
                        f.left.retain(|l| *l != Field::Key);
                    }
                }),
            Field::Name => {
                let id = text.to_lowercase();
                connect::check_name(&id).map(|_| f.login.id = id)
            }
        };
        match good {
            Ok(()) => {
                f.wrong.clear();
                f.left.remove(0);
                self.fill();
            }
            Err(e) => f.wrong = e,
        }
    }

    fn connected(&mut self, id: &str, r: Result<Connected, connect::Failed>) {
        self.end_work();
        self.unread();
        let last = self.tried.take();
        let c = match r {
            Ok(c) => c,
            Err(e) => return self.try_again(last, &here(&e.words), e.unchecked, e.again),
        };
        let detail = c.detail.lines().map(|l| format!("\n{}", dim(&clean(l)))).collect::<String>();
        self.say(&format!("{} {}{detail}", green("✓"), clean(&c.text)));
        if !c.models.is_empty() {
            // Most people add a provider to use it now; Esc keeps the current model.
            let all = c.models.iter().map(|m| (format!("{id}:{m}"), clean(&format!("{id}:{m}")))).collect();
            self.picker = Some(Picker { what: Pick::Model, all, filter: String::new(), at: 0 });
        }
    }

    /// Without a model there is nothing else to do here, so a failed sign-in stays where it was.
    /// A key that could not be checked is kept for one more Enter, also when another model is there.
    fn try_again(&mut self, last: Option<Login>, wrong: &str, unchecked: bool, ask: Vec<Field>) {
        let new = !self.router.has_model();
        match last.filter(|_| !self.cancel.is_stopped()) {
            // The server wants a key after all, or the address that was just typed is wrong.
            Some(Login { id, url, key }) if ask == [Field::Key] || !ask.is_empty() && url.is_some() => {
                let mut input = Input::default();
                if ask[0] == Field::Address {
                    input.set(url.as_deref().unwrap_or_default());
                }
                let login = Login { id, url, key: None };
                self.form = Some(Form { login, left: ask, input, wrong: wrong.into(), again: key });
            }
            Some(Login { id, url, key: Some(key) }) if new || unchecked => {
                let login = Login { id, url, key: None };
                let (left, input) = (vec![Field::Key], Input::default());
                let again = unchecked.then_some(key);
                self.form = Some(Form { login, left, input, wrong: wrong.into(), again });
            }
            Some(Login { id, .. }) if new => {
                self.say(&red(wrong));
                self.pick_provider();
                if let Some(p) = &mut self.picker {
                    p.at = p.all.iter().position(|x| x.0 == id).unwrap_or(0);
                }
            }
            _ => self.say(&red(wrong)),
        }
    }

    /// A media model becomes the default for its job; any other model takes over the conversation.
    fn use_model(&mut self, name: &str) {
        let media = self.router.catalog().ok().and_then(|c| {
            let m = c.find(name).ok()?;
            Presets::default().slot(m.kind, &m.id).map(|(_, about)| (m.kind, m.id.clone(), about))
        });
        let Some((kind, id, about)) = media else {
            // The first model is what the next session starts with too.
            if !self.router.has_model() {
                let saved = Config::load(self.router.home()).and_then(|mut c| {
                    c.model = name.into();
                    c.save(self.router.home())
                });
                if let Err(e) = saved {
                    return self.say(&red(&clean(&e)));
                }
                self.router.config.write().unwrap().model = name.into();
            }
            if self.v.busy.is_none() {
                return self.send(Job::Model(name.into()), "Switching");
            }
            return match self.router.target(name, touchdown_core::router::Level::Balanced) {
                Ok(t) => {
                    *self.next_model.lock().unwrap() = Some(name.into());
                    let new = clean(touchdown_core::agent::short(&t.name()));
                    self.say(&dim(&format!(
                        "Using {new} from the next message. This work ends as it began."
                    )));
                }
                Err(e) => self.say(&red(&clean(&e))),
            };
        };
        let set = |c: &mut Config| {
            if let Some((slot, _)) = c.presets.slot(kind, &id) {
                *slot = id.clone();
            }
        };
        let saved = Config::load(self.router.home()).and_then(|mut c| {
            set(&mut c);
            c.save(self.router.home())
        });
        match saved {
            Ok(()) => {
                set(&mut self.router.config.write().unwrap());
                self.say(&format!("Using {} to {about}. The coding model stays the same.", clean(&id)));
            }
            Err(e) => self.say(&red(&clean(&e))),
        }
    }

    // ---- keys -------------------------------------------------------------------------------

    fn suggestions(&self) -> Vec<(String, String)> {
        // In a command these signs mean something else.
        if self.input.is_command() {
            return vec![];
        }
        // Up and down go on through the earlier messages, also when one of them is a command.
        if self.input.is_browsing() {
            return vec![];
        }
        let (start, word) = self.input.word();
        if start == 0 && word.starts_with('/') && self.input.at == self.input.text.len() {
            let skills = self
                .ready
                .iter()
                .flat_map(|r| r.tools.skills())
                .map(|s| (format!("/{}", s.name), s.description));
            return COMMANDS
                .iter()
                .map(|(c, d)| (c.to_string(), d.to_string()))
                .chain(skills)
                .filter(|(c, _)| c.starts_with(word))
                .take(8)
                .collect();
        }
        if let (Some(p), Some(r)) = (word.strip_prefix('@'), &self.ready) {
            let p = p.to_lowercase();
            let mut v: Vec<&String> = r.files.iter().filter(|f| f.to_lowercase().contains(&p)).collect();
            // Names that start with what was typed come first, then short paths.
            v.sort_by_key(|f| (!f.rsplit('/').next().unwrap_or(f).to_lowercase().starts_with(&p), f.len()));
            return v.into_iter().take(6).map(|f| (format!("@{f}"), String::new())).collect();
        }
        vec![]
    }

    fn term(&mut self, e: Term) {
        self.notice_user(&e);
        match e {
            Term::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Term::Paste(t) => {
                let t = t.replace("\r\n", "\n").replace('\r', "\n");
                match (&mut self.picker, self.asking.first_mut()) {
                    (_, Some(a)) => {
                        if let Some(w) = &mut a.why {
                            w.insert(&t);
                        }
                    }
                    (Some(p), _) => p.filter += t.trim(),
                    _ if self.form.is_some() => {
                        self.form.as_mut().unwrap().input.insert(clean(t.trim()).replace('\n', " ").trim())
                    }
                    _ => self.input.insert(&t),
                }
            }
            Term::Resize(c, r) => self.screen.resize(c, r),
            Term::Mouse(m) => self.mouse(m),
            _ => {}
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        let at = (m.row as usize, m.column as usize);
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                match &mut self.picker {
                    Some(p) if up => p.at = p.at.saturating_sub(1),
                    Some(p) => p.at = (p.at + 1).min(p.shown().len().saturating_sub(1)),
                    None => self.screen.scroll(if up { 3 } else { -3 }),
                }
            }
            MouseEventKind::Down(MouseButton::Left) if at.0 == 0 && !self.tabs.is_empty() => {
                if let Some(i) = self.tabs.iter().position(|t| (t.0..t.1).contains(&at.1)) {
                    self.go(i);
                }
            }
            MouseEventKind::Down(MouseButton::Left) if self.screen.side > 0 && at.1 >= self.screen.cols => {
                let row = at.0.wrapping_sub(self.screen.top);
                if let Some((_, name, tab)) = self.spots.iter().find(|s| s.0 == row).cloned() {
                    self.go(tab);
                    self.screen.up = 0;
                    self.show_changes(&name);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => self.screen.mark_from(at),
            MouseEventKind::Drag(MouseButton::Left) => self.screen.mark_to(at),
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(t) = self.screen.marked_text() {
                    copy(&mut self.screen, t);
                    self.copied = Some(Instant::now());
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, k: KeyEvent) {
        self.screen.unmark();
        let now = self.typed_at.unwrap_or_else(Instant::now);
        let by_hand = self.last_key.replace(now).is_none_or(|t| now.saturating_duration_since(t) > BY_HAND);
        let page = self.screen.rows.saturating_sub(8).max(1) as isize;
        match k.code {
            KeyCode::PageUp if self.picker.is_none() => return self.screen.scroll(page),
            KeyCode::PageDown if self.picker.is_none() => return self.screen.scroll(-page),
            _ => {}
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        if ctrl && k.code == KeyCode::Char('c') {
            return self.interrupt();
        }
        // These are about the terminal, so they work whatever is open.
        if ctrl && k.code == KeyCode::Char('l') {
            return self.screen.again();
        }
        if ctrl && k.code == KeyCode::Char('z') {
            self.aside = Some(Aside::Shell);
            return;
        }
        // Any other key means the user changed their mind.
        self.leaving = None;
        if k.code != KeyCode::Esc {
            self.back = None;
        }
        if !self.asking.is_empty() {
            return self.answer(k);
        }
        // As in the text box, it leaves only when nothing is typed.
        let typed = match (&self.picker, &self.form) {
            (Some(p), _) => Some(p.filter.is_empty()),
            (_, Some(f)) => Some(f.input.text.is_empty()),
            _ => None,
        };
        if ctrl && k.code == KeyCode::Char('d') && typed == Some(true) {
            self.quit = true;
            return;
        }
        if self.picker.is_some() {
            return self.pick(k);
        }
        if self.form.is_some() {
            return self.form_key(k);
        }
        if let Some(c) = &self.pasting {
            match k.code {
                KeyCode::Esc => {
                    c.stop();
                    self.pasting = None;
                    return;
                }
                // Sent now, the message would go without its picture.
                KeyCode::Enter => return,
                _ => {}
            }
        }
        let hints = self.suggestions();
        match k.code {
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) => self.input.insert("\n"),
            KeyCode::Char('j') if ctrl => self.input.insert("\n"),
            KeyCode::Enter if self.input.text[..self.input.at].ends_with('\\') => {
                // A shell needs it at the end of the line.
                if !self.input.is_command() {
                    self.input.backspace();
                }
                self.input.insert("\n");
            }
            KeyCode::Enter if self.input.is_command() && !by_hand => self.input.insert("\n"),
            KeyCode::Enter if self.input.is_command() => self.run_own(),
            KeyCode::Enter if self.input.text == "?" => {
                self.input.set("");
                self.command("help", "");
            }
            KeyCode::Tab | KeyCode::Enter
                if !hints.is_empty()
                    && (k.code == KeyCode::Tab
                        || hints[self.suggest.min(hints.len() - 1)].0 != self.input.word().1) =>
            {
                let pick = hints[self.suggest.min(hints.len() - 1)].0.clone();
                self.input.replace_word(&format!("{pick} "));
                // A command without arguments can run at once.
                if k.code == KeyCode::Enter
                    && pick.starts_with('/')
                    && !matches!(pick.as_str(), "/parallel" | "/btw")
                {
                    let t = self.input.take();
                    self.submit(t);
                }
            }
            KeyCode::Up if !hints.is_empty() => self.suggest = self.suggest.saturating_sub(1),
            KeyCode::Down if !hints.is_empty() => self.suggest = (self.suggest + 1).min(hints.len() - 1),
            KeyCode::Char('p') if ctrl => self.turn_panel(),
            KeyCode::Char('r') if ctrl => self.pick_asked(),
            KeyCode::Char('v') if ctrl => self.paste_picture(),
            KeyCode::Char('g') if ctrl => self.aside = Some(Aside::Editor(self.input.text.clone())),
            KeyCode::Down if self.can_choose() => {
                self.v.chosen = Some(self.v.chosen.map_or(0, |i| (i + 1).min(self.v.ideas.len() - 1)));
            }
            // Above the first offer on the start screen are the earlier messages.
            KeyCode::Up if self.can_choose() && self.screen.is_empty() && self.v.chosen == Some(0) => {
                self.input.up()
            }
            KeyCode::Up if self.can_choose() && self.v.chosen.is_some() => {
                // On the start screen the first stays chosen; later, up goes back to the text box.
                let first = if self.screen.is_empty() { Some(0) } else { None };
                self.v.chosen = self.v.chosen.and_then(|i| i.checked_sub(1)).or(first);
            }
            KeyCode::Enter if self.can_choose() && self.v.chosen.is_some() => {
                let act = self.v.ideas[self.v.chosen.unwrap()].act.clone();
                self.choose(act);
            }
            KeyCode::Enter => {
                let t = self.input.take();
                self.submit(t);
            }
            KeyCode::Left | KeyCode::Right if !self.crew.is_empty() && self.input.text.is_empty() => {
                let n = self.crew.len() + 1;
                let step = if k.code == KeyCode::Right { 1 } else { n - 1 };
                self.go((self.now + step) % n);
            }
            KeyCode::F(5) if self.unfinished && self.view(0).busy.is_none() => {
                self.submit("/continue".into())
            }
            KeyCode::BackTab => self.set_mode(worker::next_mode(self.mode)),
            KeyCode::Esc if self.works() => self.stop(),
            KeyCode::Esc if !self.input.text.is_empty() => self.input.set(""),
            KeyCode::Esc if self.now > 0 => self.go(0),
            KeyCode::Esc if self.ready.is_some() => match self.back.take() {
                Some(_) => self.pick_point(),
                None => self.back = Some(Instant::now()),
            },
            KeyCode::Up => self.input.up(),
            KeyCode::Down => self.input.down(),
            _ => {
                self.suggest = 0;
                if ctrl && k.code == KeyCode::Char('d') && self.input.text.is_empty() {
                    self.quit = true;
                    return;
                }
                edit(&mut self.input, k);
            }
        }
    }

    /// In a helper's tab this stops only that one.
    fn stop(&mut self) {
        match self.now {
            0 => self.cancel.stop(),
            i => self.crew[i - 1].who.cancel.stop(),
        }
        self.v.activity = "Stopping".into();
    }

    fn interrupt(&mut self) {
        if let Some(a) = (!self.asking.is_empty()).then(|| self.asking.remove(0)) {
            let _ = a.reply.send(Answer::No(None));
            self.stop();
        } else if self.picker.take().is_some() || self.form.take().is_some() {
        } else if self.works() {
            self.stop();
        } else if !self.input.text.is_empty() {
            self.input.set("");
        } else if self.leaving.is_some() {
            self.quit = true;
        } else {
            self.leaving = Some(Instant::now());
        }
    }

    fn answer(&mut self, k: KeyEvent) {
        let a = &mut self.asking[0];
        let reply = if let Some(w) = &mut a.why {
            match k.code {
                KeyCode::Enter => Answer::No(Some(w.text.clone())),
                KeyCode::Esc => {
                    a.why = None;
                    return;
                }
                _ => return edit(w, k),
            }
        } else {
            // The question may appear while the user is typing; those keys must not answer it.
            if a.since.elapsed() < Duration::from_millis(600) {
                if let KeyCode::Char(_) | KeyCode::Backspace = k.code {
                    a.since = Instant::now();
                    edit(&mut self.input, k);
                }
                return;
            }
            match k.code {
                KeyCode::Char('y' | 'Y') => Answer::Yes,
                KeyCode::Char('a' | 'A') if a.q.can_always => Answer::Always,
                KeyCode::Char('n' | 'N') => {
                    a.why = Some(Input::default());
                    return;
                }
                KeyCode::Esc => Answer::No(None),
                _ => return,
            }
        };
        let a = self.asking.remove(0);
        let _ = a.reply.send(reply);
        if let Some(next) = self.asking.first_mut() {
            next.since = Instant::now();
        }
    }

    fn pick(&mut self, k: KeyEvent) {
        let p = self.picker.as_mut().unwrap();
        let n = p.shown().len();
        match k.code {
            KeyCode::Esc => self.picker = None,
            KeyCode::Up => p.at = p.at.saturating_sub(1),
            KeyCode::Down => p.at = (p.at + 1).min(n.saturating_sub(1)),
            // As in a shell, the same key goes on to the next one.
            KeyCode::Char('r') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                p.at = (p.at + 1).min(n.saturating_sub(1))
            }
            KeyCode::PageUp => p.at = p.at.saturating_sub(10),
            KeyCode::PageDown => p.at = (p.at + 10).min(n.saturating_sub(1)),
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                p.filter.push(c);
                p.at = 0;
            }
            KeyCode::Backspace => {
                p.filter.pop();
                p.at = 0;
            }
            KeyCode::Enter if n > 0 => {
                let (v, label) = p.shown()[p.at.min(n - 1)].clone();
                match self.picker.take().unwrap().what {
                    Pick::Model => self.use_model(&v),
                    Pick::Provider => self.login(&v),
                    Pick::Session => self.send(Job::Resume(v), "Opening"),
                    Pick::Asked => {
                        // What was being written stays within reach of the up key.
                        self.input.take();
                        self.input.recall(&v);
                    }
                    Pick::Point => {
                        let text = self
                            .saved()
                            .and_then(|(dir, id)| Session::points(&dir, &id).into_iter().find(|p| p.id == v))
                            .map_or(label, |p| p.text);
                        let all = vec![
                            ("both".into(), "The conversation and the files".into()),
                            ("chat".into(), "Only the conversation; files stay as they are".into()),
                        ];
                        self.picker =
                            Some(Picker { what: Pick::Back(v, text), all, filter: String::new(), at: 0 });
                    }
                    Pick::Skill(found) => self.add_skills(&found, &v),
                    Pick::Back(id, text) => {
                        self.send(Job::Rewind(id, v == "both"), "Going back");
                        self.input.set(&text);
                    }
                }
            }
            _ => {}
        }
    }

    // ---- stepping aside ---------------------------------------------------------------------

    /// Gives the terminal back for a while. `draw` takes it again.
    pub fn step_aside(&mut self) {
        let code = self.sign.pause();
        self.screen.send(code);
        self.screen.finish(None);
    }

    /// The window may have another size now.
    pub fn step_back(&mut self, (cols, rows): (u16, u16)) {
        self.screen.resize(cols, rows);
        (self.active, self.called) = (Instant::now(), false);
    }

    /// What the user wrote in their editor waits in the box, or why the box stays as it was.
    pub fn written(&mut self, r: Result<String, String>) {
        match r {
            Ok(t) => self.input.edited(&t),
            Err(e) => self.say(&yellow(&clean(&e))),
        }
    }

    pub fn tell(&mut self, words: &str) {
        self.say(&dim(words));
    }

    // ---- footer -----------------------------------------------------------------------------

    pub fn draw(&mut self) {
        let quiet = !self.router.config.read().unwrap().notify;
        if let Some(code) = (!quiet).then(|| self.state()).and_then(|s| self.sign.show(s)) {
            self.screen.send(&code);
        }
        let tabs = self.bar();
        self.screen.top = tabs.len();
        let side = self.panel();
        let cols = self.screen.cols;
        let spin: String =
            (0..DOTS).map(|i| if i == self.frame / 3 % DOTS { accent("●") } else { dim("●") }).collect();
        let head = if self.screen.is_empty() { self.opening(&self.opening) } else { vec![] };
        let mut f: Vec<String> = vec![];
        if !self.v.reads.is_empty() {
            f.extend(read_lines(&self.v.reads.join(", "), cols));
            f.push(String::new());
        }
        if !self.v.text.trim().is_empty() {
            f.extend(wrap(&self.v.text, cols.saturating_sub(4)).iter().map(|l| format!("  {l}")));
            f.push(String::new());
        }
        if let Some((p, t)) = &self.v.revealing {
            let size = picture::room(p.shape(), cols, self.screen.rows);
            let t = t.elapsed().as_secs_f64();
            f.extend(p.lines(size, t / picture::REVEAL.as_secs_f64(), t).iter().map(|l| format!("  {l}")));
            f.push(String::new());
        }
        // One at a time gets the large view; the others stay lines.
        let large = self.v.running.iter().find_map(|r| Some((r, r.making.as_ref()?)));
        if let Some((r, m)) = large.filter(|_| self.asking.is_empty() && self.picker.is_none()) {
            let time = r.since.elapsed();
            let size = picture::room(m.shape, cols, self.screen.rows);
            f.extend(picture::field(size, time.as_secs_f64()).iter().map(|l| format!("  {l}")));
            f.push(String::new());
            let line = picture::caption(m.what, &r.note, time.as_secs());
            f.push(format!("  {line}{}", dim(&format!("  {}", m.label))));
            f.push(dim(&fit(&format!("  “{}”", m.prompt), cols - 1)));
        }
        let shown = large.map(|l| l.0.id).filter(|_| self.asking.is_empty() && self.picker.is_none());
        if self.now == 0 && self.crew_works() {
            f.extend(self.overview(cols - 4));
        }
        let crew = !self.crew.is_empty();
        for r in self.v.running.iter().filter(|r| Some(r.id) != shown).take(8) {
            // The helpers have lines of their own until their work is combined.
            if r.name == "start_agents" && crew && self.finished() < self.crew.len() {
                continue;
            }
            let t = r.since.elapsed().as_secs();
            let clock = if t > 1 { time(t) + " · " } else { String::new() };
            let title = match r.title.strip_prefix("Check ") {
                Some(c) => format!("Running {c}"),
                None => r.title.clone(),
            };
            let note = dim(&fit(&r.note, cols / 3));
            f.push(format!(
                "  {}",
                ends(&format!("{spin} {title}  {note}"), &dim(&format!("{clock}esc stops")), cols - 4)
            ));
        }
        if let (Some(b), true) = (self.v.busy, self.v.running.is_empty() && self.asking.is_empty()) {
            let clock = dim(&format!("{} · esc stops", time(b.elapsed().as_secs())));
            f.push(format!("  {}", ends(&format!("{spin} {}", self.v.activity), &clock, cols - 4)));
        } else if self.ready.is_none() && !self.quit && head.is_empty() && self.asking.is_empty() {
            f.push(format!("  {spin} {}", dim("Reading the project")));
        }
        for q in &self.v.queued {
            f.push(dim(&fit(&format!("  {} (will be read next)", clean(q).replace('\n', " ")), cols - 2)));
        }
        if !self.screen.is_empty() && self.asking.is_empty() && self.picker.is_none() && self.form.is_none() {
            f.extend(self.offers(cols - 4).iter().map(|l| format!("  {l}")));
        }
        // What happens now follows the conversation; the input below keeps its place.
        let mut live = std::mem::take(&mut f);
        if !live.is_empty() {
            live.push(String::new());
        }
        if let Some(l) = self.folded() {
            f.push(l);
        }
        f.push(format!("  {}", dim(&"─".repeat(cols.saturating_sub(4)))));
        let mut cursor;
        if let Some(a) = self.asking.first() {
            f.push(format!("  {}", bold(&yellow(&clean(&a.q.title)))));
            let room = self.screen.rows.saturating_sub(10).clamp(3, 24);
            let detail: Vec<String> = clean(&a.q.detail).lines().flat_map(|l| wrap(l, cols - 5)).collect();
            for l in detail.iter().take(room) {
                f.push(format!(
                    "    {}",
                    match l.chars().next() {
                        Some('+') => green(l),
                        Some('-') => red(l),
                        _ => l.clone(),
                    }
                ));
            }
            // Never let part of a command go unseen.
            if detail.len() > room {
                f.push(yellow(&format!("    {} more lines are not shown", detail.len() - room)));
            }
            if !a.q.reason.is_empty() {
                f.extend(wrap(&clean(&a.q.reason), cols - 5).iter().map(|l| format!("  {}", dim(l))));
            }
            if let Some(w) = &a.why {
                let (rows, c) = w.view(cols - 6);
                cursor = (f.len() + c.0, c.1 + 2);
                f.extend(rows.iter().map(|r| format!("  {r}")));
                f.push(dim("  Say what to do instead, or just press Enter"));
            } else {
                let always = if a.q.can_always {
                    format!("   {} yes, and don't ask again", bold("a"))
                } else {
                    String::new()
                };
                f.push(format!("  {} yes{always}   {} no", bold("y"), bold("n")));
                cursor = (f.len() - 1, 0);
            }
        } else if let Some(p) = &self.picker {
            let shown = p.shown();
            f.push(format!(
                "  {} {}",
                bold(match &p.what {
                    Pick::Model => "Model:",
                    Pick::Provider => "Connect:",
                    Pick::Session => "Conversation:",
                    Pick::Asked => "Earlier message:",
                    Pick::Point => "Go back to before:",
                    Pick::Back(..) => "Take back:",
                    Pick::Skill(_) => "Add a skill:",
                }),
                p.filter
            ));
            cursor = (f.len() - 1, width(f.last().unwrap()));
            let place = format!("   {} of {}", (p.at + 1).min(shown.len()), shown.len());
            *f.last_mut().unwrap() += &dim(&place);
            if matches!(p.what, Pick::Provider) && !self.router.has_model() {
                let words = "Touchdown works with the model you choose. Your ChatGPT plan works, and models on this computer are free. Keys stay on this computer.";
                f.extend(wrap(&dim(words), cols - 4).into_iter().map(|l| format!("  {l}")));
            }
            if let Pick::Skill(found) = &p.what {
                let from = format!(
                    "From {}. A skill tells the agent how to work, so add only what you trust.",
                    clean(&found.from)
                );
                f.extend(wrap(&dim(&from), cols - 4).into_iter().map(|l| format!("  {l}")));
            }
            let room = self.screen.rows.saturating_sub(8).clamp(3, 20);
            let first = p.at.saturating_sub(room - 1);
            for (i, (_, l)) in shown.iter().enumerate().skip(first).take(room) {
                f.push(format!("  {}", row(l, "", cols - 4, i == p.at)));
            }
            if shown.is_empty() {
                f.push(dim("  nothing matches"));
            }
            f.push(dim("  ↑↓ or page keys for more · type to filter · enter to choose · esc to go back"));
        } else if let Some(form) = &self.form {
            let name = connect::name(&form.login.id);
            let (ask, help) = match form.left[0] {
                Field::Key => (
                    format!("Paste your {} key", clean(name)),
                    connect::page(&form.login.id).map(|p| format!("Get a key at {p}")).unwrap_or_default(),
                ),
                Field::Address => ("Address".into(), "For example https://models.example.com/v1".into()),
                Field::Name => ("A short name for it".into(), String::new()),
            };
            f.push(format!("  {}", bold(&ask)));
            if !help.is_empty() {
                f.push(dim(&fit(&format!("  {help}"), cols - 1)));
            }
            let secret = form.left[0] == Field::Key;
            let dots = |s: &str| "•".repeat(s.chars().count());
            let shown = match secret {
                true => {
                    let at = dots(&form.input.text[..form.input.at]).len();
                    Input::shown(dots(&form.input.text), at)
                }
                false => Input::shown(form.input.text.clone(), form.input.at),
            };
            let (rows, c) = shown.view(cols - 4);
            cursor = (f.len() + c.0, c.1 + 2);
            for r in &rows {
                f.push(format!("  {r}"));
            }
            if !form.wrong.is_empty() {
                f.extend(wrap(&form.wrong, cols - 4).iter().map(|l| format!("  {}", red(l))));
            }
            let hidden = if secret { "the key stays on this computer · " } else { "" };
            let enter = match secret && form.again.is_some() && form.input.text.is_empty() {
                true => "enter tries the same key again",
                false => "enter to go on",
            };
            f.push(dim(&fit(&format!("  {hidden}{enter} · esc to cancel"), cols - 1)));
        } else {
            let (rows, c) = self.input.view(cols - 4);
            let room = (self.screen.rows / 3).max(3);
            let first = c.0.saturating_sub(room - 1);
            cursor = (f.len() + c.0 - first, c.1 + 2);
            for r in rows.iter().skip(first).take(room) {
                f.push(format!("  {}", clean(r)));
            }
            let hints = self.suggestions();
            let corner = self.corner();
            let keys = if self.input.text == "?" { KEYS } else { &[] };
            // The rest of a small window belongs to the conversation.
            let keys = &keys[..keys.len().min(self.screen.rows.saturating_sub(10))];
            // The last typed line shares its row with the mode, if there is space.
            let last = f.last_mut().unwrap();
            if self.input.text.is_empty() {
                // A warning or the mode matters more than the hint.
                let hint = format!(" {}", self.placeholder());
                let fits = width(&hint) + width(&corner) + 6 <= cols;
                *last = format!("  {}", if fits { dim(&hint) } else { String::new() });
            }
            if width(last) + width(&corner) + 4 <= cols {
                *last = format!("  {}", ends(last.strip_prefix("  ").unwrap_or(last), &corner, cols - 4));
            }
            if self.input.is_command() {
                f.push(dim(&fit(
                    "  runs on your computer, without the sandbox; the model sees the output",
                    cols - 1,
                )));
            } else if self.input.text.starts_with('!') {
                f.push(dim(&fit(
                    "  a message, because the ! was not typed here first; it runs nothing",
                    cols - 1,
                )));
            } else if hints.is_empty() && self.screen.rows >= 16 {
                f.push(String::new());
            }
            for (k, d) in keys {
                f.push(fit(&format!("  {k:<12} {}", dim(d)), cols - 1));
            }
            if !keys.is_empty() {
                f.push(dim("  enter for the commands, or go on typing"));
            }
            let at = self.suggest.min(hints.len().saturating_sub(1));
            for (i, (name, about)) in hints.iter().enumerate() {
                let n = clean(name);
                f.push(format!(
                    "  {} {}",
                    if i == at { selected(&format!("{n:<12}")) } else { format!("{n:<12}") },
                    dim(&clean(about))
                ));
            }
        }
        cursor.0 = cursor.0.min(f.len() - 1);
        self.screen.draw(&head, &live, &f, cursor, &side, &tabs);
    }

    fn placeholder(&self) -> &'static str {
        if self.now > 0 && self.crew[self.now - 1].end.is_none() {
            return "Tell this agent something";
        }
        if self.now > 0 {
            return "This agent is done. Type to go on in Main";
        }
        if self.crew_works() {
            return "Tell all agents something";
        }
        if !self.router.has_model() {
            return "Type a goal, or /login to connect a model";
        }
        match (self.v.busy.is_some(), self.screen.is_empty(), self.v.ideas.is_empty()) {
            (true, ..) => "Add something while it works",
            (_, true, true) => "Type a goal",
            (_, true, _) => "Type a goal, or choose one with the arrows",
            (_, _, true) => "What is next?",
            _ => "What is next?  ↓ to choose",
        }
    }

    /// The mode, and what else should not be missed.
    fn corner(&self) -> String {
        if self.leaving.is_some() {
            return yellow("Ctrl+C again to leave");
        }
        if self.back.is_some() {
            return yellow("Esc again to go back to an earlier message");
        }
        if self.pasting.is_some() {
            return accent("reading the clipboard · esc stops");
        }
        if self.copied.is_some() {
            return accent("copied");
        }
        if self.screen.up > 0 {
            return accent(&format!("↓ {} more lines", self.screen.up));
        }
        let s = &self.v.status;
        let mut parts = vec![];
        match self.programs.count() {
            0 => {}
            n => {
                parts.push(accent(&format!("{n} running, /stop ends {}", if n == 1 { "it" } else { "them" })))
            }
        }
        if s.context_size > 0 && s.context_used * 100 / s.context_size >= 50 {
            parts.push(yellow(&format!("{}% full", s.context_used * 100 / s.context_size)));
        }
        // `auto` is the usual case and needs no words.
        if !matches!(s.choice.as_str(), "" | "auto") {
            parts.push(dim(&clean(&s.model)));
        }
        if !self.v.playing && !self.bill().is_empty() {
            parts.push(dim(&self.bill()));
        }
        parts.push(match self.mode {
            Mode::Auto => dim("auto"),
            Mode::Ask => yellow("ask"),
            Mode::Plan => code("plan"),
        });
        parts.join(&dim(" · "))
    }
}

/// One entry of a list, with a coloured background when it is the chosen one.
fn row(label: &str, right: &str, cols: usize, now: bool) -> String {
    if !now {
        return format!(" {}", ends(label, right, cols.saturating_sub(2)));
    }
    let line = format!(" {}", ends(&selected(label), right, cols.saturating_sub(2)));
    band(Band::Chosen, &line, cols).unwrap_or_else(|| format!("{}{}", accent("▌"), &line[1..]))
}

/// `Edit src/a.rs` as the verb for the left column and the rest.
fn verb(title: &str) -> (String, String) {
    let (v, rest) = title.split_once(' ').unwrap_or((title, ""));
    match v {
        "Check" => ("test".into(), rest.into()),
        _ if v.chars().count() <= 6 && !v.ends_with(':') => (v.to_lowercase(), rest.into()),
        _ => ("use".into(), title.into()),
    }
}

/// `  edit   src/a.rs                +1 -1`
fn step(verb: &str, rest: &str, right: &str, cols: usize) -> String {
    let left = format!("{} {rest}", dim(&format!("{verb:<6}")));
    let right = &fit(right, cols / 2);
    format!("  {}", ends(&left, right, cols.saturating_sub(4)))
}

fn read_lines(files: &str, cols: usize) -> Vec<String> {
    let lines = wrap(files, cols.saturating_sub(11));
    let lead = |i| if i == 0 { "read" } else { "" };
    lines.iter().enumerate().map(|(i, l)| format!("  {}", dim(&format!("{:<6} {l}", lead(i))))).collect()
}

/// Small sums do not need six digits.
fn round(sum: f64) -> String {
    dollars((sum * 10_000.0).ceil() / 10_000.0)
}

/// `+3 -1` in the usual colours.
fn sizes(s: &str) -> String {
    let word = |w: &str| match w.as_bytes().first() {
        _ if w == "+0" || w == "-0" => String::new(),
        Some(b'+') => green(w),
        Some(b'-') => red(w),
        _ => dim(w),
    };
    s.split(' ').map(word).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// Puts text on the clipboard. Over SSH only the terminal can reach the user's own.
fn copy<W: Write>(screen: &mut Screen<W>, text: String) {
    let far = std::env::var_os("SSH_TTY").is_some();
    if cfg!(target_os = "macos") && !far && !cfg!(test) {
        std::thread::spawn(move || {
            use std::process::{Command, Stdio};
            let p = Command::new("/usr/bin/pbcopy").env("LC_CTYPE", "UTF-8").stdin(Stdio::piped()).spawn();
            if let Ok(mut p) = p {
                let _ = p.stdin.take().map(|mut i| i.write_all(text.as_bytes()));
                let _ = p.wait();
            }
        });
    } else {
        screen.send(&format!("\x1b]52;c;{}\x07", touchdown_models::media::base64(text.as_bytes())));
    }
}

/// A saved request as the user typed it.
fn typed(text: &str) -> String {
    match text.strip_prefix(USE_SKILL).and_then(|t| t.split_once("`. ")) {
        Some((name, args)) => format!("/{name} {args}").trim_end().into(),
        None => text.into(),
    }
}

/// Advice for the command line, as it is done inside the app.
fn here(e: &str) -> String {
    clean(e).replace("`touchdown login", "`/login")
}

/// `7` is how the sign for Ctrl+_ arrives, which many terminals send for Ctrl+- too.
fn edit(i: &mut Input, k: KeyEvent) {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    match k.code {
        KeyCode::Char('a') if ctrl => i.home(),
        KeyCode::Char('e') if ctrl => i.end(),
        KeyCode::Char('b') if ctrl => i.left(),
        KeyCode::Char('f') if ctrl => i.right(),
        KeyCode::Char('u') if ctrl => i.cut_to_start(),
        KeyCode::Char('k') if ctrl => i.cut_to_end(),
        KeyCode::Char('w') if ctrl => i.cut_word(),
        KeyCode::Char('d') if ctrl => i.delete(),
        KeyCode::Char('h') if ctrl => i.backspace(),
        KeyCode::Char('y') if ctrl => i.put_back(),
        KeyCode::Char('_' | '-' | '7') if ctrl => i.undo(),
        KeyCode::Char('_') if alt => i.redo(),
        KeyCode::Char('d') if alt => i.cut_next_word(),
        KeyCode::Char('b') if alt => i.word_left(),
        KeyCode::Char('f') if alt => i.word_right(),
        KeyCode::Left if alt || ctrl => i.word_left(),
        KeyCode::Right if alt || ctrl => i.word_right(),
        KeyCode::Backspace if alt || ctrl => i.cut_word(),
        KeyCode::Delete if alt || ctrl => i.cut_next_word(),
        KeyCode::Left => i.left(),
        KeyCode::Right => i.right(),
        KeyCode::Home => i.home(),
        KeyCode::End => i.end(),
        KeyCode::Backspace => i.backspace(),
        KeyCode::Delete => i.delete(),
        KeyCode::Char(c) if !ctrl => i.typed(c),
        _ => {}
    }
}

pub(crate) fn diff_lines(d: &[DiffLine], max: usize, cols: usize) -> Vec<String> {
    let mut out = vec![];
    let mut last = 0;
    for l in d.iter().take(max) {
        if last > 0 && l.line > last + 1 {
            out.push(dim("     ⋯"));
        }
        last = l.line;
        let text = fit(&clean(&l.text), cols.saturating_sub(8));
        let (mark, paint, back): (_, fn(&str) -> String, _) = match l.change {
            Change::Same => {
                out.push(dim(&format!("{:>4}   {text}", l.line)));
                continue;
            }
            Change::Added => ('+', green, Band::Added),
            Change::Removed => ('-', red, Band::Removed),
        };
        let head = format!("{:>4} {mark}", l.line);
        let soft = band(back, &format!("{} {text}", paint(&head)), cols);
        out.push(soft.unwrap_or_else(|| paint(&format!("{head} {text}"))));
    }
    if d.len() > max {
        out.push(dim(&format!("       … {} more lines, see /diff", d.len() - max)));
    }
    out
}

/// What to show beside a step of an old conversation, if it did not go well. Only what the model was told
/// is still there.
fn how_it_ended(said: &str) -> Option<String> {
    if let Some(e) = said.strip_prefix("Error:") {
        return Some(
            if e.trim_start().starts_with("The user said no") { "You said no." } else { "failed" }.into(),
        );
    }
    if said == "Stopped before it finished." {
        return Some("stopped".into());
    }
    // A note for the model may come after it.
    let line =
        said.lines().rev().take(3).find(|l| l.starts_with("(exit code ") || l.starts_with("(stopped"))?;
    Some(clean(line.trim_matches(['(', ')'])))
}

/// One provider in the list.
fn offer(name: &str, about: &str) -> String {
    format!("{name:<16} {}", dim(about))
}

fn time(s: u64) -> String {
    if s < 60 { format!("{s}s") } else { format!("{}m {}s", s / 60, s % 60) }
}

fn count(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::size;
    use serde_json::json;
    use std::sync::Mutex;
    use touchdown_core::{Config, Home};
    use touchdown_models::fake::{Answer as Reply, Fake};

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Bed {
        app: App<Shared>,
        rx: mpsc::Receiver<Msg>,
        out: Shared,
        term: vt100::Parser,
        dir: Dir,
        fake: Fake,
    }

    /// A folder that is gone when the last one lets go of it, also when the test fails.
    #[derive(Clone)]
    struct Dir(Arc<Gone>);
    struct Gone(std::path::PathBuf);
    impl std::ops::Deref for Dir {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0.0
        }
    }
    impl Drop for Gone {
        fn drop(&mut self) {
            // The agent has a thread of its own, which may still be writing its last line.
            for _ in 0..20 {
                let _ = std::fs::remove_dir_all(&self.0);
                std::thread::sleep(Duration::from_millis(5));
                if !self.0.exists() {
                    return;
                }
            }
        }
    }

    impl Bed {
        fn new(name: &str, answers: Vec<Reply>, mode: Mode) -> Bed {
            Bed::sized(name, answers, mode, None, (70, 30))
        }
        fn sized(
            name: &str,
            answers: Vec<Reply>,
            mode: Mode,
            check: Option<&str>,
            (cols, rows): (u16, u16),
        ) -> Bed {
            let dir = Bed::folder(name);
            Bed::open(dir, Fake::new(answers), mode, check, (cols, rows))
        }
        fn folder(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("td-tui-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("app")).unwrap();
            std::fs::write(dir.join("app/a.txt"), "x\n").unwrap();
            Dir(Arc::new(Gone(dir)))
        }
        fn open(dir: Dir, fake: Fake, mode: Mode, check: Option<&str>, (cols, rows): (u16, u16)) -> Bed {
            let router =
                Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), fake.provider()));
            let (tx, rx) = mpsc::channel();
            let out = Shared::default();
            let mut o = Options::new(dir.join("app"));
            o.mode = mode;
            o.check = check.map(String::from);
            let mut app = App::new(out.clone(), (cols, rows), router, o, tx);
            app.start(None);
            let mut b =
                Bed { app, rx, out, term: vt100::Parser::new(size(rows), size(cols), 500), dir, fake };
            b.until(|a| a.ready.is_some());
            b
        }
        fn until(&mut self, done: impl Fn(&App<Shared>) -> bool) {
            let end = Instant::now() + Duration::from_secs(10);
            while !done(&self.app) {
                // On computers without a sandbox the check needs a yes first.
                if self.app.asking.first().is_some_and(|a| a.q.title.ends_with("without a sandbox?")) {
                    let _ = self.app.asking.remove(0).reply.send(Answer::Yes);
                }
                assert!(Instant::now() < end, "too slow:\n{}", self.see());
                if let Ok(m) = self.rx.recv_timeout(Duration::from_millis(50)) {
                    self.app.handle(m);
                }
                self.app.tick();
                self.app.draw();
            }
        }
        fn key(&mut self, c: KeyCode) {
            self.app.handle(Msg::Term(Term::Key(KeyEvent::new(c, KeyModifiers::NONE))));
            self.app.draw();
        }
        fn write(&mut self, s: &str) {
            s.chars().for_each(|c| self.key(KeyCode::Char(c)));
        }
        fn see(&mut self) -> String {
            let b = std::mem::take(&mut *self.out.0.lock().unwrap());
            self.term.process(&b);
            self.term.screen().contents()
        }
    }

    #[test]
    fn a_whole_conversation() {
        let mut b = Bed::new(
            "talk",
            vec![
                Reply::Calls(
                    "I will **change** it.\x1b[2J".into(),
                    vec![("edit_file".into(), json!({"path": "a.txt", "old": "x", "new": "y"}))],
                ),
                Reply::text("All `done`.\nBye"),
            ],
            Mode::Auto,
        );
        b.write("change it");
        assert!(b.see().contains("  change it"));
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        for part in [
            "  change it",
            "  I will change it.[2J",
            "  edit   a.txt",
            "+1 -1",
            "1 - x",
            "1 + y",
            "  All done.",
            "  Bye",
            "  Done",
            "  Show all changes",
            "1 file · $",
        ] {
            assert!(s.contains(part), "missing {part:?} in\n{s}");
        }
        b.write("/und");
        assert!(b.see().contains("take back the last change"));
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert!(b.see().contains("Undid") && !b.see().contains("1 file"));
        assert_eq!(std::fs::read_to_string(b.dir.join("app/a.txt")).unwrap(), "x\n");
        b.write("@a.t");
        b.key(KeyCode::Tab);
        assert_eq!(b.app.input.text, "@a.txt ");
    }

    #[test]
    fn messages_of_earlier_conversations_come_back() {
        let ctrl_r = |b: &mut Bed| {
            b.app.handle(Msg::Term(Term::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))));
            b.app.draw();
        };
        let mut b = Bed::new("asked", vec![], Mode::Auto);
        ctrl_r(&mut b);
        assert!(b.see().contains("You have not sent anything here yet"), "{}", b.see());
        let skill = b.dir.join("home/skills/notes");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: notes\ndescription: Write notes\n---\nWrite.")
            .unwrap();
        b.app.ready.as_ref().unwrap().tools.refresh_skills();
        for text in ["fix the footer", "make the header blue", "/notes 1.4"] {
            b.write(text);
            b.key(KeyCode::Enter);
            b.until(|a| a.v.busy.is_none());
        }
        // The next day.
        let mut b = Bed::open(b.dir.clone(), Fake::new(vec![]), Mode::Auto, None, (70, 30));
        b.until(|a| a.input.sent().len() == 3 && !a.v.ideas.is_empty());
        for text in ["/notes 1.4", "make the header blue", "fix the footer", "fix the footer"] {
            b.key(KeyCode::Up);
            assert_eq!(b.app.input.text, text);
        }
        // Down leads back to the offers of the start screen.
        (0..3).for_each(|_| b.key(KeyCode::Down));
        assert!(b.app.input.text.is_empty() && b.see().contains("Summarise these files"), "{}", b.see());

        b.write("a draft");
        ctrl_r(&mut b);
        let s = b.see();
        assert!(s.contains("Earlier message:") && s.contains("1 of 3"), "{s}");
        assert!(s.find("/notes 1.4").unwrap() < s.find("fix the footer").unwrap(), "newest first:\n{s}");
        ctrl_r(&mut b);
        assert!(b.see().contains("2 of 3"), "{}", b.see());
        b.key(KeyCode::Esc);
        assert_eq!(b.app.input.text, "a draft");
        ctrl_r(&mut b);
        b.write("foot");
        assert!(!b.see().contains("header"), "{}", b.see());
        b.key(KeyCode::Enter);
        // It waits in the box and is not sent by itself; the draft is one key away.
        assert_eq!(b.app.input.text, "fix the footer");
        assert!(b.app.v.busy.is_none() && b.fake.chats().is_empty());
        b.key(KeyCode::Up);
        assert_eq!(b.app.input.text, "a draft");
        b.key(KeyCode::Down);
        assert_eq!(b.app.input.text, "fix the footer");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(b.fake.chats().len(), 1);
        // A command among them does not hold up the way back.
        b.write("/cost");
        b.key(KeyCode::Enter);
        b.key(KeyCode::Up);
        assert_eq!(b.app.input.text, "/cost");
        b.key(KeyCode::Up);
        assert_eq!(b.app.input.text, "fix the footer");
    }

    impl Bed {
        fn with(&mut self, c: KeyCode, m: KeyModifiers) {
            self.app.handle(Msg::Term(Term::Key(KeyEvent::new(c, m))));
            self.app.draw();
        }
        fn ctrl(&mut self, c: char) {
            self.with(KeyCode::Char(c), KeyModifiers::CONTROL);
        }
        fn paste(&mut self, s: &str) {
            self.app.handle(Msg::Term(Term::Paste(s.into())));
            self.app.draw();
        }
        /// Enter as a person presses it, a moment after the last letter.
        fn enter(&mut self) {
            std::thread::sleep(BY_HAND * 2);
            self.key(KeyCode::Enter);
        }
        fn runs(&mut self, line: &str) {
            self.write(line);
            self.enter();
            self.until(|a| a.v.busy.is_none());
        }
    }

    #[test]
    fn a_command_of_the_users_own() {
        let mut b = Bed::new("own", vec![Reply::text("I see it.")], Mode::Plan);
        b.write("!");
        assert!(b.see().contains("runs on your computer, without the sandbox"), "{}", b.see());
        b.write("echo \"  two  words\"; pwd; touch new; exit 3");
        b.enter();
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        let root = b.app.opening.root.display().to_string();
        assert!(s.contains("  !echo") && s.contains("    two  words") && s.contains("(exit code 3)"), "{s}");
        assert!(b.dir.join("app/new").exists() && b.app.asking.is_empty(), "no question, also in plan mode");
        assert!(b.fake.chats().is_empty(), "no model was asked");
        // The next message can refer to it.
        b.runs("what was that?");
        let chat = b.fake.chats()[0].to_string();
        assert!(
            chat.contains("two  words") && chat.contains("(exit code 3)") && chat.contains(&root),
            "{chat}"
        );
        assert!(chat.find("exit code 3").unwrap() < chat.find("what was that?").unwrap());
        // It comes back as a command with the up key and from the search.
        b.key(KeyCode::Up);
        b.key(KeyCode::Up);
        assert!(b.app.input.is_command() && b.app.input.text.starts_with("!echo"));
        b.key(KeyCode::Esc);
        b.ctrl('r');
        b.write("echo");
        b.key(KeyCode::Enter);
        assert!(b.app.input.is_command());
        b.key(KeyCode::Esc);
        b.runs("!true");
        assert!(b.see().contains("(no output)"));
        b.runs("!");
        assert!(b.see().contains("Write a command after it"));

        // The conversation from before shows it as it was, and is called by what was asked.
        let mut b = Bed::open(b.dir.clone(), Fake::new(vec![]), Mode::Auto, None, (70, 40));
        let saved = &b.app.ready.as_ref().unwrap().sessions;
        assert_eq!(saved.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["what was that?"]);
        b.write("/resume");
        b.key(KeyCode::Enter);
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none() && !a.screen.is_empty());
        let s = b.see();
        assert!(s.contains("  !echo") && s.contains("(exit code 3)") && !s.contains("The user ran"), "{s}");
        // But it is no message to go back to or to send again.
        assert_eq!(Session::points(&b.app.saved().unwrap().0, &b.app.saved().unwrap().1).len(), 1);
        assert!(b.app.input.sent().iter().all(|t| !t.starts_with('!')));
    }

    #[test]
    fn nothing_but_the_users_own_keys_runs_a_command() {
        let mut b = Bed::new("bang", vec![], Mode::Auto);
        let mark = b.dir.join("app/ran");
        // Pasted, and the user presses Enter: a message like any other.
        b.paste("!touch ran");
        assert!(b.see().contains("a message, because the ! was not typed here"), "{}", b.see());
        b.enter();
        b.until(|a| a.v.busy.is_none());
        assert_eq!(b.fake.chats().len(), 1);
        // The same message once more, with the up key.
        b.key(KeyCode::Up);
        b.enter();
        b.until(|a| a.v.busy.is_none());
        assert_eq!(b.fake.chats().len(), 2);
        // A terminal that does not mark a paste sends it as keys, all at once. The user sees it first.
        for c in "!touch ran\nx\n".chars() {
            let k = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            b.app.handle(Msg::Term(Term::Key(KeyEvent::new(k, KeyModifiers::NONE))));
        }
        assert_eq!((b.app.input.text.as_str(), b.app.v.busy.is_none()), ("!touch ran\nx\n", true));
        b.key(KeyCode::Esc);
        // Text on its way through the app, such as the first message, an offer or one that waited.
        b.app.submit("!touch ran".into());
        b.until(|a| a.v.busy.is_none());
        b.app.choose(Act::Say("!touch ran".into()));
        b.until(|a| a.v.busy.is_none());
        b.app.command("!touch", "ran");
        // An answer of the model, and a picker that puts text into the box.
        b.app.input.set("!touch ran");
        b.enter();
        b.until(|a| a.v.busy.is_none());
        assert_eq!(b.fake.chats().len(), 5);
        assert!(!mark.exists());
        // Pasted after a typed sign it is a command, because the user began it as one and sends it.
        b.write("!");
        b.paste("touch ran");
        b.enter();
        b.until(|a| a.v.busy.is_none());
        assert!(mark.exists());
    }

    #[test]
    fn the_model_does_not_see_secrets_of_a_command() {
        let dir = Bed::folder("own-secret");
        std::fs::write(dir.join("app/.env"), "API_KEY=abc123def456ghi789\n").unwrap();
        let mut b = Bed::open(dir, Fake::new(vec![]), Mode::Auto, None, (70, 30));
        let key = format!("sk-{}", "a1b2c3d4".repeat(4));
        b.runs(&format!("!cat .env; echo {key}; yes | head -c 300000; echo end"));
        b.runs("hello");
        let chat = b.fake.chats()[0].to_string();
        assert!(chat.contains("[hidden secret]") && chat.contains("end"), "{chat}");
        assert!(!chat.contains("abc123def456ghi789") && !chat.contains(&key));
        assert!(chat.matches("y\\n").count() < 20_000, "cut to the usual size");
        let (dir, id) = b.app.saved().unwrap();
        let saved = std::fs::read_to_string(dir.join(format!("sessions/{id}.jsonl"))).unwrap();
        assert!(!saved.contains("abc123def456ghi789") && !saved.contains(&key));
    }

    #[test]
    fn a_command_waits_and_can_be_stopped() {
        let answers = vec![Reply::Raw(400, "{}".into()), Reply::text("ok")];
        let mut b = Bed::new("own-stop", answers, Mode::Auto);
        b.runs("go");
        assert!(b.app.unfinished);
        b.write("!sleep 20");
        b.enter();
        b.until(|a| !a.v.running.is_empty());
        // The box keeps it, and nothing reaches the model.
        b.write("!touch ran");
        b.enter();
        assert!(b.see().contains("Wait for the current work"), "{}", b.see());
        assert!(b.app.input.is_command() && b.app.v.queued.is_empty() && !b.dir.join("app/ran").exists());
        b.key(KeyCode::Esc);
        b.until(|a| a.v.busy.is_none());
        b.enter();
        b.until(|a| a.v.busy.is_none());
        assert!(b.dir.join("app/ran").exists());
        // The work that failed before can still go on.
        assert!(b.app.unfinished);
        b.write("!echo first; sleep 20; echo last");
        b.enter();
        b.until(|a| a.v.running.first().is_some_and(|r| r.note.contains("first")));
        b.write("a thought");
        b.enter();
        let began = Instant::now();
        b.key(KeyCode::Esc);
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(began.elapsed() < Duration::from_secs(5) && s.contains("(stopped)"), "{s}");
        // What was sent meanwhile goes back to the box after a stop, and else it goes on its way.
        assert_eq!((b.app.input.text.as_str(), b.fake.chats().len()), ("a thought", 1));
        b.key(KeyCode::Esc);
        b.write("!sleep 0.5");
        b.enter();
        b.until(|a| !a.v.running.is_empty());
        b.write("and now?");
        b.enter();
        b.until(|a| a.v.busy.is_none());
        assert_eq!(b.fake.chats().len(), 2);
        assert!(b.fake.chats()[1].to_string().contains("and now?"));
    }

    #[test]
    fn a_question_mark_shows_the_keys() {
        let mut b = Bed::new("keys", vec![], Mode::Auto);
        b.write("?");
        assert!(b.see().contains("ctrl+g") && b.see().contains("enter for the commands"), "{}", b.see());
        // It is still a character, and a message can begin with it.
        b.write("? why");
        assert!(!b.see().contains("ctrl+g"), "{}", b.see());
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert!(b.fake.chats()[0].to_string().contains("?? why"));
        b.write("why?");
        assert!(!b.see().contains("ctrl+g"));
        b.key(KeyCode::Esc);
        b.write("?");
        b.key(KeyCode::Enter);
        assert_eq!((b.app.input.text.as_str(), b.fake.chats().len()), ("", 1));
        b.until(|a| a.screen.up == 0);
        assert!(b.see().contains("draw the screen again"), "{}", b.see());
        // Little room: the box stays in sight.
        let mut b = Bed::sized("keys-small", vec![], Mode::Auto, None, (40, 12));
        b.write("?");
        assert!(b.see().contains("  ?") && b.see().contains("enter for the commands"), "{}", b.see());
    }

    #[test]
    fn keys_about_the_terminal_work_whatever_is_open() {
        let mut b = Bed::new("redraw", vec![Reply::text("The answer.")], Mode::Auto);
        b.runs("hello");
        b.write("/login");
        b.key(KeyCode::Enter);
        for open in ["list", "form", "question", "box"] {
            let whole = b.see();
            b.term.process(b"\x1b[3;3Hgarbage\x1b[8;1Hmore");
            assert!(b.see().contains("garbage"));
            b.ctrl('l');
            assert_eq!(b.see(), whole, "{open}");
            assert_eq!(b.app.aside, None);
            b.ctrl('z');
            assert_eq!(b.app.aside.take(), Some(Aside::Shell), "{open}");
            match open {
                "list" => b.app.login("anthropic"),
                "form" => {
                    b.app.form = None;
                    let q = Question {
                        title: "Run it?".into(),
                        detail: String::new(),
                        reason: String::new(),
                        can_always: false,
                        from: None,
                    };
                    b.app.handle(Msg::Ask(q, mpsc::channel().0));
                }
                _ => b.app.asking.clear(),
            }
            b.app.draw();
        }
        assert!(b.see().contains("The answer."), "the conversation stays");
        // The page is given back and taken again, whole and in the new size.
        let whole = b.see();
        b.app.step_aside();
        assert!(sent(&mut b).contains("\x1b[?1049l"));
        b.app.step_back((70, 30));
        b.app.draw();
        let raw = sent(&mut b);
        assert!(raw.contains("\x1b[?1049h") && raw.contains("\x1b[?1004h") && b.see() == whole, "{raw:?}");
    }

    #[test]
    fn the_message_goes_to_the_editor_and_back() {
        let mut b = Bed::new("editor", vec![], Mode::Auto);
        b.write("draft");
        b.ctrl('g');
        assert_eq!(b.app.aside.take(), Some(Aside::Editor("draft".into())));
        b.app.written(Err("it failed".into()));
        b.app.draw();
        assert!(b.see().contains("it failed") && b.app.input.text == "draft");
        // It waits in the box. What a file says is never a command.
        b.app.written(Ok("!touch ran\nmore".into()));
        assert!(b.app.v.busy.is_none() && !b.app.input.is_command());
        b.ctrl('_');
        assert_eq!(b.app.input.text, "draft");
        // In a list or a form the key means nothing.
        b.key(KeyCode::Esc);
        b.write("/login");
        b.key(KeyCode::Enter);
        b.ctrl('g');
        b.app.login("anthropic");
        b.ctrl('g');
        assert!(b.app.aside.is_none() && b.app.form.as_ref().unwrap().input.text.is_empty());
    }

    #[test]
    fn keys_of_the_text_box() {
        let mut b = Bed::new("box", vec![], Mode::Auto);
        b.write("one two three");
        b.key(KeyCode::Esc);
        assert_eq!(b.app.input.text, "");
        // An accident. Terminals send this key as Ctrl+7.
        b.ctrl('7');
        assert_eq!(b.app.input.text, "one two three");
        b.with(KeyCode::Char('_'), KeyModifiers::ALT);
        assert_eq!(b.app.input.text, "");
        for c in ['_', '-'] {
            b.ctrl(c);
        }
        assert_eq!(b.app.input.text, "one two ", "the first brought all of it back");
        b.with(KeyCode::Char('_'), KeyModifiers::ALT);
        b.ctrl('h');
        assert_eq!(b.app.input.text, "one two thre");
        b.ctrl('a');
        b.with(KeyCode::Char('d'), KeyModifiers::ALT);
        assert_eq!(b.app.input.text, " two thre");
        for m in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            b.with(KeyCode::Delete, m);
        }
        assert_eq!(b.app.input.text, "");
        b.ctrl('y');
        b.ctrl('u');
        b.ctrl('y');
        b.ctrl('y');
        assert_eq!(b.app.input.text, " thre thre");
        // A key that was typed into a form is not within reach anywhere else.
        b.ctrl('u');
        b.app.login("anthropic");
        b.write("secret");
        b.ctrl('u');
        b.ctrl('y');
        assert_eq!(b.app.form.as_ref().unwrap().input.text, "secret");
        b.key(KeyCode::Esc);
        b.ctrl('y');
        assert_eq!(b.app.input.text, " thre thre");
        b.ctrl('_');
        b.ctrl('_');
        assert!(!b.app.input.text.contains("secret"));
    }

    #[test]
    fn copies_the_last_answer() {
        let copied = |b: &mut Bed| {
            b.write("/copy");
            b.key(KeyCode::Enter);
            sent(b).split_once("\x1b]52;c;").map(|x| x.1.split('\x07').next().unwrap().to_string())
        };
        let code = |t: &str| Some(touchdown_models::media::base64(t.as_bytes()));
        let edit = json!({"path": "a.txt", "old": "x", "new": "y"});
        let answers = vec![
            Reply::Calls("Let me see.".into(), vec![("edit_file".into(), edit)]),
            Reply::text("**All** `done`:\n\n\tmake\x1b[2J\n"),
        ];
        let mut b = Bed::new("copy", answers, Mode::Auto);
        assert_eq!(copied(&mut b), None);
        assert!(b.see().contains("no answer to copy yet"), "{}", b.see());
        b.runs("go");
        assert_eq!(copied(&mut b), code("**All** `done`:\n\n\tmake[2J"), "as it was written");
        assert!(b.see().contains("copied"), "{}", b.see());
        // Also after opening the conversation again, and not into a new one.
        let mut b = Bed::open(b.dir.clone(), Fake::new(vec![]), Mode::Auto, None, (70, 30));
        b.write("/resume");
        b.key(KeyCode::Enter);
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none() && !a.screen.is_empty());
        assert_eq!(copied(&mut b), code("**All** `done`:\n\n\tmake[2J"));
        b.runs("/clear");
        assert_eq!(copied(&mut b), None);
    }

    #[test]
    fn a_picture_from_the_clipboard_goes_with_the_message() {
        use crate::clipboard::tests::desk;
        let ctrl_v = |b: &mut Bed| {
            b.app.handle(Msg::Term(Term::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL))));
            b.app.draw();
        };
        let mut b = Bed::new("paste", vec![], Mode::Auto);
        let png = b.dir.join("shot.png");
        std::fs::write(&png, crate::picture::tests::sample(40, 20)).unwrap();
        let here = |b: &Bed, script: &str| desk(&b.dir, "mac", &[("osascript", script)]);
        let shot = format!("echo picture; cat '{}'", png.display());

        // The usual model of these tests cannot see.
        b.app.desk = here(&b, &shot);
        b.write("why");
        ctrl_v(&mut b);
        b.until(|a| a.pasting.is_none());
        assert!(
            b.see().contains("t/balanced cannot see pictures. Choose another with /model."),
            "{}",
            b.see()
        );
        assert_eq!(b.app.input.text, "why");
        b.key(KeyCode::Esc);
        b.write("/model t/fast");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none() && a.v.status.choice == "t/fast");

        for (script, words) in [
            ("echo none", "There is no picture on the clipboard"),
            ("echo picture; echo junk", "cannot be read as a picture"),
        ] {
            b.app.desk = here(&b, script);
            ctrl_v(&mut b);
            b.until(|a| a.pasting.is_none());
            assert!(b.see().contains(words), "{}", b.see());
            assert!(b.app.input.text.is_empty());
        }

        // While it is being read, Enter waits and Esc gives up.
        b.app.desk = here(&b, "sleep 30");
        b.write("why");
        ctrl_v(&mut b);
        b.key(KeyCode::Enter);
        assert!(b.see().contains("reading the clipboard") && b.app.v.busy.is_none(), "{}", b.see());
        b.key(KeyCode::Esc);
        assert!(b.app.pasting.is_none() && b.app.input.text == "why");

        b.app.desk = here(&b, &shot);
        ctrl_v(&mut b);
        b.until(|a| a.pasting.is_none());
        b.write("is this blue?");
        assert!(b.see().contains("why @screenshot-") && b.see().contains("is this blue?"), "{}", b.see());
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let chats = b.fake.chats();
        assert_eq!(chats.len(), 1);
        assert!(chats[0].to_string().contains("data:image/png;base64,"), "{}", chats[0]);
        // Pasted text is still just text.
        b.app.handle(Msg::Term(Term::Paste("two\r\nlines".into())));
        assert_eq!(b.app.input.text, "two\nlines");
    }

    /// Everything that was sent to the terminal since the last call, to look for codes in it.
    fn sent(b: &mut Bed) -> String {
        let raw = String::from_utf8_lossy(&b.out.0.lock().unwrap()).into_owned();
        b.see();
        raw
    }

    #[test]
    fn a_user_who_looks_elsewhere_is_called_once() {
        let mut b = Bed::new("call", vec![], Mode::Auto);
        let bed = |a: &mut App<Shared>, vars: &'static [(&str, &str)]| {
            a.terminal =
                Terminal::from(|k| vars.iter().find(|v| v.0 == k).map_or(String::new(), |v| v.1.into()));
        };
        let ago = |s| Instant::now() - Duration::from_secs(s);
        let ask = |b: &mut Bed| {
            let q = Question {
                title: "Run \x1b]9;evil\x07 sk-secret?".into(),
                detail: String::new(),
                reason: String::new(),
                can_always: false,
                from: None,
            };
            b.app.handle(Msg::Ask(q, mpsc::channel().0));
        };
        assert!(sent(&mut b).contains("\x1b[?1004h"), "asks for focus reports");
        bed(&mut b.app, &[("TERM", "xterm-kitty")]);
        let done = "\x1b]99;i=touchdown;Touchdown in app: done\x1b\\";
        let question = "\x1b]99;i=touchdown;Touchdown in app: needs your answer\x1b\\";
        // In front of the window: nothing, however long it takes.
        b.app.handle(Msg::Term(Term::FocusGained));
        (b.app.v.busy, b.app.active) = (Some(ago(100)), ago(100));
        b.app.handle(Msg::Done(Ok(Outcome::Finished), vec![]));
        assert!(!sent(&mut b).contains("\x1b]99"));
        // In front, but nobody has touched it for minutes.
        (b.app.v.busy, b.app.active) = (Some(ago(200)), ago(200));
        b.app.handle(Msg::Done(Ok(Outcome::Finished), vec![]));
        assert!(sent(&mut b).contains(done));
        // Somewhere else: at once, and several questions call once. Nothing of them is shown.
        b.app.handle(Msg::Term(Term::FocusGained));
        b.app.handle(Msg::Term(Term::FocusLost));
        b.app.v.busy = Some(ago(1));
        ask(&mut b);
        ask(&mut b);
        let s = sent(&mut b);
        assert_eq!((s.matches(question).count(), s.matches("\x1b]").count()), (1, 1), "{s:?}");
        assert!(!s.contains('\x07') && !s.contains("sk-secret"));
        b.app.asking.clear();
        b.app.handle(Msg::Done(Ok(Outcome::Finished), vec![]));
        assert!(!sent(&mut b).contains("\x1b]"), "they have not come back yet");
        // Back again and gone again.
        b.app.handle(Msg::Term(Term::FocusGained));
        b.app.handle(Msg::Term(Term::FocusLost));
        b.app.v.busy = Some(ago(1));
        b.app.handle(Msg::Done(Err("the key sk-secret is wrong".into()), vec![]));
        assert!(sent(&mut b).contains("Touchdown in app: stopped by an error\x1b\\"));
        // Turned off, nothing at all.
        b.app.handle(Msg::Term(Term::FocusGained));
        b.app.handle(Msg::Term(Term::FocusLost));
        b.app.router.config.write().unwrap().notify = false;
        ask(&mut b);
        assert!(!sent(&mut b).contains("\x1b]"));
        b.app.leave();
        assert!(sent(&mut b).contains("\x1b[?1004l"));
    }

    /// The states that the terminal was told since the last call.
    fn states(b: &mut Bed) -> Vec<String> {
        b.app.draw();
        let raw = sent(b);
        raw.split("\x1b]7501;")
            .skip(1)
            .map(|s| format!("\x1b]7501;{}\x1b\\", s.split('\x1b').next().unwrap()))
            .collect()
    }

    fn codes(all: &[State]) -> Vec<String> {
        all.iter().map(|s| s.code()).collect()
    }

    #[test]
    fn the_terminal_knows_what_goes_on() {
        let slow = json!({"command": "sleep 20"});
        let answers =
            vec![Reply::text("sk-secret"), Reply::Calls(String::new(), vec![("run_command".into(), slow)])];
        let mut b = Bed::new("state", answers, Mode::Auto);
        assert!(states(&mut b).is_empty(), "off, as for a pipe");
        b.app.sign = Sign::new(true);
        assert_eq!(states(&mut b), codes(&[State::Idle]));
        assert!(states(&mut b).is_empty(), "the same is not said again");
        // A whole turn. Nothing of the task or the answer is in it.
        b.write("my task");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(states(&mut b), codes(&[State::Working, State::Finished]));
        // The user stops the next one, which is no failure.
        b.write("again");
        b.key(KeyCode::Enter);
        b.until(|a| !a.v.running.is_empty());
        b.key(KeyCode::Esc);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(states(&mut b), codes(&[State::Working, State::Idle]));
        // Each end has its own state.
        b.app.cancel.reset();
        for (r, state) in [
            (Ok(Outcome::Passed), State::Passed),
            (Ok(Outcome::Builds), State::Builds),
            (Ok(Outcome::Failing), State::Failing),
            (Ok(Outcome::Stopped), State::Broken),
            (Ok(Outcome::Finished), State::Finished),
            (Err("the key sk-secret is wrong".into()), State::Broken),
        ] {
            b.app.handle(Msg::Done(r, vec![]));
            assert_eq!(states(&mut b), codes(&[state]));
        }
        // The user's own run of the tests.
        b.app.handle(Msg::Tested(true, vec![]));
        assert_eq!(states(&mut b), codes(&[State::Passed]));
        // A question, and the work goes on after the answer.
        b.app.v.busy = Some(Instant::now());
        let q = Question {
            title: "Run sk-secret?".into(),
            detail: String::new(),
            reason: String::new(),
            can_always: false,
            from: None,
        };
        b.app.handle(Msg::Ask(q, mpsc::channel().0));
        assert_eq!(states(&mut b), codes(&[State::Asking]));
        b.app.asking[0].since = Instant::now() - Duration::from_secs(5);
        b.key(KeyCode::Char('y'));
        assert_eq!(states(&mut b), codes(&[State::Working]));
        // Closed: it is taken back once.
        b.app.leave();
        let s = sent(&mut b);
        assert!(s.ends_with("\x1b]7501;state=clear\x1b\\") && s.matches("]7501").count() == 1, "{s:?}");
    }

    #[test]
    fn a_failed_start_stays_in_the_terminal_and_notify_turns_it_off() {
        let mut b = Bed::new("state-end", vec![], Mode::Auto);
        b.app.sign = Sign::new(true);
        b.app.router.config.write().unwrap().notify = false;
        assert!(states(&mut b).is_empty());
        b.app.router.config.write().unwrap().notify = true;
        assert_eq!(states(&mut b), codes(&[State::Idle]));
        b.app.handle(Msg::Failed("no".into()));
        b.app.leave();
        let s = sent(&mut b);
        assert!(s.ends_with(&State::Broken.code()) && !s.contains("state=clear"), "{s:?}");
    }

    #[test]
    fn without_a_model_the_terminal_shows_that_a_provider_is_needed() {
        let dir = Bed::folder("state-login");
        let nobody = touchdown_models::Provider { key: None, ..Fake::new(vec![]).provider() };
        let router = Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), nobody));
        let mut app =
            App::new(Shared::default(), (70, 30), router, Options::new(dir.join("app")), mpsc::channel().0);
        assert!(app.state() == State::Idle && !app.router.has_model());
        app.pick_provider();
        assert_eq!(app.state(), State::Login);
        app.picker = None;
        assert_eq!(app.state(), State::Idle);
    }

    #[test]
    fn a_terminal_that_says_nothing_about_focus_gets_the_bell_as_before() {
        let mut b = Bed::new("bell", vec![], Mode::Auto);
        let ago = |s| Instant::now() - Duration::from_secs(s);
        for (work, idle, bell) in [(31, 31, true), (20, 20, false), (31, 1, false)] {
            (b.app.v.busy, b.app.active, b.app.called) = (Some(ago(work)), ago(idle), false);
            sent(&mut b);
            b.app.handle(Msg::Done(Ok(Outcome::Finished), vec![]));
            assert_eq!(sent(&mut b).contains('\x07'), bell, "{work} {idle}");
        }
    }

    #[test]
    fn the_start_screen_fits_every_size() {
        let mut b = Bed::new("open", vec![], Mode::Auto);
        b.until(|a| !a.v.ideas.is_empty());
        let s = b.see();
        for part in [logo::LOGO[1], "What is the goal?", "Summarise these files", "enter", "Type a goal"] {
            assert!(s.contains(part), "missing {part:?} in\n{s}");
        }
        for (cols, rows, art) in
            [(120, 40, true), (40, 14, true), (39, 40, false), (80, 13, false), (20, 6, false)]
        {
            b.app.screen = Screen::new(Shared::default(), (cols, rows));
            let o = |short| Opening {
                place: "/a/very/long/path/".repeat(9),
                branch: Some("main".into()),
                root: b.dir.to_path_buf(),
                short,
            };
            assert!(b.app.opening(&o(true)).is_empty());
            let lines = b.app.opening(&o(false));
            assert_eq!(lines[1].contains(logo::LOGO[1]), art);
            assert!(lines[2].contains("on main") && lines.len() <= 8);
            assert!(lines.iter().all(|l| width(l) < cols as usize), "{cols}: {lines:#?}");
        }
        // Typing hides what is on offer; choosing sends it.
        b.app.screen = Screen::new(b.out.clone(), (70, 30));
        b.write("x");
        assert!(!b.see().contains("Summarise"));
        b.key(KeyCode::Backspace);
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert!(b.see().contains("Summarise the documents"), "{}", b.see());
    }

    /// The first request starts two helpers, `left` and `right`. They wait until the test lets them go on.
    fn crew_bed(name: &str, size: (u16, u16)) -> (Bed, Arc<std::sync::atomic::AtomicBool>) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = Bed::folder(name);
        std::fs::write(dir.join("app/b.txt"), "x\n").unwrap();
        git::run(&dir.join("app"), &["init", "-q"]).unwrap();
        let go = Arc::new(AtomicBool::new(false));
        let (wait, mut started) = (go.clone(), false);
        let fake = Fake::with(move |req| {
            let m = req["messages"].as_array().unwrap();
            let text = req["messages"].to_string();
            let tool = m.last().unwrap()["role"] == "tool";
            for (name, file) in [("left", "a.txt"), ("right", "b.txt")] {
                if text.contains(&format!("{name} job\\n\\n(You are one of 2")) {
                    if name == "right" && !wait.load(Ordering::SeqCst) {
                        // Reads again and again, one short step after the other.
                        std::thread::sleep(Duration::from_millis(30));
                        return Reply::call("list_files", json!({}));
                    }
                    if tool || text.contains("shorter") {
                        return Reply::text(&format!("The {name} part is ready."));
                    }
                    return Reply::call("edit_file", json!({"path": file, "old": "x", "new": name}));
                }
            }
            let job = |n: &str| json!({"name": n, "task": format!("{n} job")});
            match std::mem::replace(&mut started, true) {
                false => Reply::call("start_agents", json!({"agents": [job("left"), job("right")]})),
                true => Reply::text("Both parts are in."),
            }
        });
        (Bed::open(dir, fake, Mode::Auto, None, size), go)
    }

    #[test]
    fn helpers_work_in_tabs() {
        let (mut b, go) = crew_bed("crew", (120, 40));
        b.write("do both with agents");
        b.key(KeyCode::Enter);
        b.until(|a| a.finished() == 1);
        let s = b.see();
        for part in ["Main ", "1 left", "2 right", "switches", "1 of 2 finished", "a.txt", "Tell all agents"]
        {
            assert!(s.contains(part), "missing {part:?} in\n{s}");
        }
        // Its own tab shows what it was told and what it did.
        b.key(KeyCode::Right);
        let s = b.see();
        assert!(
            s.contains("left job") && s.contains("edit   a.txt") && s.contains("The left part is ready."),
            "{s}"
        );
        assert!(!s.contains("do both"), "{s}");
        // A click opens the other one, and typing reaches only it.
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: b.app.tabs[2].0 as u16 + 1,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        b.app.handle(Msg::Term(Term::Mouse(click)));
        assert_eq!(b.app.now, 2);
        b.write("make it shorter");
        b.key(KeyCode::Enter);
        go.store(true, std::sync::atomic::Ordering::SeqCst);
        b.until(|a| a.view(0).busy.is_none());
        let s = b.see();
        assert!(
            s.contains("right job") && s.contains("make it shorter") && s.contains("This agent is done"),
            "{s}"
        );
        b.key(KeyCode::Esc);
        let s = b.see();
        assert!(
            s.contains("Both parts are in.") && s.contains("2 of 2 finished") && !s.contains("right job"),
            "{s}"
        );
        assert_eq!(std::fs::read_to_string(b.dir.join("app/a.txt")).unwrap(), "left\n");
        // What the helpers did is part of the conversation's changes.
        b.write("/diff");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("+ left"), "{}", b.see());
        // The next task puts the tabs away.
        b.write("thanks");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert!(b.app.crew.is_empty() && !b.see().contains("switches"));
    }

    #[test]
    fn one_helper_can_be_stopped_alone_in_a_small_window() {
        let (mut b, _go) = crew_bed("crewstop", (44, 14));
        b.write("do both");
        b.key(KeyCode::Enter);
        b.until(|a| a.finished() == 1);
        assert!(b.see().contains("1 of 2"), "{}", b.see());
        b.key(KeyCode::Left);
        assert_eq!(b.app.now, 2);
        b.key(KeyCode::Esc);
        b.until(|a| a.view(0).busy.is_none());
        assert!(matches!(&b.app.crew[1].end, Some((false, w, _)) if w.contains("stopped")));
        assert_eq!(
            std::fs::read_to_string(b.dir.join("app/a.txt")).unwrap(),
            "left\n",
            "the other one counts"
        );
        for size in [(20, 6), (30, 10), (200, 60)] {
            b.app.handle(Msg::Term(Term::Resize(size.0, size.1)));
            (0..3).for_each(|i| {
                b.app.go(i);
                b.app.draw();
            });
        }
    }

    #[test]
    fn a_helper_that_has_not_started_can_be_stopped() {
        let mut b = Bed::new("early", vec![], Mode::Auto);
        let who = |name: &str| touchdown_core::ui::Member {
            name: name.into(),
            task: name.into(),
            root: b.dir.to_path_buf(),
            inbox: Default::default(),
            cancel: Cancel::default(),
        };
        let (one, two, three) = (who("one"), who("two"), who("three"));
        let stopped = (one.cancel.clone(), two.cancel.clone());
        let third = three.cancel.clone();
        b.app.handle(Msg::Agent(Event::Crew(vec![one, two, three])));
        b.app.handle(Msg::Agent(Event::MemberEnd(0, true, "finished".into())));
        // Nothing was heard of the other two yet.
        b.key(KeyCode::Left);
        b.app.handle(Msg::Term(Term::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))));
        assert!(b.app.now == 3 && third.is_stopped() && b.app.leaving.is_none());
        b.key(KeyCode::Left);
        assert_eq!((b.app.now, b.app.v.busy), (2, None));
        b.key(KeyCode::Esc);
        assert!(stopped.1.is_stopped() && !stopped.0.is_stopped());
        assert_eq!(b.app.now, 2);
        // One that ended has nothing to stop, so Esc leaves it.
        b.key(KeyCode::Left);
        b.key(KeyCode::Esc);
        assert!(b.app.now == 0 && !stopped.0.is_stopped());
    }

    /// Every line must fit: the terminal does not wrap, so what is too long is lost or lands elsewhere.
    fn fits_every_window(b: &mut Bed, what: &str) {
        for cols in (1..60).chain([79, 80, 81, 100, 101, 110, 200]) {
            for rows in [1, 2, 3, 4, 5, 7, 9, 11, 12, 15, 16, 24, 60] {
                b.app.handle(Msg::Term(Term::Resize(cols, rows)));
                b.app.draw();
                b.app.screen.scroll(3);
                b.app.draw();
                let (wide, tall) = (cols.max(20) as usize, rows.max(3) as usize);
                let frame = b.app.screen.shown();
                assert_eq!(frame.len(), tall, "{what} at {cols}x{rows}");
                for l in frame {
                    assert!(width(l) <= wide, "{what} at {cols}x{rows}: {} columns in {l:?}", width(l));
                }
            }
        }
        b.app.handle(Msg::Term(Term::Resize(70, 30)));
        b.app.draw();
        b.see();
    }

    #[test]
    fn everything_fits_in_narrow_windows() {
        let odd = "日本語のテキストがとても長い文章です。 👩‍👩‍👧 e\u{301}\u{301} \u{200b} ".repeat(8);
        let path = "a-very-long-folder-name/and-another-one/".repeat(4) + "x.txt";
        let mut b = Bed::new(
            "narrow",
            vec![
                Reply::Calls(
                    format!("{odd}\n```\n{}\n```\n- **{odd}**", "x".repeat(300)),
                    vec![("write_file".into(), json!({"path": path, "content": odd}))],
                ),
                Reply::text(&odd),
            ],
            Mode::Ask,
        );
        fits_every_window(&mut b, "start");
        b.write("/");
        fits_every_window(&mut b, "commands");
        b.key(KeyCode::Esc);
        b.app.input = Input::default();
        b.write(&odd);
        fits_every_window(&mut b, "typing");
        b.key(KeyCode::Enter);
        b.until(|a| !a.asking.is_empty());
        fits_every_window(&mut b, "a question");
        b.app.asking[0].since = Instant::now() - Duration::from_secs(5);
        b.key(KeyCode::Char('y'));
        b.until(|a| a.v.busy.is_none());
        fits_every_window(&mut b, "a conversation");
        b.app.pick_provider();
        fits_every_window(&mut b, "a list");
    }

    #[test]
    fn a_skill_can_be_used_the_moment_it_is_added() {
        let dir = Bed::folder("skill");
        for (name, about) in [("pdf", "Fill in forms"), ("tea", "Make tea")] {
            let to = dir.join("shop/skills").join(name);
            std::fs::create_dir_all(&to).unwrap();
            let text = format!("---\nname: {name}\ndescription: {about}\n---\nDo {name} with $ARGUMENTS");
            std::fs::write(to.join("SKILL.md"), text).unwrap();
        }
        let answers = vec![
            Reply::call("skill", serde_json::json!({"name": "tea", "arguments": "milk"})),
            Reply::text("Tea is ready."),
        ];
        let mut b = Bed::open(dir.clone(), Fake::new(answers), Mode::Auto, None, (90, 30));
        b.write("/skills");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("No skills yet"));

        b.write(&format!("/skills add {}", dir.join("shop").display()));
        b.key(KeyCode::Enter);
        b.until(|a| a.picker.is_some());
        // Where the lines break depends on the length of the folder's path.
        let s = b.see().split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            s.contains("All 2") && s.contains("1 file · Make tea") && s.contains("only what you trust"),
            "{s}"
        );
        b.write("tea");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("Added /tea"));

        // The same session, the same agent.
        b.write("/te");
        assert!(b.see().contains("Make tea"));
        b.write("a milk");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let chats = b.fake.chats();
        assert!(
            chats[0].to_string().contains("- tea: Make tea")
                && !chats[0].to_string().contains("Fill in forms")
        );
        assert!(chats[1].to_string().contains("Do tea with milk"));

        b.write("/skills remove tea");
        b.key(KeyCode::Enter);
        b.write("/skills");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("Removed tea") && b.see().contains("No skills yet"));
    }

    #[test]
    fn asking_about_the_spending_limit_does_not_freeze_the_window() {
        let mut b = Bed::sized("limit", vec![Reply::text("Hello.")], Mode::Auto, None, (110, 30));
        b.app.router.config.write().unwrap().spend_limit_usd = 0.5;
        b.app.router.charge(1.0);
        b.app.v.playing = true;
        b.write("hi");
        b.key(KeyCode::Enter);
        let end = Instant::now() + Duration::from_secs(10);
        while b.app.asking.is_empty() {
            assert!(Instant::now() < end);
            if let Ok(m) = b.rx.recv_timeout(Duration::from_millis(50)) {
                b.app.handle(m);
            }
        }
        // The question must not hold on to the settings, because drawing needs them.
        assert!(b.app.router.config.try_read().is_ok());
        b.app.draw();
        assert!(b.see().contains("Continue?"));
        b.app.asking[0].since = Instant::now() - Duration::from_secs(1);
        b.key(KeyCode::Char('y'));
        b.until(|a| a.v.busy.is_none());
        assert!(b.see().contains("Hello."));
    }

    #[test]
    fn a_step_never_hides_what_it_is_about() {
        let l = step("create", "image fox.png", &"/long/path".repeat(20), 60);
        assert!(l.contains("image fox.png") && width(&l) <= 60, "{l}");
    }

    #[test]
    fn the_ball_reaches_the_line_when_the_tests_pass() {
        let edit =
            |old: &str, new: &str| Reply::call("edit_file", json!({"path": "a.py", "old": old, "new": new}));
        let answers =
            vec![edit("x", "bad"), Reply::text("Tried."), edit("bad", "good"), Reply::text("Fixed.")];
        let check = "if grep -q good a.py; then echo '2 passed in 0.1s'; else echo 'FAILED t.py::test_a - no'; echo '1 failed, 1 passed in 0.1s'; exit 1; fi";
        let mut b = Bed::sized("ball", answers, Mode::Auto, Some(check), (110, 40));
        std::fs::write(b.dir.join("app/a.py"), "x\n").unwrap();
        assert_eq!(b.app.screen.side, 0);
        b.write("fix it");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.goal.open() == 1);
        let s = b.see();
        assert!(s.contains("0 of 1 fixed") && s.contains("✗ a") && s.contains("changed"), "{s}");
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        for part in
            ["Touchdown. 2 tests pass.", "1 of 1 fixed", "✓ a", "Show all changes", "ctrl+p hides", "━┃"]
        {
            assert!(s.contains(part), "missing {part:?} in\n{s}");
        }
        // Nothing is chosen until the user asks, so Enter cannot start something by accident.
        b.key(KeyCode::Enter);
        assert!(b.app.v.busy.is_none());
        // A click on a file shows its whole change against the start.
        let row = b.app.spots[0].0 as u16;
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 90,
            row,
            modifiers: KeyModifiers::NONE,
        };
        b.app.handle(Msg::Term(Term::Mouse(click)));
        b.app.draw();
        let s = b.see();
        assert!(s.contains("diff   a.py") && s.contains("- x") && s.contains("+ good"), "{s}");
        // Hidden, it becomes one line; the choice is kept for the next start.
        let hide = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        b.app.handle(Msg::Term(Term::Key(hide)));
        b.app.draw();
        assert!(!b.see().contains("ctrl+p") && b.see().contains("1 file"), "{}", b.see());
        assert!(!Config::load(b.app.router.home()).unwrap().panel);
        b.write("/undo");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert!(b.app.v.files.0.is_empty(), "{}", b.see());
    }

    #[test]
    fn a_picture_comes_out_of_the_dots_and_follows_the_window() {
        let mut b = Bed::new("art", vec![], Mode::Auto);
        let event = |b: &mut Bed, e| b.app.handle(Msg::Agent(e));
        event(
            &mut b,
            Event::ToolStart {
                id: 7,
                title: "Create image cat.png".into(),
                name: "create_media".into(),
                path: None,
            },
        );
        let (what, prompt, label) = ("Generating image", "a cat".into(), "1024 × 1024".into());
        event(&mut b, Event::Making { id: 7, what, prompt, shape: 1.0, label });
        b.app.draw();
        let s = b.see();
        for part in ["●", "Generating image · 0s  1024 × 1024", "“a cat”"] {
            assert!(s.contains(part), "missing {part:?} in\n{s}");
        }
        assert!(b.app.pace() < Duration::from_millis(100));
        let mut png = std::io::Cursor::new(vec![]);
        let red = image::RgbaImage::from_pixel(64, 64, image::Rgba([220, 30, 30, 255]));
        red.write_to(&mut png, image::ImageFormat::Png).unwrap();
        b.app.handle(Msg::Picture(None, 7, Picture::read(png.get_ref()).unwrap()));
        let end = Event::ToolEnd {
            id: 7,
            title: "Create image cat.png".into(),
            ok: true,
            summary: "cat.png, $0.003".into(),
            diff: vec![],
            output: String::new(),
            change: None,
        };
        event(&mut b, end);
        b.until(|a| a.v.revealing.is_none());
        let s = b.see();
        assert!(s.contains("  create image cat.png") && s.contains("cat.png, $0.003"), "{s}");
        assert_eq!(s.matches('▀').count(), 28 * 14, "{s}");
        b.app.handle(Msg::Term(Term::Resize(40, 16)));
        b.term.screen_mut().set_size(size(16), size(40));
        b.app.draw();
        assert_eq!(b.see().matches('▀').count(), 16 * 8);
        b.app.leave();
        assert!(!b.see().contains('▀'));
    }

    #[test]
    fn questions_do_not_eat_what_is_being_typed() {
        let edit = Reply::call("edit_file", json!({"path": "a.txt", "old": "x", "new": "y"}));
        let mut b = Bed::new("ask", vec![edit, Reply::text("ok")], Mode::Ask);
        b.write("go");
        b.key(KeyCode::Enter);
        b.until(|a| !a.asking.is_empty());
        b.write("yay");
        assert_eq!(b.app.asking.len(), 1);
        assert_eq!(b.app.input.text, "yay");
        assert!(b.see().contains("  Edit a.txt?"));
        b.app.asking[0].since = Instant::now() - Duration::from_secs(5);
        b.write("nuse z");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(std::fs::read_to_string(b.dir.join("app/a.txt")).unwrap(), "x\n");
        assert!(b.see().contains("The user said no: use z"));
    }

    #[test]
    fn picks_a_model_and_types_fast() {
        let mut b = Bed::new("pick", vec![], Mode::Auto);
        b.write("/model");
        b.key(KeyCode::Enter);
        b.write("t/be");
        // The model itself comes before the preset that uses it.
        let s = b.see();
        assert!(s.contains("▌t/best"), "{s}");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert!(b.see().contains("Using best."), "{}", b.see());
        // Media models are in the same list; choosing one leaves the coding model alone.
        let id = b.app.router.catalog().unwrap().of(Kind::Image).next().unwrap().id.clone();
        b.write("/model");
        b.key(KeyCode::Enter);
        b.write(&id);
        assert!(b.see().contains("1 of 1"), "{}", b.see());
        b.key(KeyCode::Enter);
        assert!(b.see().contains(&format!("Using {id} to make images")), "{}", b.see());
        assert!(b.app.v.status.model.contains("best"));
        assert_eq!(Config::load(b.app.router.home()).unwrap().presets.image, id);
        // Many characters into a full box, with drawing after each one.
        let t = Instant::now();
        for _ in 0..500 {
            b.key(KeyCode::Char('w'));
        }
        let each = t.elapsed() / 500;
        assert!(each < Duration::from_millis(5), "{each:?} per key");
        b.app.handle(Msg::Term(Term::Resize(40, 20)));
        b.app.draw();
    }

    #[test]
    fn a_new_user_starts_in_the_app_and_loses_nothing() {
        let dir = Bed::folder("new");
        let fake = Fake::new(vec![Reply::text("all fixed")]);
        let nobody = touchdown_models::Provider { key: None, ..fake.provider() };
        let router = Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), nobody));
        assert!(!router.has_model());
        let (tx, rx) = mpsc::channel();
        let out = Shared::default();
        let mut app = App::new(out.clone(), (80, 34), router, Options::new(dir.join("app")), tx);
        app.start(None);
        let mut b = Bed { app, rx, out, term: vt100::Parser::new(size(34), size(80), 500), dir, fake };
        b.until(|a| a.ready.is_some());
        let s = b.see();
        assert!(s.contains("What is the goal?") && s.contains("models on this computer are free"), "{s}");
        assert!(s.contains("ChatGPT") && !s.contains("web search"), "{s}");
        // Looking around first is fine. The goal waits, and Esc gives it back.
        b.key(KeyCode::Esc);
        assert!(b.see().contains("/login to connect a model"), "{}", b.see());
        for _ in 0..2 {
            b.write(if b.app.input.text.is_empty() { "fix the footer" } else { "" });
            b.key(KeyCode::Enter);
            assert!(b.app.picker.is_some() && b.app.v.busy.is_none(), "{}", b.see());
            b.key(KeyCode::Esc);
            assert_eq!(b.app.input.text, "fix the footer");
        }
        b.key(KeyCode::Enter);
        b.write("other");
        b.key(KeyCode::Enter);
        let url = b.fake.url.clone();
        b.write(&url);
        b.key(KeyCode::Enter);
        b.write("mine");
        b.key(KeyCode::Enter);
        b.until(|a| a.picker.is_some());
        assert!(b.fake.chats().is_empty());
        b.write("best");
        b.key(KeyCode::Enter);
        // Connected: the goal starts by itself, once, and the choice is kept for the next session.
        b.until(|a| a.v.busy.is_none() && a.kept.is_none() && a.v.status.context_used > 0);
        let s = b.see();
        assert!(s.contains("fix the footer") && s.contains("all fixed"), "{s}");
        assert_eq!(b.fake.chats().len(), 1);
        assert_eq!(Config::load(&Home(b.dir.join("home"))).unwrap().model, "mine:t/best");
    }

    /// A model server that wants a key at `/v1`, and has no models anywhere else.
    fn locked() -> String {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut asked = [0; 4096];
                let n = s.read(&mut asked).unwrap_or(0);
                let asked = String::from_utf8_lossy(&asked[..n]).to_lowercase();
                let (code, body) = match asked.starts_with("get /v1/") {
                    true if asked.contains("bearer sesame") => (200, r#"{"data":[{"id":"mine-1"}]}"#),
                    true => (401, r#"{"error":{"message":"no"}}"#),
                    false => (200, r#"{"data":[]}"#),
                };
                let n = body.len();
                let _ =
                    write!(s, "HTTP/1.1 {code} X\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n{body}");
            }
        });
        url
    }

    #[test]
    fn an_own_server_may_want_a_key_and_a_wrong_address_can_be_corrected() {
        let mut b = Bed::new("locked", vec![], Mode::Auto);
        let enter = |b: &mut Bed, s: &str| {
            b.write(s);
            b.key(KeyCode::Enter);
            b.until(|a| a.v.busy.is_none());
            b.see()
        };
        enter(&mut b, "/login other");
        let url = locked();
        enter(&mut b, &url);
        let s = enter(&mut b, "mine");
        assert!(s.contains("No models were found at") && s.contains("many end in /v1"), "{s}");
        assert!(!s.contains("ready") && !s.contains("same key"), "{s}");
        // The address waits to be corrected, and the name is known.
        assert_eq!(b.app.form.as_ref().unwrap().input.text, url);
        let s = enter(&mut b, "/v1");
        assert!(s.contains("Paste your mine key") && s.contains("asks for a key"), "{s}");
        assert!(!s.contains("Nothing answers"), "{s}");
        let saved = |b: &Bed| Config::load(&Home(b.dir.join("home"))).unwrap().providers.len();
        assert_eq!(saved(&b), 0);
        let s = enter(&mut b, "sesame");
        assert!(s.contains("mine is ready: 1 model.") && b.app.picker.is_some(), "{s}");
        assert_eq!(saved(&b), 1);
        // Nobody is there at all. That is an address to correct as well.
        b.key(KeyCode::Esc);
        enter(&mut b, "/login other");
        enter(&mut b, "http://127.0.0.1:1/v1");
        let s = enter(&mut b, "off");
        assert!(s.contains("Nothing answers at") && b.app.form.is_some(), "{s}");
    }

    #[test]
    fn ctrl_d_leaves_from_a_list_and_a_form_too() {
        let mut b = Bed::new("ctrl-d", vec![], Mode::Auto);
        let d = |b: &mut Bed| {
            b.app.handle(Msg::Term(Term::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL))));
            std::mem::take(&mut b.app.quit)
        };
        b.app.pick_provider();
        b.write("ope");
        assert!(!d(&mut b) && b.app.picker.as_ref().unwrap().filter == "ope", "something is typed");
        b.app.pick_provider();
        assert!(d(&mut b));
        b.app.picker = None;
        b.app.login("other");
        assert!(d(&mut b));
        b.write("http");
        assert!(!d(&mut b) && b.app.form.is_some());
    }

    #[test]
    fn the_last_line_says_how_to_go_on() {
        let last = "Continue later with: touchdown resume";
        let mut b = Bed::new("last-line", vec![Reply::text("hello")], Mode::Auto);
        b.write("hi");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        // As with a provider whose prices nobody knows.
        b.app.v.status.spent = 0.0;
        b.app.leave();
        assert!(b.see().contains(last) && !b.see().contains("Used"), "{}", b.see());
        b.app.v.status.spent = 0.5;
        b.app.leave();
        assert!(b.see().contains(&format!("Used $0.50 this session. {last}")), "{}", b.see());
        // Nothing was said, so there is nothing to go on with.
        let mut b = Bed::new("last-line-none", vec![], Mode::Auto);
        b.app.leave();
        assert!(!b.see().contains("Continue"), "{}", b.see());
    }

    #[test]
    fn a_failed_sign_in_stays_where_it_was() {
        let no = Reply::Raw(401, r#"{"error":{"message":"no"}}"#.into());
        let yes = Reply::Raw(400, r#"{"error":{"message":"empty"}}"#.into());
        let dir = Bed::folder("again");
        let fake = Fake::new(vec![no, yes]);
        let nobody = touchdown_models::Provider { key: None, ..fake.provider() };
        let router = Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), nobody));
        let (tx, rx) = mpsc::channel();
        let out = Shared::default();
        let mut app = App::new(out.clone(), (80, 24), router, Options::new(dir.join("app")), tx);
        app.start(None);
        let mut b = Bed { app, rx, out, term: vt100::Parser::new(size(24), size(80), 500), dir, fake };
        b.until(|a| a.ready.is_some() && !a.v.ideas.is_empty());
        b.app.handle(Msg::Term(Term::Resize(80, 34)));
        b.app.draw();
        b.term = vt100::Parser::new(size(34), size(80), 500);
        b.app.handle(Msg::Term(Term::Resize(80, 34)));
        b.app.screen.clear();
        b.app.draw();
        // Enter belongs to the list, so only the list has something chosen.
        let s = b.see();
        assert_eq!(s.matches('▌').count(), 1, "{s}");
        assert!(s.contains("OpenAI           with an API key"), "{s}");
        // A server that is off: the reason, and the same place in the list.
        b.app.tried = Some(Login { id: "ollama".into(), url: None, key: None });
        b.app.picker = None;
        b.app.connected("ollama", Err("Nothing answers.".into()));
        b.app.draw();
        let s = b.see();
        assert!(s.contains("Nothing answers.") && s.contains("▌Ollama"), "{s}");
        b.key(KeyCode::Esc);
        // A wrong key: the same question again, and why.
        b.write("/login tensorfactory");
        b.key(KeyCode::Enter);
        b.write("tf_wrong_key");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(s.contains("Paste your TensorFactory key") && s.contains("not accepted"), "{s}");
        assert!(!s.contains("same key"), "{s}");
        b.write("tf_right_key");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none() && a.form.is_none());
        // Connected, and what was offered at the start is still there.
        let s = b.see();
        assert!(s.contains("TensorFactory is ready") && s.contains("Summarise these files"), "{s}");
        assert!(b.app.can_choose() && b.app.v.chosen == Some(0));
    }

    #[test]
    fn a_key_nobody_could_check_is_not_pasted_twice() {
        let busy = || Reply::Raw(503, r#"{"error":{"message":"busy"}}"#.into());
        let no = Reply::Raw(401, r#"{"error":{"message":"no"}}"#.into());
        let yes = Reply::Raw(400, r#"{"error":{"message":"empty"}}"#.into());
        let mut b = Bed::new("again-key", vec![busy(), no, busy(), yes], Mode::Auto);
        let files = |b: &Bed| std::fs::read_to_string(b.dir.join("home/keys.toml")).unwrap_or_default();
        let enter = |b: &mut Bed| {
            b.key(KeyCode::Enter);
            b.until(|a| a.v.busy.is_none());
            b.see()
        };
        b.write("/login tensorfactory");
        b.key(KeyCode::Enter);
        b.write("tf_first_key");
        let s = enter(&mut b);
        assert!(s.contains("could not be checked") && s.contains("enter tries the same key"), "{s}");
        assert!(!s.contains("first_key") && !files(&b).contains("first_key"), "{s}");
        // The same key, and now it is refused. That one is gone: Enter alone sends nothing.
        let s = enter(&mut b);
        assert!(s.contains("was not accepted") && b.app.form.is_none() && b.app.tried.is_none(), "{s}");
        b.write("/login tensorfactory");
        b.key(KeyCode::Enter);
        let s = enter(&mut b);
        assert!(s.contains("does not look like a key") && !s.contains("same key"), "{s}");
        // Esc forgets it too.
        b.write("tf_other_key");
        assert!(enter(&mut b).contains("same key"));
        let sent = b.fake.chats().len();
        b.key(KeyCode::Esc);
        assert!(b.app.form.is_none() && b.app.tried.is_none());
        b.write("/login tensorfactory");
        b.key(KeyCode::Enter);
        assert!(enter(&mut b).contains("does not look like a key") && b.fake.chats().len() == sent);
        assert!(!files(&b).contains("other_key"));
    }

    #[test]
    fn the_list_of_providers_starts_at_what_is_ready() {
        let dir = Bed::folder("likely");
        let mut fake = Fake::new(vec![]).provider();
        fake.key = None;
        let router = Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), fake));
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(Shared::default(), (90, 40), router, Options::new(dir.join("app")), tx);
        let ollama = |models| Msg::Here(vec![("ollama".into(), models), ("lmstudio".into(), true)]);
        let at = |a: &App<Shared>| a.picker.as_ref().map(|p| (p.shown()[p.at].0.clone(), p.all.clone()));
        // Someone who tests this may have a key in the shell. Then the list starts there.
        app.pick_provider();
        let first = at(&app).unwrap().0;
        app.handle(ollama(false));
        assert_eq!(at(&app).unwrap().0, first, "no model to start with");
        app.pick_provider();
        app.picker.as_mut().unwrap().at = 0;
        app.handle(ollama(true));
        let (now, all) = at(&app).unwrap();
        assert_eq!(now, "ollama");
        assert_eq!(all.iter().filter(|x| x.1.contains("running on this computer")).count(), 2);
        assert!(app.v.busy.is_none(), "nothing connects without Enter");
        // Not under the user's hands: neither after a key, nor when the answer is late.
        app.pick_provider();
        app.picker.as_mut().unwrap().at = 1;
        app.handle(ollama(true));
        assert_eq!(at(&app).unwrap().0, "chatgpt");
        app.pick_provider();
        app.picker.as_mut().unwrap().at = 0;
        app.listed = Some(Instant::now() - Duration::from_secs(1));
        app.handle(ollama(true));
        assert_eq!(at(&app).unwrap().0, "tensorfactory");
        // The user went on already.
        app.picker = None;
        app.handle(ollama(true));
        assert!(app.picker.is_none());
    }

    #[test]
    fn a_no_is_said_in_words_for_people() {
        let edit = Reply::call("edit_file", json!({"path": "a.txt", "old": "x", "new": "y"}));
        let mut b = Bed::new("no", vec![edit, Reply::text("Fine.")], Mode::Ask);
        b.write("go");
        b.key(KeyCode::Enter);
        b.until(|a| !a.asking.is_empty());
        b.app.asking[0].since = Instant::now() - Duration::from_secs(5);
        b.key(KeyCode::Char('n'));
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(s.contains("You said no.") && !s.contains("another way"), "{s}");
    }

    #[test]
    fn the_time_of_a_key_counts_and_not_when_the_app_gets_to_it() {
        let mut b = Bed::new("key-time", vec![], Mode::Auto);
        let began = Instant::now() - Duration::from_secs(1);
        let ms = |n| began + Duration::from_millis(n);
        let press = |b: &mut Bed, c, at| {
            b.app.handle(Msg::Typed(Term::Key(KeyEvent::new(c, KeyModifiers::NONE)), at));
        };
        let line =
            |b: &mut Bed| "!echo hi".chars().zip(0..).for_each(|(c, i)| press(b, KeyCode::Char(c), ms(i)));
        // Part of a paste, however late the app gets to it.
        line(&mut b);
        std::thread::sleep(BY_HAND * 2);
        press(&mut b, KeyCode::Enter, ms(9));
        assert!(b.app.v.busy.is_none() && b.app.input.text == "!echo hi\n");
        // By hand, although the app gets to all keys at once.
        b.app.input.set("");
        line(&mut b);
        press(&mut b, KeyCode::Enter, ms(200));
        assert!(b.app.v.busy.is_some());
        b.until(|a| a.v.busy.is_none());
    }

    #[test]
    fn f5_goes_on_after_an_accidental_esc() {
        // The second answer takes so long that the user stops it.
        let mut n = 0;
        let fake = Fake::with(move |_| {
            n += 1;
            match n {
                1 => Reply::call("edit_file", json!({"path": "a.txt", "old": "x", "new": "y"})),
                2 => {
                    std::thread::sleep(Duration::from_secs(2));
                    Reply::text("Too late.")
                }
                _ => Reply::text("All ready."),
            }
        });
        let mut b = Bed::open(Bed::folder("f5"), fake, Mode::Auto, None, (70, 30));
        let offers = |b: &Bed| b.app.v.ideas.iter().map(|i| i.label.clone()).collect::<Vec<_>>();
        // Nothing was stopped yet.
        b.key(KeyCode::F(5));
        assert!(b.app.v.busy.is_none());
        b.write("rename it");
        b.key(KeyCode::Enter);
        let end = Instant::now() + Duration::from_secs(10);
        while b.fake.chats().len() < 2 && Instant::now() < end {
            b.until(|_| true);
            std::thread::sleep(Duration::from_millis(5));
            while let Ok(m) = b.rx.try_recv() {
                b.app.handle(m);
            }
        }
        // While it works, F5 does nothing.
        b.key(KeyCode::F(5));
        assert!(b.app.v.queued.is_empty());
        b.key(KeyCode::Esc);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(offers(&b)[0], "Go on (F5)");
        assert!(b.see().contains("Go on (F5)"));
        // What is typed stays, and what was done is not done again.
        b.write("next");
        b.key(KeyCode::F(5));
        assert!(b.app.v.busy.is_some());
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(s.contains("All ready.") && b.app.input.text == "next", "{:?}\n{s}", b.app.input.text);
        assert_eq!(std::fs::read_to_string(b.dir.join("app/a.txt")).unwrap(), "y\n");
        let chats = b.fake.chats();
        let last = chats.last().unwrap()["messages"].to_string();
        assert!(
            chats.len() == 3 && !last.contains("Too late.") && last.matches("rename it").count() == 1,
            "{last}"
        );
        // It is finished now.
        b.key(KeyCode::F(5));
        assert!(b.app.v.busy.is_none() && !offers(&b).iter().any(|o| o.contains("F5")));
        // After an error too, but not when a hook refused the message: an older one would go on.
        b.app.input.set("");
        for (words, can) in [("The provider is down.", true), ("Your hook stopped this message: no", false)] {
            b.app.handle(Msg::Done(Err(words.into()), vec![]));
            assert_eq!((b.app.unfinished, offers(&b).len()), (can, can as usize), "{words}");
        }
    }

    #[test]
    fn work_that_still_fails_is_not_offered_for_a_commit() {
        let bad = json!({"path": "a.py", "content": "x = 1\n"});
        let answers =
            vec![Reply::call("write_file", bad), Reply::text("Done."), Reply::text("I looked again.")];
        let mut b = Bed::sized("failing", answers, Mode::Auto, Some("exit 1"), (70, 30));
        b.app.router.config.write().unwrap().max_fix_rounds = 0;
        std::fs::create_dir_all(b.app.opening.root.join(".git")).unwrap();
        let offers = |b: &Bed| b.app.v.ideas.iter().map(|i| i.label.clone()).collect::<Vec<_>>();
        b.app.handle(Msg::Done(Ok(Outcome::Passed), vec!["a.txt".into()]));
        assert_eq!(offers(&b)[0], "Commit this");
        b.write("make a.py");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(offers(&b)[..2], ["Keep trying (F5)", "Show all changes"]);
        b.key(KeyCode::Down);
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(s.contains("I looked again."), "{s}");
        // It did nothing about it, so this is not done.
        let end = s.split("I looked again.").last().unwrap();
        assert!(end.contains("still fail") && !end.contains("Done"), "{s}");
        assert!(b.fake.chats().iter().any(|c| c.to_string().contains("Find out why and fix it")));
    }

    #[test]
    fn an_old_conversation_says_how_each_step_ended() {
        let said = |t: &str| how_it_ended(t);
        assert_eq!(said("Error: The user said no. Do not try this another way.").unwrap(), "You said no.");
        assert_eq!(said("Error: The user said no: use z").unwrap(), "You said no.");
        assert_eq!(said("Error: a.txt does not exist").unwrap(), "failed");
        assert_eq!(said("one\ntwo\n(exit code 3)").unwrap(), "exit code 3");
        assert_eq!(said("x\n(exit code 1)\n(This ran without internet. If ...)").unwrap(), "exit code 1");
        assert_eq!(said("x\n(stopped)").unwrap(), "stopped");
        assert_eq!(said("Stopped before it finished.").unwrap(), "stopped");
        assert_eq!(said("(exit code 3) stands at the top\n1\n2\n3\n4"), None);
        assert_eq!(said("all good"), None);
        let mut b = Bed::new("replay", vec![], Mode::Auto);
        b.until(|a| a.ready.is_some());
        let call = touchdown_models::ToolCall {
            id: "1".into(),
            name: "shell".into(),
            arguments: r#"{"command": "git push"}"#.into(),
        };
        let step = Message::Assistant {
            text: String::new(),
            calls: vec![call],
            reasoning: String::new(),
            thinking: vec![],
        };
        let text = format!("Error: {}", touchdown_core::tools::SAID_NO);
        let no = Message::Tool { id: "1".into(), name: "shell".into(), text };
        let note = Message::user("(Go on where you stopped.)");
        b.app.handle(Msg::Back(vec![Message::user("push"), step, no, note], "Went back.".into(), false));
        b.app.draw();
        let s = b.see();
        assert!(s.contains("You said no.") && !s.contains("failed") && !s.contains("Go on where"), "{s}");
    }

    #[test]
    fn what_was_tested_is_forgotten_when_files_go_back() {
        let mut b = Bed::new("forget", vec![], Mode::Auto);
        let see = |b: &mut Bed| {
            let c = touchdown_core::results::Checked { ok: true, passed: Some(3), ..Default::default() };
            b.app.handle(Msg::Agent(Event::Checked(c)));
            assert!(b.app.v.goal.is_known());
        };
        see(&mut b);
        b.app.handle(Msg::Undone(Err("There is nothing to undo.".into())));
        b.app.handle(Msg::Back(vec![], "Went back.".into(), false));
        assert!(b.app.v.goal.is_known());
        b.app.handle(Msg::Undone(Ok("Undid it.".into())));
        assert!(!b.app.v.goal.is_known());
        see(&mut b);
        b.app.handle(Msg::Back(vec![], "Went back.".into(), true));
        assert!(!b.app.v.goal.is_known());
    }

    #[test]
    fn leaving_stops_commands_and_keeps_undo() {
        let dir = Bed::folder("leaving");
        let edit = Reply::call("edit_file", json!({"path": "a.txt", "old": "x", "new": "y"}));
        let slow = Reply::call("shell", json!({"command": "sleep 1.5; echo late > late.txt"}));
        let mut b = Bed::open(dir, Fake::new(vec![edit, slow]), Mode::Auto, None, (70, 30));
        b.write("go");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.running.iter().any(|r| r.title.contains("sleep")));
        b.app.handle(Msg::Closed);
        assert!(b.app.quit);
        b.app.leave();
        b.app.wait_for_the_end(&b.rx);
        let undo = b.app.ready.as_ref().unwrap().tools.undo.clone().unwrap();
        assert_eq!(undo.undo().unwrap().1, ["a.txt"]);
        std::thread::sleep(Duration::from_secs(2));
        assert!(!b.dir.join("app/late.txt").exists());
    }

    #[test]
    fn a_program_that_stays_is_on_the_screen_and_can_be_stopped() {
        let keep = |s: &str| Reply::call("shell", json!({"command": s, "keep": true}));
        let answers =
            vec![keep("sleep 71"), Reply::text("It is open."), keep("sleep 72"), Reply::text("Again.")];
        let mut answers = answers.into_iter();
        // Without a sandbox, a second model is asked about each command.
        let fake = Fake::with(move |chat| match chat["messages"].to_string().contains("has no sandbox") {
            true => Reply::text("{\"allow\": true, \"reason\": \"test\"}"),
            false => answers.next().unwrap_or(Reply::text("ok")),
        });
        let mut b = Bed::open(Bed::folder("stays"), fake, Mode::Auto, None, (100, 30));
        b.write("/stop");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("No app or server is open") && !b.see().contains("running"));
        b.write("open it");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_some());
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(s.contains("start  sleep 71") && s.contains("1 running, /stop ends it"), "{s}");
        // Esc is for the current work.
        b.key(KeyCode::Esc);
        assert_eq!(b.app.programs.count(), 1);
        b.write("/stop");
        b.key(KeyCode::Enter);
        // The word comes when it has really ended, and that may take a moment.
        let end = Instant::now() + Duration::from_secs(10);
        while !b.see().contains("Stopped 1") && Instant::now() < end {
            if let Ok(m) = b.rx.recv_timeout(Duration::from_millis(50)) {
                b.app.handle(m);
            }
            b.app.draw();
        }
        let s = b.see();
        assert!(s.contains("Stopped 1: sleep 71") && !s.contains("1 running"), "{s}");
        // Leaving ends it too.
        b.write("once more");
        b.key(KeyCode::Enter);
        b.until(|a| a.programs.count() == 1 && a.v.busy.is_none());
        let told = b.fake.chats().last().unwrap()["messages"].to_string();
        assert!(told.contains("The user stopped program 1: sleep 71"), "{told}");
        b.app.leave();
        b.app.wait_for_the_end(&b.rx);
        assert_eq!(b.app.programs.count(), 0);
    }

    #[test]
    fn a_long_save_does_not_go_on_after_leaving() {
        let dir = Bed::folder("saving");
        for i in 0..8 {
            let f = std::fs::File::create(dir.join(format!("app/{i}.bin"))).unwrap();
            f.set_len(100_000_000 + i).unwrap();
        }
        let mut b = Bed::open(dir, Fake::new(vec![Reply::text("hello")]), Mode::Auto, None, (70, 30));
        b.write("hi");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let undo = std::fs::read_dir(b.dir.join("home/undo")).unwrap().flatten().next().unwrap().path();
        let lock = undo.join("undo.git/index.lock");
        b.until(|_| lock.exists());
        b.app.leave();
        b.app.wait_for_the_end(&b.rx);
        assert!(!lock.exists());
    }

    /// What a killed program leaves: the agent changed a.txt, and wrote down that it would.
    fn killed(b: &Bed) {
        let store = std::fs::read_dir(b.dir.join("home/undo")).unwrap().flatten().next().unwrap().path();
        let notes = std::fs::read_dir(store.join("undo.git")).unwrap().flatten();
        let notes = notes.map(|e| e.path()).find(|p| p.to_string_lossy().contains("window-")).unwrap();
        std::fs::copy(&notes, store.join("undo.git/window-1-0.txt")).unwrap();
    }

    #[test]
    fn offers_to_take_back_what_was_cut_off() {
        let edit = || Reply::call("edit_file", json!({"path": "a.txt", "old": "x", "new": "y"}));
        let slow = || Reply::call("shell", json!({"command": "sleep 5"}));
        let again = |dir: &Dir, resume: bool| {
            let fake = Fake::new(vec![]);
            let router =
                Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), fake.provider()));
            let ((tx, rx), out) = (mpsc::channel(), Shared::default());
            let mut o = Options::new(dir.join("app"));
            if resume {
                o.resume = Some(Session::list(&dir.join("app/.brain"))[0].id.clone());
            }
            let mut app = App::new(out.clone(), (90, 30), router, o, tx);
            app.start(None);
            let term = vt100::Parser::new(size(30), size(90), 500);
            Bed { app, rx, out, term, dir: dir.clone(), fake }
        };
        for (own, resume) in [(false, false), (true, false), (false, true), (true, true)] {
            let name = format!("cut-{own}-{resume}");
            let mut b = Bed::new(&name, vec![edit(), slow()], Mode::Auto);
            b.write("fix it");
            b.key(KeyCode::Enter);
            b.until(|a| a.v.running.iter().any(|r| r.title.contains("sleep")));
            killed(&b);
            let file = b.dir.join("app/a.txt");
            b.app.leave();
            b.app.wait_for_the_end(&b.rx);
            let turns = std::fs::read_dir(b.dir.join("home/undo")).unwrap().flatten().next().unwrap().path();
            std::fs::remove_file(turns.join("undo.git/turns.jsonl")).unwrap();
            let dir = b.dir.clone();
            drop(b);
            if own {
                std::fs::write(&file, "y and mine\n").unwrap();
            }
            let mut b = again(&dir, resume);
            let mut s = String::new();
            for _ in 0..200 {
                if s.contains("cut off") {
                    break;
                }
                if let Ok(m) = b.rx.recv_timeout(Duration::from_millis(50)) {
                    b.app.handle(m);
                }
                b.app.draw();
                s = b.see();
            }
            assert_eq!(s.matches("cut off").count(), 1, "{s}");
            match (own, resume) {
                (false, false) => {
                    assert!(s.contains("Take back: fix it") && s.contains("was cut off · 1 file"), "{s}");
                    // Enter alone does something else.
                    assert_eq!(b.app.v.chosen, Some(0));
                    let i = b.app.v.ideas.iter().position(|i| i.act == Act::Undo).unwrap();
                    assert!(i > 0);
                    (0..i).for_each(|_| b.key(KeyCode::Down));
                    b.key(KeyCode::Enter);
                    b.until(|a| a.v.busy.is_none());
                    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x\n");
                }
                (true, false) => {
                    assert!(s.contains("Show what changed: fix it"), "{s}");
                    let i = b.app.v.ideas.iter().position(|i| matches!(i.act, Act::Show(_))).unwrap();
                    (0..i).for_each(|_| b.key(KeyCode::Down));
                    b.key(KeyCode::Enter);
                    b.app.draw();
                    let s = b.see();
                    assert!(s.contains("nothing was taken back") && s.contains("+ y and mine"), "{s}");
                }
                (false, true) => assert!(s.contains("/undo takes back what it did in a.txt."), "{s}"),
                (true, true) => assert!(s.contains("nothing was taken back. /diff shows them"), "{s}"),
            }
            if own {
                assert_eq!(std::fs::read_to_string(&file).unwrap(), "y and mine\n");
            }
            drop(b);
            // Offered once.
            let mut b = again(&dir, resume);
            b.until(|a| a.ready.is_some() && (resume || !a.v.ideas.is_empty()));
            std::thread::sleep(Duration::from_millis(300));
            while let Ok(m) = b.rx.try_recv() {
                b.app.handle(m);
            }
            b.app.draw();
            assert!(!b.see().contains("cut off"));
        }
    }

    #[test]
    fn a_model_chosen_while_it_works_takes_the_next_message() {
        let mut n = 0;
        // A slow model, not a slow command: without a sandbox a command would need a yes.
        let fake = Fake::with(move |_| {
            n += 1;
            if n > 1 {
                return Reply::text("ok");
            }
            std::thread::sleep(Duration::from_secs(1));
            Reply::call("read_file", json!({"path": "a.txt"}))
        });
        let mut b = Bed::open(Bed::folder("next"), fake, Mode::Auto, None, (70, 30));
        // The worker hears of the message only after the model was chosen.
        let worker = b.app.jobs.take().unwrap();
        let (jobs, held) = mpsc::channel();
        b.app.jobs = Some(jobs);
        b.write("go");
        b.key(KeyCode::Enter);
        for (m, said) in [("nonsense", "no model matches"), ("t/best", "Using best from the next message.")] {
            b.write(&format!("/model {m}"));
            b.key(KeyCode::Enter);
            b.app.draw();
            let s = b.see();
            assert!(s.contains(said) && b.app.v.busy.is_some(), "{s}");
        }
        held.try_iter().for_each(|j| worker.send(j).unwrap());
        b.app.jobs = Some(worker);
        b.until(|a| a.v.busy.is_none());
        b.write("next");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let used: Vec<String> =
            b.fake.chats().iter().map(|c| c["model"].as_str().unwrap().to_string()).collect();
        assert_eq!(used, ["t/balanced", "t/balanced", "t/best"]);
        assert_eq!(b.app.v.status.choice, "t/best");
    }

    #[test]
    fn a_conversation_that_goes_on_shows_what_it_changed() {
        let edit = Reply::call("edit_file", json!({"path": "a.txt", "old": "x", "new": "y\nz"}));
        let write = Reply::call("write_file", json!({"path": "b.txt", "content": "1\n2\n"}));
        let mut b = Bed::new("goeson", vec![edit, write, Reply::text("ok")], Mode::Auto);
        b.write("go");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let id = b.app.v.status.session.clone();
        // A picture is not text, so it has no count of lines.
        let undo = b.app.ready.as_ref().unwrap().tools.undo.clone().unwrap();
        let before = undo.save().unwrap();
        std::fs::write(b.dir.join("app/p.png"), [255, 0, 1]).unwrap();
        let turn = Session::points(&b.dir.join("app/.brain"), &id).remove(0).id;
        undo.finish(&before, &turn, "go").unwrap();
        b.app.leave();
        let mut two = Bed::open(b.dir.clone(), Fake::new(vec![]), Mode::Auto, None, (110, 30));
        assert!(two.app.v.files.0.is_empty());
        two.app.send(Job::Resume(id), "Opening");
        two.until(|a| a.v.busy.is_none());
        two.app.draw();
        let s = two.see();
        let list = two
            .app
            .v
            .files
            .list(30)
            .iter()
            .map(|l| touchdown_core::shell::plain(l))
            .collect::<Vec<_>>()
            .join("\n");
        let words: Vec<&str> = list.split_whitespace().collect();
        assert_eq!(words, ["a.txt", "+2", "-1", "b.txt", "+2", "p.png"]);
        assert!(s.contains("changed") && s.contains("p.png"), "{s}");
    }

    #[test]
    fn a_filter_finds_only_what_is_on_the_screen() {
        let row = |id: &str, l: &str| (id.to_string(), l.to_string());
        let all = vec![row("1798-55-1", "fix step 7"), row("1798-55-2", "write docs")];
        let shown = |what: Pick, filter: &str| {
            let p = Picker { what, all: all.clone(), filter: filter.into(), at: 0 };
            p.shown().iter().map(|x| x.1.clone()).collect::<Vec<_>>()
        };
        let back = || Pick::Back(String::new(), String::new());
        for what in [|| Pick::Point, || Pick::Session, back as fn() -> Pick] {
            assert_eq!(shown(what(), "55"), [""; 0]);
            assert_eq!(shown(what(), "7"), ["fix step 7"]);
            // The newest stays first.
            assert_eq!(shown(what(), "")[0], "fix step 7");
        }
        // What was asked before is cut in the list, and its end can be found all the same.
        assert_eq!(shown(Pick::Asked, "55-2"), ["write docs"]);
    }

    #[test]
    fn says_that_another_window_has_the_conversation() {
        let mut b = Bed::new("shared", vec![], Mode::Auto);
        b.write("hello");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let mut two = Bed::open(b.dir.clone(), Fake::new(vec![]), Mode::Auto, None, (70, 30));
        two.write("/resume");
        two.key(KeyCode::Enter);
        two.key(KeyCode::Enter);
        two.until(|a| a.v.busy.is_none() && a.picker.is_none());
        two.app.draw();
        let s = two.see();
        assert!(s.matches("also open in another window").count() == 1, "{s}");
    }

    #[test]
    fn a_question_before_the_start_is_not_called_reading() {
        let dir = Bed::folder("trust");
        std::fs::write(dir.join("app/AGENTS.md"), "Use tabs.\n").unwrap();
        let fake = Fake::new(vec![]);
        let router = Arc::new(Router::for_test(Home(dir.join("home")), Config::default(), fake.provider()));
        let (tx, rx) = mpsc::channel();
        let out = Shared::default();
        let mut app = App::new(out.clone(), (80, 30), router, Options::new(dir.join("app")), tx);
        app.start(None);
        let mut b = Bed { app, rx, out, term: vt100::Parser::new(size(30), size(80), 500), dir, fake };
        b.until(|a| !a.asking.is_empty());
        let s = b.see();
        assert!(s.contains("Do you trust this project?") && s.contains("One question first"), "{s}");
        assert!(!s.contains("Reading the project"), "{s}");
        // Also where the start screen is left out.
        b.app.opening.short = true;
        b.app.draw();
        let s = b.see();
        assert!(s.contains("Do you trust this project?") && !s.contains("Reading the project"), "{s}");
    }

    #[test]
    fn signs_in_without_leaving() {
        let refuse = |code| Reply::Raw(code, r#"{"error":{"message":"no"}}"#.into());
        let answers = vec![Reply::text("hello"), refuse(401), refuse(400), Reply::text("still here")];
        let mut b = Bed::new("login", answers, Mode::Ask);
        let enter = |b: &mut Bed, s: &str| {
            b.write(s);
            b.key(KeyCode::Enter);
        };
        enter(&mut b, "hi");
        b.until(|a| a.v.busy.is_none());
        let session = b.app.v.status.session.clone();
        let saved = b.dir.join("home/keys.toml");
        let key = "tf_brand_new_key_123";
        for good in [false, true] {
            enter(&mut b, "/login");
            assert!(b.see().contains("Ollama"), "{}", b.see());
            enter(&mut b, "tensorf");
            b.app.handle(Msg::Term(Term::Paste(format!("{key}\n"))));
            b.app.draw();
            let s = b.see();
            assert!(s.contains("Paste your TensorFactory key") && s.contains(&"•".repeat(key.len())), "{s}");
            b.key(KeyCode::Enter);
            b.until(|a| a.form.is_none() && a.v.busy.is_none());
            let s = b.see();
            assert!(s.contains(if good { "TensorFactory is ready" } else { "not accepted" }), "{s}");
            assert_eq!(std::fs::read_to_string(&saved).unwrap_or_default().contains(key), good);
        }
        // The same conversation goes on, also with a provider of one's own. It is not another window.
        assert!(!b.app.ready.as_ref().unwrap().shared);
        enter(&mut b, "and now?");
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(s.contains("  hi") && s.contains("still here") && !s.contains(key), "{s}");
        enter(&mut b, "/login work");
        enter(&mut b, "http://far.example/v1");
        assert!(b.see().contains("must start with https://"), "{}", b.see());
        let url = b.fake.url.clone();
        enter(&mut b, &url);
        b.until(|a| a.picker.is_some());
        assert!(b.see().contains("work is ready"), "{}", b.see());
        enter(&mut b, "best");
        b.until(|a| a.v.busy.is_none());
        assert!(
            b.see().contains("Using work:t/best") || b.app.v.status.choice == "work:t/best",
            "{}",
            b.see()
        );
        assert_eq!((b.app.v.status.session.clone(), b.app.mode), (session, Mode::Ask));
        enter(&mut b, "/login openai");
        b.key(KeyCode::Esc);
        assert!(b.app.form.is_none() && b.see().contains("ask"));
        assert_eq!(here("Run `touchdown login openai`."), "Run `/login openai`.");
    }

    #[test]
    fn goes_back_to_an_earlier_message() {
        let edit =
            |old: &str, new: &str| Reply::call("edit_file", json!({"path": "a.txt", "old": old, "new": new}));
        let answers = vec![
            edit("x", "y"),
            Reply::text("first done"),
            Reply::text("because it is short"),
            edit("y", "z"),
            Reply::text("second done"),
        ];
        let mut b = Bed::new("back", answers, Mode::Auto);
        let file = b.dir.join("app/a.txt");
        b.write("make it y");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        b.write("/btw why?");
        b.key(KeyCode::Enter);
        let end = Instant::now() + Duration::from_secs(10);
        while !b.see().contains("because it is short") {
            assert!(Instant::now() < end, "{}", b.see());
            b.app.tick();
            if let Ok(m) = b.rx.recv_timeout(Duration::from_millis(50)) {
                b.app.handle(m);
            }
            b.app.draw();
        }
        b.write("make it z");
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "z\n");
        b.write("/context");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("Project summary"), "{}", b.see());

        b.key(KeyCode::Esc);
        assert!(b.see().contains("Esc again"));
        b.key(KeyCode::Esc);
        let s = b.see();
        assert!(s.find("make it z").unwrap() < s.rfind("make it y").unwrap(), "newest first:\n{s}");
        b.key(KeyCode::Enter);
        assert!(b.see().contains("The conversation and the files"));
        b.key(KeyCode::Enter);
        b.until(|a| a.v.busy.is_none());
        let s = b.see();
        assert!(
            s.contains("first done") && s.contains("  edit   a.txt") && s.contains("Restored: a.txt"),
            "{s}"
        );
        assert!(!s.contains("second done"), "{s}");
        assert_eq!(b.app.input.text, "make it z");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "y\n");
    }
}
