//! Lua configuration: typed options, key mappings, and P1.2 autocmds (ADR-0024).

use crate::editor::{Key, Mode};
use mlua::{ChunkMode, Function, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
use std::{
    cell::{Cell, RefCell},
    fs, io,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

/// About a tenth of a second for each file, and a hundredth for each callback.
const FILE_INSTRUCTIONS: u64 = 20_000_000;
const CALLBACK_INSTRUCTIONS: u64 = 2_000_000;
/// Far less than the time after which the UI restarts a silent core.
const MAX_TIME: Duration = Duration::from_secs(1);
/// Small, because each instruction can be a call that copies or sorts much.
const HOOK_INTERVAL: u32 = 100;
const MAX_MEMORY: usize = 64 * 1024 * 1024;
const MAX_TABSTOP: i64 = 16;
const MAX_AUTOSAVE_MS: i64 = 60_000;
/// Bounds the commands and messages one file or callback can produce.
const MAX_OUTPUTS: usize = 64;
const MAX_CONSECUTIVE_ERRORS: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    pub tabstop: usize,
    pub expandtab: bool,
    pub number: bool,
    /// Milliseconds without a change before files are saved; 0 is never.
    pub autosave: u64,
    leader: char,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tabstop: 4,
            expandtab: true,
            number: false,
            autosave: 0,
            leader: ' ',
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    ConfigLoaded,
    BufOpen,
    BufWritePre,
    BufWritePost,
    BufClose,
    ModeChanged,
}

impl Event {
    const ALL: [Self; 6] = [
        Self::ConfigLoaded,
        Self::BufOpen,
        Self::BufWritePre,
        Self::BufWritePost,
        Self::BufClose,
        Self::ModeChanged,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::ConfigLoaded => "ConfigLoaded",
            Self::BufOpen => "BufOpen",
            Self::BufWritePre => "BufWritePre",
            Self::BufWritePost => "BufWritePost",
            Self::BufClose => "BufClose",
            Self::ModeChanged => "ModeChanged",
        }
    }
}

/// An event with what its handlers are told.
#[derive(Clone, Debug)]
pub struct Raised {
    pub event: Event,
    pub buffer: Option<usize>,
    pub path: Option<PathBuf>,
    /// The old and new mode.
    pub modes: Option<(Mode, Mode)>,
}

/// What Lua code asked the editor to do, in order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Output {
    Command(String),
    Message(String),
}

#[derive(Clone, Debug)]
pub enum Action {
    Keys(Vec<Key>),
    Call(Function),
}

#[derive(Debug)]
pub enum Lookup {
    None,
    /// More keys could complete a mapping.
    Partial,
    Found(Action),
}

struct Mapping {
    mode: MapMode,
    keys: Vec<Key>,
    action: Action,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MapMode {
    Normal,
    Insert,
    Visual,
}

struct Handler {
    event: Event,
    pattern: Option<String>,
    call: Function,
    errors: u8,
}

/// State shared with the functions Lua calls. Never borrowed while Lua runs.
#[derive(Default)]
struct Shared {
    options: Options,
    mappings: Vec<Mapping>,
    handlers: Vec<Handler>,
    outputs: Vec<Output>,
}

/// The loaded configuration. Without a configuration directory it has defaults and no Lua state.
#[derive(Default)]
pub struct Config {
    directory: Option<PathBuf>,
    shared: Rc<RefCell<Shared>>,
    lua: Option<Lua>,
    limit: Rc<Limit>,
}

impl Config {
    /// Loads every file it can. Problems become messages in `take_outputs`.
    pub fn load(directory: Option<PathBuf>) -> Self {
        let mut config = Self {
            directory,
            ..Self::default()
        };
        let Some(directory) = config.directory.clone().filter(|path| path.is_dir()) else {
            return config;
        };
        match create_state(&config.shared, &config.limit) {
            Ok(lua) => config.lua = Some(lua),
            Err(error) => {
                config.report(format!("no Lua configuration: {}", describe(&error)));
                return config;
            }
        }
        let mut files = [
            "init.lua",
            "config/options.lua",
            "config/keymaps.lua",
            "config/autocmds.lua",
        ]
        .map(str::to_owned)
        .to_vec();
        match overrides(&directory.join("after")) {
            Ok(names) => files.extend(names),
            Err(error) => config.report(format!("after: {error}")),
        }
        for name in files {
            config.run_file(&directory, &name);
        }
        config
    }

