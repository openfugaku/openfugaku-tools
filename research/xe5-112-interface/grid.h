// The pages of an access point: simple or manual setup, the WPS button and its code, the networks found, and what
// becomes of the connection. The firmware draws them with its older functions, picture by picture and text by text in
// fields of 20 x 24, and not with elements. grid() sees each of these calls. It changes only the scenes below; every
// other page of that kind stays as it is.
#pragma once
#include "fade.h"
#include "focus_area.h"
#include "list.h"
#define SCENE_ACCESS 819    // the two lists: simple or manual, from the networks or by name
#define SCENE_NETWORKS 822  // the networks found
#define SCENE_SECURITY 827
#define ACCESS_POINT(scene) ((scene) - 818u < 7 || (scene) == SCENE_SECURITY)
#define GRID_STRING 0xfe000000                     // a name, not a text of the firmware
#define FROM_GRID(lr) ((lr) - 0x6091124 < 0x32ec)  // from those functions, not from the drawing of elements
#define STRINGS ((const u8*)0x5ef31b8)             // firmware: number of the string, then strings of 65 characters
#define NETWORKS (*(const u8* const volatile*)0x296de30)  // firmware: what it knows of the networks
#define WPS_SIGN 0xff0010ed
#define HINT_WPS 0x788
#define WHEEL_DOT 0x1032
#define IS_KEYS(id) ((id) == 0x220 || (id) == 0x223 || (id) == 0x227 || (id) == 0x233)
static ROOMY El lines[VISIBLE + 1];  // the last one is for all that is no row
static ROOMY struct {
  u32 image;
  u8 row, w;
  s16 x;
} signs[3 * VISIBLE];  // WPS, lock and signal behind the names of the networks
static int sign_count, marked, with_hint;
static El* line_element(int i, u32 id) {
  El* e = &lines[i];
  copy_to(e, TEXT_TEMPLATE);
  e->type = 15;
  e->image = id;
  e->a10 = e->a14 = 0;
  e->a48 = 15;
  e->a28 = S_ROW << 16 | 600;
  e->zx = across(0);
  e->zy = 0;
  e->op = 100;
  return e;
}
static void grid_row(int i, u32 image, u32 name) {
  rows[i].n = line_element(i, image);
  rows[i].name = text_width(slot_text(name), S_ROW, 0) ? name : 0;  // 0: letters that Geist lacks
}
static u32 string_text(void) {
  const u32 id = slot();
  const u16* s = (const u16*)(STRINGS + 2 + 130 * STRINGS[0]);
  int k = 0;
  for (; k < 32 && s[k]; k++) slot_text(id)[k] = (u16)base_char(s[k]);
  slot_text(id)[k] = 0;
  return id;
}
static void grid_title(El* e) {
  new_page();
  page_title(e, read_text(e));
  fade(title | 1u << 31);
}
// The entry of a page as its text, in whichever of the three places the firmware has it
static u32 entry_text(const Name* n) { return n->inner_label ? n->inner_label : n->label ? n->label : n->title; }
// The two lists: the firmware draws one over the other. Here each is a page, under the name of the row it lies behind.
static void access_list(void) {
  const Page *p = PAGE(OPEN_PAGE), *from = p ? p->parent : 0;
  if (!from) return;
  for (const Item* i = from->items; i->item != END_OF_LIST; i++)
    if (i->page == p) grid_title(line_element(VISIBLE, entry_text(&from->names[i - from->items])));
  for (int i = 0; i < VISIBLE && p->items[i].item != END_OF_LIST; i++) {
    const u32 id = entry_text(&p->names[i]);
    grid_row(i, id, read_text(line_element(VISIBLE, id)));
  }
  selected = (int)OPEN_ROW;
  leads_on = 1;
  finish_list(0);
  if (!with_hint) return;
  with_hint = 0;
  El* e = line_element(VISIBLE, HINT_WPS);
  int l = wrap(e, 0, 0, RIGHT - EDGE, 24, 0, MUTED, 0);
  wrap(e, EDGE, 473 - l * 28, RIGHT - EDGE, 24, 28, MUTED, 0);
}
// All rows are there: networks, or kinds of security
static void grid_list(u32 scene) {
  El* e = line_element(VISIBLE, 0);
  selected = marked;
  finish_list(0);
  for (int i = 0; i < sign_count; i++) {
    const int y = row_y(signs[i].row), on = signs[i].row == marked;
    if (y >= 0) draw(image(e, signs[i].image, signs[i].x, y - 6, signs[i].w, 48, on ? GOLD : VALUE));
  }
  if (scene != SCENE_NETWORKS) return;
  const int n = *(const int*)(NETWORKS + 0x750e8), from = NETWORKS[0x76598], h = VISIBLE * PITCH - 26;
  if (n <= VISIBLE) return;
  draw(box(e, 633, TOP + 4, 2, h, DIM, 55));
  draw(box(e, 633, TOP + 4 + h * from / n, 2, h * VISIBLE / n, MUTED, 100));
}
// "(BACK) CANCEL", or two of them in one text: the words behind the sign of each key
static void grid_keys(u32 text) {
  static ROOMY u16 z[34];
  const u16* q = TEXT(text, 0);
  while (q && *q) {
    const u32 key = *q++ - 0xf000u;
    if (key > 7) continue;
    const u32 id = store_text(key == 0 ? "BACK  " : key == 1 ? "OK  " : key == 7 ? "UP  " : "");
    int k = 0, t = 0;
    while (*q && *q - 0xf000u > 7) {
      if (t < 33) z[t++] = *q;
      q++;
    }
    while (t && base_char(z[t - 1]) == ' ') t--;
    z[t] = 0;
    while (slot_text(id)[k]) k++;
    append(slot_text(id), k,
           slot_text(text == 0x227 && key ? capitalize(z, german(), 2)
                                          : read_text(line_element(VISIBLE, key ? text : 0x233))));
    draw(text_element(&lines[VISIBLE], id, key ? EDGE : RIGHT, 448, 22, MUTED, !key, 0));
  }
}
static int access_point(u32 scene, int x, int y, int w, int h, u32 id) {  // 1 = the firmware draws it
  const u32 b = id & 0xffffff;
  const int list = scene == SCENE_NETWORKS || scene == SCENE_SECURITY, row = (y - 96) / 48;
  El* e = line_element(VISIBLE, id);
  text_mute = text_glow = text_bold = screen720 = 0;
  fadable = 1;
  if (id == 0xff001031) {  // boxes; the largest one lies behind the page, and in the lists it comes last
    if (w < 600 || h < 456) return 0;
    El* k = box(e, 0, 0, 640, 480, 0, 100);
    k->a48 = 17;
    draw(k);
    if (list) grid_list(scene);
    marked = -1;
    sign_count = 0;
    return 0;
  }
  if (scene == SCENE_ACCESS) {
    if (id == HINT_WPS) with_hint = 1;  // comes before the title
    if (id == 0x856) access_list();
    return 0;
  }
  if ((id >> 24) == 0xff) {
    if (id == WPS_SIGN) draw(image(e, id, EDGE - 12, TOP - 8, w, h, NORMAL));
    else if (list && b == 0xf27) marked = row;
    else if (list && (b == 0x1009 || b == 0xf52 || b == 0xf53 || b - 0x10e9 < 3) && sign_count < 3 * VISIBLE) {
      signs[sign_count].image = id;
      signs[sign_count].row = (u8)row;
      signs[sign_count].w = (u8)w;
      signs[sign_count++].x = (s16)(x + RIGHT - 580);
    } else if (b == 0xf71 || b == 0xf90 || (b >= 0x1000 && b != WHEEL_DOT)) draw(image(e, id, x, y, w, h, NORMAL));
    else return b == 0xf4b || b == WHEEL_DOT;  // these two move; the rest are parts of frames
    return 0;
  }
  if (IS_KEYS(id)) return grid_keys(id), 0;
  if (id != GRID_STRING && y == 24) return grid_title(e), 0;
  if (!headed) fade(0x10000 | (id & 0xffff));
  if (list && id != 0x23e && row >= 0 && row < VISIBLE) {
    const u32 name = id == GRID_STRING ? string_text() : read_text(e);
    if (id == GRID_STRING) fit_name(name, S_ROW, 455 - LEFT, 0);
    grid_row(row, id == GRID_STRING ? name : id, name);
    return 0;
  }
  if (id == GRID_STRING) {  // the code for WPS, or the name of a router or a computer behind its sign
    const int code = scene == 820;
    fit_text(e, string_text(), code ? EDGE : x, code ? TOP : y + 6, code ? S_TITLE : S_ROW, RIGHT - x, BRIGHT, 0, 0);
    return 0;
  }
  // Messages
  const int left = id == 0x21f ? EDGE + 124
                   : x > 80    ? x
                               : EDGE,
            top = id == 0x222             ? TOP + 70
                  : x > 80 && id != 0x21f ? y
                                          : QUESTION;
  int width = RIGHT - left;
  if (!text_width(slot_text(read_text(e)), S_VALUE, 0)) width /= 2;  // letters as wide as they are high
  wrap(e, left, top, width, S_VALUE, 40, BRIGHT, 0);
  return 0;
}
int grid(int x, int y, int w, int h, u32 id, u64 lr) {
  static int drawing;  // our elements end in the same function
  const u32 scene = SCENE;
  if (FOCUS_AREA(scene) && !drawing) {
    drawing = 1;
    const int firmware = focus_area((s16)x, (s16)y, w & 0xffff, h & 0xffff, id);
    drawing = 0;
    return firmware;
  }
  if (!ACCESS_POINT(scene) || drawing || !(FROM_GRID(lr) || (id == GRID_STRING && lr == 0x64f4c30))) return 1;
  drawing = 1;
  const int firmware = access_point(scene, (s16)x, (s16)y, w & 0xffff, h & 0xffff, id);
  drawing = 0;
  return firmware;
}
