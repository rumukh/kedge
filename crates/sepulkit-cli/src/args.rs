//! What the user can write on the command line.

use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum, builder::PossibleValue};
use sepulkit_link::choices::What;

use crate::work::is_agent;

/// The help for a session argument, with optional text in front of it.
macro_rules! session_help {
    ($($before:literal)*) => {
        concat!(
            $($before,)*
            "A session: its ID, a part of its ID or of its title that no other session has, or `last`."
        )
    };
}

/// What a command gets to name a session.
const SESSION_HELP: &str = session_help!();

/// What a command gets to do the same to several sessions at once.
const RECURSIVE_HELP: &str =
    "Also everything below them: what their agents have started, and so on.";

/// What a command gets to name a waiting prompt.
const WAITING_HELP: &str = "A waiting prompt: its number in the list, or a part of its ID that no other waiting prompt has.";

/// What a command gets to send a file along.
const ATTACH_HELP: &str = "Attach an image, a recording or a text file. You can repeat this. The model sees the name of the \
     file, or only NAME if you write NAME=PATH. Instead of a path, this can be the ID of an image or a recording that \
     Sepulkit has already.";

/// What a command gets to name a device.
const DEVICE_HELP: &str =
    "A device: its name, or the start of its name if no other device has the same.";

/// Works with Sepulkit's agents from a terminal. Without a command, it opens the latest session of
/// this folder and lets you talk to its agent.
///
/// The agents run in the background, so they go on when this program ends. A session is named by
/// its ID, a part of its ID or its title that no other session has, or `last`.
#[derive(Debug, Parser)]
#[command(name = "sepulkit", version, about, long_about, after_long_help = EXIT_CODES)]
#[command(propagate_version = true, max_term_width = 100)]
pub struct Arguments {
    #[command(subcommand)]
    pub command: Option<Command>,
    /// Work with the sessions on another device. `sepulkit devices` lists the ones that you can
    /// choose.
    #[arg(long, global = true, value_name = "DEVICE")]
    pub on: Option<String>,
    /// Print JSON for scripts instead of text.
    #[arg(long, global = true)]
    pub json: bool,
    /// From now on, let the agent do everything in this session without asking you, or in all runs of the
    /// automation that has started it. `sepulkit allow-all --help` says more.
    #[arg(long, visible_alias = "yolo")]
    pub allow_all: bool,
}

impl Arguments {
    /// Ends the program if they don't fit together.
    pub fn read() -> Self {
        let mut command = Self::command();
        if is_agent() {
            let help = help_for_agents(&command);
            command = command.override_help(help);
        }
        let arguments = Self::from_arg_matches(&command.get_matches());
        let mut arguments = arguments.unwrap_or_else(|problem| {
            problem.format(&mut Self::command()).exit();
        });
        let allows_all = arguments.allow_all;
        let has_place_for_that = match &mut arguments.command {
            None | Some(Command::Open { .. }) => true,
            Some(
                Command::New { how, .. } | Command::Chat { how, .. } | Command::Prompt { how, .. },
            ) => {
                how.allow_all |= allows_all;
                true
            }
            Some(_) => false,
        };
        let needs_person = matches!(
            arguments.command,
            None | Some(Command::Open { .. } | Command::SignIn { .. })
        );
        let uses_code = matches!(
            arguments.command,
            Some(Command::Pair {
                address: Some(_),
                ..
            })
        );
        let is_only_here = matches!(
            arguments.command,
            Some(
                Command::Autostart { .. }
                    | Command::Service { .. }
                    | Command::Handover(_)
                    | Command::Install(_)
                    | Command::Saved { .. }
                    | Command::Uninstall(_)
            )
        );
        let is_everywhere = matches!(
            arguments.command,
            Some(Command::Find {
                everywhere: true,
                ..
            })
        );
        let problem = if arguments.on.is_some() && is_only_here {
            "Run this on the other device itself."
        } else if arguments.on.is_some() && is_everywhere {
            "`--everywhere` asks all devices, so leave out `--on`."
        } else if arguments.json && needs_person {
            "`--json` is for scripts, and this command needs a person."
        } else if allows_all && !has_place_for_that {
            "`--allow-all` goes with a conversation, `new` or `prompt`. For everything else, there's \
             `sepulkit allow-all on`."
        } else if arguments.on.is_some() && uses_code {
            "Enter the code on the device that should work with the other one, without `--on`."
        } else {
            return arguments;
        };
        let kind = clap::error::ErrorKind::ArgumentConflict;
        Self::command().error(kind, problem).exit()
    }
}

/// What an agent gets to see with `sepulkit --help`. The list of all commands doesn't say what it could
/// use them for, and most of them aren't for it.
///
/// The system prompt has one sentence about all of this. Whatever else agents can do comes here, too:
/// what it's good for, and the command as they'd write it.
const FOR_AGENTS: &str = "\
You're an agent in Sepulkit, so this only has what helps you. `sepulkit COMMAND --help` says more.

Look something up on the web:
  sepulkit web 'What is new in the latest stable version of Rust?'
  This lists pages with their dates, and what they say about it. It's best to ask a whole question.
  sepulkit web https://doc.rust-lang.org/stable/releases.html
  This prints a page as Markdown. All of it, so for a long one, add `| rg -C 5 'WORD'`.

Use a page or an app in a real browser, above all what you've just built:
  sepulkit browser
  This prints a short guide. You click and type there, and take pictures. Nothing else shows what a
  user would see.

Ask a model something that needs no tools, also about images and recordings:
  sepulkit ask --attach out/song.ogg 'Is the voice clear? Write down what it says.'
  sepulkit ask --attach 1=old/shot.png --attach 2=new/shot.png 'Which page is easier to read?'
  The model gets the question and the files and nothing else, and this prints its answer. There's no
  session afterwards, so it costs little. Not every model can hear: without `--model`, one that can
  gets the question, and `sepulkit model` shows which ones can. The model sees the names of the files,
  and with `1=…`, they don't tell it what you expect. But it isn't a measuring device, and some prefer
  whatever comes last. So if you compare, ask again in the other order, and measure what can be measured.

See one of your calls again and what it has returned, also if it isn't in your conversation any more:
  sepulkit output                   lists your calls and their IDs, one per line, the latest first
  sepulkit output | rg 'npm test'   lists only those with this in their title
  sepulkit output 2b68b7            prints this one, and what it has returned then
  sepulkit output 2b68b7 --call     prints only its command, so you can put a long one into a file,
                                    change it there and run it again
  sepulkit image 5c3c1f0a           saves an image, and prints where. Then read that file. This is
                                    the ID of the image, or of the call that has returned it

Read again what the user has told you, also if it isn't in your conversation any more:
  sepulkit said                     lists all of it, one per line, the latest last
  sepulkit said 3fa2c1ab            prints this one word for word. With 3fa2c1ab..7be01d22, it's all
                                    from one to another

Look up how something was done or decided before. This finds it in all sessions of the user, also in
those of GitHub Copilot:
  sepulkit find 'release notes'     lists where somebody has said both words in the same prompt or
                                    answer, with the command that shows more there
  sepulkit find --everywhere 'release notes'   also looks on the other devices of the user

Get back what a command has deleted or replaced. If it says that Sepulkit has saved something, you can
have that for 14 days, also in later sessions:
  sepulkit saved                    lists what was saved: an ID for each command
  sepulkit saved 2b68b7             lists the files that this one has thrown away
  sepulkit saved --restore 2b68b7   puts them back. What's there now is saved before that
  sepulkit saved --restore 2b68b7 src/main.rs   only puts back this one. It can also be a folder

