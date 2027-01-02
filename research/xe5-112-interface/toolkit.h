// Shared tools: colours, copies of elements, our own texts, measuring.
// Three coordinate spaces: depending on the screen the firmware works in 640 x 480 or 720 x 480 and stretches to the
// real pixels while drawing (LCD 720 x 480, viewfinder 1024 x 768). Our own elements use OUR_W x 480. draw() converts
// both to real pixels first, so text and lines are never stretched and are sharp everywhere.
#pragma once
#include "core.h"
#include "images.generated.h"
void draw_raw(El*);                                             // the original drawing function
static void draw(El*);                                          // the same, in real pixels
extern int text_mute;                                           // 1 = only measure text, do not draw it
extern int text_glow;                                           // 1 = soft glow (over the live picture)
extern int text_bold;                                           // weight of the next text (0 regular, 1 bold)
int text_advance(const u16*, int height, int width, int bold);  // width in pixels, -1 = Geist lacks a character
typedef const u16* (*TextFn)(u64, u32);
typedef int (*LinesFn)(u64);
typedef int (*MeasureFn)(u64, void*, u32, u32, u32, u16*);
#define TEXT ((TextFn)0x64f31e0)
#define LINES ((LinesFn)0x64f8330)
#define MEASURE ((MeasureFn)0x64f8370)
#define TEXT_TEMPLATE ((El*)0x6636d08)
#define GOLD 0xc9a86a  // stands for the accent colour: draw() puts in the chosen one (accent.h)
#define BRIGHT 0xf3ead6
#define NORMAL 0xcfcac0
#define VALUE 0x9a9388
#define MUTED 0x7d776d
#define DIM 0x5a554d
static inline int locked(u32 c) {
  return c == 0x646464 || c == 0x55514a || c == 0x3c3c3c || c == 0x3a3733 || c == 0x9c8000;
}  // cannot be selected
// Layout: margins and type sizes (cell height) of every screen
#define BACK 9   // among the keys
#define EDGE 28  // left margin, 640 wide: titles, descriptions and the gold mark
#define LEFT 45  // rows that can be selected stand beside the mark
#define RIGHT 610
#define MARGIN 49                              // LEFT on screens that are 720 wide
#define S_HEAD 28                              // head line of the photo display, footers
#define S_CAMERA 30                            // names in letters that Geist lacks, drawn in the camera's own font
#define S_TITLE 48                             // page title: large, with nothing but space between it and the rows
#define S_NAME 38                              // title over the live picture, name of a field in the quick menu
#define Y_HEAD 64                              // baseline of the title
#define HEAD_H 84                              // height of the head over the live picture
#define HEAD_TOP(h) (Y_HEAD - (h) * 78 / 100)  // top of a text of size h that stands in the head
#define Y_TITLE HEAD_TOP(S_TITLE)
#define S_ROW 36                                      // menu rows, choice lists
#define S_VALUE 30                                    // values at the right of menu rows
#define S_TEXT 26                                     // descriptions and hints
#define S_FIELD 23                                    // names in the quick menu and the info table
#define S_PHOTO 36                                    // shutter speed, aperture and ISO at the lower edge
#define S_INFO 50                                     // the same in the info display
#define FINDER (*(volatile u32*)0x29d9d2c - 1u < 2u)  // the firmware is drawing for the viewfinder
#define FW ((volatile u16*)0x5edce58)       // the firmware's coordinate space: 0 rotation in degrees, 1 width, 3 height
#define stretch ((void (*)(u32))0x64f2288)  // firmware: axes the next elements do not stretch (0xff = none)
#define STRETCH                                                                                                        \
  ((volatile u8*)(u64)(((int (*)(void))0x64f226c)() == 1 ? 0x5ef4b6c                                                   \
                                                         : 0x5ef4b6b))  // current value, one per firmware task
