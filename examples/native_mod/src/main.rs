//! Native example entry points for the consent window and headless callers.

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn run() -> Result<(), String> {
    use std::path::Path;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag, path] if flag == "--approve" || flag == "--no-native" => {
            print!("{}", native_mod::run_package_path(Path::new(path), flag == "--no-native")?.format_lines());
            Ok(())
        }
        [flag, folder] if flag == "--launcher-json" => native_mod::launcher::print_requests(Path::new(folder)),
        #[cfg(feature = "window")]
        [flag, folder] if flag == "--launcher" => native_mod::window::run(native_mod::launcher::packages(Path::new(folder))?, true),
        #[cfg(feature = "window")]
        [path] => native_mod::window::run(vec![path.into()], false),
        _ => Err("usage: native_mod [--approve | --no-native] PACKAGE  |  [--launcher | --launcher-json] FOLDER".into()),
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
