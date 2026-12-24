use super::started_fabric_bridge;
use hfc_runtime::{bridge::PlayerListFrame, minecraft::GuiDraw, snapshot::SnapshotJob};
use horizon_client::hud::HudAtlas;
use std::time::{Duration, Instant};

type Key = (i32, i32, u64);

struct Extracted {
    key: Key,
    completed: Instant,
    draws: Vec<GuiDraw>,
}

#[derive(Default)]
pub(in super::super) struct TabCache {
    worker: SnapshotJob<Option<Extracted>>,
    cached: Option<Extracted>,
    visible: bool,
    hide_pending: bool,
    font_epoch: Option<u64>,
}

fn epoch(atlas: &HudAtlas) -> u64 {
    (atlas.revision << 2) | (atlas.font.epoch() & 3)
}

impl TabCache {
    pub fn poll(&mut self) {
        match self.worker.poll() {
            Some(Ok(Some(extracted))) if self.visible => self.cached = Some(extracted),
            Some(Err(_)) => log::warn!("Fabric player-list worker panicked"),
            _ => {}
        }
        if self.hide_pending && !self.worker.busy() {
            self.start_hide();
        }
    }

    pub fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            self.cached = None;
            self.worker.invalidate();
            self.hide_pending = true;
        }
        if self.hide_pending && !self.worker.busy() {
            self.start_hide();
        }
    }

    fn start_hide(&mut self) {
        let Some(bridge) = started_fabric_bridge() else {
            self.hide_pending = false;
            return;
        };
        match self.worker.start(move || {
            if let Ok(mut bridge) = bridge.lock()
                && let Err(error) = bridge.set_player_list_visible(false)
            {
                log::warn!("Fabric player list visibility callback failed: {error}");
            }
            None
        }) {
            Ok(true) => self.hide_pending = false,
            Ok(false) => {}
            Err(error) => log::warn!("Could not start Fabric visibility worker: {error}"),
        }
    }

    pub fn reset(&mut self) {
        self.worker.finish();
        *self = Self::default();
        if let Some(bridge) = started_fabric_bridge()
            && let Ok(mut bridge) = bridge.lock()
        {
            bridge.reset_player_list();
        }
    }

    pub fn refresh_due(&self, width: i32, height: i32, atlas: &HudAtlas) -> bool {
        !self.worker.busy()
            && !self.hide_pending
            && refresh_due(
                self.cached.as_ref(),
                (width, height, epoch(atlas)),
                Instant::now(),
            )
    }

    pub fn submit(&mut self, frame: PlayerListFrame, atlas: &HudAtlas) {
        let Some(bridge) = started_fabric_bridge() else {
            return;
        };
        let key = (frame.width, frame.height, epoch(atlas));
        let font = (self.font_epoch != Some(key.2)).then(|| atlas.font.metrics_loader());
        match self.worker.start(move || {
            let mut bridge = bridge.lock().ok()?;
            if let Some(load_font) = font {
                let font = load_font();
                bridge.interp.heap.gui_font.set(key.2, move |component| {
                    let text = horizon_client::component::to_text(component, &mut |s| {
                        horizon_client::text::Text::literal(s)
                    });
                    font.width_text(&text) as i32
                });
            }
            let draws = match bridge.render_player_list(&frame) {
                Ok(draws) => draws.unwrap_or_default(),
                Err(error) => {
                    log::warn!("Fabric player list callback failed: {error}");
                    Vec::new()
                }
            };
            Some(Extracted {
                key,
                completed: Instant::now(),
                draws,
            })
        }) {
            Ok(true) => {
                self.visible = true;
                self.font_epoch = Some(key.2);
            }
            Ok(false) => {}
            Err(error) => log::warn!("Could not start Fabric extraction worker: {error}"),
        }
    }

    pub fn draws(&self, width: i32, height: i32, atlas: &HudAtlas) -> Option<&[GuiDraw]> {
        let cached = self.cached.as_ref()?;
        (cached.key == (width, height, epoch(atlas)) && !cached.draws.is_empty())
            .then_some(cached.draws.as_slice())
    }
}

fn refresh_due(cached: Option<&Extracted>, key: Key, now: Instant) -> bool {
    cached.is_none_or(|cached| {
        cached.key != key
            || now.saturating_duration_since(cached.completed) >= Duration::from_millis(250)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_held_overlay_and_invalidates_dimensions_and_font() {
        let now = Instant::now();
        let key = (640, 360, 1);
        let cached = Extracted {
            key,
            completed: now,
            draws: Vec::new(),
        };
        assert!(refresh_due(None, key, now));
        assert!(!refresh_due(
            Some(&cached),
            key,
            now + Duration::from_millis(249)
        ));
        assert!(refresh_due(
            Some(&cached),
            key,
            now + Duration::from_millis(250)
        ));
        assert!(refresh_due(Some(&cached), (800, 360, 1), now));
        assert!(refresh_due(Some(&cached), (640, 360, 2), now));
    }
}
