//! Follows a script step by step like its shell would, but only with the values. Nothing is run.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    iter, mem,
    path::{Path, PathBuf},
    ptr,
    rc::Rc,
    slice,
};

use super::{
    Asks, Command, DEEPEST, Kind, Language, OWN_VARIABLES, Parameter, Piece, SOME, Situation, Step,
    TOO_LONG, UNKNOWN, Word, bash, cmd,
    code::{self, Does},
    files::{
        Moved, Parameters, duplicated, found, harms, is_on_server, moved, one_of, plain, value,
        within, written_file,
    },
    network::{self, Loaded},
    places::{Harm, Places, fits},
    powershell,
    programs::{self, Container, Script, find_option, is_option},
    rules::{self, Around},
};
use crate::{paths, trust};

/// What Windows has in front of paths that may be long.
const LONG: &str = "//?/";

/// So many of something that isn't written down one by one, such as names of variables.
pub const MOST: usize = 64;

/// How many values something can have. Nobody writes more of them into a command, and whatever comes
/// after that isn't looked at.
pub const MOST_VALUES: usize = 1_000;

/// So often a script is followed with only some of its branches.
const MOST_ROUNDS: usize = 30;

/// So many reasons are in a question.
const MOST_REASONS: usize = 5;

/// How many characters all values together may have.
const LONGEST: usize = 40_000_000;
/// A command costs as much as this many characters.
const COMMAND: usize = 2_000;
/// Many rules look at each character of its arguments.
const RULES: usize = 10;
/// Each argument is a text of its own.
const ARGUMENT: usize = 20;
/// And this is for all else that a script does.
const STEP: usize = 200;
/// For something that has moved, each time that a path is compared with it.
const ORIGIN: usize = 20;

/// Where bash takes a value apart.
const SPLIT: char = '\u{1}';

/// Where that is. Bash has no others.
const SPACES: [char; 3] = [' ', '\t', '\n'];

/// Not a real variable. Together with the name of a file, it has the cluster that a script has chosen in
/// there.
const CLUSTER: &str = "the cluster in ";

fn chosen_in(file: &str) -> String {
    format!("{CLUSTER}{file}")
}

/// Among the names of exported variables, this stands for all of them.
const ALL: &str = "*";

pub struct Walker<'a> {
    pub(super) situation: &'a Situation<'a>,
    pub(super) places: Places<'a>,
    pub(super) state: State,
    /// What bash runs when it ends.
    traps: Vec<String>,
    /// The functions of the current script.
    functions: Vec<Rc<Function>>,
    round: Round,
    /// How many branches there were so far in this round, and which of them have changed something for
    /// what follows.
    branches: usize,
    changing: Vec<usize>,
    /// Where the shell was before the last branch, for one that runs instead.
    fork: String,
    /// Why the user has to be asked.
    reasons: Vec<String>,
    has_more_reasons: bool,
    /// What the script has moved or linked so far.
    origins: Vec<Origin>,
    files: Files,
    /// Those from which something has come. See [`network`].
    computers: Vec<String>,
    /// The arguments of each `sepulkit automation` so far.
    automations: Vec<Vec<String>>,
    /// Whether it may have made folders or files that aren't there yet.
    makes_things: bool,
    /// Why nobody can say what all of it does.
    unclear: Option<&'static str>,
    /// How many scripts, blocks and programs there are around the current one.
    depth: usize,
    /// How many more characters to look at, so that this always ends soon and doesn't take much
    /// memory.
    left: Cell<usize>,
}

/// Files that the script has made so far, each by its [`Walker::place`]. It may well run them.
#[derive(Default)]
struct Files {
    /// What's in them.
    texts: HashMap<String, String>,
    /// Those of them that have come from the network.
    loaded: Vec<String>,
    /// Folders with more of them. If the second half is empty, something was built in there since.
    unpacked: Vec<(String, String)>,
    /// What it has deleted.
    gone: Vec<String>,
}

/// Nobody knows which way a script goes. So it's followed several times.
#[derive(PartialEq)]
enum Round {
    /// All branches change something for what follows.
    All,
    /// Only these do, as if the other conditions didn't hold.
    Some(Vec<usize>),
}

/// Something that's at another place for the rest of the script.
struct Origin {
    new: String,
    /// Where it is now, while nothing has run yet.
    old: String,
    is_link: bool,
}

/// What a script can change for the commands that follow.
#[derive(Clone)]
pub struct State {
    pub(super) language: Language,
    /// Whether it's a script for `cmd`. That looks for programs in the current folder first.
    is_cmd: bool,
    /// Like all paths here it has slashes, and parts of it may be unknown.
    pub(super) folder: String,
    /// The folder that the last command wanted to go to, if it isn't there.
    missing: Option<String>,
    previous_folder: String,
    pushed_folders: Vec<String>,
    /// Those that the script has set.
    variables: Variables,
    /// The names of those that other programs get as well. In PowerShell they start with `env:`.
    exported: HashSet<String>,
    /// In bash, the names of the variables that end with the current function. In PowerShell all of
    /// them do, except for these.
    declared: HashSet<String>,
    /// What `$using:x` means in a block that runs somewhere else.
    using: Option<Rc<Variables>>,
    functions: HashMap<String, Rc<Function>>,
    /// Those of the current script or function, if they're known.
    arguments: Option<Arguments>,
    /// Whether something may have set variables without us knowing.
    has_unseen_variables: bool,
    /// Whether programs don't get the variables that Sepulkit has.
    has_other_environment: bool,
    /// Whether what the current commands write is part of another one: `$(...)`
    is_used: bool,
    /// Whether it runs on another computer.
    pub(super) is_remote: bool,
    /// Whether it runs in a container on this one. Of its files, only those matter that are really
    /// somewhere else.
    is_contained: bool,
    /// Whether it runs in WSL. Files of this computer are also there, but other programs.
    is_in_wsl: bool,
    /// Other names for commands in PowerShell.
    aliases: HashMap<String, String>,
    /// What comes through the pipe to the current script or block. PowerShell calls it `$_`.
    input: Input,
}

type Variables = HashMap<String, Rc<[String]>>;
type Input = Rc<Vec<String>>;
type Arguments = Rc<[Argument]>;

struct Argument {
    /// PowerShell passes a list on as one argument.
    values: Vec<String>,
    /// Whether it's the name of a parameter, such as `-Path`.
    is_name: bool,
}

impl Argument {
    fn new(value: impl AsRef<str>) -> Self {
        Self {
            values: vec![value.as_ref().to_owned()],
            is_name: false,
        }
    }

    /// Whether it's `-Include` or `-Exclude`, which can be cut short.
    fn picks(&self) -> bool {
        let name = self.values.first().filter(|_| self.is_name);
        name.map(|it| it.to_lowercase()).is_some_and(|name| {
            let mut names = ["-include", "-exclude"].iter();
            names.any(|it| it.starts_with(&name))
        })
    }
}

struct Function {
    language: Language,
    body: Rc<[Step]>,
    is_called: Cell<bool>,
    /// How many times it's inside of itself right now.
    nested: Cell<usize>,
}

fn unknown() -> Vec<String> {
    vec![UNKNOWN.into()]
}

/// Like all paths here.
fn with_slashes(path: &Path) -> String {
    let path = path.to_string_lossy();
    if !cfg!(windows) {
        return path.into();
    }
    let path = path.replace('\\', "/");
    path.strip_prefix(LONG).unwrap_or(&path).into()
}

impl<'a> Walker<'a> {
    pub fn new(situation: &'a Situation<'a>) -> Self {
        Self {
            situation,
            places: Places::new(situation),
            state: State {
                language: situation.language,
                is_cmd: false,
                folder: with_slashes(situation.folder),
                missing: None,
                previous_folder: UNKNOWN.into(),
                pushed_folders: Vec::new(),
                variables: Variables::new(),
                exported: HashSet::new(),
                declared: HashSet::new(),
                using: None,
                functions: HashMap::new(),
                arguments: None,
                has_unseen_variables: false,
                has_other_environment: false,
                is_used: false,
                is_remote: false,
                is_contained: false,
                is_in_wsl: false,
                aliases: HashMap::new(),
                input: Input::default(),
            },
            traps: Vec::new(),
            functions: Vec::new(),
            round: Round::All,
            branches: 0,
            changing: Vec::new(),
            fork: String::new(),
            reasons: Vec::new(),
            has_more_reasons: false,
            origins: Vec::new(),
            files: Files::default(),
            computers: Vec::new(),
            automations: Vec::new(),
            makes_things: false,
            unclear: None,
            depth: 0,
            left: Cell::new(LONGEST),
        }
    }

    /// Returns whether there's enough left to go on.
    pub(super) fn spend(&self, characters: usize) -> bool {
        self.left.set(self.left.get().saturating_sub(characters));
        self.left.get() > 0
    }

    pub fn go_through(&mut self, command: &str) {
        let start = self.state.clone();
        self.round_of(command);
        let changing = mem::take(&mut self.changing);
        let mut rounds = Vec::new();
        if !changing.is_empty() {
            rounds.push(Round::Some(Vec::new()));
        }
        if changing.len() > 1 {
            // Each on its own. If there are many, those count together that are far from each other.
            let groups = changing.len().min(MOST_ROUNDS);
            let group = |first: usize| changing[first..].iter().step_by(groups).copied();
            rounds.extend((0..groups).map(|first| Round::Some(group(first).collect())));
        }
        for round in rounds {
            if self.has_more_reasons || self.left.get() == 0 {
                break;
            }
            self.state = start.clone();
            self.origins.clear();
            self.files = Files::default();
            self.computers.clear();
            self.automations.clear();
            self.makes_things = false;
            self.round = round;
            self.branches = 0;
            self.round_of(command);
        }
        // Nobody has looked at the rest then.
        let is_over = self.left.get() == 0 || self.places.are_enough();
        let unclear = self.unclear.or(is_over.then_some(TOO_LONG));
        let more = self.has_more_reasons.then_some(MORE_REASONS).or(unclear);
        self.reasons.extend(more.map(Into::into));
    }

    /// Returns why to ask the user.
    pub fn why_ask(&self) -> Option<String> {
        (!self.reasons.is_empty()).then(|| self.reasons.join("\n"))
    }

    fn round_of(&mut self, command: &str) {
        if let Err(reason) = self.whole(self.situation.language, command) {
            self.note(reason);
        }
    }

    /// Goes on after something that needs approval, because the question should have everything.
    fn note(&mut self, reason: String) {
        // The name of a file can have several lines.
        let reason = reason.replace(['\r', '\n'], " ");
        let reason = reason.replace(UNKNOWN, "…").replace(network::is_mark, "");
        if self.reasons.contains(&reason) {
            return;
        }
        match self.reasons.len() < MOST_REASONS {
            true => self.reasons.push(reason),
            false => self.has_more_reasons = true,
        }
    }

    /// Nobody writes a longer list.
    fn limited<T>(&mut self, mut values: Vec<T>) -> Vec<T> {
        if values.len() > MOST_VALUES {
            self.unclear = Some(TOO_LONG);
            values.truncate(MOST_VALUES);
        }
        values
    }

    /// Follows a script up to its end, and what happens then.
    fn whole(&mut self, language: Language, text: &str) -> Asks<Vec<String>> {
        let (traps, functions) = (self.traps.len(), self.functions.len());
        let written = self.script(language, text)?;
        for trap in self.traps.split_off(traps) {
            self.script(Language::Bash, &trap)?;
        }
        // A function that isn't called here may be called by something that we don't see.
        for function in self.functions.split_off(functions) {
            if !function.is_called.get() {
                self.call(function.language, &function.body, None, &Input::default())?;
            }
        }
        Ok(written)
    }

    /// Follows a script and returns what it writes.
    fn script(&mut self, language: Language, text: &str) -> Asks<Vec<String>> {
        self.spend(text.len());
        let steps = match language {
            Language::Bash => bash::parse(text, self.depth),
            Language::PowerShell => powershell::parse(text, self.depth),
        };
        self.steps_in(language, &steps)
    }

    fn steps_in(&mut self, language: Language, steps: &[Step]) -> Asks<Vec<String>> {
        let before = mem::replace(&mut self.state.language, language);
        let written = self.steps(steps);
        self.state.language = before;
        written
    }

    /// A copy to go back to.
    fn state_so_far(&self) -> State {
        let state = &self.state;
        let names = state.variables.len() + state.exported.len();
        self.spend((names + state.functions.len() + state.aliases.len()) * 50);
        state.clone()
    }

    /// Follows something that doesn't change anything for the commands after it.
    fn apart<T>(&mut self, follow: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.state_so_far();
        let fork = self.fork.clone();
        let result = follow(self);
        self.fork = fork;
        let after = mem::replace(&mut self.state, before);
        // That's written down in a file, so everybody gets to know it.
        if !after.is_remote && !after.is_contained {
            let chosen = after.variables.into_iter();
            let chosen = chosen.filter(|(name, _)| name.starts_with(CLUSTER));
            self.state.variables.extend(chosen);
        }
        result
    }

    /// Follows something once more. A branch in there has the same number each time.
    fn again<T>(&mut self, first_branch: usize, follow: impl FnOnce(&mut Self) -> T) -> T {
        let last = mem::replace(&mut self.branches, first_branch);
        let result = follow(self);
        self.branches = self.branches.max(last);
        result
    }

    /// Follows a script that runs in a process of its own. If it isn't given, it comes through the
    /// pipe.
    fn process(
        &mut self,
        language: Language,
        script: Option<String>,
        input: &Input,
        prepare: impl FnOnce(&mut Self),
    ) -> Asks<Vec<String>> {
        self.apart(|this| {
            let (script, input) = match script {
                Some(script) => (script, Rc::clone(input)),
                None => (input.join("\n"), Input::default()),
            };
            this.state.is_cmd = false;
            this.state.input = input;
            this.state.arguments = None;
            this.state.functions = this.exported_functions();
            this.state.declared.clear();
            this.leave_variables();
            prepare(this);
            this.whole(language, &script)
        })
    }

