//! User-facing dock text. The language follows
//! the Windows display language unless the user overrides it in Settings.
//! `&` marks the menu access key.

use std::sync::atomic::{AtomicU8, Ordering};

use pixel_config::Language;
use pixel_shell::system::{UiLanguage, ui_language};

mod ar;
mod bn;
mod en;
mod es;
mod fr;
mod hi;
mod pt;
mod zh;

/// What an agent session is doing, in words ({file} and {name} are filled in).
pub struct Activity {
    pub working: &'static str,
    pub thinking: &'static str,
    pub finished: &'static str,
    pub denied: &'static str,
    pub needs_permission: &'static str,
    pub command: &'static str,
    pub reading_file: &'static str,
    pub reading: &'static str,
    pub editing_file: &'static str,
    pub editing: &'static str,
    pub searching: &'static str,
    pub using: &'static str,
    pub allow_edit: &'static str,
    pub allow_command: &'static str,
    pub allow_read: &'static str,
    pub allow_search: &'static str,
    pub allow_tool: &'static str,
    pub allow_action: &'static str,
}

/// Localized strings for the custom Start menu (`bar/start_menu.rs`).
pub struct StartStrings {
    pub kind_app: &'static str,
    pub kind_setting: &'static str,
    pub kind_file: &'static str,
    pub power_sleep: &'static str,
    pub power_lock: &'static str,
    pub power_sign_out: &'static str,
    pub power_restart: &'static str,
    pub power_shut_down: &'static str,
    pub search_placeholder: &'static str,
    pub best_match: &'static str,
    pub group_apps: &'static str,
    pub group_settings: &'static str,
    pub group_files: &'static str,
    pub search_group: &'static str,
    /// `{q}` is the user's query.
    pub search_web: &'static str,
    /// `{q}` is the user's query.
    pub search_files: &'static str,
    pub pinned: &'static str,
    pub all_apps: &'static str,
    pub back: &'static str,
    pub pin_to_start: &'static str,
    pub unpin_from_start: &'static str,
    pub uninstall: &'static str,
    pub new_folder: &'static str,
    /// The name a new folder starts with.
    pub folder: &'static str,
    pub rename: &'static str,
    pub ungroup: &'static str,
    pub remove_from_folder: &'static str,
    pub default_user: &'static str,
    /// Matches `bar::start_menu::BUILTIN_SETTINGS_URIS` in order.
    pub settings_names: [&'static str; 24],
    /// Matches `bar::start_menu::BUILTIN_APP_EXES` in order.
    pub builtin_apps: [&'static str; 7],
}

/// Localized strings for the Calls island tab (`island/modules/calls.rs`).
pub struct CallsStrings {
    pub meeting_default: &'static str,
    /// `{m}` is minutes.
    pub in_minutes: &'static str,
    /// `{h}` is hours, `{m}` is zero-padded minutes.
    pub in_hours_minutes: &'static str,
    pub camera_close: &'static str,
    pub camera_check: &'static str,
    pub camera_opening: &'static str,
    pub camera_none: &'static str,
    pub camera_unavailable: &'static str,
    pub audio_output: &'static str,
    pub microphone: &'static str,
    pub mic_muted: &'static str,
    pub mic_active: &'static str,
    pub click_to_unmute: &'static str,
    pub click_to_mute: &'static str,
    /// `{time}` is elapsed duration.
    pub in_call: &'static str,
    pub ready_for_calls: &'static str,
    pub subtitle_in_call: &'static str,
    pub subtitle_ready: &'static str,
    pub test_speak: &'static str,
    pub test_no_access: &'static str,
    pub test_button: &'static str,
}

/// Localized strings for the Widgets island tab (`island/modules/widgets.rs`).
pub struct WidgetsStrings {
    pub error: &'static str,
    pub reminder: &'static str,
    pub focus_done: &'static str,
    /// `{m}` is minutes.
    pub break_starts: &'static str,
    pub break_done: &'static str,
    /// `{m}` is minutes.
    pub back_to_focus: &'static str,
    pub reminder_in_15m: &'static str,
    pub reminder_in_1h: &'static str,
    pub reminder_tomorrow: &'static str,
    pub reminders_title: &'static str,
    pub reminders_empty: &'static str,
    pub btn_15m: &'static str,
    pub btn_1h: &'static str,
    pub btn_tomorrow: &'static str,
    pub btn_close: &'static str,
    /// `{n}` is ISO week number.
    pub week_num: &'static str,
    pub focus: &'static str,
    pub focus_timer: &'static str,
    /// `{h}` and `{l}` are the temperatures of the day.
    pub high_low: &'static str,
    pub focus_paused: &'static str,
    pub break_label: &'static str,
    pub no_data: &'static str,
    pub todos_title: &'static str,
    pub todos_empty: &'static str,
    pub todos_save_failed: &'static str,
    pub note_title: &'static str,
    pub note_empty: &'static str,
    pub countdown_title: &'static str,
    /// `{d}` is non-negative days.
    pub countdown_days: &'static str,
    /// `{d}` is positive days in the past.
    pub countdown_ago: &'static str,
    pub countdown_pick_date: &'static str,
    pub period_day: &'static str,
    pub period_week: &'static str,
    pub period_month: &'static str,
    pub period_year: &'static str,
    pub batteries_title: &'static str,
    pub battery_ac: &'static str,
    pub ping_title: &'static str,
    pub ping_no_host: &'static str,
    pub ping_no_reply: &'static str,
    pub prices_title: &'static str,
    pub prices_no_symbols: &'static str,
    pub currency_title: &'static str,
    pub currency_no_pairs: &'static str,
    pub sites_title: &'static str,
    pub sites_no_sites: &'static str,
    pub offline: &'static str,
    pub sun_moon_title: &'static str,
    pub photos_title: &'static str,
    pub photos_pick_folder: &'static str,
    pub photos_empty: &'static str,
    /// `{n}` is photo count.
    pub photos_count: &'static str,
    pub screen_time_title: &'static str,
    pub game_time_title: &'static str,
    pub air_quality_title: &'static str,
    pub music_cover_title: &'static str,
    pub vinyl_title: &'static str,
    pub widget_fallback: &'static str,
    pub event_now: &'static str,
    /// Single-letter or short weekday initials, Monday first.
    pub weekday_initials: [&'static str; 7],
}

#[allow(dead_code)]
pub struct Strings {
    pub open: &'static str,
    pub new_window: &'static str,
    pub keep_in_dock: &'static str,
    pub show_in_explorer: &'static str,
    pub quit_app: &'static str,
    pub end_task: &'static str,
    pub end_task_failed: &'static str,
    pub empty_bin: &'static str,
    pub turn_hiding_on: &'static str,
    pub turn_hiding_off: &'static str,
    pub quit_dock: &'static str,
    pub start: &'static str,
    pub remove: &'static str,
    pub close_window: &'static str,
    pub ungroup: &'static str,
    pub settings: &'static str,
    pub run_as_admin: &'static str,
    pub show_desktop: &'static str,
    pub task_manager: &'static str,
    pub taskbar_settings: &'static str,
    pub usage_title: &'static str,
    pub usage_refresh: &'static str,
    pub usage_refreshing: &'static str,
    pub usage_sign_in: &'static str,
    pub usage_claude_sign_in: &'static str,
    pub usage_unavailable: &'static str,
    pub usage_loading: &'static str,
    pub usage_stale: &'static str,
    pub usage_resets: &'static str,
    pub usage_updated: &'static str,
    pub usage_used: &'static str,
    /// `{name}` is the provider.
    pub usage_almost_out: &'static str,
    /// The alert's long phrases: `{time}` is HH:MM, `{day}` a short weekday.
    pub usage_back_today_long: &'static str,
    pub usage_back_tomorrow_long: &'static str,
    pub usage_back_day_long: &'static str,
    /// The short return phrase, drawn as a prefix and a date/time.
    pub usage_back: &'static str,
    pub usage_back_today: &'static str,
    pub usage_back_tomorrow: &'static str,
    pub usage_back_day: &'static str,
    pub usage_weekly: &'static str,
    /// Monday first.
    pub weekdays_short: [&'static str; 7],
    pub media_title: &'static str,
    pub media_no_output: &'static str,
    pub media_no_progress: &'static str,
    pub folder_empty: &'static str,
    pub folder_unavailable: &'static str,
    pub change_folder: &'static str,
    pub remove_from_dock: &'static str,
    pub shell_operation_failed: &'static str,
    pub keyboard_settings: &'static str,
    pub keyboard: &'static str,
    pub jump_pinned: &'static str,
    pub jump_frequent: &'static str,
    pub jump_recent: &'static str,
    pub jump_tasks: &'static str,
    pub island_muted: &'static str,
    pub island_caps_on: &'static str,
    pub island_caps_off: &'static str,
    pub island_num_on: &'static str,
    pub island_num_off: &'static str,
    pub island_scroll_on: &'static str,
    pub island_scroll_off: &'static str,
    pub island_connected: &'static str,
    pub island_disconnected: &'static str,
    pub island_notice: &'static str,
    pub island_history_empty: &'static str,
    pub island_history_empty_hint: &'static str,
    pub island_history_clear: &'static str,
    pub island_no_identity: &'static str,
    pub island_no_identity_hint: &'static str,
    pub island_access_denied: &'static str,
    pub island_now: &'static str,
    pub island_minutes: &'static str,
    pub island_hours: &'static str,
    pub island_days: &'static str,
    pub island_limits_empty: &'static str,
    pub bar_pin: &'static str,
    pub bar_unpin: &'static str,
    pub bar_close_window: &'static str,
    pub bar_close_all: &'static str,
    pub bar_restore_taskbar: &'static str,
    pub bar_open_file_location: &'static str,
    pub bar_tip_start: &'static str,
    pub bar_tip_hidden_icons: &'static str,
    pub bar_tip_more_apps: &'static str,
    pub bar_tip_notifications: &'static str,
    pub bar_tip_ethernet: &'static str,
    pub bar_tip_wifi: &'static str,
    pub bar_tip_offline: &'static str,
    pub bar_tip_volume: &'static str,
    pub bar_limits_title: &'static str,
    pub bar_limits_no_data: &'static str,
    /// `{time}` is HH:MM.
    pub bar_limits_today: &'static str,
    /// `{n}` is minutes.
    pub bar_limits_ago_min: &'static str,
    /// `{n}` is hours.
    pub bar_limits_ago_hours: &'static str,
    pub bar_weather_loading: &'static str,
    pub bar_weather_no_data: &'static str,
    pub bar_weather_no_city: &'static str,
    pub weather_clear: &'static str,
    pub weather_cloudy: &'static str,
    pub weather_fog: &'static str,
    pub weather_rain: &'static str,
    pub weather_snow: &'static str,
    pub weather_thunderstorm: &'static str,
    pub island_copied: &'static str,
    pub island_screenshot_saved: &'static str,
    pub island_in_folder: &'static str,
    pub island_mic_muted: &'static str,
    pub island_mic_unmuted: &'static str,
    pub island_battery_charging: &'static str,
    pub island_battery_unplugged: &'static str,
    pub island_battery_low: &'static str,
    pub island_download_done: &'static str,
    pub island_downloading: &'static str,
    pub island_no_events_today: &'static str,
    pub agent_needs_you: &'static str,
    pub agent_finished_title: &'static str,
    pub agent_chip_needs: &'static str,
    pub agent_chip_working: &'static str,
    pub agent_chip_done: &'static str,
    /// The same chip when exactly one session is done.
    pub agent_chip_done_one: &'static str,
    pub activity: Activity,
    pub agent_clear: &'static str,
    pub agent_done_just_now: &'static str,
    pub agent_done_ago: &'static str,
    pub months_short: [&'static str; 12],
    pub island_date_fmt: &'static str,
    pub bar_drop_unsupported: &'static str,
    pub tray_no_hidden_icons: &'static str,
    pub weather_my_location: &'static str,
    /// 8 lunar phases starting at new moon.
    pub moon_phases: [&'static str; 8],
    pub start_menu: StartStrings,
    pub calls: CallsStrings,
    pub widgets: WidgetsStrings,
}

pub fn bluetooth_devices(
    language: Language,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match language {
        Language::Es => (
            "Dispositivos Bluetooth",
            "Sin conectar",
            "Conectado",
            "Mando DualSense",
        ),
        Language::Fr => (
            "Appareils Bluetooth",
            "Non connecté",
            "Connecté",
            "Manette DualSense",
        ),
        Language::Pt => (
            "Dispositivos Bluetooth",
            "Desconectado",
            "Conectado",
            "Comando DualSense",
        ),
        Language::Zh => ("蓝牙设备", "未连接", "已连接", "DualSense 手柄"),
        Language::Hi => ("ब्लूटूथ डिवाइस", "कनेक्ट नहीं है", "कनेक्ट है", "DualSense कंट्रोलर"),
        Language::Ar => ("أجهزة Bluetooth", "غير متصل", "متصل", "وحدة تحكم DualSense"),
        Language::Bn => ("ব্লুটুথ ডিভাইস", "সংযুক্ত নয়", "সংযুক্ত", "DualSense কন্ট্রোলার"),
        Language::Auto | Language::En => (
            "Bluetooth devices",
            "Disconnected",
            "Connected",
            "DualSense controller",
        ),
    }
}

/// 0 = not chosen yet (follow Windows). Nonzero values identify static catalogs.
static LANGUAGE: AtomicU8 = AtomicU8::new(0);

pub fn set_language(language: Language) {
    let chosen = match language {
        Language::Auto => ui_language(),
        Language::Es => UiLanguage::Spanish,
        Language::En => UiLanguage::English,
        Language::Fr => UiLanguage::French,
        Language::Zh => UiLanguage::Chinese,
        Language::Hi => UiLanguage::Hindi,
        Language::Ar => UiLanguage::Arabic,
        Language::Bn => UiLanguage::Bengali,
        Language::Pt => UiLanguage::Portuguese,
    };
    let stored = match chosen {
        UiLanguage::Spanish => 1,
        UiLanguage::English => 2,
        UiLanguage::French => 3,
        UiLanguage::Chinese => 4,
        UiLanguage::Hindi => 5,
        UiLanguage::Arabic => 6,
        UiLanguage::Bengali => 7,
        UiLanguage::Portuguese => 8,
    };
    LANGUAGE.store(stored, Ordering::Relaxed);
}

fn chosen_language() -> u8 {
    let language = LANGUAGE.load(Ordering::Relaxed);
    if language == 0 {
        set_language(Language::Auto);
        LANGUAGE.load(Ordering::Relaxed)
    } else {
        language
    }
}

pub fn text() -> &'static Strings {
    match chosen_language() {
        1 => &es::TEXT,
        3 => &fr::TEXT,
        4 => &zh::TEXT,
        5 => &hi::TEXT,
        6 => &ar::TEXT,
        7 => &bn::TEXT,
        8 => &pt::TEXT,
        _ => &en::TEXT,
    }
}

/// The catalog for one language, so tests do not depend on the global choice.
#[cfg(test)]
pub(crate) fn text_in(language: Language) -> &'static Strings {
    match language {
        Language::Es => &es::TEXT,
        Language::Fr => &fr::TEXT,
        Language::Zh => &zh::TEXT,
        Language::Hi => &hi::TEXT,
        Language::Ar => &ar::TEXT,
        Language::Bn => &bn::TEXT,
        Language::Pt => &pt::TEXT,
        Language::Auto | Language::En => &en::TEXT,
    }
}

/// Two-letter ISO 639-1 code for the active language (e.g. `"es"`, `"en"`).
#[must_use]
pub fn language_code() -> &'static str {
    match chosen_language() {
        1 => "es",
        3 => "fr",
        4 => "zh",
        5 => "hi",
        6 => "ar",
        7 => "bn",
        8 => "pt",
        _ => "en",
    }
}

/// The language the text is in, never `Auto`.
pub fn language() -> Language {
    match chosen_language() {
        1 => Language::Es,
        3 => Language::Fr,
        4 => Language::Zh,
        5 => Language::Hi,
        6 => Language::Ar,
        7 => Language::Bn,
        8 => Language::Pt,
        _ => Language::En,
    }
}

/// The active language as a `pixel_shell::system::UiLanguage` (e.g. for date formatting).
pub fn ui_language_active() -> UiLanguage {
    match chosen_language() {
        1 => UiLanguage::Spanish,
        3 => UiLanguage::French,
        4 => UiLanguage::Chinese,
        5 => UiLanguage::Hindi,
        6 => UiLanguage::Arabic,
        7 => UiLanguage::Bengali,
        8 => UiLanguage::Portuguese,
        _ => UiLanguage::English,
    }
}

/// Strings for Tanda D tabs (Shelf, Clipboard, Quick Controls, Launcher).
#[allow(dead_code)]
pub struct TandaDText {
    pub shelf_title: &'static str,
    pub shelf_file_one: &'static str,
    pub shelf_files_many: &'static str,
    pub shelf_drop_title: &'static str,
    pub shelf_drop_release: &'static str,
    pub shelf_drop_hint: &'static str,
    pub shelf_copy_failed: &'static str,
    pub clip_all: &'static str,
    pub clip_text: &'static str,
    pub clip_links: &'static str,
    pub clip_images: &'static str,
    pub clip_files: &'static str,
    pub clip_pinned: &'static str,
    pub clip_snippets: &'static str,
    pub clip_clear: &'static str,
    pub clip_kind_image: &'static str,
    pub clip_kind_color: &'static str,
    pub clip_kind_link: &'static str,
    pub clip_kind_text: &'static str,
    pub clip_kind_code: &'static str,
    pub clip_kind_file: &'static str,
    pub clip_chars: &'static str,
    pub clip_copy_ocr: &'static str,
    pub clip_empty: &'static str,
    pub clip_snippets_empty: &'static str,
    pub clip_snippets_hint: &'static str,
    pub clip_copied_check: &'static str,
    pub ctrl_na: &'static str,
    pub ctrl_muted: &'static str,
    pub ctrl_wifi: &'static str,
    pub ctrl_bluetooth: &'static str,
    pub ctrl_night_light: &'static str,
    pub ctrl_focus: &'static str,
    pub ctrl_mute: &'static str,
    pub ctrl_sound_on: &'static str,
    pub ctrl_sound: &'static str,
    pub ctrl_on: &'static str,
    pub ctrl_off: &'static str,
    pub ctrl_power_battery: &'static str,
    pub ctrl_power_balanced: &'static str,
    pub ctrl_power_performance: &'static str,
    pub ctrl_win_settings: &'static str,
    pub ctrl_done: &'static str,
    pub ctrl_wifi_hint: &'static str,
    pub ctrl_bt_hint: &'static str,
    pub ctrl_night_strength: &'static str,
    pub launch_capture: &'static str,
    pub launch_snip: &'static str,
    pub launch_record: &'static str,
    pub launch_stop: &'static str,
    pub launch_add: &'static str,
    pub launch_tab_captures: &'static str,
    pub launch_tab_snips: &'static str,
    pub launch_tab_recordings: &'static str,
    pub launch_take_capture: &'static str,
    pub launch_take_snip: &'static str,
    pub launch_start_record: &'static str,
    pub launch_empty_captures: &'static str,
    pub launch_empty_snips: &'static str,
    pub launch_empty_recordings: &'static str,
    pub launch_recording_saved: &'static str,
    pub launch_recording_title: &'static str,
    pub launch_recording_no_dir: &'static str,
    pub launch_recording_error: &'static str,
    pub launch_recording_no_mic: &'static str,
    pub launch_recording_max_duration: &'static str,
    pub launch_recording_low_disk: &'static str,
    pub launch_snip_saved: &'static str,
    pub launch_snip_error: &'static str,
    pub launch_snip_no_dir: &'static str,
    pub launch_color_copied: &'static str,
    pub launch_copy: &'static str,
    pub launch_folder: &'static str,
    pub launch_open: &'static str,
    pub web_add_site: &'static str,
    pub web_add_site_hint: &'static str,
}

/// Strings for desktop widgets, night light alert, export progress, and phone share.
pub struct TandaH {
    pub desk_size: &'static str,
    pub desk_small: &'static str,
    pub desk_normal: &'static str,
    pub desk_large: &'static str,
    pub desk_huge: &'static str,
    pub desk_color: &'static str,
    pub tint_glass: &'static str,
    pub tint_dark: &'static str,
    pub tint_blue: &'static str,
    pub tint_violet: &'static str,
    pub tint_green: &'static str,
    pub tint_orange: &'static str,
    pub tint_red: &'static str,
    pub tint_clear: &'static str,
    pub desk_lock: &'static str,
    pub desk_remove: &'static str,
    pub night_title: &'static str,
    pub night_body: &'static str,
    pub exporting: &'static str,
    pub export_done: &'static str,
    pub phone_scan: &'static str,
    pub phone_same_wifi: &'static str,
    pub phone_close: &'static str,
    pub phone_expires: &'static str,
    pub phone_got_files: &'static str,
    pub phone_got_text: &'static str,
    pub phone_no_network: &'static str,
    pub phone_public_network: &'static str,
    pub phone_button: &'static str,
    pub phone_page: pixel_core::island::phone::PageText,
}

/// Strings for the bar extra widgets tooltips (`bar/extras.rs`).
pub struct ExtrasLabels {
    pub timer_focus: &'static str,
    pub timer_break: &'static str,
    pub timer_paused: &'static str,
    pub mic_muted: &'static str,
    pub mic_live: &'static str,
    pub mic_in_use: &'static str,
    pub mic_missing: &'static str,
    pub storage_free: &'static str,
    pub trash_empty: &'static str,
    pub trash_items: &'static str,
    pub github_loading: &'static str,
    pub github_today: &'static str,
    pub github_streak: &'static str,
    pub devices_none: &'static str,
    pub gif_click: &'static str,
    pub followers: &'static str,
    pub views: &'static str,
    pub social_today: &'static str,
    pub social_loading: &'static str,
}

pub fn tanda_h() -> &'static TandaH {
    tanda_h_in(language())
}

pub fn tanda_h_in(lang: Language) -> &'static TandaH {
    match lang {
        Language::Es => &es::TANDA_H,
        Language::Fr => &fr::TANDA_H,
        Language::Zh => &zh::TANDA_H,
        Language::Hi => &hi::TANDA_H,
        Language::Ar => &ar::TANDA_H,
        Language::Bn => &bn::TANDA_H,
        Language::Pt => &pt::TANDA_H,
        Language::Auto | Language::En => &en::TANDA_H,
    }
}

pub fn extras_in(lang: Language) -> &'static ExtrasLabels {
    match lang {
        Language::Es => &es::EXTRAS,
        Language::Fr => &fr::EXTRAS,
        Language::Zh => &zh::EXTRAS,
        Language::Hi => &hi::EXTRAS,
        Language::Ar => &ar::EXTRAS,
        Language::Bn => &bn::EXTRAS,
        Language::Pt => &pt::EXTRAS,
        Language::Auto | Language::En => &en::EXTRAS,
    }
}

