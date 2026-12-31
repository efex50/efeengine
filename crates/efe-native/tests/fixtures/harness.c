/* Tiny POSIX dlopen harness used by native_sdk.rs tests (no libloading crate dependency). */
#define _POSIX_C_SOURCE 200809L
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef uint32_t (*describe_fn)(uint8_t *, uint32_t, uint32_t *);
typedef uint32_t (*create_fn)(uint32_t, uint64_t *);
typedef uint32_t (*destroy_fn)(uint64_t);
typedef uint32_t (*call_fn)(uint64_t, uint32_t, const uint8_t *, uint32_t, uint8_t *, uint32_t, uint32_t *);

static int write_all_file(const char *path, const uint8_t *buf, uint32_t len) {
    FILE *f = fopen(path, "wb");
    if (!f) return 1;
    if (len > 0 && fwrite(buf, 1, len, f) != len) { fclose(f); return 1; }
    return fclose(f) != 0;
}

static uint8_t *read_all_file(const char *path, uint32_t *out_len) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return NULL; }
    long sz = ftell(f);
    if (sz < 0 || fseek(f, 0, SEEK_SET) != 0) { fclose(f); return NULL; }
    uint8_t *buf = (uint8_t *)malloc(sz > 0 ? (size_t)sz : 1u);
    if (!buf) { fclose(f); return NULL; }
    if (sz > 0 && fread(buf, 1, (size_t)sz, f) != (size_t)sz) { free(buf); fclose(f); return NULL; }
    fclose(f);
    *out_len = (uint32_t)sz;
    return buf;
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!lib) { fprintf(stderr, "dlopen: %s\n", dlerror()); return 3; }

    void *sym_desc = dlsym(lib, "efe_native_describe_v1");
    void *sym_create = dlsym(lib, "efe_native_create_v1");
    void *sym_destroy = dlsym(lib, "efe_native_destroy_v1");
    void *sym_call = dlsym(lib, "efe_native_call_v1");
    describe_fn desc = NULL;
    create_fn create = NULL;
    destroy_fn destroy = NULL;
    call_fn call = NULL;
    memcpy(&desc, &sym_desc, sizeof(desc));
    memcpy(&create, &sym_create, sizeof(create));
    memcpy(&destroy, &sym_destroy, sizeof(destroy));
    memcpy(&call, &sym_call, sizeof(call));
    if (!desc || !create || !destroy || !call) { fprintf(stderr, "missing ABI export\n"); return 4; }

    if (strcmp(argv[2], "describe") == 0 && argc == 4) {
        uint32_t need = 0;
        uint32_t rc = desc(NULL, 0, &need);
        if (rc != 2u) { fprintf(stderr, "expected BUFFER_TOO_SMALL, got %u\n", rc); return 5; }
        uint8_t *buf = (uint8_t *)malloc(need > 0 ? need : 1u);
        if (!buf) return 6;
        uint32_t got = 0;
        rc = desc(buf, need, &got);
        if (rc != 0u || got != need) { fprintf(stderr, "describe failed rc=%u got=%u need=%u\n", rc, got, need); return 7; }
        int wr = write_all_file(argv[3], buf, got);
        free(buf);
        dlclose(lib);
        return wr ? 8 : 0;
    }

    if (strcmp(argv[2], "call") == 0 && argc == 7) {
        uint32_t abi_ver = (uint32_t)strtoul(argv[3], NULL, 10);
        uint32_t fn_id = (uint32_t)strtoul(argv[4], NULL, 10);
        uint32_t in_len = 0;
        uint8_t *in_buf = read_all_file(argv[5], &in_len);
        if (!in_buf) { fprintf(stderr, "read input failed\n"); return 9; }
        uint64_t handle = 0;
        uint32_t rc = create(abi_ver, &handle);
        if (rc != 0u) {
            printf("create_rc=%u\n", rc);
            free(in_buf);
            dlclose(lib);
            return 0;
        }
        uint8_t out_buf[65536];
        uint32_t out_len = 0;
        rc = call(handle, fn_id, in_buf, in_len, out_buf, (uint32_t)sizeof(out_buf), &out_len);
        uint32_t after_rc = call(handle, fn_id, in_buf, in_len, out_buf, (uint32_t)sizeof(out_buf), &out_len);
        uint32_t d1 = destroy(handle);
        uint32_t d2 = destroy(handle);
        printf("call_rc=%u after_rc=%u destroy1=%u destroy2=%u out_len=%u\n", rc, after_rc, d1, d2, out_len);
        if (rc == 0u) {
            if (write_all_file(argv[6], out_buf, out_len) != 0) return 10;
        }
        free(in_buf);
        dlclose(lib);
        return 0;
    }

    fprintf(stderr, "bad args\n");
    return 2;
}
