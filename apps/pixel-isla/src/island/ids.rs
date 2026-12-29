//! Message, timer, hotkey and toast key identifiers for the island.

use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::UI::WindowsAndMessaging::WM_APP;

pub const MSG_MORPH_DONE: u32 = WM_APP + 60;
pub const MSG_COVER: u32 = WM_APP + 61;
pub const MSG_MEDIA: u32 = WM_APP + 62;
pub const MSG_SPECTRUM: u32 = WM_APP + 63;
pub const MSG_BADGE: u32 = WM_APP + 64;
pub const MSG_AUDIO: u32 = WM_APP + 65;
pub const MSG_ACCESSORIES: u32 = WM_APP + 66;
pub const MSG_USAGE: u32 = WM_APP + 67;
pub const MSG_NOTIFICATIONS: u32 = WM_APP + 68;
pub const MSG_API: u32 = WM_APP + 69;
pub const MSG_PLAYER_AUDIO: u32 = WM_APP + 70;
pub const MSG_SCREENSHOT: u32 = WM_APP + 71;
pub const MSG_MIC: u32 = WM_APP + 72;
pub const MSG_DOWNLOADS: u32 = WM_APP + 73;
pub const MSG_BRIGHTNESS: u32 = WM_APP + 74;
pub const MSG_PRIVACY: u32 = WM_APP + 75;
pub const MSG_SCREENSHOT_CAPTURED: u32 = WM_APP + 76;
pub const MSG_CLIPBOARD: u32 = WM_APP + 77;
pub const MSG_RECORDER: u32 = WM_APP + 78;
pub const MSG_SNIP: u32 = WM_APP + 79;
pub const MSG_CONTROLS: u32 = WM_APP + 80;
pub const MSG_SHELF: u32 = WM_APP + 81;
pub const MSG_WIDGETS_NET: u32 = WM_APP + 82;
pub const MSG_LYRICS: u32 = WM_APP + 83;
pub const MSG_CALLS: u32 = WM_APP + 84;
pub const MSG_OBS: u32 = WM_APP + 85;
pub const MSG_CHAT: u32 = WM_APP + 86;
pub const MSG_CHAT_MOVED: u32 = WM_APP + 87;
pub const MSG_DESKTOP_MOVED: u32 = WM_APP + 88;
pub const MSG_DESKTOP_WHEEL: u32 = WM_APP + 89;
pub const MSG_DESKTOP_MENU: u32 = WM_APP + 90;
pub const MSG_DESKTOP_SHOWN: u32 = WM_APP + 91;
pub const MSG_EXPORT: u32 = WM_APP + 92;
pub const MSG_PHONE: u32 = WM_APP + 93;
pub const MSG_CALENDAR: u32 = WM_APP + 94;
pub const MSG_TODO_SAVE_FAILED: u32 = WM_APP + 95;
/// A lock key went down or up (`pixel_shell::lock_keys::read`).
pub const MSG_LOCKS: u32 = WM_APP + 96;
pub const MSG_LAST: u32 = MSG_LOCKS;

pub const TIMER_HOVER: usize = 1;
pub const TIMER_LEAVE: usize = 2;
pub const TIMER_TOAST: usize = 3;
pub const TIMER_CLOCK: usize = 4;
pub const TIMER_FULLSCREEN: usize = 5;
pub const TIMER_MORPH_FALLBACK: usize = 6;
pub const TIMER_TRIM: usize = 7;
pub const TIMER_COVER_RETRY: usize = 8;
pub const TIMER_SAVE_PANEL: usize = 9;
pub const TIMER_METAL: usize = 10;
pub const TIMER_FILE_DRAG: usize = 11;
pub const TIMER_SCREENS: usize = 12;
pub const TIMER_PROGRESS: usize = 20;
pub const TIMER_VOLUME_LABEL: usize = 21;
pub const TIMER_USAGE: usize = 30;
pub const TIMER_BLUETOOTH: usize = 31;
pub const TIMER_AGENTS: usize = 32;
#[allow(dead_code)]
pub const TIMER_RECORDING: usize = 33;
pub const TIMER_WIDGETS: usize = 34;
pub const TIMER_GAME_STRIP: usize = 35;
pub const TIMER_REMINDER: usize = 36;
pub const TIMER_WIDGETS_NET: usize = 37;
pub const TIMER_CALLS: usize = 38;
pub const TIMER_OBS: usize = 39;
pub const TIMER_CHAT: usize = 40;
pub const TIMER_DESKTOP: usize = 41;
pub const TIMER_RING: usize = 42;
pub const TIMER_EXPORT: usize = 43;
pub const TIMER_PHONE: usize = 44;

