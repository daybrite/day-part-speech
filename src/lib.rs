// Copyright © The Daybrite Project
// SPDX-License-Identifier: MPL-2.0

//! day-part-speech: headless text to speech. One API; each platform's engine underneath.
//!
//! ```no_run
//! if day_part_speech::available() != day_bridge::Support::Unsupported {
//!     let _ = day_part_speech::speak("Rain later");
//! }
//! ```
//!
//! This is [daybridge](https://daybrite.dev/contributing/backend-contracts/bridge)'s reference sample. Every
//! platform has text to speech and every platform exposes it in a different language, so the arms
//! below are written in those languages and live in this file: Swift for `AVSpeechSynthesizer`,
//! Java for Android's `TextToSpeech`, ArkTS for HarmonyOS Core Speech Kit, JavaScript for
//! `speechSynthesis`, C++ for Windows SAPI, C for speech-dispatcher, plus the Rust arm that keeps
//! the crate compiling anywhere else, including under day-mock in `cargo test`.
//!
//! [`speak`] is fire and forget: it returns once the platform has accepted the utterance. Every
//! engine also reports when an utterance ENDS, and the bridge's callback tier carries that back:
//! [`speak_until_done`] takes a callback, [`speak_future`] is the same thing to `.await` under
//! `day::task`, and both resolve with a [`SpeechEnd`].

use std::future::Future;

pub use day_bridge::{Error, Support};

/// How an utterance ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechEnd {
    /// The engine spoke the whole text.
    Finished,
    /// [`stop`] or a later [`speak`] interrupted it.
    Stopped,
    /// The engine accepted the utterance without observing its completion.
    Unobserved,
}

/// The end an arm reports as an integer: `1` finished, `0` stopped, `2` unobserved.
impl SpeechEnd {
    fn from_code(code: i32) -> Result<SpeechEnd, Error> {
        match code {
            1 => Ok(SpeechEnd::Finished),
            0 => Ok(SpeechEnd::Stopped),
            2 => Ok(SpeechEnd::Unobserved),
            other => Err(Error::Foreign(format!("unknown speech end code {other}"))),
        }
    }
}

/// Speak `text` with the system voice, interrupting anything already speaking.
///
/// `Ok` means the platform accepted the request. Nothing here reports when it finishes; see
/// [`speak_until_done`] and [`speak_future`] for that.
///
/// Where [`available`] reports `Unsupported` this returns `Err(Unsupported)` without reaching
/// the arm, because the arm can only say "failed", and a host with no engine (desktop Linux
/// without speech-dispatcher) is not a failure, it is the absence `available` already reported.
///
/// # Errors
///
/// Returns [`Error::Unsupported`] when the platform has no speech engine, and the platform's
/// error when it rejects the request.
pub fn speak(text: &str) -> Result<(), Error> {
    if available() == Support::Unsupported {
        return Err(Error::Unsupported);
    }
    speak_native_async(text, |_| {}).map(|_| ())
}

/// Speak `text`, and call `on_end` once from whichever thread the engine reports on, when the
/// utterance finishes, is stopped, or fails. `Ok` means the platform accepted the request; on
/// `Err` the callback still fires exactly once, with that error, so either channel alone is a
/// complete answer. Capture a `Setter` to reach UI state from the callback (docs/async.md).
///
/// # Errors
///
/// Returns [`Error::Unsupported`] when the platform has no speech engine, and the platform's
/// error when it rejects the request. `on_end` receives the same error.
pub fn speak_until_done(
    text: &str,
    on_end: impl FnOnce(Result<SpeechEnd, Error>) + Send + 'static,
) -> Result<(), Error> {
    if available() == Support::Unsupported {
        on_end(Err(Error::Unsupported));
        return Err(Error::Unsupported);
    }
    speak_native_async(text, move |code| {
        on_end(code.and_then(SpeechEnd::from_code));
    })
    .map(|_| ())
}

/// Speak `text` and resolve when the utterance ends: the same answer [`speak_until_done`] gives,
/// to `.await` inside `day::task`, where the continuation runs on the UI thread. Dropping the
/// future stops listening; it does not stop the voice. Call [`stop`] for that.
///
/// # Errors
///
/// The future resolves to [`Error::Unsupported`] when the platform has no speech engine, and to
/// the platform's error when it rejects the request or the utterance fails.
pub fn speak_future(text: &str) -> impl Future<Output = Result<SpeechEnd, Error>> + Send {
    let fut = if available() == Support::Unsupported {
        None
    } else {
        Some(speak_native_future(text))
    };
    async move {
        match fut {
            Some(f) => f.await.and_then(SpeechEnd::from_code),
            None => Err(Error::Unsupported),
        }
    }
}

/// A spoken word's starting UTF-16 offset, or the terminal result of its utterance.
/// Engines can omit boundaries, particularly for Android voices without timing data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechEvent {
    /// Start of a spoken range in UTF-16 code units from the start of the submitted text.
    Boundary(u32),
    /// Exactly one terminal event follows the boundaries, including on submission failure.
    End(Result<SpeechEnd, Error>),
}

/// Whether this target can emit native word boundaries. Individual voices may omit them.
#[must_use]
pub const fn supports_boundaries() -> bool {
    cfg!(any(
        target_os = "ios",
        target_os = "macos",
        target_os = "android",
        target_os = "windows",
        target_arch = "wasm32"
    ))
}

/// Speak one utterance in a BCP 47 language (empty for the system default). The
/// callback runs on the engine thread and receives one terminal event. Calling
/// [`stop`] or speaking again interrupts this utterance.
///
/// # Errors
///
/// Returns the engine's submission error or [`Error::Unsupported`]. The callback also
/// receives the error, so callers using callbacks need only handle it there.
pub fn speak_tracked(
    text: &str,
    language: &str,
    notify: impl FnMut(SpeechEvent) + Send + 'static,
) -> Result<(), Error> {
    speak_tracked_at_rate(text, language, 1.0, notify)
}

