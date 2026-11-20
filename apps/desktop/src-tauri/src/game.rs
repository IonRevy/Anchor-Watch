//! Game share: people in the call play the host's game. The host shares one app's picture
//! (an ordinary channel, `studio`) and the people it switches on send what they press back;
//! this is where that input is taken and handed to Windows as if it were pressed here.
//!
//! Remote desktop is the same with the host's screens in the app's place: each screen
//! shared is a channel, the people switched on point at the picture of one and the pointer
//! goes there, and what they press goes to whatever is in front, the Windows keys too.
//! That is the whole PC in their hands, which the host is told before starting it.
//!
//! Input comes from each person's page straight to this PC's page on the call's own
//! connection (`rtc.ts`, a channel that never waits for a lost packet) and from there in
//! one call (`game_input`). So no packet is ever waited for, a packet carries more than
//! itself, and one that is lost is made up for by the next:
//! - the mouse's movement and wheel as totals since the person began, so the difference
//!   from the last packet heard is what moved;
//! - the newest key and button presses, numbered, so those not seen yet are done in order.
//!
//! - a controller whole, as it is now (when the host asked for controllers);
//! - where they point on a screen's picture (remote desktop), as it is now.
//!
//! Layout, little-endian: `3` (u8), the person's run (u32, new each time they begin), the
//! packet's number (u32), the mouse's totals x and y, the wheel's up-down and sideways
//! (i32 each), the newest press's number (u32), how many presses follow (u8, at most
//! [`MOST_EVENTS`]), then each: its kind (u8: 1 key down, 2 key up, 3 button down, 4 button
//! up) and its code (u16: a key's scan code, with `0xE0` in the high byte for an extended
//! key; a button's number as the page counts them). Last, sixteen bytes of the person's
//! controller: its kind (u8: 0 none, 1 Xbox, 2 PlayStation, 3 another), a byte of nothing,
//! its buttons (u32, bit by bit as `aw_plugin::controller::Report` says), its two triggers
//! (u8 each) and its sticks (i16 each: left x and y, right x and y). Then ten bytes of where
//! they point: whether they do (u8), a byte of nothing, how far across and down the picture
//! (u16 each, 0 to 65535 from its left and top edges), and which of the host's channels the
//! picture is (u32).
//!
//! Controllers: with an Xbox or a PlayStation controller asked for, each person switched
//! on who holds a controller is one on this PC (up to four), made by a plugin's program
//! (role `game.controller`, `plugins::start_controllers`): the app knows no driver. It is
//! the kind the host chose, or with pass-through the kind the person holds; or everyone is
//! one controller together, for a game that takes only one. Their keyboard and mouse are
//! then not passed on.
//!
//! What is let in: only a person the host switched on; with an app chosen, only while that
//! app is in front, and the pointer is kept inside its window, so nobody reaches the rest
//! of the PC. Without an app (controls only, remote desktop) input goes to whatever is in
//! front, which the host is told when choosing it. The Windows keys are passed on only in
//! remote desktop, and pointing at a place only there. A key several people
//! hold stays down until the last lets go, and everything a person holds is let go when
//! they are switched off, go quiet or the share ends.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use aw_plugin::controller::{Controllers, Kind as PadKind, Pad as PadStands, Report};
use serde::Serialize;
use tauri::ipc::{InvokeBody, Request};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, IsWindow, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursorPos,
};

use crate::studio::SourceRef;

/// The presses one packet carries, at most.
pub const MOST_EVENTS: usize = 16;
/// The farthest the mouse or wheel moves in one packet; more is a broken count, not a move.
const MOST_MOVE: i32 = 8000;
/// A person not heard from for this long has let go of everything.
const QUIET: Duration = Duration::from_millis(700);
/// How often the app chosen is looked for again among the windows.
const FIND_EVERY: Duration = Duration::from_secs(1);
/// The controllers a game share makes, at most: what games take from one PC.
const MOST_PADS: usize = 4;
/// Marks what this puts in, for anything on this PC that tells typed input from sent.
const MARK: usize = 0x4157_4753;

/// What the host asked people to play with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Controller {
    Keyboard,
    Xbox,
    Playstation,
}

/// Something held down: a key by its scan code, a mouse button by its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Held {
    Key(u16),
    Button(u8),
}

/// One thing to hand to Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Move(i32, i32),
    /// The pointer goes to a place on the picture of a channel: so far across and down it.
    Point(u32, u16, u16),
    /// The pointer goes to a place on the desktop, in its own pixels.
    MoveTo(i32, i32),
    Wheel(i32),
    SideWheel(i32),
    Down(Held),
    Up(Held),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Packet {
    run: u32,
    number: u32,
    x: i32,
    y: i32,
    wheel: i32,
    side: i32,
    newest: u32,
    /// Oldest first; the last is press number `newest`.
    events: Vec<(bool, Held)>,
    /// The person's controller as it is now, if they hold one.
    pad: Option<PadInput>,
    /// Where they point now: the channel whose picture it is, and how far across and down it.
    point: Option<(u32, u16, u16)>,
}

/// A person's controller: what kind it is (1 Xbox, 2 PlayStation, 3 another) and how it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PadInput {
    kind: u8,
    report: Report,
}

fn parse(bytes: &[u8]) -> Option<Packet> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(bytes.get(i..i + 4)?.try_into().ok()?));
    let i32_at = |i: usize| u32_at(i).map(|v| v as i32);
    if *bytes.first()? != 3 {
        return None;
    }
    let n = *bytes.get(29)? as usize;
    if n > MOST_EVENTS || bytes.len() != 30 + n * 3 + 16 + 10 {
        return None;
    }
    let at = 30 + n * 3;
    let i16_at = |i: usize| i16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let point = match bytes[at + 16] {
        0 => None,
        1 => Some((u32_at(at + 22)?, u16_at(at + 18), u16_at(at + 20))),
        _ => return None,
    };
    let pad = match bytes[at] {
        0 => None,
        kind @ 1..=3 => Some(PadInput {
            kind,
            report: Report {
                buttons: u32_at(at + 2)? & 0x3_FFFF,
                lt: bytes[at + 6],
                rt: bytes[at + 7],
                lx: i16_at(at + 8),
                ly: i16_at(at + 10),
                rx: i16_at(at + 12),
                ry: i16_at(at + 14),
            },
        }),
        _ => return None,
    };
    let mut events = Vec::with_capacity(n);
    for e in bytes[30..at].chunks_exact(3) {
        let code = u16::from_le_bytes([e[1], e[2]]);
        let held = match e[0] {
            1 | 2 => Held::Key(key(code)?),
            3 | 4 => Held::Button(u8::try_from(code).ok().filter(|b| *b < 5)?),
            _ => return None,
        };
        events.push((e[0] % 2 == 1, held));
    }
    Some(Packet { run: u32_at(1)?, number: u32_at(5)?, x: i32_at(9)?, y: i32_at(13)?, wheel: i32_at(17)?, side: i32_at(21)?, newest: u32_at(25)?, events, pad, point })
}