    pub fn reload(&self) -> Self {
        Self::load(self.directory.clone())
    }

    pub fn options(&self) -> Options {
        self.shared.borrow().options
    }

    pub fn take_outputs(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.shared.borrow_mut().outputs)
    }

    pub fn lookup(&self, mode: Mode, keys: &[Key]) -> Lookup {
        let mode = match mode {
            Mode::Normal => MapMode::Normal,
            Mode::Insert => MapMode::Insert,
            Mode::Visual | Mode::VisualLine => MapMode::Visual,
            Mode::Command | Mode::Terminal => return Lookup::None,
        };
        let shared = self.shared.borrow();
        let found = shared
            .mappings
            .iter()
            .find(|mapping| mapping.mode == mode && mapping.keys.starts_with(keys));
        match found {
            Some(mapping) if mapping.keys.len() == keys.len() => {
                Lookup::Found(mapping.action.clone())
            }
            Some(_) => Lookup::Partial,
            None => Lookup::None,
        }
    }

    pub fn call(&mut self, function: &Function) {
        self.limit.start(CALLBACK_INSTRUCTIONS);
        if let Err(error) = function.call::<()>(()) {
            self.report(self.limit.describe(&error));
        }
    }

    pub fn handles(&self, event: Event) -> bool {
        let shared = self.shared.borrow();
        shared.handlers.iter().any(|h| h.event == event)
    }

    /// Runs the handlers of an event. Returns why a `BufWritePre` handler stopped the save.
    pub fn raise(&mut self, raised: &Raised) -> Option<String> {
        let mut canceled = None;
        // Handlers added by a handler wait for the next event.
        let count = self.shared.borrow().handlers.len();
        for index in 0..count {
            let call = {
                let shared = self.shared.borrow();
                let handler = &shared.handlers[index];
                if !handler.accepts(raised) {
                    continue;
                }
                handler.call.clone()
            };
            self.limit.start(CALLBACK_INSTRUCTIONS);
            let result = self
                .describe_event(raised)
                .and_then(|event| call.call::<(Value, Value)>(event));
            let errors = match &result {
                Ok(_) => 0,
                Err(_) => self.shared.borrow().handlers[index].errors + 1,
            };
            self.shared.borrow_mut().handlers[index].errors = errors;
            match result {
                Ok((Value::Boolean(false), reason)) if raised.event == Event::BufWritePre => {
                    let given = match reason {
                        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
                            reason.to_string().ok()
                        }
                        _ => None,
                    };
                    canceled.get_or_insert_with(|| {
                        given.unwrap_or_else(|| "a BufWritePre handler refused".to_owned())
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    let disabled = if errors == MAX_CONSECUTIVE_ERRORS {
                        " (handler disabled until :reload)"
                    } else {
                        ""
                    };
                    let name = raised.event.name();
                    self.report(format!("{name}: {}{disabled}", self.limit.describe(&error)));
                }
            }
        }
        canceled
    }

    fn describe_event(&self, raised: &Raised) -> mlua::Result<Option<Table>> {
        let Some(lua) = &self.lua else {
            return Ok(None);
        };
        let table = lua.create_table()?;
        table.set("event", raised.event.name())?;
        table.set("buf", raised.buffer)?;
        let path = raised.path.as_ref().map(|path| path.display().to_string());
        table.set("path", path)?;
        if let Some((from, to)) = raised.modes {
            table.set("from", mode_name(from))?;
            table.set("to", mode_name(to))?;
        }
        Ok(Some(table))
    }

    fn run_file(&mut self, directory: &Path, name: &str) {
        let text = match fs::read_to_string(directory.join(name)) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => return self.report(format!("{name}: {error}")),
        };
        let Some(lua) = &self.lua else { return };
        self.limit.start(FILE_INSTRUCTIONS);
        // Precompiled chunks could break the memory safety of the Lua state.
        let chunk = lua.load(text).set_name(format!("@{name}"));
        if let Err(error) = chunk.set_mode(ChunkMode::Text).exec() {
            let problem = self.limit.describe(&error);
            self.report(match error {
                // Lua does not say where that was.
                mlua::Error::MemoryError(_) => format!("{name}: {problem}"),
                _ => problem,
            });
        }
    }