    /// Another process only gets the exported variables.
    fn leave_variables(&mut self) {
        let is_bash = self.state.language == Language::Bash;
        let mut variables = mem::take(&mut self.state.variables);
        variables.retain(|name, _| {
            name.starts_with("env:")
                || name.starts_with(CLUSTER)
                || is_bash && (name == "HOME" || self.is_exported(name))
        });
        self.state.variables = variables;
    }

    /// Whether other programs get a variable of bash.
    fn is_exported(&self, name: &str) -> bool {
        let state = &self.state;
        let has = |name: &str| state.exported.contains(name);
        let is_from_outside = || (self.situation.variable)(name).is_some();
        has(name) || !state.has_other_environment && (has(ALL) || is_from_outside())
    }

    /// The functions that other shells get: `export -f x`
    fn exported_functions(&self) -> HashMap<String, Rc<Function>> {
        let State {
            functions,
            exported,
            ..
        } = &self.state;
        // Hardly any script does that.
        let is_any = exported.iter().any(|name| name.ends_with(BRACKETS));
        let functions = functions.iter().filter(|_| is_any);
        let functions = functions.filter(|(name, _)| exported.contains(&as_function(name)));
        let functions = functions.map(|(name, function)| (name.clone(), Rc::clone(function)));
        functions.collect()
    }

    /// From now on it's about another computer, where everything may be different.
    fn go_elsewhere(&mut self) {
        self.state.is_remote = true;
        self.state.has_unseen_variables = true;
        self.state.has_other_environment = true;
        self.state.variables.clear();
        self.set("HOME", vec!["/home/\0".into()]);
        self.state.folder = "/home/\0".into();
    }

    fn steps(&mut self, steps: &[Step]) -> Asks<Vec<String>> {
        let mut written = Vec::new();
        if self.depth > DEEPEST {
            self.unclear = Some(TOO_LONG);
            return Ok(written);
        }
        self.depth += 1;
        for step in steps {
            if !self.spend(STEP) || self.has_more_reasons {
                break;
            }
            match step {
                Step::Assign(name, words) => {
                    let values = self.arguments(words)?;
                    let shared = name.strip_prefix(powershell::SHARED);
                    let name = shared.unwrap_or(name);
                    if shared.is_some() {
                        self.state.declared.insert(name.into());
                    }
                    if let Some(reason) = changes_own_variable(name) {
                        self.note(reason);
                    }
                    self.set(name, values);
                }
                Step::Maybe(steps) => {
                    self.fork.clone_from(&self.state.folder);
                    written.extend(self.branch(steps)?);
                }
                Step::Else(steps) => written.extend(self.branch(steps)?),
                Step::Went(steps) => written.extend(match self.state.missing.take() {
                    None => self.steps(steps)?,
                    // It may be there after all. Whatever comes after this runs in the old one.
                    Some(folder) => {
                        self.fork.clone_from(&self.state.folder);
                        self.apart(|this| {
                            this.go_to(folder);
                            this.steps(steps)
                        })?
                    }
                }),
                Step::Scope(steps) => written.extend(self.apart(|this| this.steps(steps))?),
                Step::For(name, words, body) => {
                    let mut values = self.arguments(words)?;
                    // There may be nothing at all.
                    let is_something = |it: &String| !it.is_empty() && !it.contains(UNKNOWN);
                    let is_known = values.iter().any(is_something);
                    if values.is_empty() {
                        values = unknown();
                    }
                    let branch = self.branches;
                    for value in self.limited(values) {
                        if !self.spend(STEP) {
                            break;
                        }
                        self.set(name, vec![one_of(&value)]);
                        written.extend(self.again(branch, |this| {
                            if is_known {
                                return this.steps(body);
                            }
                            this.fork.clone_from(&this.state.folder);
                            this.branch(body)
                        })?);
                    }
                }
                Step::While(body) => {
                    // It goes on as long as `read` or `shift` have something left.
                    let unread = |this: &Self| -> usize {
                        let input = this.state.input.iter().map(|text| text.len() + 1);
                        let arguments = this.state.arguments.as_ref();
                        input.sum::<usize>() + arguments.map_or(0, |arguments| arguments.len())
                    };
                    let branch = self.branches;
                    for round in 1..=MOST_VALUES {
                        let before = unread(self);
                        written.extend(self.again(branch, |this| this.steps(body))?);
                        let left = unread(self);
                        if left == 0 || left >= before || self.left.get() == 0 {
                            break;
                        }
                        if round == MOST_VALUES {
                            self.unclear = Some(TOO_LONG);
                        }
                    }
                }
                Step::Function(name, body) => {
                    let function = Rc::new(Function {
                        language: self.state.language,
                        body: Rc::clone(body),
                        is_called: Cell::new(false),
                        nested: Cell::new(0),
                    });
                    self.functions.push(Rc::clone(&function));
                    self.state.functions.insert(name.clone(), function);
                }
                Step::Parameters(parameters) => self.bind(parameters)?,
                Step::Unclear(why) => self.unclear = Some(why),
                Step::Pipeline(commands) => {
                    self.state.missing = None;
                    written.extend(self.pipeline(commands));
                }
            }
        }
        self.depth -= 1;
        written.truncate(MOST_VALUES);
        Ok(written)
    }

    /// Follows commands that are connected with `|`.
    fn pipeline(&mut self, commands: &[Command]) -> Vec<String> {
        let is_bash = self.state.language == Language::Bash;
        // In bash, whatever reads first gets what the script has got.
        let mut flow = match is_bash {
            true => Rc::clone(&self.state.input),
            false => Input::default(),
        };
        for command in commands {
            // Each part of a pipe is a process of its own there.
            let written = match is_bash && commands.len() > 1 {
                true => self.apart(|this| this.command(command, flow)),
                false => self.command(command, flow),
            };
            let written = written.unwrap_or_else(|reason| {
                self.note(reason);
                unknown()
            });
            flow = Rc::new(written);
        }
        Rc::unwrap_or_clone(flow)
    }

    /// Follows something that may not run. It starts where the shell was before the first of these.
    fn branch(&mut self, steps: &[Step]) -> Asks<Vec<String>> {
        let before = self.state_so_far();
        self.state.folder.clone_from(&self.fork);
        let fork = self.fork.clone();
        let branch = self.branches;
        self.branches += 1;
        let written = self.steps(steps)?;
        let written = self.maybe_forget(branch, before, &fork, written);
        self.fork = fork;
        Ok(written)
    }

    /// After something that may not have run. If it doesn't count in this round, everything gets its
    /// old value back. Returns what it has written.
    fn maybe_forget(
        &mut self,
        branch: usize,
        before: State,
        fork: &str,
        mut written: Vec<String>,
    ) -> Vec<String> {
        let forgets = match &self.round {
            Round::All => false,
            // It can also be a branch of this one.
            Round::Some(some) => !some.iter().any(|it| (branch..self.branches).contains(it)),
        };
        let mut changes = self.state.folder != fork;
        if forgets || !changes {
            self.state.folder = before.folder;
            self.state.pushed_folders = before.pushed_folders;
        }
        // Most scripts only use a new variable if they've set it. But what speaks against a question
        // has to be there for sure.
        if self.state.is_used && rules::can_be_an_excuse("", &written) {
            changes = true;
            if forgets {
                written.clear();
            }
        }
        let is_same = |(name, function): (&String, &Rc<Function>)| {
            let before = before.functions.get(name);
            before.is_some_and(|before| Rc::ptr_eq(before, function))
        };
        let count = |arguments: &Option<Arguments>| arguments.as_ref().map_or(0, |it| it.len());
        if self.state.functions.len() != before.functions.len()
            || !self.state.functions.iter().all(is_same)
            || self.state.aliases != before.aliases
            || count(&self.state.arguments) > count(&before.arguments)
        {
            changes = true;
            if forgets {
                self.state.functions = before.functions;
                self.state.aliases = before.aliases;
                self.state.arguments = before.arguments;
            }
        }
        let is_excuse = |name: &String, values: &[String]| {
            !before.variables.contains_key(name)
                && (name.starts_with(CLUSTER) || rules::can_be_an_excuse(name, values))
        };
        let mut variables = self.state.variables.iter();
        if variables.any(|(name, values)| is_excuse(name, values)) {
            changes = true;
            if forgets {
                let variables = &mut self.state.variables;
                variables.retain(|name, values| !is_excuse(name, values));
            }
        }
        for (name, values) in before.variables {
            let Some(now) = self.state.variables.get(&name) else {
                continue;
            };
            if Rc::ptr_eq(now, &values) {
                continue;
            }
            // One that was empty is usually meant to get its value there.
            let is_excuse = rules::can_be_an_excuse(&name, now);
            if is_excuse || values.iter().any(|value| !value.is_empty()) {
                changes = true;
                if forgets {
                    self.state.variables.insert(name, values);
                }
            }
        }
        // Without a branch inside of it, this one could change something as well.
        let inside = branch..self.branches;
        changes |= self.changing.iter().any(|it| inside.contains(it));
        if changes && self.round == Round::All && !self.changing.contains(&branch) {
            self.changing.push(branch);
        }
        written
    }

    /// `input` is what comes through the pipe.
    fn command(&mut self, command: &Command, mut input: Input) -> Asks<Vec<String>> {
        if !self.spend(STEP) {
            return Ok(Vec::new());
        }
        if let Some(text) = &command.input {
            input = Rc::new(self.values(text)?);
        }
        let outputs = self.arguments(&command.outputs)?;
        for path in &outputs {
            // What the file has then matters as well.
            if let Err(reason) = self.judge(Harm::Replaces, ">", path) {
                self.note(reason);
            }
        }
        let additions = self.arguments(&command.additions)?;
        for path in &additions {
            self.look_at_addition(path)?;
        }
        let written = self.command_itself(command, input)?;
        for (paths, is_added) in [(&outputs, false), (&additions, true)] {
            for path in paths {
                self.remember(path, &written, is_added);
            }
        }
        Ok(written)
    }

    /// The same after its redirections.
    fn command_itself(&mut self, command: &Command, input: Input) -> Asks<Vec<String>> {
        let mut names = command.variables.iter().map(|(name, _)| name);
        if let Some(reason) = names.find_map(|name| changes_own_variable(name)) {
            self.note(reason);
        }

        let Some((program, arguments)) = command.words.split_first() else {
            if command.blocks.is_empty() && command.input.is_some() {
                // `$(<file)`
                return Ok(input.to_vec());
            }
            return self.blocks(&command.blocks, &input);
        };
        if self.state.language == Language::Bash {
            let line = self.arguments(&command.words)?;
            let mut variables = Vec::new();
            for (name, words) in &command.variables {
                variables.push((name.clone(), self.arguments(words)?));
            }
            return self.with(variables, |this| this.line(line, &command.blocks, &input));
        }

        let programs = self.values(program)?;
        let mut given = Vec::new();
        for word in arguments {
            given.push(Argument {
                values: self.values(word)?,
                is_name: is_name(word),
            });
        }
        let given = Arguments::from(given);
        let mut written = Vec::new();
        for program in programs {
            let function = self.state.functions.get(&program.to_lowercase());
            written.extend(if let Some(function) = function.cloned() {
                self.function(&function, Rc::clone(&given), &command.blocks, &input)?
            } else if program == powershell::CALL {
                let mut written = Vec::new();
                for block in &command.blocks {
                    let given = Some(Rc::clone(&given));
                    written.extend(self.call(Language::PowerShell, block, given, &input)?);
                }
                written
            } else {
                let mut written = Vec::new();
                for given in one_file_each(&program, &given) {
                    let line = iter::once(program.clone()).chain(given).collect();
                    written.extend(self.line(line, &command.blocks, &input)?);
                }
                written
            });
        }
        Ok(written)
    }

    /// Follows something that gets some more variables.
    fn with<T>(
        &mut self,
        variables: Vec<(String, Vec<String>)>,
        follow: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let set = |(name, values): (String, Vec<String>)| {
            let is_new = self.state.exported.insert(name.clone());
            let before = self.state.variables.insert(name.clone(), values.into());
            (name, before, is_new)
        };
        let before: Vec<_> = variables.into_iter().map(set).collect();
        let result = follow(self);
        for (name, before, is_new) in before.into_iter().rev() {
            if is_new {
                self.state.exported.remove(&name);
            }
            match before {
                Some(before) => self.state.variables.insert(name, before),
                None => self.state.variables.remove(&name),
            };
        }
        result
    }

    /// Follows a function that's called with arguments and blocks.
    fn function(
        &mut self,
        function: &Function,
        arguments: Arguments,
        blocks: &[Vec<Step>],
        input: &Input,
    ) -> Asks<Vec<String>> {
        function.is_called.set(true);
        if !self.state.is_remote && !self.state.is_contained {
            let given = arguments.iter().flat_map(|it| &it.values);
            let given = given.map(String::as_str);
            self.places.guess_from(given, &self.state.folder);
        }
        // It most likely runs them.
        self.blocks(blocks, &Input::default())?;
        // One that goes on calling itself doesn't tell anything new.
        let nested = function.nested.get();
        if nested > 1 {
            return Ok(unknown());
        }
        function.nested.set(nested + 1);
        let written = self.call(function.language, &function.body, Some(arguments), input)?;
        function.nested.set(nested);
        Ok(written)
    }

    /// Follows the body of a function, which may have variables of its own.
    fn call(
        &mut self,
        language: Language,
        body: &[Step],
        arguments: Option<Arguments>,
        input: &Input,
    ) -> Asks<Vec<String>> {
        self.spend(self.state.variables.len() * 50);
        let arguments = mem::replace(&mut self.state.arguments, arguments);
        let input = mem::replace(&mut self.state.input, Rc::clone(input));
        let declared = mem::take(&mut self.state.declared);
        let before = self.state.variables.clone();
        let written = self.steps_in(language, body)?;
        let declared = mem::replace(&mut self.state.declared, declared);
        for (name, values) in mem::replace(&mut self.state.variables, before) {
            let stays = match language {
                Language::Bash => !declared.contains(&name),
                Language::PowerShell => declared.contains(&name) || name.starts_with("env:"),
            };
            if stays {
                self.state.variables.insert(name, values);
            }
        }
        if language == Language::PowerShell {
            self.state.declared.extend(declared);
        }
        self.state.arguments = arguments;
        self.state.input = input;
        Ok(written)
    }

