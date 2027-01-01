//! Makes the recordings of conversations heard. Nobody can follow two of them at the same time, so there's one of these
//! for the whole app. As long as nobody has started one, it's empty.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui_kit::{
    App, AppContext as _, AsyncApp, Entity, EntityId, Global, Subscription, Task, WeakEntity,
};
use sepulkit_link::files::name_of_recording;
use sepulkit_transcript::{
    recording::{Heard, Recording, Source, State},
    safe,
    view::Transcript,
};
use tokio::sync::mpsc;

use super::{IsTest, files};
use crate::{
    image_file,
    sound::{self, News, Playing, Sound, Tell, Trouble},
    store::Store,
};

/// After this, the user should know why there's nothing to hear yet.
const SLOW: Duration = Duration::from_millis(400);

/// Whoever goes through a recording with a key only wants to hear it where they stop.
const SETTLE: Duration = Duration::from_millis(80);

/// Right before the end, there'd be nothing to hear.
const LEAST: Duration = Duration::from_millis(100);

/// Whoever wants to go on usually does it soon. After that, it's loaded again.
const KEEP: Duration = Duration::from_secs(60);

const NO_DEVICE: &str =
    "There's nothing to hear it with. Connect headphones or speakers, and try it again.";

#[derive(Default)]
struct Ears(Option<Current>);

impl Global for Ears {}

/// The recording that the user has started last.
struct Current {
    /// The conversation that it's in.
    transcript: WeakEntity<Transcript>,
    name: String,
    /// What that knows about it.
    heard: Heard,
    /// As soon as it's loaded.
    sound: Option<Sound>,
    /// As long as this is there, it can be heard.
    playing: Option<Playing>,
    /// What comes next by itself.
    work: Task<()>,
    _slow: Task<()>,
    _gone: Subscription,
}

/// Plays a recording of this conversation from here on, and nothing else any more. `load` gets all of it.
pub fn play(
    transcript: &Entity<Transcript>,
    recording: &Recording,
    from: Duration,
    load: impl Future<Output = Result<Vec<u8>, String>> + Send + 'static,
    cx: &mut App,
) {
    let is_it = |current: &Current| {
        current.transcript.entity_id() == transcript.entity_id()
            && current.heard.source == recording.source
    };
    only_in(Some(transcript.entity_id()), cx);
    let before = cx.default_global::<Ears>().0.take().filter(is_it);
    let was_on = before.as_ref().is_some_and(|it| it.heard.is_on());
    // An agent may have just changed it, and whoever hears it from its start wants to hear that.
    let can_be_new = matches!(recording.source, Source::File(_)) && from.is_zero() && !was_on;
    let before = before.filter(|_| !can_be_new);
    let (sound, length) = before.map_or((None, None), |it| (it.sound, it.heard.length));
    let length = length.or(recording.length);
    let last = length.map(|length| length.saturating_sub(LEAST));
    let at = from.min(last.unwrap_or(from));
    let heard = Heard {
        source: recording.source.clone(),
        state: State::Coming { at, is_slow: false },
        length,
    };
    let loaded = sound.clone();
    let kind = matches!(recording.source, Source::Kept(_)).then(|| recording.kind.clone());
    let counted = recording.length;
    let work = cx.spawn(async move |cx| {
        if let Some(sound) = loaded {
            if was_on {
                cx.background_executor().timer(SETTLE).await;
            }
            return follow(sound, at, counted, cx).await;
        }
        let load = cx.background_spawn(async move {
            let content = load.await?;
            let sound = Sound::new(content, kind.as_deref());
            sound.ok_or_else(|| "This isn't a recording.".to_owned())
        });
        match load.await {
            Ok(sound) => follow(sound, at, counted, cx).await,
            Err(words) => cx.update(|cx| complain(words, cx)),
        }
    });
    // It may come from far away. And for the first one of a day, Windows itself can take a second or two.
    let slow = cx.spawn(async move |cx| {
        cx.background_executor().timer(SLOW).await;
        cx.update(|cx| {
            let state = current(cx).map(|current| &current.heard.state);
            if let Some(&State::Coming { at, .. }) = state {
                say(State::Coming { at, is_slow: true }, cx);
            }
        });
    });
    let gone = cx.observe_release(transcript, |_, cx| cx.default_global::<Ears>().0 = None);
    cx.default_global::<Ears>().0 = Some(Current {
        transcript: transcript.downgrade(),
        name: recording.name.clone(),
        heard,
        sound,
        playing: None,
        work,
        _slow: slow,
        _gone: gone,
    });
    tell(cx);
}

