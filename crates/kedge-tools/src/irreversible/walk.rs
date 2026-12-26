//! Follows a script step by step like its shell would, but only with the values. Nothing is run.

use std::{cell::Cell, collections::HashMap, mem, path::Path, ptr, rc::Rc};

use super::{
    Asks, Command, DEEPEST, Language, Piece, Situation, Step, UNKNOWN, Word, bash, cmd,
    files::{Parameters, found, harms, plain, value},
    places::{Harm, Places},
    powershell,
    programs::{self, Script, find_option, is_option},
    rules,
};
use crate::trust;

/// What Windows has in front of paths that may be long.
const LONG: &str = "//?/";

/// More possible values than this don't tell anything new.
pub const MOST: usize = 64;

/// How many characters all values together may have.
const LONGEST: usize = 20_000_000;
/// A command costs as much as this many characters.
const COMMAND: usize = 2_000;
/// And this is for all else that a script does.
const STEP: usize = 200;

/// Where bash takes a value apart.
const SPLIT: char = '\u{1}';

pub struct Walker<'a> {
    pub(super) situation: &'a Situation<'a>,
    places: Places<'a>,
    pub(super) state: State,
    /// What bash runs when it ends.
    traps: Vec<String>,
    /// The functions of the current script.
    functions: Vec<Rc<Function>>,
    /// How many scripts, blocks and programs there are around the current one.
    depth: usize,
    /// How many more characters to look at, so that this always ends soon and doesn't take much
    /// memory.
    left: usize,
}

/// What a script can change for the commands that follow.
#[derive(Clone)]
pub struct State {
    pub(super) language: Language,
    /// Like all paths here it has slashes, and parts of it may be unknown.
    pub(super) folder: String,
    previous_folder: String,
    pushed_folders: Vec<String>,
    /// Those that the script has set.
    variables: HashMap<String, Rc<[String]>>,
    functions: HashMap<String, Rc<Function>>,
    /// Those of the current script or function, if they're known.
    arguments: Option<Rc<[String]>>,
    /// Whether something may have set variables without us knowing.
    has_unseen_variables: bool,
    /// Whether it runs on another computer.
    pub(super) is_remote: bool,
    /// What comes through the pipe to the current script or block. PowerShell calls it `$_`.
    input: Input,
}

type Input = Rc<Vec<String>>;

struct Function {
    language: Language,
    body: Rc<[Step]>,
    is_called: Cell<bool>,
}

fn unknown() -> Vec<String> {
    vec![UNKNOWN.into()]
}

/// What a loop or a block has at hand in one of its rounds. Of everything in a folder it's one
/// thing, and what happens to it often depends on what it is.
fn one_of(mut value: String) -> String {
    if value == "*" || value.ends_with("/*") {
        value.pop();
        value.push(UNKNOWN);
    }
    value
}

impl<'a> Walker<'a> {
    pub fn new(situation: &'a Situation<'a>) -> Self {
        let mut folder = situation.folder.to_string_lossy().into_owned();
        if cfg!(windows) {
            folder = folder.replace('\\', "/");
            folder = folder.strip_prefix(LONG).unwrap_or(&folder).into();
        }
        Self {
            situation,
            places: Places::new(situation),
            state: State {
                language: situation.language,
                folder,
                previous_folder: UNKNOWN.into(),
                pushed_folders: Vec::new(),
                variables: HashMap::new(),
                functions: HashMap::new(),
                arguments: None,
                has_unseen_variables: false,
                is_remote: false,
                input: Input::default(),
            },
            traps: Vec::new(),
            functions: Vec::new(),
            depth: 0,
            left: LONGEST,
        }
    }

    /// Returns whether there's enough left to go on.
    fn spend(&mut self, characters: usize) -> bool {
        self.left = self.left.saturating_sub(characters);
        self.left > 0
    }

