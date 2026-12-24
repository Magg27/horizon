use super::presentation::FirstPresentation;
use super::started_fabric_bridge;
use hfc_runtime::{bridge::PlayerListFrame, minecraft::GuiDraw, snapshot::SnapshotJob};
use horizon_client::hud::{HudAtlas, HudBatch, HudVertex, Rect};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Key = (i32, i32, u64);

struct Extracted {
    key: Key,
    completed: Instant,
    first_attempt: bool,
    draws: Arc<Vec<GuiDraw>>,
    skin_locations: Arc<[String]>,
}

#[derive(Default)]
pub(in super::super) struct TabCache {
    worker: SnapshotJob<Option<Extracted>>,
    cached: Option<Extracted>,
    visible: bool,
    hide_pending: bool,
    font_epoch: Option<u64>,
    presentation: FirstPresentation,
    first_published: bool,
    warm_presented: bool,
    geometry: Option<Geometry>,
    names: NameCache,
    last_client_sync: Option<Instant>,
}

#[derive(Default)]
struct NameCache {
    entries: HashMap<u128, NameEntry>,
}

struct NameEntry {
    name: String,
    spectator: bool,
    display: Option<serde_json::Value>,
    team: Option<(Option<String>, serde_json::Value, serde_json::Value)>,
    language: u64,
    value: serde_json::Value,
}

impl NameCache {
    fn component(
        &mut self,
        player: &horizon_client::tab_list::TabPlayer,
        board: &horizon_client::scoreboard::Scoreboard,
    ) -> serde_json::Value {
        let team = player
            .display_name
            .is_none()
            .then(|| board.players_team(&player.name))
            .flatten();
        let spectator = player.game_mode == horizon_client::tab_list::SPECTATOR;
        let language = horizon_client::lang::generation();
        if let Some(old) = self.entries.get(&player.uuid)
            && old.name == player.name
            && old.spectator == spectator
            && old.display == player.display_name
            && old.language == language
            && match (&old.team, team) {
                (None, None) => true,
                (Some((color, prefix, suffix)), Some(team)) => {
                    *color == team.color && *prefix == team.prefix && *suffix == team.suffix
                }
                _ => false,
            }
        {
            super::profile::count("tab_name_cache_hits", 1);
            return old.value.clone();
        }
        let value =
            super::host_component(&horizon_client::tab_list::name_for_display(player, board));
        self.entries.insert(
            player.uuid,
            NameEntry {
                name: player.name.clone(),
                spectator,
                display: player.display_name.clone(),
                team: team
                    .map(|team| (team.color.clone(), team.prefix.clone(), team.suffix.clone())),
                language,
                value: value.clone(),
            },
        );
        super::profile::count("tab_name_cache_misses", 1);
        value
    }
}

fn epoch(atlas: &HudAtlas) -> u64 {
    (atlas.revision << 2) | (atlas.font.epoch() & 3)
}

impl TabCache {
    pub fn retain_names(&mut self, players: &[horizon_client::tab_list::TabPlayer]) {
        let ids: HashSet<_> = players.iter().map(|player| player.uuid).collect();
        self.names.entries.retain(|uuid, _| ids.contains(uuid));
    }

    pub fn name_component(
        &mut self,
        player: &horizon_client::tab_list::TabPlayer,
        board: &horizon_client::scoreboard::Scoreboard,
    ) -> serde_json::Value {
        self.names.component(player, board)
    }

    pub fn poll(&mut self) {
        match self.worker.poll() {
            Some(Ok(Some(extracted))) if self.visible => {
                self.presentation.resolve();
                if extracted.draws.is_empty() {
                    super::profile::count("tab_empty_results", 1);
                } else if !self.first_published {
                    self.first_published = true;
                    if super::profile::enabled()
                        && let Some(opened) = self.presentation.opened_at()
                    {
                        eprintln!(
                            "HFC tab first accepted: elapsed={:?} draws={}",
                            opened.elapsed(),
                            extracted.draws.len()
                        );
                    }
                }
                if self
                    .cached
                    .as_ref()
                    .is_none_or(|old| old.key != extracted.key || old.draws != extracted.draws)
                {
                    self.geometry = None;
                }
                self.cached = Some(extracted);
            }
            Some(Err(_)) => {
                self.cached = None;
                self.geometry = None;
                self.presentation.resolve();
                log::warn!("Fabric player-list worker panicked");
            }
            _ => {}
        }
        if self.hide_pending && !self.worker.busy() {
            self.start_hide();
        }
    }

