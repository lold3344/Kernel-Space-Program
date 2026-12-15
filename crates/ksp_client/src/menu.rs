//! Isolated model of the menu callbacks in the exported MainMenu.cs.
//!
//! Geometry, labels, ordering and stage membership belong to the Unity scene,
//! not MainMenu.cs. The caller supplies the recovered layout in drawing order;
//! coordinates must be in the same space as the pointer. No rendering or OS
//! side effects are performed here.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Main,
    Start,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Start,
    Community,
    Spaceport,
    Quit,
    Settings,
    Credits,
    NewGame,
    Continue,
    Training,
    Scenarios,
    PlayEsaMissions,
    PlayMissions,
    MissionBuilder,
    BuyMakingHistory,
    BuySerenity,
    Merchandise,
    UnitTests,
    Back,
    QuitCancel,
    QuitConfirm,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn contains(self, x: f32, y: f32) -> bool {
        self.width > 0.0
            && self.height > 0.0
            && x >= self.x
            && y >= self.y
            && x < self.x + self.width
            && y < self.y + self.height
    }
}

/// Layout entries are ordered back-to-front. Quit controls are modal and their
/// `stage` is ignored; all other entries are visible only on their stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutItem {
    pub button: Button,
    pub stage: Stage,
    pub rect: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Availability {
    pub making_history: bool,
    pub serenity: bool,
    pub unit_tests: bool,
}

/// Unsupported callbacks are reported without changing state or performing an
/// external action. The caller can implement the indicated original callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    None,
    StageChanged(Stage),
    QuitConfirmationOpened,
    QuitConfirmationCancelled,
    QuitRequested,
    Unsupported(Button),
}

#[derive(Clone, Debug)]
pub struct Menu {
    stage: Stage,
    quit_confirmation: bool,
    hovered: Option<Button>,
    availability: Availability,
}

