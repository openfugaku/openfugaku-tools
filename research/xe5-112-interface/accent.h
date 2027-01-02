// The accent colour and the choice of the menu. The camera keeps both itself: they lie in one of its settings that the
// X-E5 has no use for, that of the small display on top of other models. So they outlast switching off, and a reset of
// the settings also resets them.
#pragma once
#include "toolkit.h"
#define KEEP_SETTING 41                              // UI_SETP_DOTLCD_POWOFF_SUB_DISPLAY_SELECT_TOP_STILL, one byte
#define read_setting ((u32 (*)(u32, u32))0x11f37a0)  // firmware: value of a setting as it is stored
#define write_setting ((u32 (*)(u32, u32, u32))0x11f3778)
#define KEPT 0xa0  // upper half of the byte once we have written it; then 8 = the full menu, 0-7 the colour
static const struct {
  u32 color;
  const char* names[2];
} ACCENTS[] = {{GOLD, {"Gold", "Gold"}},         {0xd8432f, {"Rot", "Red"}},   {0xe08a3c, {"Orange", "Orange"}},
               {0x8fae7c, {"Gr\374n", "Green"}}, {0x7fa6cf, {"Blau", "Blue"}}, {0xf3ead6, {"Wei\337", "White"}}};
static const char* const ACCENT_NAME[2] = {"Akzentfarbe", "Accent color"};
#define ACCENT_COUNT (sizeof(ACCENTS) / sizeof(ACCENTS[0]))
static u32 accent_number;
static int want_simple = 1;
static void load_choices(void) {
  u32 v = read_setting(KEEP_SETTING, 0), i = v & 7;
  if ((v & 0xf0) != KEPT || i >= ACCENT_COUNT) return;
  want_simple = !(v & 8);
  accent_number = i;
  accent = ACCENTS[i].color;
}
static void keep_choices(void) { write_setting(KEEP_SETTING, KEPT | !want_simple << 3 | accent_number, 0); }
static void next_accent(void) {
  accent_number = (accent_number + 1) % ACCENT_COUNT;
  accent = ACCENTS[accent_number].color;
  keep_choices();
}
