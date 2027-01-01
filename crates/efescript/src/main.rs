#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm
    ),
    warn(clippy::pedantic),
    // Pedantic lints that only ask for churn here:
    allow(
        clippy::must_use_candidate,      // nearly every getter and pure query
        clippy::missing_errors_doc,      // the error types and messages name the reasons
        clippy::too_many_lines,          // command, protocol and code generation tables
        clippy::many_single_char_names,  // indices, spans and LSP positions
        clippy::similar_names,           // `args`/`argv`, `sc`/`ec`
        clippy::match_same_arms          // arms are listed per case on purpose
    )
)]

mod cli_args;
mod cli_pkg;
mod cli_run;
mod cli_tools;

use cli_args::{fail, has_extension, v2_args, v2_fail, Allow, USAGE};
use cli_pkg::{v2_api, v2_api_export, v2_inspect, v2_pack};
use cli_run::{v2_build, v2_debug, v2_run};
use cli_tools::{v2_bundle, v2_dis, v2_native_describe};

fn main() {
    if let Some(code) = efescript::run_v2::run_embedded() {
        std::process::exit(code);
    }
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let rest = argv.get(1..).unwrap_or_default();
    match argv.first().map(String::as_str) {
        Some("run") => v2_run(rest),
        Some("build") => v2_build(rest),
        Some("dis") => v2_dis(rest),
        Some("api") => v2_api(rest),
        Some("debug") => v2_debug(rest),
        Some("api-export") => v2_api_export(rest),
        Some("native-describe") => v2_native_describe(rest),
        Some("pack") => v2_pack(rest),
        Some("inspect") => v2_inspect(rest),
        Some("bundle") => v2_bundle(rest),
        Some("lsp") => {
            let a = v2_args(rest, Allow { api: true, ..Allow::default() });
            if let Some(extra) = a.file {
                v2_fail(format!("error: unexpected argument `{extra}`"));
            }
            let apis: Vec<std::path::PathBuf> = a.api.into_iter().map(Into::into).collect();
            std::process::exit(efescript::lsp::run_stdio_code(apis));
        }
        Some(f) if has_extension(f, "efa") => v2_run(&argv),
        _ => {}
    }

    match argv.first() {
        Some(f) if has_extension(f, "efe") || has_extension(f, "efec") => {
            eprintln!("efescript: the legacy .efe/.efec format was removed; use .efa (see docs/efa-syntax.md)");
            std::process::exit(2);
        }
        Some(f) if f == "-h" || f == "--help" => {
            println!("{USAGE}");
        }
        Some(f) => fail(&format!("unknown command or file type `{f}`\n{USAGE}")),
        None => {
            eprintln!("{USAGE}");
            std::process::exit(1);
        }
    }
}

#[allow(warnings, clippy::unused_io_amount)]
mod tests {
    use std::io::{stdout, BufWriter, Write};

    #[test]
    fn _flush() {
        let mut b = BufWriter::new(stdout());
        b.write("sa".as_bytes());
        println!("sa yazıldı");
        b.write("as".as_bytes());
        println!("as yazıldı");
        println!("b flush'landı");
        write!(b, "lan");
        b.write("\n".as_bytes());
        b.flush().unwrap();
    }

    #[test]
    fn vecflush() {
        let a = vec![b'a'; 10];
        let mut buf = BufWriter::new(stdout());
        buf.write(&a);
        buf.flush();
    }
}
#[allow(warnings)]
mod grok {
    use std::io::{self, Write};

    #[test]
    fn grok() -> io::Result<()> {
        let mut buffer = io::BufWriter::new(io::stdout());

        // Write some data to the buffer
        writeln!(buffer, "Hello, world!")?;

        // Flush the buffer to ensure the "Hello, world!" is actually printed
        buffer.flush()?;

        let a = 10;

        Ok(())
    }
}