    fn report(&mut self, message: String) {
        // Errors are kept even when a callback used up its outputs.
        let mut shared = self.shared.borrow_mut();
        shared.outputs.push(Output::Message(message));
    }
}

impl Handler {
    fn accepts(&self, raised: &Raised) -> bool {
        let name = raised.path.as_ref().and_then(|path| path.file_name());
        self.event == raised.event
            && self.errors < MAX_CONSECUTIVE_ERRORS
            && self.pattern.as_ref().is_none_or(|pattern| {
                name.is_some_and(|name| matches_pattern(pattern, &name.to_string_lossy()))
            })
    }
}

pub fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Normal => "normal",
        Mode::Insert => "insert",
        Mode::Visual => "visual",
        Mode::VisualLine => "visual_line",
        Mode::Command => "command",
        Mode::Terminal => "terminal",
    }
}

/// The names of `after/*.lua` in order, relative to the configuration directory.
fn overrides(directory: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.ends_with(".lua") {
            names.push(format!("after/{name}"));
        }
    }
    names.sort();
    Ok(names)
}

/// What one file or one callback may still use. Few instructions can take long, for example when
/// each copies a long string, so the time counts too.
struct Limit {
    instructions: Cell<u64>,
    until: Cell<Instant>,
    /// Where the code was when it had used up everything.
    place: RefCell<String>,
}

impl Default for Limit {
    fn default() -> Self {
        Self {
            instructions: Cell::new(0),
            until: Cell::new(Instant::now()),
            place: RefCell::default(),
        }
    }
}

impl Limit {
    fn start(&self, instructions: u64) {
        self.instructions.set(instructions);
        self.until.set(Instant::now() + MAX_TIME);
    }

    fn count(&self, instructions: u64) {
        let left = self.instructions.get().saturating_sub(instructions);
        let is_late = Instant::now() >= self.until.get();
        self.instructions.set(if is_late { 0 } else { left });
    }

    fn is_used_up(&self) -> bool {
        self.instructions.get() == 0
    }

    /// The innermost place in the configuration, for the report.
    fn remember_place(&self, lua: &Lua) {
        let mut place = String::new();
        let mut level = 0;
        while place.is_empty() {
            let found = lua.inspect_stack(level, |frame| {
                match (frame.source().short_src, frame.current_line()) {
                    (Some(file), Some(line)) if file != GUARDS_NAME => format!("{file}:{line}: "),
                    _ => String::new(),
                }
            });
            let Some(found) = found else { break };
            place = found;
            level += 1;
        }
        *self.place.borrow_mut() = place;
    }

    fn describe(&self, error: &mlua::Error) -> String {
        if self.is_used_up() {
            return format!("{}{LIMIT_EXCEEDED}", self.place.borrow());
        }
        describe(error)
    }
}

/// Lua lets a program catch the error of the limit, and does not count what a finalizer, a message
/// handler, or a closing variable does after that error. So the functions that allow this are replaced.
const GUARDS_NAME: &str = "nvide";
const GUARDS: &str = "
local pcall, xpcall, setmetatable, rawget, type, error, ipairs, is_used_up, check = ...
return function(...) return check(pcall(...)) end,
  function(call, handler, ...)
    local function handle(problem)
      if is_used_up() then return problem end
      return handler(problem)
    end
    return check(xpcall(call, handle, ...))
  end,
  function(object, meta)
    for _, name in ipairs({ '__gc', '__close' }) do
      if type(meta) == 'table' and rawget(meta, name) ~= nil then
        error(name .. ' is not supported', 2)
      end
    end
    return setmetatable(object, meta)
  end";