    /// Gives the arguments of a PowerShell function their names.
    fn bind(&mut self, parameters: &[Parameter]) -> Asks {
        let arguments = self.state.arguments.clone();
        let mut arguments = arguments.iter().flat_map(|all| all.iter()).peekable();
        let mut free: Vec<&Parameter> = parameters.iter().collect();
        let mut rest = Vec::new();
        while let Some(argument) = arguments.next() {
            let is_table = argument.values.iter().all(|value| {
                let name = value.split_once(':').map(|(name, _)| name);
                name.is_some_and(is_parameter)
            });
            if !argument.is_name && (!is_table || argument.values.is_empty()) {
                rest.push(argument.values.clone());
                continue;
            }
            for given in &argument.values {
                let given = given.strip_prefix('-').unwrap_or(given);
                let (name, value) = match given.split_once(':') {
                    Some((name, value)) => (name, Some(value)),
                    None => (given, None),
                };
                let name = name.to_lowercase();
                // It may be cut short.
                let known = free.iter().position(|free| free.name == name);
                let known = known.or_else(|| free.iter().position(|it| it.name.starts_with(&name)));
                let Some(known) = known else {
                    continue;
                };
                let parameter = free.remove(known);
                let values = match value {
                    Some(value) => Some(vec![value.to_owned()]),
                    None if parameter.is_switch => None,
                    None => arguments
                        .next_if(|next| !next.is_name)
                        .map(|next| next.values.clone()),
                };
                self.set(
                    &parameter.name,
                    values.unwrap_or_else(|| vec!["true".into()]),
                );
            }
        }
        // Those without a name go to the other parameters. The last one gets all that's left.
        let last = free.iter().rposition(|parameter| !parameter.is_switch);
        let mut rest = rest.into_iter();
        for (at, parameter) in free.into_iter().enumerate() {
            let values: Vec<String> = if parameter.is_switch {
                Vec::new()
            } else if Some(at) == last {
                rest.by_ref().flatten().collect()
            } else {
                rest.next().unwrap_or_default()
            };
            let values = match &parameter.default {
                _ if !values.is_empty() => values,
                Some(default) => self.values(default)?,
                None => unknown(),
            };
            self.set(&parameter.name, values);
        }
        Ok(())
    }

    fn set(&mut self, name: &str, values: Vec<String>) {
        self.state.variables.insert(name.into(), values.into());
    }

    /// The arguments that a command gets.
    fn arguments(&mut self, words: &[Word]) -> Asks<Vec<String>> {
        let mut arguments = Vec::new();
        for word in words {
            // Bash takes the values apart at spaces, but not the text around them.
            if self.state.language == Language::Bash && !word.is_quoted {
                for value in self.evaluate(word, true)? {
                    let parts = value.split(SPLIT).filter(|part| !part.is_empty());
                    arguments.extend(parts.map(String::from));
                }
            } else {
                arguments.extend(self.evaluate(word, false)?);
            }
        }
        self.spend(arguments.len() * ARGUMENT);
        Ok(arguments)
    }

    /// All values that a word may have.
    fn values(&mut self, word: &Word) -> Asks<Vec<String>> {
        self.evaluate(word, false)
    }

    fn evaluate(&mut self, word: &Word, splits: bool) -> Asks<Vec<String>> {
        if self.left.get() == 0 {
            return Ok(unknown());
        }
        let mut values = vec![String::new()];
        for piece in &word.pieces {
            let mut next = match piece {
                Piece::Text(text) => {
                    self.spend(values.len() * text.len());
                    values.iter_mut().for_each(|value| value.push_str(text));
                    continue;
                }
                Piece::Home => vec![self.home()],
                Piece::Variable(name) => self.variable(name),
                Piece::Default(name, default) | Piece::Assigned(name, default) => {
                    let mut values = self.variable(name);
                    if values.iter().all(String::is_empty) {
                        values = self.values(default)?;
                        if matches!(piece, Piece::Assigned(..)) {
                            self.set(name, values.clone());
                        }
                    }
                    values
                }
                Piece::Output(steps) => {
                    let is_used = mem::replace(&mut self.state.is_used, true);
                    // Only in bash it's a process of its own.
                    let written = match self.state.language {
                        Language::Bash => self.apart(|this| this.steps(steps)),
                        Language::PowerShell => self.steps(steps),
                    };
                    self.state.is_used = is_used;
                    written?
                }
                Piece::Without(name, end) => {
                    let mut values = self.variable(name);
                    for value in &mut values {
                        let length = match end.strip_suffix('*') {
                            Some(start) => value.rfind(start),
                            None => value.strip_suffix(&**end).map(str::len),
                        };
                        value.truncate(length.unwrap_or(value.len()));
                    }
                    values
                }
                Piece::Alternative(name, word) => {
                    let is_empty = self.variable(name).iter().all(String::is_empty);
                    match is_empty {
                        true => vec![String::new()],
                        false => self.values(word)?,
                    }
                }
                Piece::Member(of, name) => {
                    let all = self.variable(of);
                    let entries: Vec<_> = all.iter().filter_map(|value| entry(value)).collect();
                    let named = entries
                        .iter()
                        .filter(|(it, _)| it.eq_ignore_ascii_case(name));
                    let mut given: Vec<&str> = named.map(|(_, value)| *value).collect();
                    if given.is_empty() && [powershell::ANY, "value", "values"].contains(&&**name) {
                        given = entries.iter().map(|(_, value)| *value).collect();
                    }
                    if !given.is_empty() {
                        given.into_iter().map(Into::into).collect()
                    } else if name == powershell::ANY {
                        // It's a list.
                        all
                    } else {
                        let from = all.iter().find_map(|value| network::part_of(value));
                        from.map_or_else(unknown, |it| vec![it])
                    }
                }
                Piece::List(words) => self.arguments(words)?,
                Piece::Table(entries) => {
                    let mut parameters = Vec::new();
                    for (name, words) in entries {
                        let values = self.arguments(words)?.into_iter();
                        parameters.extend(values.map(|value| format!("-{name}:{value}")));
                    }
                    parameters
                }
                Piece::File(steps) => {
                    let is_used = mem::replace(&mut self.state.is_used, true);
                    let written = self.apart(|this| this.steps(steps));
                    self.state.is_used = is_used;
                    // Of all others, nobody follows the content.
                    match written?.iter().find_map(|text| network::part_of(text)) {
                        Some(text) => {
                            let file = format!("/dev/fd/{}", 63 + self.files.loaded.len());
                            self.remember(&file, &[text], false);
                            vec![file]
                        }
                        None => vec!["/dev/fd/62".into()],
                    }
                }
                Piece::Unknown(parts) => {
                    // They may contain commands.
                    let mut from = None;
                    for part in parts {
                        let values = self.values(part)?;
                        let mut values = values.iter();
                        from = from.or_else(|| values.find_map(|value| network::part_of(value)));
                    }
                    from.map_or_else(unknown, |it| vec![it])
                }
            };
            if splits && !matches!(piece, Piece::Home | Piece::List(_)) {
                for value in &mut next {
                    if value.contains(SPACES) {
                        *value = value.replace(SPACES, &SPLIT.to_string());
                    }
                }
            }
            if next.is_empty() {
                // An empty list isn't an argument at all.
                if word.pieces.len() == 1 {
                    return Ok(next);
                }
                next.push(String::new());
            }
            if word.is_quoted && next.len() > 1 && self.state.language == Language::PowerShell {
                // A text with a list in it has all of its values.
                next = vec![next.join(" ")];
            }
            if let [end] = &*next {
                if !self.spend(values.len() * end.len()) {
                    return Ok(unknown());
                }
                values.iter_mut().for_each(|value| value.push_str(end));
                continue;
            }
            let count = values.len().saturating_mul(next.len());
            if count > MOST_VALUES {
                self.unclear = Some(TOO_LONG);
            }
            let count = count.min(MOST_VALUES);
            let length = |values: &[String]| values.iter().map(String::len).max().unwrap_or(0);
            if !self.spend(count * (length(&values) + length(&next))) {
                return Ok(unknown());
            }
            values = values
                .iter()
                .flat_map(|start| next.iter().map(move |end| format!("{start}{end}")))
                .take(MOST_VALUES)
                .collect();
        }
        Ok(values)
    }

    pub(super) fn variable(&self, name: &str) -> Vec<String> {
        let is_powershell = self.state.language == Language::PowerShell;
        if let Some(name) = name.strip_prefix("using:") {
            let variables = self.state.using.as_ref();
            let values = variables.and_then(|variables| variables.get(name));
            return values.map_or_else(|| self.variable(name), |values| values.to_vec());
        }
        if let Some(name) = name.strip_suffix(bash::JOINED) {
            return vec![self.variable(name).join(" ")];
        }
        if let Some(values) = self.state.variables.get(name) {
            return values.to_vec();
        }
        let is_argument = |name: &str| name.chars().all(|char| "@*0123456789".contains(char));
        if !is_powershell && !name.is_empty() && is_argument(name) {
            let Some(arguments) = &self.state.arguments else {
                return unknown();
            };
            let mut values = arguments
                .iter()
                .flat_map(|argument| argument.values.clone());
            return match name.parse::<usize>() {
                Err(_) if name == "*" => vec![values.collect::<Vec<_>>().join(" ")],
                Err(_) => values.collect(),
                Ok(0) => unknown(),
                Ok(number) => vec![values.nth(number - 1).unwrap_or_default()],
            };
        }
        let from_outside = self.situation.variable;
        let mut value = None;
        if is_powershell {
            value = match name {
                "_" | "psitem" | "input" if !self.state.input.is_empty() => {
                    return self.state.input.to_vec();
                }
                "args" => {
                    let arguments = self.state.arguments.as_deref();
                    return arguments.map_or_else(unknown, |arguments| {
                        let values = arguments
                            .iter()
                            .flat_map(|argument| argument.values.clone());
                        values.collect()
                    });
                }
                "pwd" => Some(self.state.folder.clone()),
                "home" => Some(self.home()),
                "profile" if !self.state.is_remote => return self.profiles(),
                "true" | "false" | "null" => Some(name.replace("null", "")),
                // On Linux the case matters, and most names are in capital letters.
                _ if self.state.is_remote => None,
                _ => name.strip_prefix("env:").and_then(|name| {
                    from_outside(name).or_else(|| from_outside(&name.to_uppercase()))
                }),
            };
        } else if name == "PWD" {
            value = Some(self.state.folder.clone());
        } else if name == "HOME" {
            value = Some(self.home());
        } else if !self.state.is_remote {
            // PowerShell may have set it before it started bash.
            let inherited = format!("env:{}", name.to_lowercase());
            if let Some(values) = self.state.variables.get(&inherited) {
                return values.to_vec();
            }
            value = from_outside(name);
        }
        let is_automatic = SET_BY_SHELLS.split_whitespace().any(|it| it == name);
        let may_be_set = self.state.has_unseen_variables || is_automatic;
        // One that isn't set is empty. That's how `rm -rf "$X/"*` deletes everything.
        value.map_or_else(
            || {
                if may_be_set {
                    unknown()
                } else {
                    vec![String::new()]
                }
            },
            |it| vec![it],
        )
    }

    /// The cluster that `kubectl` or `helm` talks to by itself: what this script has chosen, or what's
    /// in the settings.
    fn cluster(&self, program: &str, arguments: &[String]) -> Option<String> {
        if program == "helm"
            && let Some(chosen) = self.environment("HELM_KUBECONTEXT")
            && !chosen.is_empty()
        {
            return Some(chosen);
        }
        let file = self.settings_of_clusters(arguments);
        if let Some(chosen) = self.state.variables.get(&chosen_in(&file)) {
            return chosen.first().cloned();
        }
        let settings = (self.situation.read)(Path::new(&file))?;
        let mut names = settings
            .lines()
            .filter_map(|line| line.strip_prefix("current-context:"));
        Some(names.next()?.trim().trim_matches(['"', '\'']).into())
    }

    /// The file in which a program looks for its cluster.
    fn settings_of_clusters(&self, arguments: &[String]) -> String {
        let file = value(arguments, &["--kubeconfig"]);
        let file = file.or_else(|| self.environment("KUBECONFIG"));
        let file = file.filter(|file| !file.is_empty());
        file.map_or_else(
            || format!("{}/.kube/config", self.home()),
            |file| self.absolute(&file),
        )
    }

    /// The files that each PowerShell runs when it starts. Which one is meant depends on its version
    /// and on where the documents are.
    fn profiles(&self) -> Vec<String> {
        const NAME: &str = "Microsoft.PowerShell_profile.ps1";
        if !cfg!(windows) {
            return vec![format!("{}/.config/powershell/{NAME}", self.home())];
        }
        let cloud = (self.situation.variable)("OneDrive");
        let homes = iter::once(self.home()).chain(cloud);
        let both = homes.flat_map(|home| {
            ["PowerShell", "WindowsPowerShell"]
                .map(|folder| format!("{home}/Documents/{folder}/{NAME}"))
        });
        both.collect()
    }

    /// The value of an environment variable for the programs that start now.
    fn environment(&self, name: &str) -> Option<String> {
        let variables = &self.state.variables;
        if self.state.language == Language::Bash
            && let Some(values) = variables.get(name).filter(|_| self.is_exported(name))
        {
            return values.first().cloned();
        }
        if self.state.has_other_environment {
            return None;
        }
        match variables.get(&format!("env:{}", name.to_lowercase())) {
            Some(values) => values.first().cloned(),
            None => (self.situation.variable)(name),
        }
    }

    pub(super) fn home(&self) -> String {
        if let Some([home, ..]) = self.state.variables.get("HOME").map(|home| &**home) {
            return home.clone();
        }
        let names = if cfg!(windows) {
            ["USERPROFILE", "HOME"]
        } else {
            ["HOME", "USERPROFILE"]
        };
        let mut home = names
            .iter()
            .find_map(|name| (self.situation.variable)(name));
        if cfg!(windows) && self.state.language == Language::PowerShell {
            // It asks the system, whatever the variables say.
            home = self.situation.start.home.clone().or(home);
        }
        let home = home.unwrap_or_else(|| UNKNOWN.into());
        if cfg!(windows) {
            home.replace('\\', "/")
        } else {
            home
        }
    }

