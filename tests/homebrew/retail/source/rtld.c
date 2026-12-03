// A minimal dynamic linker in the role of a retail title's rtld: started by
// the process with (0, main thread handle), it finds every module by walking
// the address space with svcQueryMemory from its own base (a module is a run
// of CodeStatic R-X text, CodeStatic R rodata and CodeMutable RW data),
// applies each module's relocations, resolving symbols across modules in load
// order, then calls nnMain and exits the process.
#include "svc.h"

#define MEM_CODE_STATIC 3
#define MEM_CODE_MUTABLE 4
#define PERM_R 1
#define PERM_RX 5

#define DT_NULL 0
#define DT_PLTRELSZ 2
#define DT_HASH 4
#define DT_STRTAB 5
#define DT_SYMTAB 6
#define DT_RELA 7
#define DT_RELASZ 8
#define DT_JMPREL 23

#define R_AARCH64_ABS64 257
#define R_AARCH64_GLOB_DAT 1025
#define R_AARCH64_JUMP_SLOT 1026
#define R_AARCH64_RELATIVE 1027

typedef struct {
    uint32_t name;
    uint8_t info;
    uint8_t other;
    uint16_t shndx;
    uint64_t value;
    uint64_t size;
} Sym;

typedef struct {
    uint64_t offset;
    uint64_t info;
    int64_t addend;
} Rela;

typedef struct {
    uint64_t base;
    const Sym *syms;
    uint32_t nsyms;
    const char *strs;
    const Rela *rela;
    uint64_t relasz;
    const Rela *jmprel;
    uint64_t jmprelsz;
} Module;

#define MAX_MODULES 16
extern char __module_start[] __attribute__((visibility("hidden")));

static void log(const char *s) { svc_output_debug_string(s, str_len(s)); }

static int str_eq(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return *a == *b;
}

static void parse(Module *m, uint64_t base) {
    // Set every field explicitly: a struct initialiser could become a memset
    // call, and nothing is linked yet.
    m->base = base;
    m->syms = 0;
    m->nsyms = 0;
    m->strs = 0;
    m->rela = m->jmprel = 0;
    m->relasz = m->jmprelsz = 0;
    uint64_t mod0 = base + *(const uint32_t *)(base + 4);
    const uint64_t *dyn = (const uint64_t *)(mod0 + *(const int32_t *)(mod0 + 4));
    for (; dyn[0] != DT_NULL; dyn += 2) {
        uint64_t v = dyn[1];
        switch (dyn[0]) {
        case DT_HASH: m->nsyms = ((const uint32_t *)(base + v))[1]; break;
        case DT_STRTAB: m->strs = (const char *)(base + v); break;
        case DT_SYMTAB: m->syms = (const Sym *)(base + v); break;
        case DT_RELA: m->rela = (const Rela *)(base + v); break;
        case DT_RELASZ: m->relasz = v; break;
        case DT_JMPREL: m->jmprel = (const Rela *)(base + v); break;
        case DT_PLTRELSZ: m->jmprelsz = v; break;
        }
    }
}

static uint64_t lookup(const Module *mods, int n, const char *name) {
    for (int i = 0; i < n; i++)
        for (uint32_t s = 1; s < mods[i].nsyms; s++) {
            const Sym *sym = &mods[i].syms[s];
            if (sym->shndx != 0 && str_eq(mods[i].strs + sym->name, name)) return mods[i].base + sym->value;
        }
    return 0;
}

static int relocate(const Module *m, const Module *mods, int n, const Rela *r, uint64_t size) {
    int missing = 0;
    for (uint64_t i = 0; i < size / sizeof(Rela); i++) {
        uint64_t *where = (uint64_t *)(m->base + r[i].offset);
        uint32_t type = (uint32_t)r[i].info;
        switch (type) {
        case R_AARCH64_RELATIVE: *where = m->base + r[i].addend; break;
        case R_AARCH64_ABS64:
        case R_AARCH64_GLOB_DAT:
        case R_AARCH64_JUMP_SLOT: {
            const char *name = m->strs + m->syms[r[i].info >> 32].name;
            uint64_t v = lookup(mods, n, name);
            if (!v) {
                log("rtld: unresolved symbol:");
                log(name);
                missing++;
            }
            *where = v + r[i].addend;
            break;
        }
        default: log("rtld: unknown relocation type"); missing++;
        }
    }
    return missing;
}

void __module_entry(uint64_t zero, uint64_t main_thread) {
    (void)main_thread;
    if (zero != 0) log("rtld: X0 is not 0 at process start");
    Module mods[MAX_MODULES];
    int n = 0;
    uint64_t addr = (uint64_t)__module_start;
    MemInfo mi;
    while (n < MAX_MODULES) {
        if (svc_query_memory(&mi, addr) != 0 || mi.type != MEM_CODE_STATIC || mi.perm != PERM_RX) break;
        parse(&mods[n++], mi.addr);
        addr = mi.addr + mi.size;
        // Skip the module's rodata and data to reach the next module's text.
        while (svc_query_memory(&mi, addr) == 0 &&
               ((mi.type == MEM_CODE_STATIC && mi.perm == PERM_R) || mi.type == MEM_CODE_MUTABLE))
            addr = mi.addr + mi.size;
    }
    log(n == 3 ? "rtld: found 3 modules" : "rtld: unexpected module count");
    int missing = 0;
    for (int i = 0; i < n; i++) {
        missing += relocate(&mods[i], mods, n, mods[i].rela, mods[i].relasz);
        missing += relocate(&mods[i], mods, n, mods[i].jmprel, mods[i].jmprelsz);
    }
    uint64_t entry = lookup(mods, n, "nnMain");
    if (missing || !entry) {
        log("rtld: cannot start nnMain");
        svc_exit_process();
    }
    ((void (*)(void))entry)();
    svc_exit_process();
}