/// A scan code that is a key's: a plain or an extended one.
fn key(code: u16) -> Option<u16> {
    let (high, low) = (code >> 8, code & 0xFF);
    let plain = high == 0 && (1..=0x7F).contains(&low);
    let extended = high == 0xE0 && (1..=0x7F).contains(&low);
    (plain || extended).then_some(code)
}

/// The Windows keys. In a game they would open the host's Start menu and take the game out
/// of the front, so they are passed on only in remote desktop.
fn windows_key(held: Held) -> bool {
    matches!(held, Held::Key(0xE05B | 0xE05C))
}

#[derive(Default)]
struct Person {
    run: u32,
    number: u32,
    x: i32,
    y: i32,
    wheel: i32,
    side: i32,
    newest: u32,
    held: HashSet<Held>,
    heard: Option<Instant>,
    /// Their controller as it is now; None while they hold none, or went quiet.
    pad: Option<PadInput>,
    /// The kind of controller they last held: theirs stays on this PC while they are switched on.
    pad_kind: Option<u8>,
    /// Where they last pointed.
    point: Option<(u32, u16, u16)>,
}

/// What everyone holds and where each person's counts stand.
#[derive(Default)]
struct Inputs {
    people: HashMap<String, Person>,
    /// How many people hold each thing.
    held: HashMap<Held, u32>,
    /// Remote desktop: the Windows keys are passed on, and pointing at a place is.
    desktop: bool,
}

impl Inputs {
    /// A packet from `who`: what to hand to Windows for it, in order. A packet older than
    /// the last heard from them gives nothing.
    fn take(&mut self, who: &str, p: &Packet, now: Instant) -> Vec<Act> {
        let mut acts = Vec::new();
        if self.people.get(who).is_some_and(|person| person.run != p.run) {
            // They began again: whatever they held before is let go, and they count from nothing.
            acts = self.release(who);
        }
        let person = self.people.entry(who.to_string()).or_insert_with(|| Person { run: p.run, ..Person::default() });
        // Newer by the usual rule for numbers that wrap.
        let newer = |a: u32, b: u32| (a.wrapping_sub(b) as i32) > 0;
        if person.heard.is_some() && !newer(p.number, person.number) {
            return acts;
        }
        person.heard = Some(now);
        person.number = p.number;
        person.pad = p.pad;
        if let Some(pad) = p.pad {
            person.pad_kind = Some(pad.kind);
        }
        let moved = |to: i32, from: &mut i32| {
            let by = to.wrapping_sub(*from);
            *from = to;
            if by.abs() <= MOST_MOVE { by } else { 0 }
        };
        let (dx, dy) = (moved(p.x, &mut person.x), moved(p.y, &mut person.y));
        if dx != 0 || dy != 0 {
            acts.push(Act::Move(dx, dy));
        }
        if self.desktop
            && let Some((channel, x, y)) = p.point
            && p.point != person.point
        {
            acts.push(Act::Point(channel, x, y));
        }
        person.point = p.point;
        let wheel = moved(p.wheel, &mut person.wheel);
        if wheel != 0 {
            acts.push(Act::Wheel(wheel));
        }
        let side = moved(p.side, &mut person.side);
        if side != 0 {
            acts.push(Act::SideWheel(side));
        }
        // The presses not seen yet: the last few of those the packet carries.
        let unseen = p.newest.wrapping_sub(person.newest) as i32;
        person.newest = p.newest;
        let fresh = (unseen.max(0) as usize).min(p.events.len());
        for &(down, held) in &p.events[p.events.len() - fresh..] {
            if windows_key(held) && !self.desktop {
                continue;
            }
            if down {
                if person.held.insert(held) {
                    let count = self.held.entry(held).or_insert(0);
                    *count += 1;
                    if *count == 1 {
                        acts.push(Act::Down(held));
                    }
                } else if matches!(held, Held::Key(_)) {
                    // Held and said again: the keyboard repeating, which Windows does not do for sent keys.
                    acts.push(Act::Down(held));
                }
            } else if person.held.remove(&held) && Self::let_go(&mut self.held, held) {
                acts.push(Act::Up(held));
            }
        }
        acts
    }

    /// One fewer holds it; true when nobody does any more.
    fn let_go(held: &mut HashMap<Held, u32>, what: Held) -> bool {
        match held.get_mut(&what) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                held.remove(&what);
                true
            }
            None => false,
        }
    }

    /// `who` holds nothing any more (switched off, gone, or began again).
    fn release(&mut self, who: &str) -> Vec<Act> {
        let Some(person) = self.people.remove(who) else {
            return Vec::new();
        };
        person.held.into_iter().filter(|h| Self::let_go(&mut self.held, *h)).map(Act::Up).collect()
    }

    /// Everyone not heard from since `limit` ago holds nothing any more. Their counts are
    /// kept, so what they send next carries on from where they were.
    fn quiet(&mut self, now: Instant, limit: Duration) -> Vec<Act> {
        let mut acts = Vec::new();
        for person in self.people.values_mut() {
            if person.heard.is_some_and(|at| now.duration_since(at) >= limit) {
                person.pad = None;
                for held in person.held.drain() {
                    if Self::let_go(&mut self.held, held) {
                        acts.push(Act::Up(held));
                    }
                }
            }
        }
        acts
    }

    /// Nothing is held by anyone; everyone's counts are kept.
    fn release_all(&mut self) -> Vec<Act> {
        for person in self.people.values_mut() {
            person.held.clear();
        }
        self.held.drain().map(|(held, _)| Act::Up(held)).collect()
    }
}

/// What makes the controllers: a plugin's program, or (in a debug build told so) nothing,
/// with what would be told only counted.
enum Maker {
    Program(Controllers),
    Dry,
}

/// One controller on this PC: who plays it (None: everyone, as one), its kind, and how it
/// was last told to stand.
struct Slot {
    who: Option<String>,
    kind: PadKind,
    told: Report,
}

/// The controllers of a game share.
struct Pads {
    /// The plugin part that makes them (its full name), and its program.
    part: String,
    maker: Maker,
    slots: [Option<Slot>; MOST_PADS],
    /// What went wrong last: a controller that could not be made, more people than controllers.
    problem: Option<String>,
}

/// Several people as one controller: any button any of them holds, each trigger as far as
/// the one who pulls it most, each stick's axis as far as the one who pushes it most.
fn together(reports: impl Iterator<Item = Report>) -> Report {
    let far = |a: i16, b: i16| if (b as i32).abs() > (a as i32).abs() { b } else { a };
    reports.fold(Report::default(), |all, r| Report {
        buttons: all.buttons | r.buttons,
        lt: all.lt.max(r.lt),
        rt: all.rt.max(r.rt),
        lx: far(all.lx, r.lx),
        ly: far(all.ly, r.ly),
        rx: far(all.rx, r.rx),
        ry: far(all.ry, r.ry),
    })
}

