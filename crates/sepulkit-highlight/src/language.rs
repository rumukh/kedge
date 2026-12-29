//! Which languages there are, and what they're called.

use crate::{
    Spans, State,
    code::{self, Syntax, Words, lower},
    data, markdown, markup, shell, style, syntaxes,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Bash,
    Batch,
    C,
    CMake,
    CSharp,
    Cpp,
    Css,
    Dart,
    Diff,
    Docker,
    Elixir,
    Go,
    GraphQl,
    Groovy,
    Haskell,
    Hcl,
    Html,
    Java,
    JavaScript,
    Json,
    Julia,
    Kotlin,
    Lua,
    Make,
    Markdown,
    Nix,
    Perl,
    Php,
    PowerShell,
    Protobuf,
    Python,
    R,
    Ruby,
    Rust,
    Scala,
    /// TOML, INI and other files with settings.
    Settings,
    Shader,
    Solidity,
    Sql,
    Swift,
    /// Commands and their output, copied from a terminal.
    Terminal,
    TypeScript,
    Xml,
    Yaml,
    Zig,
}

/// One for each language.
static WORDS: [Words; Language::ALL.len()] = [const { Words::new() }; Language::ALL.len()];

impl Language {
    pub const ALL: [Self; 45] = [
        Self::Bash,
        Self::Batch,
        Self::C,
        Self::CMake,
        Self::CSharp,
        Self::Cpp,
        Self::Css,
        Self::Dart,
        Self::Diff,
        Self::Docker,
        Self::Elixir,
        Self::Go,
        Self::GraphQl,
        Self::Groovy,
        Self::Haskell,
        Self::Hcl,
        Self::Html,
        Self::Java,
        Self::JavaScript,
        Self::Json,
        Self::Julia,
        Self::Kotlin,
        Self::Lua,
        Self::Make,
        Self::Markdown,
        Self::Nix,
        Self::Perl,
        Self::Php,
        Self::PowerShell,
        Self::Protobuf,
        Self::Python,
        Self::R,
        Self::Ruby,
        Self::Rust,
        Self::Scala,
        Self::Settings,
        Self::Shader,
        Self::Solidity,
        Self::Sql,
        Self::Swift,
        Self::Terminal,
        Self::TypeScript,
        Self::Xml,
        Self::Yaml,
        Self::Zig,
    ];

