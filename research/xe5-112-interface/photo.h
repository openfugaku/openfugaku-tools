// Photo display: at the bottom a bar of dark glass across the full width with shutter speed (gold), aperture, ISO and a
// fine exposure scale; at the top the program (gold), film simulation, image quality and battery. The rest of the picture
// stays free. Elements that are not handled here (warnings, histogram, level ...) stay where they are and only get the
// new colours. This screen works in 720 x 480, in the viewfinder in 640 x 480, where the values sit in the black strips
// above and below the picture. With the camera held upright the firmware turns its elements and places them in 480 x
// 720 (viewfinder 480 x 640); the bar then has two rows. PLACES holds the positions for all four.
#pragma once
#include "toolkit.h"
#include "values.h"
static u32 read_text(El*);
#define PHOTO_BRIGHT 0xf5f2ea
#define FAINT 0xb9b2a6      // on the bar
#define PHOTO_TOP 0xe2ddd2  // minor things over the picture
#define WARNING 0xe8825c
#define PHOTO_ELEMENT(a) (a >= 0x67fdb00 && a < 0x6a00000)  // the elements of the photo display
static u32 frames, photo_at, ev_at, wifi_at, mf_at, ael_at, few_at, plug_at, custom_at;
static int ev_value, info_on, custom;
static u32 ev_series;  // exposures of a bracketing series, one bit per third
enum {
  P_MARGIN,
  P_YK,
  P_SK,
  P_BAR,
  P_YF,
  P_SF,
  P_APERTURE,
  P_ISO,
  P_QUALITY,
  P_QUALITY2,
  P_RADIO,
  P_SRADIO,
  P_BATTERY,
  P_SA,
  P_SCALE,
  P_YS,
  P_AEL,
  P_YAEL,
  P_TOP,
  P_W,
  P_H,
  P_YQUALITY,
  P_QUALITY_ANCHOR,
  P_MF,
  P_MF_ANCHOR,
  P_COUNT
};
static const s16 PLACES[5][P_COUNT] = {
    // LCD, viewfinder, both upright; LCD with a 16:9 picture: the values lie in the black strip below it
    {32, 13,  28,  412, 428, 36, 184, 292, 638, 608, 618, 26, 654,
     28, 640, 458, 574, 432, 48, 720, 480, 13,  1,   360, 2},
    {20, 2,   22,  454, 454, 26, 140, 226, 574, 546, 552, 21, 594,
     20, 582, 474, 520, 456, 27, 640, 480, 2,   1,   320, 2},
    {24, 13,  28,  618, 632, 34, 170, 272, 24,  24, 386, 26, 422,
     28, 412, 702, 300, 678, 48, 480, 720, 678, 0,  376, 1},
    {36, 6,   22,  562, 570, 26, 152, 234, 36,  36, 392, 21, 418,
     20, 408, 624, 310, 606, 34, 480, 640, 606, 0,  384, 1},
    {32, 13,  28,  442, 447, 28, 160, 254, 638, 608, 618, 26, 654,
     28, 640, 474, 574, 447, 48, 720, 480, 13,  1,   360, 2}};
