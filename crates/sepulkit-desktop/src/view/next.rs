//! The window of another version takes the place of this one, see [`change`](crate::change).
//!
//! [`Changer::follow`] is what the old window does, and [`Changer::take_over`] the new one.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use gpui_kit::{AppContext as _, AsyncApp, Global, QuitMode, Task, Window, WindowBounds};
use sepulkit_link::pipe;
use sepulkit_supervisor::launch::{LAUNCHED, WINDOW_IS_THERE};
use tokio::{
    runtime::Handle,
    sync::{oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

use super::{
    IsTest,
    app::{Running, after_paint},
    hosts::{Changed, Hosts},
    save_settings, system, use_settings,
};
use crate::{
    change::{Door, Last, Legacy, Next, Trouble, Versioned, WITHOUT},
    host::News,
    program::tell_launcher,
    single::{self, Lock, Shown},
    store::{self, Loaded, Store},
};

/// The user isn't typing if no key and no move of the mouse has come for this long.
const QUIET: Duration = Duration::from_millis(700);

/// After this, the window changes all the same. Nothing gets lost.
const LONGEST_USE: Duration = Duration::from_secs(30);

/// How long the disk may take for the last drafts.
const LONGEST_SAVE: Duration = Duration::from_secs(10);

/// How long to wait until trying again what isn't the fault of the other version.
const PAUSE: Duration = Duration::from_secs(10);

/// If the next app closes by itself so often, it's its fault after all.
const MOST_CLOSED: usize = 3;

/// How long to try to get the folder back when the next app is gone. Windows can need a while until
/// it has cleaned up after a program.
const LONGEST_RETURN: Duration = Duration::from_secs(60);

/// How long the new window waits for the session on the screen before it says that it's ready.
const LONGEST_CHAT: Duration = Duration::from_secs(5);

/// The same if the user has gone to another one in the meantime.
const LONGEST_OTHER_CHAT: Duration = Duration::from_secs(1);

/// Windows may never ask for a picture, for example because the screen is off.
const LONGEST_PAINT: Duration = Duration::from_secs(5);

/// How long other parts of Windows may take for something that's not so important.
const LONGEST_FAVOUR: Duration = Duration::from_secs(1);

/// What an app needs to change to another version.
pub struct Changer {
    pub versioned: Versioned,
    /// Of the app's folder.
    pub lock: Arc<Lock>,
    /// The version whose window doesn't work.
    pub without: Option<String>,
}

/// What this app is among all versions of Sepulkit on this computer.
pub struct Here {
    pub versioned: Versioned,
    /// For whatever has to wait for something.
    pub runtime: Handle,
}

impl Global for Here {}

/// Waits for other starts of the app, as long as this one has the folder. It's cheap to clone.
#[derive(Clone)]
pub struct Starts {
    runtime: Handle,
    host: PathBuf,
    shown: Arc<Shown>,
    listening: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl Starts {
    pub fn new(runtime: Handle, host: &Path) -> Self {
        Self {
            runtime,
            host: host.to_owned(),
            shown: Arc::default(),
            listening: Arc::default(),
        }
    }

    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    fn listening(&self) -> MutexGuard<'_, Option<JoinHandle<()>>> {
        let listening = self.listening.lock();
        listening.unwrap_or_else(PoisonError::into_inner)
    }

    pub fn listen(&self) {
        let (host, shown) = (self.host.clone(), self.shown.clone());
        let listen = async move { single::listen(&host, &shown).await };
        *self.listening() = Some(self.runtime.spawn(listen));
    }

    /// Returns when the door is closed, so the next app can have one there.
    pub async fn stop(&self) {
        let Some(listening) = self.listening().take() else {
            return;
        };
        let close = async move {
            listening.abort();
            let _ = listening.await;
            pipe::settle().await;
        };
        let _ = self.runtime.spawn(close).await;
    }
}

/// How a try to change has ended.
enum End {
    /// The new window is there, so this app is over.
    Shown(Box<Next>),
    /// It didn't work, and then somebody else was faster to get the folder. So it's over, too.
    NoFolder,
    /// Something else was in the way.
    NotNow,
    /// The new app was closed before its window was there.
    Closed,
    /// The host is another version by now.
    TooLate,
    /// The new window doesn't work.
    Failed(String),
}

impl From<Trouble> for End {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Broken(problem) => Self::Failed(problem),
            Trouble::InTheWay(problem) => {
                tracing::warn!("the next window can't come: {problem}");
                Self::NotNow
            }
            Trouble::Closed => Self::Closed,
        }
    }
}

