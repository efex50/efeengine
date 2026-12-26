//! A device limited to what WebGL2 offers, a render target per window and pixel readback.

use std::process::Command;
use std::sync::mpsc;

use efeengine_core::render::Gpu;
use efeengine_core::wgpu;

const CHILD: &str = "EFE_RENDER3D_GPU_CHILD";
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

pub struct Device {
    instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub handle: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Device {
    pub fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|e| format!("no graphics adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("render3d test"),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| format!("could not create a device: {e}"))?;
        Ok(Self { instance, adapter, handle: device, queue })
    }

    pub fn name(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({:?})", info.name, info.backend)
    }

    pub fn canvas(&self, window: u32, size: (u32, u32)) -> Canvas<'_> {
        let texture = self.handle.create_texture(&wgpu::TextureDescriptor {
            label: Some("test target"),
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

pub struct Canvas<'a> {
    device: &'a Device,
    pub window: u32,
    pub size: (u32, u32),
    texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

impl Canvas<'_> {
    pub fn gpu(&self) -> Gpu<'_> {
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

    pub fn read(&self) -> Pixels {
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
        slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        d.handle.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let rgba = data.chunks(padded as usize).flat_map(|row| &row[..(w * 4) as usize]).copied().collect();
        Pixels { size: self.size, rgba }
    }
}

#[derive(PartialEq)]
pub struct Pixels {
    pub size: (u32, u32),
    pub rgba: Vec<u8>,
}

impl Pixels {
    pub fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.size.0 + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }

    /// Write the image into `$EFE_RENDER3D_OUT`, if that is set.
    pub fn save(&self, name: &str, device: &Device) {
        let Some(dir) = std::env::var_os("EFE_RENDER3D_OUT").filter(|d| !d.is_empty()) else { return };
        let backend = format!("{:?}", device.adapter.get_info().backend).to_lowercase();
        let path = std::path::Path::new(&dir).join(format!("{name}-{backend}.png"));
        efeengine_core::render::write_png(path, self.size.0, self.size.1, &self.rgba).unwrap();
    }
}

#[track_caller]
pub fn assert_near(got: [u8; 3], want: [u8; 3], tolerance: u8, what: &str) {
    assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= tolerance), "{what}: want {want:?}, got {got:?}");
}

/// Runs `check` for `backend` in a child process: `WGPU_BACKEND` is per process, and GL must work
/// without a display server. A backend without an adapter here is skipped.
pub fn on(backend: &str, test: &str, check: fn(&Device)) {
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
    let out = Command::new(std::env::current_exe().unwrap())
        .args([&format!("{test}::{backend}"), "--exact", "--nocapture", "--include-ignored"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{log}");
    assert!(log.contains("1 passed"), "the child ran no test: {log}");
    for line in log.lines().filter(|l| l.starts_with("checked on") || l.starts_with("measured") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}