    /// Makes a path absolute, with slashes.
    pub(super) fn absolute(&self, path: &str) -> String {
        let is_powershell = self.state.language == Language::PowerShell;
        let mut path = path.to_owned();
        if cfg!(windows) || is_powershell {
            path = path.replace('\\', "/");
        }
        for (start, short) in [
            ("microsoft.powershell.core/filesystem::", ""),
            ("filesystem::", ""),
            ("//?/unc/", "//"),
            (LONG, ""),
        ] {
            if starts_with(&path, start) {
                path.replace_range(..start.len(), short);
            }
        }
        if is_powershell && (path == "~" || path.starts_with("~/")) {
            path.replace_range(..1, &self.home());
        }

        let mut chars = path.chars();
        let (first, second, third) = (chars.next(), chars.next(), chars.next());
        let is_letter = |char: Option<char>| char.is_some_and(|char| char.is_ascii_alphabetic());
        if is_letter(first) && second == Some(':') && (cfg!(windows) || is_powershell) {
            if third != Some('/') {
                path.insert(2, '/');
            }
        } else if self.state.is_remote || self.state.is_contained {
            if !path.is_empty() && !path.starts_with(['/', UNKNOWN]) {
                path = within(&self.state.folder, &path);
            }
        } else if path.starts_with('/') && !path.starts_with("//") && cfg!(windows) {
            if is_powershell {
                let drive = self.state.folder.get(..2);
                if let Some(drive) = drive.filter(|drive| drive.ends_with(':')) {
                    path.insert_str(0, drive);
                }
            } else {
                // Bash has its own names for drives: `/c` with Git, `/mnt/c` with WSL.
                let inside = path.strip_prefix("/mnt").unwrap_or(&path);
                let mut chars = inside.chars().skip(1);
                let (letter, after) = (chars.next(), chars.next());
                if is_letter(letter) && after.is_none_or(|after| after == '/') {
                    let letter = letter.unwrap_or_default().to_ascii_uppercase();
                    path = format!("{letter}:/{}", inside.get(3..).unwrap_or_default());
                }
            }
        } else if !path.is_empty()
            && !path.starts_with(['/', UNKNOWN])
            && !(is_powershell
                && path
                    .split('/')
                    .next()
                    .is_some_and(|start| start.contains(':')))
        {
            path = format!("{}/{path}", self.state.folder.trim_end_matches('/'));
        }
        for unknown in [UNKNOWN.to_string().as_str(), SOME] {
            path = path.replace(&format!("/{unknown}/.."), "");
        }
        path = path.replace("/./", "/");
        path.strip_suffix("/.").map(Into::into).unwrap_or(path)
    }

    /// The one name that a path has in [`Files`], and for what was moved.
    fn place(&self, path: &str) -> String {
        // `x/$F` can be anywhere, so `./$F` is what had the same words before.
        let inside = path.strip_prefix("./").or_else(|| path.strip_prefix(".\\"));
        let inside = inside.filter(|inside| inside.starts_with(UNKNOWN));
        without_parents(&self.absolute(inside.unwrap_or(path)))
    }

    /// Follows code in curly brackets, or a structure that something is piped into.
    fn blocks(&mut self, blocks: &[Vec<Step>], input: &Input) -> Asks<Vec<String>> {
        let is_powershell = self.state.language == Language::PowerShell;
        // PowerShell runs them once for each item.
        let rounds = if is_powershell && !input.is_empty() {
            let items = self.limited(input.to_vec());
            let items = items.iter().map(|item| Rc::new(vec![one_of(item)]));
            items.collect()
        } else {
            vec![Rc::clone(input)]
        };
        let mut written = Vec::new();
        let branch = self.branches;
        for input in rounds {
            let before = Rc::clone(&self.state.input);
            if !is_powershell || !input.is_empty() {
                self.state.input = input;
            }
            written.extend(self.again(branch, |this| {
                let written = blocks.iter().map(|block| this.steps(block));
                written.collect::<Asks<Vec<_>>>()
            })?);
            self.state.input = before;
        }
        let written = written.into_iter().flatten().collect();
        Ok(written)
    }

    /// Follows the blocks that a cmdlet gets. Some run them in another process or on another
    /// computer, and there only `$using:x` leads to the variables of the script.
    fn blocks_of(
        &mut self,
        name: &str,
        arguments: &[String],
        blocks: &[Vec<Step>],
        input: &Input,
    ) -> Asks<Vec<String>> {
        let at = |names: &[&str]| {
            let is_it = |argument: &String| {
                let argument = argument.to_lowercase();
                argument.len() > 2 && names.iter().any(|name| name.starts_with(&argument))
            };
            arguments.iter().position(is_it)
        };
        let computers = ["-computername", "-cn", "-session", "-hostname", "-vmname"];
        // Without a name of a parameter, the first one is a computer.
        let is_remote = name == "invoke-command"
            && (at(&computers).is_some() || arguments.first().is_some_and(|it| !is_option(it)));
        let is_apart = is_remote
            || ["start-job", "start-threadjob"].contains(&name)
            || name == "foreach-object" && at(&["-parallel"]).is_some();
        if blocks.is_empty() || !is_apart && name != "invoke-command" {
            return self.blocks(blocks, input);
        }
        let given = at(&["-argumentlist", "-args"]).map_or(arguments.len(), |at| at + 1);
        let given = arguments[given..].iter();
        let given = given.take_while(|argument| !is_option(argument));
        let given: Arguments = given.map(Argument::new).collect();
        let files = is_remote.then(|| mem::take(&mut self.files));
        let written = self.apart(|this| {
            this.state.arguments = Some(given);
            if is_apart {
                this.state.using = Some(Rc::new(this.state.variables.clone()));
                this.state.functions.clear();
                this.leave_variables();
            }
            if is_remote {
                this.go_elsewhere();
            }
            this.blocks(blocks, input)
        });
        if let Some(files) = files {
            self.files = files;
        }
        written
    }

    /// Follows a program with its arguments.
    fn line(
        &mut self,
        line: Vec<String>,
        blocks: &[Vec<Step>],
        input: &Input,
    ) -> Asks<Vec<String>> {
        let length: usize = line.iter().map(String::len).sum();
        if line.is_empty() || !self.spend(COMMAND + length * RULES) {
            return Ok(Vec::new());
        }
        if self.depth > DEEPEST {
            self.unclear = Some(TOO_LONG);
            return Ok(Vec::new());
        }
        self.depth += 1;
        let written = self.program(line, blocks, input);
        self.depth -= 1;
        written
    }

    fn program(
        &mut self,
        mut line: Vec<String>,
        blocks: &[Vec<Step>],
        input: &Input,
    ) -> Asks<Vec<String>> {
        let mut program = line.remove(0);
        if self.state.language == Language::Bash {
            // Windows programs get `/x` then. With one slash, the bash of Git would take it for a path.
            let is_doubled = |argument: &&mut String| {
                let rest = argument.strip_prefix("//");
                rest.is_some_and(|rest| !rest.is_empty() && !rest.contains(['/', '\\']))
            };
            line.iter_mut()
                .filter(is_doubled)
                .for_each(|argument| argument.replace_range(..1, ""));
        }
        if program == "git"
            && let Some(folder) = self.environment("GIT_WORK_TREE")
        {
            line.splice(0..0, ["--work-tree".into(), folder]);
        }
        if let Some(full) = self.state.aliases.get(&program.to_lowercase()) {
            program.clone_from(full);
        }
        if let Some(function) = self.state.functions.get(&program).cloned() {
            let given = line.iter().map(Argument::new).collect();
            return self.function(&function, given, blocks, input);
        }

        self.find_shares(&program, &line);
        if let Some(reason) = self.is_unseen(&program) {
            return Err(reason);
        }
        // Without its folder, it can also be a program with the same name.
        if let Some(written) = self.run_written(&program, &line, input)?
            && program.contains(['/', '\\'])
        {
            return Ok(written);
        }
        let mut name = programs::name(&program, self.state.language);
        let shown = programs::shown(&program);
        if let Some(reason) = self.starts_unseen(&name, &program, &line) {
            return Err(reason);
        }
        if ["curl", "wget"].contains(&&*name) && programs::is_web_request(&line) {
            name = "invoke-webrequest".into();
        }
        // This may be about another Sepulkit than the one here.
        let state = &self.state;
        let is_elsewhere = state.is_remote
            || state.is_contained
            || state.is_in_wsl && !program.to_lowercase().ends_with(".exe");
        if name == "sepulkit" && rules::is_about_automations(&line) {
            let before = &self.automations;
            let why_ask =
                (self.situation.automation)(&self.state.folder, is_elsewhere, &line, before);
            self.automations.push(line.clone());
            if let Some(reason) = why_ask {
                return Err(reason);
            }
        }
        if name == "sepulkit"
            && rules::may_give_work(&line, input)
            && let Some(reason) = (self.situation.work)(is_elsewhere, &line, input)
        {
            self.note(reason);
        }
        if name == "sc" && self.state.language == Language::PowerShell {
            // The old PowerShell takes it for `Set-Content`, and everybody else for the program that's
            // about services.
            let is_path = |argument: &String| argument.contains(['/', '\\', '.']);
            if !input.is_empty() || line.first().is_some_and(is_path) {
                name = "set-content".into();
            }
        }
        if programs::changes_variables(&name) {
            // `NAME=value`, `--unset=NAME` and `env:NAME`
            let mut names = line.iter().flat_map(|it| it.split(['=', ':', '\\', '/']));
            if let Some(reason) = names.find_map(changes_own_variable) {
                self.note(reason);
            }
        }
        if ["echo", "printf", "write-output"].contains(&&*name) && line.len() > MOST_VALUES {
            // What comes out of it matters more than what goes in.
            self.unclear = Some(TOO_LONG);
        }
        let is_only_a_test = rules::is_only_a_test(&name, &line);
        let around = Around {
            variable: &|name| self.environment(name),
            input,
            is_remote: self.state.is_remote,
            cluster: &|| self.cluster(&name, &line),
        };
        if !is_only_a_test && let Some((culprit, does)) = rules::look_up(&name, &line, &around) {
            let culprit = format!("{shown} {culprit}");
            let reason = format!("{} {does}.", trust::quote(culprit.trim()));
            if does != rules::LATER {
                return Err(reason);
            }
            self.note(reason);
        }
        // Only the shell itself knows all of its functions, and none of the programs that it starts.
        let is_shell = [
            ".",
            "source",
            "eval",
            "trap",
            "foreach-object",
            ".foreach",
            "invoke-expression",
        ];
        let functions = match is_shell.contains(&&*name) {
            true => None,
            false => {
                let exported = self.exported_functions();
                Some(mem::replace(&mut self.state.functions, exported))
            }
        };
        self.build(&name, &line);
        let written = self.starts_others(&name, &line, blocks, input);
        if let Some(functions) = functions {
            self.state.functions = functions;
        }
        if let Some(written) = written? {
            return Ok(written);
        }
        if self.changes_state(&name, &line, input) {
            return Ok(Vec::new());
        }
        let from_blocks = self.blocks_of(&name, &line, blocks, input)?;
        // A script from there, such as one that belongs to a skill, may well use its own files. An
        // interpreter also gets it without its folder.
        let is_file = program.contains(['/', '\\']) || shown.contains('.');
        if !is_file || !self.is_own_setting(&program) {
            self.look_for_own_settings(&name, &line)?;
        }
        self.look_for_keys(&name, &line)?;
        self.unpack(&name, &line, input);
        // The old PowerShell shows that, and the real `wget` puts it into a file.
        let is_shown = name == "wget" && self.state.language == Language::PowerShell;
        let loaded = network::loaded(&name, &line).map(|loaded| self.load(loaded, is_shown));
        if !is_only_a_test {
            if let Some(code) = code::of(&name, &line, input) {
                self.follow_code(shown, &code, &name)?;
            }
            let (harms, moves) = (harms(&name, &line, input), moved(&name, &line, input));
            if harms.is_empty() && moves.is_empty() {
                self.guess(&name, &line);
            }
            let mut judged = Ok(());
            for (harm, path) in harms {
                // Git also knows a worktree by the end of its path.
                let is_worktree = name == "git" && line.iter().any(|it| it == "worktree");
                if is_worktree && !self.is_there(&path) {
                    self.places.loses_something();
                }
                judged = judged.and(self.judge(harm, shown, &path));
                let inside = path.strip_suffix('*');
                let inside = inside.and_then(|it| it.strip_suffix(['/', '\\']));
                let path = inside.unwrap_or(&path);
                let is_known = !path.is_empty() && !path.contains([UNKNOWN, '*', '?', '[']);
                if harm == Harm::Deletes && is_known && !self.state.is_contained {
                    self.files.gone.push(self.place(path));
                }
            }
            judged?;
            if let Some(written) = written_file(&name, &line, input) {
                self.remember(&written.file, &written.text, written.is_added);
            }
            for moved in moves {
                self.follow_moved(shown, &moved)?;
                self.take_along(&moved);
            }
            if let Some(duplicated) = duplicated(&name, &line) {
                self.take_along(&duplicated);
            }
        }
        self.makes_things |= !programs::makes_nothing(&name, &line);
        if !from_blocks.is_empty() && name != "where-object" {
            return Ok(from_blocks);
        }
        if let Some(loaded) = loaded {
            return Ok(loaded);
        }
        let written = self.written(&name, &line, input);
        self.spend(written.iter().map(String::len).sum());
        Ok(written)
    }

    /// Stands for something from this computer.
    fn mark_for(&mut self, computer: String) -> String {
        // The last mark is for all that are too many.
        let is_last = self.computers.len() + 1 >= network::MOST;
        let computer = if is_last { String::new() } else { computer };
        let mut known = self.computers.iter();
        let number = known.position(|it| *it == computer).unwrap_or_else(|| {
            self.computers.push(computer);
            self.computers.len() - 1
        });
        network::from(number)
    }