/// The old window.
impl Changer {
    /// Follows the host to its version. `others` ends with the window.
    pub async fn follow(
        mut self,
        running: Running,
        starts: Starts,
        others: Task<()>,
        cx: &mut AsyncApp,
    ) {
        let mut version = version_of_host(&running, cx);
        // Somebody may be working on this app and want to use it with the host that's there. But if
        // it once was the same version, it stays so.
        let mut belongs = self.versioned.is_installed();
        let mut closed = 0;
        loop {
            if version.has_changed().unwrap_or(true) {
                closed = 0;
            }
            let name = version.borrow_and_update().clone();
            belongs |= name == self.versioned.own.name;
            if !name.is_empty() && self.without.as_ref().is_some_and(|it| *it != name) {
                // The host has left that version. If it comes back to it, somebody wants that.
                self.without = None;
            }
            let is_wanted = belongs && !name.is_empty() && name != self.versioned.own.name;
            if is_wanted && self.without.is_none() {
                tracing::info!("the host is version {name} now");
                let is_wanted = || *version.borrow() == name;
                let change = self.change(&name, &running, is_wanted, &starts, cx);
                let mut end = change.await;
                if matches!(end, Some(End::Closed)) {
                    closed += 1;
                    end = Some(match closed < MOST_CLOSED {
                        true => End::NotNow,
                        false => End::Failed("It ends before its window is there.".into()),
                    });
                }
                match end {
                    Some(End::Shown(next)) => {
                        drop(others);
                        return self.leave(&name, next, running, &starts, cx).await;
                    }
                    Some(End::NoFolder) => return cx.update(|cx| cx.quit()),
                    Some(End::NotNow | End::Closed) => {
                        cx.background_executor().timer(PAUSE).await;
                        continue;
                    }
                    Some(End::TooLate) => continue,
                    Some(End::Failed(problem)) => {
                        tracing::error!("the window of version {name} doesn't work: {problem}");
                        let (versioned, name) = (self.versioned.clone(), name.clone());
                        self.without = Some(name.clone());
                        starts.runtime.spawn(async move {
                            versioned.report(&name, &problem).await;
                        });
                    }
                    // It has no window at all.
                    None => {}
                }
            }
            if version.changed().await.is_err() {
                return;
            }
        }
    }

    /// Returns `None` if there's no such app. `is_wanted` says whether the host still has this
    /// version.
    async fn change(
        &self,
        version: &str,
        running: &Running,
        is_wanted: impl Fn() -> bool,
        starts: &Starts,
        cx: &mut AsyncApp,
    ) -> Option<End> {
        let app = {
            let (versioned, version) = (self.versioned.clone(), version.to_owned());
            let find = async move { versioned.app_of(&version) };
            cx.background_spawn(find).await?
        };
        // It can take long, and until then, nobody needs the next app.
        while is_wanted() && is_busy(running, cx) {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
        }
        if !is_wanted() {
            return Some(End::TooLate);
        }
        let start = {
            let place = self.versioned.place.clone();
            starts.runtime.spawn(async move {
                let door = match Door::open(&place).await {
                    Ok(door) => door,
                    Err(error) => {
                        tracing::error!("no other app could come to this one: {error}");
                        return None;
                    }
                };
                Some(Next::start(&app, &place, door).await)
            })
        };
        let mut next = match start.await {
            Ok(Some(Ok(next))) => next,
            Ok(Some(Err(trouble))) => return Some(trouble.into()),
            Ok(None) | Err(_) => return Some(End::NotNow),
        };
        let is_free = wait_until_unused(running, &is_wanted, cx).await;
        let start = Instant::now();
        if !is_free || !let_go(&self.lock, running, starts, cx).await {
            let runtime = starts.runtime.clone();
            let _ = runtime.spawn(async move { next.kill().await }).await;
            return Some(match is_wanted() {
                true => End::NotNow,
                false => End::TooLate,
            });
        }
        let (next, shown) = hand_over(next, running, &starts.runtime, cx).await;
        tracing::info!(took = ?start.elapsed(), "the next window has got its turn");
        Some(match shown {
            Ok(()) => End::Shown(next.into()),
            Err(trouble) => match self.stay(running, starts, cx).await {
                true => trouble.into(),
                false => End::NoFolder,
            },
        })
    }

