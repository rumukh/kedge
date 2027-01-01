//! QuickJS with limits of its own. They stop a bad extension gently and say what was wrong. The
//! host's limits are the ones that can't be escaped.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::{Duration, Instant},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use rquickjs::{
    CaughtError, Context, Ctx, Error, Function, Module, Object, Persistent, Promise, Runtime,
    Value,
    function::IntoArgs,
    loader::{ImportAttributes, Loader, Resolver},
    promise::PromiseState,
};
use sepulkit_contain::thread_cpu_time;
use sepulkit_extension_messages::{
    Failure, FailureKind, Finish, Saved, Session, TURN_TIME, Thrown,
};

const MEMORY: usize = 64 << 20;

/// Below what the thread has, so that deep recursion is an error in the extension and not a crash.
const STACK: usize = 512 << 10;

/// For loading the module.
const LOAD_TIME: Duration = Duration::from_secs(1);

/// For one test with everything that it calls. Each handler in there has [`TURN_TIME`], as it would
/// have live.
pub const TEST_TIME: Duration = Duration::from_secs(10);

/// What QuickJS calls it.
const OUT_OF_MEMORY: &str = "out of memory";

/// Counts only the time in which the engine really runs. A busy or sleeping computer doesn't make a
/// good extension look stuck.
#[derive(Default)]
struct Clock {
    /// Until the next break.
    stretch: Limit,
    /// With all breaks.
    total: Limit,
    /// Which of them is over.
    stopped_by: Cell<Option<Over>>,
    watch: Watch,
}

/// How long something has computed, for the author. The time of a thread is only exact to a sixtieth
/// of a second on Windows, and the one on the wall has everything that others have done, too. Each is
/// too long, so the shorter one counts.
#[derive(Default)]
struct Watch {
    since: Cell<Option<(Instant, Duration)>>,
    longest: Cell<Duration>,
    all: Cell<Duration>,
}

impl Watch {
    const INEXACT: Duration = Duration::from_millis(16);

    fn begin(&self) {
        self.longest.set(Duration::ZERO);
        self.all.set(Duration::ZERO);
        self.since.set(Some((Instant::now(), thread_cpu_time())));
    }

