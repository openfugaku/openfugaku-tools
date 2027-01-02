// Moving the selection within a page: the new state is there at once, and over it only that of the entry that was left
// dies away, without the accent colour. When a long list goes on by a row, its rows roll there instead. The firmware
// moves or fades the finished parts by itself (step() in fade.h).
#pragma once
#include "toolkit.h"
#define AFTERGLOW 0xc4bcae  // instead of the accent colour while it dies away
enum { NEW_PAGE, NEW_SELECTION, ROLL };
static u32 fade_page, fade_next, fade_at;  // fade.h
static int fade_kind, changing, roll;      // kind of the running fade; one starts with this picture; distance to roll
static int dying;                          // in the picture being built, an old state lies over the new one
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
