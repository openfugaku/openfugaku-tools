// Quick menu (Q): 16, 12, 8 or 4 fields without tiles, name quiet, value large; the selected field has the gold mark.
// The pages where its fields are chosen look the same, with names only. The keys are not explained: 524 = in movie
// mode.
#pragma once
#define SCENE_QUICK_MOVIE 524
#include "change.h"
#include "toolkit.h"
#include "values.h"
static int digits(El*, char*);
static u16 named;  // fields whose name is already in this picture
static void field_text(El* e, u32 id, int x, int y, int h, u32 c, int bold) {
  El* k = text_element(e, id, x, y, h, c, 0, bold);
  k->a28 = (u32)h << 16 | 128;
  draw(k);
  text_bold = 0;
}
static El* quick_menu(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  int s = e->w == 150 || e->w == 220 ? x / 200 * 2 : x / 160,  // four fields: two large ones in a row
      z = (y - 84) / 87, x0 = LEFT + s * 146, y0 = y + 8, choosing = b - 0xecc < 45;
  if (e->type == 14 && e->w == 640) {
    named = 0;
    return box(e, 0, 0, 640, 480, 0, 100);
  }
  if (e->type == 14 && (e->w == 160 || e->w == 220)) return box(e, x0 - 17, y0 + 37, 3, 20, GOLD, 100);
  if (b == 0xbbf) return 0;  // "ISO": already part of the value
  if (e->type == 2) {        // movie mode: shutter speed, aperture and colour temperature are numbers
    char t[24] = "f/";
    int l = s < 4 && z ? digits(e, t + 2) : 0, number = t[2] != 'A';
    if (!l) return 0;
    if (s == 3 && number) t[l + 2] = ' ', t[l + 3] = 'K', t[l + 4] = 0;
    field_text(e, store_text(!number ? "Auto" : t + 2 * (s != 0)), x0, y0 - 20, 32, locked(rgb(e)) ? DIM : BRIGHT, 0);
    return 0;
  }
  if ((e->image >> 24) != 0xff || !b || s < 0 || s > 3 || z < 0 || z > 3) return 0;
  if (e->h == 22) y0 -= 27;  // the small signs of those three stand lower than the tiles
  int l;
  const char* t = name(NAMES_TILE, b, &l);
  u32 c = locked(rgb(e)) ? DIM : choosing && rgb(e) ? MUTED : BRIGHT;
  if (!t) {
    El* k = copy(e);
    place(k, x0 - (k->w - 72) / 2, y0 + 28);
    color(k, c);
    return k;
  }  // an unknown symbol stays
  int w = 0;
  while (w < l && t[w] != '\t') w++;
  if (w && !(named >> (4 * z + s) & 1)) {
    named |= 1 << (4 * z + s);
    field_text(e, store_text_n(t, w), x0, y0 + 8, S_FIELD, c == DIM ? DIM : MUTED, 0);
  }
  if (w + 1 < l) {
    u32 id = store_text_n(t + w + 1, l - w - 1);
    int h = choosing ? 26 : 32;
    while (h > 20 && text_width(slot_text(id), h, 0) > 130) h--;
    field_text(e, id, x0, y0 + 29 + (32 - h) * 78 / 100, h, c, 0);
  }
  return 0;
}
