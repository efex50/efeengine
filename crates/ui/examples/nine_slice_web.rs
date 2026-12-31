//! The wasm side of the 9-slice web (DOM) backend browser test (`tests/web/run.mjs`).
//!
//! Builds a headless `Engine` with the default `UiPlugin::new()` (which picks `WebBackend` on
//! wasm32 — no canvas or GPU required) and places fixed-size panels `(a)`..`(i)` at known CSS
//! coordinates. The page script calls `start`, `step`, `id_of`, `tex_id`, `replace_a`, `load_g`,
//! and `remove_h`.

#[cfg(target_arch = "wasm32")]
mod web {
    use std::cell::RefCell;

    use efeengine_core::prelude::*;
    use efeengine_core::render::Image;
    use efeengine_ui::*;
    use wasm_bindgen::prelude::*;

    // ---- primary 12x12 texture colours (4x4 corners, striped 4px edges, flat 4x4 centre) ----
    const TL: [u8; 4] = [230, 40, 40, 255];
    const TR: [u8; 4] = [40, 220, 60, 255];
    const BL: [u8; 4] = [240, 150, 30, 255];
    const BR: [u8; 4] = [150, 50, 230, 255];
    const T_EVEN: [u8; 4] = [250, 250, 250, 255];
    const T_ODD: [u8; 4] = [25, 25, 25, 255];
    const B_EVEN: [u8; 4] = [245, 110, 190, 255];
    const B_ODD: [u8; 4] = [25, 65, 35, 255];
    const L_EVEN: [u8; 4] = [250, 220, 40, 255];
    const L_ODD: [u8; 4] = [30, 40, 90, 255];
    const R_EVEN: [u8; 4] = [40, 220, 230, 255];
    const R_ODD: [u8; 4] = [90, 30, 70, 255];
    const CENTER: [u8; 4] = [50, 100, 235, 255];

    // ---- replacement texture for (a) ----
    const TL2: [u8; 4] = [20, 200, 240, 255];
    const TR2: [u8; 4] = [240, 230, 20, 255];
    const BL2: [u8; 4] = [240, 40, 200, 255];
    const BR2: [u8; 4] = [120, 240, 60, 255];
    const CENTER2: [u8; 4] = [230, 100, 40, 255];

    // ---- hover-only texture for button (f) ----
    const TL_H: [u8; 4] = [10, 245, 200, 255];
    const TR_H: [u8; 4] = [250, 120, 200, 255];
    const BL_H: [u8; 4] = [120, 200, 250, 255];
    const BR_H: [u8; 4] = [250, 240, 80, 255];
    const CENTER_H: [u8; 4] = [20, 180, 80, 255];

    // ---- late-loaded texture for panel (g) ----
    const TL_L: [u8; 4] = [250, 180, 40, 255];
    const TR_L: [u8; 4] = [80, 200, 250, 255];
    const BL_L: [u8; 4] = [200, 80, 250, 255];
    const BR_L: [u8; 4] = [80, 250, 140, 255];
    const CENTER_L: [u8; 4] = [180, 40, 120, 255];

    const DT: f64 = 1.0 / 60.0;

    const fn rgb8(r: u8, g: u8, b: u8) -> Color {
        Color::rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }

    struct State {
        engine: Engine,
        tex_a: TextureHandle,
        tex_main: TextureHandle,
        tex_hover: TextureHandle,
        tex_h: TextureHandle,
        tex_late: TextureHandle,
    }

    thread_local! {
        static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    }

    fn with_state<T>(f: impl FnOnce(&mut State) -> Result<T, JsValue>) -> Result<T, JsValue> {
        STATE.with_borrow_mut(|s| s.as_mut().ok_or_else(|| JsValue::from_str("not started")).and_then(f))
    }

    fn make_nine_image(corners: [[u8; 4]; 4], center: [u8; 4]) -> Image {
        let mut px = vec![0u8; 12 * 12 * 4];
        for y in 0..12 {
            for x in 0..12 {
                let c = if y < 4 && x < 4 {
                    corners[0]
                } else if y < 4 && x >= 8 {
                    corners[1]
                } else if y >= 8 && x < 4 {
                    corners[2]
                } else if y >= 8 && x >= 8 {
                    corners[3]
                } else if y < 4 {
                    if x % 2 == 0 { T_EVEN } else { T_ODD }
                } else if y >= 8 {
                    if x % 2 == 0 { B_EVEN } else { B_ODD }
                } else if x < 4 {
                    if y % 2 == 0 { L_EVEN } else { L_ODD }
                } else if x >= 8 {
                    if y % 2 == 0 { R_EVEN } else { R_ODD }
                } else {
                    center
                };
                let i = (y * 12 + x) * 4;
                px[i..i + 4].copy_from_slice(&c);
            }
        }
        Image::new(12, 12, px).expect("12x12 RGBA image")
    }

