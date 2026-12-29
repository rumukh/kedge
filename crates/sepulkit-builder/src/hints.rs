//! What to do about an error. TypeScript only says what's wrong, and it doesn't know Sepulkit.

/// A sentence for authors who expect a browser, Node or another program with extensions.
pub fn find(code: i32, message: &str) -> Option<&'static str> {
    let name = message.split('\'').nth(1).unwrap_or_default();
    match code {
        // Cannot find name. There can be a suggestion as well.
        2304 | 2552 | 2580..=2584 | 2591..=2593 => of_name(name),
        // Cannot find module.
        2307 | 2792 | 2882 => Some(
            "Extensions can only import from \"sepulkit\". There are no packages, no parts of Node and \
             no other files.",
        ),
        // Has no exported member.
        2305 | 2724 => of_export(message.split('\'').nth(3).unwrap_or(name)),
        // Has no default export.
        2613 | 1192 => Some("Write `import { extension, text } from \"sepulkit\"`."),
        // Property doesn't exist.
        2339 | 2551 => of_property(name, message),
        // Isn't assignable, or a property is missing.
        2322 | 2345 | 2739 | 2740 | 2741 => of_type(message),
        _ => None,
    }
}

fn of_type(message: &str) -> Option<&'static str> {
    let is_of = |given: &str, wanted: &str| {
        let is_it = |line: &str| {
            let to = [" to type '", " in type '", " to parameter of type '"];
            let mut parts = to.iter().filter_map(|to| line.split_once(to));
            parts.any(|(from, to)| from.contains(given) && to.starts_with(wanted))
        };
        message.lines().any(is_it)
    };
    Some(if message.contains("'Promise<Node>'") {
        "`view` can't wait for anything. Get the data in `refresh` or in a handler, keep it in the \
         state, and show the state."
    } else if is_of("'void'", "Promise<Result>") || is_of("'undefined'", "Promise<Result>") {
        "A tool has to return a text, so that the agent knows what has happened."
    } else if is_of("", "Promise<Result>") || is_of("", "Result") {
        "A tool returns a text for the agent, or `{ text, view }`. `JSON.stringify(value)` makes a \
         text of anything else."
    } else if is_of("", "never") {
        "If that's an empty list in the state, say what goes into it, for example `items: [] as \
         string[]`."
    } else if is_of("", "Tone") {
        "The tones are normal, muted, accent, good, warning and bad."
    } else if is_of("", "Color") {
        "A colour is one of the tones normal, muted, accent, good, warning and bad, or it's written \
         like `#ff8800`."
    } else if is_of("", "`#${string}`") {
        "Colours are written like `#ff8800`."
    } else {
        return None;
    })
}

fn of_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "setTimeout"
        | "setInterval"
        | "setImmediate"
        | "clearTimeout"
        | "clearInterval"
        | "requestAnimationFrame" => {
            "There are no timers. `await sleep(milliseconds)` from \"sepulkit\" waits, and a panel can \
             have `refresh`."
        }
        "process" | "require" | "module" | "exports" | "Buffer" | "global" | "__dirname"
        | "__filename" => {
            "Extensions don't run in Node. `session` has `readFile`, `writeFile`, `findFiles` and \
             `run`."
        }
        "window" | "document" | "localStorage" | "sessionStorage" | "navigator" | "location"
        | "alert" | "confirm" | "HTMLElement" | "Element" | "Event" => {
            "Extensions don't run in a browser. Panels are made of functions from \"sepulkit\", such as \
             `column` and `text`. What has to stay goes into `sessionState` or `projectState`."
        }
        "crypto" | "Crypto" => {
            "There's no `crypto`. For an ID, count in the state: `const id = sessionState.nextId++`."
        }
        "URL" | "URLSearchParams" => {
            "There's no `URL`. Write addresses as text, with `encodeURIComponent` for the values."
        }
        "structuredClone" => {
            "There's no `structuredClone`. `JSON.parse(JSON.stringify(value))` copies everything that \
             a state can hold."
        }
        "AbortController" | "AbortSignal" => {
            "There's nothing to abort by hand. Sepulkit stops everything that a call has started, and \
             requests have a time limit."
        }
        "Intl" => return missing(name),
        _ => return None,
    })
}

fn of_export(name: &str) -> Option<&'static str> {
    Some(match name {
        "tool" | "panel" | "command" | "hook" | "theme" | "renderer" | "test" | "needs"
        | "defineExtension" => {
            "There's only one function for that, `extension({ tools, commands, panels, hooks, \
             renderers, themes, tests })`. Everything else is an object in there."
        }
        "state" | "store" | "useState" | "setState" | "createState" => {
            "State is a field of `extension({ sessionState: { ... } })`, or `projectState` if all \
             sessions of a project have it together. Every handler gets it and changes it directly."
        }
        "h1" | "heading" | "title" | "label" => {
            "`text(value, { style: \"heading\" })` makes a heading."
        }
        "div" | "box" | "container" | "stack" | "section" | "card" => {
            "`column` and `row` put parts together."
        }
        "textarea" | "textArea" | "textInput" | "textField" => {
            "`input` is the field for text. It can have `multiline: true`."
        }
        "session" | "run" | "readFile" | "writeFile" | "findFiles" | "prompt" | "sessionState"
        | "projectState" | "sharedState" | "progress" => {
            "Handlers get this as a part of their last argument, for example `run(args, { session })`."
        }
        "fetch" | "console" => "It's there without an import.",
        _ => return None,
    })
}

fn of_property(name: &str, message: &str) -> Option<&'static str> {
    if message.contains("Context<") {
        return Some(match name {
            "state" | "set" | "setState" | "store" => {
                "State is called `sessionState`, `projectState` or `sharedState`. Change it directly, \
                 for example `sessionState.count += 1`."
            }
            "prompt" => {
                "Only commands and panels can send prompts, because there the user has asked for \
                 something."
            }
            "progress" => "Only tools can show their progress.",
            "folder" | "cwd" | "readFile" | "writeFile" | "findFiles" | "run" | "id" => {
                "It's a part of `session`."
            }
            "fetch" | "console" => "It's there everywhere, without the context.",
            _ => return None,
        });
    }
    None
}

/// What TypeScript knows but the engine doesn't have.
pub fn missing(name: &str) -> Option<&'static str> {
    Some(match name {
        "Intl" => {
            "There's no `Intl`, because extensions have no data about languages. `toLocaleString()` \
             of a number or a date and `localeCompare()` work, always in the same way."
        }
        "eval" | "Function" => "Extensions can't make code while they run.",
        "SharedArrayBuffer" | "Atomics" => "An extension has only one thread.",
        _ => return None,
    })
}
