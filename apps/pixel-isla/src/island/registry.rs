//! Module registry, ordering and configuration diffing for the island.

use pixel_config::IslandConfig;

use super::{
    module::Module,
    modules::{
        agents::Agents, api::Api, battery::Battery, bluetooth::Bluetooth, brightness::Brightness,
        calls::Calls, chat::Chat, clipboard::ClipboardPeek, controls::QuickControls,
        downloads::Downloads, export::Export, game_strip::GameStrip, launcher::Launcher,
        limits::Limits, locks::Locks, mic::Mic, music::Music, night_light::NightLight,
        notifications::Notifications, obs::Obs, privacy::Privacy, shelf::Shelf, tiles::Tiles,
        volume::Volume, web::WebSites, widgets::Widgets,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleId {
    Music,
    Web,
    Notifications,
    Shelf,
    Clipboard,
    Widgets,
    Controls,
    Launcher,
    Call,
    Agents,
    Limits,
    GameStrip,
    Volume,
    Brightness,
    Battery,
    Locks,
    Bluetooth,
    Mic,
    Downloads,
    Privacy,
    Api,
    Tiles,
    Obs,
    Chat,
    NightLight,
    Export,
}

#[must_use]
pub fn enabled(config: &IslandConfig) -> Vec<ModuleId> {
    let mut ids = Vec::new();
    // First, so that its pill (REC or LIVE) takes priority over the music's.
    if config.streaming.obs_enabled {
        ids.push(ModuleId::Obs);
    }
    if config.music.enabled {
        ids.push(ModuleId::Music);
    }
    if config.web.enabled {
        ids.push(ModuleId::Web);
    }
    if config.notifications.enabled {
        ids.push(ModuleId::Notifications);
    }
    if config.shelf.enabled {
        ids.push(ModuleId::Shelf);
    }
    if config.clipboard.enabled || config.hud.copied {
        ids.push(ModuleId::Clipboard);
    }
    if config.widgets.enabled {
        ids.push(ModuleId::Widgets);
    }
    if config.controls.enabled {
        ids.push(ModuleId::Controls);
    }
    if config.launcher.enabled {
        ids.push(ModuleId::Launcher);
    }
    if config.calls.enabled {
        ids.push(ModuleId::Call);
    }
    if config.agents.enabled {
        ids.push(ModuleId::Agents);
    }
    if config.ai_limits {
        ids.push(ModuleId::Limits);
    }
    if config.games.gamer_overlay {
        ids.push(ModuleId::GameStrip);
    }
    if config.hud.volume {
        ids.push(ModuleId::Volume);
    }
    if config.hud.brightness {
        ids.push(ModuleId::Brightness);
    }
    if config.hud.battery {
        ids.push(ModuleId::Battery);
    }
    if config.hud.lock_keys {
        ids.push(ModuleId::Locks);
    }
    if config.hud.bluetooth {
        ids.push(ModuleId::Bluetooth);
    }
    if config.hud.microphone {
        ids.push(ModuleId::Mic);
    }
    if config.hud.downloads {
        ids.push(ModuleId::Downloads);
    }
    if config.hud.privacy_indicator {
        ids.push(ModuleId::Privacy);
    }
    if config.api.enabled {
        ids.push(ModuleId::Api);
        ids.push(ModuleId::Tiles);
    }
    if crate::island::modules::chat::wanted(&config.streaming) {
        ids.push(ModuleId::Chat);
    }
    if config.tools.night_light_warning {
        ids.push(ModuleId::NightLight);
    }
    if !pixel_core::island::export::folders(&config.tools.export_folders).is_empty() {
        ids.push(ModuleId::Export);
    }
    ids
}

/// The modules an island runs. The island of an extra screen leaves out what
/// owns something global (a port, the stores, raw input, the hotkey, the single
/// OBS link and the single chat overlay): the first
/// island keeps those, so nothing is registered twice.
#[must_use]
pub fn enabled_for(config: &IslandConfig, secondary: bool) -> Vec<ModuleId> {
    let mut ids = enabled(config);
    if secondary {
        ids.retain(|id| is_screen_local(*id));
    }
    ids
}

fn is_screen_local(id: ModuleId) -> bool {
    matches!(
        id,
        ModuleId::Music
            | ModuleId::Web
            | ModuleId::Widgets
            | ModuleId::Launcher
            | ModuleId::Call
            | ModuleId::GameStrip
            | ModuleId::Volume
            | ModuleId::Brightness
            | ModuleId::Battery
            | ModuleId::Notifications
    )
}

#[must_use]
pub fn build(id: ModuleId) -> Box<dyn Module> {
    match id {
        ModuleId::Music => Box::new(Music::new()),
        ModuleId::Web => Box::new(WebSites::new()),
        ModuleId::Notifications => Box::new(Notifications::new()),
        ModuleId::Shelf => Box::new(Shelf::new()),
        ModuleId::Clipboard => Box::new(ClipboardPeek::new()),
        ModuleId::Widgets => Box::new(Widgets::new()),
        ModuleId::Controls => Box::new(QuickControls::new()),
        ModuleId::Launcher => Box::new(Launcher::new()),
        ModuleId::Call => Box::new(Calls::new()),
        ModuleId::Limits => Box::new(Limits::new()),
        ModuleId::GameStrip => Box::new(GameStrip::new()),
        ModuleId::Volume => Box::new(Volume::new()),
        ModuleId::Brightness => Box::new(Brightness::new()),
        ModuleId::Battery => Box::new(Battery::new()),
        ModuleId::Locks => Box::new(Locks::new()),
        ModuleId::Bluetooth => Box::new(Bluetooth::new()),
        ModuleId::Mic => Box::new(Mic::new()),
        ModuleId::Downloads => Box::new(Downloads::new()),
        ModuleId::Privacy => Box::new(Privacy::new()),
        ModuleId::Api => Box::new(Api::new()),
        ModuleId::Agents => Box::new(Agents::new()),
        ModuleId::Tiles => Box::new(Tiles::new()),
        ModuleId::Obs => Box::new(Obs::new()),
        ModuleId::Chat => Box::new(Chat::new()),
        ModuleId::NightLight => Box::new(NightLight::new()),
        ModuleId::Export => Box::new(Export::new()),
    }
}

fn without_live_widget_state(widgets: &pixel_config::IslandWidgets) -> pixel_config::IslandWidgets {
    pixel_config::IslandWidgets {
        desktop: Vec::new(),
        lock_desktop: false,
        snap_desktop: false,
        todos: Vec::new(),
        calc_line: String::new(),
        calc_answer: String::new(),
        ..widgets.clone()
    }
}

#[must_use]
pub fn changed(old: &IslandConfig, new: &IslandConfig) -> Vec<ModuleId> {
    let mut ids = Vec::new();
    if old.music != new.music {
        ids.push(ModuleId::Music);
    }
    if old.web != new.web {
        ids.push(ModuleId::Web);
    }
    if old.notifications.enabled != new.notifications.enabled
        || old.notifications.panel != new.notifications.panel
        || old.notifications.clock_time != new.notifications.clock_time
    {
        ids.push(ModuleId::Notifications);
    }
    if old.shelf != new.shelf {
        ids.push(ModuleId::Shelf);
    }
    if old.clipboard != new.clipboard || old.hud.copied != new.hud.copied {
        ids.push(ModuleId::Clipboard);
    }
    // What is pinned to the desktop, checked tasks and calculator state are not here:
    // changing them must not restart the timer or the rest of the tab (`Widgets::config_changed`).
    if without_live_widget_state(&old.widgets) != without_live_widget_state(&new.widgets) {
        ids.push(ModuleId::Widgets);
    }
    if old.controls != new.controls {
        ids.push(ModuleId::Controls);
    }
    if old.launcher.enabled != new.launcher.enabled {
        ids.push(ModuleId::Launcher);
    }
    if old.calls != new.calls {
        ids.push(ModuleId::Call);
    }
    if old.games != new.games {
        ids.push(ModuleId::GameStrip);
    }
    if old.agents.enabled != new.agents.enabled {
        ids.push(ModuleId::Agents);
    }
    if old.ai_limits != new.ai_limits {
        ids.push(ModuleId::Limits);
    }
    if old.hud.volume != new.hud.volume
        || old.hud.replace_volume_flyout != new.hud.replace_volume_flyout
    {
        ids.push(ModuleId::Volume);
    }
    if old.hud.brightness != new.hud.brightness {
        ids.push(ModuleId::Brightness);
    }
    if old.hud.battery != new.hud.battery {
        ids.push(ModuleId::Battery);
    }
    if old.hud.lock_keys != new.hud.lock_keys {
        ids.push(ModuleId::Locks);
    }
    if old.hud.bluetooth != new.hud.bluetooth {
        ids.push(ModuleId::Bluetooth);
    }
    if old.hud.microphone != new.hud.microphone {
        ids.push(ModuleId::Mic);
    }
    if old.hud.downloads != new.hud.downloads {
        ids.push(ModuleId::Downloads);
    }
    if old.hud.privacy_indicator != new.hud.privacy_indicator
        || old.ignore_sensor_apps != new.ignore_sensor_apps
    {
        ids.push(ModuleId::Privacy);
    }
    // The own agents are the allow-list of the API's `/agent`.
    if old.api != new.api || old.agents.custom_agents != new.agents.custom_agents {
        ids.push(ModuleId::Api);
    }
    if old.api.enabled != new.api.enabled {
        ids.push(ModuleId::Tiles);
    }
    let (a, b) = (&old.streaming, &new.streaming);
    if (a.obs_enabled, a.obs_auto, a.obs_port, &a.obs_password)
        != (b.obs_enabled, b.obs_auto, b.obs_port, &b.obs_password)
    {
        ids.push(ModuleId::Obs);
    }
    // The place of the chat is not here: moving the window must not rebuild it.
    if (
        a.chat_overlay,
        &a.chat_twitch,
        &a.chat_youtube,
        a.chat_popups,
    ) != (
        b.chat_overlay,
        &b.chat_twitch,
        &b.chat_youtube,
        b.chat_popups,
    ) {
        ids.push(ModuleId::Chat);
    }
    if old.tools.night_light_warning != new.tools.night_light_warning {
        ids.push(ModuleId::NightLight);
    }
    if old.tools.export_folders != new.tools.export_folders {
        ids.push(ModuleId::Export);
    }
    ids
}

#[cfg(test)]
mod tests {
    use pixel_config::{IslandOpenOn, IslandProgress, IslandShape};

    use super::*;

    #[test]
    fn an_island_of_an_extra_screen_has_its_own_brightness_and_widgets_but_not_the_global_ones() {
        let config = IslandConfig::default();
        let extra = enabled_for(&config, true);
        assert!(extra.contains(&ModuleId::Brightness));
        assert!(extra.contains(&ModuleId::Widgets));
        for global in [ModuleId::Api, ModuleId::Privacy, ModuleId::NightLight] {
            assert!(!extra.contains(&global), "{global:?}");
        }
    }

    #[test]
    fn the_export_pill_exists_only_with_a_render_folder_and_follows_its_change() {
        let mut config = IslandConfig::default();
        assert!(!enabled(&config).contains(&ModuleId::Export));
        let mut with = config.clone();
        with.tools.export_folders = r"C:\Renders;".into();
        assert!(enabled(&with).contains(&ModuleId::Export));
        assert_eq!(changed(&config, &with), [ModuleId::Export]);
        config.tools.export_folders = " ; ".into();
        assert!(!enabled(&config).contains(&ModuleId::Export));
    }

    #[test]
    fn streaming_modules_exist_only_when_switched_on() {
        let mut config = IslandConfig::default();
        assert!(!enabled(&config).contains(&ModuleId::Obs));
        assert!(!enabled(&config).contains(&ModuleId::Chat));
        config.streaming.obs_enabled = true;
        // OBS comes first so its pill beats the music's.
        assert_eq!(enabled(&config).first(), Some(&ModuleId::Obs));
        config.streaming.chat_overlay = true;
        assert!(
            !enabled(&config).contains(&ModuleId::Chat),
            "no channel, no chat"
        );
        config.streaming.chat_twitch = "ibai".into();
        assert!(enabled(&config).contains(&ModuleId::Chat));
        // Moving the chat window does not rebuild anything.
        let mut moved = config.clone();
        moved.streaming.chat_bounds.x = 500;
        assert!(changed(&config, &moved).is_empty());
        moved.streaming.chat_twitch = "otro".into();
        assert_eq!(changed(&config, &moved), [ModuleId::Chat]);
        // The extra screens' islands keep only what is local to a screen.
        // One OBS link and one chat overlay for the whole PC, not one per screen.
        for once in [ModuleId::Obs, ModuleId::Chat] {
            assert!(!enabled_for(&config, true).contains(&once), "{once:?}");
            assert!(enabled_for(&config, false).contains(&once), "{once:?}");
        }
        assert!(!enabled_for(&config, true).contains(&ModuleId::Shelf));
        assert!(enabled_for(&config, false).contains(&ModuleId::Shelf));
    }

    #[test]
    fn registry_follows_the_configuration() {
        assert_eq!(
            enabled(&IslandConfig::default()),
            [
                ModuleId::Music,
                ModuleId::Notifications,
                ModuleId::Shelf,
                ModuleId::Clipboard,
                ModuleId::Widgets,
                ModuleId::Controls,
                ModuleId::Launcher,
                ModuleId::Call,
                ModuleId::Limits,
                ModuleId::Volume,
                ModuleId::Brightness,
                ModuleId::Battery,
                ModuleId::Locks,
                ModuleId::Bluetooth,
                ModuleId::Mic,
                ModuleId::Downloads,
                ModuleId::Privacy,
                ModuleId::Api,
                ModuleId::Tiles,
                ModuleId::NightLight,
            ]
        );

        // Agents are off until the user turns them on, and sit after Call.
        let mut agents = IslandConfig::default();
        agents.agents.enabled = true;
        let ids = enabled(&agents);
        assert_eq!(ids.get(8), Some(&ModuleId::Agents));
        assert_eq!(ids.len(), enabled(&IslandConfig::default()).len() + 1);

        let mut partial = IslandConfig::default();
        partial.music.enabled = false;
        partial.hud.volume = false;
        partial.api.enabled = false;
        assert_eq!(
            enabled(&partial),
            [
                ModuleId::Notifications,
                ModuleId::Shelf,
                ModuleId::Clipboard,
                ModuleId::Widgets,
                ModuleId::Controls,
                ModuleId::Launcher,
                ModuleId::Call,
                ModuleId::Limits,
                ModuleId::Brightness,
                ModuleId::Battery,
                ModuleId::Locks,
                ModuleId::Bluetooth,
                ModuleId::Mic,
                ModuleId::Downloads,
                ModuleId::Privacy,
                ModuleId::NightLight,
            ]
        );

        let mut none = IslandConfig::default();
        none.music.enabled = false;
        none.web.enabled = false;
        none.notifications.enabled = false;
        none.shelf.enabled = false;
        none.clipboard.enabled = false;
        none.widgets.enabled = false;
        none.controls.enabled = false;
        none.launcher.enabled = false;
        none.calls.enabled = false;
        none.games.gamer_overlay = false;
        none.ai_limits = false;
        none.hud.volume = false;
        none.hud.brightness = false;
        none.hud.battery = false;
        none.hud.lock_keys = false;
        none.hud.bluetooth = false;
        none.hud.microphone = false;
        none.hud.copied = false;
        none.hud.downloads = false;
        none.hud.privacy_indicator = false;
        none.api.enabled = false;
        none.tools.night_light_warning = false;
        assert!(enabled(&none).is_empty());
    }

    #[test]
    fn only_the_module_whose_block_changed_is_rebuilt() {
        let base = IslandConfig::default();
        assert!(changed(&base, &base).is_empty());

        let mut music = base.clone();
        music.music.progress = IslandProgress::Simple;
        assert_eq!(changed(&base, &music), [ModuleId::Music]);

        let mut api = base.clone();
        api.api.port = 47900;
        assert_eq!(changed(&base, &api), [ModuleId::Api]);

        let mut bluetooth = base.clone();
        bluetooth.hud.bluetooth = false;
        assert_eq!(changed(&base, &bluetooth), [ModuleId::Bluetooth]);

        let mut limits = base.clone();
        limits.ai_limits = false;
        assert_eq!(changed(&base, &limits), [ModuleId::Limits]);

        let mut agents = base.clone();
        agents.agents.enabled = true;
        assert_eq!(changed(&base, &agents), [ModuleId::Agents]);
        // The own agents are the API's allow-list: only the API is rebuilt for them.
        let mut named = base.clone();
        named.agents.custom_agents = vec!["mi-bot".to_owned()];
        assert_eq!(changed(&base, &named), [ModuleId::Api]);
        // Turning the API off takes its tiles with it.
        let mut no_api = base.clone();
        no_api.api.enabled = false;
        assert_eq!(changed(&base, &no_api), [ModuleId::Api, ModuleId::Tiles]);

        let mut untouched = base.clone();
        untouched.hotkeys.toggle = "Ctrl+Alt+J".into();
        untouched.size_percent = 120;
        untouched.shape = IslandShape::Island;
        untouched.open_on = IslandOpenOn::Music;
        untouched.notifications.seconds = 10;
        assert!(changed(&base, &untouched).is_empty());

        // Each new Tanda A HUD toggle rebuilds only its matching module.
        let mut flyout = base.clone();
        flyout.hud.replace_volume_flyout = false;
        assert_eq!(changed(&base, &flyout), [ModuleId::Volume]);

        let mut brightness = base.clone();
        brightness.hud.brightness = false;
        assert_eq!(changed(&base, &brightness), [ModuleId::Brightness]);

        let mut battery = base.clone();
        battery.hud.battery = false;
        assert_eq!(changed(&base, &battery), [ModuleId::Battery]);

        let mut locks = base.clone();
        locks.hud.lock_keys = false;
        assert_eq!(changed(&base, &locks), [ModuleId::Locks]);

        let mut mic = base.clone();
        mic.hud.microphone = false;
        assert_eq!(changed(&base, &mic), [ModuleId::Mic]);

        let mut copied = base.clone();
        copied.hud.copied = true;
        assert_eq!(changed(&base, &copied), [ModuleId::Clipboard]);

        let mut downloads = base.clone();
        downloads.hud.downloads = false;
        assert_eq!(changed(&base, &downloads), [ModuleId::Downloads]);

        let mut privacy = base.clone();
        privacy.hud.privacy_indicator = false;
        assert_eq!(changed(&base, &privacy), [ModuleId::Privacy]);

        let mut pinned = base.clone();
        pinned.widgets.desktop = vec![pixel_config::DesktopWidget::default()];
        pinned.widgets.lock_desktop = true;
        assert!(
            changed(&base, &pinned).is_empty(),
            "pinning rebuilds nothing"
        );

        let mut ignored = base.clone();
        ignored.ignore_sensor_apps = vec!["Discord".into()];
        assert_eq!(changed(&base, &ignored), [ModuleId::Privacy]);
    }
}
