#![cfg_attr(target_arch = "wasm32", no_std)]

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_arch = "wasm32"), derive(efe_native::NativeStruct))]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

fn dot_impl(a: &Vec3, b: &Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn add_i32_impl(a: i32, b: i32) -> i32 {
    a.wrapping_add(b)
}

#[cfg(not(target_arch = "wasm32"))]
mod native_exports {
    use efe_native::{export, module};

    use super::{Vec3, add_i32_impl, dot_impl};

    #[export(doc = "Return the dot product of two Vec3 values.")]
    fn dot(a: &Vec3, b: &Vec3) -> f32 {
        dot_impl(a, b)
    }

    #[export(doc = "Add two 32-bit signed integers.")]
    fn add_i32(a: i32, b: i32) -> i32 {
        add_i32_impl(a, b)
    }

    module!("fastmath", "1.0.0", exports = [dot, add_i32]);
}

#[cfg(target_arch = "wasm32")]
mod wasm_fallback {
    use core::panic::PanicInfo;

    use super::{Vec3, add_i32_impl, dot_impl};

    #[repr(C, align(8))]
    pub struct Scratch([u8; 1024]);

    #[unsafe(no_mangle)]
    pub static mut efe_scratch: Scratch = Scratch([0; 1024]);

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_dot(a: *const Vec3, b: *const Vec3) -> f32 {
        // SAFETY: the EFVM host copies validated `Vec3` bytes into `efe_scratch` before calling.
        let a = unsafe { &*a };
        let b = unsafe { &*b };
        dot_impl(a, b)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn efe_provide_add_i32(a: i32, b: i32) -> i32 {
        add_i32_impl(a, b)
    }

    #[panic_handler]
    fn panic(_info: &PanicInfo<'_>) -> ! {
        core::arch::wasm32::unreachable()
    }
}