    /// Something else begins now.
    fn note(&self) {
        let now = (Instant::now(), thread_cpu_time());
        if let Some((wall, cpu)) = self.since.replace(Some(now)) {
            let cpu = now.1.saturating_sub(cpu) + Self::INEXACT;
            let took = now.0.duration_since(wall).min(cpu);
            self.longest.set(self.longest.get().max(took));
            self.all.set(self.all.get() + took);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    Stretch,
    Total,
}

#[derive(Default)]
struct Limit {
    time: Cell<Duration>,
    ends: Cell<Duration>,
}

impl Limit {
    fn begin(&self, time: Duration) {
        self.time.set(time);
        self.ends.set(thread_cpu_time() + time);
    }

    fn is_over(&self, now: Duration) -> bool {
        now > self.ends.get()
    }
}

impl Clock {
    fn allow(&self, stretch: Duration, total: Duration) {
        self.stretch.begin(stretch);
        self.total.begin(total);
        self.stopped_by.set(None);
    }

    fn take_break(&self) {
        self.watch.note();
        self.stretch.begin(self.stretch.time.get());
    }

    fn is_over(&self) -> bool {
        let now = thread_cpu_time();
        let over = match (self.stretch.is_over(now), self.total.is_over(now)) {
            (true, _) => Over::Stretch,
            (false, true) => Over::Total,
            (false, false) => return false,
        };
        self.stopped_by.set(self.stopped_by.get().or(Some(over)));
        true
    }
}

/// A panel in a test.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub panel: String,
    pub tree: Box<serde_json::value::RawValue>,
    pub is_last: bool,
}

/// A rejected promise and its error, for as long as no code has handled it.
type Lost = Rc<RefCell<Vec<(Persistent<Value<'static>>, Persistent<Value<'static>>)>>>;

pub struct Engine {
    // These go first, because they belong to the context.
    lost: Lost,
    obey: Persistent<Function<'static>>,
    finish: Persistent<Function<'static>>,
    context: Context,
    clock: Rc<Clock>,
}

impl Engine {
    /// Runs the module of an extension. Also returns what the extension adds, as JSON.
    pub fn load(javascript: &str) -> Result<(Self, String), Failure> {
        let no_memory = |error: Error| Failure::new(FailureKind::TooMuchMemory, error.to_string());
        let runtime = Runtime::new().map_err(no_memory)?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(STACK);
        let clock = Rc::new(Clock::default());
        clock.allow(LOAD_TIME, LOAD_TIME);
        let interrupt = clock.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || interrupt.is_over())));
        runtime.set_loader(BuiltIn, BuiltIn);
        let lost = Lost::default();
        let noted = lost.clone();
        runtime.set_host_promise_rejection_tracker(Some(Box::new(
            move |ctx, promise, reason, is_handled| {
                let mut lost = noted.borrow_mut();
                if is_handled {
                    let is_it = |known: &Persistent<Value<'static>>| {
                        known.clone().restore(&ctx).is_ok_and(|it| it == promise)
                    };
                    lost.retain(|(known, _)| !is_it(known));
                } else {
                    let entry = (
                        Persistent::save(&ctx, promise),
                        Persistent::save(&ctx, reason),
                    );
                    lost.push(entry);
                }
            },
        )));
        let context = Context::full(&runtime).map_err(no_memory)?;

        let (manifest, obey, finish) = enter(&context, &clock, |ctx| {
            install_native(ctx, &clock)?;
            import(ctx, "sepulkit:globals")?;
            let (module, done) = Module::declare(ctx.clone(), EXTENSION, javascript)?.eval()?;
            drain(ctx)?;
            match done.state() {
                PromiseState::Pending => {
                    let message = "The file waits for something while it's loaded. Only handlers \
                                   can do that.";
                    return Err(rquickjs::Exception::throw_type(ctx, message));
                }
                _ => done.finish::<()>()?,
            }
            let exported: Value = module.get("default")?;
            let load: Function = import(ctx, "sepulkit:tests")?.get("load")?;
            let manifest: String = load.call((exported,))?;
            let live = import(ctx, "sepulkit:live")?;
            let function =
                |name: &str| Ok::<_, Error>(Persistent::save(ctx, live.get::<_, Function>(name)?));
            Ok((manifest, function("obey")?, function("finish")?))
        })?;
        let engine = Self {
            lost,
            obey,
            finish,
            context,
            clock,
        };
        Ok((engine, manifest))
    }

    /// Runs whatever follows from an order. Returns the reply. Both are JSON.
    pub fn obey(&self, order: &str) -> Result<String, Failure> {
        self.clock.allow(TURN_TIME, TURN_TIME);
        self.enter(|ctx| {
            let (obey, finish) = (self.obey.clone(), self.finish.clone());
            obey.restore(ctx)?.call::<_, ()>((order,))?;
            drain(ctx)?;
            self.note_lost(ctx)?;
            finish.restore(ctx)?.call(())
        })
    }

    /// Tells the author about errors that no code has handled.
    fn note_lost(&self, ctx: &Ctx) -> rquickjs::Result<()> {
        let lost = std::mem::take(&mut *self.lost.borrow_mut());
        if !lost.is_empty() {
            let note: Function = import(ctx, "sepulkit:live")?.get("noteLost")?;
            for (_, reason) in lost {
                note.call::<_, ()>((reason.restore(ctx)?,))?;
            }
        }
        Ok(())
    }

    pub fn take_log(&self) -> Vec<String> {
        self.clock.allow(TURN_TIME, TURN_TIME);
        let taken = self.enter(|ctx| {
            let take: Function = import(ctx, "sepulkit:live")?.get("takeLog")?;
            take.call(())
        });
        taken.unwrap_or_default()
    }

    pub fn test_names(&self) -> Result<Vec<String>, Failure> {
        let names: String = self.call_tests("testNames", ())?;
        Ok(serde_json::from_str(&names).unwrap_or_default())
    }

    /// How long the last test has computed: without a break, and altogether.
    pub fn times(&self) -> (Duration, Duration) {
        let watch = &self.clock.watch;
        watch.note();
        (watch.longest.get(), watch.all.get())
    }

    /// The panels that it has seen, as JSON with `panel`, `tree` and `isLast`.
    pub fn seen(&self) -> Result<Vec<Seen>, Failure> {
        let seen: String = self.call_tests("seenPanels", ())?;
        Ok(serde_json::from_str(&seen).unwrap_or_default())
    }

    /// Runs one test. `None` if it's fine. Each needs an engine that hasn't done anything else.
    pub fn run_test(&self, name: &str) -> Result<Option<Thrown>, Failure> {
        self.clock.allow(TURN_TIME, TEST_TIME);
        self.clock.watch.begin();
        let thrown: Option<String> = self.enter(|ctx| {
            let run: Function = import(ctx, "sepulkit:tests")?.get("runTest")?;
            let promise: Promise = run.call((name,))?;
            drain(ctx)?;
            match promise.state() {
                PromiseState::Pending => {
                    let message = "The test never comes to its end, because it waits for something \
                                   that doesn't happen.";
                    Err(rquickjs::Exception::throw_message(ctx, message))
                }
                _ => promise.finish(),
            }
        })?;
        let read = |json: String| serde_json::from_str(&json).unwrap_or_default();
        Ok(thrown.map(read).or(self.lost_errors()?))
    }

    /// The errors that nobody has handled until now, as one.
    pub fn lost_errors(&self) -> Result<Option<Thrown>, Failure> {
        let lost: Option<String> = self.enter(|ctx| {
            self.note_lost(ctx)?;
            let lost: Function = import(ctx, "sepulkit:tests")?.get("lostErrors")?;
            lost.call(())
        })?;
        Ok(lost.map(|json| serde_json::from_str(&json).unwrap_or_default()))
    }

    /// Draws all panels once, for these sessions with what was saved, or with fresh states.
    pub fn draw_all(
        &self,
        saved: &[Saved],
        sessions: &[Session],
    ) -> Result<Vec<(String, Finish)>, Failure> {
        self.clock.allow(TURN_TIME, TEST_TIME);
        let with = serde_json::json!({ "saved": saved, "sessions": sessions }).to_string();
        let drawn: String = self.call_tests("drawAll", (with,))?;
        let drawn: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&drawn).unwrap_or_default();
        let read = |(panel, tree)| Some((panel, serde_json::from_value(tree).ok()?));
        Ok(drawn.into_iter().filter_map(read).collect())
    }

    fn call_tests<T, A>(&self, name: &str, arguments: A) -> Result<T, Failure>
    where
        T: for<'js> rquickjs::FromJs<'js>,
        A: for<'js> IntoArgs<'js>,
    {
        self.enter(|ctx| {
            let function: Function = import(ctx, "sepulkit:tests")?.get(name)?;
            function.call(arguments)
        })
    }

    fn enter<T>(
        &self,
        act: impl for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<T>,
    ) -> Result<T, Failure> {
        enter(&self.context, &self.clock, act)
    }
}

