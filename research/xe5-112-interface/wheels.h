// The firmware's other wheels (white balance, movie mode, drive mode) as the same calm list as the films.
#pragma once
#include "film.h"
#include "values.h"
static u32 number_name(u32 b) {  // symbol in the wheel -> name in names.py
  if (b == 0x1d1) return store_text("6.2K 16:9");
  if (b == 0x1d2) return store_text("4K 16:9");
  if (b == 0x1d5) return store_text("FHD 16:9");
  if (b == 0x887) return store_text("Auto");
  if (b == 0xb51) return store_text_n("Strong", 6);
  if (b == 0xb52) return store_text_n("Weak", 4);
  if (b == 0xb30) return store_text_n("Off", 3);
  if (b == 0x886) b = 0xd5e;
  else if (b >= 0x888 && b <= 0x88b) b = 0xd5f + b - 0x888;
  else if (b == 0x1c1) b = 0xd63;
  else if (b >= 0x88c && b <= 0x892) b = 0xd64 + b - 0x88c;
  else if (b == 0x6f0 || b == 0x6f1) b = 0xdbb + b - 0x6f0;
  else if (b >= 0x6f3 && b <= 0x6f6) b = 0xdbd + b - 0x6f3;
  else if (b >= 0x6f7 && b <= 0x6fa) b = 0xe17 + b - 0x6f7;
  return value_name(b);
}
static void wheel_entry(El* e, int k, int middle) {
  if (k < -2 || k > 2) return;
  u32 id = number_name(e->image & 0xffffff);
  if (id) list_entry(e, k, middle, 0, id);
  else {
    El* q = copy(e);
    place(q, LEFT + lx, middle + k * 64 - 18);
    color(q, k ? FAINT : BRIGHT);
    El* i = as_icon(q);
    draw(i ? i : q);
  }
}
static El* white_balance(El* e, int x, int y) {
  film_side = n;
  if (e->type == 80 && x == 475) {
    wheel_entry(e, (y - 220) / 50, FILM_CENTRE);
    return 0;
  }
  if (e->type == 19 || (e->type == 15 && y >= 260)) {
    El* k = copy(e);
    place(k, RIGHT - 250, FILM_CENTRE - 16);
    k->a28 = (k->a28 & 0xffff0000) | 250;
    k->a2c = 2;
    color(k, FAINT);
    return k;
  }  // shift
  return 0;
}
// White balance shift: only the colour field and the values
static El* white_balance_field(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  (void)x;
  (void)y;
  if (e->type == 13 && b == 0) return 0;
  if (b >= 0x896 && b <= 0x8b6) return 0;
  if (e->type == 13 && y == 10 && b) {
    u32 id = number_name(b);
    if (id) {
      draw(text_element(e, id, RIGHT, 13, S_HEAD, FAINT, 1, 0));
      return 0;
    }
  }
  if (e->type == 15 && y == 15) {
    page_title(e, read_text(e));
    return 0;
  }
  if (e->type == 19) {
    El* k = copy(e);
    color(k, BRIGHT);
    k->y += 6;
    return k;
  }
  return e;
}
#define VIDEO_CENTRE 212
static El* movie_mode(El* e, int x, int y) {
  film_side = n;
  u32 b = e->image & 0xffffff;
  int align_right = x >= 430;
  lx = align_right ? RIGHT - LEFT - 170 : 0;
  without_mark = 1;
  if (e->type == 80 && e->w == 86 && b) wheel_entry(e, (y - 175) / 48, VIDEO_CENTRE);
  else if (e->type == 13 && b == 0 && e->w == 100 && rgb(e) == GOLD)
    draw(box(e, LEFT + lx - 17, VIDEO_CENTRE - 17, 4, 34, GOLD, 100));
  lx = without_mark = 0;
  if (e->type == 15 && y == 320) {
    u32 id = read_text(e);
    if (id) draw(text_element(e, id, LEFT, 392, S_TEXT, VALUE, 0, 0));
    return 0;
  }
  if (e->type == 19 && y == 320) {
    El* k = copy(e);
    place(k, RIGHT - 120, 392);
    k->sw = k->sh = k->a40 = S_TEXT;
    k->zx = across(0);
    color(k, VALUE);
    return k;
  }
  return 0;
}
// Drive mode: the list on the left, beside the selected row its choices (up/down, left/right)
static const u16 DRIVE[10] = {0x19b, 0x50c, 0x50f, 0x520, 0x522, 0xb0d, 0xb0e, 0x52c, 0xb0f, 0x73a};
static const char* const DRIVE_NAME[10] = {"Single frame", "Continuous H", "Continuous L",   "ISO BKT", "WB BKT",
                                           "BKT",          "HDR",          "Multi exposure", "Adv.",    "Movie"};
static El* drive_mode(El* e, int x, int y) {
  static int middle, kind, last;
  u32 b = e->image & 0xffffff;
  if (e->type == 13 && b == 0) {
    if (x == 0 && e->w == 60) {
      middle = y;
      last = 0;
    }
    return 0;
  }
  if (e->type == 13 && x == 10) {
    int k = (y - middle) / 40;
    for (int i = 0; i < 10; i++)
      if (DRIVE[i] == b) {
        if (!k) kind = i;
        if (k < -2 || k > 2) return 0;
        const char* s = DRIVE_NAME[i];
        int l = 0;
        while (s[l]) l++;
        list_entry(e, k, FILM_CENTRE, 0, store_text_n(s, l));
      }
    return 0;
  }
  if (e->type == 80 && e->w == 40) {
    if (!last) last = 660 - x;
    El* k = copy(e);
    place(k, RIGHT - 40 - (last - x) / 80 * 50, FILM_CENTRE - 20);
    u32 c = rgb(e);
    color(k, c == 0 ? GOLD : locked(c) || c == 0x7d776d ? DIM : PHOTO_BRIGHT);
    return k;
  }
  if (e->type == 80 && e->w == 420 && (kind == 5 || kind == 6 || kind == 8)) {
    u32 id = read_text(e);
    if (id) draw(text_element(e, id, RIGHT, FILM_CENTRE + 32, S_TEXT, FAINT, 1, 0));
    return 0;
  }
  if (e->type == 15 && y == middle + 40) {
    u32 id = read_text(e);
    if (id) draw(text_element(e, id, RIGHT, FILM_CENTRE + 32, S_TEXT, FAINT, 1, 0));
    return 0;
  }
  return 0;
}
