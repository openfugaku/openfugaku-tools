#pragma once
#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum DynarmicExitReason {
    DYNARMIC_EXIT_REASON_TIMEOUT = 0,
    DYNARMIC_EXIT_REASON_STOPPED = 1,
    DYNARMIC_EXIT_REASON_WFI = 2,
    DYNARMIC_EXIT_REASON_WFE = 3,
    DYNARMIC_EXIT_REASON_SEV = 4,
    DYNARMIC_EXIT_REASON_SVC = 5,
    DYNARMIC_EXIT_REASON_UNDEFINED = 6,
    DYNARMIC_EXIT_REASON_NO_EXECUTE = 7,
    DYNARMIC_EXIT_REASON_BREAKPOINT = 8,
    DYNARMIC_EXIT_REASON_ERROR = 9,
    DYNARMIC_EXIT_REASON_REPLAY = 10,
    DYNARMIC_EXIT_REASON_INTERRUPT_RECHECK = 11,
    DYNARMIC_EXIT_REASON_UNPREDICTABLE = 12,
} DynarmicExitReason;

typedef enum ThumbBatchInstruction {
    THUMB_BATCH_ORDINARY,
    THUMB_BATCH_OBSERVE,
    THUMB_BATCH_SINGLE_ACCESS,
    THUMB_BATCH_MULTI_ACCESS,
    THUMB_BATCH_SYSTEM_READ,
    THUMB_BATCH_PRIMASK_WRITE,
} ThumbBatchInstruction;

typedef struct {
    const uint32_t* ipsr;
    const uint32_t* control;
    uint32_t* primask;
} DynarmicMProfileRegisters;

typedef struct DynarmicCallbacks {
    void* user_data;
    void* inline_read32;
    uint32_t (*batch_instruction)(uint32_t);
    ThumbBatchInstruction (*thumb_batch_instruction)(void*, uint32_t);
    /* Thumb on an ARMv7-A core: 0 step, 1 plain, 2 single access, 3 multiple
       transfer with its ARM encoding in the high half. */
    uint64_t (*a32_thumb_batch_instruction)(uint32_t);
    bool (*is_counted_loop)(uint32_t, uint32_t, uint32_t, uint32_t);
    bool (*guard_transfer)(void*, uint32_t, uint32_t);
    void (*guard_thumb_transfer)(void*, uint32_t, uint32_t);
    bool (*exclusive_fast)(void*, uint32_t, uint32_t, uint32_t, uint32_t*);
    bool (*sev_fast)(void*);
    bool (*wfe_fast)(void*);
    bool (*fpexc_fast)(void*, uint32_t, uint32_t, uint32_t*);
    bool (*dcache_mva_fast)(void*, uint32_t, uint32_t);
    bool (*irq_pending)(void*);
    DynarmicMProfileRegisters mprofile_registers;
    bool (*read_code)(void*, uint32_t, uint32_t*);
    /* Host memory of an executable RAM page, or null. */
    const uint8_t* (*code_page)(void*, uint32_t);
    uint64_t (*read)(void*, uint32_t, uint32_t);
    uint32_t (*timed_read32)(void*, uint32_t, uint64_t);
    void (*write)(void*, uint32_t, uint32_t, uint64_t);
    bool (*write_exclusive)(void*, uint32_t, uint32_t, uint64_t, uint64_t, bool* handled);
    /* A direct store that completed while the store guard was raised. */
    void (*observe_write)(void*, uint32_t, uint32_t);
} DynarmicCallbacks;

typedef struct DynarmicMemoryControl {
    uint32_t sctlr;
    uint32_t ttbr0;
    uint32_t ttbr1;
    uint32_t ttbcr;
    uint32_t dacr;
    uint32_t fcseidr;
    uint32_t cpsr;
    uint32_t cpacr;
} DynarmicMemoryControl;

typedef struct DynarmicInstance DynarmicInstance;

// Zero leaves the JIT's default code cache size in place.
DynarmicInstance* dynarmic_create(const DynarmicCallbacks* callbacks, bool thumb_only, bool rprofile,
                                 size_t code_cache_bytes);
size_t dynarmic_code_cache_bytes(const DynarmicInstance* inst);
uint64_t dynarmic_block_translations(const DynarmicInstance* inst);
void dynarmic_destroy(DynarmicInstance* inst);

