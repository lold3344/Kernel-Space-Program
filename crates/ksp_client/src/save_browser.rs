//! Continue Game: inspect installed campaigns without mutating the running session.
use crate::{OverlayImage, OverlayRect, SceneHandle, canvas, ksp_install};
use ksp_assets::saves::{self, Catalog};
use winit::keyboard::NamedKey;

pub fn scan() -> Result<Catalog, String> {
    let root = ksp_install::saves_root().ok_or("Set KSP_SAVES_DIR to your saves folder.")?;
    saves::scan(&root).map_err(|e| {
        eprintln!("Continue Game: {}: {e}", root.display());
        "Cannot read saves. Check KSP_SAVES_DIR.".into()
    })
}

#[derive(Default)]
pub struct Browser {
    pub result: Option<Result<Catalog, String>>,
    selected: usize,
    vessel: Option<usize>,
    pressed: Option<NamedKey>,
    traced: bool,
}

impl Browser {
    pub fn cancel_press(&mut self) {
        self.pressed = None;
    }

    pub fn trace_presented(&mut self) {
        if !self.traced && self.result.is_some() {
            eprintln!("Continue Game: catalog frame presented");
            self.traced = true;
        }
    }

    fn catalog(&self) -> Option<&Catalog> {
        self.result.as_ref()?.as_ref().ok()
    }

    // Returns true when the browser should close.
    pub fn key(&mut self, key: NamedKey) -> bool {
        use NamedKey::*;
        self.pressed = None;
        if key == Escape {
            return self.vessel.take().is_none();
        }
        let Some(catalog) = self.catalog() else {
            return false;
        };
        let Some(save) = catalog.saves.get(self.selected) else {
            return false;
        };
        let count = if self.vessel.is_some() {
            save.vessels.len()
        } else {
            catalog.saves.len()
        };
        if key == Enter && self.vessel.is_none() {
            eprintln!(
                "Continue Game: preview slot {}, {} vessels",
                self.selected + 1,
                save.vessels.len()
            );
            self.vessel = Some(0);
        } else if count > 0 {
            let current = self.vessel.as_mut().unwrap_or(&mut self.selected);
            *current = match key {
                ArrowUp | ArrowLeft => (*current + count - 1) % count,
                ArrowDown | ArrowRight => (*current + 1) % count,
                Home => 0,
                End => count - 1,
                _ => *current,
            };
        }
        false
    }

    fn content(&self) -> Vec<String> {
        let Some(result) = &self.result else {
            return vec!["Reading saved games...".into()];
        };
        let catalog = match result {
            Ok(c) => c,
            Err(e) => return vec![e.clone()],
        };
        let mut rows = Vec::new();
        if let Some(save) = catalog.saves.get(self.selected) {
            rows.push(format!(
                "Game {} / {}   |   {}",
                self.selected + 1,
                catalog.saves.len(),
                save.title
            ));
            rows.push(format!(
                "{}   |   KSP {}   |   UT {:.0} s   |   {}",
                save.mode,
                save.version,
                save.ut,
                if save.compatible { "compatible" } else { "incompatible" }
            ));
            let mut profile_parts = Vec::new();
            if let Some(funds) = save.funds {
                profile_parts.push(format!("Funds: {:.0}", funds));
            }
            if let Some(science) = save.science {
                profile_parts.push(format!("Science: {:.0}", science));
            }
            if let Some(rep) = save.reputation {
                profile_parts.push(format!("Rep: {:.1}", rep));
            }
            if save.ongoing_contracts > 0 {
                profile_parts.push(format!("Contracts: {}", save.ongoing_contracts));
            }
            if !profile_parts.is_empty() {
                rows.push(profile_parts.join("   |   "));
            }
            if let Some(last_write) = save.last_write {
                let datetime = format_system_time(last_write);
                rows.push(format!("Last saved: {datetime}"));
            }
            let n = save.vessels.len();
            if let Some(i) = self.vessel {
                if let Some(v) = save.vessels.get(i) {
                    rows.push(format!("Vessel {} / {n}   |   {v}", i + 1));
                } else {
                    rows.push("No vessels in this save.".into());
                }
            } else {
                rows.push(format!("Vessels: {n}   |   Enter to inspect"));
            }
        } else {
            rows.push("No readable persistent.sfs saves found.".into());
        }
        if catalog.skipped > 0 {
            rows.push(format!("Unreadable slots skipped: {}", catalog.skipped));
        }
        rows
    }

    fn panel([w, h]: [f32; 2]) -> OverlayRect {
        let width = (w * 0.94).min(680.);
        let height = (h * 0.94).min(304.);
        OverlayRect {
            x: (w - width) / 2.,
            y: (h - height) / 2.,
            width,
            height,
            color: [0.015, 0.025, 0.035, 0.98],
        }
    }

