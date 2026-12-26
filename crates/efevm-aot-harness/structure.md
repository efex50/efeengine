# efevm-aot-harness

Test support only (`publish = false`, a dev-dependency of `efevm`, `efevm-jit` and `efeengine-core`): runs the objects `efevm-aot` emits for modules a test builds at run time, by linking them with forwarding stubs into a temporary shared library and loading it. Never a dependency of shipped code: the engine loads no native code from files.

`src/lib.rs`: `code` / `enable` (counterparts of the JIT's), `aot_module` (an artifact as a game registers it), `tampered_aot_module` (artifacts that must be refused). Empty outside Linux x86-64. Needs `cc`.