    pub fn open(&mut self) {
        self.presentation.open(Instant::now());
    }

    pub fn defer_native(&self) -> bool {
        if self
            .presentation
            .defer_native(Instant::now(), self.worker.busy() || self.hide_pending)
        {
            super::profile::count("tab_native_deferred", 1);
            true
        } else {
            false
        }
    }

    pub fn hide(&mut self) {
        self.presentation.hide();
        self.first_published = false;
        self.warm_presented = false;
        if self.cached.as_ref().is_some_and(|cached| cached.completed.elapsed() > Duration::from_secs(30)) {
            self.cached = None;
            self.geometry = None;
        }
        if self.visible {
            self.visible = false;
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

    pub fn active(&self) -> bool {
        self.visible || self.worker.busy() || self.hide_pending
    }

    pub fn run_ticks(&mut self, count: usize) -> bool {
        if count == 0 || self.worker.busy() || self.hide_pending {
            return false;
        }
        let Some(bridge) = started_fabric_bridge() else { return false; };
        self.worker.start(move || {
            let wait = Instant::now();
            if let Ok(mut bridge) = bridge.lock() {
                let waited = wait.elapsed();
                let start = Instant::now();
                let before = bridge.interp.heap.object_count();
                for _ in 0..count {
                    bridge.client_tick();
                }
                if super::profile::enabled() && (start.elapsed() >= Duration::from_millis(10) || waited >= Duration::from_millis(10)) {
                    eprintln!("HFC worker ticks: count={count} wait={waited:?} elapsed={:?} heap_before={before} heap_after={}", start.elapsed(), bridge.interp.heap.object_count());
                }
            }
            None
        }).unwrap_or(false)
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

    pub fn client_sync_due(&self) -> bool {
        !self.visible
            && !self.worker.busy()
            && !self.hide_pending
            && self
                .last_client_sync
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(250))
    }

    pub fn sync_client_frame(&mut self, frame: PlayerListFrame) {
        let Some(bridge) = started_fabric_bridge() else {
            return;
        };
        match self.worker.start(move || {
            if let Ok(mut bridge) = bridge.lock()
                && let Err(error) = bridge.sync_client_player_list(&frame)
            {
                log::warn!("Fabric client state synchronization failed: {error}");
            }
            None
        }) {
            Ok(true) => self.last_client_sync = Some(Instant::now()),
            Ok(false) => {}
            Err(error) => log::warn!("Could not start Fabric client state worker: {error}"),
        }
    }

    pub fn refresh_due(&self, width: i32, height: i32, atlas: &HudAtlas) -> bool {
        !self.worker.busy()
            && !self.hide_pending
            && (!self.visible
                || refresh_due(
                    self.cached.as_ref(),
                    (width, height, epoch(atlas)),
                    Instant::now(),
                ))
    }

    pub fn submit(
        &mut self,
        frame: PlayerListFrame,
        atlas: &HudAtlas,
        scale: i32,
        requested_scale: i32,
        pending_ticks: usize,
    ) -> bool {
        let Some(bridge) = started_fabric_bridge() else {
            self.presentation.resolve();
            return false;
        };
        let key = (frame.width, frame.height, epoch(atlas));
        let font = (self.font_epoch != Some(key.2)).then(|| atlas.font.metrics_loader());
        let first_attempt = !self.visible;
        match self.worker.start(move || {
            let wait = Instant::now();
            let mut bridge = match bridge.lock() {
                Ok(bridge) => bridge,
                Err(_) => {
                    log::warn!("Fabric player-list bridge mutex poisoned");
                    return Some(Extracted {
                        key,
                        completed: Instant::now(),
                        first_attempt,
                        draws: Arc::new(Vec::new()),
                        skin_locations: Arc::from([]),
                    });
                }
            };
            let waited = wait.elapsed();
            let start = Instant::now();
            let before = bridge.interp.heap.object_count();
            for _ in 0..pending_ticks {
                bridge.client_tick();
            }
            if let Some(load_font) = font {
                let font = load_font();
                bridge.interp.heap.gui_font.set(key.2, move |component| {
                    let text = horizon_client::component::to_text(component, &mut |s| {
                        horizon_client::text::Text::literal(s)
                    });
                    font.width_text(&text) as i32
                });
            }
            let draws = match bridge.sync_gui_dimensions(frame.width, frame.height, scale, requested_scale).and_then(|()| bridge.render_player_list(&frame)) {
                Ok(draws) => draws.unwrap_or_default(),
                Err(error) => {
                    log::warn!("Fabric player list callback failed: {error}");
                    Vec::new()
                }
            };
            if super::profile::enabled() {
                eprintln!("HFC worker extract: wait={waited:?} elapsed={:?} heap_before={before} heap_after={}", start.elapsed(), bridge.interp.heap.object_count());
            }
            Some(Extracted {
                key,
                completed: Instant::now(),
                first_attempt,
                skin_locations: face_skin_locations(&draws),
                draws: Arc::new(draws),
            })
        }) {
            Ok(true) => {
                self.visible = true;
                self.last_client_sync = Some(Instant::now());
                self.font_epoch = Some(key.2);
                true
            }
            Ok(false) => false,
            Err(error) => {
                self.cached = None;
                self.geometry = None;
                self.presentation.resolve();
                log::warn!("Could not start Fabric extraction worker: {error}");
                false
            }
        }
    }

    pub fn draws(
        &mut self,
        width: i32,
        height: i32,
        atlas: &HudAtlas,
    ) -> Option<(Arc<Vec<GuiDraw>>, Arc<[String]>)> {
        let cached = self.cached.as_ref()?;
        if !replay_allowed(
            cached,
            (width, height, epoch(atlas)),
            self.presentation.opened_at(),
            self.first_published,
            Instant::now(),
        ) {
            return None;
        }
        if !self.first_published && !self.warm_presented {
            self.warm_presented = true;
            super::profile::count("tab_warm_reopens", 1);
            if super::profile::enabled()
                && let Some(opened) = self.presentation.opened_at()
            {
                eprintln!(
                    "HFC tab warm replay: elapsed={:?} draws={}",
                    opened.elapsed(),
                    cached.draws.len()
                );
            }
        }
        Some((
            Arc::clone(&cached.draws),
            Arc::clone(&cached.skin_locations),
        ))
    }

    pub fn replay_cached(&self, batch: &mut HudBatch, atlas: &HudAtlas) -> bool {
        let Some(geometry) = &self.geometry else {
            return false;
        };
        let validation = super::profile::span("tab_geometry_validate");
        if geometry.key != geometry_key(batch, atlas)
            || geometry.faces.iter().any(|(skin, rect)| atlas.sprites.get(skin).map(rect_key) != *rect)
        {
            return false;
        }
        drop(validation);
        let _copy = super::profile::span("tab_geometry_copy");
        batch.vertices.extend_from_slice(&geometry.vertices);
        super::profile::count("geometry_hits", 1);
        true
    }

    pub fn remember_geometry(&mut self, batch: &HudBatch, atlas: &HudAtlas, draws: &[GuiDraw], start: usize) {
        self.geometry = None;
        let mut faces: HashMap<String, Option<RectKey>> = HashMap::new();
        for draw in draws {
            match draw {
                GuiDraw::Item { .. } => return,
                GuiDraw::Text { text, component, .. } => {
                    if dynamic_text(text) || component.as_ref().is_some_and(dynamic_component) { return; }
                    if let Some(component) = component {
                        inline_atlas_dependencies(component, atlas, &mut faces);
                    }
                }
                GuiDraw::PlayerFace { skin, fallback, .. } => {
                    let packed = horizon_client::skins::packed_face_key(skin);
                    for key in [
                        packed.as_str(),
                        skin.strip_prefix("minecraft:").unwrap_or(skin),
                        fallback.strip_prefix("minecraft:").unwrap_or(fallback),
                    ] {
                        if !faces.contains_key(key) {
                            faces.insert(key.to_owned(), atlas.sprites.get(key).map(rect_key));
                        }
                    }
                }
                GuiDraw::Blit { texture, .. } => {
                    let name = texture.strip_prefix("minecraft:").unwrap_or(texture);
                    let key = if atlas.sprites.contains_key(name) {
                        name.to_owned()
                    } else {
                        format!("gui/sprites/{name}")
                    };
                    let Some(rect) = atlas.sprites.get(&key) else {
                        return;
                    };
                    if !faces.contains_key(&key) {
                        faces.insert(key, Some(rect_key(rect)));
                    }
                }
                _ => {}
            }
        }
        self.geometry = Some(Geometry {
            key: geometry_key(batch, atlas),
            faces: faces.into_iter().collect(),
            vertices: batch.vertices[start..].to_vec(),
        });
        super::profile::count("geometry_builds", 1);
    }

}

type GeometryKey = (u64, u64, u64, u32, u32, u32);
type RectKey = (u32, u32, u32, u32, u32, u32);

struct Geometry {
    key: GeometryKey,
    faces: Vec<(String, Option<RectKey>)>,
    vertices: Vec<HudVertex>,
}

fn rect_key(r: &Rect) -> RectKey {
    (r.u0.to_bits(), r.v0.to_bits(), r.u1.to_bits(), r.v1.to_bits(), r.w, r.h)
}

fn inline_atlas_dependencies(
    value: &serde_json::Value,
    atlas: &HudAtlas,
    keys: &mut HashMap<String, Option<RectKey>>,
) {
    match value {
        serde_json::Value::Array(items) => {
            for v in items { inline_atlas_dependencies(v, atlas, keys); }
        }
        serde_json::Value::Object(fields) => {
            if fields.get("object").and_then(|v| v.as_str()) == Some("atlas")
                && let Some(sprite) = fields.get("sprite").and_then(|v| v.as_str())
            {
                let key = sprite.strip_prefix("minecraft:").unwrap_or(sprite);
                if !keys.contains_key(key) {
                    keys.insert(key.to_owned(), atlas.sprites.get(key).map(rect_key));
                }
            }
            for v in fields.values() { inline_atlas_dependencies(v, atlas, keys); }
        }
        _ => {}
    }
}

fn geometry_key(batch: &HudBatch, atlas: &HudAtlas) -> GeometryKey {
    (
        atlas.revision,
        atlas.font.epoch(),
        atlas.object_skins_revision,
        batch.scale.to_bits(),
        batch.width.to_bits(),
        batch.height.to_bits(),
    )
}

pub(super) fn face_skin_locations(draws: &[GuiDraw]) -> Arc<[String]> {
    let mut seen = HashSet::new();
    draws
        .iter()
        .filter_map(|draw| match draw {
            GuiDraw::PlayerFace { skin, .. } => Some(skin.as_str()),
            _ => None,
        })
        .filter(|skin| skin.starts_with("skins/") || *skin == "horizon/offline_skin")
        .filter(|skin| seen.insert(*skin))
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .into()
}

fn dynamic_text(text: &str) -> bool {
    text.contains("§k") || text.contains("§K")
}

fn dynamic_component(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(s) => dynamic_text(s),
        serde_json::Value::Array(items) => items.iter().any(dynamic_component),
        serde_json::Value::Object(fields) => {
            fields.get("obfuscated").is_some_and(|v| v.as_bool() != Some(false))
                || fields.get("object").is_some_and(|v| v.as_str() == Some("player"))
                || fields.values().any(dynamic_component)
        }
        _ => false,
    }
}

fn replay_allowed(
    cached: &Extracted,
    key: Key,
    opened: Option<Instant>,
    fresh: bool,
    now: Instant,
) -> bool {
    cached.key == key
        && !cached.draws.is_empty()
        && opened.is_some_and(|opened| {
            fresh
                || (now.saturating_duration_since(opened) < Duration::from_millis(750)
                    && opened.saturating_duration_since(cached.completed)
                        <= Duration::from_secs(30))
        })
}

fn refresh_due(cached: Option<&Extracted>, key: Key, now: Instant) -> bool {
    cached.is_none_or(|cached| {
        cached.key != key
            || now.saturating_duration_since(cached.completed)
                >= Duration::from_millis(if cached.first_attempt && cached.draws.is_empty() {
                    50
                } else {
                    250
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_cache_preserves_formatting_and_updates_only_changed_inputs() {
        let mut cache = NameCache::default();
        let mut board = horizon_client::scoreboard::Scoreboard::default();
        let mut player = horizon_client::tab_list::TabPlayer::new(1, "Player");
        board.add_team("team").prefix = serde_json::json!({"text":"A ","color":"red"});
        board.add_to_team(&player.name, "team");
        let first = cache.component(&player, &board);
        player.latency = 123;
        assert_eq!(cache.component(&player, &board), first);
        board.team_mut("team").unwrap().prefix = serde_json::json!({"text":"B ","color":"blue"});
        let changed = cache.component(&player, &board);
        assert_ne!(changed, first);
        assert_eq!(
            changed,
            super::super::host_component(&horizon_client::tab_list::name_for_display(
                &player, &board
            ))
        );
        player.game_mode = horizon_client::tab_list::SPECTATOR;
        let spectator = cache.component(&player, &board);
        assert_ne!(spectator, changed);
        player.display_name = Some(serde_json::json!({"text":"Custom","bold":true}));
        let custom = cache.component(&player, &board);
        assert_ne!(custom, spectator);
        assert_eq!(
            custom,
            super::super::host_component(&horizon_client::tab_list::name_for_display(
                &player, &board
            ))
        );
    }

    #[test]
    fn downloaded_faces_are_retained_once_per_display_list() {
        let face = |skin: &str| GuiDraw::PlayerFace {
            skin: skin.into(),
            fallback: "entity/player/wide/steve".into(),
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        let draws = [
            face("skins/one"),
            face("skins/one"),
            face("entity/player/wide/steve"),
            face("horizon/offline_skin"),
            face("skins/two"),
        ];
        assert_eq!(
            face_skin_locations(&draws).as_ref(),
            &["skins/one", "horizon/offline_skin", "skins/two"]
        );
    }

    #[test]
    fn geometry_never_freezes_dynamic_text() {
        assert!(dynamic_text("hello §Kworld"));
        assert!(dynamic_component(&serde_json::json!({"extra":[{"text":"x","obfuscated":true}]})));
        assert!(dynamic_component(&serde_json::json!({"object":"player","player":"Name"})));
        assert!(!dynamic_component(&serde_json::json!({"text":"x","bold":true,"extra":[{"object":"atlas","sprite":"minecraft:icon/link"}]})));
    }

    #[test]
    fn geometry_detects_relocated_skin_slots() {
        let rect = Rect { u0: 0.1, v0: 0.2, u1: 0.3, v1: 0.4, w: 64, h: 64 };
        let moved = Rect { u0: 0.2, ..rect };
        assert_ne!(rect_key(&rect), rect_key(&moved));
    }

    #[test]
    fn first_empty_result_retries_after_a_tick_but_later_empty_results_wait() {
        let now = Instant::now();
        let key = (640, 360, 1);
        let mut cached = Extracted {
            key,
            completed: now,
            first_attempt: true,
            draws: Arc::new(Vec::new()),
            skin_locations: Arc::from([]),
        };
        assert!(!refresh_due(
            Some(&cached),
            key,
            now + Duration::from_millis(49)
        ));
        assert!(refresh_due(
            Some(&cached),
            key,
            now + Duration::from_millis(50)
        ));
        cached.first_attempt = false;
        assert!(!refresh_due(
            Some(&cached),
            key,
            now + Duration::from_millis(50)
        ));
        assert!(refresh_due(
            Some(&cached),
            key,
            now + Duration::from_millis(250)
        ));
    }

    #[test]
    fn reopen_replays_only_recent_matching_draws_until_new_extraction() {
        let now = Instant::now();
        let key = (640, 360, 1);
        let cached = Extracted {
            key,
            completed: now,
            first_attempt: false,
            draws: Arc::new(vec![GuiDraw::PlayerFace {
                skin: "skins/one".into(),
                fallback: "entity/player/wide/steve".into(),
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }]),
            skin_locations: Arc::from([]),
        };
        let reopened = now + Duration::from_secs(4);
        assert!(!replay_allowed(&cached, key, None, false, reopened));
        assert!(replay_allowed(
            &cached,
            key,
            Some(reopened),
            false,
            reopened
        ));
        assert!(!replay_allowed(
            &cached,
            (640, 360, 2),
            Some(reopened),
            false,
            reopened
        ));
        assert!(!replay_allowed(
            &cached,
            key,
            Some(reopened),
            false,
            reopened + Duration::from_millis(750)
        ));
        assert!(replay_allowed(
            &cached,
            key,
            Some(reopened),
            true,
            reopened + Duration::from_secs(1)
        ));
        let late = now + Duration::from_secs(31);
        assert!(!replay_allowed(&cached, key, Some(late), false, late));
    }

    #[test]
    fn refreshes_held_overlay_and_invalidates_dimensions_and_font() {
        let now = Instant::now();
        let key = (640, 360, 1);
        let cached = Extracted {
            key,
            completed: now,
            first_attempt: false,
            draws: Arc::new(Vec::new()),
            skin_locations: Arc::from([]),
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