impl Menu {
    pub fn new(availability: Availability) -> Self {
        Self {
            stage: Stage::Main,
            quit_confirmation: false,
            hovered: None,
            availability,
        }
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn quit_confirmation(&self) -> bool {
        self.quit_confirmation
    }
    pub fn hovered(&self) -> Option<Button> {
        self.hovered
    }

    pub fn visible(&self, item: &LayoutItem) -> bool {
        let modal_button = matches!(item.button, Button::QuitCancel | Button::QuitConfirm);
        if self.quit_confirmation {
            return modal_button;
        }
        if modal_button || item.stage != self.stage {
            return false;
        }
        match item.button {
            Button::PlayEsaMissions | Button::BuyMakingHistory => !self.availability.making_history,
            Button::PlayMissions | Button::MissionBuilder => self.availability.making_history,
            Button::BuySerenity => !self.availability.serenity,
            Button::UnitTests => self.availability.unit_tests,
            _ => true,
        }
    }

    pub fn hit_test(&self, layout: &[LayoutItem], x: f32, y: f32) -> Option<Button> {
        layout
            .iter()
            .rev()
            .find(|item| self.visible(item) && item.rect.contains(x, y))
            .map(|item| item.button)
    }

    pub fn hover(&mut self, layout: &[LayoutItem], x: f32, y: f32) -> Option<Button> {
        self.hovered = self.hit_test(layout, x, y);
        self.hovered
    }

    pub fn click(&mut self, layout: &[LayoutItem], x: f32, y: f32) -> Outcome {
        let Some(button) = self.hit_test(layout, x, y) else {
            return Outcome::None;
        };
        let outcome = match button {
            Button::Start => {
                self.stage = Stage::Start;
                Outcome::StageChanged(self.stage)
            }
            Button::Back => {
                self.stage = Stage::Main;
                Outcome::StageChanged(self.stage)
            }
            Button::Quit => {
                self.quit_confirmation = true;
                Outcome::QuitConfirmationOpened
            }
            Button::QuitCancel => {
                self.quit_confirmation = false;
                Outcome::QuitConfirmationCancelled
            }
            Button::QuitConfirm => {
                self.quit_confirmation = false;
                Outcome::QuitRequested
            }
            other => Outcome::Unsupported(other),
        };
        self.hovered = None;
        outcome
    }

    /// Dismiss the quit dialog, or invoke the start-stage Back button.
    /// No implicit action is assigned to Back on the main stage.
    pub fn back(&mut self) -> Outcome {
        let outcome = if self.quit_confirmation {
            self.quit_confirmation = false;
            Outcome::QuitConfirmationCancelled
        } else if self.stage == Stage::Start {
            self.stage = Stage::Main;
            Outcome::StageChanged(self.stage)
        } else {
            Outcome::None
        };
        self.hovered = None;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(button: Button, stage: Stage, x: f32) -> LayoutItem {
        LayoutItem {
            button,
            stage,
            rect: Rect {
                x,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
        }
    }

    #[test]
    fn hover_hit_test_respects_bounds_order_and_stages() {
        let layout = [
            item(Button::Start, Stage::Main, 0.0),
            item(Button::Quit, Stage::Main, 0.0),
            item(Button::NewGame, Stage::Start, 10.0),
        ];
        let mut menu = Menu::new(Availability::default());
        assert_eq!(menu.hover(&layout, 0.0, 0.0), Some(Button::Quit));
        assert_eq!(menu.hover(&layout, 10.0, 0.0), None);
        assert_eq!(menu.hover(&layout, f32::NAN, 0.0), None);
        assert_eq!(
            menu.click(&layout[..1], 1.0, 1.0),
            Outcome::StageChanged(Stage::Start)
        );
        assert_eq!(menu.hit_test(&layout, 10.0, 1.0), Some(Button::NewGame));
        assert_eq!(
            menu.click(&layout, 10.0, 1.0),
            Outcome::Unsupported(Button::NewGame)
        );
        assert_eq!(menu.stage(), Stage::Start);
        assert_eq!(menu.back(), Outcome::StageChanged(Stage::Main));
        assert_eq!(menu.back(), Outcome::None);
    }

    #[test]
    fn quit_is_modal_and_requires_confirmation() {
        let layout = [
            item(Button::Quit, Stage::Main, 0.0),
            item(Button::QuitCancel, Stage::Main, 10.0),
            item(Button::QuitConfirm, Stage::Main, 20.0),
        ];
        let mut menu = Menu::new(Availability::default());
        assert_eq!(
            menu.click(&layout, 1.0, 1.0),
            Outcome::QuitConfirmationOpened
        );
        assert_eq!(menu.click(&layout, 1.0, 1.0), Outcome::None);
        assert_eq!(
            menu.click(&layout, 11.0, 1.0),
            Outcome::QuitConfirmationCancelled
        );
        assert_eq!(
            menu.click(&layout, 1.0, 1.0),
            Outcome::QuitConfirmationOpened
        );
        assert_eq!(menu.back(), Outcome::QuitConfirmationCancelled);
        assert_eq!(
            menu.click(&layout, 1.0, 1.0),
            Outcome::QuitConfirmationOpened
        );
        assert_eq!(menu.click(&layout, 21.0, 1.0), Outcome::QuitRequested);
        assert!(!menu.quit_confirmation());
    }

    #[test]
    fn expansion_and_test_button_visibility_matches_start() {
        let a = Availability {
            making_history: true,
            serenity: false,
            unit_tests: false,
        };
        let menu = Menu::new(a);
        let visible = |b| menu.visible(&item(b, Stage::Main, 0.0));
        assert!(!visible(Button::PlayEsaMissions));
        assert!(!visible(Button::BuyMakingHistory));
        assert!(visible(Button::PlayMissions));
        assert!(visible(Button::MissionBuilder));
        assert!(visible(Button::BuySerenity));
        assert!(!visible(Button::UnitTests));
        let menu = Menu::new(Availability {
            making_history: false,
            serenity: true,
            unit_tests: true,
        });
        assert!(menu.visible(&item(Button::PlayEsaMissions, Stage::Main, 0.0)));
        assert!(menu.visible(&item(Button::BuyMakingHistory, Stage::Main, 0.0)));
        assert!(!menu.visible(&item(Button::BuySerenity, Stage::Main, 0.0)));
        assert!(menu.visible(&item(Button::UnitTests, Stage::Main, 0.0)));
    }
}
