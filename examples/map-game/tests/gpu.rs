//! Offscreen GPU tests for `MapRenderer` on Vulkan and GL with WebGL2 limits.
//! A backend without an adapter is skipped and reported.
#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use efeengine_core::hecs::Entity;
use efeengine_core::math::{Mat4, Vec2};
use efeengine_core::prelude::TextureHandle;
use efeengine_core::render::{
    CameraView, Draw2D, Frame2D, Gpu, Image, Rect, Renderer2D, SpriteInstance, Target, TextureChanges, write_png,
};
use efeengine_core::wgpu;
use map_game::map::{Border, Country, Lod, MapData, NO_PROVINCE, Province, demo};
use map_game::render::MapRenderer;
use map_game::view::{MapView, NO_COUNTRY, ProvinceLook, SharedMapView};

const CHILD: &str = "EFE_MAP_GAME_GPU_CHILD";
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SEA_LINEAR: [f32; 4] = [0.04, 0.09, 0.16, 1.0];

struct Device {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    handle: wgpu::Device,
    queue: wgpu::Queue,
}

impl Device {
    fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| format!("no graphics adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("map-game test"),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("could not create device: {e}"))?;
        Ok(Self { instance, adapter, handle: device, queue })
    }

    fn name(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    fn backend_tag(&self) -> String {
        format!("{:?}", self.adapter.get_info().backend).to_lowercase()
    }

    fn canvas(&self, window: u32, size: (u32, u32)) -> Canvas<'_> {
        let texture = self.handle.create_texture(&wgpu::TextureDescriptor {
            label: Some("map-game target"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Canvas { device: self, window, size, texture, view }
    }
}

struct Canvas<'a> {
    device: &'a Device,
    window: u32,
    size: (u32, u32),
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Canvas<'_> {
    fn gpu(&self) -> Gpu<'_> {
        let d = self.device;
        Gpu {
            window: self.window,
            adapter: &d.adapter,
            instance: &d.instance,
            backend: d.adapter.get_info().backend,
            device: &d.handle,
            queue: &d.queue,
            surface_format: FORMAT,
            size: self.size,
            scale_factor: 1.0,
        }
    }

    fn draw(&self, renderer: &mut dyn Renderer2D, frame: &Frame2D, changes: &TextureChanges) {
        self.draw_with_clear(renderer, frame, changes, true);
    }

    fn draw_with_clear(&self, renderer: &mut dyn Renderer2D, frame: &Frame2D, changes: &TextureChanges, clear: bool) {
        renderer.render(&self.gpu(), &Target { view: &self.view, clear }, frame, changes);
    }

    fn read(&self) -> Pixels {
        let d = self.device;
        let (w, h) = self.size;
        let padded = (w * 4).div_ceil(256) * 256;
        let buffer = d.handle.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: u64::from(padded * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = d.handle.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            self.texture.size(),
        );
        d.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("send map result"));
        d.handle.poll(wgpu::PollType::wait_indefinitely()).expect("poll device");
        rx.recv().expect("recv map result").expect("map readback buffer");
        let data = slice.get_mapped_range().expect("mapped range");
        let rgba = data.chunks(padded as usize).flat_map(|row| &row[..(w * 4) as usize]).copied().collect();
        Pixels { size: self.size, rgba }
    }
}

struct Pixels {
    size: (u32, u32),
    rgba: Vec<u8>,
}

impl Pixels {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.size.0 + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }

    fn save(&self, name: &str, device: &Device) {
        let dir = shots_dir();
        std::fs::create_dir_all(&dir).expect("create target/map-shots");
        let path = dir.join(format!("render-{name}-{}.png", device.backend_tag()));
        write_png(&path, self.size.0, self.size.1, &self.rgba).expect("write screenshot");
    }
}

fn shots_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    target.join("map-shots")
}

fn linear_to_srgb_byte(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

fn linear_rgb(rgb: [f32; 4]) -> [u8; 3] {
    [linear_to_srgb_byte(rgb[0]), linear_to_srgb_byte(rgb[1]), linear_to_srgb_byte(rgb[2])]
}

fn luma(rgb: [u8; 3]) -> f32 {
    0.2126 * rgb[0] as f32 + 0.7152 * rgb[1] as f32 + 0.0722 * rgb[2] as f32
}

fn color_dist(a: [u8; 3], b: [u8; 3]) -> i32 {
    let dr = a[0] as i32 - b[0] as i32;
    let dg = a[1] as i32 - b[1] as i32;
    let db = a[2] as i32 - b[2] as i32;
    dr * dr + dg * dg + db * db
}

#[track_caller]
fn assert_near(got: [u8; 3], want: [u8; 3], tolerance: u8, what: &str) {
    assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tolerance), "{what}: want {want:?}, got {got:?}");
}