/// Makes it heard, until it's over. After that, it's still there for a moment. `counted` is how long it is if the
/// host knows that. It has looked at all of it, and Windows only guesses the length of some files.
async fn follow(sound: Sound, from: Duration, counted: Option<Duration>, cx: &mut AsyncApp) {
    let (sender, mut news) = mpsc::unbounded_channel();
    let hear: Tell = Arc::new(move |it| _ = sender.send(it));
    cx.update(|cx| {
        let length = current(cx).and_then(|it| it.heard.length);
        let playing = start(sound.clone(), from, length, hear, cx);
        if let Some(current) = current(cx) {
            (current.sound, current.playing) = (Some(sound.clone()), Some(playing));
        }
    });
    while let Some(it) = news.recv().await {
        let now = cx.background_executor().now();
        match it {
            News::Plays { at, length } => cx.update(|cx| {
                if let Some(current) = current(cx) {
                    current.heard.length = counted.or(length).or(current.heard.length);
                }
                say(State::Plays { at, since: now }, cx);
            }),
            News::Waits => cx.update(|cx| {
                let at = current(cx).map_or(from, |current| current.heard.at(now));
                say(State::Coming { at, is_slow: false }, cx);
            }),
            News::Ended => {
                cx.update(|cx| rest(None, cx));
                break;
            }
            News::Failed(Trouble::Unfit) => {
                give_away(&sound, cx).await;
                break;
            }
            News::Failed(Trouble::NoDevice) => {
                cx.update(|cx| complain(NO_DEVICE.to_owned(), cx));
                break;
            }
            News::Failed(Trouble::Other(words)) => {
                let words = format!("This computer can't play it: {words}");
                cx.update(|cx| complain(words, cx));
                break;
            }
        }
    }
    forget(cx).await;
}

async fn forget(cx: &mut AsyncApp) {
    cx.background_executor().timer(KEEP).await;
    cx.update(|cx| {
        if let Some(current) = current(cx) {
            current.sound = None;
        }
    });
}

/// Nothing here can play it, so the user's own player gets a copy.
async fn give_away(sound: &Sound, cx: &mut AsyncApp) {
    let known = cx.update(|cx| {
        let folder = cx.try_global::<Store>()?.folder().to_owned();
        let name = name_of_recording(&current(cx)?.name, sound.ending());
        Some((folder, name))
    });
    let Some((folder, name)) = known else {
        return cx.update(|cx| rest(None, cx));
    };
    let content = sound.content.clone();
    let copy = cx.background_spawn(async move { image_file::lend(&content, &name, &folder) });
    let copy = copy.await;
    cx.update(|cx| match copy {
        Ok(path) => {
            files::open_file(&path, cx);
            let words = "It's open in your own player.".to_owned();
            let is_problem = false;
            rest(Some(State::Said { words, is_problem }), cx);
        }
        Err(error) => complain(
            format!("Sepulkit can't make a copy for your own player: {error}"),
            cx,
        ),
    });
}

/// It's quiet from now on, and goes on there the next time.
pub fn pause(cx: &mut App) {
    let now = cx.background_executor().now();
    let Some(at) = current(cx)
        .filter(|current| current.heard.is_on())
        .map(|current| current.heard.at(now))
    else {
        return;
    };
    rest((!at.is_zero()).then_some(State::Paused(at)), cx);
    let work = cx.spawn(async move |cx| forget(cx).await);
    if let Some(current) = current(cx) {
        current.work = work;
    }
}

/// The user is with this conversation now. Nobody could stop what comes from another one, so that waits.
pub fn only_in(transcript: Option<EntityId>, cx: &mut App) {
    let current = current(cx).map(|current| current.transcript.entity_id());
    if current.is_some() && current != transcript {
        pause(cx);
    }
}

/// Whether the user listens to something, or is about to.
pub fn is_on(cx: &App) -> bool {
    let ears = cx.try_global::<Ears>();
    let current = ears.and_then(|ears| ears.0.as_ref());
    current.is_some_and(|current| current.heard.is_on())
}

fn current(cx: &mut App) -> Option<&mut Current> {
    cx.default_global::<Ears>().0.as_mut()
}

fn say(state: State, cx: &mut App) {
    if let Some(current) = current(cx) {
        current.heard.state = state;
        tell(cx);
    }
}

fn complain(words: String, cx: &mut App) {
    // Some of them come from other programs and computers.
    let (words, is_problem) = (safe::message(&words).into_owned(), true);
    rest(Some(State::Said { words, is_problem }), cx);
}