pub fn tanda_d() -> &'static TandaDText {
    tanda_d_in(language())
}

pub fn tanda_d_in(lang: Language) -> &'static TandaDText {
    match lang {
        Language::Es => &es::TANDA_D,
        Language::Fr => &fr::TANDA_D,
        Language::Zh => &zh::TANDA_D,
        Language::Hi => &hi::TANDA_D,
        Language::Ar => &ar::TANDA_D,
        Language::Bn => &bn::TANDA_D,
        Language::Pt => &pt::TANDA_D,
        Language::Auto | Language::En => &en::TANDA_D,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spanish_and_english_island_texts_match_the_spec() {
        let (es, en) = (text_in(Language::Es), text_in(Language::En));
        assert_eq!((es.island_muted, en.island_muted), ("Silencio", "Muted"));
        assert_eq!(
            (es.island_caps_on, es.island_caps_off),
            ("Bloq Mayús activado", "Bloq Mayús desactivado")
        );
        assert_eq!(
            (es.island_minutes, es.island_hours, es.island_days),
            ("{n} min", "{n} h", "{n} d")
        );
        assert_eq!(es.island_history_empty, "Nada todavía");
        assert_eq!(
            en.island_no_identity_hint,
            "Windows' notices still need a permission."
        );
    }

    #[test]
    fn the_agent_chips_are_translated_in_every_language_in_singular_too() {
        let english = en::TEXT.agent_chip_done_one;
        for (name, catalog) in [
            ("es", &es::TEXT),
            ("fr", &fr::TEXT),
            ("zh", &zh::TEXT),
            ("hi", &hi::TEXT),
            ("ar", &ar::TEXT),
            ("bn", &bn::TEXT),
            ("pt", &pt::TEXT),
        ] {
            assert_ne!(catalog.agent_chip_done_one, english, "{name}");
            assert_ne!(catalog.agent_chip_done, en::TEXT.agent_chip_done, "{name}");
            // What an agent asks for, and when a limit comes back.
            let (ours, theirs) = (&catalog.activity, &en::TEXT.activity);
            for (ours, theirs) in [
                (ours.working, theirs.working),
                (ours.needs_permission, theirs.needs_permission),
                (ours.allow_edit, theirs.allow_edit),
                (ours.allow_command, theirs.allow_command),
                (ours.allow_tool, theirs.allow_tool),
                (catalog.usage_almost_out, en::TEXT.usage_almost_out),
                (catalog.usage_back, en::TEXT.usage_back),
                (catalog.usage_weekly, en::TEXT.usage_weekly),
            ] {
                assert_ne!(ours, theirs, "{name}");
                for mark in ["{name}", "{file}", "{time}"] {
                    assert_eq!(ours.contains(mark), theirs.contains(mark), "{name}: {ours}");
                }
            }
        }
        assert_eq!(es::TEXT.agent_chip_done_one, "listo");
    }

    #[test]
    fn all_eight_languages_have_non_empty_strings_and_tanda_d_translations() {
        const ALL: [(&str, Language); 8] = [
            ("es", Language::Es),
            ("en", Language::En),
            ("fr", Language::Fr),
            ("zh", Language::Zh),
            ("hi", Language::Hi),
            ("ar", Language::Ar),
            ("bn", Language::Bn),
            ("pt", Language::Pt),
        ];

        let en_tanda = tanda_d_in(Language::En);
        let es_text = text_in(Language::Es);

        for (code, lang) in ALL {
            let s = text_in(lang);
            let td = tanda_d_in(lang);

            let scalar_fields: [(&str, &str); 102] = [
                ("bar_drop_unsupported", s.bar_drop_unsupported),
                ("tray_no_hidden_icons", s.tray_no_hidden_icons),
                ("weather_my_location", s.weather_my_location),
                ("start.kind_app", s.start_menu.kind_app),
                ("start.kind_setting", s.start_menu.kind_setting),
                ("start.kind_file", s.start_menu.kind_file),
                ("start.power_sleep", s.start_menu.power_sleep),
                ("start.power_lock", s.start_menu.power_lock),
                ("start.power_sign_out", s.start_menu.power_sign_out),
                ("start.power_restart", s.start_menu.power_restart),
                ("start.power_shut_down", s.start_menu.power_shut_down),
                ("start.search_placeholder", s.start_menu.search_placeholder),
                ("start.best_match", s.start_menu.best_match),
                ("start.group_apps", s.start_menu.group_apps),
                ("start.group_settings", s.start_menu.group_settings),
                ("start.group_files", s.start_menu.group_files),
                ("start.search_group", s.start_menu.search_group),
                ("start.search_web", s.start_menu.search_web),
                ("start.search_files", s.start_menu.search_files),
                ("start.pinned", s.start_menu.pinned),
                ("start.all_apps", s.start_menu.all_apps),
                ("start.back", s.start_menu.back),
                ("start.pin_to_start", s.start_menu.pin_to_start),
                ("start.unpin_from_start", s.start_menu.unpin_from_start),
                ("start.uninstall", s.start_menu.uninstall),
                ("start.new_folder", s.start_menu.new_folder),
                ("start.folder", s.start_menu.folder),
                ("start.rename", s.start_menu.rename),
                ("start.ungroup", s.start_menu.ungroup),
                ("start.remove_from_folder", s.start_menu.remove_from_folder),
                ("start.default_user", s.start_menu.default_user),
                ("calls.meeting_default", s.calls.meeting_default),
                ("calls.in_minutes", s.calls.in_minutes),
                ("calls.in_hours_minutes", s.calls.in_hours_minutes),
                ("calls.camera_close", s.calls.camera_close),
                ("calls.camera_check", s.calls.camera_check),
                ("calls.camera_opening", s.calls.camera_opening),
                ("calls.camera_none", s.calls.camera_none),
                ("calls.camera_unavailable", s.calls.camera_unavailable),
                ("calls.audio_output", s.calls.audio_output),
                ("calls.microphone", s.calls.microphone),
                ("calls.mic_muted", s.calls.mic_muted),
                ("calls.mic_active", s.calls.mic_active),
                ("calls.click_to_unmute", s.calls.click_to_unmute),
                ("calls.click_to_mute", s.calls.click_to_mute),
                ("calls.in_call", s.calls.in_call),
                ("calls.ready_for_calls", s.calls.ready_for_calls),
                ("calls.subtitle_in_call", s.calls.subtitle_in_call),
                ("calls.subtitle_ready", s.calls.subtitle_ready),
                ("calls.test_speak", s.calls.test_speak),
                ("calls.test_no_access", s.calls.test_no_access),
                ("calls.test_button", s.calls.test_button),
                ("widgets.error", s.widgets.error),
                ("widgets.reminder", s.widgets.reminder),
                ("widgets.focus_done", s.widgets.focus_done),
                ("widgets.break_starts", s.widgets.break_starts),
                ("widgets.break_done", s.widgets.break_done),
                ("widgets.back_to_focus", s.widgets.back_to_focus),
                ("widgets.reminder_in_15m", s.widgets.reminder_in_15m),
                ("widgets.reminder_in_1h", s.widgets.reminder_in_1h),
                ("widgets.reminder_tomorrow", s.widgets.reminder_tomorrow),
                ("widgets.reminders_title", s.widgets.reminders_title),
                ("widgets.reminders_empty", s.widgets.reminders_empty),
                ("widgets.btn_15m", s.widgets.btn_15m),
                ("widgets.btn_1h", s.widgets.btn_1h),
                ("widgets.btn_tomorrow", s.widgets.btn_tomorrow),
                ("widgets.btn_close", s.widgets.btn_close),
                ("widgets.week_num", s.widgets.week_num),
                ("widgets.focus", s.widgets.focus),
                ("widgets.focus_timer", s.widgets.focus_timer),
                ("widgets.high_low", s.widgets.high_low),
                ("widgets.focus_paused", s.widgets.focus_paused),
                ("widgets.break_label", s.widgets.break_label),
                ("widgets.no_data", s.widgets.no_data),
                ("widgets.todos_title", s.widgets.todos_title),
                ("widgets.todos_empty", s.widgets.todos_empty),
                ("widgets.todos_save_failed", s.widgets.todos_save_failed),
                ("widgets.note_title", s.widgets.note_title),
                ("widgets.note_empty", s.widgets.note_empty),
                ("widgets.countdown_title", s.widgets.countdown_title),
                ("widgets.countdown_days", s.widgets.countdown_days),
                ("widgets.countdown_ago", s.widgets.countdown_ago),
                ("widgets.countdown_pick_date", s.widgets.countdown_pick_date),
                ("widgets.period_day", s.widgets.period_day),
                ("widgets.period_week", s.widgets.period_week),
                ("widgets.period_month", s.widgets.period_month),
                ("widgets.period_year", s.widgets.period_year),
                ("widgets.batteries_title", s.widgets.batteries_title),
                ("widgets.battery_ac", s.widgets.battery_ac),
                ("widgets.ping_title", s.widgets.ping_title),
                ("widgets.ping_no_host", s.widgets.ping_no_host),
                ("widgets.ping_no_reply", s.widgets.ping_no_reply),
                ("widgets.prices_title", s.widgets.prices_title),
                ("widgets.prices_no_symbols", s.widgets.prices_no_symbols),
                ("widgets.currency_title", s.widgets.currency_title),
                ("widgets.currency_no_pairs", s.widgets.currency_no_pairs),
                ("widgets.sites_title", s.widgets.sites_title),
                ("widgets.sites_no_sites", s.widgets.sites_no_sites),
                ("widgets.offline", s.widgets.offline),
                ("widgets.sun_moon_title", s.widgets.sun_moon_title),
                ("widgets.photos_title", s.widgets.photos_title),
                ("widgets.screen_time_title", s.widgets.screen_time_title),
            ];
            for (field, val) in scalar_fields {
                assert!(!val.trim().is_empty(), "{code}: empty field {field}");
            }
            for (i, v) in s.moon_phases.iter().enumerate() {
                assert!(!v.trim().is_empty(), "{code}: empty moon_phases[{i}]");
            }
            for (i, v) in s.start_menu.settings_names.iter().enumerate() {
                assert!(!v.trim().is_empty(), "{code}: empty settings_names[{i}]");
            }
            for (i, v) in s.start_menu.builtin_apps.iter().enumerate() {
                assert!(!v.trim().is_empty(), "{code}: empty builtin_apps[{i}]");
            }
            assert!(!s.widgets.photos_pick_folder.trim().is_empty(), "{code}");
            assert!(!s.widgets.photos_empty.trim().is_empty(), "{code}");
            assert!(!s.widgets.photos_count.trim().is_empty(), "{code}");
            assert!(!s.widgets.game_time_title.trim().is_empty(), "{code}");
            assert!(!s.widgets.air_quality_title.trim().is_empty(), "{code}");
            assert!(!s.widgets.music_cover_title.trim().is_empty(), "{code}");
            assert!(!s.widgets.vinyl_title.trim().is_empty(), "{code}");
            assert!(!s.widgets.widget_fallback.trim().is_empty(), "{code}");
            assert!(!s.widgets.event_now.trim().is_empty(), "{code}");
            for (i, v) in s.widgets.weekday_initials.iter().enumerate() {
                assert!(!v.trim().is_empty(), "{code}: empty weekday_initials[{i}]");
            }

            let tanda_fields: [(&str, &str); 77] = [
                ("shelf_title", td.shelf_title),
                ("shelf_file_one", td.shelf_file_one),
                ("shelf_files_many", td.shelf_files_many),
                ("shelf_drop_title", td.shelf_drop_title),
                ("shelf_drop_release", td.shelf_drop_release),
                ("shelf_drop_hint", td.shelf_drop_hint),
                ("shelf_copy_failed", td.shelf_copy_failed),
                ("clip_all", td.clip_all),
                ("clip_text", td.clip_text),
                ("clip_links", td.clip_links),
                ("clip_images", td.clip_images),
                ("clip_files", td.clip_files),
                ("clip_pinned", td.clip_pinned),
                ("clip_snippets", td.clip_snippets),
                ("clip_clear", td.clip_clear),
                ("clip_kind_image", td.clip_kind_image),
                ("clip_kind_color", td.clip_kind_color),
                ("clip_kind_link", td.clip_kind_link),
                ("clip_kind_text", td.clip_kind_text),
                ("clip_kind_code", td.clip_kind_code),
                ("clip_kind_file", td.clip_kind_file),
                ("clip_chars", td.clip_chars),
                ("clip_copy_ocr", td.clip_copy_ocr),
                ("clip_empty", td.clip_empty),
                ("clip_snippets_empty", td.clip_snippets_empty),
                ("clip_snippets_hint", td.clip_snippets_hint),
                ("clip_copied_check", td.clip_copied_check),
                ("ctrl_na", td.ctrl_na),
                ("ctrl_muted", td.ctrl_muted),
                ("ctrl_wifi", td.ctrl_wifi),
                ("ctrl_bluetooth", td.ctrl_bluetooth),
                ("ctrl_night_light", td.ctrl_night_light),
                ("ctrl_focus", td.ctrl_focus),
                ("ctrl_mute", td.ctrl_mute),
                ("ctrl_sound_on", td.ctrl_sound_on),
                ("ctrl_sound", td.ctrl_sound),
                ("ctrl_on", td.ctrl_on),
                ("ctrl_off", td.ctrl_off),
                ("ctrl_power_battery", td.ctrl_power_battery),
                ("ctrl_power_balanced", td.ctrl_power_balanced),
                ("ctrl_power_performance", td.ctrl_power_performance),
                ("ctrl_win_settings", td.ctrl_win_settings),
                ("ctrl_done", td.ctrl_done),
                ("ctrl_wifi_hint", td.ctrl_wifi_hint),
                ("ctrl_bt_hint", td.ctrl_bt_hint),
                ("ctrl_night_strength", td.ctrl_night_strength),
                ("launch_capture", td.launch_capture),
                ("launch_snip", td.launch_snip),
                ("launch_record", td.launch_record),
                ("launch_stop", td.launch_stop),
                ("launch_add", td.launch_add),
                ("launch_tab_captures", td.launch_tab_captures),
                ("launch_tab_snips", td.launch_tab_snips),
                ("launch_tab_recordings", td.launch_tab_recordings),
                ("launch_take_capture", td.launch_take_capture),
                ("launch_take_snip", td.launch_take_snip),
                ("launch_start_record", td.launch_start_record),
                ("launch_empty_captures", td.launch_empty_captures),
                ("launch_empty_snips", td.launch_empty_snips),
                ("launch_empty_recordings", td.launch_empty_recordings),
                ("launch_recording_saved", td.launch_recording_saved),
                ("launch_recording_title", td.launch_recording_title),
                ("launch_recording_no_dir", td.launch_recording_no_dir),
                ("launch_recording_error", td.launch_recording_error),
                ("launch_recording_no_mic", td.launch_recording_no_mic),
                (
                    "launch_recording_max_duration",
                    td.launch_recording_max_duration,
                ),
                ("launch_recording_low_disk", td.launch_recording_low_disk),
                ("launch_snip_saved", td.launch_snip_saved),
                ("launch_snip_error", td.launch_snip_error),
                ("launch_snip_no_dir", td.launch_snip_no_dir),
                ("launch_color_copied", td.launch_color_copied),
                ("launch_copy", td.launch_copy),
                ("launch_folder", td.launch_folder),
                ("launch_open", td.launch_open),
                ("web_add_site", td.web_add_site),
                ("web_add_site_hint", td.web_add_site_hint),
                ("bar_drop_unsupported", s.bar_drop_unsupported),
            ];
            for (field, val) in tanda_fields {
                assert!(!val.trim().is_empty(), "{code}: empty TandaD field {field}");
            }

            let th = tanda_h_in(lang);
            let tanda_h_fields: [(&str, &str); 39] = [
                ("desk_size", th.desk_size),
                ("desk_small", th.desk_small),
                ("desk_normal", th.desk_normal),
                ("desk_large", th.desk_large),
                ("desk_huge", th.desk_huge),
                ("desk_color", th.desk_color),
                ("tint_glass", th.tint_glass),
                ("tint_dark", th.tint_dark),
                ("tint_blue", th.tint_blue),
                ("tint_violet", th.tint_violet),
                ("tint_green", th.tint_green),
                ("tint_orange", th.tint_orange),
                ("tint_red", th.tint_red),
                ("tint_clear", th.tint_clear),
                ("desk_lock", th.desk_lock),
                ("desk_remove", th.desk_remove),
                ("night_title", th.night_title),
                ("night_body", th.night_body),
                ("exporting", th.exporting),
                ("export_done", th.export_done),
                ("phone_scan", th.phone_scan),
                ("phone_same_wifi", th.phone_same_wifi),
                ("phone_close", th.phone_close),
                ("phone_expires", th.phone_expires),
                ("phone_got_files", th.phone_got_files),
                ("phone_got_text", th.phone_got_text),
                ("phone_no_network", th.phone_no_network),
                ("phone_public_network", th.phone_public_network),
                ("phone_button", th.phone_button),
                ("phone_page.title", th.phone_page.title),
                ("phone_page.files", th.phone_page.files),
                ("phone_page.no_files", th.phone_page.no_files),
                ("phone_page.send_files", th.phone_page.send_files),
                ("phone_page.send_button", th.phone_page.send_button),
                ("phone_page.send_text", th.phone_page.send_text),
                ("phone_page.text_button", th.phone_page.text_button),
                ("phone_page.copied", th.phone_page.copied),
                ("phone_page.nothing_copied", th.phone_page.nothing_copied),
                ("phone_page.done", th.phone_page.done),
            ];
            for (field, val) in tanda_h_fields {
                assert!(!val.trim().is_empty(), "{code}: empty TandaH field {field}");
            }
            assert!(
                th.night_body.contains("{app}"),
                "{code}: night_body missing {{app}} placeholder"
            );

            let ex = extras_in(lang);
            let extras_fields: [(&str, &str); 19] = [
                ("timer_focus", ex.timer_focus),
                ("timer_break", ex.timer_break),
                ("timer_paused", ex.timer_paused),
                ("mic_muted", ex.mic_muted),
                ("mic_live", ex.mic_live),
                ("mic_in_use", ex.mic_in_use),
                ("mic_missing", ex.mic_missing),
                ("storage_free", ex.storage_free),
                ("trash_empty", ex.trash_empty),
                ("trash_items", ex.trash_items),
                ("github_loading", ex.github_loading),
                ("github_today", ex.github_today),
                ("github_streak", ex.github_streak),
                ("devices_none", ex.devices_none),
                ("gif_click", ex.gif_click),
                ("followers", ex.followers),
                ("views", ex.views),
                ("social_today", ex.social_today),
                ("social_loading", ex.social_loading),
            ];
            for (field, val) in extras_fields {
                assert!(!val.trim().is_empty(), "{code}: empty Extras field {field}");
            }

            if lang != Language::En {
                let en_th = tanda_h_in(Language::En);
                let en_ex = extras_in(Language::En);
                assert_ne!(td.shelf_title, en_tanda.shelf_title, "{code}: shelf_title");
                assert_ne!(td.clip_empty, en_tanda.clip_empty, "{code}: clip_empty");
                assert_ne!(
                    td.ctrl_night_light, en_tanda.ctrl_night_light,
                    "{code}: ctrl_night_light"
                );
                assert_ne!(
                    td.launch_take_capture, en_tanda.launch_take_capture,
                    "{code}: launch_take_capture"
                );
                assert_ne!(
                    td.launch_recording_error, en_tanda.launch_recording_error,
                    "{code}: launch_recording_error"
                );
                assert_ne!(
                    td.web_add_site, en_tanda.web_add_site,
                    "{code}: web_add_site"
                );
                assert_ne!(th.desk_remove, en_th.desk_remove, "{code}: th.desk_remove");
                assert_ne!(th.night_title, en_th.night_title, "{code}: th.night_title");
                assert_ne!(th.phone_scan, en_th.phone_scan, "{code}: th.phone_scan");
                assert_ne!(
                    th.phone_page.send_files, en_th.phone_page.send_files,
                    "{code}: th.phone_page.send_files"
                );
                assert_ne!(ex.trash_empty, en_ex.trash_empty, "{code}: ex.trash_empty");
                assert_ne!(
                    ex.devices_none, en_ex.devices_none,
                    "{code}: ex.devices_none"
                );
            }
            if lang != Language::Es {
                let es_th = tanda_h_in(Language::Es);
                let es_ex = extras_in(Language::Es);
                assert_ne!(
                    s.tray_no_hidden_icons, es_text.tray_no_hidden_icons,
                    "{code}: tray_no_hidden_icons"
                );
                assert_ne!(
                    s.calls.ready_for_calls, es_text.calls.ready_for_calls,
                    "{code}: calls.ready_for_calls"
                );
                assert_ne!(
                    s.start_menu.all_apps, es_text.start_menu.all_apps,
                    "{code}: start_menu.all_apps"
                );
                assert_ne!(
                    s.widgets.offline, es_text.widgets.offline,
                    "{code}: widgets.offline"
                );
                assert_ne!(th.desk_remove, es_th.desk_remove, "{code}: th.desk_remove");
                assert_ne!(
                    th.phone_page.send_files, es_th.phone_page.send_files,
                    "{code}: th.phone_page.send_files"
                );
                assert_ne!(ex.trash_empty, es_ex.trash_empty, "{code}: ex.trash_empty");
            }
        }

        // Arabic RTL & bidi isolation for numbers and app names.
        let ar_th = tanda_h_in(Language::Ar);
        assert!(ar_th.phone_page.rtl);
        assert!(ar_th.night_body.contains("\u{2066}{app}\u{2069}"));
        let ar_td = tanda_d_in(Language::Ar);
        assert!(
            ar_td
                .launch_recording_low_disk
                .contains("\u{2066}< 2 GB\u{2069}")
        );
    }

    #[test]
    fn localized_modules_do_not_keep_hardcoded_spanish_ui_literals() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let checks: [(&str, &[&str]); 10] = [
            ("bar/tray_popup.rs", &["\"Sin iconos ocultos\""]),
            (
                "bar/start_menu.rs",
                &[
                    "\"Buscar aplicaciones, configuración y archivos\"",
                    "\"Todas las aplicaciones\"",
                    "\"Mejor coincidencia\"",
                    "\"Cerrar sesión\"",
                    "\"Ejecutar como administrador\"",
                    "\"Anclar a la barra de tareas\"",
                    "\"Abrir ubicación del archivo\"",
                    "\"Anclados\"",
                    "\"Atrás\"",
                ],
            ),
            (
                "island/modules/calls.rs",
                &[
                    "\"Cerrar cámara\"",
                    "\"Revisar cámara\"",
                    "\"Cámara no disponible\"",
                    "\"Micro silenciado\"",
                    "\"Listo para llamadas\"",
                    "\"Salida de audio\"",
                    "\"Sin acceso\"",
                ],
            ),
            (
                "island/modules/widgets.rs",
                &[
                    "\"Sin conexión\"",
                    "\"Nada que recordar todavía\"",
                    "\"Enfoque completado\"",
                    "\"Descanso completado\"",
                    "\"Cuenta atrás\"",
                    "\"Tiempo de pantalla\"",
                    "\"Tiempo de juego\"",
                    "\"Calidad del aire\"",
                    "\"Portada musical\"",
                    "\"Elige una fecha\"",
                    "\"Elige una carpeta\"",
                    "\"Sin fotos en carpeta\"",
                    "moon_phase_es(",
                    "[\"L\", \"M\", \"X\", \"J\", \"V\", \"S\", \"D\"]",
                ],
            ),
            ("island/modules/shelf.rs", &["\"Suelte para dejarlo aquí\""]),
            (
                "island/modules/launcher.rs",
                &[
                    "[\"Copiar\", \"Carpeta\", \"Abrir\"]",
                    "\"No se encontró la carpeta Vídeos\"",
                    "\"Error al grabar\"",
                    "\"Error de grabación\"",
                    "\"Recorte guardado\"",
                    "\"Error al recortar\"",
                ],
            ),
            (
                "island/modules/web.rs",
                &[
                    "\"Añadir un sitio\"",
                    "\"Añadir un sitio: cualquier página, a un clic.\"",
                ],
            ),
            ("strings_h.rs", &["const ES:", "const EN:"]),
            ("bar/extras.rs", &["const ES:", "const EN:", "enum Lang"]),
            ("bar/widget_card.rs", &["\"Sin datos\"", "\"Sin conexión\""]),
        ];

        for (rel, forbidden) in checks {
            let src = std::fs::read_to_string(root.join(rel))
                .unwrap_or_else(|e| panic!("could not read {rel}: {e}"));
            let prod = src
                .split("\nmod tests")
                .next()
                .and_then(|s| s.split("\nmod pure_tests").next())
                .unwrap_or(&src);
            for needle in forbidden {
                assert!(
                    !prod.contains(needle),
                    "{rel} still contains hardcoded Spanish literal {needle}"
                );
            }
        }
    }

    #[test]
    fn longest_localized_labels_fit_their_compact_ui_slots() -> anyhow::Result<()> {
        let _queue = unsafe {
            windows::Win32::System::WinRT::CreateDispatcherQueueController(
                windows::Win32::System::WinRT::DispatcherQueueOptions {
                    dwSize: size_of::<windows::Win32::System::WinRT::DispatcherQueueOptions>()
                        as u32,
                    threadType: windows::Win32::System::WinRT::DQTYPE_THREAD_CURRENT,
                    apartmentType: windows::Win32::System::WinRT::DQTAT_COM_STA,
                },
            )?
        };
        let gfx = crate::gfx::Gfx::new()?;
        let all = [
            ("es", Language::Es),
            ("en", Language::En),
            ("fr", Language::Fr),
            ("zh", Language::Zh),
            ("hi", Language::Hi),
            ("ar", Language::Ar),
            ("bn", Language::Bn),
            ("pt", Language::Pt),
        ];
        let style = |size: f32, bold: bool| crate::gfx::TextStyle {
            size,
            bold,
            mono: false,
            color: windows::UI::Color {
                A: 255,
                R: 255,
                G: 255,
                B: 255,
            },
        };
        for (code, lang) in all {
            let s = text_in(lang);
            let td = tanda_d_in(lang);
            // Tray empty popup is 148 DIP wide (minus ~12 DIP margin -> 136 DIP).
            let (w, _) = gfx.measure_text(s.tray_no_hidden_icons, style(12.0, false), 500.0)?;
            assert!(
                w <= 136.0,
                "{code}: tray_no_hidden_icons {:?} is {w:.1} DIP (> 136)",
                s.tray_no_hidden_icons
            );
            // Calls camera button text room is 124 - 32 = 92 DIP.
            for label in [
                s.calls.camera_close,
                s.calls.camera_check,
                s.calls.camera_opening,
                s.calls.camera_none,
                s.calls.camera_unavailable,
            ] {
                let (w, _) = gfx.measure_text(label, style(10.5, true), 500.0)?;
                assert!(
                    w <= 96.0,
                    "{code}: calls camera label {label:?} is {w:.1} DIP (> 96)"
                );
            }
            // Calls test button zone is 64 DIP wide.
            for label in [
                s.calls.test_speak,
                s.calls.test_no_access,
                s.calls.test_button,
            ] {
                let (w, _) = gfx.measure_text(label, style(10.0, true), 500.0)?;
                assert!(
                    w <= 60.0,
                    "{code}: calls test label {label:?} is {w:.1} DIP (> 60)"
                );
            }
            // Start menu «All apps» pill is 152 DIP wide (minus padding/chevron ~130 DIP).
            let (w, _) = gfx.measure_text(s.start_menu.all_apps, style(11.5, false), 500.0)?;
            assert!(
                w <= 134.0,
                "{code}: start_menu.all_apps {:?} is {w:.1} DIP (> 134)",
                s.start_menu.all_apps
            );
            // Reminder action buttons are 72 DIP (68 DIP for Close).
            for (max_w, label) in [
                (66.0, s.widgets.btn_15m),
                (66.0, s.widgets.btn_1h),
                (66.0, s.widgets.btn_tomorrow),
                (62.0, s.widgets.btn_close),
            ] {
                let (w, _) = gfx.measure_text(label, style(11.0, true), 500.0)?;
                assert!(
                    w <= max_w,
                    "{code}: reminder button {label:?} is {w:.1} DIP (> {max_w})"
                );
            }
            // Launcher hover overlay 3 buttons share ~36 DIP each.
            for label in [td.launch_copy, td.launch_folder, td.launch_open] {
                let (w, _) = gfx.measure_text(label, style(9.0, true), 500.0)?;
                assert!(
                    w <= 48.0,
                    "{code}: launcher hover button {label:?} is {w:.1} DIP (> 48)"
                );
            }
        }
        Ok(())
    }
}