    /// Takes note of a folder with files from the network.
    fn unpack(&mut self, name: &str, arguments: &[String], input: &Input) {
        let Some(folder) = network::unpacked(name, arguments) else {
            return;
        };
        let from = match network::cloned_from(name, arguments) {
            Some(computer) => Some(self.mark_for(computer)),
            None => {
                let from = input.iter().find_map(|text| network::part_of(text));
                from.or_else(|| self.loaded_text(arguments))
            }
        };
        if let Some(from) = from.filter(|_| !self.state.is_contained) {
            self.files.unpacked.push((self.place(&folder), from));
        }
    }

    /// Takes note of other computers from which a command uses files, as in `\\a.example\x\y.exe`.
    fn find_shares(&mut self, program: &str, arguments: &[String]) {
        let is_windows = cfg!(windows) || self.state.language == Language::PowerShell;
        let is_share = |it: &&str| it.starts_with("//") || it.starts_with("\\\\");
        let all = iter::once(program).chain(arguments.iter().map(String::as_str));
        for path in all.filter(|it| is_windows && is_share(it)) {
            let path = self.place(path);
            let Some(computer) = network::shared_from(&path) else {
                continue;
            };
            // `//a.example@SSL/x`
            let end = path[2..].find('/').map_or(path.len(), |at| at + 2);
            let folder = path[..end].to_owned();
            if self.left.get() == 0 || self.state.is_contained {
                return;
            } else if self.unpacked_with(&folder).is_none() {
                let mark = self.mark_for(computer.into());
                self.files.unpacked.push((folder, mark));
            }
        }
    }

    /// Takes note of what's made in a folder from the network.
    fn build(&mut self, name: &str, arguments: &[String]) {
        const RESULTS: [&str; 5] = ["dist", "build", "target", "out", "node_modules"];
        if self.files.unpacked.is_empty() {
            return;
        }
        let Some(folder) = network::built(name, arguments).map(|folder| self.place(&folder)) else {
            return;
        };
        if self.unpacked_with(&folder).is_none() {
            return;
        }
        // With other files next to them, it was about these.
        let folders = match folder == self.place(".") && self.has_others(&folder) {
            true => RESULTS.map(|name| within(&folder, name)).into(),
            false => vec![folder],
        };
        let built = folders.into_iter().map(|folder| (folder, String::new()));
        self.files.unpacked.extend(built);
    }

    /// The folder from the network that a path is in, and its mark.
    fn unpacked_with(&self, path: &str) -> Option<&(String, String)> {
        let unpacked = &self.files.unpacked;
        if unpacked.is_empty() || !self.spend(unpacked.len() * ORIGIN) {
            return None;
        }
        let found = unpacked.iter().rfind(|(folder, _)| is_in(folder, path));
        found.filter(|(_, text)| !text.is_empty())
    }

    /// Whether a folder from the network also has files that were there before.
    fn has_others(&self, folder: &str) -> bool {
        let session = with_slashes(self.situation.session);
        !self.state.is_remote
            && (is_in(folder, &session)
                || is_in(&session, folder) && self.is_still(folder) == Kind::Folder)
    }

    /// What's at a place, if the script hasn't deleted that.
    fn is_still(&self, place: &str) -> Kind {
        self.spend(self.files.gone.len() * ORIGIN);
        match self.files.gone.iter().any(|gone| is_in(gone, place)) {
            true => Kind::Nothing,
            false => self.places.look(Path::new(place)).kind,
        }
    }

    /// What's in the file with this [`Self::place`], if the script has made it.
    fn text_of(&self, path: &str) -> Option<&String> {
        if let Some(text) = self.files.texts.get(path) {
            return Some(text);
        }
        let (folder, text) = self.unpacked_with(path)?;
        // Among the user's own files, only those can be from there that haven't been there before.
        let is_new = !self.has_others(folder) || self.is_still(path) == Kind::Nothing;
        is_new.then_some(text)
    }

    /// Takes note of what comes from the network. Returns what the program writes.
    fn load(&mut self, Loaded { computer, files }: Loaded, is_shown: bool) -> Vec<String> {
        let text = self.mark_for(computer);
        for file in &files {
            self.remember(file, slice::from_ref(&text), false);
        }
        if files.is_empty() || is_shown {
            vec![text]
        } else {
            Vec::new()
        }
    }

    /// Whatever is known about a file or a folder also goes for where it is from now on.
    fn take_along(&mut self, moved: &Moved) {
        if self.files.texts.is_empty() && self.files.unpacked.is_empty() {
            return;
        }
        let to = self.place(&moved.to);
        let is_folder = self.places.look(Path::new(&to)).kind == Kind::Folder;
        for from in &moved.from {
            // `x/*` and `x/.` are only what's in there. For some programs, so is `x/`.
            let is_only_content = from.ends_with(['*', '.']);
            let is_content = from.ends_with(['/', '\\']) || is_only_content;
            let from = self.place(from);
            let Some(text) = self.text_of(&from).cloned() else {
                continue;
            };
            let mut places = Vec::new();
            if is_folder && !moved.is_itself && !is_only_content {
                let name = from.rsplit('/').next().unwrap_or_default();
                places.push(within(&to, name));
            }
            if !is_folder || moved.is_itself || is_content {
                places.push(to.clone());
            }
            let is_unpacked = self.files.unpacked.iter().any(|(it, _)| *it == from);
            // `x/tool-*` is only one file if there's no folder for more.
            let is_whole = is_content && (is_folder || !from.ends_with('*'))
                || is_unpacked && !self.files.texts.contains_key(&from);
            for place in places {
                if !is_whole {
                    self.remember(&place, slice::from_ref(&text), false);
                }
                if network::number_of(&text).is_some() {
                    self.files.unpacked.push((place, text.clone()));
                }
            }
        }
    }

    /// What's in these files, if the script has made one of them.
    pub(super) fn texts(&self, files: &[String]) -> Option<Vec<String>> {
        if self.files.texts.is_empty() && self.files.unpacked.is_empty() {
            return None;
        }
        let text = |file: &String| self.text_of(&self.place(file));
        let texts: Vec<_> = files.iter().map(text).collect();
        let is_any = texts.iter().any(Option::is_some);
        let texts = texts.into_iter();
        is_any.then(|| {
            texts
                .map(|it| it.cloned().unwrap_or_else(|| UNKNOWN.into()))
                .collect()
        })
    }

    /// What's in the first of these arguments that's a file from the network. Without a folder, a word
    /// may well be something else, unless the script has made that file.
    pub(super) fn loaded_text(&self, arguments: &[String]) -> Option<String> {
        if self.files.loaded.is_empty() && self.files.unpacked.is_empty() {
            return None;
        }
        let texts = arguments.iter().filter_map(|argument| {
            let path = self.place(argument);
            match argument.contains(['/', '\\']) {
                true => self.text_of(&path),
                false => self.files.texts.get(&path),
            }
        });
        texts.filter_map(|text| network::part_of(text)).next()
    }

    /// Why the user has to be asked about a program or a script, if it has just come from the network.
    fn is_unseen(&self, code: &str) -> Option<String> {
        // Whatever it does in a container stays there.
        let number = network::number_of(code).filter(|_| !self.state.is_contained)?;
        let place = match self.computers.get(number).map(String::as_str) {
            None | Some("") => "the network".into(),
            Some(computer) => trust::quote(computer),
        };
        Some(format!(
            "This runs something from {place} that nobody has looked at."
        ))
    }

    /// The same for a file that a program starts, and for one that's a program itself.
    fn starts_unseen(&mut self, name: &str, program: &str, arguments: &[String]) -> Option<String> {
        let shown = programs::shown(program);
        let is_it = |file: &&String| {
            let (folder, name) = file.rsplit_once('/').unwrap_or_default();
            let name = name.strip_suffix(".exe").unwrap_or(name);
            name.eq_ignore_ascii_case(shown) && self.is_in_path(folder)
        };
        let has_folder = program.contains(['/', '\\']);
        let loaded = self.files.loaded.iter().filter(|_| !has_folder);
        let mut files: Vec<String> = loaded.filter(is_it).cloned().collect();
        let started = network::started_files(name, arguments).into_iter();
        let is_any = !self.files.unpacked.is_empty();
        let started = started.map(
            |file| match is_any && network::is_word_a_file(name, &file) {
                true if !network::opens(name) || !self.is_installed(&file) => format!("./{file}"),
                _ => file,
            },
        );
        files.extend(started.filter(|it| !network::opens(name) || !self.is_only_shown(name, it)));
        let text = self.loaded_text(&files);
        let text = text.or_else(|| Some(self.mark_for(network::started_from(name, arguments)?)));
        // The program itself can be an argument, too.
        let takes_code = ["add-type", "[reflection.assembly]::load"].contains(&name);
        let mut codes = arguments.iter().filter(|_| takes_code);
        let text = text.or_else(|| codes.find(|it| network::number_of(it).is_some()).cloned());
        self.is_unseen(&text?)
    }

    /// Whether the programs in a folder are found without it.
    fn is_in_path(&self, folder: &str) -> bool {
        let Some(path) = self.environment("PATH") else {
            // Any other one may well be.
            return folder != self.state.folder;
        };
        let is_it = |it: &str| {
            let it = self.place(it);
            it.trim_end_matches('/').eq_ignore_ascii_case(folder)
        };
        programs::folders_in(&path).any(is_it)
    }

    /// Whether a shell finds a program without its folder.
    fn is_installed(&self, program: &str) -> bool {
        let path = self.environment("PATH").unwrap_or_default();
        if !self.spend(path.len() * ORIGIN) {
            return false;
        }
        let is_there = |folder: &str| {
            let file = within(&self.place(folder), program);
            self.places.look(Path::new(&file)).kind == Kind::File
        };
        programs::folders_in(&path).any(is_there)
    }

    /// Whether a program only shows something if it gets that to start: a document, a folder, or an
    /// address.
    fn is_only_shown(&self, name: &str, file: &str) -> bool {
        let file = file.trim_end_matches(['/', '\\']);
        let place = self.place(file);
        let is_from_network = network::number_of(file).is_some();
        // What has only got another name is in both lists.
        let is_file = self.files.texts.contains_key(&place);
        let is_folder = || self.files.unpacked.iter().any(|(it, _)| *it == place);
        // Without an ending, Windows doesn't run it.
        let end = file.rsplit(['/', '\\']).next().unwrap_or_default();
        let has_no_ending = || !end.contains(['.', UNKNOWN]);
        file.starts_with("http://")
            || file.starts_with("https://")
            || network::is_document(file)
            || is_from_network && self.text_of(&place).is_none()
            || !is_file && is_folder()
            || ["explorer", "invoke-item"].contains(&name) && has_no_ending()
    }

    /// Judges what code does, as far as it says that itself.
    fn follow_code(&mut self, program: &str, code: &str, language: &str) -> Asks {
        const EACH: usize = 20;
        if let Some(reason) = self.is_unseen(code) {
            return Err(reason);
        }
        if !self.spend(code.len() * EACH) {
            return Ok(());
        }
        let home = self.home();
        let path = |path: String| match path.strip_prefix('~') {
            Some(rest) => format!("{home}{rest}"),
            None => path,
        };
        self.apart(|this| {
            let temporary = this.temporary_folder();
            let found = code::look_through(code, language, &temporary, &this.left);
            if !this.state.is_remote && !this.state.is_contained {
                let deletes = found.iter().any(|it| matches!(it, Does::Deletes(_)));
                this.places
                    .guess_from_code(code, &this.state.folder, deletes);
            }
            let mut judged = Ok(());
            for does in found {
                let nothing = Input::default();
                judged = judged.and(match does {
                    Does::Deletes(it) => this.judge(Harm::Deletes, program, &path(it)),
                    Does::Replaces(it) => this.judge(Harm::Replaces, program, &path(it)),
                    Does::Adds(it) => this.look_at_addition(&path(it)),
                    Does::Goes(it) => {
                        this.go_to(this.absolute(&path(it)));
                        Ok(())
                    }
                    Does::Starts(line) => this.line(line, &[], &nothing).map(drop),
                    Does::Runs(script) => {
                        let shell = match cfg!(windows) {
                            true => ["cmd", "/c"],
                            false => ["sh", "-c"],
                        };
                        let line = shell.map(Into::into).into_iter().chain([script]);
                        this.line(line.collect(), &[], &nothing).map(drop)
                    }
                });
            }
            judged
        })
    }

    fn judge(&self, harm: Harm, program: &str, path: &str) -> Asks {
        let path = self.absolute(path);
        let is_remote = self.state.is_remote;
        let mut judged = Ok(());
        if !self.state.is_contained {
            if path.starts_with(UNKNOWN) && !is_remote {
                // Most likely, it's about something here.
                match harm {
                    Harm::Deletes => self.places.loses_something_in(&self.state.folder),
                    Harm::Replaces => self.places.may_replace(&within(&self.state.folder, &path)),
                    _ => {}
                }
            }
            judged = self.places.judge(harm, program, &path, is_remote);
        }
        if !is_remote {
            for path in self.origins_of(path, harm == Harm::Replaces) {
                judged = judged.and(self.places.judge(harm, program, &path, false));
            }
        }
        judged
    }

    /// Whatever a program gets, it could write into that.
    fn guess(&self, name: &str, arguments: &[String]) {
        let is_here = !self.state.is_remote && !self.state.is_contained;
        // What git does to files is known.
        let is_known = name == "git"
            || PACKERS.split(' ').any(|it| it == name)
            || programs::only_reads(name, arguments)
            || programs::makes_nothing(name, arguments);
        if is_here && !is_known {
            let names = programs::changed(name, arguments).into_iter();
            let names = names.flat_map(|it| {
                // `--file=path` and `-Path:path`
                let value = it
                    .strip_prefix('-')
                    .and_then(|it| it.split_once(['=', ':']));
                [Some(it), value.map(|(_, value)| value)]
            });
            let names: Vec<&str> = names.flatten().collect();
            self.places
                .guess_from(names.iter().copied(), &self.state.folder);
            // It can have got that name just now.
            let origins = |name: &&str| self.origins_of(self.absolute(name), true);
            let origins: Vec<String> = names.iter().flat_map(origins).collect();
            self.places
                .guess_from(origins.iter().map(String::as_str), "");
        }
    }