void dynarmic_set_translation_context(DynarmicInstance* inst, uint32_t value);
// Cut the A32 blocks run from now on after one instruction each, so that a
// block fits whatever budget is left. Such blocks are translated and cached
// apart from ordinary ones. `value` above must stay below 16.
void dynarmic_set_single_blocks(DynarmicInstance* inst, bool enabled);
void dynarmic_set_native_loop_acceleration(DynarmicInstance* inst, bool enabled);
void dynarmic_enable_thumb_access_fusion(DynarmicInstance* inst);
void dynarmic_observe_stores(DynarmicInstance* inst, bool enabled);
/// Inside a memory callback: ticks remaining before the accessing instruction
/// (its PC is R15), or ~0 when unknown.
uint64_t dynarmic_access_ticks_remaining(DynarmicInstance* inst);
/// Inside a memory callback: finish the accessing instruction, then return.
void dynarmic_halt_after_access(DynarmicInstance* inst);
void dynarmic_set_store_guard(DynarmicInstance* inst, const volatile uint8_t* guard);
void dynarmic_read_gprs(DynarmicInstance* inst, uint32_t* values);
void dynarmic_write_loop_state(DynarmicInstance* inst, const uint32_t* values, uint32_t cpsr, bool flags_changed);
void dynarmic_read_snapshot(DynarmicInstance* inst, uint32_t* ext_regs, uint32_t* cp15, uint32_t* cache_ids);
void dynarmic_write_snapshot(DynarmicInstance* inst, const uint32_t* ext_regs, const uint32_t* cp15, const uint32_t* cache_ids);
uint8_t** dynarmic_data_pages(DynarmicInstance* inst);
uint8_t** dynarmic_store_pages(DynarmicInstance* inst);
const uint64_t** dynarmic_code_watch_pages(DynarmicInstance* inst);
size_t dynarmic_fastmem_page_size(void);
bool dynarmic_fastmem_map(DynarmicInstance* inst, uint32_t guest_vaddr, void* host_ptr, size_t len, bool writable);
void dynarmic_fastmem_protect(DynarmicInstance* inst, uint32_t guest_vaddr, size_t len, bool writable);
void dynarmic_fastmem_unmap(DynarmicInstance* inst, uint32_t guest_vaddr, size_t len);
DynarmicExitReason dynarmic_run(DynarmicInstance* inst, uint64_t budget, uint64_t* executed);
DynarmicExitReason dynarmic_step(DynarmicInstance* inst, uint64_t* executed);
/// Run up to `limit` A32 instructions from R15 without translating them and
/// return how many ran: none once one needs the JIT, or from a place that
/// execution keeps starting at. With `to_block`, only from a place no
/// translated block starts at, and only until one starts.
uint64_t dynarmic_interpret(DynarmicInstance* inst, uint64_t limit, bool to_block);
void dynarmic_abort_access(DynarmicInstance* inst);
bool dynarmic_take_control_change(DynarmicInstance* inst);
void dynarmic_memory_control(DynarmicInstance* inst, DynarmicMemoryControl* control);
void dynarmic_stop(DynarmicInstance* inst);

void dynarmic_set_watched_pcs(DynarmicInstance* inst, const uint32_t* pcs, size_t count);
void dynarmic_clear_cache(DynarmicInstance* inst);
void dynarmic_invalidate_cache(DynarmicInstance* inst, uint32_t vaddr, size_t length);

typedef struct {
    uint32_t pc;
    uint32_t cpsr;
} DynarmicReplayState;

DynarmicReplayState dynarmic_replay_state(DynarmicInstance* inst);
void dynarmic_finish_load(DynarmicInstance* inst, uint32_t reg, uint32_t value, uint32_t next);
uint32_t dynarmic_get_reg(DynarmicInstance* inst, uint32_t reg);
void dynarmic_set_reg(DynarmicInstance* inst, uint32_t reg, uint32_t val);
uint32_t dynarmic_get_s(DynarmicInstance* inst, uint32_t reg);
void dynarmic_set_s(DynarmicInstance* inst, uint32_t reg, uint32_t val);

uint32_t dynarmic_get_cpsr(DynarmicInstance* inst);
void dynarmic_set_cpsr(DynarmicInstance* inst, uint32_t val);

uint32_t dynarmic_get_fpscr(DynarmicInstance* inst);
void dynarmic_set_fpscr(DynarmicInstance* inst, uint32_t val);


void dynarmic_set_cp15(DynarmicInstance* inst, uint32_t opc1, uint32_t crn, uint32_t crm, uint32_t opc2, uint32_t val);
uint32_t dynarmic_get_cp15(DynarmicInstance* inst, uint32_t opc1, uint32_t crn, uint32_t crm, uint32_t opc2);
uint32_t dynarmic_get_cpacr_guest_view(DynarmicInstance* inst);
void dynarmic_set_cache_ids(DynarmicInstance* inst, uint32_t l1d, uint32_t l1i, uint32_t l2);
void dynarmic_set_owner_exclusives(DynarmicInstance* inst, bool enabled);
void dynarmic_set_check_cycle_budget(DynarmicInstance* inst, bool enabled);

#ifdef __cplusplus
}
#endif
