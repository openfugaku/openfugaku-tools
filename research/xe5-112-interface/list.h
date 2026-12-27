// Rows of every menu level: name on the left, value or arrow on the right, a gold mark at the selected row. The
// firmware draws names and values one by one and scattered; here they are collected and set as one page: six large
// rows, and longer pages scroll with the selection.
#pragma once
#include "toolkit.h"
#include "values.h"
#define VISIBLE 6  // visible rows
#define PITCH 62   // distance between rows
#define TOP 74     // top of the first row
typedef struct {
  El *n, *w, *w2;
  u32 name;
  u8 mark, off;
} Row;  // n, w: elements of the firmware; w2: second part of the value (FHD + 29.97p)
static Row rows[11];
static int selected = -1, painted = 1, selection, row_count, choices,
           leads_on;  // leads_on: the firmware shows an arrow beside the selected row
static int deeper;    // choice window: another page lies behind the selected choice
static int leaf,
    main_list;  // page on which nothing leads deeper: rows without arrows; choices: a list of choices, not of settings
static int row_of(int y) {
  int i = (y - 36) / 48;
  return y < 36 ? 0 : i > 10 ? 10 : i;
}
static void list_clear(void) {
  u8* p = (u8*)rows;
  for (u32 i = 0; i < sizeof(rows); i++) p[i] = 0;
  selected = -1;
  painted = choices = leads_on = leaf = 0;
}
// Plain string: in the element, or as a pointer in place of the text number (for example "WC  0 MG  0")
static const u8* plain_string(El* e) {
  return e->a10 ? (const u8*)(u64)e->a10 : e->image >= 0x100000 && e->image < 0x40000000 ? (const u8*)(u64)e->image : 0;
}
// Text of an element in our capitalization (0 = no text)
static u32 read_text(El* e) {
  static u16 z[68];
  int t = 0;
  const u8* a = plain_string(e);
  if (a) {
    while (a[t] && t < 66) {
      z[t] = a[t] == '?' ? 0xb1 : a[t];
      t++;
    }
  } else {
    if ((e->image >> 24) == 0xff) return e->image & 0xffffff ? value_name(e->image & 0xffffff) : 0;
    if (!e->image || e->image >= 0x1379) return 0;
    int k = LINES(e->image);
    if (k < 1) k = 1;
    for (int i = 0; i < k && i < 3; i++) {
      const u16* q = TEXT(e->image, i);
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
static void add_name(El* e, int y) {
  if (is_blank(e)) return;
  Row* z = &rows[row_of(y)];
  z->n = e;
  z->name = read_text(e);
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
    if (!b || b > field) b = field;
    place(k, xr - b, k->y + k->y2);
    return k;
  }
  place(k, xr - field, k->y + k->y2);
  k->a28 = (k->a28 & 0xffff0000) | (u32)field;
  k->w = field;
  k->a2c = 2;
  return k;
}
static void paint_row(Row* z, int y, int bright) {
  El* m = z->n ? z->n : z->w;
  u32 c = bright ? BRIGHT : z->off ? DIM : NORMAL, cw = bright ? GOLD : z->off ? DIM : VALUE;
  int xr = RIGHT;
  if (bright) draw(box(m, LEFT - 17, y + 4, 4, 27, GOLD, 100));
  if (!z->w || is_blank(z->w)) {
    int on = z->n && z->n->image == 0x1362;
    if (on && bright) deeper = 1;
    if ((!choices && !leaf) || on) draw(icon_element(m, ICON_NEXT, RIGHT - 22, y + 4, 28, bright ? GOLD : VALUE));
    xr -= 40;
  }  // no value: another page lies behind it
  else {
    u32 id = read_text(z->w), b = (z->w->image >> 24) == 0xff ? z->w->image & 0xffffff : 0;
    if (id && z->w2) {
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
    if (z->w->image == 0x1364) {
      draw(icon_element(m, ICON_NEXT, RIGHT - 22, y + 4, 28, cw));
      xr -= 34;
    }  // FS recipe On: the recipe lies behind it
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
      draw(i ? i : k);
      xr -= b ? 70 : 180;
    }
  }
  if (z->name) {
    int b = fit_text(m, z->name, LEFT, y, S_ROW, xr - LEFT - (z->mark ? 46 : 0), c, 0, 0);
    if (z->mark) {
      char t[4] = "FS1";
      t[2] += z->mark - 1;
      write_text(m, t, LEFT + b + 12, y + 13, 20, bright ? GOLD : DIM, 0, 0);
    }
  } else if (z->n) {
    El* k = copy(z->n);
    place(k, LEFT, y);
    k->sw = k->sh = k->a40 = S_ROW;
    k->a28 = (k->a28 & 0xffff0000) | 440;
    color(k, c);
    El* i = as_icon(k);
    draw(i ? i : k);
  }
}
static void paint_list(void) {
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
  leaf = w >= 0 && !leads_on && !main_list;
  for (int i = 0; i < n && leaf; i++)
    if (rows[r[i]].w && !is_blank(rows[r[i]].w)) leaf = 0;
  El* m = rows[r[0]].n;
  for (int k = 0; k < VISIBLE && k < n; k++) paint_row(&rows[r[k + from]], TOP + k * PITCH, k + from == w);
  if (n > VISIBLE) {
    int h = VISIBLE * PITCH - 26, g = h * VISIBLE / n;
    draw(box(m, 633, TOP + 4, 2, h, DIM, 55));
    draw(box(m, 633, TOP + 4 + (h - g) * from / (n - VISIBLE), 2, g, MUTED, 100));
  }
}  // there are more rows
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