/// Runs something in the engine, and turns whatever goes wrong into a reason that the author can
/// use.
fn enter<T>(
    context: &Context,
    clock: &Clock,
    act: impl for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<T>,
) -> Result<T, Failure> {
    context.with(|ctx| match act(&ctx) {
        // If it was stopped in the middle of a promise, that only looks like a rejected one.
        Ok(_) if let Some(over) = clock.stopped_by.get() => {
            Err(too_slow(clock, over, String::new()))
        }
        Ok(done) => Ok(done),
        Err(error) => Err(failure(&ctx, clock, error)),
    })
}

fn too_slow(clock: &Clock, over: Over, stack: String) -> Failure {
    let message = match over {
        Over::Stretch => format!(
            "It ran for more than {} ms without a break. If that's not an endless loop, do less at \
             once: `await sleep(0)` is a break, and results can stay in the state.",
            clock.stretch.time.get().as_millis()
        ),
        Over::Total => format!(
            "This needs more than {} s of computing altogether. Test it with less, such as a \
             smaller number or a shorter list.",
            clock.total.time.get().as_secs()
        ),
    };
    Failure {
        kind: FailureKind::TooSlow,
        message,
        stack,
    }
}

fn failure(ctx: &Ctx, clock: &Clock, error: Error) -> Failure {
    let mut out_of_memory = matches!(error, Error::Allocation);
    let mut stack = String::new();
    let message = match CaughtError::from_error(ctx, error) {
        CaughtError::Exception(exception) => {
            let name: String = exception
                .as_object()
                .get("name")
                .unwrap_or_else(|_| "Error".into());
            let message = exception.message().unwrap_or_default();
            stack = exception.stack().unwrap_or_default();
            format!("{name}: {message}")
        }
        // There wasn't even enough left for the error itself.
        CaughtError::Value(value) if value.is_null() => {
            out_of_memory = true;
            String::new()
        }
        other => other.to_string(),
    };
    let is_own = |line: &&str| line.contains("extension:");
    let stack: Vec<&str> = stack.lines().filter(is_own).map(str::trim).collect();
    let stack = stack.join("\n");
    if let Some(over) = clock.stopped_by.get() {
        return too_slow(clock, over, stack);
    }
    if out_of_memory || message == format!("InternalError: {OUT_OF_MEMORY}") {
        return Failure {
            kind: FailureKind::TooMuchMemory,
            message: format!(
                "It needs more memory than the {} MB it may have.",
                MEMORY >> 20
            ),
            stack,
        };
    }
    Failure {
        kind: FailureKind::Threw,
        message,
        stack,
    }
}

