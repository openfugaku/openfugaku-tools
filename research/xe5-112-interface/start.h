// The start page: MENU shows one large line icon per category, the chosen one in the accent colour. Below it, in a
// list, only the name of the category remains, as the title of the page. The firmware keeps the categories as a column
// beside the list, in which its cursor moves up and down; while it is there, this page is shown.
#pragma once
#include "fade.h"
#include "toolkit.h"
#define PAGE_START 26   // its number for the fade (fade.h)
#define COLUMNS 4       // icons in a row; more categories make a second row
#define QUIET 0x8a847a  // icons that are not selected
static int start;       // the start page is shown, not a list
static int aim = -1;    // category to which the keys lead; the firmware follows step by step (-1 = it is there)
static u32 aimed;       // when that was chosen, time in ms
// Has the firmware draw the page once more. While the other part of the menu is being loaded, it only does that twice a
// second, and the new icon would light up late.
static void draw_again(void) { ((void (*)(int))0x30f8cc8)(2); }
static int row_count_of(int tabs) { return (tabs + COLUMNS - 1) / COLUMNS; }
// Where the other pages have their title: the ring of the splash screen, small, with the wordmark, and quietly at the
// right the version
static void start_head(El* e) {
  int middle = middle_of(HEAD_TOP(28), 28), h = 28, w = h * across(1) / 100;
  draw(image(e, IMAGE_RING, EDGE, middle - h / 2, w, h, QUIET));
  draw(box(e, EDGE + w / 2 - 1, middle - h / 2 + 3, 2, 8, GOLD, 100));
  wordmark(e, EDGE + w + 12, HEAD_TOP(28), 28, 4, NORMAL, 100);
  draw(text_element(e, store_text(INTERFACE_VERSION), RIGHT, HEAD_TOP(24), 24, DIM, 1, 0));
}
// Icon i of `tabs`; `symbol` is the firmware's own image of the category
static void start_icon(El* e, int i, int tabs, u32 symbol, u32 name, int chosen) {
  int lines = row_count_of(tabs), columns = tabs < COLUMNS ? tabs : COLUMNS, cell = 588 / columns,
      x = 26 + cell * (i % COLUMNS) + cell / 2, h = lines > 1 ? 92 : 104, w = h * across(1) / 100,
      y = lines > 1 ? 112 + i / COLUMNS * 178 : 176;
  if (symbol == 0x1d3) symbol = 0x2d2;  // Movie
  static Selection s;
  static int before;
  if (!i) before = selected_before(&s, chosen, PAGE_START);
  int lit = i == chosen, turns = before >= 0 && (lit || i == before);
  for (int k = !turns; k < 2; k++) {  // when it changes: first the old state, then the new one over it
    int on = k ? lit : !lit;
    if (turns && k) {
      fresh = 1;
      draw(box(e, x - 72, y - 4, 144, h + 48, 0, 100));
    }
    draw(image(e, IMAGE_CATEGORY_IMAGE + symbol - 0x2c9, x - w / 2, y, w, h, on ? GOLD : QUIET));
    draw(text_element(e, name, x, y + h + 13, 28, on ? BRIGHT : MUTED, 2, 0));
  }
  fresh = 0;
}
