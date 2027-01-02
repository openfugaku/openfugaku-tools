// A new version of FUREZ, sent by an app over USB or Bluetooth: no card, and nothing to take apart. Fujifilm's camera
// takes only one kind of file from outside, its own settings. So the app cuts FUREZ.BIN into parts and dresses each up
// as a settings file with a wrong sum. A camera without this code refuses such a file, and so does this one, but it
// keeps the part. When all of them are there and every sum is right, a page asks the photographer (update.h). Only
// then, and only at the place of the interface, is the flash written; the start in the flash stays as it is.
//
// A part, behind the head of the settings file that the camera itself writes (all numbers little-endian):
//   0 mark, 4 what the start in the flash has to be (its sum, 0 = any), 8 size and 12 sum of FUREZ.BIN, 16 place and
//   20 size of these bytes, 24 their sum, PART_HEAD the bytes. The place is a multiple of 4 KB, and so is the size,
//   but for the last part. A part without bytes only asks: it makes a page that was put off come back.
// The answer lies in the next backup of the settings, in 16 bytes that nothing else uses:
//   0 mark, 4 version of this interface and, in the top byte, update_state and what speaks against an update,
//   8 sum of the FUREZ.BIN whose parts are here, 12 a bit for each 4 KB of it that has arrived.
// It is there once an app has asked, until the camera is switched off. Until then backups stay as the firmware makes
// them. The apps take it out of every file before they keep it.
#include "receive.h"
#include "core.h"
#define BUFFER __attribute__((section(".rodata.roomy"), aligned(256)))
#include "install/flash.h"
#define PART_MARK 0x31505a46    // "FZP1"
#define ANSWER_MARK 0x31415a46  // "FZA1"
#define PART_HEAD 256
#define LEAST_SIZE 63188  // of a settings file without its head
#define SUM_AT 0x78       // the sum of the settings
#define ANSWER_AT 5896    // free in the settings: behind the names of the recipes (photo.h)
#define check_settings ((int (*)(const u8*, u32))0x13f1cb8)
#define pack_settings ((u8 * (*)(void))0x13f1ab8)
#define read_setting ((u32 (*)(u32, u32))0x11f37a0)
#define LANGUAGE 0x161
#define TRADITIONAL_CHINESE 6  // its font covers the place where the parts are put together (build.py)
enum { NOT_IN_THE_FLASH = 16, NO_ROOM = 32, OTHER_START = 64, DAMAGED = 128 };
volatile int update_state, update_away, update_traffic;
volatile u32 update_done;
u32 update_from, update_to, update_error, update_offers;
char update_name[NAME_SIZE + 1];
static int asked;
static u32 against, whole, whole_sum, arrived;
static volatile int receiving;  // a part is being looked at: nothing is written meanwhile, for both use the same memory
static int torn;                // writing broke off: the head at STORE says nothing any more
static int replaced;            // a new version was written since the camera was switched on,
static u32 stored;              // and this is its number
static int ours(u32 at) { return at >= STORE && at < STORE + COPY_SIZE && at < STORE + store_bytes(); }
static u8 byte(u32 at) { return ours(at) ? payload[at - STORE] : 255; }
static u32 word(const u8* p) { return p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24; }
// Whether the camera has started what lies at STORE, and with the start that the new version needs. If this interface
// runs from a card, another one may lie there, with a start that cannot load the new version.
static void look(u32 start) {
  against = 0;
  if (read_setting(LANGUAGE, 0) == TRADITIONAL_CHINESE) against |= NO_ROOM;
  if (other_chip() || word_at(HOOK) != NEW_WORD || word_at(BLOCK) != BLOCK_MARK ||
      (!torn && (word_at(STORE) != STORE_MARK || word_at(STORE + 12) != (replaced ? stored : own_version()))))
    against |= NOT_IN_THE_FLASH;
  else if (start && start != word_at(BLOCK + 8)) against |= OTHER_START;
}
static void forget(void) { whole = whole_sum = arrived = 0; }  // the app sends all of it again
static int complete(void) {
  static const u32 none[NAME_WORDS];
  const u32* p = (const u32*)payload;
  if (sum_of(p, whole) != whole_sum || !payload_good() || store_bytes() != whole) return 0;
  update_from = own_version();
  update_to = version_of(p);
  read_name(update_name, behind >= 4 * NAME_WORDS ? p + 4 + p[1] / 4 : none, p[2], update_to);
  update_offers++;
  return 1;
}
static void take_part(const u8* p, u32 size) {
  const u32 all = word(p + 8), sum = word(p + 12), at = word(p + 16), bytes = word(p + 20);
  look(word(p + 4));
  asked = 1;
  if (!bytes) {  // a question, about one file or about any
    if (against || (all && (all != whole || sum != whole_sum))) return;
    update_away = 0;
    if (update_state != LATER) return;
    if (complete()) update_state = OFFERED;
    else {
      forget();
      update_state = NO_UPDATE;
    }
    return;
  }
  if (against || all > COPY_SIZE || all < 64 || all & 3 || at & 4095 || at >= all || bytes & 3 || bytes > all - at ||
      bytes > size - PART_HEAD || (bytes & 4095 && bytes != all - at))
    return;
  if (sum != whole_sum || all != whole) {
    update_state = NO_UPDATE;
    whole = all;
    whole_sum = sum;
    arrived = 0;
  }
  if (update_state) return;
  p += PART_HEAD;
  u32 c = 0;
  for (u32 i = 0; i < bytes; i += 4) c = (c >> 1 | c << 31) + word(p + i);
  if (c != word(p - PART_HEAD + 24)) return;  // the app sees that it is missing and sends it again
  payload = (const u8*)COPY0;
  for (u32 i = 0; i < bytes; i += 4) *(u32*)(u64)(COPY0 + at + i) = word(p + i);
  for (u32 i = at >> 12; i << 12 < at + bytes; i++) arrived |= 1u << i;
  if (arrived != ~0u >> (31 - ((all - 1) >> 12))) return;
  if (complete()) {
    __asm__ volatile("dmb ish");
    update_state = OFFERED;
  } else {
    against |= DAMAGED;
    arrived = 0;
  }
}
// The firmware asks whether a settings file that has arrived is valid (hook_settings_in in entry.S): p = behind its
// head. "No" also ends what the firmware would do with it.
int settings_in(const u8* p, u32 size) {
  if (size < LEAST_SIZE || word(p) != PART_MARK) return check_settings(p, size);
  receiving = 1;
  update_traffic = 1;
  __asm__ volatile("dmb ish");
  if (update_state != WRITING) take_part(p, size);
  __asm__ volatile("dmb ish");
  receiving = 0;
  if (update_state == OFFERED) ((void (*)(int))0x30f8cc8)(2);  // draw_again() in toolkit.h
  return 0;
}
// The firmware packs the settings for a backup (hook_settings_out in entry.S)
u8* settings_out(void) {
  u8* p = pack_settings();
  if (!asked) return p;
  update_traffic = 1;
  const u32 answer[] = {ANSWER_MARK, own_version() | (against | (u32)update_state) << 24, whole_sum, arrived};
  u32 sum = word(p + SUM_AT);
  for (u32 i = 0; i < sizeof answer; i++) {
    u8* z = p + ANSWER_AT + i;
    sum += ((const u8*)answer)[i] - *z;
    *z = ((const u8*)answer)[i];
  }
  *(u32*)(p + SUM_AT) = sum;
  return p;
}
// MENU/OK on the page. From the end, so that the head comes last: if the power goes in between, the sums are wrong and
// the camera starts as Fujifilm made it. The parts are still in memory, so a second try is possible.
static int still_whole(void) {
  return whole && sum_of((const u32*)payload, whole) == whole_sum && payload_good() && store_bytes() == whole;
}
void write_update(void) {
  u32 e = 0;
  update_done = 0;
  update_away = 0;
  __asm__ volatile("dmb ish");
  if (receiving) {  // the state was WRITING too late for this part: whoever pressed sees the page again
    if (update_state == WRITING) update_state = OFFERED;
    return;
  }
  look(0);
  if (against) e = 100 + (against >> 4);
  else if (!still_whole()) {
    e = 297;
    forget();
  }
  const u32 end = STORE + (e ? 0 : whole);
  if (!e) torn = 1;
  for (u32 at = (end - 1) & ~4095u; !e && at >= STORE; at -= 4096) {
    if ((e = unit(at))) e += 200;
    update_done = (end - at) * 100 / (end - STORE);
  }
  if (!e && !all_there(STORE, whole)) e = 299;
  if (!e && !still_whole()) e = 298;
  if (!e) {
    torn = 0;
    replaced = 1;
    stored = word(payload + 12);
  }
  update_error = e;
  update_state = e ? NOT_WRITTEN : WRITTEN;
}