static const s16* P = PLACES[0];
static inline int is_white(u32 c) {
  return c == 0xffffff || c == 0xcccccc;
}  // the firmware draws a little darker in the viewfinder
static u32 photo_color(El* e) {
  u32 c = rgb(e);
  if (c == 0xff825a || c == 0xcc5a3c || c == 0xe10000 || c == 0xb40000) return WARNING;
  if (c == 0xcccccc || c == 0x6ebecc || c == 0xff1400) return PHOTO_BRIGHT;
  if (c == 0x8cc8ff || c == 0xffffff || c == 0xe1be00) return PHOTO_BRIGHT;
  return c;
}
static El* recolor(El* e) {
  u32 c = rgb(e), f = photo_color(e);
  if (c == f) return e;
  El* k = copy(e);
  color(k, f);
  return k;
}
static int digits(El* e, char* z) {
  const u8* s = (const u8*)(u64)e->a10;
  int i = 0;
  if (s)
    for (; i < 18 && s[i]; i++) z[i] = s[i];
  z[i] = 0;
  return i;
}
// Middle of the capitals of a text, where the symbols beside it stand
static inline int middle_of(int top, int size) { return top + size * 48 / 100; }
static void battery(El* m, int x, int middle, int g, int level, u32 c) {
  int b = 34 * g / 28, h = 15 * g / 28, y = middle - h / 2, gap = (4 * g + 14) / 28;
  for (int i = -1; i <= 1; i += 2) {  // dark edge all around, like that of the text
    El* s = image(m, IMAGE_BATTERY, x + i, y + i, b, h, 0);
    s->op = 35;
    draw(s);
  }
  draw(image(m, IMAGE_BATTERY, x, y, b, h, c));
  int w = (30 * g / 28 - 2 * gap) * level / 100;
  if (w > 0) draw(image(m, IMAGE_CHARGE, x + gap, y + gap, w, h - 2 * gap, c));
}
// Exposure scale: nine marks, one per stop; the gold needle stands at the compensation (value in thirds), points below
// it at the exposures of a bracketing series
#define BAR P[P_BAR]  // top of the bar
static void ev_scale(El* m, int x, int y, int value) {
  int g = P[P_SK], long_mark = 15 * g / 28, short_mark = 10 * g / 28, needle = 24 * g / 28;
  for (int i = -4; i <= 4; i++)
    if (i || value) {
      int h = i & 1 ? short_mark : long_mark;
      draw(box(m, x + i * 10 * g / 28, y - h, 2, h, FAINT, i ? 60 : 100));
    }
  int p = value * 10 * g / 84, r = 42 * g / 28;
  if (p < -r) p = -r;
  if (p > r) p = r;
  draw(box(m, x + p - (value ? 1 : 0), y - needle, 3, needle, GOLD, 100));
  for (int i = -12; i <= 12; i++)
    if (ev_series >> (i + 15) & 1) draw(box(m, x + i * 10 * g / 84, y + 4 * g / 28, 3, 3, GOLD, 100));
  ev_series = 0;
  if (value) {
    char z[8];
    int n = 0, b = value < 0 ? -value : value;
    z[n++] = value < 0 ? '-' : '+';
    z[n++] = '0' + b / 3;
    if (b % 3) {
      z[n++] = '.';
      z[n++] = b % 3 == 1 ? '3' : '7';
    }
    z[n] = 0;
    // upright the ISO value fills the first row: the compensation goes into the second, close to the scale
    if (P[P_W] < P[P_H]) write_text(m, z, x - 54 * g / 28, P[P_YQUALITY], g, GOLD, 1, 0);
    else write_text(m, z, x - 62 * g / 28, P[P_YF] + (P[P_SF] - g) * 78 / 100, g, GOLD, 1, 0);
  }
}
// Two sets of marks for the exposures of a series: 31 positions on the scale to 5, 19 on the scale to 3
static void series_mark(u32 i) {
  i %= 50;
  ev_series |= 1u << (i < 31 ? i : i - 25);
}
#define Y_PHOTO P[P_YF]  // top of shutter speed, aperture and ISO
#define X_APERTURE P[P_APERTURE]
#define X_ISO P[P_ISO]
#undef S_PHOTO
#define S_PHOTO P[P_SF]
#define HEAD P[P_YK], P[P_SK]  // upper row and its type size
#define QUALITY P[P_YQUALITY], P[P_SK]
#define UPRIGHT (FW[0] != 0)                      // camera held upright
#define LOCKED (ael_at && frames - ael_at < 160)  // exposure locked
static int ael_here, quality_waits;               // in this picture: the lock, the image quality without its place
// Film dial: the firmware keeps its position as a number (0-4 and 7 films, 8-10 = FS1-FS3, 11 = C); here in dial order
// 0-9
static u32 wheel_at;
static int dial_position(void) {
  static const signed char F[12] = {0, 1, 2, 3, 4, -1, -1, 5, 6, 7, 8, 9};
  u32 v = *(volatile u32*)0x2a82b08;
  return v < 12 ? F[v] : -1;
}
static u32 film_name(int i) {
  int l;
  const char* t = name(NAMES_TILE, 0xff + i, &l);
  return t ? store_text_n(t + 5, l - 5) : 0;
}
static void wheel_list(El* e);
static u32 shutter_color(u32 c) { return c == PHOTO_BRIGHT ? GOLD : c; }
static const char* iso_kind = "ISO";
#define X_QUALITY                                                                                                      \
  (wifi_at && frames - wifi_at < 160                                                                                   \
       ? P[P_QUALITY2]                                                                                                 \
       : P[P_QUALITY])  // right edge of the image quality; Bluetooth or Wi-Fi sits between it and the battery