See what has changed since the last prompt, by you or by others, and what was checked after that:
  sepulkit changes                  lists the files, and how each test, lint and build has ended
  sepulkit changes --diff           also shows what's different in the files
  sepulkit changes --all            the same for this whole session
  sepulkit changes --undo src/main.rs      takes back what you've changed in this file the last time. What
                                    was there before stays, and so does what others have changed since
  sepulkit changes --undo src/main.rs:42   only takes back the change with this line in `--diff`
  sepulkit changes --redo src/main.rs      puts it back again, also with a line

Do something later or regularly, or as soon as something has happened. This starts an agent by
itself, so it's also how to remind or warn the user:
  sepulkit automation add 'Merge' --when 'tomorrow at 18:00' 'Merge it if nobody objects.'
  What comes only once goes on here, in your session. So end your turn after this.
  sepulkit automation add 'New issues' --when 'every weekday at 9:00' 'Look at the new issues.'
  What repeats starts a new agent each time. It knows nothing but this prompt.
  sepulkit automation add 'Build 12' --when 'every 2 minutes' --once --if 'gh run view 12 --json conclusion --jq .conclusion' 'It is through. Go on.'
  With `--if`, a command looks first, and you only start once it prints something. So let it print
  something if the build has failed, too. Without `--once`, an agent starts whenever there's a new
  line, such as a new issue. Looking costs nothing.
  For a command that you start yourself, you don't need this. If it runs with `background`, you go on
  when it has ended.
  sepulkit automation               lists all that there is, also reminders and warnings
  sepulkit automation change 'Merge' --when 'today at 20:00'
  sepulkit automation remove 'Merge'

Have another agent check your work with fresh eyes, once it's done:
  sepulkit new 'Check the uncommitted changes in this folder. They should make imports twice as
    fast and change nothing else. Look for mistakes and for what is missing, run the tests, and
    tell me what you have found. Do not change anything.'
  This starts the agent in this folder, waits for it and prints its answer. It knows nothing about
  your work but what you write there. It can take a while, so set the `timeout` of your shell call
  to 3600. Or run it in the `background` as a `task`, if you have something else to do until then.
  Such a check is worth it if a mistake would be expensive. But don't split your own work among
  several agents. Each has to read everything again, so it costs several times as much and is rarely
  faster.

Look at other sessions, and talk to their agents:
  sepulkit list -n 20               lists the latest 20. Without `-n`, it's all of them
  sepulkit show SESSION             shows its last turns. SESSION is its ID or a part of its title
  sepulkit prompt SESSION 'TEXT'    sends its agent a prompt, and prints the answer
  sepulkit changes SESSION          lists what its agent has changed and checked
  sepulkit wait SESSION             waits until its agent is done
  sepulkit stop SESSION             stops its agent
";

fn help_for_agents(command: &clap::Command) -> String {
    let others = command.get_subcommands().map(clap::Command::get_name);
    let others = others.filter(|name| !FOR_AGENTS.contains(&format!("  sepulkit {name}")));
    format!(
        "{FOR_AGENTS}\nThe rest is for what the user may ask you to do: {}. If only they may do it, \
         `sepulkit` says so.\n",
        others.collect::<Vec<_>>().join(", ")
    )
}

const EXIT_CODES: &str = "\
Exit codes:
  0  done
  1  it didn't work, or the host has refused
  2  wrong arguments
  3  the agent needs your approval
  4  the turn has failed
  5  the turn was stopped
  6  the prompt is waiting, but the agent isn't working