    /// Takes note of what's in a file from now on.
    fn remember(&mut self, path: &str, content: &[String], is_added: bool) {
        if self.state.is_contained {
            return;
        }
        let path = self.place(path);
        let mut text = content.join("\n");
        // If it's from the network, the same words mean the same file, even if nobody knows which one.
        let is_loaded = network::number_of(&text).is_some();
        // Of another computer, nobody knows the home folder either.
        let inside = path.strip_prefix(&self.home()).unwrap_or(&path);
        if inside.contains(UNKNOWN) && !is_loaded {
            return;
        }
        if is_added {
            let look = || self.places.look(Path::new(&path)).kind;
            let is_new = || !self.state.is_remote && look() == Kind::Nothing;
            let before = match self.files.texts.get(&path) {
                Some(before) => before,
                None if is_new() => "",
                None => &UNKNOWN.to_string(),
            };
            text = format!("{before}\n{text}");
        }
        if self.spend(text.len()) {
            if is_loaded && !self.files.loaded.contains(&path) {
                self.files.loaded.push(path.clone());
            }
            self.files.texts.insert(path, text);
        }
    }

    /// Follows a file that this script has written before. Returns `None` if it's another one, or if
    /// only a part of it is known.
    fn run_written(
        &mut self,
        file: &str,
        arguments: &[String],
        input: &Input,
    ) -> Asks<Option<Vec<String>>> {
        let end = file.rsplit('.').next().unwrap_or_default().to_lowercase();
        // `test` isn't `./test` in most shells, and `npm.cmd` has nothing to do with what was unpacked
        // here.
        let is_from_here = || {
            self.state.is_cmd
                && !self.files.unpacked.is_empty()
                && network::is_word_a_file("cmd", file)
                && !self.is_installed(file)
        };
        let is_path = file.contains(['/', '\\']) || is_from_here();
        let path = self.place(file);
        let text = match is_path {
            true => self.text_of(&path),
            false => self.files.texts.get(&path),
        };
        let is_here =
            |text: &&String| is_path || file.contains('.') || network::number_of(text).is_none();
        let Some(text) = text.filter(is_here).cloned() else {
            return Ok(None);
        };
        let is_known = !text.contains(UNKNOWN);
        let code = match &*end {
            "py" => "python",
            "js" | "mjs" | "cjs" | "ts" | "mts" => "node",
            "rb" => "ruby",
            "pl" => "perl",
            _ => "",
        };
        let written = if !code.is_empty() {
            self.follow_code(programs::shown(file), &text, code)?;
            unknown()
        } else if ["cmd", "bat"].contains(&&*end) {
            self.batch(&text)?
        } else {
            let language = match &*end {
                "ps1" => Language::PowerShell,
                _ => Language::Bash,
            };
            let given = arguments.iter().map(Argument::new).collect();
            let place = self.place_of(file);
            self.process(language, Some(text), input, |this| {
                this.state.arguments = Some(given);
                for (name, value) in place {
                    this.set(name, value);
                }
            })?
        };
        Ok(is_known.then_some(written))
    }

    /// The variables with which a script knows where it is.
    fn place_of(&self, file: &str) -> [(&'static str, Vec<String>); 4] {
        let file = self.absolute(file);
        let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
        [
            ("psscriptroot", vec![folder.into()]),
            ("pscommandpath", vec![file.clone()]),
            ("BASH_SOURCE", vec![file.clone()]),
            ("0", vec![file]),
        ]
    }

    /// Follows a script for `cmd`.
    fn batch(&mut self, script: &str) -> Asks<Vec<String>> {
        self.spend(script.len());
        let steps = cmd::parse(script);
        self.apart(|this| {
            this.state.is_cmd = true;
            this.steps_in(Language::PowerShell, &steps)
        })
    }

    /// Something is added to a file. That only matters for those that say what an agent may do and
    /// what it's told, but any name can lead there.
    fn look_at_addition(&self, path: &str) -> Asks {
        let path = self.absolute(path);
        if self.state.is_remote || path.contains(UNKNOWN) {
            return Ok(());
        }
        let own = self.situation.own_settings;
        let itself = (!self.state.is_contained).then(|| path.clone());
        let mut all = self.origins_of(path, true).into_iter().chain(itself);
        match all.any(|path| own.contain(&self.places.look(Path::new(&path)).path)) {
            true => Err(trust::OWN.into()),
            false => Ok(()),
        }
    }

    /// Where everything that will be at a path is now. If something gets another content, that `goes_through`
    /// links. In all other cases, it doesn't happen to what they lead to.
    fn origins_of(&self, path: String, goes_through: bool) -> Vec<String> {
        let inside = |path: &str, folder: &str| -> Option<String> {
            let rest = path.strip_prefix(folder)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| rest.into())
        };
        let mut found = Vec::new();
        let mut open = vec![path];
        while let Some(path) = open.pop().filter(|_| found.len() < MOST) {
            if self.origins.is_empty() || !self.spend(self.origins.len() * ORIGIN) {
                break;
            }
            let path = without_parents(&path);
            // `x/*` is also about what was moved to `x/a`.
            let folder = match path.rsplit_once('/') {
                Some((folder, name)) if name.contains([UNKNOWN, '*', '?', '[']) => folder,
                _ => &path,
            };
            for Origin { new, old, is_link } in &self.origins {
                let origin = match inside(&path, new) {
                    Some(rest) if !is_link || goes_through || !rest.is_empty() => {
                        format!("{old}{rest}")
                    }
                    _ if !is_link && inside(new, folder).is_some() => old.clone(),
                    _ => continue,
                };
                if !found.contains(&origin) {
                    found.push(origin.clone());
                    open.push(origin);
                }
            }
        }
        found
    }

    /// Takes note of what's at another place from now on.
    fn follow_moved(&mut self, program: &str, moved: &Moved) -> Asks {
        let to = self.place(&moved.to);
        if self.state.is_remote || self.state.is_contained {
            return Ok(());
        }
        let to = to.trim_end_matches('/');
        let is_known = !to.contains(UNKNOWN);
        let is_folder = is_known && self.places.look(Path::new(to)).kind == Kind::Folder;
        if !moved.is_link {
            self.mix(program, moved, to, is_folder);
        }
        if !is_known {
            return Ok(());
        }
        let discards = !moved.is_link && self.places.are_temporary_in(to);
        let mut judged = Ok(());
        for from in moved.from.iter().take(MOST_VALUES) {
            if discards {
                judged = judged.and(self.judge(Harm::Discards, program, from));
            }
            let from = self.absolute(from);
            let old = from.trim_end_matches('/');
            let Some((folder, name)) = old.rsplit_once('/') else {
                continue;
            };
            let is_link = moved.is_link;
            let mut note = |new: String, old: &str| {
                let old = old.to_owned();
                self.origins.push(Origin { new, old, is_link });
            };
            if name.contains([UNKNOWN, '*', '?', '[']) {
                // All of it goes there.
                note(to.into(), folder);
            }
            // `[id].tsx` can also be its name.
            if name.contains([UNKNOWN, '*', '?']) {
                continue;
            }
            if !moved.is_itself {
                note(within(to, name), old);
            }
            // A folder that isn't there yet may only get another name.
            if moved.is_itself || !is_folder {
                note(to.into(), old);
            }
        }
        judged
    }

    /// If several get the same name, only the last one is left. That's so if there's no such folder, or if they
    /// come from several ones.
    fn mix(&self, program: &str, moved: &Moved, to: &str, is_folder: bool) {
        for from in moved.from.iter().take(MOST_VALUES) {
            let from = self.absolute(from);
            let pattern = from.find([UNKNOWN, '*', '?', '[']);
            let is_deep = pattern.is_some_and(|at| from[at..].contains(['/', UNKNOWN]));
            let are_many = pattern.is_some() || moved.from.len() > 1;
            // On another drive, they're copies, so nobody could tell what has only moved.
            let drive = |path: &str| path.get(..2).map(str::to_lowercase);
            let is_near = cfg!(unix) || to.contains(UNKNOWN) || drive(to) == drive(&from);
            if are_many && is_near && (!is_folder || is_deep || moved.is_piped) {
                // Nobody has to agree to that.
                let _ = self.judge(Harm::Moves, program, &from);
            }
        }
    }

    /// Asks if a program gets a path to Sepulkit's own settings, unless it's known what it does with
    /// it.
    fn look_for_own_settings(&self, name: &str, arguments: &[String]) -> Asks {
        if programs::adds(name) {
            for path in arguments.iter().filter(|argument| !is_option(argument)) {
                self.look_at_addition(path)?;
            }
        }
        if programs::only_reads(name, arguments) || programs::makes_nothing(name, arguments) {
            return Ok(());
        }
        // These don't say which files they change in the current folder.
        if programs::unpacks(name, arguments) && self.is_own_setting(".") {
            return Err(trust::OWN.into());
        }
        let builds = programs::builds(name);
        // In there, whoever builds something may do that.
        let is_own_folder = builds && self.is_own_setting(".");
        if builds && !self.is_in_own_setting(".") {
            let mut places = programs::built_in(name, arguments).into_iter();
            if places.any(|place| self.is_own_setting(&place)) {
                return Err(trust::OWN.into());
            }
        }
        for argument in programs::changed(name, arguments) {
            // Most words are something else. Only some programs make a file of each.
            let is_word = !argument.contains(['/', '\\', '.', '~']);
            if is_word && !programs::creates(name) && !self.is_there(argument) {
                continue;
            }
            // `of=path`, `--file=path` and `-Path:path`
            let value = argument.split_once('=').or_else(|| {
                let option = is_option(argument).then_some(argument)?;
                option.split_once(':')
            });
            let is_path = |path: &str| {
                let is_inside = path.contains(['/', '\\']) && !is_own_folder;
                !builds || is_inside || self.is_absolute(path)
            };
            let value = value.filter(|(_, value)| is_path(value));
            // In a folder with such files, everything else would look like one of them.
            let may_be_path = is_path(argument)
                && !is_option(argument)
                && !is_on_server(argument)
                && !argument.contains("://")
                && !argument.contains(char::is_whitespace);
            if value.is_some_and(|(_, value)| self.is_own_setting(value))
                || (may_be_path || self.is_absolute(argument)) && self.is_own_setting(argument)
            {
                return Err(trust::OWN.into());
            }
        }
        Ok(())
    }

    /// Asks if a program gets a file with keys of the user, also if it only reads it.
    fn look_for_keys(&self, name: &str, arguments: &[String]) -> Asks {
        let is_elsewhere = self.state.is_remote || self.state.is_contained;
        let may_have_one = |argument: &String| {
            let value = argument.split_once(['=', ':']).map(|(_, value)| value);
            let mut paths = [Some(&**argument), value].into_iter().flatten();
            // `curl -d @path`
            paths.any(|path| self.has_key(path.trim_start_matches('@')))
        };
        match !is_elsewhere && !programs::only_names(name) && arguments.iter().any(may_have_one) {
            true => Err(trust::KEYS.into()),
            false => Ok(()),
        }
    }

    /// Whether this is a path to such a file, or code with one in it.
    fn has_key(&self, text: &str) -> bool {
        let (folder, last) = text.rsplit_once(['/', '\\']).unwrap_or((".", text));
        let mut keys = self.situation.own_settings.keys().iter();
        keys.any(|key| {
            let (Some(own), Some(name)) = (key.parent(), key.file_name()) else {
                return false;
            };
            let name = name.to_string_lossy();
            if fits(last, &name) {
                let folder = self.absolute(folder);
                let folder = self.places.look(Path::new(&folder)).path;
                return paths::is_in(&folder, own) && paths::is_in(own, &folder);
            }
            let own = own.file_name().unwrap_or_default().to_string_lossy();
            let text = text.replace('\\', "/").replace("//", "/");
            text.contains(&format!("{own}/{name}"))
        })
    }

    fn is_there(&self, path: &str) -> bool {
        let path = self.absolute(path);
        self.places.look(Path::new(&path)).kind != Kind::Nothing
    }

    fn is_absolute(&self, path: &str) -> bool {
        path.starts_with(['/', '\\', '~']) || path.chars().nth(1) == Some(':')
    }

    /// The same goes for a folder that has hardly anything else in it.
    fn is_own_setting(&self, path: &str) -> bool {
        let own = self.situation.own_settings;
        let home = self.situation.start.home.as_deref().map(Path::new);
        self.maybe_own(path).is_some_and(|path| {
            own.contain(&path) || own.are_right_in(&path) && home != Some(&path)
        })
    }

    fn is_in_own_setting(&self, path: &str) -> bool {
        let own = self.situation.own_settings;
        self.maybe_own(path).is_some_and(|path| own.contain(&path))
    }

    /// The real path, if it can be about one of the user's own settings.
    fn maybe_own(&self, path: &str) -> Option<PathBuf> {
        let path = self.absolute(path);
        let is_elsewhere = self.state.is_remote || self.state.is_contained;
        let may_be = !is_elsewhere && self.situation.own_settings.may_contain(&path);
        may_be.then(|| self.places.look(Path::new(&path)).path)
    }

