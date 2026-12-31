// The firmware's other wheels (white balance, movie mode, drive mode) as the same calm list as the films.
#pragma once
#include "film.h"
#include "values.h"
static u32 number_name(u32 b) {  // symbol in the wheel -> name in names.py
  if (b == 0x1d1) return store_text("6.2K 16:9");
  if (b == 0x1d2) return store_text("4K 16:9");
  if (b == 0x1d5) return store_text("FHD 16:9");
  if (b == 0x704) return store_text("DCI 17:9");
  if (b == 0x705) return store_text("FHD 9:16");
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
// White balance shift: the colour field, and red and blue as two values like those of the display colour
static El* frame(El* e, int x, int y, int w, int h, int line, u32 c) {
  draw(box(e, x, y, w, line, c, 100));
  draw(box(e, x, y + h - line, w, line, c, 100));
  draw(box(e, x, y + line, line, h - 2 * line, c, 100));
  return box(e, x + w - line, y + line, line, h - 2 * line, c, 100);
}
static void shift_value(El* e, const char* name, int v, int x) {
  char t[3] = {v < 0 ? '-' : '+', (char)('0' + (v < 0 ? -v : v)), 0};
  write_text(e, name, x, FILM_CENTRE - 64, S_TEXT, FAINT, 0, 0);
  write_text(e, v ? t : "0", x, FILM_CENTRE - 22, 46, PHOTO_BRIGHT, 0, 0);
}
static El* white_balance_field(El* e, int x, int y) {
  film_side = n;
  u32 b = e->image & 0xffffff;
  if (b == 0x893) {
    El* k = copy(e);
    place(k, RIGHT - 300, y);
    draw(k);
    return box(e, RIGHT - 300, y, 300, 300, 0, 35);  // its colours are only a hint; pictures have no opacity
  }
  if (e->type == 13 && b == 0x894) {  // the mark: one step is 15 wide
    shift_value(e, "R", (x - 446) / 15, EDGE);
    shift_value(e, "B", (212 - y) / 15, EDGE + 110);
    return frame(e, x + RIGHT - 606, y - 2, 20, 20, 3, GOLD);
  }
  if (e->type == 13 && y == 10 && b) {
    u32 id = number_name(b);
    if (id) draw(text_element(e, id, RIGHT, HEAD_TOP(S_HEAD) - 12, S_HEAD, FAINT, 1, 0));
  }
  if (e->type == 15 && y == 15) page_title(e, read_text(e));
  return 0;
}
// Colour temperature: one large number, the digit to change is gold, the ones it can become stand above and below it
static El* kelvin(El* e, int x, int y) {
  film_side = n;
  if (e->type == 15 && y == 15) page_title(e, read_text(e));
  if (x == 470) write_text(e, "K", LEFT + 154, FILM_CENTRE - 22, 46, FAINT, 0, 0);
  if (e->type != 80) return 0;
  int k = (y - 344) / 48, h = k ? 30 : 46;
  El* d = text_element(e, read_text(e), LEFT + 14 + (x - 188) * 27 / 56 + (x > 350 ? 13 : 0),
                       FILM_CENTRE + k * 64 - h * 47 / 100, h, k || rgb(e) ? PHOTO_BRIGHT : GOLD, 2, 0);
  if (k) d->op = 66;
  draw(d);
  return 0;
}
#define VIDEO_CENTRE 226
// Movie mode, and slow motion: what is recorded, how fast, how fast it plays
static El* movie_mode(El* e, int x, int y) {
  film_side = n;
  u32 b = e->image & 0xffffff;
  lx = x >= 420 ? RIGHT - LEFT - 170 : x >= 230 ? 200 : 0;
  without_mark = 1;
  if (b && e->h == 32) wheel_entry(e, (y - 175) / 48, VIDEO_CENTRE);
  else if (e->type == 13 && b == 0 && e->w >= 100 && rgb(e) == GOLD)
    draw(box(e, LEFT + lx - 17, VIDEO_CENTRE - 17, 4, 34, GOLD, 100));
  lx = without_mark = 0;
  if (e->type == 15 && y >= 320 && y < 330) {
    u32 id = read_text(e);
    if (id) draw(text_element(e, id, EDGE, 392, S_TEXT, VALUE, 0, 0));
    return 0;
  }
  if (e->type == 19) {
    El* k = copy(e);
    place(k, RIGHT - 120, 392);
    k->sw = k->sh = k->a40 = S_TEXT;
    k->zx = across(0);
    color(k, VALUE);
    return k;
  }
  return 0;
}
// Where and how movies are recorded: medium, format, data rate
static El* movie_format(El* e, int x, int y) {
  film_side = n;
  u32 b = e->image & 0xffffff;
  int column = x < 200 ? 0 : x < 460 ? 120 : 460, k = (y - 184) / 48;
  if (e->type == 13 && !b && rgb(e) == GOLD && e->w > 60)
    draw(box(e, LEFT + column - 17, VIDEO_CENTRE - 17, 4, 34, GOLD, 100));
  if (e->type == 80 && y > 80 && y < 300) {
    u32 id = read_text(e);
    int h = k ? 26 : 34;
    if (id)
      draw(text_element(e, id, LEFT + column, VIDEO_CENTRE + k * 56 - h * 47 / 100, h, k ? FAINT : PHOTO_BRIGHT, 0, 0));
  }
  if ((e->type == 15 || e->type == 19) && y >= 350) {
    u32 id = read_text(e);
    if (id)
      fit_text(e, id,
               x == 460   ? RIGHT - 74
               : x == 553 ? RIGHT
                          : EDGE,
               y < 370 ? 370 : 410, S_TEXT, 520, y < 370 ? VALUE : MUTED, x >= 460, 0);
  }
  return 0;
}
// Date and time: the order of the date as a list on the left, the numbers in one line
static El* date_and_time(El* e, int x, int y) {
  film_side = n;
  u32 b = e->image & 0xffffff;
  int k = (y - 236) / 48, order = x < 100, h = k ? 26 : 32, line = VIDEO_CENTRE + k * 56 - h * 47 / 100;
  if (e->type == 14) return 0;
  if (e->type == 13) {
    if (!b && rgb(e) == GOLD && e->w > 6)
      draw(order ? box(e, LEFT - 17, VIDEO_CENTRE - 17, 4, 34, GOLD, 100)
                 : box(e, x > 560 ? RIGHT - 54 : x + 6, VIDEO_CENTRE + 24, x > 560 ? 54 : e->w - 12, 3, GOLD, 100));
    if (b == 0x1cb || b == 0x1cc) write_text(e, b == 0x1cb ? ":" : ".", x + 3, line, 32, FAINT, 2, 0);
    return 0;
  }
  u32 id = read_text(e);
  if (!id) return 0;
  if (y < 100)
    draw(text_element(e, city(id), x < 200 ? RIGHT : EDGE, 440, S_TEXT, MUTED, x < 200, 0));  // time zone, city
  else if (order) draw(text_element(e, id, LEFT, line, h, k ? FAINT : PHOTO_BRIGHT, 0, 0));
  else
    draw(text_element(e, id, x > 560 ? RIGHT : x + (e->a28 & 0xffff) / 2, line, h, k ? FAINT : PHOTO_BRIGHT,
                      x > 560 ? 1 : 2, 0));
  return 0;
}
// Digital teleconverter: three choices, the selected one in the middle
static El* teleconverter(El* e, int x, int y) {
  static int middle;
  film_side = n;
  if (e->type == 13 && x == 470 && e->h == 44) middle = y + 2;
  if (e->type == 80 && x == 475) wheel_entry(e, (y - middle) / 50, FILM_CENTRE);
  return 0;
}
// Functions of a flash: which flash, its mode and up to six fields with a name each
static int flash_at;
static int flash_on(void) { return flash_at && n - flash_at < 40; }
static El* flash(El* e, int x, int y) {
  flash_at = n;
  u32 b = e->image & 0xffffff;
  if (y > 440) return foot(e, x);
  if (e->type == 14) return b == 0x90d ? box(e, 0, 0, 640, 480, 0, 100) : 0;
  if (e->type == 13 && !b)
    return rgb(e) == GOLD && e->w == 6 ? box(e, x - (x < 100 ? 82 : 60), y + e->h / 2 - 13, 4, 26, GOLD, 100) : 0;
  if (e->type == 15) {
    u32 id = read_text(e);
    if (id && y == 68) page_title(e, id);
    if (id && y == 15)
      draw(text_element(e, id, RIGHT, HEAD_TOP(S_HEAD), S_HEAD, MUTED, 1, 0));  // name of the selected field
    return 0;
  }
  if (b == 0xd42) return write_text(e, german() ? "Aus" : "Off", EDGE, y + 2, S_VALUE, BRIGHT, 0, 0), (El*)0;
  if (e->type == 13 && b >= 0x16c && b <= 0x16f)
    return write_text(e,
                      b == 0x16c   ? "TTL"
                      : b == 0x16e ? "Zoom"
                      : b == 0x16f ? german() ? "Winkel" : "Angle"
                                   : "",
                      x < 200 ? EDGE : 330, y, S_TEXT, DIM, 0, 0),
           (El*)0;
  El* k = copy(e);
  place(k, x < 370 ? x - 73 : x - 48, y);
  u32 c = rgb(e);
  color(k, !c ? BRIGHT : locked(c) ? DIM : NORMAL);
  return k;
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