#define SCREEN_W (FINDER ? 1024 : 720)
#define SCREEN_H (FINDER ? 768 : 480)
static int screen720;  // screens with square pixels (photo, playback): 720 wide, 640 in the viewfinder
#define OUR_W (screen720 && !FINDER ? 720 : 640)
// For changing data that may start over from zero: it lies beside the unpacked code, where there is room (interface.ld)
#define ROOMY __attribute__((section(".rodata.roomy")))
static ROOMY El pool[16];
static u8 own_space[16];
static u32 pn, tn;  // own_space: the slot uses our coordinates instead of the firmware's
static u32 n;       // serial number of the element
static int headed;  // this picture has a title
__attribute__((section(".rodata.texts"))) u16 texts[TEXTS][33];
#define LAST_SLOT (FIRST_TEXT + TEXTS - 3)  // the two behind it are labels of rows (simple.h)
static u32 slot(void) { return FIRST_TEXT + tn++ % (LAST_SLOT - FIRST_TEXT + 1); }
static u16* slot_text(u32 id) { return texts[id - FIRST_TEXT]; }
static u32 base_char(u16 c) {
  return c >= 0xe100 && c < 0xe200 ? c - 0xe100 : c;
}  // the menu font has a second set of letters
// "London/casablanca": both are names
static u32 city(u32 id) {
  for (u16* t = slot_text(id); *t; t++)
    if (*t == '/' && t[1] >= 'a' && t[1] <= 'z') t[1] -= 32;
  return id;
}
static int is_ours(El* k) { return k >= pool && k < pool + 16 && own_space[k - pool]; }
static int across(int ei) {
  int b = ei ? OUR_W : FW[1], h = ei ? 480 : FW[3];
  return (100 * b * SCREEN_H + SCREEN_W * h / 2) / (SCREEN_W * h);
}  // text width in % that looks undistorted on the screen
static void copy_to(El* k, const El* e) {
  u32* a = (u32*)k;
  const u32* b = (const u32*)e;
  for (u32 i = 0; i < sizeof(El) / 4; i++) a[i] = b[i];
}
static El* copy(El* e) {
  int i = pn++ & 15;
  El* k = &pool[i];
  own_space[i] = is_ours(e);
  copy_to(k, e);
  return k;
}
static void color(El* e, u32 c) {
  e->r = c >> 16;
  e->g = c >> 8;
  e->b = c;
}
static u32 rgb(El* e) { return e->r << 16 | e->g << 8 | e->b; }
static void place(El* e, int x, int y) {
  e->x = x;
  e->y = y;
  e->x2 = 0;
  e->y2 = 0;
}
static El* box(El* m, int x, int y, int w, int h, u32 c, int op) {
  El* k = copy(m);
  own_space[k - pool] = 1;
  k->type = 13;
  k->image = 0xff000000;
  place(k, x, y);
  k->w = w;
  k->h = h;
  k->zx = k->zy = 0;
  k->a28 = k->a2c = k->a30 = 0;
  k->x3 = k->y3 = 0;
  k->clip_w = k->clip_h = 0;
  color(k, c);
  k->op = op;
  return k;
}
// A text of the firmware in its own letters, for those that Geist lacks
static El* camera_text(El* m, int x, int y, u32 c) {
  El* k = copy(m);
  if (k->type == 80) k->type = 15;  // 80 = scrolls within its old place
  place(k, x, y);
  k->x3 = k->y3 = k->clip_w = k->clip_h = 0;
  k->sw = k->sh = k->a40 = S_CAMERA;
  k->a28 = (k->a28 & 0xffff0000) | 440;
  color(k, c);
  return k;
}
static El* image(El* m, u32 id, int x, int y, int w, int h, u32 c) {
  El* k = box(m, x, y, w, h, c, 100);
  k->image = id;
  return k;
}
static inline u32 store_text(const char* c) {
  u32 id = slot();
  u16* z = slot_text(id);
  int i = 0;
  for (; c[i] && i < 32; i++) z[i] = (u8)c[i];
  z[i] = 0;
  return id;
}
// Has the firmware draw the page once more
static void draw_again(void) { ((void (*)(int))0x30f8cc8)(2); }
// Text from a slot as an element; anchor: 0 left, 1 right, 2 centre.
static int text_width(const u16* s, int h, int bold) {
  h = (h * SCREEN_H + 240) / 480;
  int b = text_advance(s, h, h, bold);
  return b < 0 ? 0 : (b * OUR_W + SCREEN_W - 1) / SCREEN_W;
}
static inline El* text_element(El* m, u32 id, int x, int y, int h, u32 c, int anchor, int bold) {
  El* k = copy(TEXT_TEMPLATE);
  own_space[k - pool] = 1;
  int b = anchor ? text_width(slot_text(id), h, bold) : 0;
  k->a48 = m->a48;
  k->a2c = k->a30 = 0;
  k->type = 15;
  k->a10 = 0;
  k->a14 = 0;
  k->image = id;
  place(k, (anchor == 1 ? x - b : anchor == 2 ? x - b / 2 : x) - (text_glow ? 2 : 0), y);
  k->a28 = (u32)h << 16 | 600;
  k->sw = k->sh = h;
  k->a40 = h;
  k->zx = across(1);
  k->zy = 0;
  k->op = 100;
  color(k, c);
  text_bold = bold;
  return k;
}
static inline int write_text(El* m, const char* s, int x, int y, int h, u32 c, int anchor, int bold) {
  u32 id = store_text(s);
  draw(text_element(m, id, x, y, h, c, anchor, bold));
  text_bold = 0;
  return text_width(slot_text(id), h, bold);
}
// Text with a maximum width: shrinks step by step while the baseline stays. Returns the width.
static int fit_text(El* m, u32 id, int x, int y, int h, int max, u32 c, int anchor, int bold) {
  int h0 = h, b;
  while ((b = text_width(slot_text(id), h, bold)) > max && h > 20) h -= 1;
  draw(text_element(m, id, x, y + (h0 - h) * 78 / 100, h, c, anchor, bold));
  text_bold = 0;
  return b;
}
// Places line icon n (icons.py) in a box of w x h pixels
#include "icons.generated.h"
static El* icon_element(El* m, u32 code, int x, int y, int g, u32 c) {
  u32 id = slot();
  u16* z = slot_text(id);
  z[0] = code;
  z[1] = 0;
  El* k = text_element(m, id, x, y, g, c, 0, 0);
  return k;
}
static int icon_number(u32 b) {
  int row_of = 0;
  for (const u16* p = ICON_IMAGES; *p != 0xffff; p++) {
    if (!*p) row_of++;
    else if (*p == b) return row_of;
  }
  return -1;
}
static El* as_icon(El* k) {
  if ((k->image >> 24) != 0xff || !k->op || (k->type != 13 && k->type != 14 && k->type != 80)) return 0;
  u32 b = k->image & 0xffffff;
  if (!b || b >= 0x1200) return 0;
  int row_of = icon_number(b);
  if (row_of < 0) return 0;
  const u16* t = (const u16*)(u64)(0x68d2c8 + 16 * b);
  int w = k->w, h = k->h;
  if (!w || !h || k->type == 80) {
    w = t[0];
    h = t[1];
  }
  int s = w < h ? w : h, g = s >= 36 ? s * 82 / 100 : s * 90 / 100, gx = g * across(is_ours(k)) / 100, op = k->op;
  El* i = icon_element(k, 0xee00 + row_of, k->x + k->x2 + (w - gx) / 2, k->y + k->y2 + (h - g) / 2, g, rgb(k));
  i->zx = across(own_space[i - pool] = is_ours(k));
  i->op = op;
  return i;
}
static int fadable, backdrop_new(void);
// Layers: a smaller number is in front. The rows of the menus are in 15, their title and the start page in 13; the next
// elements are drawn `fresh` layers further in front. 1 = new state of a selection (change.h)
static int fresh;
static u32 fresh_layers;                 // the layers of that state in the picture being built: windows have others
static u32 clock_ms(void), stamp(void);  // 1 = the next elements take part in the fade (fade.h)
static int scaled(int v, int from, int to) { return (v * to * 2 + (v < 0 ? -from : from)) / (2 * from); }
static u32 accent = GOLD;
static void draw(El* e) {
  if (e >= pool && e < pool + 16) {
    if (fresh) e->a48 -= (u32)fresh;
    if (fresh == 1) fresh_layers |= 1u << (e->a48 & 31);
    e->a64 = fadable && e->op == 100 && (e->type != 13 || e->w < 600 || e->h < 400 || backdrop_new());
  }
  int ei = is_ours(e), fb = ei ? OUR_W : FW[1], fh = ei ? 480 : FW[3], db = SCREEN_W, dh = SCREEN_H, b0 = FW[1],
      h0 = FW[3], t = e->type;
  El k;
  u32 b = e->image & 0xffffff;
  copy_to(&k, e);
  if (rgb(e) == GOLD) color(&k, accent);
  if (!fb || !fh || !b0 || (fb == db && fh == dh && b0 == db && h0 == dh) ||
      (!ei && ((t != 13 && t != 14 && t != 15 && t != 80 && t != 19 && t != 20 && t != 0) ||
               ((t == 13 || t == 14) && (e->zx || e->zy))))) {
    draw_raw(&k);
    return;
  }
  int x = e->x + e->x2, y = e->y + e->y2, w = e->w, h = e->h;
  if ((t == 13 || t == 14) && b && b < 0x1200 && (!w || !h)) {
    w = *(u16*)(u64)(0x68d2c8 + 16 * b);
    h = *(u16*)(u64)(0x68d2ca + 16 * b);
  }
  k.x2 = scaled(e->x2, fb, db);
  k.y2 = scaled(e->y2, fh, dh);
  k.x = scaled(x, fb, db) - k.x2;
  k.y = scaled(y, fh, dh) - k.y2;
  k.x3 = scaled(e->x3, fb, db);
  k.y3 = scaled(e->y3, fh, dh);
  k.clip_w = scaled(e->clip_w, fb, db);
  k.clip_h = scaled(e->clip_h, fh, dh);
  if (w) k.w = scaled(x + w, fb, db) - scaled(x, fb, db);
  if (h) k.h = scaled(y + h, fh, dh) - scaled(y, fh, dh);
  if (w && !k.w) k.w = 1;
  if (h && !k.h) k.h = 1;
  k.a28 = (u32)scaled(e->a28 >> 16, fh, dh) << 16 | (u32)scaled(e->a28 & 0xffff, fb, db);
  if (t != 13 && t != 14) {
    k.sw = scaled(e->sw, fh, dh);
    k.sh = scaled(e->sh, fh, dh);
    k.a40 = scaled(e->a40, fh, dh);
    int zx = e->zx ? e->zx : 100;
    if (!ei && zx == 89 && dh > 480) zx = 100;
    k.zx = (zx * db * fh + fb * dh / 2) / (fb * dh);
  }  // 89 % only undoes the stretching of the LCD; the viewfinder has none
  u8 s0 = *STRETCH;
  stretch(0xff);
  draw_raw(&k);
  stretch(s0);
}