    /// Handles commands that change the folder or variables. Returns whether it was one.
    fn changes_state(&mut self, name: &str, arguments: &[String], input: &Input) -> bool {
        let is_powershell = self.state.language == Language::PowerShell;
        if let Some(chosen) = rules::chosen_cluster(name, arguments) {
            // That doesn't change anything here, but whatever comes after it.
            let file = self.settings_of_clusters(arguments);
            self.set(&chosen_in(&file), vec![chosen]);
            return false;
        }
        let target = || {
            if is_powershell {
                let paths = Parameters::new(arguments).paths();
                // `cd /d x` in `cmd`
                paths
                    .into_iter()
                    .find(|path| !path.eq_ignore_ascii_case("/d"))
            } else {
                let mut arguments = arguments.iter();
                let target = arguments.find(|it| *it == "-" || !is_option(it));
                target.cloned()
            }
        };
        // No shell goes there: `cd my folder`
        let has_too_many = || match is_powershell {
            true => Parameters::new(arguments).paths().len() > 1,
            false => plain(arguments, "").len() > 1,
        };
        match name {
            "cd" | "set-location" if !arguments.iter().any(|it| it == "/d") && has_too_many() => {
                self.state.missing = target().map(|folder| self.absolute(&folder));
            }
            "cd" | "set-location" => match target().as_deref() {
                Some("-") => mem::swap(&mut self.state.folder, &mut self.state.previous_folder),
                Some(folder) => self.try_to_go_to(folder),
                None => self.go_to(self.home()),
            },
            "pushd" | "push-location" => {
                self.spend(self.state.folder.len());
                self.state.pushed_folders.push(self.state.folder.clone());
                if let Some(folder) = target() {
                    self.try_to_go_to(&folder);
                }
            }
            "popd" | "pop-location" => {
                // Somebody else may have come here with `pushd`.
                let unknown = self.state.has_unseen_variables.then(|| UNKNOWN.to_string());
                if let Some(folder) = self.state.pushed_folders.pop().or(unknown) {
                    self.go_to(folder);
                }
            }
            "read" if !is_powershell => self.read(arguments, input),
            "mapfile" | "readarray" => {
                let lines = input.iter().flat_map(|text| text.lines());
                let mut lines: Vec<String> = lines.map(Into::into).collect();
                if lines.is_empty() {
                    lines = unknown();
                }
                for name in plain(arguments, "-d -n -O -s -u -C -c") {
                    self.set(&name, lines.clone());
                }
            }
            "shift" => {
                let count = arguments.first().and_then(|count| count.parse().ok());
                if let Some(arguments) = &self.state.arguments {
                    let rest = arguments.iter().flat_map(|argument| &argument.values);
                    let rest = rest.skip(count.unwrap_or(1));
                    self.state.arguments = Some(rest.map(Argument::new).collect());
                }
            }
            "set" if !is_powershell => {
                if let Some(at) = arguments.iter().position(|argument| argument == "--") {
                    let given = arguments[at + 1..].iter();
                    self.state.arguments = Some(given.map(Argument::new).collect());
                } else if arguments.iter().any(|it| it == "-a" || it == "allexport") {
                    self.state.exported.insert(ALL.into());
                }
            }
            // Only running them would tell what these variables get.
            "let" if !is_powershell => {
                let names = arguments.iter().flat_map(|it| bash::set_by_arithmetic(it));
                names.for_each(|name| self.set(&name, unknown()));
            }
            "getopts" if arguments.len() > 1 => self.set(&arguments[1], unknown()),
            "printf" if !is_powershell && arguments.first().is_some_and(|it| it == "-v") => {
                if let [_, name, rest @ ..] = arguments {
                    self.set(name, self.written("printf", rest, input));
                }
            }
            "set-item" if arguments.iter().any(|it| starts_with(it, "env:")) => {
                let parameters = Parameters::new(arguments);
                if let [name, values @ ..] = &*parameters.paths() {
                    let given = parameters.get("value").map(Into::into);
                    let given = given.or_else(|| values.first().cloned());
                    self.state.has_unseen_variables |= name.contains(UNKNOWN);
                    self.set(
                        &name.to_lowercase(),
                        given.map_or_else(unknown, |it| vec![it]),
                    );
                }
            }
            "[environment]::setenvironmentvariable" => {
                if let [name, value, ..] = arguments {
                    self.state.has_unseen_variables |= name.contains(UNKNOWN);
                    self.set(&format!("env:{}", name.to_lowercase()), vec![value.clone()]);
                }
            }
            "unset" => {
                let is_function = find_option(arguments, "-f").is_some();
                for name in plain(arguments, "") {
                    match is_function {
                        true => drop(self.state.functions.remove(&name)),
                        false => self.set(&name, Vec::new()),
                    }
                }
            }
            "set-alias" | "new-alias" => {
                let parameters = Parameters::new(arguments);
                let mut plain = parameters.plain.iter().copied();
                let name = parameters.get("name").or_else(|| plain.next());
                let full = parameters.get("value").or_else(|| plain.next());
                if let Some((name, full)) = name.zip(full) {
                    let aliases = &mut self.state.aliases;
                    aliases.insert(name.to_lowercase(), full.into());
                }
            }
            "set-variable" | "new-variable" => {
                let parameters = Parameters::new(arguments);
                let name = parameters.get("name").or(parameters.plain.first().copied());
                if let Some(name) = name {
                    self.set(&name.to_lowercase(), unknown());
                }
            }
            "." | "source" | "import-module" => self.state.has_unseen_variables = true,
            // `D:` goes to that drive, most likely to its root.
            _ if name.len() == 2 && name.ends_with(':') && self.is_absolute(name) => {
                self.go_to(format!("{}/", name.to_uppercase()));
            }
            "export" | "declare" | "typeset" | "local" | "readonly" => {
                let options = arguments.iter().filter(|argument| is_option(argument));
                let options: String = options.map(String::as_str).collect();
                for argument in arguments.iter().filter(|argument| !is_option(argument)) {
                    if options.contains('f') {
                        // A function, and only `export` does something with it.
                        self.state.exported.insert(as_function(argument));
                        continue;
                    }
                    let variable = argument.split('=').next().unwrap_or_default();
                    let variable = variable.trim_end_matches('+').to_owned();
                    self.state.has_unseen_variables |= variable.contains(UNKNOWN);
                    if name == "export" || options.contains('x') {
                        self.state.exported.insert(variable.clone());
                    }
                    if !["export", "readonly"].contains(&name) && !options.contains('g') {
                        self.state.declared.insert(variable);
                    }
                }
            }
            _ => {
                if is_powershell {
                    // Such a script may have been started with `.`.
                    self.state.has_unseen_variables |= name.ends_with(".ps1");
                    if let Some(name) = Parameters::new(arguments).get("outvariable") {
                        let name = name.trim_start_matches('+').to_lowercase();
                        self.set(&name, unknown());
                    }
                }
                return false;
            }
        }
        true
    }

    /// `read a b` in bash takes the next line apart.
    fn read(&mut self, arguments: &[String], input: &Input) {
        let is_all = value(arguments, &["-d"]).is_some_and(|end| end.is_empty());
        // The rest is for whatever reads next.
        let line = if ptr::eq(&**input, &*self.state.input) {
            let input = Rc::make_mut(&mut self.state.input);
            match input.first_mut() {
                None => None,
                Some(text) => match text.split_once('\n') {
                    Some((line, rest)) if !is_all && !rest.is_empty() => {
                        let line = line.to_owned();
                        *text = rest.to_owned();
                        Some(line)
                    }
                    _ => Some(input.remove(0)),
                },
            }
        } else {
            input.first().cloned()
        };
        let line = line.unwrap_or_else(|| UNKNOWN.into());
        // The rest is only copied, and that's quick.
        self.spend(line.len() + input.iter().map(String::len).sum::<usize>() / 16);
        let line = match line.split_once('\n') {
            Some((line, _)) if !is_all => line,
            _ => &line,
        };

        let mut names = plain(arguments, "-p -t -n -N -d -u -i");
        if names.is_empty() {
            names.push("REPLY".into());
        }
        let separators = self.state.variables.get("IFS").and_then(|it| it.first());
        let mut fields: Vec<String> = match separators {
            // All of it is one field.
            Some(separators) if separators.is_empty() => vec![line.into()],
            Some(separators) if !separators.contains(UNKNOWN) => {
                let separators: Vec<char> = separators.chars().collect();
                line.split(&*separators).map(Into::into).collect()
            }
            _ => {
                let fields = line.split(SPACES).filter(|field| !field.is_empty());
                fields.map(Into::into).collect()
            }
        };
        if find_option(arguments, "-a").is_some() {
            self.set(&names[0], fields);
            return;
        }
        // The last name gets the rest. What isn't known may have more fields.
        if fields.len() > names.len() {
            let rest = fields.split_off(names.len() - 1).join(" ");
            fields.push(rest);
        }
        let missing = if line.contains(UNKNOWN) {
            UNKNOWN.into()
        } else {
            String::new()
        };
        fields.resize(names.len(), missing);
        for (name, field) in names.iter().zip(fields) {
            self.set(name, vec![one_of(&field)]);
        }
    }

    /// A shell stays where it is if there's no such folder, and goes on with the next command. A script
    /// can also end there, but then it wouldn't do anything at all.
    fn try_to_go_to(&mut self, folder: &str) {
        // It's an empty variable then.
        if folder.is_empty() {
            return;
        }
        let folder = self.absolute(folder);
        let is_elsewhere = self.state.is_remote || self.state.is_contained;
        let is_known = !is_elsewhere && !folder.contains(UNKNOWN);
        let is_missing = is_known
            && !self.makes_things
            && folder.starts_with('/') != cfg!(windows)
            && self.places.look(Path::new(&folder)).kind == Kind::Nothing;
        match is_missing {
            true => self.state.missing = Some(folder),
            false => self.go_to(folder),
        }
    }

    fn go_to(&mut self, folder: String) {
        self.state.missing = None;
        // `a/..` leads back, also through a link.
        let folder = without_parents(&folder);
        self.state.previous_folder = mem::replace(&mut self.state.folder, folder);
    }

