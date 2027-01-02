# Sepulkit on a phone

The app for Android shows what your agents do on your computers, and lets you answer, write and stop
from anywhere. No agent runs on the phone itself. It talks to your computers directly, without a
server of anybody else in between.

## Get it

1. On the phone, open [the app](https://github.com/rumukh/sepulkit/releases/latest/download/sepulkit-android.apk).
   Android asks whether your browser may install apps. You can forbid it again afterwards.
2. **On the computer,** run `sepulkit pair`, or press Ctrl+Shift+D in the desktop app. It shows a QR
   code, and the same as text: an address and a code. They count for ten minutes.
3. **In the app,** choose "Pair with a computer", and scan the QR code or type the text. What the camera
   sees stays on the phone.

It needs Android 10 or later. At home, the phone finds your computers by itself. With
[Tailscale](https://tailscale.com) on both, it also does that from everywhere else. What a computer
needs for that is in [Sepulkit on a server](server.md).

## Use it

- **What needs you comes first,** in the list and in the notifications. A tap leads straight to the
  question, or to the list if there are several. "Allow" only works once you've seen all of it.
- **The field above the list** finds sessions by their titles and by what was said in them, on all computers that
  are there. A tap on what was said leads to that place. If a sub-agent has said it, you see its conversation,
  and the button below that leads back to yours.
- **"Allow all in this session"** is below the other two answers, for whoever is tired of saying yes. Then
  nothing in this session asks you any more, not even before something that can't be undone. As long as
  that's so, "Allow all" is above the prompt, and a tap on it leads back. In a session that an automation has
  made, it's for all of its runs, now and later, and so is the way back. The button says that. The switch for
  all sessions is in the settings on the computer. The app only says that it's on. It needs Sepulkit 0.6.5 or
  later there.
- **Hold a session** to rename it, to mark it as new, to put it away or to delete it. "Select" is for several
  of them at once. The archive is at the end of the list, and a search also finds what's in there.
- **What an agent has started is below its session.** The number beside that shows them, and a dot there says
  that something in there is new. One that needs you is also at the top. If you put away or delete a session,
  the app asks whether everything below it should go, too.
- **The runs of an automation share a row** once they're over, so they don't fill the list. It says how many are
  new, and what has come of the one that a tap leads to: the last one that has failed, or else the last one
  that's new. The number beside it shows each run. Hold the row to mark all of them as read, or to put them
  away.
- **What an agent has changed** is in the last line of its turn. A tap shows the list, and there, you can take
  back a single change or all of a file, and put it back again.
- **Without a connection,** you can still read the last ten conversations that you've opened, write, add
  pictures and files, and start sessions. What you've sent goes out as soon as a computer is there again, and
  only once.
- **While an automation is at work** in a session, what you send waits until that's done. "Stop the
  automation and send" doesn't.
- **After a restart of a PC,** the phone only reaches it once Sepulkit is open there. With "Start with
  Windows" in its settings, signing in is enough.
- **Share a link, a text, a screenshot or a recording** from another app with Sepulkit, and choose the session
  it's for. It's in what you're writing there then, and nothing is sent before you do that.
- **A server or a long job** that an agent has started goes on in the background. It's above the prompt, with
  what it prints and a button that stops it.
- **Copy** code with the button above it, and all of an answer with the one below it. By selecting, you only
  get what's on the screen.
- **If somebody deletes a session** while you write in it, your text is still there. It's in the list as not
  sent, and can go to another session.
- **Panels of extensions** are behind the puzzle piece of a conversation, and so are their commands, such
  as `/todo.add Buy milk`. Hold a cell of a board for what a right click does on a computer. If a panel
  wants keys, it has a button for the keyboard.
- **A model of another company** says whose it is. Before you take it, you see what its tokens cost, and that
  the conversation goes there. Keys for such companies are only entered on a computer.
- **How you hear from your agents** is your choice, in the settings: at once, within a quarter of an
  hour, or not at all while the app is closed. "At once" needs a small notification that's always there,
  because Android ends such an app otherwise. No push service of anybody is involved. Some phones, such
  as those from vivo, stop all apps while they're locked, until you allow this one to use the battery in
  the background. The app says what to choose there, and tells you if it was stopped.
- **A notification stays** until you've seen in the app what it's about, or until you swipe it away. While
  you're in a panel or in the settings, you hear from your agents, too.
- **Your fingerprint** or your PIN is needed before a computer does something, unless the phone was
  unlocked in the last five minutes. That's in the settings, too.
- **A later version:** the settings can look for one, and only do that when you want it. If a computer
  has a later version than the app, the list says so. If an older app gets a 403 from GitHub, open
  [the latest APK](https://github.com/rumukh/sepulkit/releases/latest/download/sepulkit-android.apk)
  on the phone and let Android update the app. Don't uninstall it first.
- **A lost phone** is locked out with `sepulkit devices revoke NAME` on the computer. As soon as the phone
  notices that, it forgets everything that it knows from that computer. It also does that if it can't reach
  a computer for two weeks. If it wasn't locked, read [A lost device](server.md#a-lost-device).

The rest of this page is for whoever works on the app.

## Two halves

```text
  Kotlin (android/)                              Rust (crates/sepulkit-mobile)
  screens, typing, notifications   ── Order ──>  one task that owns everything
  draws what it was told           <── Show ───  there is to know
```

Neither half waits for the other one. What they say to each other is JSON, see `message.rs` and
`Messages.kt`. Both test the same examples, so neither can change alone. After a change, run
`SEPULKIT_WRITE_EXAMPLES=1 cargo test -p sepulkit-mobile` and then change `Messages.kt`.

What the app does while nobody looks at it is in `phone/ears.rs`, `bell.rs` and `Background.kt`. The
service, the alarm and the notifications of Android only do what those say.

What extensions draw is in `parts.rs` and `panel.rs`, and in `Parts.kt`, `Board.kt` and `PanelScreen.kt`.
An extension only says what everything is, so it's up to these how that looks on a phone.

Most of what decides something comes from the desktop app: the connections, the list of sessions, the
rows of a conversation, when the buttons of a question count, how prompts get to a host, and what
happens to a text that an extension doesn't like. For that, the crates that draw with GPUI have a
feature `view`, and the app uses them without it.

## Build it

You need Android's SDK (`ANDROID_HOME`), its NDK 29.0.14206865, a JDK 21 (`JAVA_HOME`), and
`rustup target add aarch64-linux-android x86_64-linux-android`. Gradle calls Cargo by itself:

```sh
cd android
./gradlew :app:assembleRelease                # for phones
./gradlew -Pabis=x86_64 :app:assembleDebug    # for the emulator on a PC
```

Without `PHONE_KEY`, it's signed with a key that's only good for tests. For a release, `sign.sh` replaces
that signature with the real one. The key for it is made once, by `release-key.ps1`, and only the jobs
of a tag can use it.

On Windows, the build folders have to be on the same drive as the code. To have them elsewhere, make
`android/build` and `android/app/build` junctions before the first build.

## Test it

- `cargo test -p sepulkit-tests --test all phone::` uses the half in Rust with a real host and a network
  that breaks. The test plays the part of Kotlin.
- `./gradlew -Pabis=x86_64 :app:testDebugUnitTest` draws every screen, light, dark and with large text.
  With `SEPULKIT_PICTURES=<folder>`, you can look at them. The conversations and panels in there come from
  `cargo run -p sepulkit-mobile --example phone-scenes -- android/app/src/test/resources/scenes`.
- `SEPULKIT_PHONE=emulator-5554 cargo test -p sepulkit-tests --test all -- --ignored --no-capture --test-threads=1 android::`
  uses the whole app on an emulator where it's installed: it looks for words on the screen and taps on
  them. It also lets Android end the app, sends the phone to sleep and waits for notifications. If one of
  these tests fails or hangs, it says what it has done, and what the phone shows.
- In CI, `android.yml` builds and checks the app whenever something has changed that it's made of. If that
  was the app itself, `phone.yml` also uses it on Android 10 and 16.
- **The scanner** also works without a phone. The emulator has a camera in a made-up room, and a picture
  can hang on its wall. Start it with `-camera-back virtualscene`, then hang up a QR code with
  `adb emu virtualscene-image wall code.png`, and walk there with `adb emu automation play` and the file
  `resources/macros/Walk_to_image_room` of the emulator.
- `./gradlew :app:lintRelease :app:licensee` looks for mistakes, and for licences that aren't allowed.
- With `-PappReleases=http://10.0.2.2:8000`, a debug build on the emulator takes a server on your
  computer for GitHub. Build two apps with different `-PappVersion=` values and install the older one.
  For a later version `0.8.0`, serve `latest/download/latest.json` with `{"number":"0.8.0"}`. Put
  `sepulkit-android.apk` and the output of `sha256sum sepulkit-android.apk` as `SHA256SUMS` in
  `download/v0.8.0/`. The app asks for the size with `HEAD` and only downloads the APK on "Update".
