// Text entry (custom setting, author, file, network ...): one page for all of them. The typed text stands large at the
// left margin, the character to change in the accent colour with a line below it. The keys are plain letters within the
// firmware's own fields, where a finger may look for them too.
#pragma once
static const struct {
  u16 image, first, count;
} KEYS[] = {{0xdd4, 0x2190, 1}, {0xdd5, 0x2192, 1}, {0xdd7, 'A', 26}, {0xdf1, '-', 2}, {0xdf3, '0', 10},
            {0xe91, '_', 1},    {0xe94, 'a', 26},   {0xeae, '!', 12}, {0xeba, '/', 1}, {0xebb, ':', 7},
            {0xec2, '[', 1},    {0xec4, '\\', 3},   {0xec7, '`', 1},  {0xec8, '{', 3}};
#define PAGE_KEYBOARD 29  // its number for the fade (fade.h)
#define TYPED_MAX 80
static u32 keys_at;
static int keyboard_open(void) { return MENU_OPEN && PAGE(OPEN_PAGE) && PAGE(OPEN_PAGE)->kind == 14; }
static ROOMY struct {
  u16 c;
  s16 x;
  u32 colour;
} typed[TYPED_MAX];  // from left to right; the firmware does not draw them in this order
static int typed_count;
// A character, or a part that stays as it is ("FUJIFILM-", "0000.JPG", the points of an address)
static void collect(El* e, int x) {
  const u8* s = plain_string(e);
  const u32 c = rgb(e), colour = c == 0xffffff ? GOLD : locked(c) ? VALUE : BRIGHT;
  do {
    int i = typed_count;
    if (i == TYPED_MAX) return;
    for (; i && typed[i - 1].x > x; i--) typed[i] = typed[i - 1];
    typed[i].c = s && *s ? *s++ : ' ';
    typed[i].x = (s16)x;
    typed[i].colour = colour;
    typed_count++;
  } while (s && *s);
}
static int show_typed(El* e, int h, int visible) {  // returns the width
  int end = typed_count, x = 0;
  while (end && typed[end - 1].c == ' ' && typed[end - 1].colour != GOLD) end--;
  for (int i = 0; i < end;) {
    const u32 id = slot(), colour = typed[i].colour;
    u16* z = slot_text(id);
    int l = 0;
    while (i < end && l < 31 && typed[i].colour == colour) z[l++] = typed[i++].c;
    z[l] = 0;
    int w = text_width(z, h, 0);
    if (visible) {
      draw(text_element(e, id, EDGE + x, 112 - h * 78 / 100, h, colour, 0, 0));
      if (colour == GOLD) draw(box(e, EDGE + x, 119, *z == ' ' ? h * 45 / 100 : w, 2, GOLD, 100));
    }
    x += w;
  }
  return x;
}
static El* keyboard(El* e, int x, int y) {
  const u32 b = e->image & 0xffffff, c = rgb(e);
  if (e->type == 19) collect(e, x);
  if (y < 110) return 0;
  if (y > 440) {
    if (b == 0x615) write_text(e, german() ? "OK  Zeichen setzen" : "OK  Set character", EDGE, y + 2, 22, MUTED, 0, 0);
    if (b == 0x612) write_text(e, german() ? "BACK  Abbrechen" : "BACK  Cancel", RIGHT, y + 2, 22, MUTED, 1, 0);
    return 0;
  }
  fixed_page(PAGE_KEYBOARD);
  keys_at = n;
  if (typed_count) {
    int h = 42;
    while (h > 20 && show_typed(e, h, 0) > RIGHT - EDGE) h -= 2;
    show_typed(e, h, 1);
    typed_count = 0;
  }
  if (e->type == 13 || !b) return 0;  // boxes, the mark
  const int on = !c, h = y < 170 ? on ? 30 : 26 : on ? 42 : 30, cx = x + e->w / 2 - 16, cy = y + e->h / 2 + 7;
  const u32 colour = on ? GOLD : c == 0x3a3733 ? DIM : NORMAL;
  if (b == 0xe93) {  // space
    draw(box(e, cx - 11, cy + 8, 2, 6, colour, 100));
    draw(box(e, cx + 9, cy + 8, 2, 6, colour, 100));
    return box(e, cx - 11, cy + 13, 22, 2, colour, 100);
  }
  if (b == 0x750) {
    write_text(e, german() ? "Fertig" : "Done", 58, 147 - h * 47 / 100, h, colour, 0, 0);
    return 0;
  }
  const u32 id = store_text(b == 0xdd6 ? german() ? "L\xf6schen" : "Delete" : b == 0xe92 ? "Aa@" : " ");
  for (u32 i = 0; i < sizeof(KEYS) / sizeof(KEYS[0]); i++)
    if (b - KEYS[i].image < KEYS[i].count) slot_text(id)[0] = (u16)(KEYS[i].first + b - KEYS[i].image);
  return text_element(e, id, cx, cy - h * 47 / 100, h, colour, 2, 0);
}