/// There's nothing to hear any more. `state` is what's left to say about it.
fn rest(state: Option<State>, cx: &mut App) {
    let Some(current) = current(cx) else { return };
    current.playing = None;
    match state {
        Some(state) => say(state, cx),
        None => {
            current.heard.state = State::Paused(Duration::ZERO);
            let transcript = current.transcript.clone();
            let _ = transcript.update(cx, |transcript, cx| transcript.set_heard(None, cx));
        }
    }
}

/// Shows in the conversation how it goes.
fn tell(cx: &mut App) {
    if let Some(current) = current(cx) {
        let (transcript, heard) = (current.transcript.clone(), current.heard.clone());
        let _ = transcript.update(cx, |transcript, cx| transcript.set_heard(Some(heard), cx));
    }
}

/// What happens in [tests](IsTest). Nobody hears anything there, but the time passes as if somebody did.
#[derive(Clone, Default)]
pub struct Nowhere {
    /// Why nobody would.
    pub trouble: Option<Trouble>,
    /// How long the system takes it for.
    pub length: Option<Duration>,
    /// What was played: how many bytes it has, and where it began.
    pub played: Arc<Mutex<Vec<(usize, Duration)>>>,
}

impl Global for Nowhere {}

fn start(sound: Sound, from: Duration, length: Option<Duration>, tell: Tell, cx: &App) -> Playing {
    if !cx.global::<IsTest>().0 {
        return sound::play(sound, from, tell);
    }
    let nowhere: Nowhere = cx.try_global().cloned().unwrap_or_default();
    if let Ok(mut played) = nowhere.played.lock() {
        played.push((sound.content.len(), from));
    }
    let length = length.unwrap_or(Duration::from_secs(5));
    let end = cx.background_executor().timer(length.saturating_sub(from));
    let length = nowhere.length.unwrap_or(length);
    Playing::new(cx.background_spawn(async move {
        if let Some(trouble) = nowhere.trouble {
            return tell(News::Failed(trouble));
        }
        let length = Some(length);
        tell(News::Plays { at: from, length });
        end.await;
        tell(News::Ended);
    }))
}

#[cfg(test)]
mod tests {
    use std::{
        rc::Rc,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use gpui_kit::TestAppContext;
    use sepulkit_transcript::{contents::Read, document::Document};
    use tokio::sync::oneshot;

    use super::*;
    use crate::{
        settings::Settings,
        view::{self, look::Fonts},
    };

    const LENGTH: Duration = Duration::from_secs(60);

    fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// Somebody who hears a recording that comes at once.
    struct Listener<'a> {
        cx: &'a mut TestAppContext,
        transcript: Option<Entity<Transcript>>,
        recording: Recording,
        /// How often it was loaded.
        loads: Arc<AtomicUsize>,
        nowhere: Nowhere,
    }

