# The app for Android

It shows what the agents do on somebody's computers, and lets them answer, write and stop from their
phone. No agent runs on the phone itself. It connects like any other [paired device](server.md).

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

Most of what decides something comes from the desktop app: the connections, the list of sessions, the
rows of a conversation, when the buttons of a question count, and how prompts get to a host. For that,
the crates that draw with GPUI have a feature `view`, and the app uses them without it.

## Build it

You need Android's SDK (`ANDROID_HOME`), its NDK 29.0.14206865, a JDK 21 (`JAVA_HOME`), and
`rustup target add aarch64-linux-android x86_64-linux-android`. Gradle calls Cargo by itself:

```sh
cd android
./gradlew :app:assembleRelease                # for phones
./gradlew -Pabis=x86_64 :app:assembleDebug    # for the emulator on a PC
```

Without `PHONE_KEY`, it's signed with a key that's only good for tests.

On Windows, the build folders have to be on the same drive as the code. To have them elsewhere, make
`android/build` and `android/app/build` junctions before the first build.

## Test it

- `cargo test -p sepulkit-tests --test all phone::` uses the half in Rust with a real host and a network
  that breaks. The test plays the part of Kotlin.
- `./gradlew -Pabis=x86_64 :app:testDebugUnitTest` draws every screen, light, dark and with large text.
  With `SEPULKIT_PICTURES=<folder>`, you can look at them. The conversations in there come from
  `cargo run -p sepulkit-mobile --example phone-scenes -- android/app/src/test/resources/scenes`.
- `SEPULKIT_PHONE=emulator-5554 cargo test -p sepulkit-tests --test all -- --ignored --test-threads=1 android::`
  uses the whole app on an emulator where it's installed: it looks for words on the screen and taps on
  them. It also lets Android end the app, sends the phone to sleep and waits for notifications.
- `./gradlew :app:lintRelease :app:licensee` looks for mistakes, and for licences that aren't allowed.
