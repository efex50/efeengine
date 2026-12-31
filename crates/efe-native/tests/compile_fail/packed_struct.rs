#[repr(C, packed)]
#[derive(Clone, Copy, efe_native::NativeStruct)]
struct Bad { a: u8, b: u32 }

fn main() {}
