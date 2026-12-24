use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=scripts");
    let source = std::fs::read_to_string("scripts/kernels.efa").expect("read kernels.efa");
    let module = efa::asm::assemble(&source, "kernels.efa").unwrap_or_else(|e| panic!("{e}"));
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    // The game embeds exactly the bytes the code is made from.
    std::fs::write(out.join("kernels.efvm"), module.encode()).expect("write kernels.efvm");
    #[cfg(feature = "aot")]
    {
        let settings = efevm_aot::Settings { name: "kernels".into(), runtime: "::efeengine_core::efevm_jit".into() };
        efevm_aot::build(&[("kernels", &module)], &settings).unwrap_or_else(|e| panic!("{e}"));
    }
}
