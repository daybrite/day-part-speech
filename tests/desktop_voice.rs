// Copyright © The Daybrite Project
// SPDX-License-Identifier: MPL-2.0
//! Live desktop regression for SAPI stream-number reuse and Dispatcher queue acceptance.
//! Run in a desktop audio session with `cargo test --test desktop_voice -- --ignored`.
#![cfg(any(target_os = "windows", target_os = "linux"))]

use day_part_speech::{SpeechEnd, SpeechEvent, speak_tracked_at_rate, stop};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
fn pump() {
    use std::ffi::c_void;
    // SAPI posts notifications to the calling STA's Windows message loop.
    #[repr(C)]
    struct Message {
        hwnd: *mut c_void,
        id: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        point: [i32; 2],
        private: u32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn PeekMessageW(m: *mut Message, hwnd: *mut c_void, lo: u32, hi: u32, remove: u32) -> i32;
        fn TranslateMessage(m: *const Message) -> i32;
        fn DispatchMessageW(m: *const Message) -> isize;
    }
    let mut msg = std::mem::MaybeUninit::uninit();
    // SAFETY: a successful PeekMessageW initialized the MSG passed to the other two functions.
    unsafe {
        while PeekMessageW(msg.as_mut_ptr(), std::ptr::null_mut(), 0, 0, 1) != 0 {
            TranslateMessage(msg.as_ptr());
            DispatchMessageW(msg.as_ptr());
        }
    }
}

fn speak(text: &str, rate: f32) -> mpsc::Receiver<SpeechEvent> {
    let (send, receive) = mpsc::channel();
    speak_tracked_at_rate(text, "en-US", rate, move |event| send.send(event).unwrap()).unwrap();
    receive
}

fn observe(receive: &mpsc::Receiver<SpeechEvent>, expected: SpeechEnd) -> Vec<u32> {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut positions = Vec::new();
    loop {
        #[cfg(target_os = "windows")]
        pump();
        assert!(Instant::now() < deadline, "voice never finished");
        match receive.recv_timeout(Duration::from_millis(10)) {
            Ok(SpeechEvent::Boundary(position)) => positions.push(position),
            Ok(SpeechEvent::End(end)) => {
                assert_eq!(end.unwrap(), expected);
                return positions;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("missing terminal event"),
        }
    }
}

#[test]
#[ignore = "requires a real voice and desktop audio session"]
fn replacement_stop_word_positions_and_rate() {
    let first = speak("This utterance will be replaced.", 1.0);
    let second = speak("This utterance will be stopped.", 1.0);
    stop();
    // Start a third utterance immediately, before the first two engine events are drained.
    let text = "Read 🙂 this page of the open book, then turn the page.";
    let start = Instant::now();
    let third = speak(text, 0.5);
    observe(&first, SpeechEnd::Stopped);
    observe(&second, SpeechEnd::Stopped);
    let positions = observe(&third, SpeechEnd::Finished);
    let slow = start.elapsed();
    if day_part_speech::supports_boundaries() && !positions.is_empty() {
        assert!(
            positions.contains(&8),
            "expected UTF-16 position following emoji"
        );
    }
    let start = Instant::now();
    observe(&speak(text, 2.0), SpeechEnd::Finished);
    assert!(
        slow > start.elapsed().mul_f32(1.2),
        "rate did not affect playback duration"
    );
}