    /// Follows the commands that a program runs. Returns `None` if there's more to look at.
    fn starts_others(
        &mut self,
        name: &str,
        arguments: &[String],
        blocks: &[Vec<Step>],
        input: &Input,
    ) -> Asks<Option<Vec<String>>> {
        let nothing = Input::default();
        if [".", "source"].contains(&name)
            && let Some(file) = arguments.first()
            && let Some(text) = self.text_of(&self.place(file)).cloned()
        {
            let place = self.place_of(file).into_iter();
            // It has the `$0` of the shell.
            let place = place.filter(|(name, _)| *name != "0");
            let place = place.map(|(name, value)| (name.to_owned(), value));
            let language = self.state.language;
            return self
                .with(place.collect(), |this| this.script(language, &text))
                .map(Some);
        }
        let line = programs::elsewhere(name, arguments, &|| self.cluster(name, arguments));
        if let Some((line, container)) = line {
            return self.elsewhere(line, container, input).map(Some);
        }
        let written = match name {
            "eval" => {
                let script = arguments.join(" ");
                self.state.has_unseen_variables |= script.contains(UNKNOWN);
                self.script(self.state.language, &script)?
            }
            "invoke-expression" => {
                let parameters = Parameters::new(arguments);
                let mut scripts: Vec<String> = parameters
                    .get("command")
                    .map(Into::into)
                    .into_iter()
                    .collect();
                scripts.extend(parameters.plain.iter().map(ToString::to_string));
                if scripts.is_empty() {
                    scripts = input.to_vec();
                }
                let mut written = Vec::new();
                for script in scripts {
                    self.state.has_unseen_variables |= script.contains(UNKNOWN);
                    written.extend(self.script(Language::PowerShell, &script)?);
                }
                written
            }
            "trap" => {
                self.traps.extend(plain(arguments, "").into_iter().next());
                Vec::new()
            }
            "bash" | "sh" | "zsh" | "dash" | "ksh" | "ash" | "fish" => {
                let (script, given) = match programs::bash_script(arguments) {
                    Script::Text(text, given) => (Some(text), given),
                    Script::Input(given) => (None, given),
                    Script::File(line) => {
                        return self.line(programs::as_file(line), &[], input).map(Some);
                    }
                };
                let mut given = given.iter();
                // The first one is the name of the script.
                let first = script.as_ref().and_then(|_| given.next());
                self.process(Language::Bash, script, input, |this| {
                    this.state.arguments = Some(given.map(Argument::new).collect());
                    if let Some(first) = first {
                        this.set("0", vec![first.clone()]);
                    }
                })?
            }
            "pwsh" | "powershell" if blocks.is_empty() => {
                let script = match programs::powershell_script(name, arguments) {
                    Script::Text(text, _) => Some(text),
                    Script::Input(_) => None,
                    Script::File(line) => {
                        return self.line(programs::as_file(line), &[], input).map(Some);
                    }
                };
                self.process(Language::PowerShell, script, input, |_| {})?
            }
            "cmd" => {
                let is_run = |it: &String| ["/c", "/k"].contains(&&*it.to_lowercase());
                let script = match arguments.iter().position(is_run) {
                    Some(at) => match &arguments[at + 1..] {
                        [script] => script.clone(),
                        // They had quotes, or they wouldn't have a space in them.
                        line => programs::joined(line, '"'),
                    },
                    None => input.join("\n"),
                };
                self.batch(&script)?
            }
            "wsl" => {
                let Some(line) = programs::inner(name, arguments) else {
                    return Ok(None);
                };
                // Only what has spaces gets quotes on the way.
                let script = (!line.is_empty()).then(|| programs::joined(&line, '\''));
                let folder = value(arguments, &["--cd"]);
                self.process(Language::Bash, script, input, |this| {
                    this.state.has_unseen_variables = true;
                    this.state.is_in_wsl = true;
                    this.set("HOME", vec!["/home/\0".into()]);
                    if let Some(folder) = folder {
                        this.state.folder = this.absolute(&folder);
                    }
                })?
            }
            "cargo" => {
                let line = programs::sepulkit_from_cargo(arguments, &self.state.folder);
                let Some(line) = line else {
                    return Ok(None);
                };
                self.line(line, &[], input)?
            }
            "su" | "runuser" | "flock" | "script" | "nix-shell"
                if let Some(script) = value(arguments, &["-c", "--command", "--run"]) =>
            {
                self.process(Language::Bash, Some(script), input, |_| {})?
            }
            "su" | "at" | "batch" => self.process(Language::Bash, None, input, |_| {})?,
            "forfiles" => {
                let option = |name: &str| {
                    let at = arguments
                        .iter()
                        .position(|it| it.eq_ignore_ascii_case(name));
                    at.and_then(|at| arguments.get(at + 1))
                };
                let folder = option("/p").map_or(".", String::as_str);
                let names = option("/m").map_or("*", String::as_str);
                let line = option("/c").map(|line| programs::split(line));
                let found = [within(folder, names)];
                self.for_each(&line.unwrap_or_default(), "@path", &found)?
            }
            "start-process" => {
                let (line, folder) = programs::started(arguments);
                if line.first().is_some_and(|it| self.is_only_shown(name, it)) {
                    return Ok(Some(Vec::new()));
                }
                self.apart(|this| {
                    if let Some(folder) = folder {
                        this.state.folder = this.absolute(folder);
                    }
                    this.line(line, &[], &nothing)
                })?
            }
            "[diagnostics.process]::start" => {
                let Some((program, given)) = arguments.split_first() else {
                    return Ok(None);
                };
                if self.is_only_shown(name, program) {
                    return Ok(Some(Vec::new()));
                }
                let given = given.iter().flat_map(|it| programs::split(it));
                let line = iter::once(program.clone()).chain(given);
                self.line(line.collect(), &[], &nothing)?
            }
            // `parallel a {} ::: b c`
            "parallel" => {
                let line = programs::inner(name, arguments).unwrap_or_default();
                let is_sign = |it: &String| it.starts_with(":::");
                let at = line.iter().position(is_sign).unwrap_or(line.len());
                let (command, given) = line.split_at(at);
                let lines = input.iter().flat_map(|text| text.lines()).map(Into::into);
                let given = given.iter().filter(|it| !is_sign(it)).cloned();
                let mut items: Vec<String> = given.chain(lines).collect();
                // What comes behind `::::` is a file with more of them.
                if items.is_empty() || line.iter().any(|it| it.starts_with("::::")) {
                    items = unknown();
                }
                if !command.is_empty() {
                    let quoted = |item: String| programs::joined(&[item], '\'');
                    items = items.into_iter().map(quoted).collect();
                }
                // It gives all of it to a shell. Without a command, the items are commands.
                let script = programs::with_items(&command.join(" "));
                self.for_each(&["sh".into(), "-c".into(), script], "{}", &items)?
            }
            "xargs" => {
                let line = programs::inner(name, arguments).unwrap_or_default();
                if line.is_empty() {
                    return Ok(Some(input.to_vec()));
                }
                let placeholder = value(arguments, &["-I", "--replace"]);
                let by_lines = placeholder.is_some()
                    || ["-0", "-d", "-L"]
                        .iter()
                        .any(|it| find_option(arguments, it).is_some());
                let split = |text: &String| -> Vec<String> {
                    if by_lines {
                        text.lines().map(Into::into).collect()
                    } else {
                        text.split_whitespace().map(Into::into).collect()
                    }
                };
                let mut items: Vec<String> = input.iter().flat_map(split).collect();
                if items.is_empty() {
                    items = unknown();
                }
                match placeholder {
                    Some(placeholder) => self.for_each(&line, &placeholder, &items)?,
                    None => self.line([line, items].concat(), &[], &nothing)?,
                }
            }
            "find" => {
                let found = found(arguments);
                let mut rest = arguments;
                while let Some(at) = rest
                    .iter()
                    .position(|it| ["-exec", "-execdir", "-ok", "-okdir"].contains(&&**it))
                {
                    rest = &rest[at + 1..];
                    let end = rest.iter().position(|it| it == ";" || it == "+");
                    let (command, after) = rest.split_at(end.unwrap_or(rest.len()));
                    self.for_each(command, "{}", &found)?;
                    rest = after;
                }
                return Ok(None);
            }
            "fd" => {
                let is_run = |it: &String| ["-x", "-X", "--exec", "--exec-batch"].contains(&&**it);
                let Some(at) = arguments.iter().position(is_run) else {
                    return Ok(None);
                };
                let found = self.written(name, &arguments[..at], &nothing);
                let mut command = arguments[at + 1..].to_vec();
                if !command.iter().any(|argument| argument.contains("{}")) {
                    command.push("{}".into());
                }
                self.for_each(&command, "{}", &found)?
            }
            // `$x.ForEach({ ... })` and `$x.Where({ ... })`
            ".foreach" | ".where" if !blocks.is_empty() => {
                let items = Rc::new(arguments.to_vec());
                let written = self.blocks(blocks, &items)?;
                match name {
                    ".where" => items.iter().map(|item| one_of(item)).collect(),
                    _ => written,
                }
            }
            // `$x.ForEach('Delete')`
            ".foreach" => {
                let Some((method, items)) = arguments.split_last() else {
                    return Ok(None);
                };
                let line = iter::once(format!(".{method}")).chain(items.iter().cloned());
                self.line(line.collect(), &[], &nothing)?
            }
            // Whatever it's for, it runs at some time.
            "[scriptblock]::create" => {
                let script = arguments.first().cloned().unwrap_or_default();
                self.script(Language::PowerShell, &script)?;
                unknown()
            }
            "foreach-object" if blocks.is_empty() => {
                // `% Delete` calls that method, and `% FullName` gets that property.
                let parameters = Parameters::new(arguments);
                let Some(member) = parameters.plain.first() else {
                    return Ok(Some(unknown()));
                };
                if powershell::is_path(member) {
                    return Ok(Some(input.to_vec()));
                }
                let mut line = vec![format!(".{member}")];
                line.extend_from_slice(input);
                self.line(line, &[], &nothing)?
            }
            _ => {
                let Some(line) = programs::inner(name, arguments) else {
                    return Ok(None);
                };
                let program = line.first().map(String::as_str).unwrap_or_default();
                let is_shell = ["command", "builtin", "time"].contains(&name);
                if !is_shell && programs::is_part_of_shells(program) {
                    // `sudo cd x` doesn't take the shell anywhere.
                    return Ok(Some(Vec::new()));
                }
                // `env A=1 program`
                let own = &arguments[..arguments.len().saturating_sub(line.len())];
                let is_bash = self.state.language == Language::Bash;
                let variables = own.iter().filter_map(|argument| {
                    let (name, value) = argument.split_once('=')?;
                    let name = if is_bash {
                        name.into()
                    } else {
                        format!("env:{}", name.to_lowercase())
                    };
                    Some((name, vec![value.to_owned()]))
                });
                let variables = variables.filter(|(name, _)| !name.contains('-')).collect();
                if line.is_empty() && name == "sudo" {
                    // `sudo -i` opens a shell.
                    return self.process(Language::Bash, None, input, |_| {}).map(Some);
                }
                let folder = programs::folder_for(name, own).map(|folder| self.absolute(&folder));
                let line = match programs::takes_script(name) && !line.is_empty() {
                    true => vec!["sh".into(), "-c".into(), line.join(" ")],
                    false => line,
                };
                let has = |option| find_option(own, option).is_some();
                let has_other_environment = match name {
                    "sudo" => !has("-E") && !has("--preserve-env"),
                    "doas" | "pkexec" => true,
                    "env" => has("-i") || has("--ignore-environment"),
                    _ => false,
                };
                let follow = |this: &mut Self| {
                    this.with(variables, |this| match folder {
                        None => this.line(line, blocks, input),
                        Some(folder) => this.apart(|this| {
                            this.go_to(folder);
                            this.line(line, blocks, input)
                        }),
                    })
                };
                match has_other_environment {
                    false => follow(self)?,
                    true => self.apart(|this| {
                        this.state.exported.clear();
                        this.state.has_other_environment = true;
                        follow(this)
                    })?,
                }
            }
        };
        Ok(Some(written))
    }

    /// Follows what runs on another computer, or in a container on this one.
    fn elsewhere(
        &mut self,
        line: Vec<String>,
        container: Option<Container>,
        input: &Input,
    ) -> Asks<Vec<String>> {
        let Some(container) = container else {
            let files = mem::take(&mut self.files);
            let written = self.apart(|this| {
                this.state.language = Language::Bash;
                this.go_elsewhere();
                this.line(line, &[], input)
            });
            self.files = files;
            return written;
        };
        // Its files are its own, apart from the folders of this computer that it gets.
        let mut mounts = Vec::new();
        for (from, to) in container.mounts {
            if self.is_own_setting(&from) {
                return Err(trust::OWN.into());
            }
            let from = self.absolute(&from);
            for old in self
                .origins_of(from.clone(), true)
                .into_iter()
                .chain([from])
            {
                mounts.push(Origin {
                    new: to.trim_end_matches('/').into(),
                    old: old.trim_end_matches('/').into(),
                    is_link: false,
                });
            }
        }
        let origins = mem::replace(&mut self.origins, mounts);
        let written = self.apart(|this| {
            this.state.language = Language::Bash;
            this.go_elsewhere();
            this.state.is_remote = false;
            this.state.is_contained = true;
            this.state.folder = container.folder.unwrap_or_else(|| "/\0".into());
            this.line(line, &[], input)
        });
        self.origins = origins;
        written
    }

    /// Follows a program once for each item, which goes where the placeholder is.
    fn for_each(
        &mut self,
        line: &[String],
        placeholder: &str,
        items: &[String],
    ) -> Asks<Vec<String>> {
        let items = self.limited(items.to_vec());
        self.apart(|this| {
            let mut written = Vec::new();
            let mut judged = Ok(());
            for item in items {
                let lengths = line.iter().map(|argument| {
                    argument.len() + argument.matches(placeholder).count() * item.len()
                });
                if !this.spend(lengths.sum()) {
                    break;
                }
                let line = line.iter();
                let line = line.map(|argument| argument.replace(placeholder, &item));
                match this.line(line.collect(), &[], &Input::default()) {
                    Ok(more) => written.extend(more),
                    Err(reason) => judged = judged.and(Err(reason)),
                }
            }
            judged.map(|()| written)
        })
    }
}

const MORE_REASONS: &str = "There's more in this that can't be undone.";

/// How the name of a function is among those of the exported variables. None of these has brackets.
fn as_function(name: &str) -> String {
    format!("{name}{BRACKETS}")
}

const BRACKETS: &str = "()";

/// Why the user has to be asked if this variable gets another value.
fn changes_own_variable(name: &str) -> Option<String> {
    let name = match starts_with(name, "env:") {
        true => &name[4..],
        false => name,
    };
    let mut own = OWN_VARIABLES.iter();
    let (name, does) = own.find(|(own, _)| own.eq_ignore_ascii_case(name))?;
    Some(format!("A change of {} {does}.", trust::quote(name)))
}

/// The arguments of a cmdlet in PowerShell. Of these, the first one can be a list of files, and what
/// comes after it is the same for all of them. Nothing else would tell where that list ends.
fn one_file_each(program: &str, given: &[Argument]) -> Vec<Vec<String>> {
    let name = programs::name(program, Language::PowerShell);
    let first = given.iter().position(|argument| !argument.is_name);
    let files = first
        .filter(|_| ["set-content", "add-content", "out-file"].contains(&&*name))
        .map(|at| (at, &given[at].values));
    let all = |chosen: Option<(usize, &String)>| {
        let arguments = given.iter().enumerate();
        let values = arguments.flat_map(|(at, argument)| match chosen {
            Some((first, file)) if first == at => vec![file.clone()],
            // `-Include a,b` is like `-Include a -Include b`. Otherwise, `b` would look like a path.
            _ if at > 0 && given[at - 1].picks() => {
                let name = &given[at - 1].values[0];
                let named = argument.values.iter().flat_map(|value| [name, value]);
                named.skip(1).cloned().collect()
            }
            _ => argument.values.clone(),
        });
        values.collect()
    };
    match files {
        Some((at, files)) if files.len() > 1 => {
            let files = files.iter().take(MOST);
            files.map(|file| all(Some((at, file)))).collect()
        }
        _ => vec![all(None)],
    }
}

/// Whether a word is the name of a parameter in PowerShell, such as `-Path` or `-Path:$x`. In
/// quotes it would only be a text.
fn is_name(word: &Word) -> bool {
    match &*word.pieces {
        [Piece::Text(text)] => {
            !word.is_quoted && is_parameter(text.split(':').next().unwrap_or(text))
        }
        [Piece::Text(text), ..] => text.strip_suffix(':').is_some_and(is_parameter),
        _ => false,
    }
}

fn is_parameter(text: &str) -> bool {
    text.strip_prefix('-').is_some_and(|name| {
        name.starts_with(char::is_alphabetic)
            && name
                .chars()
                .all(|char| char.is_alphanumeric() || char == '_')
    })
}

/// They leave a file alone that has a second name. Everything that was in it is in the other one afterwards.
const PACKERS: &str =
    "gzip gunzip bzip2 bunzip2 xz unxz lzma unlzma pigz unpigz compress uncompress";

/// An entry of a table in PowerShell, as [`Piece::Table`] writes it.
fn entry(value: &str) -> Option<(&str, &str)> {
    value.strip_prefix('-')?.split_once(':')
}

/// Whether a path is a folder, or in there.
fn is_in(folder: &str, path: &str) -> bool {
    let rest = path.strip_prefix(folder.trim_end_matches('/'));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `a/b/../c` is `a/c`, also if `b` is a link.
pub fn without_parents(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part == ".." && parts.len() > 1 && parts.last() != Some(&"..") {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    let mut path = parts.join("/");
    if parts.len() == 1 {
        path.push('/');
    }
    path
}

fn starts_with(text: &str, start: &str) -> bool {
    let given = text.get(..start.len());
    given.is_some_and(|given| given.eq_ignore_ascii_case(start))
}

/// Variables that shells set by themselves, first those of bash, then those of PowerShell.
const SET_BY_SHELLS: &str = "RANDOM SECONDS LINENO UID EUID PPID BASHPID HOSTNAME HOSTTYPE \
     OSTYPE MACHTYPE BASH BASH_SOURCE BASH_VERSION FUNCNAME PIPESTATUS REPLY OLDPWD IFS OPTARG \
     OPTIND DIRSTACK SHLVL EPOCHSECONDS SRANDOM _ psitem input args error matches lastexitcode \
     profile pid host psversiontable iswindows islinux ismacos foreach switch this myinvocation \
     executioncontext stacktrace psboundparameters pscmdlet psculture psuiculture pshome shellid \
     sender event ofs psstyle psedition";
