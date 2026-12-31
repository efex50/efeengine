use efe_native::{NativeStruct, export, module};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, NativeStruct)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[export(doc = "Return the dot product of two Vec3 values.")]
fn dot(a: &Vec3, b: &Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

#[export(doc = "Add two 32-bit signed integers.")]
fn add_i32(a: i32, b: i32) -> i32 {
    a.wrapping_add(b)
}

module!("fastmath", "1.0.0", exports = [dot, add_i32]);