    /// Takes the folder back, because the next app is gone. Returns whether that works.
    async fn stay(&self, running: &Running, starts: &Starts, cx: &mut AsyncApp) -> bool {
        let start = Instant::now();
        loop {
            let lock = self.lock.clone();
            let taken = cx.background_spawn(async move { lock.take() }).await;
            let Err(error) = taken else { break };
            let host = starts.host.clone();
            let other = starts
                .runtime
                .spawn(async move { single::is_there(&host).await });
            // The user may just have started another one. That has everything that was saved.
            if other.await.unwrap_or(false) || start.elapsed() > LONGEST_RETURN {
                tracing::error!("this app can't go on: {error}");
                return false;
            }
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
        cx.update(|cx| {
            let store = cx.global::<Store>().clone();
            store.hold(false);
            save_settings(cx);
            running.frame.update(cx, |frame, cx| {
                frame.set_leaving(false, cx);
                frame.save_all(cx);
            });
            // The next app may have noted down a start that nobody else is to blame for.
            cx.background_spawn(async move { store.started_well() })
                .detach();
        });
        starts.listen();
        true
    }

    /// Goes without a word, but watches the next one for a while.
    async fn leave(
        &self,
        version: &str,
        next: Box<Next>,
        running: Running,
        starts: &Starts,
        cx: &mut AsyncApp,
    ) {
        cx.update(|cx| cx.set_quit_mode(QuitMode::Explicit));
        let window = running.window;
        // With this, the connection to the host ends, too.
        drop(running);
        if let Ok(Some(number)) = window.update(cx, |_, window, _| system::number(window)) {
            system::set_animated(number, false);
        }
        let _ = window.update(cx, |_, window, _| window.remove_window());
        tracing::info!("the window of version {version} is there");
        let works = starts.runtime.spawn(next.watch()).await;
        if let Ok(Err(problem)) = works {
            tracing::error!("the window of version {version} has failed: {problem}");
            self.come_back(version);
            let (versioned, version) = (self.versioned.clone(), version.to_owned());
            let report = async move { versioned.report(&version, &problem).await };
            let _ = starts.runtime.spawn(report).await;
        }
        cx.update(|cx| cx.quit());
    }

    /// Everything that the user has written since then is on the disk, so a new start shows it.
    fn come_back(&self, version: &str) {
        let start = std::env::current_exe().and_then(|own| {
            let mut app = Command::new(own);
            app.arg(WITHOUT).arg(version);
            app.env("SEPULKIT_FOLDER", &self.versioned.place.folder);
            app.env("SEPULKIT_PIPE", &self.versioned.place.pipe);
            app.env_remove(LAUNCHED).spawn()
        });
        if let Err(error) = start {
            tracing::error!("can't start this app again: {error}");
        }
    }
}

/// The version of the host, whenever it says another one. It's empty if nobody knows it.
fn version_of_host(running: &Running, cx: &mut AsyncApp) -> watch::Receiver<String> {
    fn name(hosts: &Hosts) -> &str {
        let about = hosts.here().about.as_ref();
        let running = about.and_then(|about| about.running.as_ref());
        running.map_or("", |running| &running.name)
    }
    let (sender, version) = watch::channel(String::new());
    cx.update(|cx| {
        sender.send_replace(name(running.hosts.read(cx)).to_owned());
        cx.subscribe(&running.hosts, move |hosts, changed: &Changed, cx| {
            if changed.news == News::About {
                let name = name(hosts.read(cx));
                sender.send_if_modified(|known| {
                    let is_new = known != name;
                    known.replace_range(.., name);
                    is_new
                });
            }
        })
        .detach();
    });
    version
}

fn is_busy(running: &Running, cx: &mut AsyncApp) -> bool {
    cx.update(|cx| running.frame.read(cx).is_busy(cx))
}

/// Waits until the user does nothing in the window that a change would disturb. After a while, it
/// changes all the same, but only if nothing gets lost and it's still wanted. Returns whether it
/// can.
async fn wait_until_unused(
    running: &Running,
    is_wanted: impl Fn() -> bool,
    cx: &mut AsyncApp,
) -> bool {
    let start = Instant::now();
    loop {
        if !is_wanted() {
            return false;
        }
        let used = running.window.update(cx, |_, window, cx| {
            let is_in_use = running
                .frame
                .update(cx, |frame, cx| frame.is_in_use(window, cx));
            let is_in_front = system::number(window).is_some_and(system::is_in_front);
            // In a test, the user is doing something else on this computer.
            let quiet = system::quiet_for();
            let is_typing = is_in_front && quiet.is_some_and(|quiet| quiet < QUIET);
            is_in_use || is_typing && !cx.global::<IsTest>().0
        });
        let is_busy = is_busy(running, cx);
        let is_late = start.elapsed() > LONGEST_USE;
        if is_late || !is_busy && !used.unwrap_or(false) {
            return !is_busy;
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
}

/// Saves everything and lets go of the folder. Returns whether that works.
async fn let_go(lock: &Arc<Lock>, running: &Running, starts: &Starts, cx: &mut AsyncApp) -> bool {
    let (written, folder) = cx.update(|cx| {
        running.frame.update(cx, |frame, cx| {
            frame.save_all(cx);
            frame.set_leaving(true, cx);
        });
        let store = cx.global::<Store>();
        let written = store.written();
        store.hold(true);
        (written, store.folder().to_owned())
    });
    let is_written = {
        let wait = async move {
            let written = timeout(LONGEST_SAVE, written).await;
            // This app works. The next one shouldn't take it for one that has crashed.
            store::forget_starts(&folder);
            written
        };
        let written = starts.runtime.spawn(wait).await;
        matches!(written, Ok(Ok(Ok(()))))
    };
    if is_written {
        starts.stop().await;
        match lock.let_go() {
            Ok(()) => return true,
            Err(error) => tracing::error!("can't let go of the app's folder: {error}"),
        }
        starts.listen();
    } else {
        tracing::warn!("the window can't change, because nothing can be saved");
    }
    cx.update(|cx| {
        cx.global::<Store>().hold(false);
        running.frame.update(cx, |frame, cx| {
            frame.set_leaving(false, cx);
            // What came in the meantime.
            frame.save_all(cx);
        });
    });
    false
}

/// Returns when the next window is in the place of this one, or why it isn't.
async fn hand_over(
    mut next: Next,
    running: &Running,
    runtime: &Handle,
    cx: &mut AsyncApp,
) -> (Next, Result<(), Trouble>) {
    let legacy = running.window.update(cx, |_, window, _| Legacy {
        window: system::number(window).unwrap_or_default() as u64,
        is_full_screen: window.is_fullscreen(),
    });
    let Ok(legacy) = legacy else {
        return (next, Err(Trouble::InTheWay("This window is gone.".into())));
    };
    let show = async move {
        let shown = next.show(&legacy).await;
        (next, shown)
    };
    let (mut next, shown) = wait_for(runtime, show).await;
    if shown.is_err() {
        return (next, shown);
    }
    let late = cx.update(|cx| running.frame.update(cx, |frame, cx| frame.hand_over(cx)));
    let folder = cx.update(|cx| cx.global::<Store>().folder().to_owned());
    let finish = async move {
        for saved in &late.drafts {
            // They aren't part of what's said.
            if let Err(error) = store::save_images(&folder, &saved.draft) {
                tracing::error!("can't save an image: {error}");
            }
        }
        if let Some(process) = next.process() {
            system::let_come_to_front(process);
        }
        let shown = next.finish(&late).await;
        (next, shown)
    };
    wait_for(runtime, finish).await
}

/// Does something that needs the other threads.
async fn wait_for<T: Send + 'static>(
    runtime: &Handle,
    work: impl Future<Output = T> + Send + 'static,
) -> T {
    match runtime.spawn(work).await {
        Ok(done) => done,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// The new window.
impl Changer {
    /// Takes the place of the last app, which listens at `door`. The error is for the last app.
    pub async fn take_over(
        &self,
        door: &Path,
        running: &Running,
        starts: &Starts,
        cx: &mut AsyncApp,
    ) -> Result<(), String> {
        let is_test = cx.update(|cx| cx.global::<IsTest>().0);
        let runtime = starts.runtime.clone();
        until_settled(running, LONGEST_CHAT, cx).await;

        let gone = |error: std::io::Error| format!("The last app is gone: {error}.");
        let door = door.to_owned();
        let visit = async move { Last::visit(&door).await };
        let (mut last, legacy) = wait_for(&runtime, visit).await.map_err(gone)?;
        let mut loaded = self.take_folder(cx).await?;
        starts.listen();
        let number = running.window.update(cx, |_, window, cx| {
            running
                .frame
                .update(cx, |frame, cx| frame.prepare(&loaded, window, cx));
            system::number(window).unwrap_or_default()
        });
        let number = number.map_err(|error| error.to_string())?;
        until_settled(running, LONGEST_OTHER_CHAT, cx).await;

        let old = legacy.window as isize;
        system::set_animated(number, false);
        // Windows shows a new window where the user is looking. If the old one is on another
        // virtual desktop, nobody should see this one before it's there, too.
        let desktop = favour(move || system::other_desktop(old), cx).await;
        let desktop = desktop.flatten();
        if desktop.is_some() {
            system::set_cloaked(number, true);
        }
        let is_shown = match legacy.is_full_screen {
            true => show_full_screen(number, old, loaded.state.window, running, cx),
            false => system::show_like(number, old),
        };
        if let Some(desktop) = desktop {
            // It takes a moment until all of Windows knows a new window.
            let follow = move || {
                (0..40).any(|_| {
                    std::thread::sleep(Duration::from_millis(20));
                    system::move_to_desktop(number, &desktop).is_ok()
                })
            };
            if favour(follow, cx).await != Some(true) {
                tracing::warn!("the window can't come to the virtual desktop of the last one");
            }
            system::set_cloaked(number, false);
        }
        if is_shown {
            until_painted(running, cx).await;
        }
        let painted = async move {
            let late = last.painted().await;
            (last, late)
        };
        let (mut last, late) = wait_for(&runtime, painted).await;
        let late = late.map_err(gone)?;
        cx.update(|cx| {
            // Some of them may not be on the screen again for a while.
            for saved in &late.drafts {
                cx.global::<Store>().save_draft(saved.clone());
            }
        });
        loaded.take(late);
        let restored = running.window.update(cx, |_, window, cx| {
            running
                .frame
                .update(cx, |frame, cx| frame.restore(loaded, window, cx));
        });
        restored.map_err(|error| error.to_string())?;
        if is_shown {
            until_painted(running, cx).await;
        }
        if system::is_in_front(old) && !is_test {
            system::activate(number);
        }
        let shown = async move {
            let shown = last.shown().await;
            (last, shown)
        };
        let (last, shown) = wait_for(&runtime, shown).await;
        shown.map_err(gone)?;
        system::set_animated(number, true);
        self.answer(last, &runtime, cx);
        Ok(())
    }

    /// Waits until the last app has let go of the folder, and reads what's in there.
    async fn take_folder(&self, cx: &mut AsyncApp) -> Result<Loaded, String> {
        let lock = self.lock.clone();
        let folder = cx.update(|cx| cx.global::<Store>().folder().to_owned());
        let load = async move {
            lock.take()?;
            Ok::<_, std::io::Error>(store::load(&folder))
        };
        let loaded = cx.background_spawn(load).await;
        let loaded = loaded.map_err(|error| format!("Can't get the app's folder: {error}."))?;
        cx.update(|cx| {
            cx.global::<Store>().hold(false);
            use_settings(loaded.settings.clone(), cx);
        });
        Ok(loaded)
    }

    /// Lets the last app know for a while that this thread is alive.
    fn answer(&self, last: Last, runtime: &Handle, cx: &mut AsyncApp) {
        let (sender, mut questions) = tokio::sync::mpsc::unbounded_channel::<oneshot::Sender<()>>();
        runtime.spawn(last.answer(move || {
            let (answer, answered) = oneshot::channel();
            let is_asked = sender.send(answer).is_ok();
            async move { is_asked && answered.await.is_ok() }
        }));
        cx.spawn(async move |_| {
            while let Some(question) = questions.recv().await {
                let _ = question.send(());
            }
        })
        .detach();
    }
}

/// Does something that needs another part of Windows. Returns `None` if that one takes too long.
async fn favour<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    cx: &mut AsyncApp,
) -> Option<T> {
    let timer = cx.background_executor().timer(LONGEST_FAVOUR);
    tokio::select! {
        done = cx.background_spawn(async move { work() }) => Some(done),
        () = timer => None,
    }
}

/// Shows a window for the first time, behind one that's in full screen. Only the app knows its
/// `place` without that. For Windows, a full screen is just a large window.
fn show_full_screen(
    number: isize,
    old: isize,
    place: Option<store::Place>,
    running: &Running,
    cx: &mut AsyncApp,
) -> bool {
    // The first time, it may come to a screen with another resolution, and changes its size.
    for _ in 0..2 {
        let area = running.window.update(cx, |_, window, _| {
            let WindowBounds::Windowed(now) = window.window_bounds() else {
                return None;
            };
            let place = place?;
            // GPUI measures without the borders of the window, and not in pixels.
            let edges = |x: f32, y: f32, width: f32, height: f32| {
                [x, y, x + width, y + height].map(|edge| (edge * window.scale_factor()).round())
            };
            let (origin, size) = (now.origin, now.size);
            let now = edges(
                origin.x.into(),
                origin.y.into(),
                size.width.into(),
                size.height.into(),
            );
            let wanted = edges(place.x, place.y, place.width, place.height);
            let real = system::usual_area(number);
            let area = |index: usize| real[index] + (wanted[index] - now[index]) as i32;
            Some([area(0), area(1), area(2), area(3)])
        });
        if let Ok(Some(area)) = area {
            system::set_usual_area(number, area);
        }
    }
    system::show_behind(number, old);
    let _ = running
        .window
        .update(cx, |_, window, _| window.toggle_fullscreen());
    true
}

/// Waits until the session on the screen is there.
async fn until_settled(running: &Running, patience: Duration, cx: &mut AsyncApp) {
    let start = Instant::now();
    while start.elapsed() < patience && !cx.update(|cx| running.frame.read(cx).is_settled(cx)) {
        cx.background_executor()
            .timer(Duration::from_millis(5))
            .await;
    }
}

/// Waits until everything that's new is on the window. Returns whether that's so.
async fn until_painted(running: &Running, cx: &mut AsyncApp) -> bool {
    let (sender, painted) = oneshot::channel();
    let asked = running.window.update(cx, |_, window, cx| {
        window.refresh();
        after_paint(window, move || sender.send(()).unwrap_or_default());
        running.frame.read(cx).paint_soon();
    });
    let timer = cx.background_executor().timer(LONGEST_PAINT);
    asked.is_ok()
        && tokio::select! {
            painted = painted => painted.is_ok(),
            () = timer => {
                tracing::warn!("Windows doesn't want to have a picture of the window");
                false
            }
        }
}

/// Says to whoever needs it that this window works: to a program that has started this one, and to
/// each host, because a new version has to prove itself.
pub async fn tell_that_it_works(version: Option<String>, running: &Running, cx: &mut AsyncApp) {
    if !until_seen(running, cx).await {
        return;
    }
    tell_launcher(WINDOW_IS_THERE);
    let Some(version) = version else { return };
    let (sender, mut connected) = watch::channel(0_u32);
    cx.update(|cx| {
        let is_connected = running.hosts.read(cx).here().is_connected();
        sender.send_modify(|count| *count += u32::from(is_connected));
        cx.subscribe(&running.hosts, move |hosts, changed: &Changed, cx| {
            if changed.news == News::Connection && hosts.read(cx).here().is_connected() {
                sender.send_modify(|count| *count += 1);
            }
        })
        .detach();
    });
    while connected.wait_for(|count| *count > 0).await.is_ok() {
        // Without a session on the screen, nobody knows whether it can show one.
        while !cx.update(|cx| running.frame.read(cx).is_settled(cx)) {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
        }
        if !until_seen(running, cx).await {
            return;
        }
        let link = cx.update(|cx| running.hosts.read(cx).here().link.clone());
        if let Err(problem) = link.window_works(&version).await {
            tracing::warn!("can't tell the host that the window works: {problem}");
        }
        if connected.changed().await.is_err() {
            return;
        }
    }
}

/// Waits until the user can see everything, or could if the window wasn't minimized. Returns false
/// if the window is gone.
async fn until_seen(running: &Running, cx: &mut AsyncApp) -> bool {
    loop {
        let number = running
            .window
            .update(cx, |_, window: &mut Window, _| system::number(window));
        let Ok(number) = number else { return false };
        if number.is_some_and(system::is_minimized) || until_painted(running, cx).await {
            return true;
        }
    }
}
