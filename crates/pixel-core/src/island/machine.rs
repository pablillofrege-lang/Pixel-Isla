//! State machine for island poses, hover delays, coverage and toasts.

use pixel_config::AppRuleAction;

use super::Cover;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub hover_delay_ms: u32,
    pub strip_delay_ms: u32,
    pub leave_grace_ms: u32,
    pub slim_when_covered: bool,
    pub hide_in_fullscreen: bool,
    pub hidden_until_hover: bool,
    pub gamer_overlay_in_fullscreen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pose {
    Hidden,
    Strip,
    Pill,
    Toast,
    Card,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    PointerEntered,
    PointerLeft,
    HoverElapsed,
    LeaveElapsed,
    Cover(Cover),
    AppRule(Option<AppRuleAction>),
    ToastShown,
    ToastCleared,
    ToggleCard,
    ToggleHidden,
    Settings(Settings),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Pose(Pose),
    ArmHover(u32),
    CancelHover,
    ArmLeave(u32),
    CancelLeave,
}

#[derive(Clone, Debug)]
pub struct Machine {
    settings: Settings,
    cover: Cover,
    app_rule: Option<AppRuleAction>,
    pose: Pose,
    user_hidden: bool,
    toast_live: bool,
    hover_armed: bool,
    leave_armed: bool,
}

impl Machine {
    #[must_use]
    pub fn new(settings: Settings) -> Self {
        let mut machine = Self {
            settings,
            cover: Cover::Clear,
            app_rule: None,
            pose: Pose::Pill,
            user_hidden: false,
            toast_live: false,
            hover_armed: false,
            leave_armed: false,
        };
        machine.pose = machine.rest_pose();
        machine
    }

    #[must_use]
    pub fn pose(&self) -> Pose {
        self.pose
    }

    #[must_use]
    pub fn accepts_toasts(&self) -> bool {
        if self.user_hidden {
            return false;
        }
        if self.app_rule == Some(AppRuleAction::Hidden) {
            return false;
        }
        if self.cover == Cover::Fullscreen
            && self.settings.hide_in_fullscreen
            && self.app_rule.is_none()
        {
            return false;
        }
        true
    }

    #[must_use]
    pub fn hover_wake_active(&self) -> bool {
        self.pose == Pose::Hidden && self.settings.hidden_until_hover && !self.is_hard_hidden()
    }

    fn is_hard_hidden(&self) -> bool {
        if self.user_hidden {
            return true;
        }
        match self.app_rule {
            Some(AppRuleAction::Hidden) => true,
            Some(AppRuleAction::Normal | AppRuleAction::Strip) => false,
            None => {
                self.cover == Cover::Fullscreen
                    && self.settings.hide_in_fullscreen
                    && !self.settings.gamer_overlay_in_fullscreen
            }
        }
    }

    fn rest_pose(&self) -> Pose {
        if self.is_hard_hidden() {
            Pose::Hidden
        } else if let Some(rule) = self.app_rule {
            match rule {
                AppRuleAction::Normal => Pose::Pill,
                AppRuleAction::Strip => Pose::Strip,
                AppRuleAction::Hidden => Pose::Hidden,
            }
        } else if self.cover == Cover::Fullscreen && self.settings.gamer_overlay_in_fullscreen {
            Pose::Pill
        } else if self.settings.hidden_until_hover {
            Pose::Hidden
        } else if self.settings.slim_when_covered
            && matches!(self.cover, Cover::Covered | Cover::Fullscreen)
        {
            Pose::Strip
        } else {
            Pose::Pill
        }
    }

    fn non_card_pose(&self) -> Pose {
        if self.is_hard_hidden() {
            Pose::Hidden
        } else if self.toast_live {
            Pose::Toast
        } else {
            self.rest_pose()
        }
    }

    fn sync_non_card_pose(&mut self, actions: &mut Vec<Action>) {
        let next = self.non_card_pose();
        if next == self.pose {
            return;
        }
        if next == Pose::Hidden && self.hover_armed {
            self.hover_armed = false;
            actions.push(Action::CancelHover);
        }
        self.pose = next;
        actions.push(Action::Pose(next));
    }

