<!-- rtk-instructions v2 -->
# Command output

Command output here is condensed to save tokens, keeping every signal and
dropping costly noise. Treat it as the complete result: run commands
normally, and batch related commands into one call to avoid extra turns.
Truncated results state their recovery path in their own output. Re-run a
command as `rtk bypass <cmd>` only when its result is unusable: empty when
output was clearly expected, contradicting its exit code, or garbled.
<!-- /rtk-instructions -->

# Architectural guardrails

From `docs/reports/2026-11-26-architecture-review.md`. Apply to every change.

1. **No new fields or methods on `Engine` for features.** Add a subsystem as a `Resource` + `Plugin`, preferably in its own crate.
2. **Keep source files under ~800-1,000 lines.** Split into submodules before a file becomes a monolith.
3. **No bidirectional module imports.** The module graph inside a crate stays acyclic (a DAG): move shared types into a lower module.
4. **No new dependencies in `crates/core`** without first confirming that the feature cannot live in a plugin crate.
5. **After a major refactor, run `graphify --update`** and check god nodes, cross-crate edges and import cycles.
