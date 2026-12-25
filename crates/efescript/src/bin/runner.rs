#![forbid(unsafe_code)]
//! `efescript-runner`: a slim executable that runs the module embedded in itself.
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

fn main() {
    if let Some(code) = efescript::run_v2::run_embedded() {
        std::process::exit(code);
    }
    eprintln!("efescript-runner: no embedded module (create one with: efescript bundle FILE -o OUT)");
    std::process::exit(2);
}
