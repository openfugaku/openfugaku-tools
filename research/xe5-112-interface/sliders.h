// Sliders over the live picture: choices in steps (Color Chrome, FX Blue), grain, tone curve, clarity; and the list
// C1-C7.
#pragma once
#include "wheels.h"
static El* steps(El* e, int x, int y) {
  film_side = n;
  if (e->type == 80 && x == 475) wheel_entry(e, (y - 220) / 50, FILM_CENTRE);
  return 0;
}
// Two columns side by side; the active one (black text on a white box) is bright with a gold mark
#define COLUMN 190
static El* grain(El* e, int x, int y) {
  film_side = n;
  if (e->type != 80 && e->type != 15) return 0;
  u32 id = read_text(e);
  if (!id) return 0;
  int s = x < 300 ? 0 : COLUMN;
  if (y == 68) {
    draw(text_element(e, id, LEFT + s, FILM_CENTRE - 178, S_TEXT, FAINT, 0, 0));
    return 0;
  }
  int k = (y - 251) / 48;
  if (k < -2 || k > 2) return 0;
  lx = s;
  without_mark = rgb(e) != 0;
  list_entry(e, k, FILM_CENTRE, 0, id);
  lx = without_mark = 0;
  return 0;
}
static El* sliders(El* e, int x, int y) {
  film_side = n;
  int s = x < 250 ? 0 : COLUMN;
  u32 b = e->image & 0xffffff;
  if (e->type == 13 && b && e->w == 160) {
    El* k = copy(e);
    color(k, PHOTO_BRIGHT);
    return k;
  }  // the tone curve
  if (e->type == 13 && b == 0 && e->w == 160) return e;
  if (e->type == 80 && y == 223) {
    u32 id = read_text(e);
    if (id) {
      int on = rgb(e) == 0;
      if (on) draw(box(e, LEFT + s - 17, FILM_CENTRE - 17, 4, 34, GOLD, 100));
      draw(text_element(e, id, LEFT + s, FILM_CENTRE - 22, 46, on ? PHOTO_BRIGHT : FAINT, 0, 0));
    }
    return 0;
  }
  if (e->type == 15) {
    u32 id = read_text(e);
    if (id) {
      if (y == 15) page_title(e, id);
      else draw(text_element(e, id, LEFT + (x < 250 ? 0 : COLUMN), FILM_CENTRE - 64, S_TEXT, FAINT, 0, 0));
    }
  }
  return 0;
}
// Custom settings C1-C7: number and name instead of boxes
static El* custom_settings(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  int on = rgb(e) == 0, h = y + (y - 68) / 8 + 4;
  if (y < 60 || y > 400) return 0;
  if (e->type == 13 && b >= 0xb1 && b <= 0xb7) {
    char t[3] = {'C', (char)('1' + b - 0xb1), 0};
    write_text(e, t, LEFT, h, S_ROW, on ? GOLD : MUTED, 0, 0);
    if (on) draw(box(e, LEFT - 17, h + 4, 4, 27, GOLD, 100));
    return 0;
  }
  if (x == 145 && (e->type == 15 || e->type == 80 || e->type == 19)) {
    u32 id = read_text(e);
    if (id) fit_text(e, id, LEFT + 64, h, S_ROW, RIGHT - LEFT - 64, on ? BRIGHT : NORMAL, 0, 0);
  }
  return 0;
}
