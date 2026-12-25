//! One small texture of flat colours, so that everything painted from it is one material. Along u
//! a colour, along v its brightness.

use efeengine_core::render::Image;

macro_rules! colours {
    ($($name:ident = $rgb:literal,)*) => {
        #[derive(Clone, Copy, Debug)]
        pub enum Col { $($name),* }
        const COLOURS: &[u32] = &[$($rgb),*];
    };
}

colours! {
    Skin = 0xffcb9b,
    Blue = 0x2f86e8,
    Navy = 0x24437f,
    Yellow = 0xffd12e,
    Orange = 0xf0782a,
    White = 0xfafaf2,
    Black = 0x191620,
    Brown = 0x74472c,
    Red = 0xd2342c,
    Crimson = 0x8c1c2c,
    Salmon = 0xf0806a,
    Ivory = 0xf2e3bc,
    Purple = 0x4a2358,
    Glow = 0xfff06a,
    Wood = 0xc08a4c,
    WoodDark = 0x86582f,
    Stone = 0xc9bca2,
    Rock = 0xaaa294,
    Moss = 0x7a9c3c,
    Leaf = 0x4f9e3c,
    LeafDark = 0x2f7a43,
    LeafWarm = 0x86b438,
    Trunk = 0x7c5236,
    Grass = 0x8fc944,
    Petal = 0xfff6f0,
    Pink = 0xf590b4,
    Violet = 0xa58bf0,
    GoldDeep = 0xc77d0a,
    Gold = 0xf7b714,
    GoldBright = 0xffd63a,
    GoldShine = 0xfff19a,
    SparkCore = 0xfffbe0,
}

const WIDTH: u32 = 256;
const HEIGHT: u32 = 64;
const COLUMN: u32 = 8;
const DARKEST: f32 = 0.55;
const LIGHTEST: f32 = 1.25;

/// Where `colour`, its brightness times `shade` (0.55 to 1.25), is in the texture.
pub fn uv(colour: Col, shade: f32) -> [f32; 2] {
    let t = ((shade - DARKEST) / (LIGHTEST - DARKEST)).clamp(0.0, 1.0);
    let u = (colour as u32 * COLUMN + COLUMN / 2) as f32 / WIDTH as f32;
    [u, (t * (HEIGHT - 1) as f32 + 0.5) / HEIGHT as f32]
}

pub fn image() -> Image {
    let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        let shade = DARKEST + (LIGHTEST - DARKEST) * y as f32 / (HEIGHT - 1) as f32;
        for x in 0..WIDTH {
            let rgb = COLOURS.get((x / COLUMN) as usize).copied().unwrap_or(0);
            let channel = |at: u32| (((rgb >> at) & 255) as f32 * shade).round().min(255.0) as u8;
            rgba.extend([channel(16), channel(8), channel(0), 255]);
        }
    }
    Image::new(WIDTH, HEIGHT, rgba).expect("width * height * 4 bytes")
}