    fn buttons(
        &self,
        panel: OverlayRect,
    ) -> impl Iterator<Item = (NamedKey, &'static str, OverlayRect)> {
        use NamedKey::*;
        let can_browse = self.catalog().is_some_and(|c| !c.saves.is_empty());
        let mut buttons = Vec::new();
        if can_browse {
            buttons.extend([(ArrowLeft, "Previous"), (ArrowRight, "Next")]);
            if self.vessel.is_none() {
                buttons.push((Enter, "Inspect"));
            }
        }
        buttons.push((
            Escape,
            if self.vessel.is_some() {
                "Back"
            } else {
                "Close"
            },
        ));
        let step = panel.width / buttons.len() as f32;
        buttons
            .into_iter()
            .enumerate()
            .map(move |(i, (key, label))| {
                (
                    key,
                    label,
                    OverlayRect {
                        x: panel.x + step * (i as f32 + 0.05),
                        y: panel.y + panel.height * 0.8,
                        width: step * 0.9,
                        height: panel.height * 0.15,
                        color: [0.06, 0.16, 0.22, 1.],
                    },
                )
            })
    }

    pub fn pointer(&mut self, size: [f32; 2], point: Option<[f32; 2]>, down: bool) -> bool {
        let hit = self
            .buttons(Self::panel(size))
            .find(|(_, _, r)| point.is_some_and(|p| canvas::contains(*r, p)))
            .map(|(key, _, _)| key);
        if down {
            self.pressed = hit;
            return false;
        }
        self.pressed
            .take()
            .filter(|k| Some(*k) == hit)
            .is_some_and(|k| self.key(k))
    }

    pub fn draw(
        &self,
        size: [f32; 2],
        font: &canvas::Glyphs,
        texture: SceneHandle,
        images: &mut Vec<OverlayImage>,
    ) {
        let panel = Self::panel(size);
        let solid = |rect| OverlayImage {
            rect,
            texture,
            uv: font.solid_uv(),
        };
        images.push(solid(panel));
        let heading = "Continue Game   /   Read-only preview".to_string();
        for (i, line) in std::iter::once(heading).chain(self.content()).enumerate() {
            font.text(
                images,
                texture,
                OverlayRect {
                    x: panel.x + panel.width * 0.04,
                    width: panel.width * 0.92,
                    y: panel.y + panel.height * (0.05 + 0.15 * i as f32),
                    height: panel.height * 0.11,
                    color: if i == 0 { [0.4, 0.85, 1., 1.] } else { [1.; 4] },
                },
                &line,
            );
        }
        for (key, label, mut rect) in self.buttons(panel) {
            if self.pressed == Some(key) {
                rect.color = [0.14, 0.34, 0.42, 1.];
            }
            images.push(solid(rect));
            rect.y += rect.height * 0.2;
            rect.height *= 0.6;
            rect.color = [1.; 4];
            font.text(images, texture, rect, label);
        }
    }
}

fn format_system_time(time: std::time::SystemTime) -> String {
    use std::time::UNIX_EPOCH;
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs();
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let minutes = (secs % 3600) / 60;
    let year = 1970 + (days / 365);
    let month = ((days % 365) / 30) + 1;
    let day = (days % 30) + 1;
    format!("{year:04}-{month:02}-{day:02} {hours:02}:{minutes:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use NamedKey::*;

    #[test]
    fn format_system_time_formats_epoch_and_known_timestamps() {
        use std::time::{Duration, UNIX_EPOCH};
        assert_eq!(format_system_time(UNIX_EPOCH), "1970-01-01 00:00");
        let one_day = UNIX_EPOCH + Duration::from_secs(86400);
        assert_eq!(format_system_time(one_day), "1970-01-02 00:00");
        let mixed = UNIX_EPOCH + Duration::from_secs(86400 + 3600 + 60);
        assert_eq!(format_system_time(mixed), "1970-01-02 01:01");
    }

    #[test]
    fn inspect_wraps_and_escape_returns_to_the_same_slot() {
        let mut browser = Browser::default();
        assert!(browser.key(Escape));
        browser.result = Some(Ok(Catalog::default()));
        assert!(!browser.key(Enter));
        assert!(browser.content()[0].contains("No readable"));
        browser.result = Some(Ok(Catalog {
            saves: (0..2)
                .map(|i| saves::Save {
                    title: format!("Campaign {i}"),
                    mode: "SANDBOX".into(),
                    version: "1.12.5".into(),
                    ut: 42.,
                    vessels: vec!["Probe".into(), "Lander".into()],
                    compatible: true,
                    funds: None,
                    science: None,
                    reputation: None,
                    ongoing_contracts: 0,
                    vessel_count: 2,
                    last_write: None,
                })
                .collect(),
            skipped: 1,
        }));
        browser.key(ArrowLeft);
        let size = [800., 600.];
        let point = Some([485., 414.]);
        browser.pointer(size, point, true);
        browser.cancel_press();
        browser.pointer(size, point, false);
        assert!(browser.vessel.is_none());
        browser.pointer(size, point, true);
        browser.pointer(size, point, false);
        browser.key(ArrowUp);
        assert!(browser.content()[2].contains("Lander"));
        assert!(!browser.key(Escape));
        assert!(browser.content()[0].contains("Game 2 / 2"));
        assert!(browser.key(Escape));
    }
}
