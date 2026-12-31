// What decides whether the interface is there at all. The drawing code, type, icons and texts are a second, packed
// piece of the interface. The start on the camera puts it at SLOT (install/piece.S); it is checked and unpacked before
// the first word of the firmware's later parts is changed. If it is missing, damaged or from another version, nothing
// is changed, and everything that the start has already changed leads on to the firmware: the camera shows Fujifilm's
// own interface. Never a mixture of both.
#include "core.h"
#ifndef INSTALL
#include "menu.generated.h"
extern u32 menu_pages[COPIES][14];  // our copies of three pages and of the list of categories (simple.h)
extern u64 root_items[][2];
#endif
extern u8 data_end[], more_end[];
int unpack(const u8* packed);
extern int splash_on;
int planes_held;  // pictures for which the live picture waited (hook_planes in entry.S)
int data_state;   // 1 = all there, 0 = not yet, -1 = off; every entry asks it (entry.S)
#ifdef INLINE
extern const u8 data_packed[];
static int find_and_unpack(void) { return unpack(data_packed); }
static void switch_on(void) {}
static void switch_off(void) {}
#else
extern const u32 SLOT[], piece[4];  // piece: mark, size and sum of the one that belongs to this code (build.py)
static int find_and_unpack(void) {
  u32 sum = 0;
  for (u32 i = 0; i < 4; i++)
    if (((volatile u32*)SLOT)[i] != ((volatile const u32*)piece)[i]) return 0;
  for (u32 i = 4; i < 4 + SLOT[1] / 4; i++) sum = (sum >> 1 | sum << 31) + SLOT[i];
  return sum == SLOT[2] && unpack((const u8*)(SLOT + 4));
}
static void switch_on(void) {
  for (u32 i = 0; i < COPIES; i++) root_items[i][1] = (u64)menu_pages[i];
}
static void set(u64 at, u32 value) {
  if (*(volatile u32*)at != value) *(volatile u32*)at = value;
}
TakenImage taken_images[TAKEN_IMAGES];
#ifdef SMALL_CARD
extern const u32 overlay_words[OVERLAY_WORDS][3];
#define PALETTES 0x6543c10  // the three palettes that build.py changes lie in 0x400 bytes
#endif
// Our tables get the contents of the firmware's again, for data that something has overwritten while the camera was
// running. At the start they still have them, and the colours are not in memory yet.
static void switch_off(void) {
  for (u32 i = 0; i < SIMPLE_PAGES; i++) {
    if (i < COPIES)
      for (u32 k = 0; k < 14; k++) set((u64)&menu_pages[i][k], ((const u32*)(u64)STOCK_PAGES[i])[k]);
    else
      for (u32 k = 0; k < 2; k++) set(STOCK_PAGES[i] + 0x20 + 8 * k, STOCK_LISTS[i][k]);
  }
  for (u32 k = 0; k < STOCK_ROOT_WORDS; k++) set((u64)root_items + 4 * k, ((const u32*)STOCK_ROOT)[k]);
  for (u32 i = 0; i < TAKEN_IMAGES; i++)
    if (taken_images[i].entry) {
      taken_images[i].entry[0] = taken_images[i].size;
      taken_images[i].entry[1] = taken_images[i].place;
    }
#ifdef SMALL_CARD
  // The colours of the menu; hooks lead on to the firmware by themselves
  for (u32 i = 0; i < OVERLAY_WORDS; i++) {
    const u32* w = overlay_words[i];
    if (w[0] - PALETTES < 0x400 && *(volatile u32*)(u64)w[0] == w[2]) set(w[0], w[1]);
  }
#endif
}
// While the interface is off, the firmware gets its own page instead of our copy of it.
u64 stock_page(u64 page) {
  u64 i = (page - (u64)menu_pages) / sizeof menu_pages[0];
  return i < COPIES ? STOCK_PAGES[i] : page;
}
#endif
static void decide(void) {
  static int tries, was_on;
  data_state = 0;
  if (tries++ < 20) data_state = find_and_unpack();
  if (data_state) {
    switch_on();
    was_on = 1;
    return;
  }
  data_state = -1;
  splash_on = 0;
  if (was_on) switch_off();
}
// Called while drawing: 1 = all there. The last four bytes of the data in each of their two places are a marker: if one
// is missing, the place was overwritten and is filled again.
int ensure_data(void) {
  if (data_state < 0) return 0;
  if (!data_state || ((volatile u32*)data_end)[-1] != 0x46555245 || ((volatile u32*)more_end)[-1] != 0x46555245)
    decide();
  return data_state > 0;
}
// Called when the firmware has loaded its second program part, long before the first drawing (hook_module in entry.S)
int data_at_start(void) {
  if (!data_state) decide();
  return data_state > 0;
}