    pub fn handle(&mut self, input: Input) -> Vec<Action> {
        let mut actions = Vec::new();

        match input {
            Input::PointerEntered => match self.pose {
                Pose::Hidden => {
                    if self.settings.hidden_until_hover
                        && !self.is_hard_hidden()
                        && !self.hover_armed
                    {
                        self.hover_armed = true;
                        let delay = self.settings.strip_delay_ms.max(400);
                        actions.push(Action::ArmHover(delay));
                    }
                }
                Pose::Card => {
                    if self.leave_armed {
                        self.leave_armed = false;
                        actions.push(Action::CancelLeave);
                    }
                }
                Pose::Pill | Pose::Strip | Pose::Toast => {
                    if !self.hover_armed {
                        let delay = if self.pose == Pose::Strip {
                            self.settings.strip_delay_ms
                        } else {
                            self.settings.hover_delay_ms
                        };
                        self.hover_armed = true;
                        actions.push(Action::ArmHover(delay));
                    }
                }
            },
            Input::PointerLeft => {
                if self.hover_armed {
                    self.hover_armed = false;
                    actions.push(Action::CancelHover);
                }
                if self.pose == Pose::Card && !self.leave_armed {
                    self.leave_armed = true;
                    actions.push(Action::ArmLeave(self.settings.leave_grace_ms));
                }
            }
            Input::HoverElapsed => {
                if self.hover_armed {
                    self.hover_armed = false;
                    let can_wake = self.pose == Pose::Hidden
                        && self.settings.hidden_until_hover
                        && !self.is_hard_hidden();
                    if can_wake || matches!(self.pose, Pose::Pill | Pose::Strip | Pose::Toast) {
                        self.pose = Pose::Card;
                        actions.push(Action::Pose(Pose::Card));
                    }
                }
            }
            Input::LeaveElapsed => {
                if self.leave_armed {
                    self.leave_armed = false;
                    if self.pose == Pose::Card {
                        let next = self.non_card_pose();
                        self.pose = next;
                        actions.push(Action::Pose(next));
                    }
                }
            }
            Input::Cover(cover) => {
                if self.cover != cover {
                    self.cover = cover;
                    if self.pose != Pose::Card {
                        self.sync_non_card_pose(&mut actions);
                    }
                }
            }
            Input::AppRule(rule) => {
                if self.app_rule != rule {
                    self.app_rule = rule;
                    if self.pose != Pose::Card {
                        self.sync_non_card_pose(&mut actions);
                    }
                }
            }
            Input::ToastShown => {
                self.toast_live = true;
                if self.pose != Pose::Card && !self.is_hard_hidden() && self.pose != Pose::Toast {
                    self.pose = Pose::Toast;
                    actions.push(Action::Pose(Pose::Toast));
                }
            }
            Input::ToastCleared => {
                self.toast_live = false;
                if self.pose == Pose::Toast {
                    let next = self.rest_pose();
                    self.pose = next;
                    actions.push(Action::Pose(next));
                }
            }
            Input::ToggleCard => {
                if self.user_hidden {
                    return actions;
                }
                if self.pose == Pose::Card {
                    if self.leave_armed {
                        self.leave_armed = false;
                        actions.push(Action::CancelLeave);
                    }
                    let next = self.non_card_pose();
                    self.pose = next;
                    actions.push(Action::Pose(next));
                } else {
                    if self.hover_armed {
                        self.hover_armed = false;
                        actions.push(Action::CancelHover);
                    }
                    self.pose = Pose::Card;
                    actions.push(Action::Pose(Pose::Card));
                }
            }
            Input::ToggleHidden => {
                self.user_hidden = !self.user_hidden;
                if self.user_hidden {
                    if self.hover_armed {
                        self.hover_armed = false;
                        actions.push(Action::CancelHover);
                    }
                    if self.leave_armed {
                        self.leave_armed = false;
                        actions.push(Action::CancelLeave);
                    }
                    if self.pose != Pose::Hidden {
                        self.pose = Pose::Hidden;
                        actions.push(Action::Pose(Pose::Hidden));
                    }
                } else {
                    self.sync_non_card_pose(&mut actions);
                }
            }
            Input::Settings(settings) => {
                if self.settings != settings {
                    self.settings = settings;
                    if self.pose != Pose::Card {
                        self.sync_non_card_pose(&mut actions);
                    }
                }
            }
        }

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            hover_delay_ms: 150,
            strip_delay_ms: 400,
            leave_grace_ms: 250,
            slim_when_covered: true,
            hide_in_fullscreen: true,
            hidden_until_hover: false,
            gamer_overlay_in_fullscreen: false,
        }
    }

    #[test]
    fn a_quick_pass_does_not_open() {
        let mut m = Machine::new(settings());
        assert_eq!(m.handle(Input::PointerEntered), vec![Action::ArmHover(150)]);
        assert_eq!(m.handle(Input::PointerLeft), vec![Action::CancelHover]);
        assert_eq!(m.pose(), Pose::Pill);
    }

    #[test]
    fn resting_opens_and_leaving_closes_after_the_grace() {
        let mut m = Machine::new(settings());
        assert_eq!(m.handle(Input::PointerEntered), vec![Action::ArmHover(150)]);
        assert!(
            m.handle(Input::HoverElapsed)
                .contains(&Action::Pose(Pose::Card))
        );
        assert_eq!(m.pose(), Pose::Card);
        assert_eq!(m.handle(Input::PointerLeft), vec![Action::ArmLeave(250)]);
        assert_eq!(
            m.handle(Input::LeaveElapsed),
            vec![Action::Pose(Pose::Pill)]
        );
        assert_eq!(m.pose(), Pose::Pill);
    }

    #[test]
    fn coming_back_within_the_grace_keeps_it_open() {
        let mut m = Machine::new(settings());
        m.handle(Input::PointerEntered);
        m.handle(Input::HoverElapsed);
        assert_eq!(m.handle(Input::PointerLeft), vec![Action::ArmLeave(250)]);
        assert_eq!(m.handle(Input::PointerEntered), vec![Action::CancelLeave]);
        assert!(m.handle(Input::LeaveElapsed).is_empty());
        assert_eq!(m.pose(), Pose::Card);
    }

    #[test]
    fn a_maximized_window_slims_it_and_fullscreen_hides_it() {
        let mut m = Machine::new(settings());
        assert_eq!(
            m.handle(Input::Cover(Cover::Covered)),
            vec![Action::Pose(Pose::Strip)]
        );
        assert_eq!(
            m.handle(Input::Cover(Cover::Fullscreen)),
            vec![Action::Pose(Pose::Hidden)]
        );
        assert_eq!(
            m.handle(Input::Cover(Cover::Clear)),
            vec![Action::Pose(Pose::Pill)]
        );
    }

    #[test]
    fn the_cover_settings_are_respected() {
        let mut no_slim = Machine::new(Settings {
            slim_when_covered: false,
            ..settings()
        });
        assert!(no_slim.handle(Input::Cover(Cover::Covered)).is_empty());

        let mut no_hide = Machine::new(Settings {
            hide_in_fullscreen: false,
            ..settings()
        });
        assert_eq!(
            no_hide.handle(Input::Cover(Cover::Fullscreen)),
            vec![Action::Pose(Pose::Strip)]
        );
    }

    #[test]
    fn the_strip_waits_longer() {
        let mut m = Machine::new(settings());
        m.handle(Input::Cover(Cover::Covered));
        assert_eq!(m.pose(), Pose::Strip);
        assert_eq!(m.handle(Input::PointerEntered), vec![Action::ArmHover(400)]);
    }

    #[test]
    fn cover_changes_wait_for_the_card_to_close() {
        let mut m = Machine::new(settings());
        m.handle(Input::PointerEntered);
        m.handle(Input::HoverElapsed);
        assert_eq!(m.pose(), Pose::Card);
        assert!(m.handle(Input::Cover(Cover::Covered)).is_empty());
        assert_eq!(m.pose(), Pose::Card);
        m.handle(Input::PointerLeft);
        assert_eq!(
            m.handle(Input::LeaveElapsed),
            vec![Action::Pose(Pose::Strip)]
        );
    }

    #[test]
    fn a_toast_shows_from_rest_but_not_over_the_card() {
        let mut m = Machine::new(settings());
        assert_eq!(m.handle(Input::ToastShown), vec![Action::Pose(Pose::Toast)]);
        assert_eq!(
            m.handle(Input::ToastCleared),
            vec![Action::Pose(Pose::Pill)]
        );

        m.handle(Input::PointerEntered);
        m.handle(Input::HoverElapsed);
        assert!(m.handle(Input::ToastShown).is_empty());
        assert_eq!(m.pose(), Pose::Card);
    }

    #[test]
    fn a_toast_also_shows_over_the_strip() {
        let mut m = Machine::new(settings());
        m.handle(Input::Cover(Cover::Covered));
        assert_eq!(m.handle(Input::ToastShown), vec![Action::Pose(Pose::Toast)]);
        assert_eq!(
            m.handle(Input::ToastCleared),
            vec![Action::Pose(Pose::Strip)]
        );
    }

    #[test]
    fn closing_returns_to_a_live_toast() {
        let mut m = Machine::new(settings());
        m.handle(Input::PointerEntered);
        m.handle(Input::HoverElapsed);
        assert!(m.handle(Input::ToastShown).is_empty());
        m.handle(Input::PointerLeft);
        assert_eq!(
            m.handle(Input::LeaveElapsed),
            vec![Action::Pose(Pose::Toast)]
        );
    }

    #[test]
    fn resting_on_a_toast_opens_the_card() {
        let mut m = Machine::new(settings());
        m.handle(Input::ToastShown);
        assert_eq!(m.pose(), Pose::Toast);
        assert_eq!(m.handle(Input::PointerEntered), vec![Action::ArmHover(150)]);
        assert!(
            m.handle(Input::HoverElapsed)
                .contains(&Action::Pose(Pose::Card))
        );
    }

    #[test]
    fn the_hotkey_pins_the_card_until_toggled_or_visited() {
        let mut m = Machine::new(settings());
        let open = m.handle(Input::ToggleCard);
        assert_eq!(open, vec![Action::Pose(Pose::Card)]);
        assert!(!open.iter().any(|a| matches!(a, Action::ArmLeave(_))));

        // Visiting and leaving unpins the card and arms the leave grace.
        assert!(m.handle(Input::PointerEntered).is_empty());
        assert_eq!(m.handle(Input::PointerLeft), vec![Action::ArmLeave(250)]);

        // Toggling while open closes immediately.
        let mut m2 = Machine::new(settings());
        m2.handle(Input::ToggleCard);
        assert_eq!(m2.handle(Input::ToggleCard), vec![Action::Pose(Pose::Pill)]);
    }

    #[test]
    fn hiding_wins_over_everything_and_comes_back() {
        let mut m = Machine::new(settings());
        assert_eq!(
            m.handle(Input::ToggleHidden),
            vec![Action::Pose(Pose::Hidden)]
        );
        assert!(!m.accepts_toasts());
        assert!(m.handle(Input::PointerEntered).is_empty());
        assert_eq!(
            m.handle(Input::ToggleHidden),
            vec![Action::Pose(Pose::Pill)]
        );
        assert!(m.accepts_toasts());
    }

    #[test]
    fn fullscreen_hiding_refuses_toasts() {
        let mut m = Machine::new(settings());
        m.handle(Input::Cover(Cover::Fullscreen));
        assert!(!m.accepts_toasts());
        m.handle(Input::Cover(Cover::Clear));
        assert!(m.accepts_toasts());
    }

    #[test]
    fn new_settings_recompute_the_rest_pose() {
        let mut m = Machine::new(settings());
        m.handle(Input::Cover(Cover::Covered));
        assert_eq!(m.pose(), Pose::Strip);
        assert_eq!(
            m.handle(Input::Settings(Settings {
                slim_when_covered: false,
                ..settings()
            })),
            vec![Action::Pose(Pose::Pill)]
        );
    }

    #[test]
    fn a_card_opened_by_hotkey_under_the_pointer_closes_when_it_leaves() {
        let mut machine = Machine::new(settings());
        machine.handle(Input::PointerEntered);
        machine.handle(Input::ToggleCard);
        assert_eq!(machine.pose(), Pose::Card);
        assert!(matches!(
            machine.handle(Input::PointerLeft).as_slice(),
            [Action::ArmLeave(_)]
        ));
        machine.handle(Input::LeaveElapsed);
        assert_eq!(machine.pose(), Pose::Pill);
    }

    #[test]
    fn repeated_inputs_emit_nothing() {
        let mut m = Machine::new(settings());
        assert!(m.handle(Input::Cover(Cover::Clear)).is_empty());
        assert!(m.handle(Input::Cover(Cover::Clear)).is_empty());

        assert_eq!(
            m.handle(Input::Cover(Cover::Covered)),
            vec![Action::Pose(Pose::Strip)]
        );
        assert!(m.handle(Input::Cover(Cover::Covered)).is_empty());
    }

    #[test]
    fn hidden_until_hover_wakes_on_edge_and_still_shows_toasts() {
        let mut m = Machine::new(Settings {
            hidden_until_hover: true,
            ..settings()
        });
        assert_eq!(m.pose(), Pose::Hidden);
        assert!(m.accepts_toasts());
        assert_eq!(m.handle(Input::ToastShown), vec![Action::Pose(Pose::Toast)]);
        assert_eq!(
            m.handle(Input::ToastCleared),
            vec![Action::Pose(Pose::Hidden)]
        );
        assert_eq!(m.handle(Input::PointerEntered), vec![Action::ArmHover(400)]);
        assert_eq!(
            m.handle(Input::HoverElapsed),
            vec![Action::Pose(Pose::Card)]
        );
        m.handle(Input::PointerLeft);
        assert_eq!(
            m.handle(Input::LeaveElapsed),
            vec![Action::Pose(Pose::Hidden)]
        );
    }

    #[test]
    fn app_rule_overrides_fullscreen_and_slim() {
        let mut m = Machine::new(settings());
        m.handle(Input::Cover(Cover::Fullscreen));
        assert_eq!(m.pose(), Pose::Hidden);
        assert_eq!(
            m.handle(Input::AppRule(Some(AppRuleAction::Normal))),
            vec![Action::Pose(Pose::Pill)]
        );
        assert_eq!(
            m.handle(Input::AppRule(Some(AppRuleAction::Strip))),
            vec![Action::Pose(Pose::Strip)]
        );
        assert_eq!(
            m.handle(Input::AppRule(None)),
            vec![Action::Pose(Pose::Hidden)]
        );
    }

    #[test]
    fn hover_wake_strip_is_active_when_hidden_until_hover_and_overridden_by_normal_rule() {
        let mut m = Machine::new(Settings {
            hidden_until_hover: true,
            ..settings()
        });
        assert!(m.hover_wake_active());
        assert_eq!(
            m.handle(Input::AppRule(Some(AppRuleAction::Normal))),
            vec![Action::Pose(Pose::Pill)]
        );
        assert!(!m.hover_wake_active());
        assert_eq!(
            m.handle(Input::AppRule(None)),
            vec![Action::Pose(Pose::Hidden)]
        );
        assert!(m.hover_wake_active());
        m.handle(Input::Cover(Cover::Fullscreen));
        assert!(!m.hover_wake_active());
    }

    #[test]
    fn gamer_overlay_shows_pill_in_fullscreen_instead_of_hiding() {
        let mut m = Machine::new(Settings {
            gamer_overlay_in_fullscreen: true,
            ..settings()
        });
        assert_eq!(m.handle(Input::Cover(Cover::Fullscreen)), vec![]);
        assert_eq!(m.pose(), Pose::Pill);
    }
}