pub const HOTKEY_TOGGLE: i32 = 1;
pub const HOTKEY_PLAY_PAUSE: i32 = 2;
pub const HOTKEY_HIDE: i32 = 3;
pub const HOTKEY_SCREENSHOT: i32 = 4;
pub const HOTKEY_MIC_MUTE: i32 = 5;
pub const HOTKEY_COLOR_PICK: i32 = 6;
pub const HOTKEY_SCREEN_RECORD: i32 = 7;
pub const HOTKEY_NEXT_OUTPUT: i32 = 8;
pub const HOTKEY_DELETE_NOTICE: i32 = 9;
pub const HOTKEY_OBS_RECORD: i32 = 10;
pub const HOTKEY_OBS_STREAM: i32 = 11;
pub const HOTKEY_CHAT: i32 = 12;
pub const HOTKEY_TIMER: i32 = 13;
pub const HOTKEY_POWER_MODES: i32 = 14;
pub const HOTKEY_NEW_REMINDER: i32 = 15;
pub const HOTKEY_LAUNCHER_BASE: i32 = 20;

pub const KEY_VOLUME: u32 = 1;
pub const KEY_LOCK: u32 = 2;
pub const KEY_BLUETOOTH: u32 = 3;
pub const KEY_COPIED: u32 = 4;
pub const KEY_BRIGHTNESS: u32 = 5;
pub const KEY_MIC: u32 = 6;
pub const KEY_BATTERY: u32 = 7;
pub const KEY_DOWNLOAD: u32 = 8;
pub const KEY_COLOR_PICK: u32 = 9;
pub const KEY_REMINDER: u32 = 10;
pub const KEY_POMODORO: u32 = 11;
pub const KEY_AI: u32 = 0x100;
/// The persistent «an agent needs you» toast.
pub const KEY_AGENT: u32 = 0x200;
/// A chat message shown briefly in the island.
pub const KEY_CHAT: u32 = 0x300;
pub const KEY_NIGHT_LIGHT: u32 = 0x400;
pub const KEY_EXPORT: u32 = 0x500;
pub const KEY_PHONE: u32 = 0x600;
pub const KEY_TODO_SAVE_FAILED: u32 = 0x700;

static NEXT_NOTICE_KEY: AtomicU32 = AtomicU32::new(0x1000_0000);

pub fn next_notice_key() -> u32 {
    NEXT_NOTICE_KEY.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_timers_are_unique_and_reach_the_modules() {
        // The host keeps the timers below `TIMER_PROGRESS` and broadcasts the rest.
        let module_timers = [
            TIMER_PROGRESS,
            TIMER_VOLUME_LABEL,
            TIMER_USAGE,
            TIMER_BLUETOOTH,
            TIMER_AGENTS,
            TIMER_RECORDING,
            TIMER_WIDGETS,
            TIMER_GAME_STRIP,
            TIMER_REMINDER,
            TIMER_WIDGETS_NET,
            TIMER_CALLS,
            TIMER_OBS,
            TIMER_CHAT,
        ];
        assert_eq!(
            module_timers
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            module_timers.len()
        );
        assert!(module_timers.iter().all(|&id| id >= TIMER_PROGRESS));
    }

    #[test]
    fn island_messages_are_unique_and_in_their_range() {
        let all = [
            MSG_MORPH_DONE,
            MSG_COVER,
            MSG_MEDIA,
            MSG_SPECTRUM,
            MSG_BADGE,
            MSG_AUDIO,
            MSG_ACCESSORIES,
            MSG_USAGE,
            MSG_NOTIFICATIONS,
            MSG_API,
            MSG_PLAYER_AUDIO,
            MSG_SCREENSHOT,
            MSG_MIC,
            MSG_DOWNLOADS,
            MSG_BRIGHTNESS,
            MSG_PRIVACY,
            MSG_SCREENSHOT_CAPTURED,
            MSG_CLIPBOARD,
            MSG_RECORDER,
            MSG_SNIP,
            MSG_CONTROLS,
            MSG_SHELF,
            MSG_CALLS,
            MSG_OBS,
            MSG_CHAT,
            MSG_CHAT_MOVED,
            MSG_DESKTOP_MOVED,
            MSG_DESKTOP_WHEEL,
            MSG_DESKTOP_MENU,
            MSG_DESKTOP_SHOWN,
            MSG_EXPORT,
            MSG_PHONE,
            MSG_CALENDAR,
            MSG_TODO_SAVE_FAILED,
            MSG_LOCKS,
        ];
        assert!(all.iter().all(|id| (WM_APP + 60..=MSG_LAST).contains(id)));
        assert_eq!(
            all.iter().collect::<std::collections::BTreeSet<_>>().len(),
            all.len()
        );
        let (first, second) = (next_notice_key(), next_notice_key());
        assert!(first >= 0x1000_0000 && second != first);
    }
}
