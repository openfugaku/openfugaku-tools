// Words instead of symbols: names by image number (names.py) and symbol characters inside texts.
#pragma once
#include "toolkit.h"
typedef struct {
  u16 from, count;
  const char* text;
} Range;
typedef struct {
  u32 text;
  const char* words;
} Hint;  // our own words for an explanation of the firmware
#include "names.generated.h"
static int german(void);
// Entry of an image number; its length in *l, 0 = no name
static const char* name(const Range* t, u32 b, int* l) {
  for (; t->text; t++) {
    if (b < t->from || b >= (u32)t->from + t->count) continue;
    const char* p = t->text;
    for (u32 i = t->from; i < b; p++)
      if (*p == '\n') i++;
    int n = 0;
    while (p[n] && p[n] != '\n') n++;
    *l = n;
    return n ? p : 0;
  }
  return 0;
}
// Puts text (l characters) into a free slot, translated on a German camera (whole word, or word + rest)
static u32 store_text_n(const char* s, int l) {
  u32 id = slot();
  u16* z = slot_text(id);
  int j = 0;
  if (german())
    for (const char* p = GERMAN; *p;) {
      int k = 0;
      while (k < l && p[k] == s[k] && p[k] != '=') k++;
      int matches = p[k] == '=' && (k == l || s[k] == ' ');
      while (*p && *p != '=' && *p != '\n') p++;
      if (*p == '=') p++;
      if (matches) {
        for (; *p && *p != '\n' && j < 32;) z[j++] = (u8)*p++;
        s += k;
        l -= k;
        break;
      }
      while (*p && *p != '\n') p++;
      if (*p) p++;
    }
  for (int i = 0; i < l && j < 32; i++) z[j++] = (u8)s[i];
  z[j] = 0;
  return id;
}
static u32 value_name(u32 b) {
  int l;
  const char* s = name(NAMES_MENU, b, &l);
  return s ? store_text_n(s, l) : 0;
}
// Symbol characters in choice lists: image size and aspect ratio
static const struct {
  u16 z;
  char t[12];
} SYMBOLS[] = {{0xf704, "English"},
               {0xf705, "Fran\347ais"},
               {0xf706, "Deutsch"},
               {0xf707, "Espa\361ol"},
               {0xf70c, "Portugu\352s"},
               {0xf708, "Italiano"},
               {0xf70b, "Nederlands"},
               {0xf056, "L"},
               {0xf057, "M"},
               {0xf058, "S"},
               {0xf060, "16:9"},
               {0xf061, "4:3"},
               {0xf062, "3:2"},
               {0xf1f3, "1:1"},
               {0xf32e, "5:4"},
               {0xf36e, "MS "},
               {0xf36a, "EF "},
               {0xf36f, "ES "},
               {0xf451, "instax "},
               {0xf05a, "RAW"},
               {0xf318, "S.S."}};
static const char* symbol_name(u32 c) {
  for (u32 i = 0; i < sizeof(SYMBOLS) / sizeof(SYMBOLS[0]); i++)
    if (SYMBOLS[i].z == c) return SYMBOLS[i].t;
  return 0;
}