fn guard_limit(lua: &Lua, limit: &Rc<Limit>) -> mlua::Result<()> {
    let globals = lua.globals();
    let get = |name: &str| globals.get::<Value>(name);
    let left = Rc::clone(limit);
    let is_used_up = lua.create_function(move |_, ()| Ok(left.is_used_up()))?;
    let left = Rc::clone(limit);
    let check = lua.create_function(move |_, results: mlua::MultiValue| {
        if left.is_used_up() {
            return Err(limit_exceeded());
        }
        Ok(results)
    })?;
    let originals = (
        get("pcall")?,
        get("xpcall")?,
        get("setmetatable")?,
        get("rawget")?,
        get("type")?,
        get("error")?,
        get("ipairs")?,
        is_used_up,
        check,
    );
    limit.start(CALLBACK_INSTRUCTIONS);
    let (pcall, xpcall, setmetatable): (Function, Function, Function) = lua
        .load(GUARDS)
        .set_name(format!("={GUARDS_NAME}"))
        .call(originals)?;
    globals.set("pcall", pcall)?;
    globals.set("xpcall", xpcall)?;
    globals.set("setmetatable", setmetatable)
}

const LIMIT_EXCEEDED: &str = "instruction or time limit exceeded";

fn limit_exceeded() -> mlua::Error {
    mlua::Error::runtime(LIMIT_EXCEEDED)
}

fn create_state(shared: &Rc<RefCell<Shared>>, limit: &Rc<Limit>) -> mlua::Result<Lua> {
    let libraries = StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8;
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    lua.set_memory_limit(MAX_MEMORY)?;
    let left = Rc::clone(limit);
    let every = HookTriggers::new().every_nth_instruction(HOOK_INTERVAL);
    lua.set_global_hook(every, move |lua, _| {
        let was_used_up = left.is_used_up();
        left.count(HOOK_INTERVAL.into());
        if left.is_used_up() {
            if !was_used_up {
                left.remember_place(lua);
            }
            return Err(limit_exceeded());
        }
        Ok(VmState::Continue)
    })?;
    let globals = lua.globals();
    for name in ["dofile", "load", "loadfile", "require"] {
        globals.set(name, Value::Nil)?;
    }
    guard_limit(&lua, limit)?;

    let nvide = lua.create_table()?;
    nvide.set("opt", options_table(&lua, shared)?)?;
    let keymap = lua.create_table()?;
    let state = Rc::clone(shared);
    keymap.set(
        "set",
        lua.create_function(move |_, arguments| set_mapping(&state, arguments))?,
    )?;
    nvide.set("keymap", keymap)?;
    let state = Rc::clone(shared);
    nvide.set(
        "autocmd",
        lua.create_function(move |_, arguments| add_handler(&state, arguments))?,
    )?;
    let state = Rc::clone(shared);
    nvide.set(
        "cmd",
        lua.create_function(move |_, line: String| {
            let line = line.strip_prefix(':').unwrap_or(&line).trim().to_owned();
            emit(&state, Output::Command(line))
        })?,
    )?;
    globals.set("nvide", nvide)?;
    // The core has no console, so `print` shows its text in the status line.
    let state = Rc::clone(shared);
    globals.set(
        "print",
        lua.create_function(move |_, values: mlua::Variadic<Value>| {
            let words: mlua::Result<Vec<String>> = values.iter().map(Value::to_string).collect();
            emit(&state, Output::Message(words?.join(" ")))
        })?,
    )?;
    Ok(lua)
}

fn emit(shared: &RefCell<Shared>, output: Output) -> mlua::Result<()> {
    let mut shared = shared.borrow_mut();
    if shared.outputs.len() >= MAX_OUTPUTS {
        return Err(mlua::Error::runtime("too many commands and messages"));
    }
    shared.outputs.push(output);
    Ok(())
}

/// An empty table whose metatable reads and writes the typed options.
fn options_table(lua: &Lua, shared: &Rc<RefCell<Shared>>) -> mlua::Result<Table> {
    let methods = lua.create_table()?;
    let state = Rc::clone(shared);
    methods.set(
        "__index",
        lua.create_function(move |lua, (_, name): (Table, String)| {
            let options = state.borrow().options;
            match name.as_str() {
                "tabstop" => Ok(Value::Integer(options.tabstop as i64)),
                "expandtab" => Ok(Value::Boolean(options.expandtab)),
                "number" => Ok(Value::Boolean(options.number)),
                "autosave" => Ok(Value::Integer(options.autosave as i64)),
                "leader" => {
                    let leader = lua.create_string(options.leader.to_string())?;
                    Ok(Value::String(leader))
                }
                _ => Err(unknown_option(&name)),
            }
        })?,
    )?;
    let state = Rc::clone(shared);
    methods.set(
        "__newindex",
        lua.create_function(move |_, (_, name, value): (Table, String, Value)| {
            set_option(&mut state.borrow_mut().options, &name, &value)
        })?,
    )?;
    let options = lua.create_table()?;
    options.set_metatable(Some(methods))?;
    Ok(options)
}