/// Lets everything run that was waiting for its turn. A promise that's still open after that waits
/// for a later order.
fn drain(ctx: &Ctx) -> rquickjs::Result<()> {
    // An error in the author's code only rejects a promise. One that gets here has stopped the
    // engine itself.
    if let Err(error) = ctx.drain_jobs() {
        let error = error.into_value(ctx)?;
        return Err(ctx.throw(error));
    }
    // If there's no memory for what comes next, the engine forgets it and only leaves this behind.
    if ctx.has_exception() {
        let left = ctx.catch();
        let message = left.as_exception().and_then(|error| error.message());
        if left.is_null() || message.is_some_and(|message| message == OUT_OF_MEMORY) {
            return Err(ctx.throw(left));
        }
    }
    Ok(())
}

/// What JavaScript has no way to do.
fn install_native(ctx: &Ctx, clock: &Rc<Clock>) -> rquickjs::Result<()> {
    let native = Object::new(ctx.clone())?;
    let clock = clock.clone();
    let take_break = Function::new(ctx.clone(), move || clock.take_break())?;
    native.set("takeBreak", take_break)?;
    let to = Function::new(ctx.clone(), |text: String| BASE64_STANDARD.encode(text))?;
    let from = Function::new(ctx.clone(), |text: String| {
        let bytes = BASE64_STANDARD.decode(text).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    })?;
    native.set("toBase64", to)?;
    native.set("fromBase64", from)?;
    ctx.globals().set("sepulkitNative", native)
}

fn import<'js>(ctx: &Ctx<'js>, name: &str) -> rquickjs::Result<Object<'js>> {
    let import: Promise = Module::import(ctx, name)?;
    import.finish()
}

const EXTENSION: &str = "extension";

/// The only modules there are.
struct BuiltIn;

impl Resolver for BuiltIn {
    fn resolve<'js>(
        &mut self,
        _: &Ctx<'js>,
        base: &str,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let is_ours = base != EXTENSION;
        if source(name).is_some() && (name == "sepulkit" || is_ours) {
            return Ok(name.into());
        }
        let problem = "extensions can only import from \"sepulkit\"";
        Err(Error::new_resolving_message(base, name, problem))
    }
}

impl Loader for BuiltIn {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        let source = source(name).ok_or_else(|| Error::new_loading(name))?;
        Module::declare(ctx.clone(), name, source)
    }
}

fn source(module: &str) -> Option<&'static str> {
    Some(match module {
        "sepulkit" => include_str!("../js/sepulkit.js"),
        "sepulkit:globals" => include_str!("../js/globals.js"),
        "sepulkit:live" => include_str!("../js/live.js"),
        "sepulkit:manifest" => include_str!("../js/manifest.js"),
        "sepulkit:mcp" => include_str!("../js/mcp.js"),
        "sepulkit:parts" => include_str!("../js/parts.js"),
        "sepulkit:tests" => include_str!("../js/tests.js"),
        _ => return None,
    })
}
