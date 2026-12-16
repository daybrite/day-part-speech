<!--
Copyright © The Daybrite Project
SPDX-License-Identifier: CC-BY-SA-4.0
-->

# Changelog

## Unreleased

- Added `speak_tracked` and `supports_boundaries` for language-aware synthesis and native
  UTF-16 text positions on Apple platforms, Android, Windows and the web. A voice can omit timing
  events. The terminal callback still reports completion, interruption or failure.

- Added `speak_tracked_at_rate` for per-utterance speed. Linux subscribes to Dispatcher
  end/cancel notifications. Windows isolates events from an interrupted voice, whose
  stream numbers SAPI can reuse. Huawei cancels queued requests during engine startup.
- New: `speak_until_done` and `speak_future` report when an utterance ends, through the bridge's
  callback tier (day's `docs/bridge.md` "Callbacks"). `speak_native` now carries a
  `day_bridge::Done<i32>`; every arm completes it from its engine's own end-of-utterance event
  (`AVSpeechSynthesizerDelegate`, `UtteranceProgressListener`, SAPI's end-of-stream event,
  `SpeechSynthesisUtterance.onend` and Speech Dispatcher notifications).
- Changed: `stop` answers a pending `speak_future` with `SpeechEnd::Stopped`, on Apple even when
  the utterance had not started yet.
- Changed: the HarmonyOS arm is reached for the first time — the bridge gained its ArkTS half —
  and completes through Core Speech Kit's `SpeakListener`.
- Fixed: the Apple arm no longer blocks the caller. Its first `speak` brings up the synthesis
  service and loads a voice, which on a cold iOS Simulator took over thirty seconds on the UI
  thread; the engine work now runs on a serial queue, `speak` returns once it is queued, and
  an audio session that cannot be activated fails the `Done` instead of the call.
- Fixed: the Windows arm compiles again. It called `SpClearEvent`, an inline from `sphelper.h`,
  without including that header; it now releases each SAPI event's `lParam` itself, the same way.
- Needs day 0.4.3 or newer: `day-bridge` gained the callback tier and `day-async`.

## 0.1.0

The first release from its own repository. The crate moved out of `daybrite/day`
(`parts/day-part-speech`) with its history, and [docs/speech.md](docs/speech.md) came with it.

- Tested against day 0.4 at the revision in `demo/Cargo.lock`.
- New: the `demo/` app and its `dayscript/speech.yaml`, run by CI on macOS, the iOS Simulator,
  the Android emulator, headless WebKit, and the HarmonyOS emulator.
- Unchanged: `speak`, `stop`, `available`, and the seven arms.