fn unknown_option(name: &str) -> mlua::Error {
    mlua::Error::runtime(format!("unknown option {name}"))
}

fn set_option(options: &mut Options, name: &str, value: &Value) -> mlua::Result<()> {
    let boolean = || {
        value
            .as_boolean()
            .ok_or_else(|| mlua::Error::runtime(format!("{name} must be true or false")))
    };
    match name {
        "tabstop" => {
            let width = value.as_integer().filter(|n| (1..=MAX_TABSTOP).contains(n));
            options.tabstop = width.ok_or_else(|| {
                mlua::Error::runtime(format!("tabstop must be from 1 to {MAX_TABSTOP}"))
            })? as usize;
        }
        "expandtab" => options.expandtab = boolean()?,
        "number" => options.number = boolean()?,
        "autosave" => {
            let wait = value
                .as_integer()
                .filter(|n| (0..=MAX_AUTOSAVE_MS).contains(n));
            options.autosave = wait.ok_or_else(|| {
                mlua::Error::runtime(format!("autosave must be from 0 to {MAX_AUTOSAVE_MS}"))
            })? as u64;
        }
        "leader" => {
            let text = match value {
                Value::String(text) => text.to_string_lossy(),
                _ => String::new(),
            };
            let mut chars = text.chars();
            options.leader = match (chars.next(), chars.next()) {
                (Some(leader), None) => leader,
                _ => return Err(mlua::Error::runtime("leader must be one character")),
            };
        }
        _ => return Err(unknown_option(name)),
    }
    Ok(())
}

/// Refuses misspelled fields, which would otherwise be ignored.
fn check_fields(options: Option<&Table>, known: &str) -> mlua::Result<()> {
    if let Some(options) = options {
        for pair in options.pairs::<Value, Value>() {
            let name = pair?.0.to_string()?;
            if name != known {
                return Err(mlua::Error::runtime(format!("unknown field {name}")));
            }
        }
    }
    Ok(())
}

fn set_mapping(
    shared: &RefCell<Shared>,
    (mode, from, to, options): (String, String, Value, Option<Table>),
) -> mlua::Result<()> {
    check_fields(options.as_ref(), "desc")?;
    let mode = match mode.as_str() {
        "n" => MapMode::Normal,
        "i" => MapMode::Insert,
        "v" => MapMode::Visual,
        _ => return Err(mlua::Error::runtime("the mode must be n, i, or v")),
    };
    let leader = shared.borrow().options.leader;
    let keys = parse_keys(&from, leader)?;
    if keys.is_empty() {
        return Err(mlua::Error::runtime("a mapping needs at least one key"));
    }
    let action = match to {
        Value::String(text) => Action::Keys(parse_keys(&text.to_string_lossy(), leader)?),
        Value::Function(function) => Action::Call(function),
        _ => return Err(mlua::Error::runtime("map to keys or a function")),
    };
    let mappings = &mut shared.borrow_mut().mappings;
    mappings.retain(|mapping| mapping.mode != mode || mapping.keys != keys);
    // One of the two could never be typed, because no timer decides between them.
    let clash = mappings.iter().any(|mapping| {
        mapping.mode == mode && (mapping.keys.starts_with(&keys) || keys.starts_with(&mapping.keys))
    });
    if clash {
        return Err(mlua::Error::runtime(format!(
            "{from} starts another mapping or continues one"
        )));
    }
    mappings.push(Mapping { mode, keys, action });
    Ok(())
}

fn add_handler(
    shared: &RefCell<Shared>,
    (name, call, options): (String, Function, Option<Table>),
) -> mlua::Result<()> {
    check_fields(options.as_ref(), "pattern")?;
    let event = Event::ALL
        .into_iter()
        .find(|event| event.name() == name)
        .ok_or_else(|| mlua::Error::runtime(format!("unknown event {name}")))?;
    let pattern = match options {
        Some(options) => options.get("pattern")?,
        None => None,
    };
    shared.borrow_mut().handlers.push(Handler {
        event,
        pattern,
        call,
        errors: 0,
    });
    Ok(())
}