impl Pads {
    fn new(part: String, maker: Maker) -> Self {
        Self { part, maker, slots: Default::default(), problem: None }
    }

    /// Makes the controllers on this PC what `wanted` says: one for each entry (who plays
    /// it, its kind, how it stands), the others gone. One that changes kind is another
    /// controller. Each is told how it stands only when that changed.
    fn set(&mut self, wanted: &[(Option<String>, PadKind, Report)]) {
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.as_ref().is_some_and(|s| !wanted.iter().any(|(who, kind, _)| *who == s.who && *kind == s.kind)) {
                *slot = None;
                match &self.maker {
                    Maker::Program(c) => c.unplug(i as u32),
                    Maker::Dry => {
                        INJECTED.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        let mut crowded = false;
        for (who, kind, report) in wanted {
            let at = match self.slots.iter().position(|s| s.as_ref().is_some_and(|s| s.who == *who)) {
                Some(at) => at,
                None => {
                    let Some(free) = self.slots.iter().position(Option::is_none) else {
                        crowded = true;
                        continue;
                    };
                    self.slots[free] = Some(Slot { who: who.clone(), kind: *kind, told: Report::default() });
                    match &self.maker {
                        Maker::Program(c) => c.plug(free as u32, *kind),
                        Maker::Dry => {
                            INJECTED.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    free
                }
            };
            let slot = self.slots[at].as_mut().unwrap();
            if slot.told != *report {
                slot.told = *report;
                match &self.maker {
                    Maker::Program(c) => c.state(at as u32, report),
                    Maker::Dry => {
                        INJECTED.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        // What the program said of the controllers it was asked for.
        let failed = match &self.maker {
            Maker::Program(c) => (0..MOST_PADS as u32).find_map(|i| match c.pad(i) {
                Some(PadStands::Failed(why)) => Some(why),
                _ => None,
            }),
            Maker::Dry => None,
        };
        let problem = failed.or_else(|| crowded.then(|| format!("A game share makes up to {MOST_PADS} controllers: someone switched on has none.")));
        if let (Some(why), Maker::Program(_)) = (&problem, &self.maker)
            && self.problem.as_ref() != Some(why)
        {
            crate::plugins::controller_problem(&self.part, why);
        }
        self.problem = problem;
    }

    /// The kinds of the controllers there are, in their order.
    fn kinds(&self) -> Vec<PadKind> {
        self.slots.iter().flatten().map(|s| s.kind).collect()
    }
}

struct Game {
    controller: Controller,
    /// A controller of another kind is made the kind chosen; else each is the kind it is.
    emulate: bool,
    /// Everyone plays as one controller.
    shared: bool,
    /// The controllers, when controllers were asked for.
    pads: Option<Pads>,
    /// The app played, as a window source names it (executable, title). None: controls only, or remote desktop.
    app: Option<(String, String)>,
    /// Remote desktop: the screens shared, each the channel that shows it and its device's name.
    screens: Vec<(u32, String)>,
    /// Where each of those screens is on the desktop, and when that was last looked up.
    places: Vec<(u32, RECT)>,
    measured: Option<Instant>,
    allowed: HashSet<String>,
    inputs: Inputs,
    /// The app's window, and when it was last looked for.
    window: Option<isize>,
    looked: Option<Instant>,
    /// The app was in front when last looked at.
    front: bool,
    /// Why the controllers went, when they did while the share ran.
    lost: Option<String>,
}

static GAME: Mutex<Option<Game>> = Mutex::new(None);
/// A thread is watching for people who went quiet.
static WATCHING: AtomicBool = AtomicBool::new(false);
static INJECTED: AtomicU64 = AtomicU64::new(0);

impl Game {
    /// The app to look for among the windows now, if it is time to: its window was last
    /// looked for a while ago, or is gone. Looking goes through every window and process of
    /// the PC, so it is never done with the share locked (see [`watch`]).
    fn search(&self, now: Instant) -> Option<(String, String)> {
        let app = self.app.as_ref()?;
        let stale = self.looked.is_none_or(|at| now.duration_since(at) >= FIND_EVERY);
        let gone = self.window.is_none_or(|w| !unsafe { IsWindow(Some(HWND(w as _))) }.as_bool());
        (stale || gone).then(|| app.clone())
    }

    /// Whether input may go in now: always without an app; with one, only while a window of
    /// its process is in front. Gives that window, to keep the pointer in. Only asks Windows
    /// what is in front: the app's window is found by the watching thread.
    fn in_front(&self) -> (bool, Option<HWND>) {
        if self.app.is_none() {
            return (true, None);
        }
        let Some(window) = self.window.filter(|w| unsafe { IsWindow(Some(HWND(*w as _))) }.as_bool()) else {
            return (false, None);
        };
        let front = unsafe { GetForegroundWindow() };
        let pid = |w: HWND| {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
            pid
        };
        let same = !front.is_invalid() && pid(front) != 0 && pid(front) == pid(HWND(window as _));
        (same, same.then_some(front))
    }

    /// Acts as they can be handed to Windows: a place pointed at on a channel's picture
    /// becomes a place on the desktop, on the screen that channel shows. Pointing at
    /// anything else (a channel that is no screen of this share) is dropped.
    fn placed(&mut self, acts: Vec<Act>, now: Instant) -> Vec<Act> {
        if !acts.iter().any(|a| matches!(a, Act::Point(..))) {
            return acts;
        }
        // Screens are moved and unplugged: where they are is looked up again now and then.
        if self.measured.is_none_or(|at| now.duration_since(at) >= FIND_EVERY) {
            self.measured = Some(now);
            let all = screen_rects();
            self.places = self.screens.iter().filter_map(|(channel, device)| Some((*channel, all.iter().find(|(name, _)| name.eq_ignore_ascii_case(device))?.1))).collect();
        }
        acts.into_iter()
            .filter_map(|a| match a {
                Act::Point(channel, x, y) => {
                    let rect = self.places.iter().find(|(c, _)| *c == channel)?.1;
                    let (px, py) = within(rect, x, y);
                    Some(Act::MoveTo(px, py))
                }
                other => Some(other),
            })
            .collect()
    }

    /// The controllers this PC should have now, and how each stands: one for each person
    /// switched on who holds (or held) a controller, or one for all of them. While the game
    /// is not in front they are at rest.
    fn wanted_pads(&self, front: bool) -> Vec<(Option<String>, PadKind, Report)> {
        let chosen = if self.controller == Controller::Playstation { PadKind::Playstation } else { PadKind::Xbox };
        let mut players: Vec<(&String, &Person)> = self.inputs.people.iter().filter(|(id, p)| self.allowed.contains(*id) && p.pad_kind.is_some()).collect();
        players.sort_by(|a, b| a.0.cmp(b.0));
        let stands = |p: &Person| if front { p.pad.map(|pad| pad.report).unwrap_or_default() } else { Report::default() };
        if players.is_empty() {
            return Vec::new();
        }
        if self.shared {
            return vec![(None, chosen, together(players.iter().map(|(_, p)| stands(p))))];
        }
        players
            .into_iter()
            .map(|(id, p)| {
                let kind = match (self.emulate, p.pad_kind) {
                    (false, Some(1)) => PadKind::Xbox,
                    (false, Some(2)) => PadKind::Playstation,
                    _ => chosen,
                };
                (Some(id.clone()), kind, stands(p))
            })
            .collect()
    }

    /// Brings the controllers on this PC in line with who plays now.
    fn sync_pads(&mut self, front: bool) {
        if self.pads.is_none() {
            return;
        }
        let wanted = self.wanted_pads(front);
        if let Some(pads) = &mut self.pads {
            pads.set(&wanted);
        }
    }
}

/// Hands `acts` to Windows in one go. With `inside`, the pointer is first put back inside
/// that window if it is outside it, so a move or a click never lands on something else.
fn inject(acts: &[Act], inside: Option<HWND>) {
    if acts.is_empty() {
        return;
    }
    if dry() {
        // Counted, and said in the log, for whoever tries the path without touching the PC.
        INJECTED.fetch_add(acts.len() as u64, Ordering::Relaxed);
        println!("game (dry): {acts:?}");
        return;
    }
    if let Some(window) = inside
        && acts.iter().any(|a| matches!(a, Act::Move(..) | Act::Down(Held::Button(_))))
    {
        keep_inside(window);
    }
    let inputs: Vec<INPUT> = acts.iter().map(input).collect();
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    INJECTED.fetch_add(sent as u64, Ordering::Relaxed);
}

/// The place on the desktop that is `x` and `y` of 65535 across and down `rect`.
fn within(rect: RECT, x: u16, y: u16) -> (i32, i32) {
    let along = |from: i32, to: i32, part: u16| from + (((to - from - 1).max(0) as i64 * part as i64 + 32767) / 65535) as i32;
    (along(rect.left, rect.right, x), along(rect.top, rect.bottom, y))
}

/// A place on the desktop as `SendInput` wants it: 0 to 65535 across and down the whole
/// desktop (`origin` is its top left corner, `size` its width and height, all screens together).
fn of_desktop(x: i32, y: i32, origin: (i32, i32), size: (i32, i32)) -> (i32, i32) {
    let part = |at: i32, from: i32, length: i32| (((at - from).clamp(0, (length - 1).max(0)) as i64 * 65535 + ((length - 1).max(1) as i64) / 2) / (length - 1).max(1) as i64) as i32;
    (part(x, origin.0, size.0), part(y, origin.1, size.1))
}

/// Every screen of this PC: its device's name (`\\.\DISPLAY1`) and where it is on the desktop.
fn screen_rects() -> Vec<(String, RECT)> {
    unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> windows::core::BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<(String, RECT)>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut _) }.as_bool() {
            let length = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
            out.push((String::from_utf16_lossy(&info.szDevice[..length]), info.monitorInfo.rcMonitor));
        }
        true.into()
    }
    let mut out: Vec<(String, RECT)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

fn keep_inside(window: HWND) {
    unsafe {
        let (mut at, mut rect, mut corner) = (POINT::default(), RECT::default(), POINT::default());
        if GetCursorPos(&mut at).is_err() || GetClientRect(window, &mut rect).is_err() || !ClientToScreen(window, &mut corner).as_bool() {
            return;
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        if width < 2 || height < 2 {
            return;
        }
        let x = at.x.clamp(corner.x, corner.x + width - 1);
        let y = at.y.clamp(corner.y, corner.y + height - 1);
        if (x, y) != (at.x, at.y) {
            let _ = SetCursorPos(x, y);
        }
    }
}

fn input(act: &Act) -> INPUT {
    let mouse = |dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MARK } },
    };
    let keyboard = |code: u16, up: bool| {
        let mut flags: KEYBD_EVENT_FLAGS = KEYEVENTF_SCANCODE;
        if code >> 8 == 0xE0 {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: code & 0xFF, dwFlags: flags, time: 0, dwExtraInfo: MARK } },
        }
    };
    // Buttons as the page counts them: left, middle, right, back, forward.
    let button = |n: u8, down: bool| match n {
        0 => mouse(0, 0, 0, if down { MOUSEEVENTF_LEFTDOWN } else { MOUSEEVENTF_LEFTUP }),
        1 => mouse(0, 0, 0, if down { MOUSEEVENTF_MIDDLEDOWN } else { MOUSEEVENTF_MIDDLEUP }),
        2 => mouse(0, 0, 0, if down { MOUSEEVENTF_RIGHTDOWN } else { MOUSEEVENTF_RIGHTUP }),
        n => mouse(0, 0, if n == 3 { 1 } else { 2 }, if down { MOUSEEVENTF_XDOWN } else { MOUSEEVENTF_XUP }),
    };
    match *act {
        Act::Move(dx, dy) => mouse(dx, dy, 0, MOUSEEVENTF_MOVE),
        Act::MoveTo(x, y) => {
            let metric = |m| unsafe { GetSystemMetrics(m) };
            let (ax, ay) = of_desktop(x, y, (metric(SM_XVIRTUALSCREEN), metric(SM_YVIRTUALSCREEN)), (metric(SM_CXVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN)));
            mouse(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)
        }
        // A place on a picture is made a place on the desktop before it gets here (`Game::placed`).
        Act::Point(..) => mouse(0, 0, 0, MOUSEEVENTF_MOVE),
        Act::Wheel(by) => mouse(0, 0, by, MOUSEEVENTF_WHEEL),
        Act::SideWheel(by) => mouse(0, 0, by, MOUSEEVENTF_HWHEEL),
        Act::Down(Held::Key(code)) => keyboard(code, false),
        Act::Up(Held::Key(code)) => keyboard(code, true),
        Act::Down(Held::Button(n)) => button(n, true),
        Act::Up(Held::Button(n)) => button(n, false),
    }
}

/// While a game share runs: the app's window is found again now and then, everything a
/// person who went quiet holds is let go, and so is everything when the app leaves the front.
///
/// The window is looked for with the share unlocked. The search asks things of every
/// window on the PC and takes a few milliseconds; with the share locked, input would wait
/// behind it, and so would anything else that reads the share.
fn watch() {
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = thread::Builder::new().name("game share".into()).spawn(|| {
        loop {
            thread::sleep(Duration::from_millis(150));
            let search = match GAME.lock().unwrap().as_ref() {
                Some(g) => g.search(Instant::now()),
                None => {
                    WATCHING.store(false, Ordering::SeqCst);
                    return;
                }
            };
            let found = search.map(|(exe, title)| {
                let window = crate::studio::find_window(&exe, &title);
                ((exe, title), window)
            });
            let mut game = GAME.lock().unwrap();
            let Some(g) = game.as_mut() else {
                WATCHING.store(false, Ordering::SeqCst);
                return;
            };
            let now = Instant::now();
            // Another share may have begun meanwhile: a window is kept only for the app it was looked for.
            if let Some((app, window)) = found
                && g.app.as_ref() == Some(&app)
            {
                g.window = window;
                g.looked = Some(now);
            }
            let (front, _) = g.in_front();
            let acts = if front { g.inputs.quiet(now, QUIET) } else { g.inputs.release_all() };
            g.front = front;
            if g.controller == Controller::Keyboard {
                inject(&acts, None);
            }
            // The plugin that makes the controllers was turned off, or its program stopped: they are gone.
            let lost = g.pads.as_ref().and_then(|pads| match &pads.maker {
                Maker::Program(c) if !c.running() => Some("The program that makes controllers stopped."),
                Maker::Program(_) if !crate::plugins::controller_usable(&pads.part) => Some("The plugin that makes controllers was turned off."),
                _ => None,
            });
            if let Some(why) = lost {
                if let Some(mut pads) = g.pads.take() {
                    pads.problem = Some(why.to_string());
                    g.lost = pads.problem.clone();
                }
            }
            g.sync_pads(front);
        }
    });
    if spawned.is_err() {
        WATCHING.store(false, Ordering::SeqCst);
    }
}

/// Whether this PC can make controllers for a game share, and with which plugin.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerSupport {
    available: bool,
    plugin: Option<String>,
    problem: Option<String>,
}

#[tauri::command(async)]
pub fn game_controllers() -> ControllerSupport {
    let maker = crate::plugins::controller_maker();
    ControllerSupport {
        available: maker.is_some() || dry(),
        plugin: maker.map(|(_, name)| name),
        problem: None,
    }
}

/// A debug build told to hand nothing to Windows and make no controllers: what would be
/// done is only counted (`game_status`), for trying the whole path without touching the PC.
fn dry() -> bool {
    crate::dev_var("AW_GAME_DRY").is_some()
}

/// What a game share is of.
#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Target {
    /// One application: the window `source` shows.
    App { source: SourceRef },
    /// Remote desktop: these screens, each with the channel that shows it.
    Desktop { screens: Vec<Screen> },
    /// Nothing: the picture comes some other way.
    Controls,
}

#[derive(serde::Deserialize)]
pub struct Screen {
    channel: u32,
    device: String,
}

/// Starts taking input: for an application (only while it is in front), for the screens of
/// a remote desktop, or for whatever is in front (controls only). Nobody's input is on
/// until the host switches it on. With a controller asked for, the plugin that makes
/// controllers is started; `emulate` says whether a controller of another kind is made the
/// kind chosen.
///
/// None of these commands runs on the app's main thread (`async`): they wait for the
/// share's lock, and the thread that draws the window must never wait for anything.
#[tauri::command(async)]
pub fn game_start(target: Target, controller: Controller, emulate: Option<bool>) -> Result<(), String> {
    let pads = match controller {
        Controller::Keyboard => None,
        _ if dry() => Some(Pads::new("dry/dry".into(), Maker::Dry)),
        _ => {
            let (part, program) = crate::plugins::start_controllers()?;
            Some(Pads::new(part, Maker::Program(program)))
        }
    };
    let (app, screens) = match target {
        Target::App { source: SourceRef::Window { exe, title, .. } } => (Some((exe, title)), Vec::new()),
        Target::App { .. } => return Err("A game share shows one application.".into()),
        Target::Desktop { screens } if screens.is_empty() || screens.len() > crate::studio::MAX_CHANNELS => return Err("A remote desktop shares at least one screen.".into()),
        Target::Desktop { screens } => (None, screens.into_iter().map(|s| (s.channel, s.device)).collect()),
        Target::Controls => (None, Vec::new()),
    };
    let desktop = !screens.is_empty();
    // The app's window, found before the share is locked; the watching thread finds it again.
    let window = app.as_ref().and_then(|(exe, title)| crate::studio::find_window(exe, title));
    let looked = app.is_some().then(Instant::now);
    let mut game = GAME.lock().unwrap();
    let acts = game.as_mut().map(|g| g.inputs.release_all()).unwrap_or_default();
    inject(&acts, None);
    *game = Some(Game { controller, emulate: emulate.unwrap_or(true), shared: false, pads, lost: None, app, screens, places: Vec::new(), measured: None, allowed: HashSet::new(), inputs: Inputs { desktop, ..Inputs::default() }, window, looked, front: false });
    drop(game);
    watch();
    Ok(())
}

/// Stops taking input; whatever anyone held is let go.
#[tauri::command(async)]
pub fn game_stop() {
    let ended = GAME.lock().unwrap().take();
    if let Some(mut g) = ended {
        inject(&g.inputs.release_all(), None);
    }
}

/// Switches a person's input on or off. Off lets go of what they hold.
#[tauri::command(async)]
pub fn game_allow(peer: String, on: bool) -> Result<(), String> {
    let mut game = GAME.lock().unwrap();
    let g = game.as_mut().ok_or("No game is shared.")?;
    if on {
        g.allowed.insert(peer);
    } else {
        g.allowed.remove(&peer);
        let acts = g.inputs.release(&peer);
        if g.controller == Controller::Keyboard {
            inject(&acts, None);
        }
    }
    let front = g.front;
    g.sync_pads(front);
    Ok(())
}

/// Everyone plays as one controller, or each as their own.
#[tauri::command(async)]
pub fn game_shared(on: bool) -> Result<(), String> {
    let mut game = GAME.lock().unwrap();
    let g = game.as_mut().ok_or("No game is shared.")?;
    g.shared = on;
    let front = g.front;
    g.sync_pads(front);
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStatus {
    active: bool,
    controller: Option<Controller>,
    /// Input waits: the app shared is not in front.
    paused: bool,
    /// How many presses and moves were handed to Windows since the app started.
    injected: u64,
    /// The controllers there are now, by kind.
    pads: Vec<PadKind>,
    /// What is wrong with the controllers, if anything is.
    problem: Option<String>,
}

#[tauri::command(async)]
pub fn game_status() -> GameStatus {
    let game = GAME.lock().unwrap();
    GameStatus {
        active: game.is_some(),
        controller: game.as_ref().map(|g| g.controller),
        paused: game.as_ref().is_some_and(|g| g.app.is_some() && !g.front),
        injected: INJECTED.load(Ordering::Relaxed),
        pads: game.as_ref().and_then(|g| g.pads.as_ref()).map(Pads::kinds).unwrap_or_default(),
        problem: game.as_ref().and_then(|g| g.pads.as_ref().and_then(|p| p.problem.clone()).or_else(|| g.lost.clone())),
    }
}

/// One packet of a person's input, as their page sent it and this PC's page passed it on.
/// Header `x-peer` names the person: the page knows whose connection it came on. Anything
/// not let in is dropped without a word; this is called hundreds of times a second.
#[tauri::command(async)]
pub fn game_input(request: Request<'_>) {
    let Some(peer) = request.headers().get("x-peer").and_then(|v| v.to_str().ok()) else {
        return;
    };
    let InvokeBody::Raw(bytes) = request.body() else {
        return;
    };
    let Some(packet) = parse(bytes) else {
        return;
    };
    let mut game = GAME.lock().unwrap();
    let Some(g) = game.as_mut() else {
        return;
    };
    if !g.allowed.contains(peer) {
        return;
    }
    let now = Instant::now();
    let (front, window) = g.in_front();
    g.front = front;
    let acts = g.inputs.take(peer, &packet, now);
    if g.controller != Controller::Keyboard {
        // Controllers were asked for: the keyboard and mouse are not passed on.
        g.inputs.release_all();
        g.sync_pads(front);
    } else if front {
        let acts = g.placed(acts, now);
        inject(&acts, window);
    } else {
        // Not handed over, so nothing is held: when the app is back in front, no key is stuck down.
        let acts = g.inputs.release_all();
        inject(&acts, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(run: u32, number: u32, at: (i32, i32), wheel: (i32, i32), newest: u32, events: &[(u8, u16)]) -> Vec<u8> {
        let mut out = vec![3u8];
        out.extend_from_slice(&run.to_le_bytes());
        out.extend_from_slice(&number.to_le_bytes());
        for v in [at.0, at.1, wheel.0, wheel.1] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&newest.to_le_bytes());
        out.push(events.len() as u8);
        for (kind, code) in events {
            out.push(*kind);
            out.extend_from_slice(&code.to_le_bytes());
        }
        out.extend_from_slice(&[0u8; 16 + 10]);
        out
    }

    /// A packet that points at a place on a channel's picture.
    fn pointing(run: u32, number: u32, channel: u32, x: u16, y: u16, newest: u32, events: &[(u8, u16)]) -> Packet {
        let mut b = bytes(run, number, (0, 0), (0, 0), newest, events);
        let at = b.len() - 10;
        b[at] = 1;
        b[at + 2..at + 4].copy_from_slice(&x.to_le_bytes());
        b[at + 4..at + 6].copy_from_slice(&y.to_le_bytes());
        b[at + 6..at + 10].copy_from_slice(&channel.to_le_bytes());
        parse(&b).unwrap()
    }

    #[test]
    fn remote_desktop_points_at_places_and_passes_the_windows_keys() {
        let now = Instant::now();
        let win = Held::Key(0xE05B);
        // In a game: the Windows key is not passed on, and pointing at a place is nothing.
        let mut inputs = Inputs::default();
        assert!(inputs.take("a", &pointing(1, 1, 7, 100, 200, 2, &[(1, 0xE05B), (2, 0xE05B)]), now).is_empty());
        assert!(inputs.held.is_empty());
        // In remote desktop both are, the place first, and only when it is another place.
        let mut inputs = Inputs { desktop: true, ..Inputs::default() };
        assert_eq!(inputs.take("a", &pointing(1, 1, 7, 100, 200, 1, &[(1, 0xE05B)]), now), [Act::Point(7, 100, 200), Act::Down(win)]);
        assert_eq!(inputs.take("a", &pointing(1, 2, 7, 100, 200, 2, &[(1, 0xE05B), (2, 0xE05B)]), now), [Act::Up(win)]);
        assert_eq!(inputs.take("a", &pointing(1, 3, 8, 100, 200, 2, &[]), now), [Act::Point(8, 100, 200)]);

        // A place on a picture is a place on the screen that channel shows.
        let screen = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        assert_eq!(within(screen, 0, 0), (-1920, 0));
        assert_eq!(within(screen, 65535, 65535), (-1, 1079));
        assert_eq!(within(screen, 32768, 32768), (-960, 540));
        let mut g = game(Controller::Keyboard, true);
        g.screens = vec![(7, "one".into())];
        g.places = vec![(7, screen)];
        g.measured = Some(now);
        assert_eq!(g.placed(vec![Act::Point(7, 65535, 0), Act::Down(W), Act::Point(9, 1, 1)], now), [Act::MoveTo(-1, 0), Act::Down(W)]);
        // And that place as Windows counts the whole desktop: two screens side by side, the left one first.
        let (origin, size) = ((-1920, 0), (1920 + 2560, 1440));
        assert_eq!(of_desktop(-1920, 0, origin, size), (0, 0));
        assert_eq!(of_desktop(2559, 1439, origin, size), (65535, 65535));
        assert_eq!(of_desktop(0, 720, origin, size).0, (1920.0f64 * 65535.0 / 4479.0).round() as i32);
        // Outside the desktop is its edge.
        assert_eq!(of_desktop(-5000, 9000, origin, size), (0, 65535));
        let mi = unsafe { input(&Act::MoveTo(0, 0)).Anonymous.mi };
        assert_eq!(mi.dwFlags, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
        // Every screen of this PC is found with a place of its own.
        let found = screen_rects();
        assert!(!found.is_empty() && found.iter().all(|(name, r)| name.starts_with(r"\\.\") && r.right > r.left && r.bottom > r.top), "{found:?}");
    }

    /// A packet with a controller in it: its kind, buttons and left stick.
    fn with_pad(run: u32, number: u32, kind: u8, buttons: u32, lx: i16) -> Packet {
        let mut b = bytes(run, number, (0, 0), (0, 0), 0, &[]);
        let at = b.len() - 26;
        b[at] = kind;
        b[at + 2..at + 6].copy_from_slice(&buttons.to_le_bytes());
        b[at + 7] = 9;
        b[at + 8..at + 10].copy_from_slice(&lx.to_le_bytes());
        parse(&b).unwrap()
    }

    fn game(controller: Controller, emulate: bool) -> Game {
        Game {
            controller,
            emulate,
            shared: false,
            pads: Some(Pads::new("dry/dry".into(), Maker::Dry)),
            lost: None,
            app: None,
            screens: Vec::new(),
            places: Vec::new(),
            measured: None,
            allowed: ["a", "b", "c"].iter().map(|s| s.to_string()).collect(),
            inputs: Inputs::default(),
            window: None,
            looked: None,
            front: true,
        }
    }

    #[test]
    fn each_person_is_a_controller_of_the_kind_asked_for_or_their_own() {
        let now = Instant::now();
        let mut g = game(Controller::Xbox, true);
        g.inputs.take("a", &with_pad(1, 1, 2, 0b1, 100), now);
        g.inputs.take("b", &with_pad(1, 1, 1, 0b10, -200), now);
        // Someone with the keyboard only is no controller; someone not switched on neither.
        g.inputs.take("c", &packet(1, 1, (0, 0), 0, &[]), now);
        g.inputs.take("z", &with_pad(1, 1, 1, 0b1, 0), now);
        let wanted = g.wanted_pads(true);
        assert_eq!(wanted.len(), 2);
        assert_eq!((wanted[0].0.as_deref(), wanted[0].1, wanted[0].2.buttons, wanted[0].2.lx, wanted[0].2.rt), (Some("a"), PadKind::Xbox, 0b1, 100, 9));
        assert_eq!((wanted[1].0.as_deref(), wanted[1].1, wanted[1].2.buttons), (Some("b"), PadKind::Xbox, 0b10));
        // Passed through: each the kind they hold; another kind is the one chosen.
        g.emulate = false;
        g.inputs.take("c", &with_pad(1, 2, 3, 0, 0), now);
        let kinds: Vec<PadKind> = g.wanted_pads(true).iter().map(|w| w.1).collect();
        assert_eq!(kinds, [PadKind::Playstation, PadKind::Xbox, PadKind::Xbox]);
        // Not in front: they stay, at rest.
        assert!(g.wanted_pads(false).iter().all(|w| w.2 == Report::default()));
        // Everyone as one: the buttons of all, each stick as far as whoever pushes it most.
        g.shared = true;
        let one = g.wanted_pads(true);
        assert_eq!(one.len(), 1);
        assert_eq!((one[0].0.as_deref(), one[0].1, one[0].2.buttons, one[0].2.lx), (None, PadKind::Xbox, 0b11, -200));
        // Gone quiet: their controller stays and is at rest.
        g.shared = false;
        g.inputs.quiet(now + QUIET, QUIET);
        let quiet = g.wanted_pads(true);
        assert_eq!(quiet.len(), 3);
        assert!(quiet.iter().all(|w| w.2 == Report::default()));
        // Switched off: it goes.
        g.allowed.remove("a");
        g.inputs.release("a");
        assert_eq!(g.wanted_pads(true).len(), 2);
    }

    #[test]
    fn controllers_are_made_told_and_taken_away_as_few_times_as_it_takes() {
        let mut pads = Pads::new("dry/dry".into(), Maker::Dry);
        let before = INJECTED.load(Ordering::Relaxed);
        let done = || INJECTED.load(Ordering::Relaxed);
        let stand = Report { buttons: 1, ..Report::default() };
        let a = |r: Report| (Some("a".to_string()), PadKind::Xbox, r);
        // Made, and told how it stands.
        pads.set(&[a(stand)]);
        assert_eq!((pads.kinds(), done() - before >= 2), (vec![PadKind::Xbox], true));
        assert_eq!(pads.slots[0].as_ref().unwrap().told, stand);
        // The same again: nothing is said. (Other tests count too, so only the slots are looked at.)
        pads.set(&[a(stand)]);
        assert_eq!(pads.slots.iter().flatten().count(), 1);
        // Another kind is another controller, in the same place.
        pads.set(&[(Some("a".to_string()), PadKind::Playstation, stand)]);
        assert_eq!(pads.kinds(), [PadKind::Playstation]);
        // More people than controllers: four are made, and it says so.
        let many: Vec<_> = (0..5).map(|i| (Some(format!("p{i}")), PadKind::Xbox, Report::default())).collect();
        pads.set(&many);
        assert_eq!(pads.kinds().len(), MOST_PADS);
        assert!(pads.problem.as_deref().is_some_and(|p| p.contains("up to 4")));
        pads.set(&[]);
        assert!(pads.kinds().is_empty() && pads.problem.is_none());
        assert_eq!(together([Report { lx: 5, ly: -9, lt: 3, ..Report::default() }, Report { lx: -7, ly: 2, rt: 8, buttons: 4, ..Report::default() }].into_iter()), Report { buttons: 4, lt: 3, rt: 8, lx: -7, ly: -9, rx: 0, ry: 0 });
    }

    fn packet(run: u32, number: u32, at: (i32, i32), newest: u32, events: &[(u8, u16)]) -> Packet {
        parse(&bytes(run, number, at, (0, 0), newest, events)).unwrap()
    }

    const W: Held = Held::Key(0x11);
    const UP: Held = Held::Key(0xE048);

    #[test]
    fn a_packet_is_read_whole_or_not_at_all() {
        let p = parse(&bytes(7, 3, (10, -4), (120, 0), 2, &[(1, 0x11), (3, 0)])).unwrap();
        assert_eq!((p.run, p.number, p.x, p.y, p.wheel, p.newest), (7, 3, 10, -4, 120, 2));
        assert_eq!(p.events, [(true, W), (true, Held::Button(0))]);
        // A key that is none, a button there is not, a kind there is not.
        for bad in [(1u8, 0u16), (1, 0x80), (1, 0x1211), (3, 5), (9, 1)] {
            assert_eq!(parse(&bytes(1, 1, (0, 0), (0, 0), 1, &[bad])), None, "{bad:?}");
        }
        let whole = bytes(1, 1, (0, 0), (0, 0), 1, &[(1, 0x11)]);
        assert_eq!(parse(&whole[..whole.len() - 1]), None);
        assert_eq!(parse(&[whole.clone(), vec![0]].concat()), None);
        assert_eq!(parse(&[2u8; 56]), None);
        assert_eq!(p.point, None);
        assert_eq!(pointing(1, 1, 4, 9, 65535, 0, &[]).point, Some((4, 9, 65535)));
        assert_eq!(p.pad, None);
        // A controller: its kind, its buttons (only those there are), its trigger and stick.
        let pad = with_pad(1, 1, 2, 0xFFFF_FFFF, -300).pad.unwrap();
        assert_eq!((pad.kind, pad.report.buttons, pad.report.rt, pad.report.lx), (2, 0x3_FFFF, 9, -300));
        let mut odd = whole.clone();
        let at = odd.len() - 26;
        odd[at] = 4;
        assert_eq!(parse(&odd), None);
        assert_eq!(parse(&bytes(1, 1, (0, 0), (0, 0), 1, &[(1, 0x11); MOST_EVENTS + 1])), None);
    }

    #[test]
    fn what_a_lost_packet_carried_is_made_up_by_the_next() {
        let mut inputs = Inputs::default();
        let now = Instant::now();
        assert_eq!(inputs.take("a", &packet(1, 1, (5, 0), 0, &[]), now), [Act::Move(5, 0)]);
        // Packets 2 and 3 never came: W went down and up again, the mouse moved on.
        let late = packet(1, 4, (12, -3), 3, &[(1, 0x11), (2, 0x11), (1, 0xE048)]);
        assert_eq!(inputs.take("a", &late, now), [Act::Move(7, -3), Act::Down(W), Act::Up(W), Act::Down(UP)]);
        // One that comes after a newer one gives nothing, and the same one twice neither.
        assert!(inputs.take("a", &packet(1, 3, (9, 0), 2, &[(1, 0x11), (2, 0x11)]), now).is_empty());
        assert!(inputs.take("a", &late, now).is_empty());
        // Only what is new in the next: the presses it repeats were done already.
        let next = packet(1, 5, (12, -3), 4, &[(2, 0x11), (1, 0xE048), (2, 0xE048)]);
        assert_eq!(inputs.take("a", &next, now), [Act::Up(UP)]);
        assert!(inputs.held.is_empty());
    }

    #[test]
    fn a_key_two_people_hold_stays_down_until_both_let_go() {
        let mut inputs = Inputs::default();
        let now = Instant::now();
        assert_eq!(inputs.take("a", &packet(1, 1, (0, 0), 1, &[(1, 0x11)]), now), [Act::Down(W)]);
        assert!(inputs.take("b", &packet(9, 1, (0, 0), 1, &[(1, 0x11)]), now).is_empty());
        // The keyboard repeating for the one who holds it is passed on.
        assert_eq!(inputs.take("a", &packet(1, 2, (0, 0), 2, &[(1, 0x11)]), now), [Act::Down(W)]);
        assert!(inputs.take("a", &packet(1, 3, (0, 0), 3, &[(2, 0x11)]), now).is_empty());
        assert_eq!(inputs.take("b", &packet(9, 2, (0, 0), 2, &[(2, 0x11)]), now), [Act::Up(W)]);
        // Let go of what was never held: nothing.
        assert!(inputs.take("b", &packet(9, 3, (0, 0), 3, &[(2, 0x11)]), now).is_empty());
    }

    #[test]
    fn what_someone_holds_is_let_go_when_they_stop() {
        let mut inputs = Inputs::default();
        let now = Instant::now();
        inputs.take("a", &packet(1, 1, (40, 40), 2, &[(1, 0x11), (3, 0)]), now);
        inputs.take("b", &packet(1, 1, (0, 0), 1, &[(1, 0x11)]), now);
        // Switched off: the button goes up; the key stays, as b holds it too.
        assert_eq!(inputs.release("a"), [Act::Up(Held::Button(0))]);
        // b says nothing for too long.
        assert!(inputs.quiet(now + Duration::from_millis(100), QUIET).is_empty());
        assert_eq!(inputs.quiet(now + QUIET, QUIET), [Act::Up(W)]);
        assert!(inputs.held.is_empty());
        // b carries on from where they were: no jump, and the key is theirs to press again.
        assert_eq!(inputs.take("b", &packet(1, 2, (3, 0), 2, &[(1, 0x11), (1, 0x11)]), now + QUIET), [Act::Move(3, 0), Act::Down(W)]);
        // b begins again (another run): what they held goes up, and they count from nothing.
        assert_eq!(inputs.take("b", &packet(2, 1, (2, 2), 0, &[]), now + QUIET), [Act::Up(W), Act::Move(2, 2)]);
        // Everything at once, as when the app leaves the front.
        inputs.take("b", &packet(2, 2, (2, 2), 1, &[(3, 2)]), now + QUIET);
        assert_eq!(inputs.release_all(), [Act::Up(Held::Button(2))]);
    }

    #[test]
    fn a_count_that_jumps_is_not_a_move() {
        let mut inputs = Inputs::default();
        let now = Instant::now();
        assert!(inputs.take("a", &packet(1, 1, (MOST_MOVE + 1, 0), 0, &[]), now).is_empty());
        assert_eq!(inputs.take("a", &packet(1, 2, (MOST_MOVE + 4, 1), 0, &[]), now), [Act::Move(3, 1)]);
        // Totals wrap round.
        let mut inputs = Inputs::default();
        inputs.take("a", &packet(1, 1, (0, 0), 0, &[]), now);
        inputs.people.get_mut("a").unwrap().x = i32::MAX - 1;
        assert_eq!(inputs.take("a", &packet(1, 2, (i32::MIN + 2, 0), 0, &[]), now), [Act::Move(4, 0)]);
    }

    #[test]
    fn keys_and_buttons_become_the_inputs_windows_takes() {
        let k = input(&Act::Down(UP));
        assert_eq!(k.r#type, INPUT_KEYBOARD);
        let ki = unsafe { k.Anonymous.ki };
        assert_eq!((ki.wScan, ki.wVk.0, ki.dwFlags), (0x48, 0, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY));
        let ki = unsafe { input(&Act::Up(W)).Anonymous.ki };
        assert_eq!((ki.wScan, ki.dwFlags), (0x11, KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP));
        let mi = unsafe { input(&Act::Move(-3, 9)).Anonymous.mi };
        assert_eq!((mi.dx, mi.dy, mi.dwFlags), (-3, 9, MOUSEEVENTF_MOVE));
        let mi = unsafe { input(&Act::Wheel(-120)).Anonymous.mi };
        assert_eq!((mi.mouseData as i32, mi.dwFlags), (-120, MOUSEEVENTF_WHEEL));
        let mi = unsafe { input(&Act::Down(Held::Button(4))).Anonymous.mi };
        assert_eq!((mi.mouseData, mi.dwFlags), (2, MOUSEEVENTF_XDOWN));
        let mi = unsafe { input(&Act::Up(Held::Button(2))).Anonymous.mi };
        assert_eq!(mi.dwFlags, MOUSEEVENTF_RIGHTUP);
    }

    /// Presses and lets go of F24, a key nothing uses, and moves the mouse by nothing: the
    /// one test that hands anything to Windows.
    /// Run: cargo test -p anchor-watch windows_takes -- --ignored
    #[test]
    #[ignore = "sends a key press (F24) to whatever is in front"]
    fn windows_takes_what_is_sent() {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F24};
        let down = [Act::Move(0, 0), Act::Down(Held::Key(0x76))].map(|a| input(&a));
        assert_eq!(unsafe { SendInput(&down, size_of::<INPUT>() as i32) }, 2);
        thread::sleep(Duration::from_millis(30));
        let held = unsafe { GetAsyncKeyState(VK_F24.0 as i32) } as u16 & 0x8000 != 0;
        let up = [input(&Act::Up(Held::Key(0x76)))];
        assert_eq!(unsafe { SendInput(&up, size_of::<INPUT>() as i32) }, 1);
        thread::sleep(Duration::from_millis(30));
        let after = unsafe { GetAsyncKeyState(VK_F24.0 as i32) } as u16 & 0x8000 != 0;
        assert!(held && !after, "held {held}, after {after}");
    }
}
