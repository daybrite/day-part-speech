---
title: "Speech"
description: "Text-to-speech via day-part-speech, which doubles as daybridge's reference implementation across Swift, Kotlin, and ArkTS."
---

<!--
Copyright © The Daybrite Project
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# Speech (headless capability crate, and daybridge's reference)

> **Status: shipped**, as `day-part-speech` in this repository. It has one Rust API, six foreign
> implementations, and one file. Verified by driving the [demo app](../demo/) and the Showcase's
> Platform services page: macOS, iOS simulator, Android emulator, and headless WebKit all reach a
> real engine. Windows SAPI supplies word positions and completion. Linux needs speech-dispatcher
> installed to say anything, and says so through `available()` when it is missing. It is the
> first part to live outside the `daybrite/day` tree; the [README](../README.md) covers how it
> depends on day and how the `demo/` app tests it on device.

> [!IMPORTANT]
> **The code below is copied from [`src/lib.rs`](../src/lib.rs), which is the authority.**
> This page exists because that crate is the worked example every bridge author reads first. When
> the crate changes (a new arm, a changed declaration, a different engine call), update the
> snippets here in the same change, the way the [bridge reference](https://daybrite.dev/docs/internal/bridge)
> is kept in step with the generator.

## Authoring

```rust
if day_part_speech::available() != day_bridge::Support::Unsupported {
    day_part_speech::speak("A clear day, with a chance of rain later.")?;
}
day_part_speech::stop();
```

Applications can use the following functions across targets.

| Function | Meaning |
|---|---|
| `speak(&str) -> Result<(), day_bridge::Error>` | say it, interrupting anything already speaking |
| `speak_until_done(&str, on_end)` | say it, and call `on_end` once with a `SpeechEnd` when the utterance ends |
| `supports_boundaries()` | whether this platform can report spoken-word positions |
| `speak_tracked(text, language, callback)` | speak in the requested BCP 47 language and report UTF-16 range starts followed by one terminal result |
| `speak_tracked_at_rate(text, language, rate, callback)` | same events, with a per-utterance speed multiplier from 0.5 to 2.0 |
| `speak_future(&str)` | say it, and `.await` the `SpeechEnd` under `day::task` |
| `stop()` | stop immediately; a silent no-op where speech is unsupported |
| `available() -> Support` | `Native`, `Emulated`, or `Unsupported`, for this host rather than just this target |

On Apple devices, Android, Windows and the web, use `SpeechEvent::Boundary(offset)` to locate the spoken text. Offsets refer to UTF-16 code units in the submitted string. Rust string indices use bytes. A voice can omit boundaries entirely, so drive the next utterance from `SpeechEvent::End`. With an empty language the backend uses its default voice. Linux and Huawei report completion for whole utterances. Submit one displayed line at a time to follow along on those engines. Android apps targeting API 30 and later should declare an intent for `android.intent.action.TTS_SERVICE` in the manifest's `<queries>` element so the installed engines are visible.

**`Ok` means accepted, not finished.** `speak` returns once the platform has queued the
utterance. The end of it comes back through the bridge's callback tier
([bridge reference](https://daybrite.dev/docs/internal/bridge), "Callbacks"): the declaration
carries a `Done<i32>`, each engine completes it from its own end-of-utterance event, and the
crate reports `SpeechEnd::Finished` or `SpeechEnd::Stopped`. Linux subscribes to the end and cancel notifications on its own connection. The
Showcase demo shows "Speaking…" from the tap until the future resolves:

```rust
day::task(async move {
    let ended = day_part_speech::speak_future(&text).await;   // resumes on the UI thread
    state.set(match ended { Ok(SpeechEnd::Stopped) => "Stopped", _ => "Finished" }.into());
});
```

## The shape of the crate

The public API is three thin functions over a declaration, and every platform's engine is an arm
under it:

```rust
pub fn speak(text: &str) -> Result<(), Error> {
    speak_native_async(text, |_| {})
}

pub fn speak_future(text: &str) -> impl Future<Output = Result<SpeechEnd, Error>> {
    let fut = speak_native_future(text);
    async move { fut.await.and_then(SpeechEnd::from_code) }
}

pub fn stop() {
    stop_native();
}

pub fn available() -> Support {
    speak_native_support()
}

day_bridge::bridge! {
    // The contract. Every arm below implements exactly this; day-build checks that they agree.
    #[day_bridge::declare]
    extern "day" {
        fn speak_native(text: &str, done: day_bridge::Done<i32>) -> Result<(), day_bridge::Error>;
        fn tracked_native(text: &str, language: &str, rate: f32, emit: day_bridge::Emit<i32>) -> Result<(), day_bridge::Error>;
        fn stop_native();
    }
    // … the arms …
}
```

`speak_native`, `speak_native_async`, `speak_native_future`, `stop_native`, and
`speak_native_support` are all generated into `OUT_DIR` and included by the `bridge!` macro;
nothing in the crate declares them by hand. The `Done<i32>` is the token each arm receives
(`uint64_t`, `UInt64`, `long`, a `BigInt`) and completes through the generated
`speak_native_complete(done, code)` helper when its engine reports the end of the utterance.

## Per-platform native realization

| OS | Engine | Arm language | Why not Rust |
|---|---|---|---|
| macOS, iOS | `AVSpeechSynthesizer` | Swift | the synthesizer must outlive the call, so it is one file-scope `let` in Swift; its engine work runs on a serial queue, since the first utterance can take seconds to start |
| Android | `TextToSpeech` | Java | needs a `Context` and an `OnInitListener`; unreachable from Rust |
| HarmonyOS | Core Speech Kit | ArkTS | offline Core Speech Kit voices on Huawei products with the TTS system capability |
| Web | `speechSynthesis` | JavaScript | wasm cannot touch browser APIs |
| Windows | SAPI 5 `ISpVoice` | C++ | COM; the SDK header is shorter than a hand-declared vtable |
| Linux | speech-dispatcher (`dlopen`) | C | reachable from Rust, but the connection handle belongs with the API |
| everywhere else | — | Rust | the fallback that keeps `cargo test` and day-mock compiling |

Two arms show the two shapes every bridge takes.

**An arm that holds state.** Android's `TextToSpeech` is unusable until its listener fires, so the
first utterance is queued and flushed on init, state the Rust side never sees:

```java
public static void speak_native(String text, long done) { start(new Request(text, "", 1.0f, done, false)); }
public static void tracked_native(String text, String language, float rate, long emit) { start(new Request(text, language, rate, emit, true)); }
```

That `throw` is the error channel: the JVM has no status codes, so an exception is how an arm
fails, and the generated wrapper turns it into `Error::Foreign` ([bridge reference](https://daybrite.dev/docs/internal/bridge), "Errors").

**An arm that needs a different string type.** SAPI speaks `WCHAR`, so the Windows arm opts into
UTF-16 and the *declaration stays the same*; the conversion is generated, and no other arm is
affected:

```rust
#[day_bridge::impl(cpp, platforms = [windows], encoding = "utf16", link = ["ole32", "sapi"])]
cpp!(
    prelude = r#"
        #include <windows.h>
        #include <sapi.h>
    "#,
    body = r#"
        int32_t speak_native(const char16_t* text) {
            ISpVoice* voice = day_speech_open();
            if (!voice) {
                return 1;
            }
            HRESULT hr = voice->Speak(reinterpret_cast<const WCHAR*>(text),
                                      SPF_ASYNC | SPF_PURGEBEFORESPEAK, nullptr);
            return SUCCEEDED(hr) ? 0 : 1;
        }
    "#,
);
```

`SPF_ASYNC` is required, because `speak` must return once the utterance is queued.

## What happens without an engine

Linux is the platform where the engine is a separate package, and the crate is built so that a host
without it degrades in the mildest way available:

- **The app still builds.** The arm declares no `link`, so no development package is needed on any
  build machine ([bridge reference](https://daybrite.dev/docs/internal/bridge) "Linking"). This is
  what a `link = ["speechd"]` cost before: CI runners failed at the link step with `unable to find
  library -lspeechd`.
- **The app still launches.** A linked library is a `DT_NEEDED` entry and the loader enforces it
  before `main`; a `dlopen`ed one is looked up when speech is first used, and not before.
- **`available()` reports the engine.** It asks the arm at run time through `engine_ready_native`,
  so a desktop with no speech-dispatcher shows `Unsupported` rather than `Native` followed by
  silence. `speak()` there returns `Err`, and the Showcase demo ignores it as it ignores
  every other failure.

The same three properties are why the Windows arm *does* link `ole32` and `sapi`: both ship with
Windows, so there is nothing to be missing.

## What it shows about the extension system

`day-part-device` ([battery](https://daybrite.dev/docs/internal/battery)) showed that a headless
crate can contribute a platform implementation. This crate is the case that motivated
[daybridge](https://daybrite.dev/docs/internal/bridge) itself: **six languages, one file, one
declaration**. The generator writes the glue, so the whole crate is
`src/lib.rs` plus a manifest, and there is no wire format to keep in agreement.

Completion uses a one-shot callback. Word positions and their terminal result travel over one stream per utterance.

## Trying it

The [demo app](../demo/) is one page: a text field (empty means the sample the placeholder
shows), Speak, and Stop, with the support the part reports for this host above them. The
Showcase's **Speech & haptics** page carries the same section.

```
cd demo && day launch -p macos-appkit --script dayscript/speech.yaml
```

The walkthrough checks what a script can check: that the page renders, that it reports the
support the part claims for the target, and that both bridged calls run without wedging the UI.
Hearing the voice is the acceptance test, and it needs a person.

The opt-in desktop voice regression exercises replacement, interruption, completion and rate
with an installed voice in a Windows or Linux audio session:

```sh
cargo test --test desktop_voice -- --ignored
```