130  you pressed Ctrl+C while waiting. The agent goes on";

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List all sessions, the latest first. That includes those of GitHub Copilot.
    ///
    /// What an agent has started is right below its own session, and the latest one of them decides where
    /// they are.
    #[command(visible_alias = "ls")]
    List {
        /// How many to show.
        #[arg(short = 'n', long)]
        limit: Option<usize>,
        /// Also show the archived ones.
        #[arg(short, long)]
        archived: bool,
        /// Only show the sessions of this program.
        #[arg(long, value_enum)]
        from: Option<Origin>,
    },
    /// Start a session with a new agent. Prints its answer if you add a prompt, or else the ID.
    ///
    /// The agent knows nothing but the prompt and what's in the folder. That makes it good at checking
    /// finished work that somebody else has done. To split a task among several agents mostly isn't
    /// worth it: each one has to read everything again, so that costs several times as much and is
    /// rarely faster.
    New {
        /// Where the agent works. The current folder if you leave it out. On another device, you
        /// have to say it, and it starts in your home folder there.
        #[arg(short, long)]
        folder: Option<PathBuf>,
        #[command(flatten)]
        how: How,
        /// The first prompt. `-` reads it from the standard input.
        prompt: Vec<String>,
    },
    /// Ask something that isn't about a project, without choosing a folder. Prints the answer, or opens a
    /// conversation if you leave the prompt out.
    ///
    /// The agent can do the same as anywhere else, but it knows nothing of your projects. What it makes is in a
    /// folder of its own. That's deleted together with the chat. If this becomes work on a project, `sepulkit
    /// move` takes it there.
    Chat {
        #[command(flatten)]
        how: How,
        /// The first prompt. `-` reads it from the standard input.
        prompt: Vec<String>,
    },
    /// Open a session and talk to its agent.
    Open {
        #[arg(help = SESSION_HELP)]
        session: String,
    },
    /// Send a prompt to the agent of a session, and print the answer.
    ///
    /// If the agent waits for something in the background after that, such as a long test, this waits
    /// until it has gone on and is really done.
    Prompt {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// Steer the running agent: it gets the prompt before it starts anything else. If it's
        /// asking for your approval, that's instead of an answer. Otherwise the prompt waits until
        /// the agent is done.
        #[arg(short, long)]
        steer: bool,
        #[command(flatten)]
        how: How,
        /// The prompt. `-` reads it from the standard input.
        #[arg(required = true)]
        prompt: Vec<String>,
    },
    /// Wait until the agent is done, and print what it says from now on.
    Wait {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// Only wait for this prompt.
        prompt: Option<String>,
        /// Approve everything the agent asks. With a prompt, only what it asks because of that.
        #[arg(short, long)]
        yes: bool,
    },
    /// Show the latest turns of a session.
    Show {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// How many turns to show.
        #[arg(short = 'n', long, default_value_t = 3)]
        turns: usize,
        /// Show every turn.
        #[arg(short, long, conflicts_with = "turns")]
        all: bool,
        /// Show what this sub-agent did: its number in `sepulkit agents`, or a part of its title.
        #[arg(long)]
        agent: Option<String>,
        /// Only show this turn, however old it is: its ID, or the end of it. `sepulkit find` has them.
        #[arg(long, conflicts_with_all = ["turns", "all"])]
        turn: Option<String>,
    },
    /// Find what was said in any session, also in those of GitHub Copilot.
    ///
    /// It looks through the titles of all sessions, what you've written and what agents have answered, but
    /// not through their calls. The session where somebody has said it last comes first. Each place has the
    /// command that shows more there.
    Find {
        /// Some words, in any order. All of them have to be in the same prompt or answer, and each can be a
        /// part of a longer one. Words in double quotes have to follow each other: `'"release notes" draft'`.
        #[arg(required = true)]
        words: Vec<String>,
        /// How many sessions to show. With `--in`, it's how many places.
        #[arg(short = 'n', long, default_value_t = 8)]
        limit: usize,
        #[arg(long = "in", value_name = "SESSION", help = session_help!("Show all places in this one. "))]
        within: Option<String>,
        /// Look on this device and on all others that you can work with from here. `sepulkit devices` lists
        /// them.
        #[arg(short, long, conflicts_with = "within")]
        everywhere: bool,
    },
    /// List what else is in an imported session: the chats of its sub-agents, and what you've left
    /// behind by going back to an earlier prompt. `sepulkit show --agent` shows one of them.
    Agents {
        #[arg(help = SESSION_HELP)]
        session: String,
    },
    /// Print a call and everything that it has returned to the agent.
    ///
    /// That's what the agent saw then, and not what's in the file today, for example. Agents can use
    /// this for what isn't in their conversation any more. `sepulkit output ID` is enough for a call
    /// of their own session, and `sepulkit output` lists all of them. For what was said in other sessions,
    /// there's `sepulkit find`.
    Output {
        #[arg(help = session_help!("Not needed for an agent's own session. "))]
        session: Option<String>,
        /// The ID of the call, or its end. `--list` shows it. Without it, the last call.
        call: Option<String>,
        /// List the calls that have ended, the latest first, with the end of each ID.
        #[arg(short, long, conflicts_with = "call")]
        list: bool,
        /// Only print what was called, and not what came of it. For a command, that's all of it as it was,
        /// so it can go into a file. Everything else is JSON.
        #[arg(long = "call", conflicts_with = "list")]
        only_call: bool,
    },
    /// Print everything that somebody has told the agent, word for word.
    ///
    /// That's every prompt as the agent got it, and what you've said when you didn't allow a call. A long
    /// conversation has no room for all of that, so agents can use this to read the rest. For what was said
    /// in other sessions, there's `sepulkit find`.
    Said {
        #[arg(help = session_help!("Not needed for an agent's own session. "))]
        session: Option<String>,
        /// The ID of a turn, or its end. `FIRST..LAST` is from one to another. Without it, this lists all, with
        /// a line for each.
        turns: Option<String>,
    },
    /// Show what the agent has changed, and what was checked since then.
    ///
    /// That's about everything since the last prompt, also if the agent is still working. It says which files are
    /// different and what has changed them, how each test, lint and build has ended, and whether something has
    /// changed after that. What nobody knows is also in there.
    Changes {
        #[arg(help = session_help!("Not needed for an agent's own session. "))]
        session: Option<String>,
        /// Everything in this session, and not only since the last prompt.
        #[arg(short, long)]
        all: bool,
        /// Also show what's different in each file.
        #[arg(short, long)]
        diff: bool,
        /// Take back what the agent has changed in this file the last time. `FILE:LINE` is only the change
        /// that has this line in `--diff`. What was there before stays, and so does what others have changed
        /// since. If that doesn't fit together, nothing happens, and this says where. What's in the file now
        /// is saved before that.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["all", "diff", "redo"])]
        undo: Vec<String>,
        /// Put back what was taken back in this file the last time. `FILE:LINE` is only the change that has this
        /// line in `--diff`.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["all", "diff"])]
        redo: Vec<String>,
        /// Take it back although it isn't certain that all of it was the agent. Only the user can say that. So if an
        /// agent wants it, they're asked first.
        #[arg(long, requires = "undo")]
        sure: bool,
    },
    /// Save an image of a session as a file, and print where it is.
    ///
    /// Agents can use this for an image that isn't in their conversation any more. `sepulkit image ID` is
    /// enough for one of their own session, with the ID of the image or of the call that has returned it.
    /// It's saved in the folder for temporary files.
    Image {
        #[arg(help = session_help!("Not needed for an agent's own session. "))]
        session: String,
        /// The ID of the image, or its start. `sepulkit show` has them. Without it, the last image.
        image: Option<String>,
        /// The file, or a folder. Without this, it's in the current folder, under its own name.
        #[arg(long, value_name = "PATH")]
        to: Option<PathBuf>,
    },
    /// Show everything about the call that the agent asks for.
    Question {
        #[arg(help = SESSION_HELP)]
        session: String,
    },
    /// Approve this call.
    #[command(visible_alias = "allow")]
    Approve {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// The ID of the call, or its last 8 characters. `sepulkit question` shows it. In a terminal,
        /// you can leave it out: then you see the question and can answer it.
        #[arg(short, long)]
        call: Option<String>,
    },
    /// Don't approve it. The agent goes on without it.
    Deny {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// Only refuse this call, and not another one that the agent asks for by now.
        #[arg(short, long)]
        call: Option<String>,
        /// Why, or what the agent should do instead.
        reason: Vec<String>,
    },
    /// Stop the agent. Waiting prompts stay, and what it has left in the background goes on.
    Stop {
        #[arg(help = SESSION_HELP)]
        session: String,
    },
    /// List what goes on in the background, such as servers and long jobs, or stop it.
    ///
    /// Agents start these. They go on when the agent is done, until they've ended or somebody stops
    /// them, or until their session is archived or deleted.
    ///
    /// The servers of build tools that wait for the next build aren't in the list, because nobody has to look
    /// after them. But if there are any, this says so.
    Running {
        #[arg(help = session_help!("Only what this one has started. For an agent, that's its own session. "))]
        session: Option<String>,
        /// Stop the one with this ID, or whose ID ends like this. `all` stops everything in the list, and
        /// `build-servers` the servers of build tools.
        #[arg(long, value_name = "ID", conflicts_with = "wait")]
        stop: Option<String>,
        /// Wait until the one with this ID has ended, and print how, with the end of its output.
        #[arg(long, value_name = "ID")]
        wait: Option<String>,
    },
    /// List what agents have thrown away, or get it back.
    ///
    /// Before a command of an agent deletes or replaces files that nobody could get back otherwise,
    /// Sepulkit saves them. They're there for 14 days. What git has in a commit isn't saved, and neither is
    /// what a build makes again.
    Saved {
        /// The ID of a command, or its end. Then this lists its files. With `--restore`, these are the
        /// files or folders that you want back, if you don't want all of them.
        what: Vec<String>,
        /// Put back what the command with this ID has thrown away. What's there now is saved before
        /// that, so you can also have that again.
        #[arg(long, value_name = "ID", conflicts_with = "delete")]
        restore: Option<String>,
        /// Delete what the command with this ID has thrown away, for good. `all` deletes everything.
        #[arg(long, value_name = "ID")]
        delete: Option<String>,
    },
    /// Go on with a turn that has failed.
    Resume {
        #[arg(help = SESSION_HELP)]
        session: String,
    },
    /// Show the waiting prompts, or change them.
    Queue {
        #[arg(help = SESSION_HELP)]
        session: String,
        #[command(subcommand)]
        change: Option<QueueChange>,
    },
    /// Show the models, or choose one.
    #[command(visible_alias = "models")]
    Model {
        /// The model, and maybe how hard it thinks and how long the conversation may get: `name`,
        /// `name:high`, `name:long` or `name:high:long`.
        model: Option<String>,
        #[arg(short, long, help = session_help!("For this session. Otherwise it's for new ones. "))]
        session: Option<String>,
        /// Also show those of a long list that you've never used, for example those of OpenRouter.
        #[arg(short, long)]
        all: bool,
    },
    /// Show where models come from, or add a company that knows you by a key.
    ///
    /// GitHub Copilot isn't added here: `sepulkit sign-in` is enough for that. All others want money for what you
    /// use. An agent can't change any of this.
    #[command(visible_alias = "sources")]
    Source {
        #[command(subcommand)]
        what: Option<SourceCommand>,
    },
    /// Give a session another title.
    Rename {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// The new title. Its words can be given one by one, without quotes.
        #[arg(required = true)]
        title: Vec<String>,
    },
    /// Put sessions away. `sepulkit list` only shows them with `--archived`, or if something below them is
    /// still there.
    Archive {
        #[arg(required = true, help = SESSION_HELP)]
        sessions: Vec<String>,
        #[arg(short, long, help = RECURSIVE_HELP)]
        recursive: bool,
    },
    /// Take sessions back out of the archive.
    Unarchive {
        #[arg(required = true, help = SESSION_HELP)]
        sessions: Vec<String>,
        #[arg(short, long, help = RECURSIVE_HELP)]
        recursive: bool,
    },
    /// Let the agent of a session work in another folder from now on. Sessions of GitHub Copilot
    /// often need this, because their worktree is gone. A chat can become work on a project like that.
    Move {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// The new folder. It has to exist. On another device, it starts in your home folder there.
        #[arg(required_unless_present = "chat")]
        folder: Option<PathBuf>,
        /// It isn't about a project any more, so the agent gets an empty folder of its own.
        #[arg(long, conflicts_with = "folder")]
        chat: bool,
    },
    /// Delete sessions with everything in them, and the folders of chats. Those of GitHub Copilot stay where
    /// they are, but Sepulkit doesn't show them any more.
    #[command(visible_alias = "rm")]
    Delete {
        #[arg(required = true, help = SESSION_HELP)]
        sessions: Vec<String>,
        #[arg(short, long, help = RECURSIVE_HELP)]
        recursive: bool,
        /// Don't ask before that deletes more than you've named, or files in the folder of a chat.
        #[arg(short, long)]
        yes: bool,
    },
    /// Sign in to GitHub Copilot, to use its models. If another program such as the GitHub CLI
    /// has already done so, that isn't necessary.
    SignIn {
        /// If this computer has no keyring, save the token as plain text, in a file that only you
        /// can read.
        #[arg(long)]
        plain_text: bool,
    },
    /// Forget the sign-in that was made with `sepulkit sign-in`.
    SignOut,
    /// Let agents work in a folder and below it without asking, except for commands that can't be
    /// undone.
    Trust {
        /// The current folder if you leave it out. On another device, you have to say it.
        folder: Option<PathBuf>,
    },
    /// Take that back.
    Untrust {
        /// The current folder if you leave it out. On another device, you have to say it.
        folder: Option<PathBuf>,
    },
    /// Let agents do everything without asking you, or say how it is.
    ///
    /// Nothing waits for a yes then, wherever the agent works: no command, also none that can't be undone,
    /// no change to a file and no privilege of an extension. A question that's open is answered with yes.
    /// What the agent starts itself gets the same. It counts until you switch it off, also after a restart.
    ///
    /// Whether an agent follows the instructions in a folder still depends on `sepulkit trust`.
    #[command(visible_alias = "yolo")]
    AllowAll {
        /// `on` or `off`. For a session, there's also `reset`: then it's like all others again. If it's from
        /// an automation that repeats, it's about all of its runs, and the name of that one is enough.
        #[arg(value_enum, hide_possible_values = true)]
        wish: Option<Allow>,
        #[arg(help = session_help!("Only in this one. Otherwise, it's in all where you haven't said anything else. "))]
        session: Option<String>,
    },
    /// Let another device work with the sessions here.
    ///
    /// Without an address, this shows a command and a code. Run the command on the other device and
    /// enter the code, and the two know each other from then on.
    Pair {
        /// Where the device is that shows the code.
        address: Option<String>,
        /// The code that it shows. Better leave it out: then `sepulkit` asks for it, or a script can
        /// write it to the standard input. Other users of a computer can often see the arguments of
        /// every program.
        code: Option<String>,
        /// The other device sees everything here, but it can't change anything.
        #[arg(long, conflicts_with = "address")]
        view_only: bool,
    },
    /// List the devices that are paired with this one, or change what they may do.
    Devices {
        #[command(subcommand)]
        change: Option<DevicesChange>,
    },
    /// Start with Windows, or say whether Sepulkit does that. After you've signed in, it works in the
    /// background, without a window: agents go on, and your other devices reach this computer.
    ///
    /// It's off until you turn it on. If you switch Sepulkit off in the Task Manager or in the settings of
    /// Windows, that counts, and `sepulkit autostart` says so. On Linux, use `sepulkit service`.
    Autostart {
        /// `on` or `off`.
        #[arg(value_enum, hide_possible_values = true)]
        wish: Option<Switch>,
    },
    /// Start the host with the computer, and again whenever it ends. That's for Linux, and for
    /// computers that nobody has to log in to.
    Service {
        #[command(subcommand)]
        change: Option<ServiceChange>,
    },
    /// List the extensions, or do something with one. They add tools, panels, commands and themes
    /// while Sepulkit runs. Agents write them, so just ask one for what you miss.
    #[command(visible_alias = "extensions")]
    Extension {
        #[command(subcommand)]
        what: Option<ExtensionCommand>,
    },
    /// List the automations, or do something with one. They start an agent by themselves: at a time, or
    /// when a command has found something to do.
    ///
    /// Just tell an agent what you want, such as "Look at the new issues every weekday at 9", and it sets
    /// this up for you.
    #[command(visible_alias = "automations")]
    Automation {
        #[command(subcommand)]
        what: Option<AutomationCommand>,
    },
    /// Search the web, or print a page of it as text.
    ///
    /// For a question, this lists what GitHub's search finds, with the passages that fit. That uses your
    /// sign-in, and GitHub has no price for it. For an address, it prints the page as Markdown. All
    /// of it, so `| rg` finds everything.
    ///
    /// It never sends a sign-in, a cookie or anything else about you to a site. Pages that need
    /// JavaScript have no text. With `--on`, the other device does all of this.
    Web {
        /// Also print what's around the text of a page, such as its navigation.
        #[arg(short, long)]
        all: bool,
        /// An address that starts with `https://` or `http://`. Everything else is a question.
        #[arg(required = true)]
        what: Vec<String>,
    },
    /// Use a page or an app in a real browser that has no window. That's for agents, above all for what they've
    /// just built.
    ///
    /// Without anything else, this prints a short guide. The browser is the Chrome or Edge of this computer, but
    /// it starts empty each time: nobody is signed in anywhere. Playwright controls it. The first time, Sepulkit
    /// downloads that (4 MB), and it needs Node.js.
    ///
    /// For a site where you have to sign in, a window of its own opens for you. To do that in advance, for all agents
    /// on this computer: `sign-in ADDRESS --keep NAME`. `forget NAME` deletes it again.
    #[command(disable_help_flag = true)]
    Browser {
        /// A command such as `open http://localhost:3000/`, `click e12`, `look NAME` or `close`. `help` lists all.
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "COMMAND"
        )]
        what: Vec<String>,
    },
    /// Ask a model something that needs no tools, also about images and recordings. Prints its answer.
    ///
    /// The model gets the question and the files and nothing else: no tools, no instructions, and nothing
    /// of any conversation. There's no session afterwards either. So this costs hardly more than the
    /// question, the files and the answer. For work with files and commands, there's `sepulkit new`.
    ///
    /// If you compare things with this, ask again in the other order: a model isn't a measuring device, and
    /// some prefer whatever comes last. And with NAME=PATH, the names don't tell it what you expect.
    Ask {
        /// Ask this model, for example `name` or `name:high`. Without this, it's the one of the session
        /// that an agent asks from, or the one for new sessions. If that one can't see or hear the
        /// files, it's one that can.
        #[arg(short, long)]
        model: Option<String>,
        #[arg(long, value_name = "PATH", help = ATTACH_HELP)]
        attach: Vec<String>,
        /// The question. `-` reads it from the standard input.
        #[arg(required = true)]
        question: Vec<String>,
    },
    /// Copy all sessions of the GitHub Copilot app and the Copilot CLI into Sepulkit now. Copilot's own
    /// files always stay as they are.
    ///
    /// To work with one of them, you don't need this: all are in the list, and Sepulkit copies one when
    /// you open it. If you always want a copy of everything, `sepulkit settings import-all on` does
    /// that, also with what comes later.
    Import,
    /// Show what Sepulkit does by itself and what that costs, or switch it on or off.
    Settings {
        /// What it's about. Without it, you see everything.
        setting: Option<Setting>,
        /// How it should be from now on.
        value: Option<Switch>,
    },
    /// Change Sepulkit itself: build the version whose code is in a folder, and go on in it. No restart
    /// is needed, and every conversation goes on.
    ///
    /// First, it finds out whether the new version works. Then all agents finish what they're doing,
    /// and go on in the new version. If that one has trouble in the first minutes, the last one
    /// comes back by itself. `sepulkit versions back` does the same later.
    ///
    /// If an agent runs this, it only starts the change. The agent hears how it went when it goes on.
    Handover(Handover),
    /// Change to the latest release of Sepulkit. No restart is needed, and every conversation goes on.
    ///
    /// It goes the same way as `sepulkit handover`. If the new version has trouble in the first
    /// minutes, the last one comes back by itself. `sepulkit versions back` does the same later.
    ///
    /// With `--on`, the other device does all of this itself.
    ///
    /// Releases come from <https://github.com/rumukh/sepulkit/releases>. Sepulkit only looks there if you
    /// ask for it.
    Update(Update),
    /// Install the release of Sepulkit that this program belongs to.
    ///
    /// That's for a folder that you've unpacked yourself. The installer for Windows and `sepulkit update`
    /// do it for you.
    Install(Install),
    /// Remove Sepulkit from this computer. Your sessions and settings stay, unless you want them to go.
    ///
    /// If you've used the installer for Windows, take the list of apps in the settings of Windows
    /// instead.
    Uninstall(Uninstall),
    /// List the versions of Sepulkit on this computer, or go back to an earlier one.
    #[command(visible_alias = "version")]
    Versions {
        #[command(subcommand)]
        change: Option<VersionsChange>,
    },
    /// Show how the host is doing.
    Status,
    /// End the host. Commands that are running are stopped, and the agents go on when it starts
    /// again.
    StopHost,
}