/// Reads keys such as `<leader>w`, `<C-n>`, or `:w<CR>`.
fn parse_keys(text: &str, leader: char) -> mlua::Result<Vec<Key>> {
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if c != '<' {
            keys.push(Key::Char(c));
            continue;
        }
        let Some((name, after)) = rest.split_once('>') else {
            return Err(mlua::Error::runtime(format!(
                "{text}: write < as <lt> in a mapping"
            )));
        };
        rest = after;
        let name = name.to_lowercase();
        keys.push(match name.as_str() {
            "leader" => Key::Char(leader),
            "space" => Key::Char(' '),
            "lt" => Key::Char('<'),
            "cr" | "enter" => Key::Enter,
            "esc" => Key::Escape,
            "tab" => Key::Tab,
            "bs" => Key::Backspace,
            "del" => Key::Delete,
            "left" => Key::Left,
            "right" => Key::Right,
            "up" => Key::Up,
            "down" => Key::Down,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            _ => {
                let mut letter = name.strip_prefix("c-").unwrap_or_default().chars();
                match (letter.next(), letter.next()) {
                    (Some(letter), None) => Key::Ctrl(letter),
                    _ => return Err(mlua::Error::runtime(format!("unknown key <{name}>"))),
                }
            }
        });
    }
    Ok(keys)
}

