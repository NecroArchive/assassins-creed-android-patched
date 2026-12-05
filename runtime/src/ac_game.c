/*
 * ac_game.c - Assassin's Creed specifics: diagnostics hooks (enabled by environment
 * variables, off by default) and, later, game-specific overrides.
 */
#include "tmrt.h"
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <sys/stat.h>

void tm_memdump_sync(void);

/* AC_DIAG_JUDY=1: the Judy-array copy loop at 0x00928F00 calls JudyLNext (0x00937030) at
 * 0x00928F62. When the call returns PPJERR (-1), the pre-call state is rebuilt (JudyLNext only
 * writes *PIndex) and dumped with the registers, for a Unicorn replay of the original code
 * (tools/diag/replay.py). */
static uint32_t j_esp, j_ecx, j_pidx, j_idx, j_regs[8], g_copy_calls;
/* Full guest snapshot (memory + registers + fs base) for tools/diag/replay.py. */
static void snapshot(const char *tag) {
    char dir[200]; snprintf(dir, sizeof dir, "work/snap-%s", tag); mkdir(dir, 0755);
    char p[256]; snprintf(p, sizeof p, "%s/regs.txt", dir);
    FILE *f = fopen(p, "w");
    if (f) { fprintf(f, "eax %08X\necx %08X\nedx %08X\nebx %08X\nesp %08X\nebp %08X\nesi %08X\nedi %08X\nfs %08X\n",
                     g_eax, g_ecx, g_edx, g_ebx, g_esp, g_ebp, g_esi, g_edi, tm_thread_teb()); fclose(f); }
    setenv("TM_MEMDUMP_DIR", dir, 1);
    tm_memdump_sync();
    TM_ERR("diag: snapshot %s written to %s", tag, dir);
}
static void judy_before(uint32_t va) {
    if (va == 0x00928F1Eu) {
        g_copy_calls++;
        const char *at = getenv("AC_DIAG_DUMP_AT");
        if (at && (uint32_t)atoi(at) == g_copy_calls) snapshot("copyloop");
    }
    j_esp = g_esp; j_ecx = g_ecx;
    j_pidx = rd32(g_esp + 4); j_idx = j_pidx ? rd32(j_pidx) : 0;
    uint32_t r[8] = { g_eax, g_ecx, g_edx, g_ebx, g_esp, g_ebp, g_esi, g_edi }; for (int i = 0; i < 8; i++) j_regs[i] = r[i];
}
static void judy_after(uint32_t va) {
    static int calls;
    if (calls++ < 4) TM_INFO("diag: Judy iterator at %08X returned %08X (root %08X)", va, g_eax, rd32(j_esp));
    if (g_eax != 0xFFFFFFFFu) return;
    static int done;
    if (done++) return;
    uint32_t now = j_pidx ? rd32(j_pidx) : 0;
    if (j_pidx) wr32(j_pidx, j_idx);
    TM_ERR("Judy iterator at %08X returned -1:", va); TM_ERR("state: root %08X PIndex %08X index %08X (after: %08X); dumping pre-call state",
           rd32(j_esp), j_pidx, j_idx, now);
    FILE *f = fopen("work/judy-regs.txt", "w");
    if (f) { fprintf(f, "eax %08X\necx %08X\nedx %08X\nebx %08X\nesp %08X\nebp %08X\nesi %08X\nedi %08X\nfs %08X\n",
                     j_regs[0], j_regs[1], j_regs[2], j_regs[3], j_regs[4], j_regs[5], j_regs[6], j_regs[7], tm_thread_teb()); fclose(f); }
    setenv("TM_MEMDUMP_DIR", "work", 1);
    tm_memdump_sync();
    if (j_pidx) wr32(j_pidx, now);
}


/* JudyLIns (0x0093D9D0) at 0x00928F4A: on PJERR repeat the call with a JError_t to learn
 * errno (2 = no memory, 9 = corrupt, ...) and the Judy source line of the failure. */
static uint32_t ins_pp, ins_idx, ins_n;
static void snapshot(const char *tag);
static void ins_before(uint32_t va) {
    (void)va; ins_pp = rd32(g_esp); ins_idx = rd32(g_esp + 4); ins_n++;
    const char *at = getenv("AC_DIAG_INS_DUMP_AT");
    if (at && (uint32_t)atoi(at) == ins_n) snapshot("ins");
}
static void ins_after(uint32_t va) {
    (void)va;
    static int all = -1;
    if (all < 0) { const char *e = getenv("AC_DIAG_JUDY"); all = e && *e == '2'; }
    if (all) TM_INFO("diag: ins #%u eax=%08X", ins_n, g_eax);
    if (g_eax != 0xFFFFFFFFu) return;
    uint32_t je = tm_galloc(16); wr32(je, 0); wr32(je + 4, 0);
    uint32_t r = tm_call_guest(0x0093D9D0u, 3, ins_pp, ins_idx, je);
    TM_ERR("diag: JudyLIns(PPArray %08X -> %08X, index %08X) failed on call %u (copy loop %u); retry -> %08X errno %u id %u",
           ins_pp, rd32(ins_pp), ins_idx, ins_n, g_copy_calls, r, rd32(je), rd32(je + 4));
}

extern float ac_d3d9_aspect_ratio;
static int g_ws_patched = 0;

void ac_game_on_present(void) {
    if (g_ws_patched) return;
    float target = ac_d3d9_aspect_ratio;
    if (target <= 1.78f) { g_ws_patched = 1; return; }
    uint32_t target_bits;
    memcpy(&target_bits, &target, sizeof(target_bits));
    for (uint32_t va = 0x012B0000u; va < 0x01550000u; va += 4u) {
        if (rd32(va) == 0x3FE38E39u) wr32(va, target_bits);
    }
    g_ws_patched = 1;
}

void ac_game_register(void) {
    const char *e = getenv("AC_DIAG_JUDY");
    TM_INFO("ac_game_register: AC_DIAG_JUDY=%s", e ? e : "(unset)");
    if (e && (*e == '1' || *e == '2')) {
        tm_hook_register(0x00928F1Eu, judy_before); tm_hook_register(0x00928F23u, judy_after);   /* JudyLFirst */
        tm_hook_register(0x00928F62u, judy_before); tm_hook_register(0x00928F67u, judy_after);   /* JudyLNext */
        tm_hook_register(0x00928F4Au, ins_before); tm_hook_register(0x00928F4Fu, ins_after);     /* JudyLIns */
    }
}

/* Patch hardcoded 16:9 (1.7777778f / 0x3FE38E39) aspect ratio constants in .rdata
 * to the native widescreen aspect ratio so the engine stops drawing side pillarboxes
 * and expands horizontal FOV cleanly. */
static void patch_widescreen_aspect(void) {
    if (g_ws_patched) return;
    float target = ac_d3d9_aspect_ratio;
    if (target <= 1.78f) { g_ws_patched = 1; return; } /* already <= 16:9 */

    uint32_t target_bits;
    memcpy(&target_bits, &target, sizeof(target_bits));

    /* Scan AssassinsCreed_Dx9.exe .rdata section (0x012B0000 .. 0x01550000) */
    int patched = 0;
    for (uint32_t va = 0x012B0000u; va < 0x01550000u; va += 4u) {
        if (rd32(va) == 0x3FE38E39u) {
            wr32(va, target_bits);
            patched++;
        }
    }
    TM_INFO("widescreen: patched %d aspect constants to %.4f (0x%08X)", patched, target, target_bits);
    g_ws_patched = 1;
}
