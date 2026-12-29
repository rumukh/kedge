//! QuickJS with limits of its own. They stop a bad extension gently and say what was wrong.
//! The host's limits are the ones that can't be escaped.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::promise::{MaybePromise, PromiseState};
use rquickjs::{
    CaughtError, Context, Ctx, Error, FromJs, Function, Module, Object, Persistent, Promise,
    Runtime, Value,
};
use serde_json::value::RawValue;
use spike_contain::thread_cpu_time;
use spike_protocol::{Failure, FailureKind, LoadMicros, Reply, ui};

const MEMORY: usize = 64 << 20;
/// Below what the thread has, so deep recursion is an error in the extension and not a crash.
const STACK: usize = 512 << 10;
/// Running the module and all its tests.
const LOAD_TIME: Duration = Duration::from_secs(1);
/// Handling one event and describing the panel again.
const EVENT_TIME: Duration = Duration::from_millis(250);
const LOG_LINES: usize = 50;
const LOG_LINE: usize = 1 << 10;

/// Counts only the time the engine is really running. A busy or sleeping computer doesn't make a
/// good extension look stuck.
#[derive(Default)]
struct Clock {
    stop_at: Cell<Duration>,
    stopped: Cell<bool>,
}

impl Clock {
    fn allow(&self, time: Duration) {
        self.stop_at.set(thread_cpu_time() + time);
        self.stopped.set(false);
    }

    fn is_over(&self) -> bool {
        let over = thread_cpu_time() > self.stop_at.get();
        self.stopped.set(self.stopped.get() || over);
        over
    }
}

type Log = Rc<RefCell<Vec<String>>>;

struct Engine {
    context: Context,
    clock: Rc<Clock>,
    log: Log,
}

/// What the script beside the extension offers. See `internal.js`.
#[derive(Clone)]
struct Hooks {
    start: Persistent<Function<'static>>,
    dispatch: Persistent<Function<'static>>,
    render: Persistent<Function<'static>>,
    save: Persistent<Function<'static>>,
    definition: Persistent<Value<'static>>,
}

pub struct Extension {
    // Declared first, because they have to go before the engine they belong to.
    hooks: Hooks,
    engine: Engine,
}

impl Extension {
    /// Runs the module and its tests in an engine that is then thrown away, so that they leave no
    /// trace in the one that goes live.
    pub fn test(source: &str) -> Result<(usize, LoadMicros, Vec<String>), Failure> {
        let mut micros = LoadMicros::default();
        let start = Instant::now();
        let trial = Engine::new()?;
        micros.engine = elapsed(start);

        trial.clock.allow(LOAD_TIME);
        let tests = trial.enter(|ctx, engine| {
            let start = Instant::now();
            let definition = engine.run_module(ctx, source)?;
            micros.module = elapsed(start);
            let start = Instant::now();
            let run_tests: Function = internal(ctx)?.get("runTests")?;
            let tests = engine.settle(ctx, run_tests.call((definition,))?)?;
            micros.tests = elapsed(start);
            usize::from_js(ctx, tests)
        });
        let log = trial.log.take();
        let tests = tests.map_err(|mut failure| {
            if failure.kind == FailureKind::Threw && failure.message.starts_with("Error: test ") {
                failure.kind = FailureKind::TestFailed;
            }
            failure
        })?;
        Ok((tests, micros, log))
    }

    pub fn load(source: &str) -> Result<Self, Failure> {
        let engine = Engine::new()?;
        engine.clock.allow(LOAD_TIME);
        let hooks = engine.enter(|ctx, engine| {
            let definition = engine.run_module(ctx, source)?;
            let internal = internal(ctx)?;
            let hook = |name: &str| {
                Ok::<_, Error>(Persistent::save(ctx, internal.get::<_, Function>(name)?))
            };
            Ok(Hooks {
                start: hook("start")?,
                dispatch: hook("dispatch")?,
                render: hook("render")?,
                save: hook("save")?,
                definition: Persistent::save(ctx, definition),
            })
        })?;
        engine.log.take();
        Ok(Self { hooks, engine })
    }

    pub fn start(&self, saved: Option<&RawValue>) -> Result<Reply, Failure> {
        let start = Instant::now();
        self.engine.clock.allow(EVENT_TIME);
        let hooks = self.hooks.clone();
        self.engine.enter(|ctx, _| {
            let definition = hooks.definition.restore(ctx)?;
            hooks
                .start
                .restore(ctx)?
                .call::<_, ()>((definition, saved.map(RawValue::get)))
        })?;
        self.show(start, None)
    }

    /// An error in a handler is only reported: the panel still shows what it showed before.
    pub fn event(&self, event: &ui::Event) -> Result<Reply, Failure> {
        let start = Instant::now();
        self.engine.clock.allow(EVENT_TIME);
        let json = serde_json::to_string(event).expect("an event is always valid JSON");
        let dispatch = self.hooks.dispatch.clone();
        let handled = self.engine.enter(|ctx, engine| {
            engine
                .settle(ctx, dispatch.restore(ctx)?.call((json,))?)
                .map(drop)
        });
        match handled {
            Ok(()) => self.show(start, None),
            Err(failure) if failure.kind == FailureKind::Threw => {
                self.show(start, Some(failure.message))
            }
            Err(failure) => Err(failure),
        }
    }