    impl<'a> Listener<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            let nowhere = Nowhere::default();
            let transcript = cx.update(|cx| {
                view::init(Settings::default(), Fonts::find(), true, cx);
                cx.set_global(nowhere.clone());
                cx.new(|cx| Transcript::new(Document::default(), Rc::new(|_, _| {}), cx))
            });
            let recording = Recording {
                source: Source::File("end.wav".into()),
                name: "end.wav".into(),
                kind: "audio/wav".into(),
                length: Some(LENGTH),
            };
            Self {
                cx,
                transcript: Some(transcript),
                recording,
                loads: Arc::default(),
                nowhere,
            }
        }

        fn play_when(
            &mut self,
            from: Duration,
            load: impl Future<Output = Result<Vec<u8>, String>> + Send + 'static,
        ) {
            let (transcript, recording) = (self.transcript.clone().unwrap(), &self.recording);
            let play = |cx: &mut App| play(&transcript, recording, from, load, cx);
            self.cx.update(play);
        }

        fn play(&mut self, from: Duration) {
            let loads = self.loads.clone();
            self.play_when(from, async move {
                loads.fetch_add(1, Ordering::Relaxed);
                Ok(b"RIFF\0\0\0\0WAVE".to_vec())
            });
        }

        fn wait(&mut self, time: Duration) {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(time);
            self.cx.run_until_parked();
        }

        fn state(&mut self) -> State {
            let state = |cx: &mut App| current(cx).map(|it| it.heard.state.clone());
            self.cx.update(state).unwrap()
        }

        /// Where somebody would have heard it from.
        fn played(&self) -> Vec<Duration> {
            let played = self.nowhere.played.lock().unwrap();
            played.iter().map(|(_, from)| *from).collect()
        }

        fn loads(&self) -> usize {
            self.loads.load(Ordering::Relaxed)
        }
    }

    #[gpui_kit::test]
    fn what_takes_long_says_so_and_can_be_called_off(cx: &mut TestAppContext) {
        let mut user = Listener::new(cx);
        let (sender, content) = oneshot::channel();
        let load = async move { content.await.map_err(|_| "Lost".to_owned()) };
        user.play_when(Duration::ZERO, load);
        let coming = |is_slow| State::Coming {
            at: Duration::ZERO,
            is_slow,
        };
        user.wait(SLOW / 2);
        assert_eq!(user.state(), coming(false));
        user.wait(SLOW);
        assert_eq!(user.state(), coming(true));
        user.cx.update(pause);
        // It would have been there now, but nobody wants it any more.
        let _ = sender.send(b"RIFF\0\0\0\0WAVE".to_vec());
        user.wait(seconds(1));
        assert!(user.played().is_empty() && !user.cx.update(|cx| is_on(cx)));
    }

    #[gpui_kit::test]
    fn whoever_goes_through_it_hears_where_they_stop(cx: &mut TestAppContext) {
        let mut user = Listener::new(cx);
        user.play(Duration::ZERO);
        user.wait(seconds(1));
        for at in 1..=10 {
            user.play(seconds(at * 5));
            user.wait(SETTLE / 4);
        }
        user.wait(SETTLE);
        assert_eq!(user.played(), [Duration::ZERO, seconds(50)]);
        // There's always something to hear.
        user.play(LENGTH);
        user.wait(SETTLE);
        assert_eq!(user.played()[2], LENGTH - LEAST);
        assert_eq!(user.loads(), 1);
        user.wait(seconds(1));
        assert!(!user.cx.update(|cx| is_on(cx)));
    }

    #[gpui_kit::test]
    fn nothing_stays_in_memory_for_long(cx: &mut TestAppContext) {
        let mut user = Listener::new(cx);
        user.play(Duration::ZERO);
        user.wait(seconds(20));
        user.cx.update(pause);
        let State::Paused(at) = user.state() else {
            panic!("{:?}", user.state());
        };
        assert_eq!(at, seconds(20));
        let has_content = |user: &mut Listener| {
            let sound = |cx: &mut App| current(cx).is_some_and(|it| it.sound.is_some());
            user.cx.update(sound)
        };
        user.wait(KEEP / 2);
        assert!(has_content(&mut user));
        user.wait(KEEP);
        assert!(!has_content(&mut user));
        user.play(at);
        user.wait(seconds(1));
        assert_eq!((user.played(), user.loads()), (vec![Duration::ZERO, at], 2));
        // The same goes for one that has come to its end.
        user.wait(LENGTH);
        assert!(!user.cx.update(|cx| is_on(cx)));
        user.wait(KEEP);
        assert!(!has_content(&mut user));
    }

    /// The agent works on it, and the user hears how it is now.
    #[gpui_kit::test]
    fn a_file_can_be_another_one_the_next_time(cx: &mut TestAppContext) {
        let mut user = Listener::new(cx);
        let kept = Source::Kept(Read::whole("x-sepulkit-content:/blob/ab", None));
        for (source, loads) in [(Source::File("end.wav".into()), 2), (kept, 3)] {
            user.recording.source = source;
            for _ in 0..2 {
                user.play(Duration::ZERO);
                user.wait(LENGTH);
            }
            assert_eq!(user.loads(), loads);
        }
    }

    /// Windows takes some MP3s for a lot shorter than they are.
    #[gpui_kit::test]
    fn the_host_knows_best_how_long_it_is(cx: &mut TestAppContext) {
        let mut user = Listener::new(cx);
        let guess = Nowhere {
            length: Some(seconds(20)),
            ..user.nowhere.clone()
        };
        user.cx.update(|cx| cx.set_global(guess));
        for (counted, expected) in [(Some(LENGTH), LENGTH), (None, seconds(20))] {
            user.recording.source = Source::File(format!("{counted:?}.mp3"));
            user.recording.length = counted;
            user.play(Duration::ZERO);
            user.wait(seconds(1));
            let length = |cx: &mut App| current(cx).and_then(|it| it.heard.length);
            assert_eq!(user.cx.update(length), Some(expected));
        }
    }

    /// For example because the session was deleted. Nobody could stop it then.
    #[gpui_kit::test]
    fn it_ends_with_its_conversation(cx: &mut TestAppContext) {
        let mut user = Listener::new(cx);
        user.play(Duration::ZERO);
        user.wait(seconds(1));
        assert!(user.cx.update(|cx| is_on(cx)));
        let transcript = user.transcript.take();
        // GPUI lets go of it at the end of this.
        user.cx.update(|_| drop(transcript));
        assert!(user.cx.update(|cx| current(cx).is_none()));
    }
}
