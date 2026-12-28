// Moving the selection within a page: the new selection lights up while the old one goes out. For that the old state is
// drawn first and what changes is drawn over it once more in its new state; only this fades in. When a long list goes
// on by a row, its rows roll there instead. The firmware moves or fades the finished parts by itself (step() in
// fade.h).
#pragma once
#include "toolkit.h"
enum { NEW_PAGE, NEW_SELECTION, ROLL };
static u32 fade_page, fade_next, fade_at;  // fade.h
static int fade_kind, changing, roll;      // kind of the running fade; one starts with this picture; distance to roll
static int fade_running(void);
typedef struct {
  int now, before;
  u32 page;
} Selection;
// What was selected before, as long as the change is not over; -1 = nothing to change
static int selected_before(Selection* s, int now, u32 page) {
  if (s->page != page || fade_page != page || (fade_kind == NEW_PAGE && fade_running())) {
    s->page = page;
    s->now = now;
    s->before = -1;
  } else if (s->now != now) {
    s->before = s->now;
    s->now = now;
    changing = NEW_SELECTION;
  } else if (!fade_running()) s->before = -1;
  return s->before;
}
// The gold mark at the left edge or in a field
static El* gold_mark(El* e, Selection* s, int x, int y, int w, int h) {
  int before = selected_before(s, x << 16 | y, fade_next);
  if (before >= 0) {
    draw(box(e, before >> 16, before & 0xffff, w, h, GOLD, 100));
    fresh = e->a48 == 16 ? 2 : 1;
    draw(box(e, before >> 16, before & 0xffff, w, h, 0, 100));
  }
  draw(box(e, x, y, w, h, GOLD, 100));
  fresh = 0;
  return 0;
}