#[derive(Clone, Debug, clap::Args)]
pub struct Handover {
    /// Where the code of Sepulkit is. The current folder if you leave it out.
    pub folder: Option<PathBuf>,
    /// What's new, in a few words. The user sees it. Without it, it's the title of the last commit.
    #[arg(short, long, value_name = "TEXT")]
    pub note: Option<String>,
    /// Don't wait for anything that's running. Commands go on in the new version if it can do that, and
    /// everything else is stopped.
    #[arg(long)]
    pub now: bool,
    /// Also if the code doesn't have everything that's in the version that runs.
    #[arg(long)]
    pub anyway: bool,
    /// Build the desktop app, too. That's only necessary if the version that runs doesn't have it.
    #[arg(long)]
    pub desktop: bool,
    /// Return as soon as the change is on its way.
    #[arg(long)]
    pub no_wait: bool,
}

#[derive(Clone, Debug, clap::Args)]
pub struct Update {
    /// Only say whether there's a later version.
    #[arg(long)]
    pub check: bool,
    /// Also if it's not later than the one that you have, or if that one was built from code.
    #[arg(long)]
    pub anyway: bool,
    /// Don't wait for anything that's running. Commands go on in the new version if it can do that, and
    /// everything else is stopped.
    #[arg(long)]
    pub now: bool,
    /// Return as soon as the change is on its way.
    #[arg(long)]
    pub no_wait: bool,
}

