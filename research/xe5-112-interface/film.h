// Films: the dial on the camera and the choice in the menu show the same calm list. The selected film is large with the
// gold mark, its neighbours small and quiet above and below it, directly over the picture.
#pragma once
#include "accent.h"
#include "brand.h"
#include "photo.h"
static int lx, without_mark;  // second column: distance from the left margin; the caller draws the mark
static void list_entry(El* m, int k, int middle, const char* fs, u32 id) {  // k: 0 = selected, otherwise the distance
  int r = (screen720 ? MARGIN : LEFT) + lx, yc = middle + k * 64, h = k ? 30 : 46, y = yc - h * 47 / 100, x = r,
      q = k < 0 ? -k : k, op = q > 1 ? 38 : 66;
  if (!k && !without_mark) draw(box(m, r - 17, yc - 17, 4, 34, GOLD, 100));
  if (fs) {
    u32 t = store_text(fs);
    El* e = text_element(m, t, x, y, h, k ? PHOTO_BRIGHT : GOLD, 0, !k);
    if (k) e->op = op;
    draw(e);
    text_bold = 0;
    x += text_width(slot_text(t), h, !k) + 14;
  }
  if (id) {
    int h0 = h;
    h = fit_name(id, h, OUR_W - MARGIN - x, 0);
    El* e = text_element(m, id, x, y + (h0 - h) * 78 / 100, h, PHOTO_BRIGHT, 0, 0);
    if (k) e->op = op;
    draw(e);
  }
}
// Image numbers of the canisters (from 0xa85) and list symbols (from 0xb53) -> film in names.py
static const u8 CANISTER[20] = {0, 1, 2, 3, 4, 5, 15, 11, 13, 12, 14, 6, 7, 8, 9, 10, 16, 17, 18, 19},
                LIST[12] = {0, 1, 2, 3, 19, 4, 5, 16, 18, 15, 17, 10};
static int wheel_film = -1;
static El* wheel(El* e, u32 a, int x, int y) {
  (void)a;
  (void)x;
  (void)y;
  u32 b = e->image & 0xffffff;
  if (e->type == 14 && b >= 0xa85 && b <= 0xa98) wheel_film = CANISTER[b - 0xa85];
  return 0;
}
static void wheel_list(El* e) {
  static const u8 FILM[6] = {0, 1, 2, 3, 19, 11};
  static const char* const FS[4] = {"FS1", "FS2", "FS3", "C"};
  int position = dial_position();
  if (position < 0) return;
  static ROOMY El g;
  copy_to(&g, TEXT_TEMPLATE);
  g.a48 = e->a48;
  e = &g;  // the disc is rotated: only take its layer
  for (int k = -2; k <= 2; k++) {
    int i = (position - k + 10) % 10;
    u32 id = 0;
    if (i < 6 && k) id = film_name(FILM[i]);
    else if (!(id = recipe_name(i - 6)) && !k && wheel_film >= 0) id = film_name(wheel_film);
    list_entry(e, k, 240, i >= 6 ? FS[i - 6] : 0, id);
  }
}
// Film simulation choice in the menu (page 0x670b000)
#define FILM_CENTRE 240
static u32 film_side;
static int film_width;
static int film_page_on(void) { return film_side && n - film_side < 140; }
static El* film_page(El* e, u32 a, int x, int y) {
  u32 b = e->image & 0xffffff;
  film_side = n;
  if (a < 0x670b400) {  // the filters of Acros and Monochrome (page 0x6708d00)
    static int film;
    if (e->type != 80) return 0;
    if (x == 475) film = b < 0xcea ? 11 : 6;
    int k = (y - 220) / 50, filter = ((int)b - 0xce3) / 2;
    if (x != 550 || !b || k < -2 || k > 2) return 0;
    El* q = copy(e);
    q->a10 = 0;
    q->image = 0x6f4 + (u32)filter;  // "+Ye FILTER"
    list_entry(e, k, FILM_CENTRE, 0, filter ? read_text(q) : film_name(film));
    return 0;
  }
  if (e->type == 80 && x == 475 && b) {
    int k = (y - 220) / 50, f = b >= 0xb53 && b <= 0xb5e   ? LIST[b - 0xb53]
                                : b >= 0xce2 && b <= 0xce9 ? 11
                                : b >= 0xcea && b <= 0xced ? 6 + (int)b - 0xcea
                                                           : -1;
    if (k < -2 || k > 2) return 0;
    if (f < 0) {
      El* q = copy(e);
      place(q, LEFT, FILM_CENTRE + k * 64 - 18);
      color(q, k ? FAINT : BRIGHT);
      return q;
    }
    u32 id = film_name(f);
    if (!k) film_width = text_width(slot_text(id), 46, 0);
    list_entry(e, k, FILM_CENTRE, 0, id);
    return 0;
  }
  if (e->type == 80 && y == 220 && x >= 520 && (b == 0xce5 || b == 0xce7 || b == 0xce9)) {
    write_text(e, b == 0xce5 ? "Ye" : b == 0xce7 ? "R" : "G", LEFT + film_width + 16, FILM_CENTRE - 22, 46, GOLD, 0, 0);
    return 0;
  }
  return 0;
}
#ifndef LOG_START
#define LOG_START(m)
#endif
// Splash screen: the mark, exactly in the middle of the screen, then below it name and version. Only soft fades: the
// firmware redraws about ten times a second here, so motion would stutter.
#define MARK_H 184
#define MARK_TOP (240 - MARK_H / 2)
// `light` in % is a darker colour, not an opacity: stem and bar overlap, and there it would shine through twice
static void emblem(El* m, int light) {
  u32 c = 0;
  for (int i = 0; i < 24; i += 8) c |= (BRIGHT >> i & 255) * (u32)light / 100 << i;
  m->a48 = 1;
  if (light) draw(image(m, IMAGE_MARK, OUR_W / 2 - 64, MARK_TOP, MARK_H * 70 / 100, MARK_H, c));
}
int splash_on = 1;  // while it is up the firmware draws no focus frame (hook_focus_frame in entry.S)
static int splash(El* e) {
  static u32 t0, anchor, since, rounds;
  if (!splash_on) return 0;
  u32 t = clock_ms();
  if (!t0) {
    t0 = t;
    load_choices();
  }
  u32 ms = t - t0;
  if (ms > 3400 || ++rounds > 40000) {
    splash_on = 0;
    frames = 1;
    return 0;
  }  // the first picture after it already counts as shooting
  if ((u32)(u64)e == anchor || !anchor || ms - since > 150) {
    LOG_START(ms);
    anchor = (u32)(u64)e;
    int closed = ms < 2900   ? 100
                 : ms < 3100 ? (3100 - ms) / 2
                             : 0,
        ti = ms < 500 ? ms / 5 : closed,
        gi = ms < 600   ? 0
             : ms < 900 ? (ms - 600) / 3
                        : closed;
    screen720 = 1;
    register_images();
    El* m = copy(e);
    m->a48 = 4;
    draw(box(m, 0, 0, OUR_W, 480, 0,
             ms < 3100 ? 100
                       : (3400 - ms) / 3));  // Layers: 1 is in front; at equal numbers the element drawn first wins
    emblem(m, ti);
    El* k = text_element(m, store_text("Furez " INTERFACE_VERSION), OUR_W / 2, 424, 22, MUTED, 2, 0);
    k->op = gi;
    draw(k);
    screen720 = 0;
  }
  since = (u32)(u64)e == anchor ? ms : since;
  return 1;
}