fn ortho_frame(size: (u32, u32), pos: Vec2, zoom: f32, clear: [f32; 4], sprites: Vec<SpriteInstance>) -> Frame2D {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let view = Mat4::from_translation((-pos).extend(0.0));
    let hw = w * 0.5 / zoom;
    let hh = h * 0.5 / zoom;
    let (near, far) = (-100.0_f32, 100.0_f32);
    let d = far - near;
    let projection = Mat4::from_cols(
        efeengine_core::math::Vec4::new(1.0 / hw, 0.0, 0.0, 0.0),
        efeengine_core::math::Vec4::new(0.0, 1.0 / hh, 0.0, 0.0),
        efeengine_core::math::Vec4::new(0.0, 0.0, -1.0 / d, 0.0),
        efeengine_core::math::Vec4::new(0.0, 0.0, -near / d, 1.0),
    );
    let cam = CameraView {
        entity: Entity::DANGLING,
        position: pos,
        rotation: 0.0,
        zoom,
        kind: 0,
        target: 0,
        near: -100.0,
        far: 100.0,
        fov_y: 1.0,
        clear_color: clear,
        viewport: size,
        view: view.to_cols_array_2d(),
        projection: projection.to_cols_array_2d(),
        view_projection: (projection * view).to_cols_array_2d(),
    };
    Frame2D { camera: Some(cam), sprites, ..Default::default() }
}

fn world_to_px(frame: &Frame2D, world: [f32; 2]) -> (u32, u32) {
    let p = frame.camera.as_ref().expect("camera").world_to_screen_2d(Vec2::from(world)).expect("projected");
    (p.x.round() as u32, p.y.round() as u32)
}

fn make_demo_renderer(device: &Device, canvas: &Canvas<'_>) -> (Arc<MapData>, SharedMapView, MapRenderer) {
    let map = Arc::new(demo());
    let view = SharedMapView::new(MapView::new(Arc::clone(&map)));
    let mut renderer = MapRenderer::new(view.clone());
    renderer.init(&canvas.gpu());
    let _ = device;
    (map, view, renderer)
}

fn plain_province_color(device: &Device) {
    let size = (800, 560);
    let canvas = device.canvas(0, size);
    let (map, _view, mut r) = make_demo_renderer(device, &canvas);
    let frame = ortho_frame(size, Vec2::ZERO, 3.0, SEA_LINEAR, Vec::new());
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    let px = canvas.read();
    px.save("plain", device);

    assert_near(px.at(8, 8), linear_rgb(SEA_LINEAR), 2, "sea clear color");
    for (id, want) in [("AA-01", [200, 80, 70]), ("BB-01", [80, 150, 90]), ("CC-01", [70, 100, 190])] {
        let idx = map.province_index(id).expect("province") as usize;
        let (x, y) = world_to_px(&frame, map.provinces[idx].center);
        assert_near(px.at(x, y), want, 2, id);
    }
}