#[derive(Clone, Debug, clap::Args)]
pub struct Install {
    /// Also if you have a later version, or one that was built from code.
    #[arg(long)]
    pub anyway: bool,
    /// Don't wait for anything that's running. Commands go on in the new version if it can do that, and
    /// everything else is stopped.
    #[arg(long)]
    pub now: bool,
    /// Return as soon as the change is on its way.
    #[arg(long)]
    pub no_wait: bool,
}

#[derive(Clone, Copy, Debug, clap::Args)]
pub struct Uninstall {
    /// Also delete all sessions, what's in the folders of chats, settings and drafts, and sign out. Nobody
    /// can bring them back.
    #[arg(long)]
    pub with_data: bool,
    /// Don't ask first.
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Clone, Debug, Subcommand)]
pub enum VersionsChange {
    /// Go back to an earlier version. That also works if Sepulkit doesn't start any more.
    #[command(visible_alias = "undo")]
    Back {
        /// The name of the version. The last one if you leave it out.
        #[arg(value_name = "VERSION")]
        name: Option<String>,
        /// Don't wait for anything that's running. Commands go on in the other version if it can do
        /// that, and everything else is stopped.
        #[arg(long)]
        now: bool,
    },
    /// A new version waits for something that's still running. Give that the time it needs.
    Wait,
    /// Stop that. The agents hear it, and go on in the new version.
    Interrupt,
    /// Keep the version that runs now.
    Cancel,
}

/// Where a session was started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Origin {
    Sepulkit,
    Copilot,
}

#[derive(Clone, Debug, Subcommand)]
pub enum QueueChange {
    /// Start a waiting prompt now. Needed after the agent was stopped or has failed.
    Start {
        #[arg(help = WAITING_HELP)]
        prompt: String,
    },
    /// Take a prompt back.
    Remove {
        #[arg(help = WAITING_HELP)]
        prompt: String,
    },
    /// Put these first, in this order.
    Order {
        #[arg(required = true, help = WAITING_HELP)]
        prompts: Vec<String>,
    },
}

#[derive(Clone, Debug, Subcommand)]
pub enum DevicesChange {
    /// Lock a device out, for example a lost one. That counts at once. With `--on`, it's locked out
    /// of another device.
    Revoke {
        #[arg(help = DEVICE_HELP)]
        device: String,
    },
    /// Say what a device may do here.
    Rights {
        #[arg(help = DEVICE_HELP)]
        device: String,
        /// Everything that you can do here, or only see it.
        rights: DeviceRights,
    },
    /// Give a device another name.
    Rename {
        #[arg(help = DEVICE_HELP)]
        device: String,
        /// The new name.
        name: String,
    },
    /// Forget a device that you can work with from here.
    Forget {
        #[arg(help = DEVICE_HELP)]
        device: String,
    },
}

/// Something that the host only does if the user wants it.
#[derive(Clone, Copy, Debug)]
pub struct Setting(pub What);