    fn main_image() -> Image {
        make_nine_image([TL, TR, BL, BR], CENTER)
    }

    fn replaced_image() -> Image {
        make_nine_image([TL2, TR2, BL2, BR2], CENTER2)
    }

    fn hover_image() -> Image {
        make_nine_image([TL_H, TR_H, BL_H, BR_H], CENTER_H)
    }

    fn late_image() -> Image {
        make_nine_image([TL_L, TR_L, BL_L, BR_L], CENTER_L)
    }

    fn layer_at(ui: &mut UiTree, name: &str, x: f32, y: f32, z: i32) -> WidgetId {
        ui.layer(name, Layer::top_left(z).offset(x, y))
    }

    /// Creates the headless engine with the web (DOM) UI backend and panels `(a)`..`(i)`.
    ///
    /// Layout (CSS pixels, viewport 640x360):
    /// - Row 1 (`y = 20`):
    ///   - `(a)` at `(20, 20)` 48x32: stretched, center, pixelated (`tex_a`)
    ///   - `(b)` at `(90, 20)` 48x32: repeat, center, pixelated (`tex_main`, inner 40x24 = 10x6 tiles)
    ///   - `(c)` at `(160, 20)` 48x32: hollow over mint layer `(152, 12)` 64x48, own bg magenta (`tex_main`)
    ///   - `(d)` at `(238, 20)` 64x48: scale 2, center, pixelated (`tex_main`, 8x8 corners, inner 48x32 = 6x4 tiles)
    ///   - `(e)` at `(324, 20)` 48x32: 2px white border over 9-slice (`tex_main`)
    /// - Row 2 (`y = 100`):
    ///   - `(f)` at `(20, 100)` 48x32: button with class `hover-nine` (9-slice only in `hovered`, `tex_hover`)
    ///   - `(g)` at `(90, 100)` 48x32: late texture (`tex_late`, initially missing), bg `[100, 100, 120]`
    ///   - `(h)` at `(160, 100)` 48x32: removed texture (`tex_h`, initially loaded), bg `[210, 60, 140]`
    ///   - `(i)` at `(238, 100)` 48x32: plain comparison box without `nine_slice`, bg `[70, 70, 85]`
    #[wasm_bindgen]
    pub fn start() -> Result<(), JsValue> {
        let mut engine = Engine::with_config(EngineConfig { fixed_dt: DT, ..EngineConfig::headless() })
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        engine.add_plugin(UiPlugin::new()).map_err(|e| JsValue::from_str(&e.to_string()))?;

        // Separate handles for (a) and (h) so replacing (a) and removing (h) leave (b)-(e) intact.
        let tex_a = engine.textures_mut().add(main_image());
        let tex_main = engine.textures_mut().add(main_image());
        let tex_hover = engine.textures_mut().add(hover_image());
        let tex_h = engine.textures_mut().add(main_image());
        // `Textures::add` assigns sequential ids starting at 1, so the next `add` returns `tex_h.id + 1`.
        let tex_late = TextureHandle { id: tex_h.id + 1 };

        {
            let ui = engine.resources_mut().get_mut::<UiTree>().expect("UiTree");
            let mut theme = Theme::empty();
            theme.set_class(
                "hover-nine",
                StateStyles {
                    normal: Style::new().background(rgb8(60, 60, 75)),
                    hovered: Style::new().nine_slice(NineSliceStyle::new(tex_hover.image_id(), [4.0; 4]).pixelated(true)),
                    ..Default::default()
                },
            );
            ui.set_theme(theme);

            // (a) stretched with centre
            let la = layer_at(ui, "la", 20.0, 20.0, 1);
            ui.container(la)
                .key("a")
                .width(48.0)
                .height(32.0)
                .background(rgb8(180, 0, 0))
                .nine_slice(NineSliceStyle::new(tex_a.image_id(), [4.0; 4]).pixelated(true));

            // (b) repeat with centre (inner 40x24 = 10x6 whole 4x4 tiles)
            let lb = layer_at(ui, "lb", 90.0, 20.0, 1);
            ui.container(lb)
                .key("b")
                .width(48.0)
                .height(32.0)
                .background(rgb8(180, 0, 0))
                .nine_slice(NineSliceStyle::new(tex_main.image_id(), [4.0; 4]).repeat(true).pixelated(true));

            // (c) hollow centre over a coloured background layer (own magenta bg is hidden while loaded)
            let lc_bg = layer_at(ui, "lc_bg", 152.0, 12.0, 0);
            ui.container(lc_bg).key("c_bg").width(64.0).height(48.0).background(rgb8(120, 240, 200));
            let lc = layer_at(ui, "lc", 160.0, 20.0, 1);
            ui.container(lc)
                .key("c")
                .width(48.0)
                .height(32.0)
                .background(rgb8(200, 0, 200))
                .nine_slice(NineSliceStyle::new(tex_main.image_id(), [4.0; 4]).center(false).pixelated(true));

            // (d) scale 2 (8x8 corners, inner 48x32 = 6x4 whole 8x8 tiles)
            let ld = layer_at(ui, "ld", 238.0, 20.0, 1);
            ui.container(ld)
                .key("d")
                .width(64.0)
                .height(48.0)
                .nine_slice(NineSliceStyle::new(tex_main.image_id(), [4.0; 4]).scale(2.0).pixelated(true));

            // (e) with a 2px white border drawn over the 9-slice via inset outline
            let le = layer_at(ui, "le", 324.0, 20.0, 1);
            ui.container(le)
                .key("e")
                .width(48.0)
                .height(32.0)
                .border(Border::new(2.0, Color::WHITE, 0.0))
                .nine_slice(NineSliceStyle::new(tex_main.image_id(), [4.0; 4]).pixelated(true));

            // (f) button whose theme class has a 9-slice only for `hovered`
            let lf = layer_at(ui, "lf", 20.0, 100.0, 1);
            ui.button(lf, "").key("f").class("hover-nine").padding(0.0).width(48.0).height(32.0);

            // (g) panel whose texture is loaded later
            let lg = layer_at(ui, "lg", 90.0, 100.0, 1);
            ui.container(lg)
                .key("g")
                .width(48.0)
                .height(32.0)
                .background(rgb8(100, 100, 120))
                .nine_slice(NineSliceStyle::new(tex_late.image_id(), [4.0; 4]).pixelated(true));

            // (h) panel whose texture will be removed and that falls back to its background colour
            let lh = layer_at(ui, "lh", 160.0, 100.0, 1);
            ui.container(lh)
                .key("h")
                .width(48.0)
                .height(32.0)
                .background(rgb8(210, 60, 140))
                .nine_slice(NineSliceStyle::new(tex_h.image_id(), [4.0; 4]).pixelated(true));

            // (i) plain comparison box without nine_slice
            let li = layer_at(ui, "li", 238.0, 100.0, 1);
            ui.container(li).key("i").width(48.0).height(32.0).background(rgb8(70, 70, 85));
        }

        engine.run_frames(1, DT);
        STATE.set(Some(State { engine, tex_a, tex_main, tex_hover, tex_h, tex_late }));
        Ok(())
    }