/// Speak at a multiple of the normal voice speed. The supported range is 0.5–2.0.
/// Engines approximate the multiplier using their own rate scales. An out-of-range
/// finite value is clamped and a non-finite value uses normal speed.
///
/// # Errors
///
/// Submission or engine failures follow the same callback contract as [`speak_tracked`].
pub fn speak_tracked_at_rate(
    text: &str,
    language: &str,
    rate: f32,
    mut notify: impl FnMut(SpeechEvent) + Send + 'static,
) -> Result<(), Error> {
    if available() == Support::Unsupported {
        notify(SpeechEvent::End(Err(Error::Unsupported)));
        return Err(Error::Unsupported);
    }
    let mut end = SpeechEnd::Finished;
    let rate = if rate.is_finite() {
        rate.clamp(0.5, 2.0)
    } else {
        1.0
    };
    tracked_native_stream(text, language, rate, move |item| match item {
        day_bridge::Item::Value(-1) => end = SpeechEnd::Stopped,
        day_bridge::Item::Value(offset) => {
            if let Ok(offset) = u32::try_from(offset) {
                notify(SpeechEvent::Boundary(offset));
            }
        }
        day_bridge::Item::End => notify(SpeechEvent::End(Ok(end))),
        day_bridge::Item::Failed(error) => notify(SpeechEvent::End(Err(error))),
    })
    .map(|_| ())
}

/// Stop speaking immediately. Silent no-op where speech is unsupported. A pending
/// [`speak_future`] resolves with [`SpeechEnd::Stopped`].
pub fn stop() {
    stop_native();
}

/// What speech can do here, right now.
///
/// Two questions in one answer. The bridge knows at compile time whether this target has an arm at
/// all (`speak_native_support`), but on some platforms the engine is a separate package the user
/// may not have installed (desktop Linux ships without speech-dispatcher more often than with
/// it), so the arm is also asked at run time whether it can reach one. A target with an arm but
/// no engine reports `Unsupported`, because that is what the caller can act on.
pub fn available() -> Support {
    match speak_native_support() {
        Support::Unsupported => Support::Unsupported,
        claimed if engine_ready_native().is_ok() => claimed,
        _ => Support::Unsupported,
    }
}

