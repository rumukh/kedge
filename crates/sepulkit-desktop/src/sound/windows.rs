//! Plays with what Windows has for that. It's the same that its own player uses, so it goes on by itself when the
//! user changes the device.

use std::{sync::mpsc, thread, time::Duration};

use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Media::{
        Core::MediaSource,
        Devices::{AudioDeviceRole, MediaDevice},
        Playback::{
            MediaPlaybackItem, MediaPlaybackSession, MediaPlaybackState, MediaPlayer,
            MediaPlayerError, MediaPlayerFailedEventArgs,
        },
    },
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
    core::{Error, HRESULT, HSTRING, Ref, Result},
};

use super::{News, Playing, Sound, Tell, Trouble};

/// If a file doesn't say how long it is, Windows takes this or something larger for it.
const ENDLESS: Duration = Duration::from_secs(30 * 24 * 3_600);

/// It's quiet at once, but Windows needs a moment to let go of everything. If this thread is gone by then, some
/// versions never do.
const GOODBYE: Duration = Duration::from_millis(300);

pub fn play(sound: Sound, from: Duration, tell: Tell) -> Playing {
    // When the other end of this is gone, nobody wants to hear it any more.
    let (stop, is_over) = mpsc::channel::<()>();
    let heard = tell.clone();
    let work = move || {
        // Without one, it would take Windows up to three seconds to find that out.
        if !has_device() {
            return heard(News::Failed(Trouble::NoDevice));
        }
        let player = Player::new(&sound, from, &heard);
        drop(sound);
        match player {
            Ok(player) => {
                let _ = is_over.recv();
                drop(player);
                thread::sleep(GOODBYE);
            }
            Err(error) => heard(News::Failed(trouble(error.code(), error.message()))),
        }
    };
    let started = thread::Builder::new().name("sound".into()).spawn(work);
    if let Err(error) = started {
        tell(News::Failed(Trouble::Other(error.to_string())));
    }
    Playing::new(stop)
}

struct Player {
    player: MediaPlayer,
    source: MediaSource,
    stream: InMemoryRandomAccessStream,
}

impl Player {
    fn new(sound: &Sound, from: Duration, tell: &Tell) -> Result<Self> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(&sound.content)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        let source = MediaSource::CreateFromStream(&stream, &HSTRING::from(sound.kind.0))?;
        let this = Self {
            player: MediaPlayer::new()?,
            source,
            stream,
        };
        let player = &this.player;
        // Otherwise, the keys for music would work here, and Windows would show it above other windows.
        player.CommandManager()?.SetIsEnabled(false)?;

        let heard = tell.clone();
        let changed = move |session: Ref<MediaPlaybackSession>, _: Ref<_>| {
            let session = session.ok()?;
            match session.PlaybackState()? {
                MediaPlaybackState::Playing => {
                    // For Windows, this is a recording that begins at `from`.
                    let length = duration(session.NaturalDuration()?);
                    let length = Some(length).filter(|it| !it.is_zero() && *it < ENDLESS);
                    heard(News::Plays {
                        at: from + duration(session.Position()?),
                        length: length.map(|length| from + length),
                    });
                }
                MediaPlaybackState::Buffering => heard(News::Waits),
                _ => {}
            }
            Ok(())
        };
        let session = player.PlaybackSession()?;
        session.PlaybackStateChanged(&TypedEventHandler::new(changed))?;
        let heard = tell.clone();
        player.MediaEnded(&TypedEventHandler::new(
            move |_: Ref<MediaPlayer>, _: Ref<_>| {
                heard(News::Ended);
                Ok(())
            },
        ))?;
        let heard = tell.clone();
        let failed = move |_: Ref<MediaPlayer>, about: Ref<MediaPlayerFailedEventArgs>| {
            let about = about.ok()?;
            let trouble = match trouble(about.ExtendedErrorCode()?, String::new()) {
                Trouble::Other(_) if about.Error()? == MediaPlayerError::SourceNotSupported => {
                    Trouble::Unfit
                }
                Trouble::Other(words) => {
                    let more = about.ErrorMessage()?.to_string_lossy();
                    Trouble::Other(if more.is_empty() { words } else { more })
                }
                known => known,
            };
            heard(News::Failed(trouble));
            Ok(())
        };
        player.MediaFailed(&TypedEventHandler::new(failed))?;

        let item = MediaPlaybackItem::CreateWithStartTime(&this.source, TimeSpan::from(from))?;
        player.SetSource(&item)?;
        player.Play()?;
        Ok(this)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // Without a word about its source, it would keep that for a while.
        let _ = self.player.Pause();
        let _ = self.player.SetSource(None);
        let _ = self.player.Close();
        let _ = self.source.Close();
        let _ = self.stream.Close();
    }
}

fn has_device() -> bool {
    let device = MediaDevice::GetDefaultAudioRenderId(AudioDeviceRole::Default);
    device.is_ok_and(|device| !device.is_empty())
}

fn duration(time: TimeSpan) -> Duration {
    Duration::from(TimeSpan {
        Duration: time.Duration.max(0),
    })
}

/// What an error means for the user.
fn trouble(code: HRESULT, words: String) -> Trouble {
    match code.0.cast_unsigned() {
        // There's no device, somebody has just taken it away, or the service for sound doesn't run.
        0xc00d_36fa | 0xc00d_4e84 | 0xc00d_4e86 | 0xc00d_4e87 => Trouble::NoDevice,
        // The kind of file, or what's in it. The last two come from a Windows without any player.
        0xc00d_36c4 | 0xc00d_5212 | 0xc00d_36b4 | 0x8004_0154 | 0x8007_007e => Trouble::Unfit,
        _ if words.is_empty() => Trouble::Other(Error::from(code).message()),
        _ => Trouble::Other(words),
    }
}
