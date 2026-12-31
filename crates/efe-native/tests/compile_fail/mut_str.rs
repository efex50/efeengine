#[efe_native::export(doc = "bad")]
fn f(s: &mut str) { let _ = s; }

fn main() {}