/// Whether `name` matches a pattern where `*` is any text and `?` is any character.
fn matches_pattern(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut n) = (0, 0);
    // Where to continue when the text after the last `*` does not fit.
    let mut retry = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                retry = Some((p + 1, n));
                p += 1;
            }
            Some(&c) if c == '?' || c == name[n] => {
                p += 1;
                n += 1;
            }
            _ => match retry {
                Some((after, start)) => {
                    retry = Some((after, start + 1));
                    (p, n) = (after, start + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// One line with the place in the configuration that caused the error.
fn describe(error: &mlua::Error) -> String {
    let first_line = |text: &str| text.lines().next().unwrap_or_default().to_owned();
    match error {
        mlua::Error::CallbackError { traceback, cause } => {
            let message = describe(cause);
            let place = traceback
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with('['))
                .find_map(|line| line.split_once(": in "));
            match place {
                Some((place, _)) => format!("{place}: {message}"),
                None => message,
            }
        }
        mlua::Error::RuntimeError(message) | mlua::Error::SyntaxError { message, .. } => {
            first_line(message)
        }
        error => first_line(&error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Loads files written to a new directory and returns the messages.
    fn load(name: &str, files: &[(&str, &str)]) -> io::Result<(Config, Vec<String>)> {
        let directory = std::env::temp_dir().join(format!("nvide-{name}-{}", std::process::id()));
        for (file, text) in files {
            let path = directory.join(file);
            fs::create_dir_all(path.parent().unwrap_or(&directory))?;
            fs::write(path, text)?;
        }
        let mut config = Config::load(Some(directory.clone()));
        fs::remove_dir_all(directory)?;
        let messages = messages(&mut config);
        Ok((config, messages))
    }

    fn messages(config: &mut Config) -> Vec<String> {
        let outputs = config.take_outputs().into_iter();
        outputs
            .map(|output| match output {
                Output::Message(message) => message,
                Output::Command(line) => format!(":{line}"),
            })
            .collect()
    }

    fn saving(path: &str) -> Raised {
        Raised {
            event: Event::BufWritePre,
            buffer: Some(1),
            path: Some(path.into()),
            modes: None,
        }
    }

    #[test]
    fn files_load_in_order_and_a_broken_one_does_not_stop_the_rest() -> TestResult {
        let (config, messages) = load(
            "config-order",
            &[
                ("after/b.lua", "print('b', nvide.opt.tabstop)"),
                ("after/a.lua", "nvide.opt.tabstop = 8"),
                ("after/ignored.txt", "print('no')"),
                ("config/keymaps.lua", "\nthis is not lua"),
                (
                    "config/options.lua",
                    "nvide.opt.tabstop = 2\nnvide.opt.number = true",
                ),
                ("init.lua", "print('init')\nnvide.opt.tabstop = 99"),
            ],
        )?;
        assert_eq!(messages.len(), 4, "{messages:?}");
        assert_eq!(messages[0], "init");
        assert_eq!(messages[1], "init.lua:2: tabstop must be from 1 to 16");
        assert!(messages[2].starts_with("config/keymaps.lua:2: syntax error"));
        assert_eq!(messages[3], "b 8");
        assert!(config.options().number && config.options().expandtab);
        assert_eq!(Config::load(None).options(), Options::default());
        Ok(())
    }

    #[test]
    fn the_state_has_no_ambient_authority_and_is_bounded() -> TestResult {
        let (_, messages) = load(
            "config-limits",
            &[
                (
                    "init.lua",
                    "print(io, os, package, debug, load, loadfile, dofile, require)",
                ),
                ("config/options.lua", "while true do end"),
                (
                    "config/keymaps.lua",
                    "local s = 'x' while true do s = s .. s end",
                ),
                ("config/autocmds.lua", "while true do print('x') end"),
                ("after/a.lua", "\u{1b}Lua"),
                ("after/b.lua", "nvide.opt.tabstpo = 1"),
            ],
        )?;
        assert_eq!(messages[0], "nil nil nil nil nil nil nil nil");
        assert_eq!(
            messages[1],
            format!("config/options.lua:1: {LIMIT_EXCEEDED}")
        );
        assert_eq!(
            messages[2],
            "config/keymaps.lua: memory error: not enough memory"
        );
        let rest = &messages[messages.len() - 3..];
        assert!(rest[0].contains("too many commands"), "{rest:?}");
        assert!(rest[1].contains("binary chunk"), "{rest:?}");
        assert_eq!(rest[2], "after/b.lua:1: unknown option tabstpo");
        Ok(())
    }

    #[test]
    fn no_code_escapes_the_instruction_limit() -> TestResult {
        let forever = "while true do end";
        let caught = format!("repeat until pcall(function() {forever} end)");
        let handled = format!("xpcall(function() {forever} end, function() {forever} end)");
        // This uses few instructions and much time.
        let copied = "local s = '' while true do s = s .. 'xxxxxxxxxxxxxxxx' end";
        let started = Instant::now();
        let files = [caught.as_str(), &handled, copied];
        for code in files {
            let mapping = format!("nvide.keymap.set('n', 'a', function() {code} print('no') end)");
            let handler = format!("nvide.autocmd('BufOpen', function() {code} print('no') end)");
            let last = format!("{code} print('no')");
            let source = [mapping, handler, last].join("\n");
            let (mut config, messages) = load("config-endless", &[("init.lua", &source)])?;
            assert_eq!(messages.len(), 1, "{messages:?}");
            let at = |line| format!("init.lua:{line}: {LIMIT_EXCEEDED}");
            assert_eq!(messages[0], at(3));
            let Lookup::Found(Action::Call(function)) =
                config.lookup(Mode::Normal, &[Key::Char('a')])
            else {
                return Err("the mapping is missing".into());
            };
            config.call(&function);
            config.raise(&Raised {
                event: Event::BufOpen,
                buffer: None,
                path: None,
                modes: None,
            });
            let messages = super::tests::messages(&mut config);
            assert_eq!(messages, [at(1), format!("BufOpen: {}", at(2))]);
        }
        assert!(started.elapsed() < Duration::from_secs(12));
        // Ordinary errors are caught as in any Lua.
        let source = "local ok, problem = pcall(error, 'one')
             print(ok, problem, xpcall(error, function(e) return e .. '!' end, 'two'))
             print(pcall(function(...) return ... end, 1, nil, 3))
             print(getmetatable(setmetatable({}, { __metatable = 'mine' })))
             print(pcall(setmetatable, {}, { __close = print }))
             setmetatable({}, { __gc = print })";
        let (_, messages) = load("config-caught", &[("init.lua", source)])?;
        assert_eq!(messages[0], "false one false two!");
        assert_eq!(messages[1], "true 1 nil 3");
        assert_eq!(messages[2], "mine");
        assert_eq!(messages[3], "false __close is not supported");
        assert_eq!(messages[4], "init.lua:6: __gc is not supported");
        Ok(())
    }

    #[test]
    fn mappings_match_by_mode_and_cannot_hide_each_other() -> TestResult {
        let (mut config, messages) = load(
            "config-keys",
            &[
                (
                    "init.lua",
                    "local map = nvide.keymap.set
                     nvide.opt.leader = ','
                     map('n', '<leader>w', ':w<CR>', { desc = 'Save' })
                     map('n', '<leader>w', '<C-n><lt>')
                     map('i', 'jk', function() nvide.cmd(':wa') end)",
                ),
                ("config/options.lua", "nvide.keymap.set('n', ',', 'x')"),
                ("config/keymaps.lua", "nvide.keymap.set('n', '<nope>', 'x')"),
                (
                    "config/autocmds.lua",
                    "nvide.keymap.set('n', 'a', 'x', { dsec = 1 })",
                ),
            ],
        )?;
        assert_eq!(
            messages,
            [
                "config/options.lua:1: , starts another mapping or continues one",
                "config/keymaps.lua:1: unknown key <nope>",
                "config/autocmds.lua:1: unknown field dsec",
            ]
        );
        let keys = [Key::Char(','), Key::Char('w')];
        assert!(matches!(
            config.lookup(Mode::Normal, &keys[..1]),
            Lookup::Partial
        ));
        assert!(matches!(
            config.lookup(Mode::Insert, &keys[..1]),
            Lookup::None
        ));
        match config.lookup(Mode::Normal, &keys) {
            Lookup::Found(Action::Keys(keys)) => {
                assert_eq!(keys, [Key::Ctrl('n'), Key::Char('<')]);
            }
            other => return Err(format!("{other:?}").into()),
        }
        match config.lookup(Mode::Insert, &[Key::Char('j'), Key::Char('k')]) {
            Lookup::Found(Action::Call(function)) => config.call(&function),
            other => return Err(format!("{other:?}").into()),
        }
        assert_eq!(super::tests::messages(&mut config), [":wa"]);
        Ok(())
    }

    #[test]
    fn handlers_filter_cancel_and_are_disabled_after_three_errors() -> TestResult {
        let (mut config, loaded) = load(
            "config-events",
            &[
                (
                    "init.lua",
                    "nvide.autocmd('BufWritePre', function(e) error('bad') end, { pattern = '*.rs' })
                     nvide.autocmd('BufWritePre', function(e)
                       print(e.event, e.buf, e.path)
                       return e.path ~= 'no.rs', 'not this one'
                     end)
                     nvide.autocmd('BufOpen', function() return false end)",
                ),
                ("after/a.lua", "nvide.autocmd('Nope', print)"),
            ],
        )?;
        assert_eq!(loaded, ["after/a.lua:1: unknown event Nope"]);
        assert_eq!(config.raise(&saving("a.txt")), None);
        assert_eq!(messages(&mut config), ["BufWritePre 1 a.txt"]);
        // An error does not cancel the save, and later handlers still run.
        assert_eq!(config.raise(&saving("a.rs")), None);
        assert_eq!(
            messages(&mut config),
            ["BufWritePre: init.lua:1: bad", "BufWritePre 1 a.rs"]
        );
        assert_eq!(
            config.raise(&saving("no.rs")).as_deref(),
            Some("not this one")
        );
        config.raise(&saving("a.rs"));
        assert!(messages(&mut config)[2].contains("disabled until :reload"));
        config.raise(&saving("a.rs"));
        assert_eq!(messages(&mut config), ["BufWritePre 1 a.rs"]);
        // Only BufWritePre can cancel.
        let open = Raised {
            event: Event::BufOpen,
            ..saving("a.rs")
        };
        assert_eq!(config.raise(&open), None);
        assert!(config.handles(Event::BufOpen) && !config.handles(Event::BufClose));
        Ok(())
    }

    #[test]
    fn patterns_match_whole_names() {
        for (pattern, name, expected) in [
            ("*.rs", "a.rs", true),
            ("*.rs", "a.rs.bak", false),
            ("a?c", "aéc", true),
            ("*a*b", "xaab", true),
            ("*a*b", "xaabc", false),
            ("", "a", false),
            ("**", "", true),
        ] {
            assert_eq!(matches_pattern(pattern, name), expected, "{pattern} {name}");
        }
    }
}