static int raw_on;      // RAW as well
static int wrap(El* e, int x, int y, int width, int h, int step, u32 c, int anchor);
static u32 message;
static int wrapped_width;  // longest line of the last wrapped text
// Zoom, in the accent colour under the recipe: the factor of the digital teleconverter, or of the focus check
// takes the place of the recipe, which the focus check does not show
#define SHOWN(at) (at && frames - at < 160)
#define Y_MODES (P[P_YK] + P[P_SK] * 38 / 28)
static void zoom_factor(El* e, const char* s, int line) {
  write_text(e, s, P[P_MARGIN], line ? Y_MODES : P[P_YK], P[P_SK], GOLD, 0, 0);
}
// What changes the next picture stands in the same row, one sign beside the other: teleconverter, what the autofocus
// looks for (it stays, so it comes first), self-timer, drive mode, flash with its compensation, locks
static u32 mode_at[8];
static int mode_place(int i) {
  int x = P[P_MARGIN];
  for (int j = 0; j < i; j++)
    if (SHOWN(mode_at[j])) x += (j ? 40 : 64) * P[P_SK] / 28;
  mode_at[i] = frames;
  return x;
}
static int mode_of(u32 b) {
  if (b >= 0x542 && b <= 0x54c) return 1;  // animal ... train, eye, face
  if ((b >= 0x706 && b <= 0x708) || b == 0x7c2) return 2;
  if ((b >= 0x50a && b <= 0x52c) || (b >= 0x718 && b <= 0x725)) return 3;
  if (b >= 0x57a && b <= 0x581) return 4;
  if (b >= 0x55c && b <= 0x579) return 5;
  return b == 0x84c ? 6 : b == 0x480 ? 7 : 0;
}
// Image quality in the room that is left: next to it at the top focus point or MF and the frames left, upright the
// compensation. First a little smaller, then without the last word.
static void quality(El* e, char* q) {
  const int g = P[P_SK], x = X_QUALITY, upright = !P[P_QUALITY_ANCHOR];
  const int beside = SHOWN(few_at) ? 78 : SHOWN(mf_at) ? 30 : 14;
  const int room = upright ? P[P_SCALE] - 104 * g / 28 - x - 10 : x - P[P_MF] - beside * g / 28;
  int h = g;
  u32 id = store_text(q);
  while (h > g * 6 / 7 && text_width(slot_text(id), h, 0) > room) h--;
  if (text_width(slot_text(id), h, 0) > room) {
    q[raw_on ? 10 : 4] = 0;
    h = g;
    id = store_text(q);
  }
  draw(text_element(e, id, x, P[P_YQUALITY] + (g - h) * 78 / 100, h, PHOTO_TOP, P[P_QUALITY_ANCHOR], 0));
}
// A picture is complete. The lock comes after the image quality, whose place it takes: when it has gone, one more
// picture brings that back at once.
static void photo_done(void) {
  static u32 before;
  if (frames - before < 12) return;  // not the live view
  before = frames;
  if (!ael_here) {
    ael_at = 0;
    if (quality_waits) draw_again();
  }
  ael_here = quality_waits = 0;
}
static u32 classic;     // viewfinder, reduced view: only the needle and the lower row
static u32 upright_at;  // last upright element
#include "movie.h"
#define SETTINGS 0x297b950  // the settings in memory
// The picture is flatter than the screen: photos in 16:9 (L, M, S), movies in all formats but 9:16, 3:2 and 1.38:1
static int flat(void) {
  u32 v = *(volatile u8*)(u64)(SETTINGS + (MOVIE_MODE ? 0x1161b : 0x6a2));  // UI_SETP_MOVIE_ASPECT, size and format
  return MOVIE_MODE ? v < 2 || v == 4 || v > 5 : v == 2 || v == 11 || v == 20;
}
// Recipe names for FS1 to FS3: the camera has none, so the FUREZ app leaves them in a part of its settings that the
// X-E5 has no use for (texts for the top display of larger models): "FZN1", then 32 bytes per dial position with the
// film and the name. The name counts while the recipe is on and the camera still has that film there. 0 = no name.
static u32 recipe_name(int i) {
  const u8* t = (const u8*)(SETTINGS + 5804);
  if (i < 0 || i > 2 || MOVIE_MODE || *(const u32*)t != 0x314e5a46) return 0;  // movies have films of their own
  t += 4 + 32 * i;
  if (*t++ != *(const u8*)(u64)(SETTINGS + 1831 + 3 * i) || !*(const u8*)(u64)(SETTINGS + 34340 + i)) return 0;
  int l = 0;
  while (l < 25 && t[l] >= ' ' && t[l] <= '~') l++;
  return l ? store_text_n((const char*)t, l) : 0;
}
// A name within `max`: up to a quarter smaller, then without its last letters. Returns the type size.
static int fit_name(u32 id, int h, int max, int bold) {
  u16* t = slot_text(id);
  int h0 = h, l = 0;
  while (h > h0 * 3 / 4 && text_width(t, h, bold) > max) h--;
  while (t[l]) l++;
  while (l > 1 && (text_width(t, h, bold) > max || t[l - 1] == ' ')) t[--l] = 0;
  return h;
}
static El* photo(El* e, u32 a, int x, int y) {
  frames++;
  u32 b = e->image & 0xffffff;
  int t = (e->type == 4 && a != 0x6810188) || e->type == 11 ? 0 : (int)e->type;
  const int finder = FINDER, upright = UPRIGHT;
  screen720 = 1;
  P = PLACES[!finder && !upright && flat() ? 4 : finder + 2 * upright];
  if (upright) upright_at = frames;
  const int centre = P[P_W] / 2, middle = P[P_H] / 2, top_row = y < (upright ? 40 : 20), line = upright ? 420 : 560;
  if (e->type == 14 && e->w == 388) {
    wheel_at = frames;
    wheel_list(e);
    return 0;
  }  // film dial: calm list (film.h)
  if (wheel_at && frames - wheel_at < 160 && ((a >= 0x68a8600 && a < 0x68a8a00) || top_row)) return 0;
  if (MOVIE_MODE && !movie_display(e, a, b, t, x, y)) return 0;
  if (PHOTO_ELEMENT(a)) {
    if (a == 0x69dbcb0 || (e->type == 14 && x == 670 && y == 20)) return 0;  // touch area
    if (e->type == 13 && b == 0 &&
        ((e->w == 516 && y == 446) || (finder && ((e->w == 388 && e->h == 23) || (e->w == 296 && e->h == 26))) ||
         (upright && ((e->w == 390 && y == 630) || (e->w == 387 && y == 591))))) {
      photo_at = frames;
      classic = e->w == 296 ? frames : 0;
      info_on = 0;
      draw(box(e, 0, BAR, P[P_W], P[P_H] - BAR, 0, 55));  // glass: the whole picture stays in sight
      if (ev_at && frames - ev_at < 60) ev_scale(e, P[P_SCALE], P[P_YS], ev_value);
      return 0;
    }  // lower bar
    if (upright && e->type == 13 && b == 0 && e->w == 163 && y == 662) return 0;  // its second row
    if (finder && e->type == 13 && e->w == 24 && (e->h == 93 || e->h == 138)) {
      if (b >= 0x374 && b <= 0x3d7) series_mark(b - 0x374);
      if (b >= 0x603 && b <= 0x634) {
        ev_value = (int)b - (b >= 0x622 ? 0x62b : 0x612);
        ev_at = frames;
      }
      return 0;
    }
    if (e->type == 13 && e->w == 34 &&
        (e->h == 160 || e->h == 240)) {  // exposure scale at the left: note the needle, redraw it at the bottom
      if (b >= 0x3dc && b <= 0x43f) return series_mark(b - 0x3dc), (El*)0;
      if (b >= 0x658 && b <= 0x66a) {
        ev_value = (int)b - 0x661;
        ev_at = frames;
        return 0;
      }
      if (b >= 0x639 && b <= 0x657) {
        ev_value = (int)b - 0x648;
        ev_at = frames;
        return 0;
      }
      if (b == 0 || (b >= 0x635 && b <= 0x638) || b == 0x66b || b == 0x66c || (b >= 0x440 && b <= 0x443) || b == 0x6a2)
        return 0;
    }
    if (finder && e->type == 13 && e->w == 60 && e->h == 220) {
      if (b >= 0x68e && b <= 0x6a0) {
        ev_value = (int)b - 0x697;
        ev_at = frames;
      } else if (b >= 0x66f && b <= 0x68d) {
        ev_value = (int)b - 0x67e;
        ev_at = frames;
      }
      return 0;
    }  // large needle of the reduced view: the same scale at the bottom
    if (e->type == 13 && b >= 0x5fa && b <= 0x5fe && x < 20) return 0;  // symbols above the scale
    if (e->type == 13 && (b == 0x5ed || b == 0x5ee)) {
      mode_place(0);
      zoom_factor(e, b == 0x5ed ? "1.4x" : "2x", 1);
      return 0;
    }
    if (e->type == 13 && mode_of(b)) {
      const int g = P[P_SK], h = 30 * g / 28, w = b == 0x84c ? h / 2 : h;
      return image(e, e->image, mode_place(mode_of(b)), middle_of(Y_MODES, g) - h / 2, w, h, PHOTO_TOP);
    }
    if (e->type == 13 && (b == 0xe9 || b == 0x552 || b == 0x44a)) {  // autofocus, too warm, fan: under the battery
      const int g = P[P_SK], h = 34 * g / 28, i = b == 0x44a ? 0 : b == 0xe9 ? 1 : 2;  // upright 2 is the focus dot
      return image(e, e->image, P[P_BATTERY] - i * h * 5 / 4, middle_of(Y_MODES, g) - h / 2, h, h, WARNING);
    }
    // Warnings of the upper row (card, lens ...): their boxes and the "!" go, the text stands on glass below our rows
    const int warning =
        (a >= 0x6815b00 && a < 0x6816100) || (a >= 0x6822000 && a < 0x6832000) || (a >= 0x6852200 && a < 0x6864300);
    if (warning && e->type == 13) return 0;
    if (e->type == 21) {  // focus check: the whole picture as a frame, in it the part that is shown
      static u32 whole;
      const u32 size = e->w + e->h;
      if (is_white(rgb(e))) {
        whole = size;
        return e;
      }
      color(e, GOLD);
      draw(e);  // before the text: upright the frame would be missing after it
      const u32 f = size ? (whole + size / 2) / size : 0;
      char z[4] = {(char)('0' + f / 10), (char)('0' + f % 10), 'x', 0};
      if (f < 100) zoom_factor(e, z + (f < 10), 0);
      return 0;
    }
    if (e->type == 13 && a >= 0x6969000 && a < 0x699c000 && (b || (rgb(e) != 0xffffff && rgb(e) != 0xcccccc))) {
      // Signs in messages: black on white in the firmware, here bright on glass. The functions of the command dial are
      // words, the chosen one is gold.
      const int dial = a >= 0x6987200 && a < 0x6992000, chosen = dial && !rgb(e), i = b == 0x740 ? 8 : (int)b - 0xd4;
      if (!b) {
        if (rgb(e) || (message && frames - message < 4)) return 0;
        message = frames;
        return box(e, x - 20, y - 6, e->w + 40, e->h + 12, 0, 72);
      }
      if (dial && i >= 0 && i < 9) {
        static const char* const DIAL[] = {"T", "F", "Shift", "S.S.", "\261", "ISO", "Film", "3:2", "Scene"};
        const int g = P[P_SK];
        write_text(e, DIAL[i], x + e->w / 2, y + e->h / 2 - middle_of(0, g), g, chosen ? GOLD : PHOTO_BRIGHT, 2, 0);
        return 0;
      }
      El* k = copy(e);
      color(k, PHOTO_BRIGHT);
      return k;
    }
    // messages: bright text on dark glass instead of black on white
    if (e->type == 13 && b == 0 && e->w >= 200 && e->h >= 30 && e->h <= 160 && rgb(e) == 0xffffff) {
      if (message && frames - message < 4) return 0;
      message = frames;
      return box(e, x - 20, y - 14, e->w + 40, e->h + 28, 0, 72);
    }
    if (e->type == 15 && rgb(e) == 0 && e->a10 == 0 &&
        (!message ||
         frames - message > 3)) {  // the text comes before its box: the glass follows the text and centres on it
      int l = wrap(e, 0, 0, line, 28, 0, PHOTO_BRIGHT, 2);
      if (l) {
        message = frames;
        int h = l * 32 + 30, y0 = warning ? P[P_TOP] + 40 : y + 44 - h / 2;
        El* k = box(e, centre - wrapped_width / 2 - 28, y0, wrapped_width + 56, h, 0, 72);
        k->a48 = (k->a48 & ~0xffu) | ((e->a48 & 0xff) + 1);
        draw(k);
        wrap(e, centre, y0 + 14, line, 28, 32, warning ? WARNING : PHOTO_BRIGHT, 2);
        return 0;
      }
    }
    if (e->type == 15 && rgb(e) == 0 && e->a10 == 0 && (warning || wrap(e, centre, y, line, 28, 32, PHOTO_BRIGHT, 2)))
      return 0;
    if (!upright && t == 0 && y >= 50 && y <= 80 && x >= 300) {
      char z[24];
      if (digits(e, z)) write_text(e, z, centre, 61, S_HEAD, FAINT, 2, 0);
      return 0;
    }  // date at power-on
    if (photo_at && frames - photo_at < 90) {
      int program = upright ? finder ? 593 : 633 : 449;                   // row of the program
      if (e->type == 13 && (b == 0x283 || (b >= 0x759 && b <= 0x75e))) {  // C1 to C7: beside the film simulation
        custom = b == 0x283 ? 1 : (int)b - 0x757;
        custom_at = frames;
        return 0;
      }
      if (e->type == 13 && b == 0 && (y == program || (finder && y == 457))) return 0;  // box behind the program
      if (e->type == 13 && ((b >= 0x736 && b <= 0x73a) || b == 0x785)) return 0;        // program: the dials show it
      if (e->type == 13 && b >= 0x444 && b <= 0x447 && y >= 440) return 0;              // metering mode
      if (e->type == 13 && (b == 0x1c5 || b == 0x1c6 || b == 0x473 || b == 0x554 || b == 0x6b8 || b == 0x6b9 ||
                            b == 0x2fc || b == 0x786))
        return 0;  // dial symbols, S.S., the sign before the compensation
      if (e->type == 13 && (b == 0x555 || (y == 459 && b >= 0x4a0 && (b < 0x6a4 || b > 0x6b1))))
        return 0;  // F; symbols of the reduced view
      if (e->type == 13 && b >= 0x6a4 && b <= 0x6b1) {
        static const u8 KIND[14] = {1, 1, 1, 1, 2, 3, 0, 1, 1, 1, 1, 2, 3, 0};
        static const char* const N[4] = {"ISO ", "ISO A ", "ISO H ", "ISO L "};
        iso_kind = N[KIND[b - 0x6a4]];
        return 0;
      }
      if (t == 0 && y >= 440) {
        char z[28];
        int l = digits(e, z + 2);
        if (l) {
          u32 c = photo_color(e);
          if (a >= 0x69cbf00 && a < 0x69cd000 && l == 4 && z[4] == '.') {  // compensation as a number: "-1.3"
            ev_value = (z[3] - '0') * 3 + (z[5] - '0') / 3;
            if (z[2] == '-') ev_value = -ev_value;
            ev_at = frames;
            return 0;
          }
          if (a >= 0x69d4000 && a < 0x69d9000) {
            int fraction = 1;
            for (int i = 0; i < l; i++)
              if (!((z[2 + i] >= '0' && z[2 + i] <= '9') || z[2 + i] == '.')) fraction = 0;
            char* s = z + 2;
            if (fraction) {
              s = z;
              z[0] = '1';
              z[1] = '/';
            }
            fit_text(e, store_text(s), P[P_MARGIN], Y_PHOTO, S_PHOTO, X_APERTURE - P[P_MARGIN] - 14, shutter_color(c),
                     0, 1);
            return 0;
          }
          if (a >= 0x68a4000 && a < 0x68a8800) {
            z[0] = 'f';
            z[1] = '/';
            write_text(e, z, X_APERTURE, Y_PHOTO, S_PHOTO, c, 0, 1);
            return 0;
          }
          if (a >= 0x68ed000 && a < 0x68f6000) {
            char t[32];
            int k = 0;
            for (const char* q = iso_kind; *q;) t[k++] = *q++;
            for (int i = 0; i <= l; i++) t[k++] = z[2 + i];
            write_text(e, t, X_ISO, Y_PHOTO, S_PHOTO, c, 0, 1);
            return 0;
          }
        }
      }
    }
    if (e->type == 13 && b >= 0x597 && b <= 0x5aa && (upright ? x >= 440 : finder ? y < 20 : x >= 640)) {
      int x0 = P[P_MARGIN], position = dial_position();
      const int own = SHOWN(custom_at);
      if (position >= 6 || own) {
        char t[4] = "FS1";
        if (position == 9 || own) {
          t[0] = 'C';
          t[1] = own ? '0' + custom : 0;
          t[2] = 0;
        } else t[2] += position - 6;
        x0 += write_text(e, t, x0, HEAD, GOLD, 0, 1) + 10;
      }
      u32 id = recipe_name(position - 6);
      int h = P[P_SK], h0 = h;
      if (id) h = fit_name(id, h, (upright ? P[P_MF] - (SHOWN(few_at) ? 94 : 52) * h / 28 : centre - 24) - x0, 0);
      draw(text_element(e, id ? id : film_name(b - 0x597), x0, P[P_YK] + (h0 - h) * 78 / 100, h, PHOTO_BRIGHT, 0, 0));
      return 0;
    }
    if ((a >= 0x688c800 && a < 0x688d400 && y >= 400 && y <= (upright ? 625 : 450)) ||
        (e->type == 13 && (b == 0x589 || b == 0x58a)))
      return 0;  // distance scale in MF: the picture stays free
    if (e->type == 13 && b >= 0x5c4 && b <= 0x5e2 && rgb(e) != 0xff825a &&
        rgb(e) != 0xcc5a3c) {  // radio: a small symbol before the battery, bright while connected
      int wifi = b >= 0x5c5 && b <= 0x5c8;
      if (!info_on && (wifi || b == 0x5c9)) {
        wifi_at = frames;
        El* k = copy(e);
        k->w = k->h = P[P_SRADIO];
        k->image = 0xff000000 | (wifi ? 0x5c8 : 0x5c9);
        place(k, P[P_RADIO], middle_of(HEAD) - P[P_SRADIO] / 2);
        color(k, PHOTO_TOP);
        k->op = is_white(rgb(e)) ? 100 : 70;
        return k;
      }
      return 0;
    }
    if (e->type == 13 && ((b >= 0x58b && b <= 0x58f) || (b >= 0x594 && b <= 0x596))) {
      u32 c = rgb(e);
      if (b != 0x58e) {
        int green = (c >> 8 & 255) > (c >> 16 & 255) && (c >> 8 & 255) > (c & 255);
        const int below = SHOWN(mf_at) ? 26 * P[P_SK] / 28 : 0;  // the row belongs to MF
        draw(image(e, IMAGE_DOT, (upright ? P[P_MF] - 12 : centre) - 6, middle_of(HEAD) + below - 6, 12, 12,
                   green ? GOLD : photo_color(e)));
      }
      return 0;
    }  // focus: a dot at the top centre, gold = in focus
    if (e->type == 13 && b == 0x540) {
      int shift = ev_value && ev_at && frames - ev_at < 60 ? 58 * P[P_SK] / 28 : 0;  // left of the compensation
      if (MOVIE_MODE) write_text(e, "AEL", P[P_AEL] - shift, P[P_YAEL], P[P_SK], FAINT, 1, 0);
      else if (LOCKED) write_text(e, "AEL", X_QUALITY, QUALITY, GOLD, P[P_QUALITY_ANCHOR], 0);
      ael_at = frames;
      ael_here = 1;
      return 0;
    }  // exposure locked: takes the place of the image quality as long as it lasts
    // Grid: one fine bright line from edge to edge, behind the head line only faint (in the viewfinder and with a 16:9
    // picture that lies above it). A breath of dark on both sides keeps it in sight on snow. Level: only the line, gold = level; small
    // marks instead of scales
    if (a >= (finder ? 0x6897800 : 0x6898000) && a < 0x6899800 && e->type == 13 && !b) {
      // The firmware does not turn the grid; upright the upper edge is always at x = 0, for the other side it flips the
      // whole picture.
      const int turned = upright_at && frames - upright_at < 120, lying = e->w > e->h;
      int top = lying == turned && turned >= finder && P != PLACES[4] ? PLACES[finder + 2 * turned][P_TOP] : 0;
      El* k = copy(e);
      for (int i = top ? 0 : 2; i < 4; i++) {  // the part behind the head line, the rest; each time dark, bright
        int from = i < 2 ? 0 : top, to = i < 2 ? top : lying ? e->w : e->h, wide = i & 1 ? 1 : 3;
        color(k, i & 1 ? PHOTO_TOP : 0);
        k->op = i == 0 ? 4 : i == 1 ? 22 : i == 2 ? 10 : 56;
        k->x = e->x + (lying ? from : -(wide / 2));
        k->y = e->y + (lying ? -(wide / 2) : from);
        k->w = lying ? to - from : wide;
        k->h = lying ? wide : to - from;
        draw(k);
      }
      return 0;
    }
    if (e->type == 14 && b >= 0x6cb && b <= 0x6d2) return 0;
    if (e->type == 13 && !b && y >= middle - 3 && y <= middle && (e->w == 160 || e->w == 142) && e->h <= 3) return 0;
    if (e->type == 13 && b == 0x6ca) {
      int level_now = e->g > e->r;
      El* k = copy(e);
      color(k, level_now ? GOLD : PHOTO_BRIGHT);
      if (!level_now && e->w > 799)
        for (int i = 0; i < 2; i++) {
          El* m = box(e, centre + (i ? 140 : -164), middle, 24, 2, PHOTO_BRIGHT, 70);
          m->a58 = 0;
          draw(m);
        }
      return k;
    }
    if (e->type == 13 && ((b >= 0x590 && b <= 0x593 && y > 380) || b == 0x44b)) {
      mf_at = frames;
      if (b == 0x590 || b == 0x44b) write_text(e, b == 0x590 ? "MF" : "AFL", P[P_MF], HEAD, GOLD, P[P_MF_ANCHOR], 0);
      return 0;
    }  // autofocus is the normal case
    if (e->type == 13 && b == 0x757) {  // power through the cable: the battery is gold
      plug_at = frames;
      return 0;
    }
    if (a >= (finder ? 0x6912000 : 0x6914000) && a < 0x6917000 && top_row)
      return 0;  // movie format and time: for a moment after the start and after the shutter button is released
    if ((a == 0x68b7e08 || (finder && a == 0x68aec30) || (upright && (a == 0x68bcad0 || a == 0x68b39c8))) && t == 0) {
      char z[24];
      raw_on = 0;
      int l = digits(e, z);
      const int beside = 52 * P[P_SK] / 28;
      if (l && l < 3) {
        few_at = frames;
        write_text(e, z, P[P_MF] + (upright ? -beside : beside), HEAD, WARNING, P[P_MF_ANCHOR], 0);
      }
      return 0;
    }  // frames left: only below 100, beside the place of focus point and MF
    if (!MOVIE_MODE) {
      if (e->type == 13 && top_row) {  // image size and quality as one text
        if (b == 0x7f) {
          if (LOCKED) quality_waits = 1;
          else write_text(e, "RAW", X_QUALITY, QUALITY, PHOTO_TOP, P[P_QUALITY_ANCHOR], 0);
          return 0;
        }
        if (b >= 0x7c && b <= 0x7e) return 0;
        if ((b >= 0x5b9 && b <= 0x5bb) || (b >= 0xac && b <= 0xae)) {
          raw_on = 1;
          return 0;
        }
        if (b >= 0x5c0 && b <= 0x5c3) {
          static const char* const Q[2][4] = {{"JPEG Super Fine", "JPEG Fine", "JPEG Normal", "HEIF"},
                                              {"JPEG superfein", "JPEG fein", "JPEG normal", "HEIF"}};
          char q[24];
          int k = 0;
          if (raw_on)
            for (const char* w = "RAW + "; *w;) q[k++] = *w++;
          for (const char* w = Q[german()][b - 0x5c0]; (q[k] = *w++);) k++;
          if (LOCKED) quality_waits = 1;
          else quality(e, q);
          raw_on = 0;
          return 0;
        }
      }
    }
    if (a == 0x6810188) return 0;                                            // battery in percent (info display)
    if (e->type == 13 && ((b >= 0x93 && b <= 0x9d) || b == 0x52d || b == 0x5b0 || b == 0x541)) {
      // Bright screen, arrows below the sign of the autofocus, dynamic range. Of that only what the firmware draws in
      // yellow is shown, small under the battery: the ISO value does not allow the range that is set.
      if (b >= 0x98 && b <= 0x9b && !is_white(rgb(e))) {
        char z[] = "DR 100";
        z[3] += (1 << (b - 0x98)) - 1;
        write_text(e, z, P[P_BATTERY] + 34 * P[P_SK] / 28, Y_MODES, P[P_SRADIO], PHOTO_TOP, 1, 0);
      }
      return 0;
    }
    // A calm picture: lasting states that the info screen shows are left out here (only white ones; coloured ones are
    // warnings)
    if (e->type == 13 && b && is_white(rgb(e)) &&
        ((b >= 0x786 && b <= 0x790) || (b >= 0x5c5 && b <= 0x5e2) ||
         (b >= 0x84d && b <= 0x877) || (b >= 0x54d && b <= 0x551) || b == 0x44c || b == 0x48c || b == 0x6d3 ||
         b == 0x7bb || b == 0x7bc || (b >= 0x976 && b <= 0x97f) || (b >= 0x746 && b <= 0x756) ||
         (x < 130 && y >= 30 && y <= 130) || (x >= 660 && y >= 310 && y <= 370 && e->w <= 40)))
      return 0;
    if ((t == 0 || t == 15) && x < 150 && y >= 30 && y <= 130 && is_white(rgb(e))) return 0;  // number of transfers
    if (e->type == 13 && ((e->w == 30 && e->h == 14) || (finder && e->w == 26 && e->h == 12)) && b >= 0x480 &&
        b <= 0x48f) {
      static const u8 V[8] = {0, 100, 100, 0, 80, 60, 40, 20};
      int v = b >= 0x481 && b <= 0x488 ? V[b - 0x481] : 100, kl = classic && frames - classic < 30;
      if (kl && v > 40 && b != 0x482) return 0;
      battery(e,
              info_on ? P[P_RADIO] + 12
              : kl    ? 476
                      : P[P_BATTERY],
              kl ? 467 : middle_of(HEAD), P[P_SA], v,
              b == 0x484 || b == 0x488       ? WARNING
              : b == 0x482 || SHOWN(plug_at) ? GOLD
                                             : PHOTO_TOP);
      return 0;
    }
    // Every other sign: a little smaller, and never in our rows
    if (e->type == 13 && b && e->w <= 80 && e->h <= 44 && photo_at && frames - photo_at < 160 && !info_on) {
      El* k = copy(recolor(e));
      const int top =
          Y_MODES + (x < 250 ? 34 * P[P_SK] / 28 : 0);  // under the head row, at the left also under the modes
      int low = BAR - 6;
      if (e->w == 36) {
        k->w = 30;
        k->h = e->h * 5 / 6;
        low -= k->h;
        k->x += 3;
        y += (e->h - k->h) / 2;
      } else low -= e->h;
      k->y2 += (y < top ? top : y > low ? low : y) - (k->y + k->y2);
      return k;
    }
    return recolor(e);
  }
  screen720 = 0;
  return e;
}