    /// The language that somebody means with this name, as after the three backticks in Markdown.
    /// Whatever follows the name doesn't matter, as in `rust,ignore`.
    pub fn named(name: &str) -> Option<Self> {
        let name = name.trim_start().trim_start_matches(['{', '.']);
        let end = name.find(|end: char| end.is_whitespace() || ",;{}:".contains(end));
        let name = &name[..end.unwrap_or(name.len())];
        let name = lower(name);
        let name = name.strip_prefix("language-").unwrap_or(&name);
        // The endings of files are names, too.
        Some(match name {
            "bash" | "shell" | "sh" | "zsh" | "fish" | "ksh" | "ash" | "dash" | "bashrc"
            | "zshrc" | "profile" => Self::Bash,
            "batch" | "bat" | "cmd" | "dosbatch" => Self::Batch,
            "c" | "h" | "objc" | "objective-c" | "m" => Self::C,
            "cmake" => Self::CMake,
            "csharp" | "c#" | "cs" | "csx" => Self::CSharp,
            "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "ino" | "cu" | "cuda" => {
                Self::Cpp
            }
            "css" | "scss" | "sass" | "less" => Self::Css,
            "dart" => Self::Dart,
            "diff" | "patch" => Self::Diff,
            "docker" | "dockerfile" | "containerfile" => Self::Docker,
            "elixir" | "ex" | "exs" | "erlang" | "erl" => Self::Elixir,
            "go" | "golang" => Self::Go,
            "graphql" | "gql" => Self::GraphQl,
            "groovy" | "gradle" | "jenkinsfile" => Self::Groovy,
            "haskell" | "hs" | "elm" | "purescript" => Self::Haskell,
            "hcl" | "terraform" | "tf" | "tfvars" => Self::Hcl,
            "html" | "htm" | "xhtml" | "vue" | "svelte" | "astro" | "handlebars" | "hbs"
            | "jinja" | "razor" | "cshtml" => Self::Html,
            "java" => Self::Java,
            "javascript" | "js" | "jsx" | "mjs" | "cjs" | "node" => Self::JavaScript,
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "webmanifest" | "map" => Self::Json,
            "julia" | "jl" => Self::Julia,
            "kotlin" | "kt" | "kts" => Self::Kotlin,
            "lua" | "luau" => Self::Lua,
            "make" | "makefile" | "mk" | "gnumakefile" => Self::Make,
            "markdown" | "md" | "mdx" | "mdc" => Self::Markdown,
            "nix" => Self::Nix,
            "perl" | "pl" | "pm" => Self::Perl,
            "php" => Self::Php,
            "powershell" | "pwsh" | "ps1" | "psm1" | "psd1" | "ps" | "posh" => Self::PowerShell,
            "protobuf" | "proto" => Self::Protobuf,
            "python" | "py" | "pyi" | "pyw" | "python3" | "py3" | "starlark" | "bzl" | "gd"
            | "gdscript" => Self::Python,
            "r" | "rscript" => Self::R,
            "ruby" | "rb" | "erb" | "gemfile" | "rakefile" | "gemspec" | "podfile" | "crystal"
            | "cr" => Self::Ruby,
            "rust" | "rs" => Self::Rust,
            "scala" | "sc" | "sbt" => Self::Scala,
            "toml" | "ini" | "cfg" | "conf" | "config" | "properties" | "env" | "dotenv"
            | "editorconfig" | "gitconfig" | "gitmodules" | "desktop" | "service" | "reg"
            | "lock" => Self::Settings,
            "glsl" | "hlsl" | "wgsl" | "metal" | "frag" | "vert" | "shader" => Self::Shader,
            "solidity" | "sol" => Self::Solidity,
            "sql" | "psql" | "postgresql" | "postgres" | "mysql" | "sqlite" | "tsql" | "plsql" => {
                Self::Sql
            }
            "swift" => Self::Swift,
            "console" | "terminal" | "shell-session" | "sh-session" | "shellsession" => {
                Self::Terminal
            }
            "typescript" | "ts" | "tsx" | "mts" | "cts" => Self::TypeScript,
            "xml" | "svg" | "xaml" | "xsd" | "xsl" | "xslt" | "plist" | "csproj" | "fsproj"
            | "vbproj" | "vcxproj" | "props" | "targets" | "resx" | "nuspec" | "wxs"
            | "manifest" => Self::Xml,
            "yaml" | "yml" => Self::Yaml,
            "zig" | "zon" => Self::Zig,
            _ => return None,
        })
    }

    /// The language of a file, by its name.
    pub fn of_file(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        let ending = name.rsplit('.').next().unwrap_or(name);
        match &*lower(name) {
            "cmakelists.txt" => Some(Self::CMake),
            "cargo.lock" | "poetry.lock" | "uv.lock" => Some(Self::Settings),
            "package-lock.json" => Some(Self::Json),
            "dockerfile" | "containerfile" | "makefile" => Self::named(name),
            name if name.starts_with("dockerfile.") => Some(Self::Docker),
            name if name.starts_with(".env") => Some(Self::Settings),
            _ => Self::named(ending),
        }
    }

    /// Finds everything in the next line of a text, and adds it to `spans`. The line has no line
    /// end. Returns what it means for the line after it.
    ///
    /// The spans are in order and don't overlap.
    pub fn line(self, line: &str, mut state: State, spans: &mut Spans) -> State {
        let place = &mut state.place;
        match self {
            Self::Bash => shell::bash(line, place, spans),
            Self::Batch => shell::batch(line, spans),
            Self::Css => style::line(line, place, spans),
            Self::Diff => data::diff(line, spans),
            Self::Docker => shell::docker(line, &mut state, spans),
            Self::Html => markup::line(line, &mut state, spans, true),
            Self::Make => shell::make(line, &mut state, spans),
            Self::Markdown => markdown::line(line, &mut state, spans),
            Self::PowerShell => shell::powershell(line, place, spans),
            Self::Settings => data::settings(line, place, spans),
            Self::Terminal => shell::terminal(line, spans),
            Self::Xml => markup::line(line, &mut state, spans, false),
            Self::Yaml => data::yaml(line, place, spans),
            _ => {
                if let Some(syntax) = self.syntax() {
                    code::line(syntax, &WORDS[self as usize], line, place, spans);
                }
            }
        }
        state
    }

    /// Whether it needs more than its own place, because other languages can be in it.
    pub(crate) fn has_guests(self) -> bool {
        matches!(
            self,
            Self::Docker | Self::Html | Self::Make | Self::Markdown | Self::Xml
        )
    }

    fn syntax(self) -> Option<&'static Syntax> {
        Some(match self {
            Self::C => &syntaxes::C,
            Self::CMake => &syntaxes::CMAKE,
            Self::CSharp => &syntaxes::C_SHARP,
            Self::Cpp => &syntaxes::CPP,
            Self::Dart => &syntaxes::DART,
            Self::Elixir => &syntaxes::ELIXIR,
            Self::Go => &syntaxes::GO,
            Self::GraphQl => &syntaxes::GRAPH_QL,
            Self::Groovy => &syntaxes::GROOVY,
            Self::Haskell => &syntaxes::HASKELL,
            Self::Hcl => &syntaxes::HCL,
            Self::Java => &syntaxes::JAVA,
            Self::JavaScript => &syntaxes::JAVA_SCRIPT,
            Self::Json => &syntaxes::JSON,
            Self::Julia => &syntaxes::JULIA,
            Self::Kotlin => &syntaxes::KOTLIN,
            Self::Lua => &syntaxes::LUA,
            Self::Nix => &syntaxes::NIX,
            Self::Perl => &syntaxes::PERL,
            Self::Php => &syntaxes::PHP,
            Self::Protobuf => &syntaxes::PROTOBUF,
            Self::Python => &syntaxes::PYTHON,
            Self::R => &syntaxes::R,
            Self::Ruby => &syntaxes::RUBY,
            Self::Rust => &syntaxes::RUST,
            Self::Scala => &syntaxes::SCALA,
            Self::Shader => &syntaxes::SHADER,
            Self::Solidity => &syntaxes::SOLIDITY,
            Self::Sql => &syntaxes::SQL,
            Self::Swift => &syntaxes::SWIFT,
            Self::TypeScript => &syntaxes::TYPE_SCRIPT,
            Self::Zig => &syntaxes::ZIG,
            _ => return None,
        })
    }
}