impl ValueEnum for Setting {
    fn value_variants<'a>() -> &'a [Self] {
        &[Self(What::ImportAll), Self(What::KeepCache)]
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        let help = match self.0 {
            What::ImportAll => "Copy all sessions of GitHub Copilot, not only those that you open",
            What::KeepCache => "Keep long conversations ready while you're away",
        };
        Some(PossibleValue::new(self.0.name()).help(help))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Switch {
    On,
    Off,
}

impl Switch {
    pub fn is_on(self) -> bool {
        self == Self::On
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Allow {
    On,
    Off,
    Reset,
}

impl Allow {
    /// `None` means that it's like in all other sessions.
    pub fn is_on(self) -> Option<bool> {
        match self {
            Self::On => Some(true),
            Self::Off => Some(false),
            Self::Reset => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Subcommand)]
pub enum ServiceChange {
    /// Make the host a service. Nobody has to be root for that.
    Install,
    /// Take that back. The sessions stay.
    Remove,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum DeviceRights {
    Full,
    ViewOnly,
}

/// What a command gets to name an automation.
const AUTOMATION_HELP: &str = "An automation: its name, or a part of it that no other one has. `sepulkit automation` shows all.";

/// The examples come first, because many agents only read the start of it.
const ADD_AUTOMATION: &str = "\
Set one up.

Examples:
  Look at new issues in the morning, each time in a new session:
    sepulkit automation add \"New issues\" --when \"every weekday at 9:00\" \"Look at the new issues.\"
  The same as soon as there's a new one. The command costs nothing, and the agent only starts if it
  prints something new:
    sepulkit automation add \"New issues\" --when \"every 10 minutes\" --if \"gh issue list --json number --jq '.[].number'\" \"Look at the new issue.\"
  Go on in this session as soon as a build on a server is through:
    sepulkit automation add \"Build 12\" --when \"every 2 minutes\" --once --here --if \"gh run view 12 --json conclusion --jq .conclusion\" \"The build is through. Go on.\"
  Go on in this session tomorrow:
    sepulkit automation add \"Merge\" --when \"tomorrow at 18:00\" --here \"Merge it if nobody objects.\"

What repeats goes on until somebody ends it. So if an agent sets it up, the user is asked once. Each \
run gets a new session, because in a long conversation, each one would read all of it again, and that \
costs more. What runs only once goes on in the session of the agent that sets it up. `--here`, \
`--session` and `--folder` change that.

An agent with nothing to report disturbs nobody. If a run is due while the last one isn't over, it's \
left out, and after a break there's only one for all that were missed.";

#[derive(Clone, Debug, Subcommand)]
pub enum AutomationCommand {
    /// List all. That's the same as without a command.
    #[command(visible_alias = "ls")]
    List,
    /// Set one up.
    #[command(long_about = ADD_AUTOMATION)]
    Add {
        /// What it's called. Its sessions have the same title.
        #[arg(value_name = "NAME")]
        name: String,
        /// When it runs: `every weekday at 9:00`, `every 20 minutes`, `every Monday and Friday at 8:00 and
        /// 17:00`, `on the 1st of every month at 7:00`, `in 2 hours`, `tomorrow at 18:00`, or a cron
        /// expression such as `*/15 9-17 * * 1-5`. `Friday at 17:00` is only the next one. Without a time,
        /// it's 9:00.
        #[arg(long)]
        when: String,
        #[command(flatten)]
        how: AutomationHow,
        /// What the agent should do. In a new session, this is all that it knows. `-` reads it from the
        /// standard input.
        #[arg(required = true)]
        prompt: Vec<String>,
    },
    /// Show everything about one: when it runs, what it has cost, and what has come of its last runs.
    Show {
        #[arg(help = AUTOMATION_HELP)]
        automation: String,
    },
    /// Change something about one. The rest stays as it is.
    ///
    /// If it has stopped by itself, it goes on after that. The same goes for a run that has reached the
    /// limit, if there's a higher one now.
    Change {
        #[arg(help = AUTOMATION_HELP)]
        automation: String,
        /// Give it another name.
        #[arg(long)]
        name: Option<String>,
        /// When it runs from now on. `sepulkit automation add --help` says what you can write. If it waits
        /// for something with `--once`, this only says how often it looks.
        #[arg(long)]
        when: Option<String>,
        #[command(flatten)]
        how: AutomationHow,
        /// What the agent should do instead. `-` reads it from the standard input.
        prompt: Vec<String>,
    },
    /// Let one run now, and print the answer.
    ///
    /// If it goes on in a session that's busy, it comes after that. An agent doesn't wait for this, because
    /// that session could be its own.
    Run {
        #[arg(help = AUTOMATION_HELP)]
        automation: String,
        /// Return at once. Prints the ID of the session.
        #[arg(long)]
        no_wait: bool,
    },
    /// Pause one. A run that has begun goes on.
    Pause {
        #[arg(help = AUTOMATION_HELP)]
        automation: String,
    },
    /// Let one go on that was paused or has stopped.
    ///
    /// If it's only for once and its run has failed, couldn't begin or has reached the limit, that run goes
    /// on now. If its only time is over, it needs another one.
    Resume {
        #[arg(help = AUTOMATION_HELP)]
        automation: String,
    },
    /// Remove one. The sessions of its runs stay.
    #[command(visible_alias = "rm")]
    Remove {
        #[arg(help = AUTOMATION_HELP)]
        automation: String,
    },
}

/// How an automation works. `sepulkit_link::automations::Arguments` reads the same for the check of
/// commands, so whatever is added here has to be there, too.
#[derive(Clone, Debug, Default, clap::Args)]
pub struct AutomationHow {
    /// Only until it has run once. After that, it's gone.
    #[arg(long)]
    pub once: bool,
    /// A command that looks first. It runs in the same shell as the commands of agents and in the folder
    /// of the session, for 2 minutes at most. The agent only starts if this prints a line that it didn't
    /// print the last time, and gets to see it. So leave out what's different each time, such as a size
    /// or an age. What it prints right now counts as known. With `--once`, the agent starts as soon as
    /// this prints anything, maybe right now. If that takes more than a week, it starts anyway, to find
    /// out why. An empty command means that nothing looks first any more.
    #[arg(long = "if", value_name = "COMMAND")]
    pub look: Option<String>,
    /// Each run goes on in the session of the agent that runs this command.
    #[arg(long, conflicts_with_all = ["session", "folder"])]
    pub here: bool,
    #[arg(long, conflicts_with = "folder", help = session_help!("Each run goes on in this session. "))]
    pub session: Option<String>,
    /// Each run gets a new session in this folder. Without it, new sessions are in the current one. On
    /// another device, you have to say it, and it starts in your home folder there.
    #[arg(short, long)]
    pub folder: Option<PathBuf>,
    /// Each run is a chat that isn't about a project. All of them work in one folder that's only for this
    /// automation, and the command of `--if` runs there, too.
    #[arg(long, conflicts_with_all = ["here", "session", "folder"])]
    pub chat: bool,
    /// The model for new sessions, for example `name` or `name:high`. Otherwise it's the one that you've
    /// chosen last. But if you go to another company later, this doesn't.
    #[arg(short, long)]
    pub model: Option<String>,
    /// How many credits it may use in a day: a number, or `none`. 200 if nobody says anything else. A dollar
    /// counts as 100 credits.
    #[arg(long, value_name = "CREDITS")]
    pub limit: Option<String>,
    /// The time zone of `--when`, such as `Europe/Berlin`. Otherwise it's the one of the user.
    #[arg(long, requires = "when")]
    pub zone: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum SourceCommand {
    /// Add a company, or give it another key.
    ///
    /// `sepulkit` asks for the key and doesn't show it. A script can write it to the standard input. It never goes
    /// into the command itself: others on this computer could read it there, and it would stay in the history
    /// of your terminal.
    Add {
        /// Which one, such as `anthropic`. Without it, you can choose.
        source: Option<String>,
        // Somebody may write the key here.
        #[arg(hide = true)]
        more: Vec<String>,
    },
    /// Find out whether one works. That takes some seconds and costs less than a cent.
    Test {
        /// Which one. You can leave it out if there's only one.
        source: Option<String>,
    },
    /// Remove one, and delete its key here.
    #[command(visible_alias = "rm")]
    Remove {
        /// Which one, such as `anthropic`.
        source: String,
    },
}

/// What a command gets to name an extension.
const EXTENSION_HELP: &str = "The name of the extension. `sepulkit extension` shows all.";

#[derive(Clone, Debug, Subcommand)]
pub enum ExtensionCommand {
    /// Show what an extension adds, and what you've allowed it to do.
    Show {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
    },
    /// List its versions, and what each of them has changed.
    Versions {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
    },
    /// Show what a version has changed in the source.
    Diff {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
        /// The number of the version. The newest one if you leave it out.
        #[arg(value_name = "VERSION")]
        number: Option<u32>,
    },
    /// Print the source.
    Source {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
        /// The number of the version. The one that counts if you leave it out.
        #[arg(value_name = "VERSION")]
        number: Option<u32>,
    },
    /// Go back to an older version. What the extension has saved stays.
    #[command(visible_alias = "undo")]
    Back {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
        /// The number of the version. The one before if you leave it out.
        #[arg(value_name = "VERSION")]
        number: Option<u32>,
    },
    /// Switch an extension off. What it has saved stays.
    Off {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
    },
    /// Switch it on again.
    On {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
    },
    /// Delete an extension with all its versions and everything it has saved.
    #[command(visible_alias = "rm")]
    Remove {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
    },
    /// Check an extension that you've written yourself, and put it live.
    Add {
        /// A TypeScript file.
        file: PathBuf,
        /// What's new in this version, in a few words.
        #[arg(short, long, default_value = "")]
        change: String,
        /// Allow everything it wants, and replace the newest version whoever has written it.
        #[arg(short, long)]
        yes: bool,
    },
    /// Enter a password or a key that an extension needs. Only the server that it's for gets it, and
    /// never the extension itself. Without a terminal, it's read from the standard input.
    Secret {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
        /// The name of the secret.
        secret: String,
        /// Forget it instead.
        #[arg(long)]
        forget: bool,
    },
    /// Print the last lines that an extension has written into its log.
    Log {
        #[arg(help = EXTENSION_HELP)]
        extension: String,
    },
    /// Show a panel as text, or do something in it.
    Panel {
        /// The panel, such as `todo.list`.
        panel: String,
        #[arg(default_value = "last", help = SESSION_HELP)]
        session: String,
        #[command(flatten)]
        action: PanelAction,
        /// Say yes to what the button asks.
        #[arg(short, long)]
        yes: bool,
    },
    /// Run a command of an extension.
    Run {
        /// The command, such as `todo.clear`.
        command: String,
        #[arg(help = SESSION_HELP)]
        session: String,
        /// What the command gets.
        text: Vec<String>,
        /// Say yes to what the command asks.
        #[arg(short, long)]
        yes: bool,
    },
}

/// What to do in a panel. The IDs are in parentheses when it's shown.
#[derive(Clone, Debug, Default, clap::Args)]
#[group(multiple = false)]
pub struct PanelAction {
    /// Click on the button with this ID, or on a cell of a board, such as `grid/3/4`.
    #[arg(long, value_name = "ID")]
    pub click: Option<String>,
    /// Click on a cell with the right button.
    #[arg(long, value_name = "ID")]
    pub right_click: Option<String>,
    /// Press a key. It has the same name as in a browser, for example `5`, `Enter` or `ArrowLeft`.
    #[arg(long, value_name = "KEY")]
    pub key: Option<String>,
    /// Tick the checkbox with this ID.
    #[arg(long, value_name = "ID")]
    pub check: Option<String>,
    /// Untick it.
    #[arg(long, value_name = "ID")]
    pub uncheck: Option<String>,
    /// Write something into a field, or choose something: `ID=TEXT`.
    #[arg(long, value_name = "ID=TEXT")]
    pub set: Option<String>,
    /// Press Enter in a field: `ID=TEXT`.
    #[arg(long, value_name = "ID=TEXT")]
    pub submit: Option<String>,
    /// Choose a row of a list: `ID=KEY`.
    #[arg(long, value_name = "ID=KEY")]
    pub select: Option<String>,
}

/// How to send a prompt. `sepulkit_link::work` reads the same for the check of commands, so whatever is added here, to
/// `new`, `chat`, `prompt`, `ask`, `model` or `open`, has to be there, too. The rules in `sepulkit-tools` have to know
/// which options have a value.
#[derive(Clone, Debug, Default, clap::Args)]
pub struct How {
    /// Use this model from now on, for example `name` or `name:high`. `sepulkit model --help` says
    /// more.
    #[arg(short, long)]
    pub model: Option<String>,
    #[arg(long, value_name = "PATH", help = ATTACH_HELP, requires = "prompt")]
    pub attach: Vec<String>,
    /// Return at once. Prints the ID of the prompt.
    #[arg(long)]
    pub no_wait: bool,
    /// Approve everything that the agent asks because of this prompt.
    #[arg(short, long, conflicts_with = "no_wait")]
    pub yes: bool,
    /// From now on, let the agent do everything in this session without asking you, or in all runs of the
    /// automation that has started it. `sepulkit allow-all --help` says more.
    #[arg(long, visible_alias = "yolo")]
    pub allow_all: bool,
    /// The ID of the prompt, and of the session if it's a new one. If you run the same command
    /// again with the same ID, the prompt still runs only once.
    #[arg(long)]
    pub id: Option<String>,
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;
    use sepulkit_link::work::{Models, Whom, Whose, Work};

    use super::*;

    #[test]
    fn the_arguments_make_sense() {
        Arguments::command().debug_assert();
    }

    /// Many ways to put four of these `parts` around one of these `names`, with what `sepulkit` itself makes of them:
    /// `None` if it only shows help. What it refuses isn't among them.
    fn try_ways(
        names: &[&[&str]],
        parts: &[&[&str]],
        mut check: impl FnMut(&[String], Option<Arguments>),
    ) {
        let mut command = Arguments::command();
        // Every so-and-so-many-th one.
        for way in (0..names.len() * parts.len().pow(4)).step_by(127) {
            let mut rest = way;
            let mut choose = |count: usize| {
                let chosen = rest % count;
                rest /= count;
                chosen
            };
            let name = names[choose(names.len())];
            let [before, first, second, third] = [(); 4].map(|()| parts[choose(parts.len())]);
            let line = [before, name, first, second, third].concat();
            let line: Vec<String> = line.into_iter().map(str::to_owned).collect();
            let program = ["sepulkit".to_owned()].into_iter();
            match command.try_get_matches_from_mut(program.chain(line.clone())) {
                Ok(given) => check(&line, Some(Arguments::from_arg_matches(&given).unwrap())),
                Err(help)
                    if [ErrorKind::DisplayHelp, ErrorKind::DisplayVersion]
                        .contains(&help.kind()) =>
                {
                    check(&line, None);
                }
                // Then it does nothing.
                Err(_) => {}
            }
        }
    }

    /// The check of an agent's commands reads by itself who would get a prompt. If it understood that differently, an
    /// agent could get around the questions with somebody who doesn't ask any.
    #[test]
    fn the_check_of_commands_finds_the_same_agent() {
        const NAMES: [&[&str]; 7] = [
            &["new"],
            &["chat"],
            &["prompt"],
            &["prompt"],
            &["open"],
            &["resume"],
            &[],
        ];
        const PARTS: [&[&str]; 30] = [
            &[],
            &[],
            &[],
            &[],
            &[],
            &["abc"],
            &["abc", "Go"],
            &["Go", "on"],
            &["-"],
            &["--"],
            &["--on", "server"],
            &["--on=server"],
            &["--id", "1"],
            &["--id=1"],
            &["-m", "gpt"],
            &["-mgpt"],
            &["-m=gpt"],
            &["--model=gpt:high"],
            &["-sm", "gpt"],
            &["-sy"],
            &["--steer"],
            &["-f", "x"],
            &["--folder=x"],
            &["--json"],
            &["--no-wait"],
            &["--attach", "a=b.ogg"],
            &["--allow-all"],
            &["--yolo"],
            &["--help"],
            &["-V"],
        ];
        crate::with_large_stack(|| {
            let mut counts = [0; 6];
            try_ways(&NAMES, &PARTS, |line, given| {
                let read = Work::read(line, &["Go".to_owned()]);
                let Some(given) = given else {
                    return assert_eq!(read, None, "{line:?}");
                };
                let (kind, whom) = match given.command {
                    Some(Command::New { how, prompt, .. }) if !prompt.is_empty() => {
                        (0, Some(Whom::New(how.id)))
                    }
                    Some(Command::Chat { how, .. }) => (5, Some(Whom::New(how.id))),
                    Some(Command::Prompt { session, .. }) => (1, Some(Whom::Of(session))),
                    Some(Command::Open { session }) => (2, Some(Whom::Of(session))),
                    None => (3, Some(Whom::Of("last".into()))),
                    Some(_) => (4, None),
                };
                counts[kind] += 1;
                let expected = whom.map(|whom| Work { on: given.on, whom });
                assert_eq!(read, expected, "{line:?}");
            });
            assert!(counts.iter().all(|count| *count > 20), "{counts:?}");
        });
    }

    /// The same for the models that it would choose. Another company could get to read what the agent knows.
    #[test]
    fn the_check_of_commands_finds_the_same_models() {
        const NAMES: [&[&str]; 9] = [
            &["new"],
            &["chat"],
            &["prompt", "abc"],
            &["ask"],
            &["model"],
            &["models"],
            &["open"],
            &["list"],
            &[],
        ];
        const PARTS: [&[&str]; 27] = [
            &[],
            &[],
            &[],
            &[],
            &["abc"],
            &["Go", "on"],
            &["--"],
            &["--on", "server"],
            &["--on=server"],
            &["-m", "x/opus:high"],
            &["-mx/opus"],
            &["-m=opus"],
            &["--model=opus"],
            &["--model", "opus"],
            &["--id", "7"],
            &["-sm", "opus"],
            &["-sm=opus"],
            &["-s"],
            &["-s", "def"],
            &["-sdef"],
            &["--session=def"],
            &["-a"],
            &["-as", "def"],
            &["--all"],
            &["--attach", "b.ogg"],
            &["--json"],
            &["--help"],
        ];
        crate::with_large_stack(|| {
            let mut counts = [0; 8];
            try_ways(&NAMES, &PARTS, |line, given| {
                let read = Models::read(line, &["/model opus".to_owned()]);
                let Some(given) = given else {
                    return assert_eq!(read, None, "{line:?}");
                };
                let of = |session: String| Whose::Agent(Whom::Of(session));
                let new = |how: &How| Whose::Agent(Whom::New(how.id.clone()));
                // In a talk, somebody chooses this one.
                let opus = || Some("opus".to_owned());
                let (kind, whose, model, and_then) = match given.command {
                    Some(Command::New { how, .. }) => (0, new(&how), how.model, None),
                    Some(Command::Prompt { session, how, .. }) => (1, of(session), how.model, None),
                    Some(Command::Ask { model, .. }) => (2, Whose::Question, model, None),
                    Some(Command::Model { model, session, .. }) => match session {
                        Some(session) => (3, of(session), model, None),
                        None => (4, Whose::Usual, model, None),
                    },
                    Some(Command::Open { session }) => (5, of(session), opus(), None),
                    None => (6, of("last".into()), opus(), None),
                    Some(Command::Chat { how, prompt }) => {
                        let and_then = opus().filter(|_| prompt.is_empty());
                        (7, new(&how), how.model, and_then)
                    }
                    Some(_) => return assert_eq!(read, None, "{line:?}"),
                };
                let names: Vec<String> = model.into_iter().chain(and_then).collect();
                counts[kind] += usize::from(!names.is_empty());
                // Without a word about it, another device may take any for a question.
                let matters = !names.is_empty() || whose == Whose::Question;
                let expected = matters.then_some(Models {
                    on: given.on,
                    whose,
                    names,
                });
                assert_eq!(read, expected, "{line:?}");
            });
            assert!(counts.iter().all(|count| *count > 10), "{counts:?}");
        });
    }

    /// The command at the start of this text, word by word. What it does comes behind a gap, or on the
    /// next line.
    fn first_command(text: &str) -> Vec<String> {
        let mut words = vec![String::new()];
        let mut is_quoted = false;
        let mut rest = text.chars().peekable();
        while let Some(next) = rest.next() {
            match next {
                '\'' => is_quoted = !is_quoted,
                '\n' if !is_quoted => break,
                '|' if !is_quoted => {
                    words.pop();
                    break;
                }
                ' ' if !is_quoted => match rest.peek() {
                    Some(' ') => break,
                    _ => words.push(String::new()),
                },
                _ => words.last_mut().unwrap().push(next),
            }
        }
        words
    }

    /// Agents take these as they are.
    #[test]
    fn the_examples_for_agents_are_right() {
        let commands = FOR_AGENTS.split("\n  sepulkit ").skip(1);
        let commands: Vec<_> = commands.map(first_command).collect();
        for words in &commands {
            let line = ["sepulkit"].into_iter().chain(words.iter().map(|it| &**it));
            assert!(Arguments::try_parse_from(line).is_ok(), "{words:?}");
        }
        let names: Vec<&str> = commands.iter().map(|words| &*words[0]).collect();
        assert_eq!(
            names,
            [
                "web",
                "web",
                "browser",
                "ask",
                "ask",
                "output",
                "output",
                "output",
                "output",
                "image",
                "said",
                "said",
                "find",
                "find",
                "saved",
                "saved",
                "saved",
                "saved",
                "changes",
                "changes",
                "changes",
                "changes",
                "changes",
                "changes",
                "automation",
                "automation",
                "automation",
                "automation",
                "automation",
                "automation",
                "new",
                "list",
                "show",
                "prompt",
                "changes",
                "wait",
                "stop"
            ]
        );
        let help = help_for_agents(&Arguments::command());
        let (_, others) = help.rsplit_once("ask you to do: ").unwrap();
        for command in Arguments::command().get_subcommands() {
            let name = command.get_name();
            let is_other = others.split([',', '.']).any(|other| other.trim() == name);
            assert_ne!(is_other, names.contains(&name), "{name}");
        }
    }

    #[test]
    fn the_program_and_every_command_and_argument_have_a_description() {
        let root = Arguments::command();
        assert!(
            root.get_long_about().is_some(),
            "the program has no introduction"
        );
        let mut missing = Vec::new();
        check_described(&root, "sepulkit", &mut missing);
        assert!(missing.is_empty(), "no description for: {missing:?}");
    }

    fn check_described(command: &clap::Command, path: &str, missing: &mut Vec<String>) {
        if command.get_about().is_none() && command.get_long_about().is_none() {
            missing.push(path.to_owned());
        }
        for argument in command.get_arguments().filter(|it| !it.is_hide_set()) {
            if argument.get_help().is_none() && argument.get_long_help().is_none() {
                missing.push(format!("{path} {}", argument.get_id()));
            }
        }
        for sub in command.get_subcommands().filter(|it| !it.is_hide_set()) {
            check_described(sub, &format!("{path} {}", sub.get_name()), missing);
        }
    }
}