fn occupied_province_stripes_and_clean_neighbour(device: &Device) {
    let size = (800, 560);
    let canvas = device.canvas(0, size);
    let (map, view, mut r) = make_demo_renderer(device, &canvas);
    let aa = map.country_index("AA").expect("AA");
    let bb = map.country_index("BB").expect("BB");
    let bb01 = map.province_index("BB-01").expect("BB-01");
    let bb02 = map.province_index("BB-02").expect("BB-02");
    let bb05 = map.province_index("BB-05").expect("BB-05");
    {
        let mut v = view.lock();
        v.set(bb01, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
        v.set(bb05, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
    }
    let frame = ortho_frame(size, Vec2::ZERO, 3.0, SEA_LINEAR, Vec::new());
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    let px = canvas.read();
    px.save("occupied", device);

    let aa_rgb = map.countries[aa as usize].color;
    let bb_rgb = map.countries[bb as usize].color;
    let (cx, cy) = world_to_px(&frame, map.provinces[bb01 as usize].center);
    let (mut near_aa, mut near_bb, mut total) = (0usize, 0usize, 0usize);
    for dy in -42i32..=42 {
        for dx in -42i32..=42 {
            let p = px.at((cx as i32 + dx) as u32, (cy as i32 + dy) as u32);
            let da = color_dist(p, aa_rgb);
            let db = color_dist(p, bb_rgb);
            if da < 900 {
                near_aa += 1;
            } else if db < 900 {
                near_bb += 1;
            }
            total += 1;
        }
    }
    let aa_frac = near_aa as f32 / (near_aa + near_bb).max(1) as f32;
    assert!(
        near_aa > total / 5 && near_bb > total / 5 && (0.38..=0.62).contains(&aa_frac),
        "expected roughly equal stripes of owner and occupier: near_aa={near_aa}, near_bb={near_bb}, total={total}"
    );

    // Unoccupied neighbour BB-02 must contain zero occupier pixels.
    let (nx, ny) = world_to_px(&frame, map.provinces[bb02 as usize].center);
    for dy in -40i32..=40 {
        for dx in -40i32..=40 {
            let p = px.at((nx as i32 + dx) as u32, (ny as i32 + dy) as u32);
            assert_near(p, bb_rgb, 2, "unoccupied neighbour BB-02");
        }
    }

    // Front line between BB-01 (occupied by AA) and BB-02 (unoccupied BB) must be drawn in bright gold.
    let p1 = map.provinces[bb01 as usize].center;
    let p2 = map.provinces[bb02 as usize].center;
    let (fx, fy) = world_to_px(&frame, [p1[0], (p1[1] + p2[1]) * 0.5]);
    let mut saw_front = false;
    for dy in -3i32..=3 {
        let p = px.at(fx, (fy as i32 + dy) as u32);
        if p[0] > 200 && p[1] > 160 && p[2] < 130 {
            saw_front = true;
        }
    }
    assert!(saw_front, "expected bright gold front line between BB-01 and BB-02");
}

fn border_dark_width(px: &Pixels, cx: u32, cy: u32, base_luma: f32, thresh: f32) -> (usize, f32) {
    let mut count = 0usize;
    let mut darkest = base_luma;
    for dx in -6i32..=6 {
        let l = luma(px.at((cx as i32 + dx) as u32, cy));
        darkest = darkest.min(l);
        if base_luma - l >= thresh {
            count += 1;
        }
    }
    (count, darkest)
}

fn owner_change_moves_country_line_and_country_is_wider(device: &Device) {
    let size = (800, 560);
    let canvas = device.canvas(0, size);
    let (map, view, mut r) = make_demo_renderer(device, &canvas);
    let aa = map.country_index("AA").expect("AA");
    let aa05 = map.province_index("AA-05").expect("AA-05");
    let bb01 = map.province_index("BB-01").expect("BB-01");
    let bb05 = map.province_index("BB-05").expect("BB-05");
    let bb = map.country_index("BB").expect("BB");

    let frame = ortho_frame(size, Vec2::ZERO, 3.0, SEA_LINEAR, Vec::new());
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    let before = canvas.read();

    let west_x = (map.provinces[aa05 as usize].center[0] + map.provinces[bb01 as usize].center[0]) * 0.5;
    let east_x = (map.provinces[bb01 as usize].center[0] + map.provinces[bb05 as usize].center[0]) * 0.5;
    let mid_y = map.provinces[bb01 as usize].center[1];
    let (wx, wy) = world_to_px(&frame, [west_x, mid_y]);
    let (ex, ey) = world_to_px(&frame, [east_x, mid_y]);

    let bb_luma = luma(map.countries[bb as usize].color);
    let (west_w_before, west_dark_before) = border_dark_width(&before, wx, wy, bb_luma, 25.0);
    let (east_w_before, east_dark_before) = border_dark_width(&before, ex, ey, bb_luma, 25.0);
    assert!(
        west_w_before > east_w_before && west_dark_before < east_dark_before,
        "country line must be wider and darker than province line: west=({west_w_before}, {west_dark_before:.1}) east=({east_w_before}, {east_dark_before:.1})"
    );

    // Transfer BB-01 to AA: the country line must move from west edge to east edge.
    view.lock().set(bb01, ProvinceLook { owner: aa, occupier: NO_COUNTRY, hovered: false, selected: false });
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    let after = canvas.read();
    after.save("owner-changed", device);

    let (bx, by) = world_to_px(&frame, map.provinces[bb01 as usize].center);
    assert_near(after.at(bx, by), map.countries[aa as usize].color, 2, "BB-01 after transfer");
    let (west_w_after, _) = border_dark_width(&after, wx, wy, luma(map.countries[aa as usize].color), 25.0);
    let (east_w_after, _) = border_dark_width(&after, ex, ey, bb_luma, 25.0);
    assert!(
        east_w_after > west_w_after,
        "country line should have moved to east edge: west_after={west_w_after}, east_after={east_w_after}"
    );
}

fn sprite_over_map_and_state_upload_skip(device: &Device) {
    let size = (800, 560);
    let canvas = device.canvas(0, size);
    let (map, view, mut r) = make_demo_renderer(device, &canvas);
    assert_eq!(r.mesh_uploads(), 1);
    assert_eq!(r.state_uploads(), 1);

    let handle = TextureHandle { id: 42 };
    let changes = TextureChanges { added: vec![(handle, Arc::new(Image::solid(8, 8, [250, 230, 40, 255])))], ..Default::default() };
    let bb01 = map.province_index("BB-01").expect("BB-01");
    let center = map.provinces[bb01 as usize].center;
    let sprite = SpriteInstance {
        entity: Entity::DANGLING,
        world: Mat4::from_translation(Vec2::from(center).extend(0.0)).to_cols_array_2d(),
        size: [20.0, 20.0],
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        color: [1.0, 1.0, 1.0, 1.0],
        texture: handle,
        layer: 0,
        flip: 0,
    };
    let mut frame = ortho_frame(size, Vec2::ZERO, 3.0, SEA_LINEAR, vec![sprite]);
    frame.draw.fill_rect(Rect::new(20.0, 20.0, 30.0, 30.0), [240.0 / 255.0, 60.0 / 255.0, 220.0 / 255.0, 1.0]);
    canvas.draw(&mut r, &frame, &changes);
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    assert_eq!(r.state_uploads(), 1, "state must not upload again when revision is unchanged");
    assert_eq!(r.mesh_uploads(), 1, "mesh must not upload again after init");

    let px = canvas.read();
    px.save("sprite", device);
    let (sx, sy) = world_to_px(&frame, center);
    assert_near(px.at(sx, sy), [250, 230, 40], 2, "sprite drawn over map");
    assert_near(px.at(35, 35), [240, 60, 220], 2, "debug draw (DrawList) drawn over map");

    // Mutating one province triggers exactly one state upload.
    let aa = map.country_index("AA").expect("AA");
    let bb = map.country_index("BB").expect("BB");
    view.lock().set(bb01, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    assert_eq!(r.state_uploads(), 2);
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    assert_eq!(r.state_uploads(), 2);
    assert_eq!(r.mesh_uploads(), 1);
}

fn no_camera_secondary_window_and_resize(device: &Device) {
    let size0 = (800, 560);
    let size1 = (400, 280);
    let c0 = device.canvas(0, size0);
    let c1 = device.canvas(1, size1);
    let (map, _view, mut r) = make_demo_renderer(device, &c0);

    // Without a camera: no map is drawn and clear:true clears to black.
    let empty = Frame2D::default();
    let tex_handle = TextureHandle { id: 9 };
    let changes = TextureChanges { added: vec![(tex_handle, Arc::new(Image::solid(2, 2, [10, 200, 240, 255])))], ..Default::default() };
    c0.draw(&mut r, &empty, &changes);
    assert_eq!(r.map_draws(), 0);
    assert_near(c0.read().at(400, 280), [0, 0, 0], 1, "no camera clears to black");

    // Draw map to window 0, then call no-camera with clear:false: map must stay intact.
    let f0 = ortho_frame(size0, Vec2::ZERO, 3.0, SEA_LINEAR, Vec::new());
    c0.draw(&mut r, &f0, &TextureChanges::default());
    let (bx, by) = world_to_px(&f0, map.provinces[map.province_index("BB-01").expect("BB-01") as usize].center);
    c0.draw_with_clear(&mut r, &empty, &TextureChanges::default(), false);
    assert_near(c0.read().at(bx, by), [80, 150, 90], 2, "clear:false preserves previous map");

    // Secondary window at a different size.
    let f1 = ortho_frame(size1, Vec2::ZERO, 1.5, SEA_LINEAR, Vec::new());
    c1.draw(&mut r, &f1, &TextureChanges::default());
    let (bx1, by1) = world_to_px(&f1, map.provinces[map.province_index("BB-01").expect("BB-01") as usize].center);
    assert_near(c1.read().at(bx1, by1), [80, 150, 90], 2, "secondary window province");

    // Resize main window and attach a GPU texture.
    let resized = device.canvas(0, (640, 480));
    r.resize(&resized.gpu());
    let dummy_tex = device.handle.create_texture(&wgpu::TextureDescriptor {
        label: Some("attached"),
        size: wgpu::Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    r.attach_gpu_texture(&resized.gpu(), TextureHandle { id: 77 }, &dummy_tex);
    let fr = ortho_frame((640, 480), Vec2::ZERO, 2.2, SEA_LINEAR, Vec::new());
    resized.draw(&mut r, &fr, &TextureChanges::default());
    let (rx, ry) = world_to_px(&fr, map.provinces[map.province_index("AA-01").expect("AA-01") as usize].center);
    assert_near(resized.read().at(rx, ry), [200, 80, 70], 2, "resized main window");
}

fn hover_selection_showcase_and_joint_no_darkening(device: &Device) {
    let size = (800, 560);
    let canvas = device.canvas(0, size);
    let (map, view, mut r) = make_demo_renderer(device, &canvas);
    let aa = map.country_index("AA").expect("AA");
    let bb = map.country_index("BB").expect("BB");
    let cc = map.country_index("CC").expect("CC");
    let bb01 = map.province_index("BB-01").expect("BB-01");
    let bb05 = map.province_index("BB-05").expect("BB-05");
    let bb06 = map.province_index("BB-06").expect("BB-06");
    let bb07 = map.province_index("BB-07").expect("BB-07");
    let cc02 = map.province_index("CC-02").expect("CC-02");
    {
        let mut v = view.lock();
        v.set(bb01, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
        v.set(bb05, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
        v.set(bb06, ProvinceLook { owner: bb, occupier: NO_COUNTRY, hovered: true, selected: false });
        v.set(cc02, ProvinceLook { owner: cc, occupier: NO_COUNTRY, hovered: false, selected: true });
    }
    let handle = TextureHandle { id: 12 };
    let changes = TextureChanges { added: vec![(handle, Arc::new(Image::solid(8, 8, [255, 225, 90, 255])))], ..Default::default() };
    let marker = map.provinces[map.province_index("AA-03").expect("AA-03") as usize].center;
    let sprite = SpriteInstance {
        entity: Entity::DANGLING,
        world: Mat4::from_translation(Vec2::from(marker).extend(0.0)).to_cols_array_2d(),
        size: [14.0, 14.0],
        uv_min: [0.0, 0.0],
        uv_max: [1.0, 1.0],
        color: [1.0, 1.0, 1.0, 1.0],
        texture: handle,
        layer: 0,
        flip: 0,
    };
    let frame = ortho_frame(size, Vec2::ZERO, 3.0, SEA_LINEAR, vec![sprite]);
    canvas.draw(&mut r, &frame, &changes);
    let px = canvas.read();
    px.save("showcase", device);

    // Hovered BB-06 is visibly brighter than plain BB-07.
    let (hx, hy) = world_to_px(&frame, map.provinces[bb06 as usize].center);
    let (px0, py0) = world_to_px(&frame, map.provinces[bb07 as usize].center);
    assert!(luma(px.at(hx, hy)) > luma(px.at(px0, py0)) + 15.0, "hovered province must be brighter");

    // Selected CC-02 is brighter than plain CC-01 and has a bright border outline.
    let cc01 = map.province_index("CC-01").expect("CC-01");
    let (scx, scy) = world_to_px(&frame, map.provinces[cc02 as usize].center);
    let (pcx, pcy) = world_to_px(&frame, map.provinces[cc01 as usize].center);
    assert!(luma(px.at(scx, scy)) > luma(px.at(pcx, pcy)) + 20.0, "selected province must be marked");
    let p_edge = [map.provinces[cc02 as usize].bounds[2], map.provinces[cc02 as usize].center[1]];
    let (ex, ey) = world_to_px(&frame, p_edge);
    assert!(luma(px.at(ex, ey)) > 200.0, "selected outline should be bright cream-gold, got {:?}", px.at(ex, ey));

    // 4-way province border X-junction inside unoccupied AA must not double-darken compared to a straight segment.
    let aa03 = map.province_index("AA-03").expect("AA-03");
    let aa07 = map.province_index("AA-07").expect("AA-07");
    let jx_world =
        [(map.provinces[aa03 as usize].center[0] + map.provinces[aa07 as usize].center[0]) * 0.5, map.provinces[aa03 as usize].bounds[1]];
    let seg_world = [jx_world[0], map.provinces[aa03 as usize].center[1]];
    let (jx, jy) = world_to_px(&frame, jx_world);
    let (lx, ly) = world_to_px(&frame, seg_world);
    let min_in = |cx: u32, cy: u32| -> f32 {
        let mut m = f32::MAX;
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                m = m.min(luma(px.at((cx as i32 + dx) as u32, (cy as i32 + dy) as u32)));
            }
        }
        m
    };
    let (jl, sl) = (min_in(jx, jy), min_in(lx, ly));
    assert!((jl - sl).abs() <= 2.0, "province border joint darkened: junction={jl:.1}, straight={sl:.1}");
}

fn zoomed_out_fades_province_lines(device: &Device) {
    let size = (640, 480);
    let canvas = device.canvas(0, size);
    let (map, view, mut r) = make_demo_renderer(device, &canvas);
    let aa = map.country_index("AA").expect("AA");
    let bb = map.country_index("BB").expect("BB");
    let bb01 = map.province_index("BB-01").expect("BB-01");
    view.lock().set(bb01, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
    let frame = ortho_frame(size, Vec2::ZERO, 0.25, SEA_LINEAR, Vec::new());
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    let px = canvas.read();
    px.save("zoomed-out", device);

    // At ppwu = 0.25, interior province lines between BB-02 and BB-06 should have faded out.
    let bb02 = map.province_index("BB-02").expect("BB-02");
    let bb06 = map.province_index("BB-06").expect("BB-06");
    let mid =
        [(map.provinces[bb02 as usize].center[0] + map.provinces[bb06 as usize].center[0]) * 0.5, map.provinces[bb02 as usize].center[1]];
    let (mx, my) = world_to_px(&frame, mid);
    assert_near(px.at(mx, my), map.countries[bb as usize].color, 2, "province line should fade out zoomed out");
}

fn synthetic_map(cols: usize, rows: usize, subdiv: usize) -> MapData {
    let n_prov = cols * rows;
    let n_countries = 16usize;
    let prov_size = 10.0_f32;
    let origin_x = -(cols as f32) * prov_size * 0.5;
    let origin_y = -(rows as f32) * prov_size * 0.5;

    let countries: Vec<Country> = (0..n_countries)
        .map(|i| {
            let h = i as f32 / n_countries as f32;
            let r = (120.0 + 90.0 * (h * std::f32::consts::TAU).sin()) as u8;
            let g = (120.0 + 90.0 * (h * std::f32::consts::TAU + 2.09).sin()) as u8;
            let b = (120.0 + 90.0 * (h * std::f32::consts::TAU + 4.18).sin()) as u8;
            Country { code: format!("C{i:02}"), name: format!("Country {i}"), color: [r, g, b] }
        })
        .collect();

    let mut provinces = Vec::with_capacity(n_prov);
    let side = subdiv + 1;
    let mut positions = Vec::with_capacity(n_prov * side * side);
    let mut indices = Vec::with_capacity(n_prov * subdiv * subdiv * 6);
    let mut ranges = Vec::with_capacity(n_prov);
    let mut borders = Vec::with_capacity(n_prov * 2 + cols + rows);

    let idx = |c: usize, r: usize| (c * rows + r) as u16;
    for c in 0..cols {
        for r in 0..rows {
            let me = idx(c, r);
            let x0 = origin_x + c as f32 * prov_size;
            let y0 = origin_y + r as f32 * prov_size;
            let x1 = x0 + prov_size;
            let y1 = y0 + prov_size;

            let base_v = positions.len() as u32;
            let step = prov_size / subdiv as f32;
            for gy in 0..side {
                for gx in 0..side {
                    positions.push([x0 + gx as f32 * step, y0 + gy as f32 * step]);
                }
            }
            let start_i = indices.len() as u32;
            for gy in 0..subdiv {
                for gx in 0..subdiv {
                    let v00 = base_v + (gy * side + gx) as u32;
                    let v10 = v00 + 1;
                    let v01 = v00 + side as u32;
                    let v11 = v01 + 1;
                    indices.extend_from_slice(&[v00, v10, v11, v00, v11, v01]);
                }
            }
            ranges.push([start_i, indices.len() as u32]);

            let mut neighbours = Vec::new();
            let mut add_edge = |inside: bool, nc: usize, nr: usize, a: [f32; 2], b: [f32; 2]| {
                if inside {
                    let other = idx(nc, nr);
                    neighbours.push(other);
                    if me < other {
                        borders.push(Border { left: me, right: other, points: vec![a, b] });
                    }
                } else {
                    borders.push(Border { left: me, right: NO_PROVINCE, points: vec![a, b] });
                }
            };
            add_edge(r > 0, c, r.wrapping_sub(1), [x0, y0], [x1, y0]);
            add_edge(c + 1 < cols, c + 1, r, [x1, y0], [x1, y1]);
            add_edge(r + 1 < rows, c, r + 1, [x1, y1], [x0, y1]);
            add_edge(c > 0, c.wrapping_sub(1), r, [x0, y1], [x0, y0]);
            neighbours.sort_unstable();

            let country = ((c / 20) * 4 + (r / 10)) % n_countries;
            provinces.push(Province {
                id: format!("P-{c:02}-{r:02}"),
                name: format!("Prov {c}-{r}"),
                country: country as u16,
                center: [(x0 + x1) * 0.5, (y0 + y1) * 0.5],
                bounds: [x0, y0, x1, y1],
                area_km2: 100.0,
                neighbours,
            });
        }
    }

    MapData {
        bounds: [origin_x, origin_y, origin_x + cols as f32 * prov_size, origin_y + rows as f32 * prov_size],
        countries,
        provinces,
        lods: vec![Lod { error: 0.0, positions, indices, ranges, borders }],
    }
}

fn synthetic_3200_provinces_benchmark(device: &Device) {
    let map = Arc::new(synthetic_map(80, 40, 10));
    assert_eq!(map.provinces.len(), 3200);
    assert_eq!(map.lods[0].positions.len(), 387_200);

    let size = (800, 480);
    let canvas = device.canvas(0, size);
    let view = SharedMapView::new(MapView::new(Arc::clone(&map)));
    let mut r = MapRenderer::new(view);
    r.init(&canvas.gpu());

    let no_changes = TextureChanges::default();
    for i in 0..5 {
        let frame = ortho_frame(size, Vec2::new(i as f32 * 0.5, 0.0), 1.0, SEA_LINEAR, Vec::new());
        canvas.draw(&mut r, &frame, &no_changes);
    }

    let frames = 60usize;
    let mut times_us = Vec::with_capacity(frames);
    let wall_start = Instant::now();
    for i in 0..frames {
        let frame = ortho_frame(size, Vec2::new((i as f32 - 30.0) * 0.5, 0.0), 1.0, SEA_LINEAR, Vec::new());
        let t0 = Instant::now();
        canvas.draw(&mut r, &frame, &no_changes);
        times_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    device.handle.poll(wgpu::PollType::wait_indefinitely()).expect("poll after bench");
    let wall_ms = wall_start.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    times_us.sort_by(|a, b| a.total_cmp(b));
    let avg_us = times_us.iter().sum::<f64>() / frames as f64;
    let median_us = times_us[frames / 2];
    let p95_us = times_us[(frames * 95) / 100];

    assert_eq!(r.state_uploads(), 1);
    assert_eq!(r.mesh_uploads(), 1);

    let px = canvas.read();
    px.save("synthetic", device);

    println!(
        "measured synthetic ({}): {} provinces, {} verts, {} segs | cpu render avg={:.3}ms med={:.3}ms p95={:.3}ms | wall/frame={:.3}ms",
        device.backend_tag(),
        map.provinces.len(),
        map.lods[0].positions.len(),
        map.lods[0].borders.len(),
        avg_us / 1000.0,
        median_us / 1000.0,
        p95_us / 1000.0,
        wall_ms,
    );
}

fn home_border_stays_and_front_line_ignores_uninvolved_country(device: &Device) {
    let size = (800, 560);
    let canvas = device.canvas(0, size);
    let (map, view, mut r) = make_demo_renderer(device, &canvas);
    let aa = map.country_index("AA").expect("AA");
    let bb = map.country_index("BB").expect("BB");
    let cc = map.country_index("CC").expect("CC");
    let aa05 = map.province_index("AA-05").expect("AA-05");
    let bb01 = map.province_index("BB-01").expect("BB-01");
    let bb05 = map.province_index("BB-05").expect("BB-05");
    let bb06 = map.province_index("BB-06").expect("BB-06");
    let cc01 = map.province_index("CC-01").expect("CC-01");

    // AA annexes BB-01 (leaving a home border between AA-05 and BB-01) and occupies BB-05
    // (bordering unoccupied BB-06 -> front line, uninvolved CC-01 -> country line,
    // and AA-owned BB-01 -> country line).
    {
        let mut v = view.lock();
        v.set(bb01, ProvinceLook { owner: aa, occupier: NO_COUNTRY, hovered: false, selected: false });
        v.set(bb05, ProvinceLook { owner: bb, occupier: aa, hovered: false, selected: false });
    }
    let frame = ortho_frame(size, Vec2::ZERO, 3.0, SEA_LINEAR, Vec::new());
    canvas.draw(&mut r, &frame, &TextureChanges::default());
    let px = canvas.read();
    px.save("home-and-front", device);

    // Home border between AA-05 and BB-01 must stay visible (darker than plain AA fill),
    // yet fainter than an active country border.
    let mid_y = map.provinces[bb01 as usize].center[1];
    let home_x = (map.provinces[aa05 as usize].center[0] + map.provinces[bb01 as usize].center[0]) * 0.5;
    let (hx, hy) = world_to_px(&frame, [home_x, mid_y]);
    let aa_luma = luma(map.countries[aa as usize].color);
    let (_, home_dark) = border_dark_width(&px, hx, hy, aa_luma, 15.0);
    assert!(aa_luma - home_dark > 12.0, "home border must stay visible: base={aa_luma:.1}, darkest={home_dark:.1}");

    let is_gold = |p: [u8; 3]| p[0] > 200 && p[1] > 160 && p[2] < 130;

    // BB-05 (occupied by AA) vs BB-06 (unoccupied BB): bright gold front line.
    let f_pt =
        [map.provinces[bb05 as usize].center[0], (map.provinces[bb05 as usize].center[1] + map.provinces[bb06 as usize].center[1]) * 0.5];
    let (fx, fy) = world_to_px(&frame, f_pt);
    assert!((-3i32..=3).any(|dy| is_gold(px.at(fx, (fy as i32 + dy) as u32))), "expected front line between BB-05 and BB-06");

    // BB-05 (occupied by AA) vs CC-01 (uninvolved country CC): NO gold front line!
    let c_pt = [(map.provinces[bb05 as usize].center[0] + map.provinces[cc01 as usize].center[0]) * 0.5, mid_y];
    let (cx, cy) = world_to_px(&frame, c_pt);
    assert!(
        !(-3i32..=3).any(|dx| is_gold(px.at((cx as i32 + dx) as u32, cy))),
        "border with uninvolved country CC must NOT be a gold front line"
    );
    let (_, country_dark) = border_dark_width(&px, cx, cy, luma(map.countries[cc as usize].color), 25.0);
    assert!(luma(map.countries[cc as usize].color) - country_dark > 40.0, "country line towards CC must stay drawn");

    // BB-05 (occupied by AA) vs BB-01 (now owned by invader AA): NO gold front line!
    let r_pt = [(map.provinces[bb01 as usize].center[0] + map.provinces[bb05 as usize].center[0]) * 0.5, mid_y];
    let (rx, ry) = world_to_px(&frame, r_pt);
    assert!(
        !(-3i32..=3).any(|dx| is_gold(px.at((rx as i32 + dx) as u32, ry))),
        "rear border with invader AA must NOT be a gold front line"
    );
}

fn on(backend: &str, test: &str, check: fn(&Device)) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        match Device::new() {
            Ok(device) => {
                let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
                assert!(device.name().ends_with(wanted), "asked for {backend}, got {}", device.name());
                check(&device);
                println!("checked on {}", device.name());
            }
            Err(e) => println!("no {backend} adapter here, skipped: {e}"),
        }
        return;
    }
    let out = Command::new(std::env::current_exe().expect("current_exe"))
        .args([&format!("{test}::{backend}"), "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("spawn child test");
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{log}");
    assert!(log.contains("1 passed"), "child ran no test: {log}");
    for line in log.lines().filter(|l| l.starts_with("checked on") || l.starts_with("measured") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

macro_rules! gpu_tests {
    ($($name:ident),+ $(,)?) => {$(
        mod $name {
            #[test]
            fn vulkan() {
                crate::on("vulkan", stringify!($name), crate::$name);
            }

            #[test]
            fn gl() {
                crate::on("gl", stringify!($name), crate::$name);
            }
        }
    )+};
}

gpu_tests!(
    plain_province_color,
    occupied_province_stripes_and_clean_neighbour,
    owner_change_moves_country_line_and_country_is_wider,
    sprite_over_map_and_state_upload_skip,
    no_camera_secondary_window_and_resize,
    hover_selection_showcase_and_joint_no_darkening,
    zoomed_out_fades_province_lines,
    home_border_stays_and_front_line_ignores_uninvolved_country,
    synthetic_3200_provinces_benchmark,
);
