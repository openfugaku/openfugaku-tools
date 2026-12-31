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
#define GRAIN_CENTRE 290  // lower than the other lists: the headings stand above them
static El* grain(El* e, int x, int y) {
  film_side = n;
  if (e->type != 80 && e->type != 15) return 0;
  u32 id = read_text(e);
  if (!id) return 0;
  int s = x < 300 ? 0 : COLUMN;
  if (y == 68) {
    draw(text_element(e, id, EDGE + s, GRAIN_CENTRE - 206, S_TEXT, FAINT, 0, 0));
    return 0;
  }
  int k = (y - 251) / 48;
  if (k < -2 || k > 2) return 0;
  lx = s;
  without_mark = rgb(e) != 0;
  list_entry(e, k, GRAIN_CENTRE, 0, id);
  lx = without_mark = 0;
  return 0;
}
static El* sliders(El* e, int x, int y) {
  film_side = n;
  int s = x < 250 ? 0 : COLUMN;
  u32 b = e->image & 0xffffff;
  if (e->type == 13 && e->w == 160) {  // the tone curve, on a light field with two axes
    El* k = copy(e);
    place(k, RIGHT - 160, y);
    if (b) {
      color(k, PHOTO_BRIGHT);
      return k;
    }
    k->op = 35;
    draw(k);
    draw(box(e, RIGHT - 160, y, 2, 160, FAINT, 70));
    return box(e, RIGHT - 160, y + 158, 160, 2, FAINT, 70);
  }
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
      else draw(text_element(e, id, EDGE + (x < 250 ? 0 : COLUMN), FILM_CENTRE - 64, S_TEXT, FAINT, 0, 0));
    }
  }
  return 0;
}
// Color of the display and of the viewfinder: red (left, right) and blue (up, down) as two values beside the test chart
#define BLUE_COLUMN 110
static El* screen_color(El* e, int x, int y) {
  film_side = n;
  int blue = x < 120;  // the firmware has the blue buttons at the left edge, the red ones below the chart
  u32 b = e->image & 0xffffff;
  if (e->type == 14 && e->w == 360) {
    El* k = copy(e);
    place(k, RIGHT - 360, FILM_CENTRE - 36);
    return k;
  }
  if (e->type == 80) {
    u32 id = read_text(e);
    int left = EDGE + (blue ? BLUE_COLUMN : 0);
    if (!id) return 0;
    draw(text_element(e, id, left, FILM_CENTRE - 22, 46, PHOTO_BRIGHT, 0, 0));
    write_text(e, blue ? "B" : "R", left, FILM_CENTRE - 64, S_TEXT, FAINT, 0, 0);
    return 0;
  }
  if (e->type == 13 && b && (e->w == 14 || e->h == 14)) {
    El* k = copy(e);
    if (blue) place(k, EDGE + BLUE_COLUMN - 4, FILM_CENTRE + (y < 220 ? 42 : 60));
    else place(k, EDGE + (x > 300 ? 26 : 0), FILM_CENTRE + 42);
    color(k, FAINT);
    return k;
  }
  if (e->type == 15) {
    if (y == 15) page_title(e, read_text(e));
    else wrap(e, EDGE, 384, RIGHT - EDGE, S_TEXT, 32, PHOTO_BRIGHT, 0);
  }
  return 0;
}
// One value on a scale: brightness, saturation, volume. The value is large at the left, a slim scale beside it
#define SCALE_X (EDGE + 130)
#define SCALE_TOP 104
#define SCALE_H 272
static El* level(El* e, int x, int y) {
  film_side = n;
  u32 b = e->image & 0xffffff;
  if (e->type == 14 && e->w == 640) return box(e, 0, 0, 640, 480, 0, 100);
  static int width;  // of the value: "dB" follows it
  if (e->type == 15) {
    if (y == 15) page_title(e, read_text(e));
    else if (y == 223) write_text(e, "dB", EDGE + width + 8, FILM_CENTRE - 6, S_TEXT, FAINT, 0, 0);
    else wrap(e, EDGE, 400, RIGHT - EDGE, S_TEXT, 32, PHOTO_BRIGHT, 0);
    return 0;
  }
  if ((e->type == 19 || e->type == 80) && y == 223) {
    u32 id = read_text(e);
    if (id) width = fit_text(e, id, EDGE, FILM_CENTRE - 22, 46, 200, PHOTO_BRIGHT, 0, 0);
    return 0;
  }
  if (b == 0xa0) {
    El* k = copy(e);
    place(k, EDGE - 4, FILM_CENTRE + (y < 220 ? 42 : 60));
    color(k, FAINT);
    return k;
  }
  const int knob = (u32)(u64)e >= 0x6756000 || (u32)(u64)e < 0x6754000;  // of the display; else the microphone's column
  int full = e->w != 10 ? 0 : x == 91 ? 362 : x == 90 ? knob ? 302 : 350 : 0;
  if (b || !full) return 0;
  int left = full != 302 ? full - e->h : y - 74;
  if (left < 0) left = 0;
  if (left > full) left = full;
  draw(box(e, SCALE_X, SCALE_TOP, 2, SCALE_H, FAINT, 100));
  dot(e, SCALE_X - 6, SCALE_TOP + SCALE_H * left / full - 7, 14, GOLD);
  return 0;
}
// AF-C custom settings: the six sets by name, the values of the selected one below
#define SET_1 0x649  // "SET 1 MULTI PURPOSE"
static El* tracking(El* e, int x, int y) {
  if (e->type == 14) return (e->image & 0xffffff) == 0x1f ? box(e, 0, 0, 640, 480, 0, 100) : 0;
  static int selected;
  int row = (y - 111) / 48, top = TOP - 6 + row * 38;
  if (e->type == 15 && y == 15) page_title(e, read_text(e));
  else if (e->type == 80 && x == 602) {
    El* k = copy(e);
    k->a10 = 0;
    k->image = SET_1 + row;
    int on = rgb(e) == 0;
    if (on) draw(box(e, LEFT - 17, top + 3, 4, 24, GOLD, 100));
    if (on) selected = row;
    fit_text(e, read_text(k), LEFT, top, S_VALUE, RIGHT - LEFT - 40, on ? BRIGHT : NORMAL, 0, 0);
    if (on && row == 5) draw(icon_element(e, ICON_NEXT, RIGHT - 22, top + 2, 26, GOLD));
  } else if (e->type == 13 && x == 562 && e->h == 34 && row != selected) dot(e, LEFT - 19, top + 11, 9, GOLD);
  else if ((e->type == 15 || e->type == 19) && y >= 320 && y < 420) {
    u32 id = read_text(e);
    int line = 348 + (y - 320) / 41 * 34;
    if (id && x == 72) draw(text_element(e, id, EDGE, line, S_TEXT, MUTED, 0, 0));
    else if (id) draw(text_element(e, id, RIGHT, line, S_TEXT, VALUE, 1, 0));
  }
  return 0;
}
// Network addresses: names on the left, addresses on the right as in every other list
static u32 addresses_at;
static El* addresses(El* e, int x, int y) {
  static const char* const NAME[2][3] = {{"MAC address", "Bluetooth address", "IP address"},
                                         {"MAC-Adresse", "Bluetooth-Adresse", "IP-Adresse"}};
  addresses_at = n;
  if (e->type == 14) return box(e, 0, 0, 640, 480, 0, 100);
  if (y == 15) page_title(e, read_text(e));
  int row = (y - 90) / 120, line = TOP + row * PITCH;
  if (y < 90 || y > 380 || x != 90) return 0;
  const u8* s = plain_string(e);
  if ((y - 90) % 120 == 0) write_text(e, NAME[german()][row], EDGE, line, S_ROW, NORMAL, 0, 0);
  else if (s && *s == '*')
    write_text(e, german() ? "Nicht verbunden" : "Not connected", RIGHT, line + 5, S_VALUE, DIM, 1, 0);
  else if (s) write_text(e, (const char*)s, RIGHT, line + 5, S_VALUE, VALUE, 1, 0);
  return 0;
}
// Pixel mapping: the title and the two keys
static u32 mapping_at;
static El* pixel_mapping(El* e, int x, int y) {
  if (e->type == 13 && e->w == 640) {
    mapping_at = n;
    return box(e, 0, 0, 640, 480, 0, 100);
  }
  if (e->type == 15) {
    u32 id = read_text(e);
    if (y == 15) page_title(e, id);
    else if (id) draw(text_element(e, id, x - 239, 440, S_TEXT, MUTED, 0, 0));
    return 0;
  }
  if (e->type != 13 || !(e->image & 0xffffff)) return 0;
  El* k = copy(e);
  place(k, x - 243, 440);
  color(k, MUTED);
  El* i = as_icon(k);
  return i ? i : k;
}
// Time zone: the map stands below the two rows, date and city below the map
static El* time_zone(El* e, int x, int y) {
  fadable = 1;
  if (e->type == 15 || e->type == 19 || e->type == 80) {
    u32 id = read_text(e);
    if (id) draw(text_element(e, city(id), y < 200 ? RIGHT : EDGE, 440, S_TEXT, MUTED, y < 200, 0));
    return 0;
  }
  if (!(e->image & 0xffffff)) return 0;
  El* k = copy(e);
  place(k, x - 27, y + 112);
  return k;
}
// Custom settings C1-C7: number and name instead of boxes
static El* custom_settings(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  int on = rgb(e) == 0, h = TOP - 4 + (y - 68) * 52 / 48;
  if (y < 60 || y > 400) return 0;
  if (e->type == 13 && b >= 0xb1 && b <= 0xb7) {
    char t[3] = {'C', (char)('1' + b - 0xb1), 0};
    write_text(e, t, LEFT, h, S_ROW, on ? GOLD : MUTED, 0, 0);
    if (on) draw(box(e, LEFT - 17, h + 4, 4, 27, GOLD, 100));
  } else if (b == 0x190) {
    dot(e, x + 5, h + 11, 9, GOLD);  // changed and not saved
  } else if (x == 145 && (e->type == 15 || e->type == 80 || e->type == 19)) {
    u32 id = typed_name(e);
    if (id) fit_text(e, id, LEFT + 64, h, S_ROW, RIGHT - LEFT - 64, on ? BRIGHT : NORMAL, 0, 0);
  }
  return 0;
}
