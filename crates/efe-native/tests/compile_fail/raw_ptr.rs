#[efe_native::export(doc = "bad")]
fn f(p: *const u8) { let _ = p; }

fn main() {}