    /// Runs `frames` engine frames at 60 Hz.
    #[wasm_bindgen]
    pub fn step(frames: u32) -> Result<(), JsValue> {
        with_state(|s| {
            s.engine.run_frames(frames as usize, DT);
            Ok(())
        })
    }

    /// Returns the `data-efui-id` attribute value for widget `key`.
    #[wasm_bindgen]
    pub fn id_of(key: &str) -> Result<String, JsValue> {
        with_state(|s| {
            let ui = s.engine.resources().get::<UiTree>().expect("UiTree");
            ui.find(key).map(|id| id.to_bits().to_string()).ok_or_else(|| JsValue::from_str(&format!("no widget key `{key}`")))
        })
    }

    /// Returns the numeric texture handle id for `"a"`, `"main"`, `"hover"`, `"h"`, or `"late"`.
    #[wasm_bindgen]
    pub fn tex_id(name: &str) -> Result<u32, JsValue> {
        with_state(|s| match name {
            "a" => Ok(s.tex_a.id),
            "main" => Ok(s.tex_main.id),
            "hover" => Ok(s.tex_hover.id),
            "h" => Ok(s.tex_h.id),
            "late" => Ok(s.tex_late.id),
            _ => Err(JsValue::from_str(&format!("unknown texture name `{name}`"))),
        })
    }

    /// Replaces the texture of panel `(a)` with new corner and centre colours, then steps 1 frame.
    #[wasm_bindgen]
    pub fn replace_a() -> Result<(), JsValue> {
        with_state(|s| {
            s.engine.textures_mut().replace(s.tex_a, replaced_image()).map_err(|e| JsValue::from_str(&e.to_string()))?;
            s.engine.run_frames(1, DT);
            Ok(())
        })
    }

    /// Loads the late texture referenced by panel `(g)`, then steps 1 frame.
    #[wasm_bindgen]
    pub fn load_g() -> Result<(), JsValue> {
        with_state(|s| {
            let added = s.engine.textures_mut().add(late_image());
            if added != s.tex_late {
                return Err(JsValue::from_str(&format!("expected late texture handle {:?}, got {added:?}", s.tex_late)));
            }
            s.engine.run_frames(1, DT);
            Ok(())
        })
    }

    /// Removes the texture used by panel `(h)`, then steps 1 frame.
    #[wasm_bindgen]
    pub fn remove_h() -> Result<(), JsValue> {
        with_state(|s| {
            if !s.engine.textures_mut().remove(s.tex_h) {
                return Err(JsValue::from_str("texture h was already absent"));
            }
            s.engine.run_frames(1, DT);
            Ok(())
        })
    }
}