    /// Describes the panel, if anything changed.
    fn show(&self, start: Instant, threw: Option<String>) -> Result<Reply, Failure> {
        let hooks = self.hooks.clone();
        let (panel, saved) = self.engine.enter(|ctx, _| {
            let panel: Option<String> = hooks.render.restore(ctx)?.call(())?;
            let saved: Option<String> = match panel {
                Some(_) => Some(hooks.save.restore(ctx)?.call(())?),
                None => None,
            };
            Ok((panel, saved))
        })?;
        let raw = |json: Option<String>| {
            json.map(RawValue::from_string)
                .transpose()
                .map_err(|error| {
                    Failure::new(FailureKind::BadPanel, format!("not valid JSON: {error}"))
                })
        };
        Ok(Reply::Shown {
            panel: raw(panel)?,
            saved: raw(saved)?,
            threw,
            micros: elapsed(start),
            log: self.engine.log.take(),
        })
    }

    pub fn memory(&self) -> u64 {
        u64::try_from(self.engine.context.runtime().memory_usage().malloc_size).unwrap_or(0)
    }
}

impl Engine {
    fn new() -> Result<Self, Failure> {
        let no_memory = |error: Error| Failure::new(FailureKind::TooMuchMemory, error.to_string());
        let runtime = Runtime::new().map_err(no_memory)?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(STACK);
        let clock = Rc::new(Clock::default());
        let interrupt = Rc::clone(&clock);
        runtime.set_interrupt_handler(Some(Box::new(move || interrupt.is_over())));
        runtime.set_loader(BuiltIn, BuiltIn);
        let context = Context::full(&runtime).map_err(no_memory)?;
        let engine = Self {
            context,
            clock,
            log: Log::default(),
        };
        engine.clock.allow(LOAD_TIME);
        let log = Rc::clone(&engine.log);
        engine.enter(|ctx, _| {
            let write = Function::new(ctx.clone(), move |line: String| {
                let mut log = log.borrow_mut();
                if log.len() < LOG_LINES {
                    log.push(line.chars().take(LOG_LINE).collect());
                }
            })?;
            internal(ctx)?
                .get::<_, Function>("installConsole")?
                .call::<_, ()>((write,))
        })?;
        Ok(engine)
    }

    /// Runs something in the engine and turns whatever goes wrong into a reason the author can use.
    fn enter<T>(
        &self,
        act: impl for<'js> FnOnce(&Ctx<'js>, &Self) -> rquickjs::Result<T>,
    ) -> Result<T, Failure> {
        self.context.with(|ctx| {
            act(&ctx, self).map_err(|error| {
                let mut out_of_memory = matches!(error, Error::Allocation);
                let message = match CaughtError::from_error(&ctx, error) {
                    CaughtError::Exception(exception) => {
                        let object = exception.as_object();
                        let name: String = object.get("name").unwrap_or_else(|_| "Error".into());
                        let message = exception.message().unwrap_or_default();
                        let stack = exception.stack().unwrap_or_default();
                        format!("{name}: {message}\n{stack}").trim_end().to_owned()
                    }
                    // There wasn't even enough left for the error itself.
                    CaughtError::Value(value) if value.is_null() => {
                        out_of_memory = true;
                        "out of memory".into()
                    }
                    other => other.to_string(),
                };
                let kind = if self.clock.stopped.get() {
                    FailureKind::TooSlow
                } else if out_of_memory || message.starts_with("InternalError: out of memory") {
                    FailureKind::TooMuchMemory
                } else {
                    FailureKind::Threw
                };
                Failure::new(kind, message)
            })
        })
    }

    /// Runs the extension's module and returns what it exports by default.
    fn run_module<'js>(&self, ctx: &Ctx<'js>, source: &str) -> rquickjs::Result<Value<'js>> {
        let (module, done) = Module::declare(ctx.clone(), "extension", source)?.eval()?;
        self.settle(ctx, done.into_inner().into_value())?;
        module.get("default")
    }

    /// Lets everything run that was waiting its turn. A promise that is still open after that stays
    /// open until some later event settles it.
    fn settle<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Value<'js>> {
        while let Err(error) = ctx.drain_jobs() {
            let error = error.into_value(ctx)?;
            if self.clock.stopped.get() {
                return Err(ctx.throw(error));
            }
        }
        let promise = MaybePromise::from_value(value);
        match promise.state() {
            PromiseState::Pending => Ok(Value::new_undefined(ctx.clone())),
            _ => promise
                .result()
                .unwrap_or_else(|| Ok(Value::new_undefined(ctx.clone()))),
        }
    }
}

fn internal<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    let import: Promise = Module::import(ctx, INTERNAL)?;
    import.finish()
}

fn elapsed(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}

const INTERNAL: &str = "sepulkit:internal";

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
        match name {
            "sepulkit" => Ok(name.into()),
            // The host itself has no name. An extension may not have either, but it gains nothing.
            INTERNAL if matches!(base, "" | "." | "sepulkit") => Ok(name.into()),
            _ => Err(Error::new_resolving_message(
                base,
                name,
                "extensions can only import sepulkit",
            )),
        }
    }
}

impl Loader for BuiltIn {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        let source = match name {
            "sepulkit" => include_str!("../js/sepulkit.js"),
            _ => include_str!("../js/internal.js"),
        };
        Module::declare(ctx.clone(), name, source)
    }
}
