/* Minimal 4-counter guest mod in C for the mod-sides acceptance suite (A6).
 *
 * Build (needs clang with wasm32 and wasm-ld; rustup ships one at
 * `<sysroot>/lib/rustlib/<host>/bin/gcc-ld/wasm-ld`):
 *
 *   clang --target=wasm32 -nostdlib -O2 \
 *     -fuse-ld="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-linux-gnu/bin/gcc-ld/wasm-ld" \
 *     -Wl,--no-entry -Wl,--export=server_tick -Wl,--export=client_tick -Wl,--export=hybrid_tick -Wl,--export=frame \
 *     crates/core/tests/mod_sides/fixtures/c_src/mod.c \
 *     -o crates/core/tests/mod_sides/fixtures/c_counter.wasm
 */

typedef long long int64_t;

__attribute__((import_module("test@1"), import_name("hit")))
extern void test_hit(int64_t tag);

void server_tick(float dt) {
    (void)dt;
    test_hit(1);
}

void client_tick(float dt) {
    (void)dt;
    test_hit(2);
}

void hybrid_tick(float dt) {
    (void)dt;
    test_hit(3);
}

void frame(float dt) {
    (void)dt;
    test_hit(4);
}