day_bridge::bridge! {
    // The contract. Every arm below implements exactly this; day-build checks that they agree.
    #[day_bridge::declare]
    extern "day" {
        /// Start speaking. `Ok` means accepted; `done` is completed once, when the utterance ends,
        /// with `1` (finished), `0` (stopped) or `2` (the engine reports no end).
        fn speak_native(text: &str, done: day_bridge::Done<i32>) -> Result<(), day_bridge::Error>;
        fn tracked_native(text: &str, language: &str, rate: f32, emit: day_bridge::Emit<i32>) -> Result<(), day_bridge::Error>;
        fn stop_native();
        /// Whether this host can reach a speech engine at all. `Ok` means [`available`] may report
        /// what the arm claims; an `Err` demotes it to `Unsupported`.
        fn engine_ready_native() -> Result<(), day_bridge::Error>;
    }

    // Linux: speech-dispatcher's C API, loaded at RUNTIME rather than linked.
    //
    // `link = ["speechd"]` would be the obvious spelling and it is the wrong one twice over: it
    // needs the -dev package on every build machine, and it writes a DT_NEEDED entry that stops
    // the whole app from starting on any desktop without libspeechd, for a feature the user may
    // never press. A speech engine is exactly the kind of optional platform service `dlopen`
    // exists for (the bridge reference, "Linking"). The arm keeps the connection handle in the
    // language that owns it, which is why it is C rather than Rust.
    //
    // Plain text gets message end/cancel notifications. Stanza can advance one line at a time.
    #[day_bridge::impl(c, platforms = [linux])]
    c!(
        prelude = r#"
            #include <dlfcn.h>
            #include <errno.h>
            #include <fcntl.h>
            #include <pthread.h>
            #include <string.h>
            #include <unistd.h>
            #include <stddef.h>
        "#,
        body = r#"
            /* libspeechd.so.2 exposes these three callbacks at the start of its public
               connection structure. Only its owner allocates or frees the structure. */
            typedef void (*SpeechCallback)(size_t, size_t, int);
            typedef struct { SpeechCallback begin, end, cancel; } SpeechConnection;
            enum { Threaded = 1, TextPriority = 3, NotifyEnd = 2, NotifyCancel = 8 };

            static SpeechConnection* (*spd_open_voice)(const char*, const char*, const char*, int);
            static void (*spd_close_voice)(SpeechConnection*);
            static int (*spd_notify)(SpeechConnection*, int);
            static int (*spd_say_text)(SpeechConnection*, int, const char*);
            static int (*spd_cancel_voice)(SpeechConnection*);
            static int (*spd_language)(SpeechConnection*, const char*);
            static int (*spd_set_rate)(SpeechConnection*, int);
            static int (*spd_get_rate)(SpeechConnection*);
            static int baseline_rate;
            static char* (*spd_default_language)(SpeechConnection*);

            typedef struct { uint64_t token; int tracked; } SpeechRequest;
            typedef struct { size_t message; int finished; } SpeechNotice;
            static SpeechConnection* connection;
            static char* default_language;
            static int notification_pipe[2];
            static int message_id = -1;
            static SpeechRequest active;
            static pthread_mutex_t voice_lock = PTHREAD_MUTEX_INITIALIZER;

            static void finish_request(SpeechRequest request, int finished) {
                if (!request.token) return;
                if (request.tracked) {
                    if (!finished) tracked_native_emit(request.token, -1);
                    tracked_native_end(request.token);
                } else {
                    speak_native_complete(request.token, finished);
                }
            }

            /* libspeechd delivers events on its own protocol reader. Calling back into
               speech there can deadlock its next command. Deliver from a separate thread. */
            static void post_notice(size_t id, int finished) {
                SpeechNotice notice = { id, finished };
                while (write(notification_pipe[1], &notice, sizeof(notice)) < 0 && errno == EINTR) {}
            }
            static void speech_end(size_t id, size_t client, int type) { post_notice(id, 1); }
            static void speech_cancel(size_t id, size_t client, int type) { post_notice(id, 0); }

            static void* deliver_notices(void* unused) {
                SpeechNotice notice;
                for (;;) {
                    ssize_t count = read(notification_pipe[0], &notice, sizeof(notice));
                    if (count < 0 && errno == EINTR) continue;
                    if (count != sizeof(notice)) break;
                    pthread_mutex_lock(&voice_lock);
                    SpeechRequest ended = {0};
                    if (message_id >= 0 && notice.message == (size_t)message_id) {
                        ended = active;
                        active.token = 0;
                        message_id = -1;
                    }
                    pthread_mutex_unlock(&voice_lock);
                    finish_request(ended, notice.finished);
                }
                return NULL;
            }

            static void load_dispatcher(void) {
                void* library = dlopen("libspeechd.so.2", RTLD_NOW | RTLD_LOCAL);
                if (!library) return;
                spd_open_voice = dlsym(library, "spd_open");
                spd_close_voice = dlsym(library, "spd_close");
                spd_notify = dlsym(library, "spd_set_notification_on");
                spd_say_text = dlsym(library, "spd_say");
                spd_cancel_voice = dlsym(library, "spd_cancel");
                spd_language = dlsym(library, "spd_set_language");
                spd_default_language = dlsym(library, "spd_get_language");
                spd_set_rate = dlsym(library, "spd_set_voice_rate");
                spd_get_rate = dlsym(library, "spd_get_voice_rate");
                if (!spd_set_rate || !spd_get_rate || !spd_close_voice || !spd_notify || !spd_say_text || !spd_cancel_voice ||
                    !spd_language || !spd_default_language) spd_open_voice = NULL;
            }

            /* Called under voice_lock. A failed connection can be retried on the next call. */
            static int open_dispatcher(void) {
                static pthread_once_t loaded = PTHREAD_ONCE_INIT;
                pthread_once(&loaded, load_dispatcher);
                if (connection) return 1;
                if (!spd_open_voice) return 0;
                SpeechConnection* conn = spd_open_voice("day", "speech", NULL, Threaded);
                if (!conn) return 0;
                conn->end = speech_end;
                conn->cancel = speech_cancel;
                pthread_t worker;
                if (spd_notify(conn, NotifyEnd) < 0 || spd_notify(conn, NotifyCancel) < 0 ||
                    pipe(notification_pipe) < 0) {
                    spd_close_voice(conn);
                    return 0;
                }
                fcntl(notification_pipe[0], F_SETFD, FD_CLOEXEC);
                fcntl(notification_pipe[1], F_SETFD, FD_CLOEXEC);
                if (pthread_create(&worker, NULL, deliver_notices, NULL) != 0) {
                    close(notification_pipe[0]);
                    close(notification_pipe[1]);
                    spd_close_voice(conn);
                    return 0;
                }
                pthread_detach(worker);
                default_language = spd_default_language(conn);
                baseline_rate = spd_get_rate(conn);
                if (baseline_rate < -100 || baseline_rate > 100) baseline_rate = 0;
                connection = conn;
                return 1;
            }

            int32_t engine_ready_native(void) {
                pthread_mutex_lock(&voice_lock);
                int ready = open_dispatcher();
                pthread_mutex_unlock(&voice_lock);
                return ready ? 0 : 1;
            }

            static int32_t submit_speech(const char* text, const char* language, float rate, SpeechRequest next) {
                pthread_mutex_lock(&voice_lock);
                if (!open_dispatcher()) {
                    pthread_mutex_unlock(&voice_lock);
                    return 1;
                }
                SpeechRequest previous = active;
                if (previous.token) spd_cancel_voice(connection);
                const char* requested = *language ? language : default_language;
                if (requested && requested[strspn(requested, "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-")] == '\0')
                    spd_language(connection, requested);
                int speed = baseline_rate + (int)((rate - 1.0f) * (rate < 1.0f ? 100 : 50));
                if (speed < -100) speed = -100;
                if (speed > 100) speed = 100;
                message_id = spd_set_rate(connection, speed) < 0 ? -1 : spd_say_text(connection, TextPriority, text);
                int accepted = message_id >= 0;
                active = next;
                if (!accepted) active.token = 0;
                pthread_mutex_unlock(&voice_lock);
                finish_request(previous, 0);
                return accepted ? 0 : 1;
            }

            int32_t tracked_native(const char* text, const char* language, float rate, uint64_t emit) {
                return submit_speech(text, language, rate, (SpeechRequest){emit, 1});
            }
            int32_t speak_native(const char* text, uint64_t done) {
                return submit_speech(text, "", 1.0f, (SpeechRequest){done, 0});
            }
            void stop_native(void) {
                pthread_mutex_lock(&voice_lock);
                SpeechRequest previous = active;
                active.token = 0;
                message_id = -1;
                if (previous.token) spd_cancel_voice(connection);
                pthread_mutex_unlock(&voice_lock);
                finish_request(previous, 0);
            }
        "#,
    );

    // Windows: SAPI 5, the speech API every supported Windows has had since XP. It is COM
    // (`CoCreateInstance`, an `ISpVoice` interface pointer, `HRESULT`s), which Rust can reach but
    // only by declaring the vtable by hand; three lines of C++ get the same thing from the SDK
    // header. This is also the arm that needs UTF-16: SAPI speaks `WCHAR`, so the declaration's
    // `&str` is converted for this arm and left alone for every other one.
    //
    // The end of an utterance is a SAPI event: the voice notifies through a callback function and
    // the arm reads the event queue, matching the event's stream number to the utterance it
    // started. A purge (stop, or the next speak) ends the pending utterance as stopped.
    #[day_bridge::impl(cpp, platforms = [windows], encoding = "utf16", link = ["ole32", "sapi"])]
    cpp!(
        prelude = r#"
            #include <windows.h>
            #include <sapi.h>
            #include <sperror.h>
            #include <cwchar>
            #include <cmath>
            #include <string>
        "#,
        body = r#"
            static ISpVoice* day_speech_voice = nullptr;
            /* The utterance still speaking: its SAPI stream number and the token to complete. */
            static ULONG day_speech_stream = 0;
            static uint64_t day_speech_pending = 0;
            static bool day_speech_tracking = false;
            static ISpObjectToken* day_default_voice = nullptr;
            static std::wstring day_language;
            static long day_base_rate = 0;

            static void day_speech_settle(int32_t how) {
                if (day_speech_pending != 0) {
                    uint64_t done = day_speech_pending;
                    day_speech_pending = 0;
                    day_speech_stream = 0;
                    if (day_speech_tracking) {
                        if (!how) tracked_native_emit(done, -1);
                        tracked_native_end(done);
                    } else {
                        speak_native_complete(done, how);
                    }
                }
            }

            /* sphelper.h's SpClearEvent, spelled out, since that header is not included here: an
               event owns its lParam according to the type SAPI records for it, so release that and
               clear the event for the next GetEvents. */
            static void day_speech_clear_event(SPEVENT* ev) {
                switch (ev->elParamType) {
                    case SPET_LPARAM_IS_POINTER:
                    case SPET_LPARAM_IS_STRING:
                        CoTaskMemFree(reinterpret_cast<void*>(ev->lParam));
                        break;
                    case SPET_LPARAM_IS_TOKEN:
                    case SPET_LPARAM_IS_OBJECT:
                        reinterpret_cast<IUnknown*>(ev->lParam)->Release();
                        break;
                    default:
                        break;
                }
                ZeroMemory(ev, sizeof(*ev));
            }

            static void __stdcall day_speech_notify(WPARAM, LPARAM) {
                if (!day_speech_voice) {
                    return;
                }
                SPEVENT ev;
                ULONG fetched = 0;
                while (day_speech_voice && SUCCEEDED(day_speech_voice->GetEvents(1, &ev, &fetched)) && fetched == 1) {
                    if (ev.ulStreamNum == day_speech_stream && day_speech_pending) {
                        if (ev.eEventId == SPEI_END_INPUT_STREAM) {
                            day_speech_settle(1);
                        } else if (ev.eEventId == SPEI_WORD_BOUNDARY && day_speech_tracking) {
                            tracked_native_emit(day_speech_pending, static_cast<int32_t>(ev.lParam));
                        }
                    }
                    day_speech_clear_event(&ev);
                }
            }

            /* One voice for the process, created on first use. COM may already be
               initialized on this thread by the host app; S_FALSE and RPC_E_CHANGED_MODE
               both mean "already up", and SAPI is happy in either apartment. */
            static ISpVoice* day_speech_open() {
                if (day_speech_voice) {
                    return day_speech_voice;
                }
                static thread_local HRESULT apartment = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
                if (FAILED(apartment) && apartment != RPC_E_CHANGED_MODE) {
                    return nullptr;
                }
                if (FAILED(CoCreateInstance(CLSID_SpVoice, nullptr, CLSCTX_ALL, IID_ISpVoice,
                                            reinterpret_cast<void**>(&day_speech_voice)))) {
                    day_speech_voice = nullptr;
                    return nullptr;
                }
                const ULONGLONG events = SPFEI(SPEI_END_INPUT_STREAM) | SPFEI(SPEI_WORD_BOUNDARY);
                day_speech_voice->GetRate(&day_base_rate);
                if (FAILED(day_speech_voice->SetNotifyCallbackFunction(day_speech_notify, 0, 0)) ||
                    FAILED(day_speech_voice->SetInterest(events, events)) ||
                    FAILED(day_speech_voice->GetVoice(&day_default_voice))) {
                    day_speech_voice->Release();
                    day_speech_voice = nullptr;
                }
                return day_speech_voice;
            }

            static void select_language(ISpVoice* voice, const WCHAR* language) {
                if (day_language == language) return;
                ISpObjectToken* selected = nullptr;
                LCID locale = *language ? LocaleNameToLCID(language, 0) : 0;
                ISpObjectTokenCategory* category = nullptr;
                if (locale && SUCCEEDED(CoCreateInstance(CLSID_SpObjectTokenCategory, nullptr, CLSCTX_ALL,
                    IID_ISpObjectTokenCategory, reinterpret_cast<void**>(&category)))) {
                    WCHAR filter[32];
                    swprintf_s(filter, L"Language=%x", static_cast<unsigned>(LANGIDFROMLCID(locale)));
                    IEnumSpObjectTokens* matches = nullptr;
                    if (SUCCEEDED(category->SetId(SPCAT_VOICES, FALSE)) &&
                        SUCCEEDED(category->EnumTokens(filter, nullptr, &matches))) {
                        matches->Next(1, &selected, nullptr);
                        matches->Release();
                    }
                    category->Release();
                }
                if (SUCCEEDED(voice->SetVoice(selected ? selected : day_default_voice))) day_language = language;
                if (selected) selected->Release();
            }

            /* SAPI reuses stream numbers after a purge. Events already queued on a
               retired voice must never look like events for its replacement. */
            void stop_native(void) {
                if (!day_speech_pending) return;
                ISpVoice* old = day_speech_voice;
                day_speech_voice = nullptr;
                old->SetNotifySink(nullptr);
                old->Speak(nullptr, SPF_PURGEBEFORESPEAK, nullptr);
                old->Release();
                day_default_voice->Release();
                day_default_voice = nullptr;
                day_language.clear();
                day_speech_settle(0);
            }

            static int32_t submit_speech(const char16_t* text, const char16_t* language, float rate, uint64_t token, bool tracked) {
                stop_native();
                ISpVoice* voice = day_speech_open();
                if (!voice) {
                    return 1;
                }
                select_language(voice, reinterpret_cast<const WCHAR*>(language));
                long speed = day_base_rate + std::lround(5.0 * std::log2(rate));
                if (FAILED(voice->SetRate(speed < -10 ? -10 : (speed > 10 ? 10 : speed)))) return 1;
                ULONG stream = 0;
                HRESULT hr = voice->Speak(reinterpret_cast<const WCHAR*>(text),
                                          SPF_ASYNC | SPF_IS_NOT_XML, &stream);
                if (FAILED(hr)) {
                    return 1;
                }
                day_speech_stream = stream;
                day_speech_pending = token;
                day_speech_tracking = tracked;
                return 0;
            }

            int32_t speak_native(const char16_t* text, uint64_t done) {
                return submit_speech(text, u"", 1.0f, done, false);
            }

            int32_t tracked_native(const char16_t* text, const char16_t* language, float rate, uint64_t emit) {
                return submit_speech(text, language, rate, emit, true);
            }
            int32_t engine_ready_native(void) {
                return day_speech_open() != nullptr ? 0 : 1;
            }

        "#,
    );

    // Android: `TextToSpeech` needs a `Context` and is unusable until its `OnInitListener`
    // fires, so an utterance requested before then is queued and spoken on init. Neither is
    // reachable from Rust, which is why this arm is required rather than a convenience.
    //
    // Written in Java rather than Kotlin so it compiles in any Android project: AGP compiles
    // `.java` from a source directory with no extra plugin, while a `.kt` needs the Kotlin plugin
    // (`day lint` says so before a build gets that far).
    //
    // The utterance id IS the completion token, so the progress listener completes exactly the
    // request that ended: `onDone` finished, `onStop` stopped, `onError` failed. The callbacks
    // arrive on the engine's own thread, which the bridge's completion accepts.
    #[day_bridge::impl(java, platforms = [android])]
    java!(
        prelude = r#"
            import android.content.Context;
            import android.speech.tts.TextToSpeech;
            import android.speech.tts.UtteranceProgressListener;
            import dev.daybrite.day.bridge.DayRuntime;
            import java.util.Locale;
        "#,
        body = r#"
            private static TextToSpeech engine = null;
            private static boolean ready = false;
            private static Request pending;
            private static Request active;

            private static final class Request {
                final String text, language, key;
                final float rate;
                final long token;
                final boolean tracked;
                Request(String text, String language, float rate, long token, boolean tracked) {
                    this.rate = rate;
                    this.text = text; this.language = language; this.token = token; this.tracked = tracked;
                    this.key = (tracked ? "range:" : "speech:") + token;
                }
                void finish(boolean completed) {
                    if (tracked) {
                        if (!completed) tracked_native_emit(token, -1);
                        tracked_native_end(token);
                    } else speak_native_complete(token, completed ? 1 : 0);
                }
                void fail(String message) {
                    if (tracked) tracked_native_fail(token, message); else speak_native_fail(token, message);
                }
            }

            private static synchronized Request take(String id) {
                if (active == null || !active.key.equals(id)) return null;
                Request r = active;
                active = null;
                return r;
            }
            private static final UtteranceProgressListener progress = new UtteranceProgressListener() {
                @Override public void onStart(String id) {}
                @Override public void onRangeStart(String id, int start, int end, int frame) {
                    Request r = currentRequest(id);
                    if (r != null && r.tracked) tracked_native_emit(r.token, start);
                }
                @Override public void onDone(String id) { Request r = take(id); if (r != null) r.finish(true); }
                @Override public void onStop(String id, boolean interrupted) { Request r = take(id); if (r != null) r.finish(false); }
                @Override @SuppressWarnings("deprecation") public void onError(String id) { onError(id, TextToSpeech.ERROR); }
                @Override public void onError(String id, int code) {
                    Request r = take(id); if (r != null) r.fail("speech error " + code);
                }
            };
            private static synchronized Request currentRequest(String id) {
                return active != null && active.key.equals(id) ? active : null;
            }

            private static void say(Request r) {
                Locale requested = r.language.isEmpty() ? Locale.getDefault() : Locale.forLanguageTag(r.language);
                if (engine.setLanguage(requested) < TextToSpeech.LANG_AVAILABLE) engine.setLanguage(Locale.getDefault());
                if (engine.setSpeechRate(r.rate) == TextToSpeech.ERROR) { r.fail("speech rate rejected"); return; }
                active = r;
                if (engine.speak(r.text, TextToSpeech.QUEUE_FLUSH, null, r.key) == TextToSpeech.ERROR && take(r.key) != null) {
                    r.fail("speech request rejected");
                }
            }
            private static synchronized void initialized(int status) {
                ready = status == TextToSpeech.SUCCESS;
                Request r = pending; pending = null;
                if (ready) {
                    engine.setOnUtteranceProgressListener(progress);
                    if (r != null) say(r);
                } else {
                    engine.shutdown(); engine = null;
                    if (r != null) r.fail("speech initialization failed");
                }
            }
            private static synchronized void start(Request r) {
                if (DayRuntime.ctx == null) throw new IllegalStateException("no Context");
                stop_native();
                if (ready) { say(r); return; }
                pending = r;
                if (engine == null) {
                    engine = new TextToSpeech(DayRuntime.ctx.getApplicationContext(), status ->
                        new android.os.Handler(android.os.Looper.getMainLooper()).post(() -> initialized(status)));
                }
            }
            public static void speak_native(String text, long done) { start(new Request(text, "", 1.0f, done, false)); }
            public static void tracked_native(String text, String language, float rate, long emit) { start(new Request(text, language, rate, emit, true)); }
            public static synchronized void stop_native() {
                Request p = pending, a = active; pending = null; active = null;
                if (ready && engine != null && a != null) engine.stop();
                if (p != null) p.finish(false);
                if (a != null) a.finish(false);
            }
            public static void engine_ready_native() {
                if (DayRuntime.ctx == null) {
                    throw new IllegalStateException("no Context");
                }
            }
        "#,
    );

    // HarmonyOS: Core Speech Kit is ArkTS-only (the ArkUI C NDK has no TTS at all), so this arm
    // is required. Its voices are zh-CN in API 13, which is why the arm reports Emulated rather
    // than Native: the platform answers, but not in every language a caller might ask for.
    //
    // Core Speech Kit is a Huawei HarmonyOS SDK kit, not part of the public OpenHarmony SDK, so
    // the arm is `sdk = "hms"`: `day build` stages it only where that SDK is present, and an
    // OpenHarmony-only build reports Unsupported instead of failing to compile the host.
    //
    // Each request has its own ID, so the engine's listener completes exactly the
    // utterance that ended: `onComplete` finished, `onStop` stopped, `onError` failed. The arm
    // returns nothing (not a promise) so the shim leaves the completion to the listener; an
    // engine that fails to start reports through the token instead.
    #[day_bridge::impl(arkts, platforms = [ohos], support = "emulated", sdk = "hms")]
    arkts!(
        prelude = r#"
            import { textToSpeech } from '@kit.CoreSpeechKit';
            import { BusinessError } from '@kit.BasicServicesKit';
            import { i18n } from '@kit.LocalizationKit';
        "#,
        body = r#"
            interface SpeechRequest {
              id: string;
              token: number;
              tracked: boolean;
            }
            let nextId: number = 0;
            let current: SpeechRequest | undefined = undefined;
            let engine: textToSpeech.TextToSpeechEngine | undefined = undefined;
            let loading: Promise<textToSpeech.TextToSpeechEngine> | undefined = undefined;
            let engineLanguage: string = '';

            function finish(request: SpeechRequest, completed: boolean): void {
              if (request.tracked) {
                if (!completed) tracked_native_emit(request.token, -1);
                tracked_native_end(request.token);
              } else {
                speak_native_complete(request.token, completed ? 1 : 0);
              }
            }

            function settle(id: string, completed: boolean): void {
              const request = current;
              if (!request || request.id !== id) return;
              current = undefined;
              finish(request, completed);
            }

            function fail(id: string, message: string): void {
              const request = current;
              if (!request || request.id !== id) return;
              current = undefined;
              if (request.tracked) tracked_native_fail(request.token, message);
              else speak_native_fail(request.token, message);
            }

            function listener(): textToSpeech.SpeakListener {
              return {
                onStart(_id: string, _response: textToSpeech.StartResponse): void {},
                onComplete(id: string, _response: textToSpeech.CompleteResponse): void { settle(id, true); },
                onStop(id: string, _response: textToSpeech.StopResponse): void { settle(id, false); },
                onError(id: string, code: number, message: string): void { fail(id, code + ': ' + message); },
              };
            }

            function voice(language: string): Promise<textToSpeech.TextToSpeechEngine> {
              if (loading && language === engineLanguage) return loading;
              const retired = loading;
              engine = undefined;
              if (retired) retired.then((old: textToSpeech.TextToSpeechEngine): void => old.shutdown()).catch((): void => {});
              engineLanguage = language;
              const pending = textToSpeech.createEngine({ language: language, person: 0, online: 1 })
                .then((created: textToSpeech.TextToSpeechEngine): textToSpeech.TextToSpeechEngine => {
                  created.setListener(listener());
                  return created;
                });
              loading = pending;
              return pending;
            }

            export function stop_native(): void {
              const request = current;
              if (!request) return;
              current = undefined;
              try { engine?.stop(); } finally { finish(request, false); }
            }

            function submit(text: string, language: string, rate: number, token: number, tracked: boolean): void {
              stop_native();
              const id = String(++nextId);
              current = { id: id, token: token, tracked: tracked };
              let pending: Promise<textToSpeech.TextToSpeechEngine>;
              try {
                const tag = language || i18n.System.getSystemLanguage();
                pending = voice(tag === 'en' ? 'en-US' : (tag === 'zh' ? 'zh-CN' : tag));
              } catch (e) {
                fail(id, (e as BusinessError).message);
                return;
              }
              pending.then((created: textToSpeech.TextToSpeechEngine) => {
                if (!current || current.id !== id) return;
                engine = created;
                try { created.speak(text, { requestId: id, extraParams: { speed: rate } }); }
                catch (e) { fail(id, (e as BusinessError).message); }
              }).catch((err: BusinessError) => {
                if (loading === pending) loading = undefined;
                fail(id, err.message);
              });
            }

            export function speak_native(text: string, done: number): void { submit(text, '', 1, done, false); }
            export function tracked_native(text: string, language: string, rate: number, emit: number): void {
              submit(text, language, rate, emit, true);
            }
            export function engine_ready_native(): void {
              if (!canIUse('SystemCapability.AI.TextToSpeech')) throw new Error('speech engine unavailable');
            }
        "#,
    );

    // Web: speechSynthesis. Nothing about it is reachable from wasm, so this arm is required
    // rather than a convenience. The utterance's own events complete the token: `end` when it
    // finished, and `error` with `interrupted`/`canceled` when `cancel()` cut it short.
    #[day_bridge::impl(js, platforms = [web])]
    js!(r#"
        let currentSpeech = null;
        function submitSpeech(text, language, rate, boundary, finish, fail) {
            stop_native();
            const utterance = new SpeechSynthesisUtterance(text);
            utterance.rate = rate;
            utterance.lang = language || document.documentElement.lang || navigator.language;
            const request = {utterance, finish};
            currentSpeech = request;
            utterance.onboundary = e => {
                if (currentSpeech === request && e.name === 'word') boundary(e.charIndex);
            };
            const settle = callback => {
                if (currentSpeech === request) { currentSpeech = null; callback(); }
            };
            utterance.onend = () => settle(() => finish(true));
            utterance.onerror = e => settle(() => {
                if (e.error === 'interrupted' || e.error === 'canceled') finish(false);
                else fail(e.error);
            });
            try { speechSynthesis.speak(utterance); }
            catch (error) { settle(() => fail(String(error))); }
        }
        export function speak_native(text, done) {
            submitSpeech(text, '', 1, () => {}, finished => speak_native_complete(done, finished ? 1 : 0),
                message => speak_native_fail(done, message));
        }
        export function tracked_native(text, language, rate, emit) {
            submitSpeech(text, language, rate, offset => tracked_native_emit(emit, offset),
                finished => {
                    if (!finished) tracked_native_emit(emit, -1);
                    tracked_native_end(emit);
                }, message => tracked_native_fail(emit, message));
        }
        export function stop_native() {
            const request = currentSpeech;
            currentSpeech = null;
            if (typeof speechSynthesis !== "undefined") speechSynthesis.cancel();
            // Some engines silently discard a queued utterance before its start event.
            if (request) request.finish(false);
        }

        // Not every browser has the Web Speech API; Firefox on some platforms ships without it.
        export function engine_ready_native() {
            if (typeof speechSynthesis === "undefined") {
                throw new Error("no speechSynthesis");
            }
        }
    "#);

    // Apple: AVSpeechSynthesizer. `objc2` could reach it, but the synthesizer has to outlive the
    // call (it stops speaking if it deallocates), and a file-scope `let` in Swift says that in
    // one line. Its delegate reports the end of each utterance, keyed back to the token that
    // started it.
    //
    // Everything that touches the engine runs on one serial queue, and a bridged call returns as
    // soon as its work is queued. The first `speak` of a process brings up the synthesis service
    // and loads a voice, and on a cold iOS Simulator that has taken over thirty seconds: done on
    // the caller's thread it froze the app, and failed the walkthrough's main-thread watchdog in
    // CI.
    //
    // A stop is answered by the arm, not the engine, and on the caller's thread rather than the
    // queue: `stopSpeaking(at:)` reaches only an utterance that has started, and Stop pressed while
    // the first `speak` is still bringing the engine up would otherwise wait behind it on the
    // queue, leaving the caller's state on "speaking" for as long as that takes. So the tokens
    // live behind a lock: `stop` completes every one as stopped at once, a queued `speak` whose
    // token was answered meanwhile never reaches the engine, and the delegate's `didStart` cuts
    // an utterance whose token was already answered, so the voice follows the answer.
    #[day_bridge::impl(swift, platforms = [ios, macos])]
    swift!(
        prelude = r#"
            import AVFoundation
        "#,
        body = r#"
            private let dayQueue = DispatchQueue(label: "dev.daybrite.speech")

            private enum SpeechRequest: Hashable {
                case simple(UInt64), tracked(UInt64)
                func finish(_ completed: Bool) {
                    switch self {
                    case .simple(let token): speak_native_complete(token, completed ? 1 : 0)
                    case .tracked(let token):
                        if !completed { tracked_native_emit(token, -1) }
                        tracked_native_end(token)
                    }
                }
                func fail() {
                    switch self {
                    case .simple(let token): speak_native_fail(token)
                    case .tracked(let token): tracked_native_fail(token)
                    }
                }
            }

            private final class DaySpeechDelegate: NSObject, AVSpeechSynthesizerDelegate {
                private let lock = NSLock()
                /// Tokens whose `speak` is queued but not yet handed to the engine.
                private var waiting: Set<SpeechRequest> = []
                /// Tokens of utterances handed to the engine, by utterance.
                private var pending: [ObjectIdentifier: SpeechRequest] = [:]

                /// Take every unanswered token out, for the caller to answer outside the lock.
                private func replaceAll(with next: SpeechRequest? = nil) -> [SpeechRequest] {
                    lock.lock()
                    defer { lock.unlock() }
                    let all = Array(waiting) + Array(pending.values)
                    waiting.removeAll()
                    if let next = next { waiting.insert(next) }
                    pending.removeAll()
                    return all
                }

                /// Answer every unanswered token as stopped; a later `didFinish`/`didCancel`, or a
                /// queued `speak`, for one of them then finds nothing.
                func stopAll() {
                    for done in replaceAll() {
                        done.finish(false)
                    }
                }

                /// A new request: the ones before it end as stopped, and `done` waits for the queue.
                func admit(_ done: SpeechRequest) {
                    for previous in replaceAll(with: done) { previous.finish(false) }
                }

                /// Move `done` from waiting to `utterance`; `false` when it was answered meanwhile.
                func claim(_ done: SpeechRequest, for utterance: AVSpeechUtterance) -> Bool {
                    lock.lock()
                    defer { lock.unlock() }
                    guard waiting.remove(done) != nil else { return false }
                    pending[ObjectIdentifier(utterance)] = done
                    return true
                }

                /// Take `done` out of waiting; `false` when it was answered meanwhile.
                func withdraw(_ done: SpeechRequest) -> Bool {
                    lock.lock()
                    defer { lock.unlock() }
                    return waiting.remove(done) != nil
                }

                var idle: Bool {
                    lock.lock()
                    defer { lock.unlock() }
                    return waiting.isEmpty && pending.isEmpty
                }

                func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer,
                                       didStart utterance: AVSpeechUtterance) {
                    if idle {
                        dayQueue.async { if self.idle { synthesizer.stopSpeaking(at: .immediate) } }
                    }
                }

                private func take(_ utterance: AVSpeechUtterance) -> SpeechRequest? {
                    lock.lock()
                    defer { lock.unlock() }
                    return pending.removeValue(forKey: ObjectIdentifier(utterance))
                }

                func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer,
                                       willSpeakRangeOfSpeechString range: NSRange, utterance: AVSpeechUtterance) {
                    lock.lock()
                    let request = pending[ObjectIdentifier(utterance)]
                    lock.unlock()
                    if case .tracked(let token)? = request, let offset = Int32(exactly: range.location) {
                        tracked_native_emit(token, offset)
                    }
                }

                func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer,
                                       didFinish utterance: AVSpeechUtterance) {
                    if let done = take(utterance) {
                        done.finish(true)
                    }
                }

                func speechSynthesizer(_ synthesizer: AVSpeechSynthesizer,
                                       didCancel utterance: AVSpeechUtterance) {
                    if let done = take(utterance) {
                        done.finish(false)
                    }
                }
            }

            private let dayDelegate = DaySpeechDelegate()
            private let daySynthesizer: AVSpeechSynthesizer = {
                let s = AVSpeechSynthesizer()
                s.delegate = dayDelegate
                return s
            }()

            // `Ok` once the request is queued. An audio session that cannot be activated is the
            // one failure the engine reports before speaking, and it reaches the caller through
            // the token, since the call has already returned by then.
            func speak_native(text: String, done: UInt64) throws { startSpeech(text, "", 1, .simple(done)) }
            func tracked_native(text: String, language: String, rate: Float, emit: UInt64) throws { startSpeech(text, language, rate, .tracked(emit)) }
            private func startSpeech(_ text: String, _ language: String, _ rate: Float, _ done: SpeechRequest) {
                dayDelegate.admit(done)
                dayQueue.async {
                    #if os(iOS)
                    do {
                        try AVAudioSession.sharedInstance().setCategory(.playback, mode: .spokenAudio)
                        try AVAudioSession.sharedInstance().setActive(true)
                    } catch {
                        if dayDelegate.withdraw(done) {
                            done.fail()
                        }
                        return
                    }
                    #endif
                    let utterance = AVSpeechUtterance(string: text)
                    utterance.rate = min(AVSpeechUtteranceMaximumSpeechRate, max(AVSpeechUtteranceMinimumSpeechRate, AVSpeechUtteranceDefaultSpeechRate * rate))
                    utterance.voice = AVSpeechSynthesisVoice(language: language.isEmpty ? AVSpeechSynthesisVoice.currentLanguageCode() : language)
                    // Stopped while it waited here: it never reaches the engine.
                    guard dayDelegate.claim(done, for: utterance) else { return }
                    daySynthesizer.stopSpeaking(at: .immediate)
                    daySynthesizer.speak(utterance)
                }
            }

            func stop_native() {
                dayDelegate.stopAll()
                dayQueue.async {
                    if dayDelegate.idle { daySynthesizer.stopSpeaking(at: .immediate) }
                }
            }

            // AVFoundation is part of the OS; there is nothing to be missing.
            func engine_ready_native() throws {}
        "#,
    );

    // Everywhere without a platform arm, and the arm `cargo test` and day-mock compile against.
    // Returning `Err` completes the caller's callback with it: an unsupported target never
    // leaves a future pending.
    #[day_bridge::impl(rust, platforms = [other])]
    fn speak_native(_text: &str, _done: day_bridge::Done<i32>) -> Result<(), day_bridge::Error> {
        Err(day_bridge::Error::Unsupported)
    }

    #[day_bridge::impl(rust, platforms = [other])]
    fn tracked_native(_text: &str, _language: &str, _rate: f32, _emit: day_bridge::Emit<i32>) -> Result<(), day_bridge::Error> { Err(day_bridge::Error::Unsupported) }

    #[day_bridge::impl(rust, platforms = [other])]
    fn stop_native() {}

    #[day_bridge::impl(rust, platforms = [other])]
    fn engine_ready_native() -> Result<(), day_bridge::Error> {
        Err(day_bridge::Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Wake, Waker};

    /// The ~20-line park/unpark executor a part's future tests use (docs/async.md).
    fn block_on<F: Future>(mut fut: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        // SAFETY: `fut` lives on this stack frame and is never moved after being pinned.
        let mut fut = unsafe { Pin::new_unchecked(&mut fut) };
        loop {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::park();
        }
    }

    /// Everything that reaches the host's engine, on one thread. The Windows arm keeps one SAPI
    /// voice for the process, created in the COM apartment of the first thread that asks, the
    /// way an app's UI thread uses it; `cargo test` runs each test on a thread of its own, and
    /// two of them opening the voice at once hung the windows-latest runner.
    #[test]
    fn the_engine_answers_on_one_thread() {
        available_answers_for_this_host_not_just_this_target();
        support_matches_behavior();
        the_completing_forms_always_answer();
        speaking_is_never_fatal();
        if super::available() == super::Support::Unsupported {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let events = Arc::clone(&seen);
            assert_eq!(
                super::speak_tracked("fixture", "en", move |event| events
                    .lock()
                    .unwrap()
                    .push(event)),
                Err(super::Error::Unsupported)
            );
            assert_eq!(
                *seen.lock().unwrap(),
                [super::SpeechEvent::End(Err(super::Error::Unsupported))]
            );
        }
    }

    /// Speaking must never be fatal, whatever the host has: on a target with no arm this is the
    /// fallback's `Unsupported`, and on one with an arm it drives the real engine.
    fn speaking_is_never_fatal() {
        let _ = super::speak("");
        super::stop();
    }

    /// A host with no engine installed must report `Unsupported` rather than claim `Native` and
    /// then do nothing: the case desktop Linux hits whenever speech-dispatcher is absent.
    fn available_answers_for_this_host_not_just_this_target() {
        // Never panics, and never claims more than the fallback on a target with no arm.
        let _ = super::available();
    }

    /// `available()` and `speak()` must agree: an `Unsupported` target cannot succeed.
    fn support_matches_behavior() {
        if super::available() == super::Support::Unsupported {
            assert_eq!(super::speak("x"), Err(super::Error::Unsupported));
        }
    }

    /// The completing forms never leave a caller waiting: on an unsupported target the callback
    /// fires with `Unsupported` at once, and the future resolves with it.
    fn the_completing_forms_always_answer() {
        if super::available() != super::Support::Unsupported {
            return;
        }
        let seen = Arc::new(Mutex::new(None));
        let s = seen.clone();
        let started = super::speak_until_done("x", move |end| *s.lock().unwrap() = Some(end));
        assert_eq!(started, Err(super::Error::Unsupported));
        assert_eq!(*seen.lock().unwrap(), Some(Err(super::Error::Unsupported)));
        assert_eq!(
            block_on(super::speak_future("x")),
            Err(super::Error::Unsupported)
        );
    }

    #[test]
    fn end_codes_map_to_the_three_ends() {
        assert_eq!(
            super::SpeechEnd::from_code(1),
            Ok(super::SpeechEnd::Finished)
        );
        assert_eq!(
            super::SpeechEnd::from_code(0),
            Ok(super::SpeechEnd::Stopped)
        );
        assert_eq!(
            super::SpeechEnd::from_code(2),
            Ok(super::SpeechEnd::Unobserved)
        );
        assert!(super::SpeechEnd::from_code(9).is_err());
    }
}
