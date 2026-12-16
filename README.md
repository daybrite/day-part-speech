<!--
Copyright © The Daybrite Project
SPDX-License-Identifier: MPL-2.0
-->

# day-part-speech

Read text aloud with the platform’s speech engine.

[Day](https://daybrite.dev/docs/) is a Rust framework for building apps with native desktop and
mobile controls, plus HTML controls on the web.

Use a callback or future to observe completion, and stop speech explicitly when needed.
Use `speak_tracked_at_rate(text, language, rate, callback)` to choose the language
and voice speed (0.5 to 2.0, with 1.0 for normal speed). `speak_tracked` uses 1.0.
Apple, Android, Windows SAPI and Web Speech can report UTF-16 word positions.
Linux Speech Dispatcher and Huawei Core Speech Kit report completion and interruption.
OpenHarmony builds without Core Speech Kit report `Unsupported`.

## Use

Add `day-part-speech = "0.*"` to your app’s `[dependencies]`.
Follow the setup guide for platform requirements and initialization.

## Documentation

- [Setup and usage guide](https://daybrite.dev/docs/reference/speech/)
- [Rust API](https://docs.rs/day-part-speech/0.4.2/day_part_speech/)
- [Crates.io](https://crates.io/crates/day-part-speech)
- [Run the demo](demo/README.md)

[Source](https://github.com/daybrite/day-part-speech) · [MPL-2.0 license](https://github.com/daybrite/day-part-speech/blob/main/LICENSE)
