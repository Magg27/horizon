//! Replaying a Fabric screen's recorded display list, and following and
//! driving the screen a mod installed.

use super::super::{Game, Screen};
use horizon_client::hud::{HudBatch, rgba};
use horizon_client::items::ItemStack;
use winit::keyboard::KeyCode;

use super::get_fabric_bridge;
use super::keys::{sdl_button, sdl_keycode, sdl_scancode};
use super::textures::{fabric_texture_rects, texture_initial, upload_fabric_textures};
use hfc_runtime::minecraft::GuiDraw;

/// GuiGraphics colour is ARGB; the HUD vertex colour is ABGR.
pub(super) fn abgr(color: u32) -> u32 {
    let [a, r, g, b] = color.to_be_bytes();
    rgba(r, g, b, a)
}

pub(in super::super) fn translate_draw(draw: &mut GuiDraw, dx: i32, dy: i32) {
    match draw {
        GuiDraw::Fill { x1, y1, x2, y2, .. } => {
            *x1 += dx;
            *y1 += dy;
            *x2 += dx;
            *y2 += dy;
        }
        GuiDraw::Gradient { x1, y1, x2, y2, .. } => {
            *x1 += dx;
            *y1 += dy;
            *x2 += dx;
            *y2 += dy;
        }
        GuiDraw::Text { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        GuiDraw::Item { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        GuiDraw::Blit { x, y, .. } | GuiDraw::PlayerFace { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        GuiDraw::Scissor { x1, y1, x2, y2 } => {
            *x1 += dx;
            *y1 += dy;
            *x2 += dx;
            *y2 += dy;
        }
        GuiDraw::ScissorOff => {}
    }
}

pub(in super::super) fn host_component(text: &horizon_client::text::Text) -> serde_json::Value {
    use horizon_client::text::{InlineObject, Text};
    let parts: Vec<_> = text.resolved().spans.iter().map(|span| {
        let mut part = Text::default();
        part.spans.push(span.clone());
        let mut component = part.component();
        match &span.style.inline_object {
            Some(InlineObject::Atlas { atlas, sprite, fallback }) => {
                component.as_object_mut().unwrap().remove("text");
                component["object"] = serde_json::json!("atlas");
                component["atlas"] = serde_json::json!(atlas);
                component["sprite"] = serde_json::json!(sprite);
                component["fallback"] = serde_json::json!(fallback);
            }
            Some(InlineObject::Player { profile, hat, fallback }) => {
                component.as_object_mut().unwrap().remove("text");
                component["object"] = serde_json::json!("player");
                component["player"] = profile.clone();
                component["hat"] = serde_json::json!(hat);
                component["fallback"] = serde_json::json!(fallback);
            }
            None => {}
        }
        component
    }).collect();
    serde_json::json!({"text": "", "extra": parts})
}

pub(super) fn sync_gui_font(bridge: &mut hfc_runtime::bridge::FabricBridge, atlas: &horizon_client::hud::HudAtlas) {
    let epoch = (atlas.revision << 2) | (atlas.font.epoch() & 3);
    if bridge.interp.heap.gui_font.epoch() != Some(epoch) {
        let font = atlas.font.metrics_copy();
        bridge.interp.heap.gui_font.set(epoch, move |component| {
            let text = horizon_client::component::to_text(component, &mut |s| horizon_client::text::Text::literal(s));
            font.width_text(&text) as i32
        });
    }
}

/// Replay a recorded `GuiGraphicsExtractor` display list through the
/// HUD batch. Fabric screens and host-menu contribution widgets share it.
pub(in super::super) fn replay_fabric_draws(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    draws: Vec<hfc_runtime::minecraft::GuiDraw>,
    game: Option<&Game<'_>>,
) {
    replay_fabric_draws_ref(batch, atlas, &draws, game);
}

pub(in super::super) fn replay_fabric_draws_ref(
    batch: &mut HudBatch,
    atlas: &horizon_client::hud::HudAtlas,
    draws: &[GuiDraw],
    game: Option<&Game<'_>>,
) {
    // Every caller replays through here, so the images the blits name (a mod's
    // icons and sprites) are in the atlas whichever screen opened them.
    upload_fabric_textures(batch, atlas, draws);
    let mut scissors: Vec<(f32, f32, f32, f32)> = Vec::new();
    let mut clip_start = batch.vertices.len();
    for draw in draws {
        match *draw {
            hfc_runtime::minecraft::GuiDraw::Fill {
                x1,
                y1,
                x2,
                y2,
                color,
            } => {
                let (x, w) = (x1.min(x2) as f32, (x2 - x1).abs() as f32);
                let (y, h) = (y1.min(y2) as f32, (y2 - y1).abs() as f32);
                batch.fill(atlas, x, y, w, h, abgr(color as u32));
            }
            hfc_runtime::minecraft::GuiDraw::Gradient {
                x1,
                y1,
                x2,
                y2,
                color_from,
                color_to,
                horizontal,
            } => {
                let (x, w) = (x1.min(x2) as f32, (x2 - x1).abs() as f32);
                let (y, h) = (y1.min(y2) as f32, (y2 - y1).abs() as f32);
                let (from, to) = (abgr(color_from as u32), abgr(color_to as u32));
                if horizontal {
                    batch.fill_gradient_horizontal(atlas, (x, y, w, h), from, to);
                } else {
                    batch.fill_gradient(atlas, (x, y, w, h), from, to);
                }
            }
            hfc_runtime::minecraft::GuiDraw::Text { ref text, x, y, color, ref component, matrix, subpixel, shadow } => {
                let (x, y) = (x as f32 + subpixel[0], y as f32 + subpixel[1]);
                let start = batch.vertices.len();
                if let Some(component) = component {
                    let styled = horizon_client::component::to_text(&component, &mut |s| horizon_client::text::Text::literal(s));
                    batch.text_styled(atlas, &styled, x, y, abgr(color as u32), shadow);
                } else if !text.is_empty() && text != "null" && !text.starts_with("[Object ") {
                    batch.text(atlas, &text, x, y, abgr(color as u32), shadow);
                }
                let [a, b, c, d] = matrix;
                for vertex in &mut batch.vertices[start..] {
                    let [dx, dy] = [vertex.pos[0] - x, vertex.pos[1] - y];
                    vertex.pos = [x + a * dx + c * dy, y + b * dx + d * dy];
                }
            }
            hfc_runtime::minecraft::GuiDraw::Item {
                ref item,
                x,
                y,
                size,
                rotation,
            } => {
                if let Some(game) = game {
                    // Draw the item through the game's GUI item renderer at
                    // its 16 px size, turned about its vertical axis, then
                    // scale what it drew to the requested square.
                    let (x, y) = (x as f32, y as f32);
                    let start = batch.vertices.len();
                    let stack = ItemStack::new(&item, 1);
                    if rotation == 0.0 {
                        game.draw_item_model(batch, &stack, x, y);
                    } else {
                        game.draw_item_model_rotated(batch, &stack, x, y, rotation);
                    }
                    let scale = size.max(1) as f32 / 16.0;
                    if scale != 1.0 {
                        for vertex in &mut batch.vertices[start..] {
                            vertex.pos[0] = x + (vertex.pos[0] - x) * scale;
                            vertex.pos[1] = y + (vertex.pos[1] - y) * scale;
                        }
                    }
                }
            }
            GuiDraw::PlayerFace {
                ref skin,
                ref fallback,
                x,
                y,
                width,
                height,
            } => {
                let packed_key = horizon_client::skins::packed_face_key(skin);
                let packed = atlas.sprites.get(&packed_key).copied();
                let rect = packed
                    .or_else(|| {
                        atlas
                            .sprites
                            .get(skin.strip_prefix("minecraft:").unwrap_or(skin))
                            .copied()
                    })
                    .or_else(|| {
                        atlas
                            .sprites
                            .get(fallback.strip_prefix("minecraft:").unwrap_or(fallback))
                            .copied()
                    });
                if let Some(rect) = rect {
                    let (du, dv) = (rect.u1 - rect.u0, rect.v1 - rect.v0);
                    let (offsets, v, step_x, step_y) = if packed.is_some() {
                        ([0.0, 0.5], 0.0, 0.5, 1.0)
                    } else {
                        ([0.125, 0.625], 0.125, 0.125, 0.125)
                    };
                    for u in offsets {
                        let mut face = rect;
                        face.u0 = rect.u0 + du * u;
                        face.u1 = rect.u0 + du * (u + step_x);
                        face.v0 = rect.v0 + dv * v;
                        face.v1 = rect.v0 + dv * (v + step_y);
                        batch.rect_uv(
                            x as f32,
                            y as f32,
                            width as f32,
                            height as f32,
                            face,
                            u32::MAX,
                        );
                    }
                }
            }
            hfc_runtime::minecraft::GuiDraw::Blit {
                ref texture,
                x,
                y,
                width,
                height,
                u0,
                u1,
                v0,
                v1,
            } => {
                let name = texture.strip_prefix("minecraft:").unwrap_or(&texture);
                // A widget identifier is `minecraft:widget/button`; the
                // HUD atlas stores the same vanilla sprite as
                // `gui/sprites/widget/button`. Try both names before giving
                // up, so Fabric screens get the real widget textures rather
                // than text floating over the world.
                let sprite = if atlas.sprites.contains_key(name) {
                    Some(name.to_string())
                } else if atlas.sprites.contains_key(&format!("gui/sprites/{name}")) {
                    Some(format!("gui/sprites/{name}"))
                } else {
                    None
                };
                if let Some(sprite) = sprite {
                    // `blitSprite` honours the sprite's `gui.scaling`: a
                    // 20 px button keeps its 3 px borders rather than
                    // squeezing the 200 px sprite.
                    horizon_client::ui::blit_sprite(
                        batch,
                        atlas,
                        &sprite,
                        x as f32,
                        y as f32,
                        width as f32,
                        height as f32,
                        u32::MAX,
                    );
                } else if let Ok(rects) = fabric_texture_rects().lock()
                    && let Some(mut rect) = rects.get(texture).copied()
                {
                    // A mod's registered texture (its own icon, an image it
                    // read with `NativeImage.read` and registered through
                    // `TextureManager`): decoded and placed in the atlas's
                    // run-time region on the frame it first appeared. The blit
                    // may name only part of it, which is how a nine-slice frame
                    // draws its corners and edges from one sheet.
                    let u0 = u0.clamp(0.0, 1.0);
                    let u1 = u1.clamp(0.0, 1.0);
                    let v0 = v0.clamp(0.0, 1.0);
                    let v1 = v1.clamp(0.0, 1.0);
                    if (u0, u1, v0, v1) != (0.0, 1.0, 0.0, 1.0) {
                        let (left, top) = (rect.u0, rect.v0);
                        let (span_u, span_v) = (rect.u1 - rect.u0, rect.v1 - rect.v0);
                        rect.u0 = left + span_u * u0;
                        rect.u1 = left + span_u * u1;
                        rect.v0 = top + span_v * v0;
                        rect.v1 = top + span_v * v1;
                    }
                    batch.rect_uv(
                        x as f32,
                        y as f32,
                        width as f32,
                        height as f32,
                        rect,
                        u32::MAX,
                    );
                } else if name.contains("textures/gui/") {
                    // Full GUI backgrounds, separators and panel textures
                    // are not sprites in the HUD atlas. A dark translucent
                    // fill keeps a Fabric screen readable over the world
                    // until a GUI texture atlas can supply the exact image.
                    let color = if name.contains("background") {
                        rgba(0, 0, 0, 190)
                    } else if name.contains("separator") {
                        rgba(0, 0, 0, 130)
                    } else {
                        rgba(0, 0, 0, 90)
                    };
                    batch.fill(
                        atlas,
                        x as f32,
                        y as f32,
                        width as f32,
                        height as f32,
                        color,
                    );
                } else {
                    // A mod's own registered texture is not in Horizon's
                    // HUD atlas. Draw a deterministic tile instead of an
                    // empty cell, so a list of icons stays readable.
                    let hash = name.bytes().fold(2_166_136_261u32, |hash, byte| {
                        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
                    });
                    let color = rgba(
                        64 + (hash & 0x7f) as u8,
                        64 + ((hash >> 8) & 0x7f) as u8,
                        64 + ((hash >> 16) & 0x7f) as u8,
                        220,
                    );
                    batch.fill(
                        atlas,
                        x as f32,
                        y as f32,
                        width as f32,
                        height as f32,
                        color,
                    );
                    if width >= 24
                        && height >= 24
                        && let Some(label) = texture_initial(name)
                    {
                        batch.text(
                            atlas,
                            &label,
                            x as f32 + 9.0,
                            y as f32 + 8.0,
                            rgba(255, 255, 255, 255),
                            true,
                        );
                    }
                }
            }
            hfc_runtime::minecraft::GuiDraw::Scissor { x1, y1, x2, y2 } => {
                let mut bounds = (x1 as f32, y1 as f32, x2 as f32, y2 as f32);
                if let Some(&(x1, y1, x2, y2)) = scissors.last() {
                    batch.clip_since(clip_start, x1, y1, x2, y2);
                    bounds = (bounds.0.max(x1), bounds.1.max(y1), bounds.2.min(x2), bounds.3.min(y2));
                }
                scissors.push(bounds);
                clip_start = batch.vertices.len();
            }
            hfc_runtime::minecraft::GuiDraw::ScissorOff => {
                if let Some((x1, y1, x2, y2)) = scissors.pop() {
                    batch.clip_since(clip_start, x1, y1, x2, y2);
                    clip_start = batch.vertices.len();
                }
            }
        }
    }
    // A screen that leaves a scissor enabled still only paints inside the
    // last bounds it set.
    if let Some((x1, y1, x2, y2)) = scissors.pop() {
        batch.clip_since(clip_start, x1, y1, x2, y2);
    }
}

/// Whether a Fabric mod installed a screen while a host menu is open.
pub(in super::super) fn fabric_screen_open() -> bool {
    get_fabric_bridge()
        .lock()
        .map(|bridge| bridge.has_screen())
        .unwrap_or(false)
}

/// The open Fabric screen's display list, for a host menu that draws it.
pub(in super::super) fn fabric_screen_draws(
    width: i32,
    height: i32,
    scale: i32,
    requested_scale: i32,
    atlas: &horizon_client::hud::HudAtlas,
) -> Vec<GuiDraw> {
    match get_fabric_bridge().lock() {
        Ok(mut bridge) => {
            if let Err(error) = bridge.sync_gui_dimensions(width, height, scale, requested_scale) {
                log::warn!("Fabric GUI dimensions failed: {error}");
                return Vec::new();
            }
            sync_gui_font(&mut bridge, atlas);
            bridge
                .render_screen(width, height, 0.0)
                .ok()
                .flatten()
                .unwrap_or_default()
        }
        Err(_) => Vec::new(),
    }
}

/// Close the Fabric screen over a host menu (`Escape`/Done).
pub(in super::super) fn fabric_screen_close_current() {
    if let Ok(mut bridge) = get_fabric_bridge().lock() {
        bridge.close_screen();
    }
}

/// Key/char/mouse dispatch while a Fabric screen is over a host menu.
pub(in super::super) fn fabric_screen_key(key: KeyCode, pressed: bool) {
    if let Ok(mut bridge) = get_fabric_bridge().lock() {
        bridge.key_event(sdl_scancode(key), sdl_keycode(key), 0, pressed);
    }
}

pub(in super::super) fn fabric_screen_char(c: char) {
    if let Ok(mut bridge) = get_fabric_bridge().lock() {
        bridge.char_event(c as i32);
    }
}

pub(in super::super) fn fabric_screen_mouse_moved(x: f32, y: f32) {
    if let Ok(mut bridge) = get_fabric_bridge().lock() {
        bridge.mouse_moved(f64::from(x), f64::from(y));
    }
}

pub(in super::super) fn fabric_screen_mouse(
    button: winit::event::MouseButton,
    x: f32,
    y: f32,
    pressed: bool,
) {
    if let Ok(mut bridge) = get_fabric_bridge().lock() {
        bridge.mouse_button(f64::from(x), f64::from(y), sdl_button(button), pressed);
    }
}

pub(in super::super) fn fabric_screen_scroll(x: f32, y: f32, dx: f32, dy: f32) {
    if let Ok(mut bridge) = get_fabric_bridge().lock() {
        bridge.mouse_scrolled(f64::from(x), f64::from(y), f64::from(dx), f64::from(dy));
    }
}

/// Perform the desktop actions mods asked for: open a link in the browser, a
/// folder in the file manager, or put text on the system clipboard.
pub(in super::super) fn apply_fabric_host_requests(
    clipboard: &mut impl horizon_client::clipboard::Clipboard,
) {
    let requests = match get_fabric_bridge().lock() {
        Ok(mut bridge) => bridge.take_host_requests(),
        Err(_) => return,
    };
    dispatch_fabric_host_requests(clipboard, requests);
}

fn dispatch_fabric_host_requests(
    clipboard: &mut impl horizon_client::clipboard::Clipboard,
    requests: Vec<hfc_runtime::bridge::HostRequest>,
) {
    for request in requests {
        match request {
            hfc_runtime::bridge::HostRequest::OpenUri(uri) => super::super::packs::open_uri(&uri),
            hfc_runtime::bridge::HostRequest::OpenPath(path) => {
                super::super::packs::open_folder(std::path::Path::new(&path))
            }
            hfc_runtime::bridge::HostRequest::SetClipboard(text) => clipboard.set(&text),
        }
    }
}

impl Game<'_> {
    /// Run Fabric's client tick and follow the screen a mod installed. A screen
    /// opening over gameplay takes the same input as the host's own screens.
    pub(in super::super) fn fabric_screen_tick(&mut self) {
        let _profile = super::profile::span("fabric_tick_main");
        self.fabric_tab.poll();
        if self.fabric_tab.client_sync_due()
            && super::started_fabric_bridge().is_some_and(|bridge| {
                bridge
                    .try_lock()
                    .is_ok_and(|bridge| !bridge.loaded_mods().is_empty())
            })
            && let Some(frame) = self.fabric_client_frame(0, 0)
        {
            self.fabric_tab.sync_client_frame(frame);
        }
        self.fabric_pending_ticks = self.fabric_pending_ticks.saturating_add(1);
        let count = self.fabric_pending_ticks.min(4);
        if self.fabric_tab.active() || self.fabric_pending_ticks > 1 {
            if self.fabric_tab.run_ticks(count) {
                self.fabric_pending_ticks -= count;
            }
        }
        let Ok(mut bridge) = get_fabric_bridge().try_lock() else {
            super::profile::count("tick_mutex_busy", 1);
            return;
        };
        if !self.fabric_tab.active() {
            let count = self.fabric_pending_ticks.min(4);
            self.fabric_pending_ticks -= count;
            for _ in 0..count {
                bridge.client_tick();
            }
        }
        let messages = bridge.take_client_chat();
        let requests = bridge.take_host_requests();
        let open = bridge.has_screen();
        let screen = bridge.current_screen().is_some();
        drop(bridge);
        self.deliver_fabric_chat(messages);
        dispatch_fabric_host_requests(&mut self.clipboard, requests);
        self.fabric_follow_screen_state(open, screen);
    }

    fn deliver_fabric_chat(&mut self, messages: impl IntoIterator<Item = (serde_json::Value, bool)>) {
        for (message, overlay) in messages {
            let text = horizon_client::component::to_text(&message, &mut |s| {
                horizon_client::text::Text::literal(s)
            });
            if overlay {
                self.send_overlay_message(text);
            } else {
                self.system_message(text);
            }
        }
    }

    pub(in super::super) fn fabric_intercept_command(&mut self, command: &str) -> bool {
        let Some(bridge) = super::started_fabric_bridge() else {
            return false;
        };
        let Ok(mut bridge) = bridge.lock() else {
            return false;
        };
        let started = std::time::Instant::now();
        let result = bridge.intercept_client_command(command);
        let messages = bridge.take_client_chat();
        drop(bridge);
        if std::env::var_os("HFC_TRACE_COMMANDS").is_some() {
            eprintln!("HFC command callback took {:?}, queued {} message(s), cancelled={}",
                started.elapsed(), messages.len(), matches!(result, Ok(hfc_runtime::bridge::Flow::Cancel)));
        }
        self.deliver_fabric_chat(messages);
        match result {
            Ok(flow) => flow == hfc_runtime::bridge::Flow::Cancel,
            Err(error) => {
                log::warn!("Fabric client command callback failed: {error}");
                true
            }
        }
    }

    pub(in super::super) fn fabric_run_command_click(command: &str, insert: bool) -> bool {
        let Some(bridge) = super::started_fabric_bridge() else {
            return false;
        };
        let Ok(mut bridge) = bridge.lock() else {
            return true;
        };
        match bridge.intercept_run_command_click(command, insert) {
            Ok(flow) => flow == hfc_runtime::bridge::Flow::Cancel,
            Err(error) => {
                log::warn!("Fabric chat click callback failed: {error}");
                true
            }
        }
    }

    /// Follow the screen a mod installed, without running a client tick: a
    /// click on a widget a mod added to a host menu opens it immediately, even
    /// when the paused game is not ticking.
    pub(in super::super) fn fabric_follow_screen(&mut self) {
        apply_fabric_host_requests(&mut self.clipboard);
        let (open, screen) = if let Ok(bridge) = get_fabric_bridge().lock() {
            (bridge.has_screen(), bridge.current_screen())
        } else {
            (false, None)
        };
        self.fabric_follow_screen_state(open, screen.is_some());
    }

    fn fabric_follow_screen_state(&mut self, open: bool, screen: bool) {
        if open && screen {
            if self.screen == Screen::Chat {
                self.close_chat(super::super::chat::ChatExit::Interrupted);
            }
            match self.screen {
                Screen::Playing => {
                    self.screen = Screen::Fabric;
                    self.capture(false);
                }
                // A mod screen opened from the pause/options screen returns to
                // that native screen when it closes.
                Screen::Paused | Screen::Options => {
                    self.fabric_return = Some(self.screen);
                    self.screen = Screen::Fabric;
                    self.capture(false);
                }
                _ => {}
            }
        } else if !open && self.screen == Screen::Fabric {
            self.fabric_restore_screen();
        }
    }

    fn fabric_restore_screen(&mut self) {
        let previous = self.fabric_return.take().unwrap_or(Screen::Playing);
        self.screen = previous;
        self.capture(matches!(previous, Screen::Playing));
    }

    /// Open the screen a Fabric key mapping installed (the host's binding for
    /// the mapping's translation key). Returns whether a mapping was found.
    pub(in super::super) fn fabric_press_key_mapping(&mut self, name: &str) -> bool {
        let pressed = match get_fabric_bridge().lock() {
            Ok(mut bridge) => bridge.press_key_mapping(name),
            Err(_) => false,
        };
        if pressed {
            self.fabric_screen_tick();
        }
        pressed
    }

    pub(in super::super) fn fabric_screen_key(&mut self, key: KeyCode, pressed: bool) {
        let modifiers = super::super::glfw_modifiers(self.modifiers) as i32;
        if let Ok(mut bridge) = get_fabric_bridge().lock() {
            bridge.key_event(sdl_scancode(key), sdl_keycode(key), modifiers, pressed);
        }
        self.fabric_screen_tick();
    }

    pub(in super::super) fn fabric_screen_char(&mut self, c: char) {
        if let Ok(mut bridge) = get_fabric_bridge().lock() {
            bridge.char_event(c as i32);
        }
    }

    pub(in super::super) fn fabric_screen_mouse_moved(&mut self) {
        if let Ok(mut bridge) = get_fabric_bridge().lock() {
            bridge.mouse_moved(f64::from(self.cursor.0), f64::from(self.cursor.1));
        }
    }

    pub(in super::super) fn fabric_screen_mouse(
        &mut self,
        button: winit::event::MouseButton,
        pressed: bool,
    ) {
        if let Ok(mut bridge) = get_fabric_bridge().lock() {
            bridge.mouse_button(
                f64::from(self.cursor.0),
                f64::from(self.cursor.1),
                sdl_button(button),
                pressed,
            );
        }
        self.fabric_screen_tick();
    }

    pub(in super::super) fn fabric_screen_scroll(&mut self, dx: f64, dy: f64) {
        if let Ok(mut bridge) = get_fabric_bridge().lock() {
            bridge.mouse_scrolled(f64::from(self.cursor.0), f64::from(self.cursor.1), dx, dy);
        }
    }

    pub(in super::super) fn fabric_screen_close(&mut self) {
        if let Ok(mut bridge) = get_fabric_bridge().lock() {
            bridge.close_screen();
            if bridge.has_screen() {
                return;
            }
        }
        self.fabric_restore_screen();
    }

    /// Replay the open Fabric screen's `GuiGraphicsExtractor` display list.
    /// Widget sprites come from the HUD atlas, GUI backgrounds get a dark
    /// fallback until they are packed, and scissors clip the recorded quads.
    pub(in super::super) fn draw_fabric_screen(&mut self, batch: &mut HudBatch) {
        // Every frame, so a click's request runs while the game is paused.
        apply_fabric_host_requests(&mut self.clipboard);
        let draws = match get_fabric_bridge().lock() {
            Ok(mut bridge) => {
                if let Err(error) = bridge.sync_gui_dimensions(
                    batch.width as i32,
                    batch.height as i32,
                    batch.scale as i32,
                    self.settings.gui_scale as i32,
                ) {
                    log::warn!("Fabric GUI dimensions failed: {error}");
                    return;
                }
                sync_gui_font(&mut bridge, &self.gui.atlas);
                bridge
                    .render_screen(batch.width as i32, batch.height as i32, 0.0)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            }
            Err(_) => return,
        };
        self.retain_fabric_tab_skins(&super::player_list::face_skin_locations(&draws));
        replay_fabric_draws(batch, &self.gui.atlas, draws, Some(self));
    }
}