    /// Returns why to ask the user.
    pub fn look_at(mut self, command: &str) -> Option<String> {
        self.whole(self.situation.language, command).err()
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
                self.call(&function, None, &Input::default())?;
            }
        }
        Ok(written)
    }

    /// Follows a script and returns what it writes.
    fn script(&mut self, language: Language, text: &str) -> Asks<Vec<String>> {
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

    /// Follows something that doesn't change anything for the commands after it.
    fn apart<T>(&mut self, follow: impl FnOnce(&mut Self) -> T) -> T {
        self.spend(self.state.variables.len() * 50);
        let before = self.state.clone();
        let result = follow(self);
        self.state = before;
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
            this.state.input = input;
            this.state.arguments = None;
            this.state.functions.clear();
            prepare(this);
            this.whole(language, &script)
        })
    }

    fn steps(&mut self, steps: &[Step]) -> Asks<Vec<String>> {
        let mut written = Vec::new();
        if self.depth > DEEPEST {
            return Ok(written);
        }
        self.depth += 1;
        for step in steps {
            if !self.spend(STEP) {
                break;
            }
            match step {
                Step::Assign(name, words) => {
                    let values = self.arguments(words)?;
                    self.set(name, values);
                }
                Step::Scope(steps) => written.extend(self.apart(|this| this.steps(steps))?),
                Step::For(name, words, body) => {
                    let mut values = self.arguments(words)?;
                    if values.is_empty() {
                        values = unknown();
                    }
                    for value in values.into_iter().take(MOST) {
                        if !self.spend(STEP) {
                            break;
                        }
                        self.set(name, vec![one_of(value)]);
                        written.extend(self.steps(body)?);
                    }
                }
                Step::While(body) => {
                    let unread = |this: &Self| -> usize {
                        this.state.input.iter().map(|text| text.len() + 1).sum()
                    };
                    for _ in 0..MOST {
                        let before = unread(self);
                        written.extend(self.steps(body)?);
                        let left = unread(self);
                        if left == 0 || left == before || self.left == 0 {
                            break;
                        }
                    }
                }
                Step::Function(name, body) => {
                    let function = Rc::new(Function {
                        language: self.state.language,
                        body: Rc::clone(body),
                        is_called: Cell::new(false),
                    });
                    self.functions.push(Rc::clone(&function));
                    self.state.functions.insert(name.clone(), function);
                }
                Step::Parameters(names) => self.bind(names),
                Step::Pipeline(commands) => {
                    // In bash, whatever reads first gets it.
                    let mut flow = Input::default();
                    if self.state.language == Language::Bash {
                        flow = Rc::clone(&self.state.input);
                    }
                    for command in commands {
                        flow = Rc::new(self.command(command, flow)?);
                    }
                    written.extend(Rc::unwrap_or_clone(flow));
                }
            }
        }
        self.depth -= 1;
        written.truncate(MOST);
        Ok(written)
    }

    /// `input` is what comes through the pipe.
    fn command(&mut self, command: &Command, mut input: Input) -> Asks<Vec<String>> {
        if !self.spend(COMMAND) {
            return Ok(Vec::new());
        }
        if let Some(text) = &command.input {
            input = Rc::new(self.values(text)?);
        }
        for path in self.arguments(&command.outputs)? {
            self.judge(Harm::Replaces, ">", &path)?;
        }
        let additions = self.arguments(&command.additions)?;
        self.look_for_own_settings(">>", &additions)?;

        let Some((program, arguments)) = command.words.split_first() else {
            return self.blocks(&command.blocks, &input);
        };
        let lines = if self.state.language == Language::Bash {
            vec![self.arguments(&command.words)?]
        } else {
            let programs = self.values(program)?;
            let arguments = self.arguments(arguments)?;
            let line = |program| [vec![program], arguments.clone()].concat();
            programs.into_iter().map(line).collect()
        };
        let mut variables = Vec::new();
        for (name, words) in &command.variables {
            variables.push((name.clone(), self.arguments(words)?));
        }
        self.with(variables, |this| {
            let mut written = Vec::new();
            for line in lines {
                written.extend(this.line(line, &command.blocks, &input)?);
            }
            Ok(written)
        })
    }

    /// Follows something that gets some more variables.
    fn with<T>(
        &mut self,
        variables: Vec<(String, Vec<String>)>,
        follow: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let set = |(name, values): (String, Vec<String>)| {
            let before = self.state.variables.insert(name.clone(), values.into());
            (name, before)
        };
        let before: Vec<_> = variables.into_iter().map(set).collect();
        let result = follow(self);
        for (name, before) in before.into_iter().rev() {
            match before {
                Some(before) => self.state.variables.insert(name, before),
                None => self.state.variables.remove(&name),
            };
        }
        result
    }

    /// Follows a function.
    fn call(
        &mut self,
        function: &Function,
        arguments: Option<Rc<[String]>>,
        input: &Input,
    ) -> Asks<Vec<String>> {
        function.is_called.set(true);
        let arguments = mem::replace(&mut self.state.arguments, arguments);
        let input = mem::replace(&mut self.state.input, Rc::clone(input));
        let written = self.steps_in(function.language, &function.body)?;
        self.state.arguments = arguments;
        self.state.input = input;
        Ok(written)
    }

    /// Gives the arguments of a PowerShell function their names.
    fn bind(&mut self, names: &[String]) {
        for name in names {
            self.set(name, unknown());
        }
        let Some(arguments) = self.state.arguments.clone() else {
            return;
        };
        let mut free: Vec<&String> = names.iter().collect();
        let mut rest = Vec::new();
        let mut arguments = arguments.iter().peekable();
        while let Some(argument) = arguments.next() {
            // `--x` isn't the name of a parameter.
            let is_name = |option: &str| option.starts_with(char::is_alphabetic);
            let option = argument.strip_prefix('-').filter(|option| is_name(option));
            let Some(option) = option.map(str::to_lowercase) else {
                rest.push(argument.clone());
                continue;
            };
            let (option, given) = option.split_once(':').unwrap_or((&option, ""));
            // Names may be cut short.
            let known = free.iter().position(|name| name.starts_with(option));
            if let Some(at) = known {
                let name = free.remove(at);
                let value = match given {
                    "" => arguments.next_if(|next| !is_option(next)).cloned(),
                    // It keeps its capital letters.
                    given => argument.get(argument.len() - given.len()..).map(Into::into),
                };
                self.set(name, vec![value.unwrap_or_else(|| "true".into())]);
            }
        }
        // The last one may be a list.
        let count = free.len();
        let mut rest = rest.into_iter();
        for (at, name) in free.into_iter().enumerate() {
            let values: Vec<String> = if at + 1 == count {
                rest.by_ref().collect()
            } else {
                rest.next().into_iter().collect()
            };
            if values.is_empty() {
                break;
            }
            self.set(name, values);
        }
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
        Ok(arguments)
    }

    /// All values that a word may have.
    fn values(&mut self, word: &Word) -> Asks<Vec<String>> {
        self.evaluate(word, false)
    }

    fn evaluate(&mut self, word: &Word, splits: bool) -> Asks<Vec<String>> {
        if self.left == 0 {
            return Ok(unknown());
        }
        let mut values = vec![String::new()];
        for piece in &word.pieces {
            let mut next = match piece {
                Piece::Text(text) => {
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
                // Only in bash it's a process of its own.
                Piece::Output(steps) if self.state.language == Language::Bash => {
                    self.apart(|this| this.steps(steps))?
                }
                Piece::Output(steps) => self.steps(steps)?,
                Piece::Table(entries) => {
                    let mut parameters = Vec::new();
                    for (name, words) in entries {
                        let values = self.arguments(words)?.into_iter();
                        parameters.extend(values.map(|value| format!("-{name}:{value}")));
                    }
                    parameters
                }
                Piece::Unknown(parts) => {
                    // They may contain commands.
                    for part in parts {
                        self.values(part)?;
                    }
                    unknown()
                }
            };
            if splits && !matches!(piece, Piece::Home) {
                for value in &mut next {
                    if value.contains(char::is_whitespace) {
                        *value = value.replace(char::is_whitespace, &SPLIT.to_string());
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
            let count = values.len().max(next.len()).min(MOST);
            let length = |values: &[String]| values.iter().map(String::len).max().unwrap_or(0);
            if !self.spend(count * (length(&values) + length(&next))) {
                return Ok(unknown());
            }
            values = values
                .iter()
                .flat_map(|start| next.iter().map(move |end| format!("{start}{end}")))
                .take(MOST)
                .collect();
        }
        Ok(values)
    }

    pub(super) fn variable(&self, name: &str) -> Vec<String> {
        let is_powershell = self.state.language == Language::PowerShell;
        if !is_powershell && (name == "@" || name.starts_with(|first: char| first.is_ascii_digit()))
        {
            let number = name.parse::<usize>().unwrap_or_default();
            return match &self.state.arguments {
                Some(arguments) if name == "@" => arguments.to_vec(),
                Some(arguments) if number > 0 => {
                    vec![arguments.get(number - 1).cloned().unwrap_or_default()]
                }
                _ => unknown(),
            };
        }
        if let Some(values) = self.state.variables.get(name) {
            return values.to_vec();
        }
        let from_outside = self.situation.variable;
        let mut value = None;
        if is_powershell {
            value = match name {
                "_" | "psitem" | "input" if !self.state.input.is_empty() => {
                    return self.state.input.to_vec();
                }
                "args" => {
                    return self
                        .state
                        .arguments
                        .as_deref()
                        .map_or_else(unknown, Into::into);
                }
                "pwd" => Some(self.state.folder.clone()),
                "home" => Some(self.home()),
                "true" | "false" | "null" => Some(name.replace("null", "")),
                // On Linux the case matters, and most names are in capital letters.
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

    /// The value of an environment variable for the programs that start now.
    fn environment(&self, name: &str) -> Option<String> {
        let variables = &self.state.variables;
        let mut set = None;
        if self.state.language == Language::Bash {
            set = variables.get(name);
        }
        let set = set.or_else(|| variables.get(&format!("env:{}", name.to_lowercase())));
        match set {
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
        let home = names
            .iter()
            .find_map(|name| (self.situation.variable)(name));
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
        for start in [
            "microsoft.powershell.core/filesystem::",
            "filesystem::",
            LONG,
        ] {
            let is_there = path.get(..start.len());
            if is_there.is_some_and(|given| given.eq_ignore_ascii_case(start)) {
                path.drain(..start.len());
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
        path = path.replace("/\0/..", "").replace("/./", "/");
        path.strip_suffix("/.").map(Into::into).unwrap_or(path)
    }

    /// Follows code in curly brackets, or a structure that something is piped into.
    fn blocks(&mut self, blocks: &[Vec<Step>], input: &Input) -> Asks<Vec<String>> {
        let is_powershell = self.state.language == Language::PowerShell;
        // PowerShell runs them once for each item.
        let rounds = if is_powershell && !input.is_empty() {
            let items = input.iter().take(MOST).cloned();
            items.map(|item| Rc::new(vec![one_of(item)])).collect()
        } else {
            vec![Rc::clone(input)]
        };
        let mut written = Vec::new();
        for input in rounds {
            let before = Rc::clone(&self.state.input);
            if !is_powershell || !input.is_empty() {
                self.state.input = input;
            }
            for block in blocks {
                written.extend(self.steps(block)?);
            }
            self.state.input = before;
        }
        Ok(written)
    }

    /// Follows a program with its arguments.
    fn line(
        &mut self,
        line: Vec<String>,
        blocks: &[Vec<Step>],
        input: &Input,
    ) -> Asks<Vec<String>> {
        let length: usize = line.iter().map(String::len).sum();
        if line.is_empty() || !self.spend(COMMAND + length) || self.depth > DEEPEST {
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
        let program = line.remove(0);
        let function = match self.state.language {
            Language::Bash => self.state.functions.get(&program),
            Language::PowerShell => self.state.functions.get(&program.to_lowercase()),
        };
        if let Some(function) = function.cloned() {
            return self.call(&function, Some(line.into()), input);
        }

        let name = programs::name(&program, self.state.language);
        let shown = programs::shown(&program);
        let is_only_a_test = rules::is_only_a_test(&name, &line);
        if !is_only_a_test
            && let Some((culprit, does)) =
                rules::look_up(&name, &line, &|name| self.environment(name))
        {
            let culprit = format!("{shown} {culprit}");
            return Err(format!("`{}` {does}.", culprit.trim()));
        }
        if let Some(written) = self.starts_others(&name, &line, blocks, input)? {
            return Ok(written);
        }
        if self.changes_state(&name, &line, input) {
            return Ok(Vec::new());
        }
        let from_blocks = self.blocks(blocks, input)?;
        // A script from there, such as one that belongs to a skill, may well use its own files.
        if !program.contains(['/', '\\']) || !self.is_own_setting(&program) {
            self.look_for_own_settings(&name, &line)?;
        }
        if !is_only_a_test {
            for (harm, path) in harms(&name, &line, input) {
                self.judge(harm, shown, &path)?;
            }
        }
        if from_blocks.is_empty() || name == "where-object" {
            Ok(self.written(&name, &line, input))
        } else {
            Ok(from_blocks)
        }
    }

    fn judge(&self, harm: Harm, program: &str, path: &str) -> Asks {
        let path = self.absolute(path);
        self.places
            .judge(harm, program, &path, self.state.is_remote)
    }

    /// Asks if a program gets a path to Kedge's own settings, unless it's known what it does with
    /// it.
    fn look_for_own_settings(&self, name: &str, arguments: &[String]) -> Asks {
        if programs::only_reads(name, arguments) {
            return Ok(());
        }
        for argument in arguments {
            // `of=path`
            let value = argument.split_once('=').map(|(_, value)| value);
            if value.is_some_and(|value| self.is_own_setting(value))
                || self.is_own_setting(argument)
            {
                return Err(trust::OWN.into());
            }
        }
        Ok(())
    }

    fn is_own_setting(&self, path: &str) -> bool {
        let own = self.situation.own_settings;
        let path = self.absolute(path);
        !self.state.is_remote
            && own.may_contain(&path)
            && own.contain(&(self.situation.look)(Path::new(&path)).path)
    }

    /// Handles commands that change the folder or variables. Returns whether it was one.
    fn changes_state(&mut self, name: &str, arguments: &[String], input: &Input) -> bool {
        let is_powershell = self.state.language == Language::PowerShell;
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
        match name {
            "cd" | "set-location" => match target().as_deref() {
                Some("-") => mem::swap(&mut self.state.folder, &mut self.state.previous_folder),
                Some(folder) => self.go_to(self.absolute(folder)),
                None => self.go_to(self.home()),
            },
            "pushd" | "push-location" => {
                self.state.pushed_folders.push(self.state.folder.clone());
                if let Some(folder) = target() {
                    self.go_to(self.absolute(&folder));
                }
            }
            "popd" | "pop-location" => {
                let folder = self.state.pushed_folders.pop();
                self.go_to(folder.unwrap_or_else(|| UNKNOWN.into()));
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
                    let rest = arguments.iter().skip(count.unwrap_or(1)).cloned();
                    self.state.arguments = Some(rest.collect());
                }
            }
            "set" if !is_powershell => {
                if let Some(at) = arguments.iter().position(|argument| argument == "--") {
                    self.state.arguments = Some(arguments[at + 1..].into());
                }
            }
            "unset" => {
                for name in plain(arguments, "") {
                    self.set(&name, Vec::new());
                }
            }
            "set-variable" | "new-variable" => {
                let parameters = Parameters::new(arguments);
                let name = parameters.get("name").or(parameters.plain.first().copied());
                if let Some(name) = name {
                    self.set(&name.to_lowercase(), unknown());
                }
            }
            "." | "source" => self.state.has_unseen_variables = true,
            "export" | "declare" | "typeset" | "local" | "readonly" => {
                let is_unseen =
                    |argument: &String| argument.contains(UNKNOWN) && !argument.contains('=');
                self.state.has_unseen_variables |= arguments.iter().any(is_unseen);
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
        self.spend(line.len() + input.iter().map(String::len).sum::<usize>());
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
            _ => line.split_whitespace().map(Into::into).collect(),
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
            self.set(name, vec![one_of(field)]);
        }
    }

    fn go_to(&mut self, folder: String) {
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
                self.traps.extend(arguments.first().cloned());
                Vec::new()
            }
            "bash" | "sh" | "zsh" | "dash" | "ksh" | "ash" => {
                let (script, given) = match programs::bash_script(arguments) {
                    // The first one is the name of the script.
                    Script::Text(text, given) => (Some(text), given.get(1..)),
                    Script::Input(given) => (None, Some(given)),
                    Script::File(line) => {
                        return self.line(line.to_vec(), &[], input).map(Some);
                    }
                };
                self.process(Language::Bash, script, input, |this| {
                    this.state.arguments = Some(given.unwrap_or_default().into());
                })?
            }
            "pwsh" | "powershell" if blocks.is_empty() => {
                let script = match programs::powershell_script(name, arguments) {
                    Script::Text(text, _) => Some(text),
                    Script::Input(_) => None,
                    Script::File(line) => {
                        return self.line(line.to_vec(), &[], input).map(Some);
                    }
                };
                self.process(Language::PowerShell, script, input, |_| {})?
            }
            "cmd" => {
                let is_run = |it: &String| ["/c", "/k", "//c"].contains(&&*it.to_lowercase());
                let script = match arguments.iter().position(is_run) {
                    Some(at) => match &arguments[at + 1..] {
                        [script] => script.clone(),
                        // They had quotes, or they wouldn't have a space in them.
                        line => programs::joined(line, '"'),
                    },
                    None => input.join("\n"),
                };
                let steps = cmd::parse(&script);
                self.apart(|this| this.steps_in(Language::PowerShell, &steps))?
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
                    this.set("HOME", vec!["/home/\0".into()]);
                    if let Some(folder) = folder {
                        this.state.folder = this.absolute(&folder);
                    }
                })?
            }
            "ssh" => {
                // The first one is the computer.
                let line = programs::inner(name, arguments).unwrap_or_default();
                let script = (line.len() > 1).then(|| line[1..].join(" "));
                self.process(Language::Bash, script, input, |this| {
                    this.state.is_remote = true;
                    this.state.has_unseen_variables = true;
                    this.state.variables.clear();
                    this.set("HOME", vec!["/home/\0".into()]);
                    this.state.folder = "/home/\0".into();
                })?
            }
            "su" | "runuser" => {
                let script = value(arguments, &["-c", "--command"]);
                self.process(Language::Bash, script, input, |_| {})?
            }
            "start-process" => {
                let (line, folder) = programs::started(arguments);
                self.apart(|this| {
                    if let Some(folder) = folder {
                        this.state.folder = this.absolute(folder);
                    }
                    this.line(line, &[], &nothing)
                })?
            }
            "xargs" | "parallel" => {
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
            "fd" | "fdfind" => {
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
                self.with(variables, |this| this.line(line, blocks, input))?
            }
        };
        Ok(Some(written))
    }

    /// Follows a program once for each item, which goes where the placeholder is.
    fn for_each(
        &mut self,
        line: &[String],
        placeholder: &str,
        items: &[String],
    ) -> Asks<Vec<String>> {
        let mut written = Vec::new();
        for item in items.iter().take(MOST) {
            let lengths = line.iter().map(|argument| {
                argument.len() + argument.matches(placeholder).count() * item.len()
            });
            if !self.spend(lengths.sum()) {
                break;
            }
            let line = line.iter();
            let line = line.map(|argument| argument.replace(placeholder, item));
            written.extend(self.line(line.collect(), &[], &Input::default())?);
        }
        Ok(written)
    }
}

/// Variables that shells set by themselves, first those of bash, then those of PowerShell.
const SET_BY_SHELLS: &str = "RANDOM SECONDS LINENO UID EUID PPID BASHPID HOSTNAME HOSTTYPE \
     OSTYPE MACHTYPE BASH BASH_SOURCE BASH_VERSION FUNCNAME PIPESTATUS REPLY OLDPWD IFS OPTARG \
     OPTIND DIRSTACK SHLVL EPOCHSECONDS SRANDOM _ psitem input args error matches lastexitcode \
     profile pid host psversiontable iswindows islinux ismacos foreach switch this myinvocation \
     executioncontext stacktrace psboundparameters pscmdlet psculture psuiculture pshome shellid \
     sender event ofs psstyle psedition";
