// Rows of every menu level: name on the left, value or arrow on the right, a gold mark at the selected row. The
// firmware draws names and values one by one and scattered; here they are collected and set as one page: six large
// rows, and longer pages scroll with the selection.
#pragma once
#include "fade.h"
#include "simple.h"
#include "toolkit.h"
#include "values.h"
#define VISIBLE 6  // visible rows
#define PITCH 59   // distance between rows
#define TOP 106    // top of the first row
typedef struct {
  El *n, *w, *w2;
  u32 name;
  u8 mark, off, span;
} Row;  // n, w: elements of the firmware; w2: second part of the value (FHD + 29.97p); span: a distance range
// (1 = from w to w2, 2 = from w on)
static ROOMY Row rows[11];
static int selected = -1, painted = 1, selection, row_count, choices,
           leads_on;  // leads_on: the firmware shows an arrow beside the selected row
static u32 own_row;   // label of the selected row if it is one of ours (simple.h)
static int leaf,
    main_list;  // page on which nothing leads deeper: rows without arrows; choices: a list of choices, not of settings
static int current = -1;  // row of the value that is set now
static int names_late;    // empty names so far: those of paired devices are drawn after the mark of the selected row
static int has_values;    // a list of settings: some rows show a value
static int row_of(int y) {
  int i = (y - 36) / 48;
  return y < 36 ? 0 : i > 10 ? 10 : i;
}
static void list_clear(void) {
  u8* p = (u8*)rows;
  for (u32 i = 0; i < sizeof(rows); i++) p[i] = 0;
  selected = current = -1;
  painted = choices = leads_on = leaf = own_row = names_late = 0;
}
// Plain string: in the element, or as a pointer in place of the text number (for example "WC  0 MG  0")
static const u8* plain_string(El* e) {
  return e->a10 ? (const u8*)(u64)e->a10 : e->image >= 0x100000 && e->image < 0x40000000 ? (const u8*)(u64)e->image : 0;
}
// Text of an element in our capitalization (0 = no text)
static u32 read_text(El* e) {
  static ROOMY u16 z[68];
  int t = 0;
  const u8* a = plain_string(e);
  if (a) {
    for (; *a && t < 66; a++)
      if (*a != ' ' || !t || (z[t - 1] != 'x' && z[t - 1] != '(')) z[t++] = *a == '?' ? 0xb1 : *a;  // 7728x5152(40M)
  } else {
    u32 text_id = e->image;
    if ((text_id >> 24) == 0xff) {
      text_id &= 0xffffff;
      u32 f = text_id - FUNCTION_FIRST;
      if (f >= sizeof(FUNCTION_TEXT) / 2 || !FUNCTION_TEXT[f]) return text_id ? value_name(text_id) : 0;
      text_id = FUNCTION_TEXT[f];
    }  // symbol of a function: the name of the function
    if (IS_OWN(text_id)) return text_id;
    if (!text_id || text_id >= 0x1379) return 0;
    u32 id = simple_name(text_id);
    if (id) return id;
    int l, k = LINES(text_id);
    const char* own = name(NAMES_TEXT, text_id, &l);
    if (own) return store_text_n(own, l);
    if (k < 1) k = 1;
    for (int i = 0; i < k && i < 3; i++) {
      const u16* q = TEXT(text_id, i);
      if (!q) break;
      if (i && t < 66 && t && base_char(z[t - 1]) != '-') z[t++] = ' ';
      while (*q && t < 66) z[t++] = *q++;
    }
  }
  z[t] = 0;
  return capitalize(z, german(), 2);
}
static int is_blank(El* e) {
  const u8* a = plain_string(e);
  if (a) {
    while (*a == ' ') a++;
    return !*a;
  }
  if ((e->image & 0xffffff) == 0) return 1;
  if ((e->image >> 24) || e->image >= 0x1379) return 0;
  const u16* t = TEXT(e->image, 0);
  if (!t) return 1;
  while (*t == ' ' || *t == 0xe120) t++;
  return !*t;
}
// Name of a paired device; a device without one has a row and a question of its own all the same
static u32 device_name(El* e) { return is_blank(e) ? store_text(german() ? "Ohne Namen" : "No name") : read_text(e); }
static void add_name(El* e, int y) {
  if (is_blank(e)) {
    if (!e->a10) names_late = 1;
    if (!e->a10 || !names_late) return;
  }
  Row* z = &rows[row_of(y)];
  z->n = e;
  z->name = device_name(e);
  if (z->name && !text_width(slot_text(z->name), S_ROW, 0)) z->name = 0;  // letters that Geist lacks
  z->off = locked(rgb(e));
  if (rgb(e) == 0) selected = row_of(y);
}
static void add_value(El* e, int y) {
  Row* z = &rows[row_of(y)];
  if (!z->w || is_blank(z->w)) {
    z->w = e;
  } else if (!is_blank(e)) {
    if ((z->w->image >> 24) == 0xff && (e->image >> 24) == 0xff) z->w2 = e;
    else z->w = e;
  }
}
// Value that Geist cannot show (characters from firmware strings): the firmware's element, right-aligned
static El* align_right(El* k, int xr, int field) {
  if ((k->image >> 24) == 0xff) {
    u32 i = k->image & 0xffffff;
    int b = 0;
    if (i && i < 0x1200) b = *(u16*)(u64)(0x68d2c0 + 16 * i + 8);
    if (!b) b = field;
    place(k, xr - b, k->y + k->y2);
    return k;
  }
  place(k, xr - field, k->y + k->y2);
  k->a28 = (k->a28 & 0xffff0000) | (u32)field;
  k->w = field;
  k->a2c = 2;
  return k;
}
// Distance range: "2.0 - 5.0 m", or "from 2.0 m" without an end
static int append(u16* t, int k, const u16* s) {
  while (*s && k < 31) t[k++] = *s++;
  t[k] = 0;
  return k;
}
// Footer: what the keys do, in words like "OK  Set". The firmware sets it in fields 180 wide, each word before the sign
// of its key
static El* foot(El* e, int x) {
  static El* words[4];
  const int i = x / 180 & 3, at = x == 273 ? 0 : i;  // without a first field the second one stands at the margin
  if (!e->op) return 0;
  if (e->type == 15) words[i] = e;
  if (e->w == 176) return box(e, 0, FINDER ? 454 : 434, 640, 46, 0, 100);
  const u32 id = e->type == 13 && words[i] ? value_name(e->image & 0xffffff) : 0;
  if (!id) return 0;
  u16* t = slot_text(id);
  int k = 0;
  while (t[k]) k++;
  append(t, append(t, k, u"  "), slot_text(read_text(words[i])));
  return text_element(e, id,
                      !at       ? EDGE
                      : at == 1 ? 320
                                : RIGHT,
                      FINDER ? 456 : 448, 22, MUTED, at == 1 ? 2 : at != 0, 0);
}
static u32 range_text(u32 from, u32 until) {
  u32 id = until ? slot() : store_text(german() ? "ab " : "from ");
  u16* t = slot_text(id);
  int k = until ? 0 : german() ? 3 : 5;
  k = append(t, k, slot_text(from));
  if (until) k = append(t, append(t, k, u" - "), slot_text(until));
  append(t, k, u" m");
  return id;
}
static int is_off(u32 id) {
  const char* w = german() ? "Aus" : "Off";
  const u16* t = id ? slot_text(id) : u"";
  while (*w && *t == (u8)*w) w++, t++;
  return !*w && !*t;
}
// The firmware's table of the open page: 1 = another page lies behind the row with this text, 2 = the same in a list of
// choices (kind 10) where others are only a value, -1 = the page behind it is empty: also only a value (MF assist)
static int leads(u32 text) {
  const Page* p = PAGE(OPEN_PAGE);
  int found = 0, all = 1;
  if (p && text)
    for (const Item* i = p->items; i->item != END_OF_LIST; i++) {
      const Name* n = &p->names[i - p->items];
      if (!i->page) all &= p->kind != 10;
      else if (n->label == text || n->inner_label == text) found = i->page->items || i->page->more[0] != 7 ? 1 : -1;
    }
  return found > 0 ? 2 - all : found;
}
static void paint_row(Row* z, int y, int bright, int lit) {  // bright: the selected row, lit: drawn in its colours
  El* m = z->n ? z->n : z->w;
  u32 c = lit ? BRIGHT : z->off ? DIM : NORMAL, cw = lit ? GOLD : z->off ? DIM : VALUE;
  int xr = RIGHT;
  u32 what = z->n ? z->n->image : 0;
  int on = leads(what);
  if (!z->w || is_blank(z->w)) {
    int end = is_off(z->name) || what == 0xa54 || what == 0xa55 || (bright && !leads_on && !main_list && !has_values);
    int color_row = what == ACCENT_LABEL;
    if (!color_row && (on > 0 || (!on && !choices && !leaf && !end)))
      draw(icon_element(m, ICON_NEXT, RIGHT - 22, y + 4, 28, cw));
    if (!color_row) xr -= 40;
    u32 film = choices ? 0 : color_row ? store_text(ACCENTS[accent_number].names[!german()]) : dial_film(what);
    if (film) xr -= fit_text(m, film, xr, y + 5, S_VALUE, 280, cw, 1, 0) + 24;
  }  // no value: another page lies behind it
  else {
    u32 id = read_text(z->w), b = (z->w->image >> 24) == 0xff ? z->w->image & 0xffffff : 0;
    if (id && z->span) id = range_text(id, z->w2 && z->span == 1 ? read_text(z->w2) : 0);
    else if (id && z->w2) {
      u16* t = slot_text(id);
      u32 i2 = read_text(z->w2);
      if (i2) {
        const u16* q = slot_text(i2);
        int k = 0;
        while (t[k]) k++;
        if (k < 16) {
          t[k++] = ' ';
          while (*q && k < 31) t[k++] = *q++;
          t[k] = 0;
        }
      }
    }
    if (on == 2 && !choices) {
      draw(icon_element(m, ICON_NEXT, RIGHT - 22, y + 4, 28, cw));
      xr -= 34;
    }  // a choice with a page of its own, for example face detection
    if (id && text_width(slot_text(id), S_VALUE, 0)) xr -= fit_text(m, id, xr, y + 5, S_VALUE, 280, cw, 1, 0) + 24;
    else {
      El* k = copy(z->w);
      color(k, cw);
      k->y = y + (b ? 0 : 5);
      k->y2 = 0;
      if (!b) k->sw = k->sh = k->a40 = S_VALUE;
      if (b) k->y = y + 18 - *(u16*)(u64)(0x68d2ca + 16 * b) / 2;
      k = align_right(k, RIGHT, b ? 90 : 240);
      El* i = as_icon(k);
      if (i && b == 0x193) place(i, RIGHT - 25, y + 4);  // Bluetooth, in a field of 150
      draw(i ? i : k);
      xr -= b ? 70 : 180;
    }
  }
  if (z->name) {
    int b = fit_text(m, z->name, LEFT, y, S_ROW, xr - LEFT - (z->mark ? 46 : 0), c, 0, 0);
    if (z->mark) {
      char t[4] = "FS1";
      t[2] += z->mark - 1;
      write_text(m, t, LEFT + b + 12, y + 13, 20, lit ? GOLD : DIM, 0, 0);
    }
  } else if (z->n) {
    El* k = camera_text(z->n, LEFT, y + 4, c);
    El* i = as_icon(k);
    draw(i ? i : k);
  }
}
// Screen position of a row (the firmware's number), -1 = not visible now
static int row_y(int i) {
  int n = 0, w = -1, q = -1;
  for (int k = 0; k < 11; k++)
    if (rows[k].n) {
      if (k == selected) w = n;
      if (k == i) q = n;
      n++;
    }
  int from = 0;
  if (n > VISIBLE) {
    from = w - 3;
    if (from > n - VISIBLE) from = n - VISIBLE;
    if (from < 0) from = 0;
  }
  q -= from;
  return q < 0 || q >= VISIBLE ? -1 : TOP + q * PITCH;
}
static void dot(El* m, int x, int y, int d, u32 c) { draw(image(m, IMAGE_DOT, x, y, (d * 8 + 4) / 9, d, c)); }
static int just_left = -1;  // row that the mark has just left
// Gold dot at the value that is set now; in front of the black that takes away the mark there
static void value_dot(El* m, int i) {
  int y = i == selected ? -1 : row_y(i);
  if (y < 0) return;
  fresh = i == just_left;
  dot(m, LEFT - 19, y + 13, 9, GOLD);
  fresh = 0;
}
static void page_title(El*, u32), page_dots(El*);
static void paint_list(u32 page) {
  static Selection row, top;
  if (painted) return;
  painted = 1;
  u8 r[11];
  int n = 0, w = -1;
  for (int i = 0; i < 11; i++)
    if (rows[i].n) {
      if (i == selected) w = n;
      r[n++] = i;
    }
  if (!n) return;
  int from = 0;
  if (n > VISIBLE) {
    from = w - 3;
    if (from > n - VISIBLE) from = n - VISIBLE;
    if (from < 0) from = 0;
  }
  row_count = n;
  if (w >= 0) selection = w;
  own_row = w >= 0 && IS_OWN(rows[r[w]].n->image) ? rows[r[w]].n->image : 0;
  int ranges = 0;  // AF range: only a range of its own (after "Off") leads deeper
  has_values = 0;
  for (int i = 0; i < n; i++)
    if (rows[r[i]].w) has_values = 1;  // settings have a place for a value, choices have none
  leaf = w >= 0 && !leads_on && !main_list && (!has_values || names_late);
  for (int i = 0; i < n; i++) ranges |= rows[r[i]].span;
  if (ranges) leaf = 1;
  El* m = rows[r[0]].n;
  int before = selected_before(&row, w, page), top_before = selected_before(&top, from, page);
  if (top_before >= 0) {  // the rows roll up or down, under the title; the mark stays, and with it the colours
    if (changing) changing = ROLL;
    roll = (from - top_before) * PITCH * SCREEN_H / 480;
    fresh = 1;
    for (int k = 0; k < n; k++)
      if (k >= (from < top_before ? from : top_before) && k < (from < top_before ? top_before : from) + VISIBLE)
        paint_row(&rows[r[k]], TOP + (k - from) * PITCH, k == w, k == w);
    fresh = 2;
    draw(box(m, 0, 0, 640, TOP - 6, 0, 100));
    draw(box(m, 0, TOP + VISIBLE * PITCH - 8, 640, 28, 0, 100));
    page_title(m, 0);
    if (main_list) page_dots(m);
    fresh = 0;
  } else
    for (int k = from; k < from + VISIBLE && k < n; k++) {
      int y = TOP + (k - from) * PITCH, turns = before >= 0 && (k == w || k == before);
      if (turns) {
        paint_row(&rows[r[k]], y, k == w, k != w);
        fresh = 1;
        draw(box(m, LEFT - 4, y - 4, 640 - LEFT - 12, PITCH - 6, 0, 100));
      }
      paint_row(&rows[r[k]], y, k == w, k == w);
      fresh = 0;
    }
  if (w >= 0) {
    if (before >= 0 && top_before < 0 && before >= from && before < from + VISIBLE) {
      int y = TOP + (before - from) * PITCH + 4;
      draw(box(m, LEFT - 17, y, 4, 27, GOLD, 100));
      fresh = 1;
      draw(box(m, LEFT - 17, y, 4, 27, 0, 100));
    }
    draw(box(m, LEFT - 17, TOP + (w - from) * PITCH + 4, 4, 27, GOLD, 100));
    fresh = 0;
  }
  just_left = before >= 0 && before < n && top_before < 0 ? r[before] : -1;
  if (current >= 0) value_dot(m, current);
  if (n > VISIBLE) {
    int h = VISIBLE * PITCH - 26, g = h * VISIBLE / n;
    draw(box(m, 633, TOP + 4, 2, h, DIM, 55));
    draw(box(m, 633, TOP + 4 + (h - g) * from / (n - VISIBLE), 2, g, MUTED, 100));
  }
}  // there are more rows
