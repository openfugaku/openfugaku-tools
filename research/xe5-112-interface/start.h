// The start page: MENU shows one large line icon per category, the chosen one in the accent colour. Below it, in a
// list, only the name of the category remains, as the title of the page. The firmware keeps the categories as a column
// beside the list, in which its cursor moves up and down; while it is there, this page is shown.
#pragma once
#include "brand.h"
#include "fade.h"
#include "toolkit.h"
#define PAGE_START 26  // its number for the fade (fade.h)
#define PAGE_OPENS 31  // the same for a list that still loads
#define COLUMNS 4      // icons in a row; more categories make a second row
static int start;      // the start page is shown, not a list
static int row_count_of(int tabs) { return (tabs + COLUMNS - 1) / COLUMNS; }
static u32 version_text(void);  // update.h
// The mark and, quietly, the version, each 34 from the top and from its side: the place of the title on other pages
static void start_head(El* e) {
  brand(e, EDGE + 2);
  draw(text_element(e, version_text(), RIGHT + 2, Y_HEAD - 34, 24, DIM, 1, 0));
}
// A key shows in the very next picture: the new icon is lit at once, and only the one that was left dies away, without
// its colour, so that there is never more than one in the accent colour. With OK the others step back at once. Where
// the camera has to load first, for up to a second or more, the page opens at once all the same: its title is there, at
// its place, and the rows follow. With the icons still in sight the photographer took the key for lost and pressed again.
#define BACKGROUND 0x35322d
#define ENTERED 64
static u32 entering;  // OK was pressed and the category does not show yet: time in ms
static int loads;     // and the camera has to load it first
static int opens(u32 page) { return page == PAGE_OPENS; }
static int tone(int state, int i) { return i == (state & 63) ? 2 : state < ENTERED; }  // 2 = lit, 0 = stepped back
// Icon i of `tabs`; `symbol` is the firmware's own image of the category
static void start_icon(El* e, int i, int tabs, u32 symbol, u32 name, int chosen) {
  int lines = row_count_of(tabs), columns = tabs < COLUMNS ? tabs : COLUMNS, cell = 588 / columns,
      x = 26 + cell * (i % COLUMNS) + cell / 2, h = lines > 1 ? 92 : 104, w = h * across(1) / 100,
      y = lines > 1 ? 112 + i / COLUMNS * 178 : 176;
  if (symbol == 0x1d3) symbol = 0x2d2;  // Movie
  static Selection s;
  static int before;
  if (entering) chosen |= ENTERED;
  if (!i) before = selected_before(&s, chosen, PAGE_START);
  int now = tone(chosen, i), old = before < 0 || now == 2 ? now : tone(before, i);
  for (fresh = 0; fresh <= (old != now); fresh++) {  // the new state and, dying away over it, the old one
    int t = fresh ? old : now;
    dying |= fresh;
    draw(image(e, IMAGE_CATEGORY_IMAGE + symbol - 0x2c9, x - w / 2, y, w, h,
               t == 2 ? fresh ? AFTERGLOW : GOLD
               : t    ? QUIET
                      : BACKGROUND));
    draw(text_element(e, name, x, y + h + 13, 28, t == 2 ? BRIGHT : t ? MUTED : BACKGROUND, 2, 0));
  }
  fresh = 0;
}
