// Photo display: at the bottom a black bar across the full width with shutter speed (gold), aperture, ISO and a fine
// exposure scale; at the top the program (gold), film simulation, image quality and battery. The rest of the picture
// stays free. Elements that are not handled here (warnings, histogram, level ...) stay where they are and only get the
// new colours. This screen works in 720 x 480, in the viewfinder in 640 x 480, where the values sit in the black strips
// above and below the picture. With the camera held upright the firmware turns its elements and places them in 480 x
// 720 (viewfinder 480 x 640); the bar then has two rows. PLACES holds the positions for all four.
#pragma once
#include "toolkit.h"
#include "values.h"
static u32 read_text(El*);
#define PHOTO_BRIGHT 0xf5f2ea
#define FAINT 0xb9b2a6      // on the black bar
#define PHOTO_TOP 0xe2ddd2  // minor things over the picture
#define WARNING 0xe8825c
static u32 frames, photo_at, ev_at, wifi_at, mf_at, ael_at;
static int ev_value, info_on;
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
  P_EYE,
  P_COUNT
};
static const s16 PLACES[4][P_COUNT] = {
    // LCD, viewfinder, both upright
    {32, 13,  28,  412, 428, 36, 184, 292, 638, 608, 618, 26, 654,
     28, 640, 458, 574, 432, 48, 720, 480, 13,  1,   360, 2,  392},
    {20, 2,   22,  454, 454, 26, 140, 226, 574, 546, 552, 21, 594,
     20, 582, 474, 520, 456, 27, 640, 480, 2,   1,   320, 2,  392},
    {24, 13,  28,  618, 632, 34, 170, 272, 24,  24, 386, 26, 422,
     28, 412, 702, 300, 678, 48, 480, 720, 678, 0,  376, 1,  300},
    {36, 6,   22,  562, 570, 26, 152, 234, 36,  36, 392, 21, 418,
     20, 408, 624, 310, 606, 34, 480, 640, 606, 0,  384, 1,  300}};
static const s16* P = PLACES[0];
static inline int is_white(u32 c) {
  return c == 0xffffff || c == 0xcccccc;
}  // the firmware draws a little darker in the viewfinder
static u32 photo_color(El* e) {
  u32 c = rgb(e);
  if (c == 0xff825a || c == 0xcc5a3c) return WARNING;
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
// Exposure scale: nine marks, one per stop; the gold needle stands at the compensation (value in thirds)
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
#define Y_PHOTO P[P_YF]  // top of shutter speed, aperture and ISO
#define X_APERTURE P[P_APERTURE]
#define X_ISO P[P_ISO]
#undef S_PHOTO
#define S_PHOTO P[P_SF]
#define HEAD P[P_YK], P[P_SK]  // upper row and its type size
#define QUALITY P[P_YQUALITY], P[P_SK]
#define UPRIGHT (FW[0] != 0)                      // camera held upright
#define LOCKED (ael_at && frames - ael_at < 160)  // exposure locked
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
static void zoom_factor(El* e, const char* s, int line) {
  write_text(e, s, P[P_MARGIN], P[P_YK] + line * P[P_SK] * 38 / 28, P[P_SK], GOLD, 0, 0);
}
static u32 classic;     // viewfinder, reduced view: only the needle and the lower row
static u32 upright_at;  // last upright element
#include "movie.h"
// Recipe names for FS1 to FS3: the camera has none, so the FUREZ app leaves them in a part of its settings that the
// X-E5 has no use for (texts for the top display of larger models): "FZN1", then 32 bytes per dial position with the
// film and the name. The name counts while the recipe is on and the camera still has that film there. 0 = no name.
#define SETTINGS 0x297b950  // the settings in memory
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
  P = PLACES[finder + 2 * upright];
  if (upright) upright_at = frames;
  const int centre = P[P_W] / 2, middle = P[P_H] / 2, top_row = y < (upright ? 40 : 20), line = upright ? 420 : 560;
  if (e->type == 14 && e->w == 388) {
    wheel_at = frames;
    wheel_list(e);
    return 0;
  }  // film dial: calm list (film.h)
  if (wheel_at && frames - wheel_at < 160 && ((a >= 0x68a8600 && a < 0x68a8a00) || top_row)) return 0;
  if (MOVIE_MODE && !movie_display(e, a, b, t, x, y)) return 0;
  if (a >= 0x6800000 && a < 0x6a00000) {
    if (a == 0x69dbcb0 || (e->type == 14 && x == 670 && y == 20)) return 0;  // touch area
    if (e->type == 13 && b == 0 &&
        ((e->w == 516 && y == 446) || (finder && ((e->w == 388 && e->h == 23) || (e->w == 296 && e->h == 26))) ||
         (upright && ((e->w == 390 && y == 630) || (e->w == 387 && y == 591))))) {
      photo_at = frames;
      classic = e->w == 296 ? frames : 0;
      info_on = 0;
      draw(box(e, 0, BAR, P[P_W], P[P_H] - BAR, 0, 100));
      if (ev_at && frames - ev_at < 60) ev_scale(e, P[P_SCALE], P[P_YS], ev_value);
      return 0;
    }  // lower bar
    if (upright && e->type == 13 && b == 0 && e->w == 163 && y == 662) return 0;  // its second row
    if (finder && e->type == 13 && e->w == 24 && e->h == 93) {
      if (b >= 0x603 && b <= 0x634) {
        ev_value = (int)b - (b >= 0x622 ? 0x62b : 0x612);
        ev_at = frames;
      }
      return 0;
    }
    if (e->type == 13 && e->w == 34 &&
        e->h == 160) {  // exposure scale at the left: note the needle, redraw it at the bottom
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
      if (b == 0 || (b >= 0x635 && b <= 0x638) || b == 0x66b || b == 0x66c) return 0;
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
    if (e->type == 13 && b == 0x5fb && x < 20) return 0;  // symbols above the scale
    if (e->type == 13 && (b == 0x5ed || b == 0x5ee)) return zoom_factor(e, b == 0x5ed ? "1.4x" : "2x", 1), (El*)0;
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
        int h = l * 32 + 30, y0 = y + 44 - h / 2;
        El* k = box(e, centre - wrapped_width / 2 - 28, y0, wrapped_width + 56, h, 0, 72);
        k->a48 = (k->a48 & ~0xffu) | ((e->a48 & 0xff) + 1);
        draw(k);
        wrap(e, centre, y0 + 14, line, 28, 32, PHOTO_BRIGHT, 2);
        return 0;
      }
    }
    if (e->type == 15 && rgb(e) == 0 && e->a10 == 0 && wrap(e, centre, y, line, 28, 32, PHOTO_BRIGHT, 2)) return 0;
    // footer of the focus area choice: a bar as in the photo display, three hints. The firmware never turns it.
    const int hints = finder ? 52 : 92;
    if (y == 446 && e->type == 13 && b == 0 && e->w == 176 && e->h == 30)
      return x == hints ? box(e, 0, PLACES[finder][P_BAR], 720, 480 - PLACES[finder][P_BAR], 0, 100) : 0;
    if (a >= (finder ? 0x68a6800 : 0x68a7000) && a < 0x68a8000 && y == 446 && e->op) {
      int xs = PLACES[finder][P_MARGIN] + (x - hints) / 180 * (finder ? 210 : 240);
      if (e->type == 15) {
        screen720 = 1;
        u32 id = read_text(e);
        if (id) {
          if (finder) fit_text(e, id, xs + 30, 454, 24, 168, PHOTO_BRIGHT, 0, 0);
          else fit_text(e, id, xs + 38, 439, S_HEAD, 192, PHOTO_BRIGHT, 0, 0);
          return 0;
        }
      }
      if (e->type == 13 && e->w == 30) {
        El* k = copy(e);
        place(k, xs, finder ? 455 : 435);
        if (finder) k->w = k->h = 23;
        color(k, FAINT);
        return k;
      }
    }
    if (!upright && t == 0 && y >= 50 && y <= 80 && x >= 300) {
      char z[24];
      if (digits(e, z)) write_text(e, z, centre, 61, S_HEAD, FAINT, 2, 0);
      return 0;
    }  // date at power-on
    if (photo_at && frames - photo_at < 90) {
      int program = upright ? finder ? 593 : 633 : 449;  // row of the program
      if (e->type == 13 && b && (b < 0x444 || b > 0x447) && (b < 0x5c4 || b > 0x5e2) && y == program &&
          (upright || (x >= 136 && x <= 180)) && e->w == 30) {
        El* k = copy(e);
        place(k, P[P_EYE], 11);
        color(k, FAINT);
        return k;
      }  // eye detection: at the top, beside the focus mode
      if (e->type == 13 && b == 0 && (y == program || (finder && y == 457))) return 0;  // box behind the program
      if (e->type == 13 && (b >= 0x736 && b <= 0x739)) return 0;                        // program: the dials show it
      if (e->type == 13 && b >= 0x444 && b <= 0x447 && y >= 440) return 0;              // metering mode
      if (e->type == 13 && (b == 0x1c5 || b == 0x1c6 || b == 0x6b8 || b == 0x6b9)) return 0;  // dial symbols, S.S.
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
        text_glow = 0;
        int l = digits(e, z + 2);
        if (l) {
          u32 c = photo_color(e);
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
      if (position >= 6) {
        char t[4] = "FS1";
        if (position == 9) {
          t[0] = 'C';
          t[1] = 0;
        } else t[2] += position - 6;
        x0 += write_text(e, t, x0, HEAD, GOLD, 0, 1) + 10;
      }
      u32 id = recipe_name(position - 6);
      int h = P[P_SK], h0 = h;
      if (id) h = fit_name(id, h, (upright ? P[P_MF] - 52 * h / 28 : centre - 24) - x0, 0);
      draw(text_element(e, id ? id : film_name(b - 0x597), x0, P[P_YK] + (h0 - h) * 78 / 100, h, PHOTO_BRIGHT, 0, 0));
      return 0;
    }
    if (a >= 0x688c800 && a < 0x688d400 && y >= 400 && y <= (upright ? 625 : 450))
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
    if (e->type == 13 && b >= 0x58a && b <= 0x58f) {
      u32 c = rgb(e);
      if (b != 0x58e) {
        int green = (c >> 8 & 255) > (c >> 16 & 255) && (c >> 8 & 255) > (c & 255);
        draw(image(e, IMAGE_DOT, (upright ? P[P_MF] - 12 : centre) - 6, middle_of(HEAD) - 6, 12, 12,
                   green ? GOLD : photo_color(e)));
      }
      return 0;
    }  // focus: a dot at the top centre, gold = in focus
    if (e->type == 13 && b == 0x540) {
      int shift = ev_value && ev_at && frames - ev_at < 60 ? 58 * P[P_SK] / 28 : 0;  // left of the compensation
      if (MOVIE_MODE) write_text(e, "AEL", P[P_AEL] - shift, P[P_YAEL], P[P_SK], FAINT, 1, 0);
      else if (LOCKED) write_text(e, "AEL", X_QUALITY, QUALITY, GOLD, P[P_QUALITY_ANCHOR], 0);
      ael_at = frames;
      return 0;
    }  // exposure locked: takes the place of the image quality as long as it lasts
    // Grid: fine bright lines with a hint of shadow, below the head line. Level: only the line, gold = level; small
    // marks instead of scales
    if (a >= (finder ? 0x6897800 : 0x6898000) && a < 0x6899800 && e->type == 13 && !b) {
      if (upright_at && frames - upright_at < 120) {
        // The firmware does not turn the grid; the upper edge is always at x = 0, for the other side it flips the whole
        // picture.
        int top = PLACES[finder + 2][P_TOP];
        if (e->w > 400) e = box(e, top, y, P[P_W] - top, e->h, 0, 30);
      } else if (e->h > 400) {
        y = P[P_TOP];
        e = box(e, x, y, e->w, BAR - y, 0, 30);
      }
      El* k = copy(e);
      int q = k->w < k->h;
      if (q) k->w = 1;
      else k->h = 1;
      color(k, PHOTO_BRIGHT);
      k->op = 45;
      draw(k);
      if (q) k->x++;
      else k->y++;
      color(k, 0);
      k->op = 30;
      return k;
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
    if (e->type == 13 && b >= 0x590 && b <= 0x593 && y > 380) {
      mf_at = frames;
      if (b == 0x590) write_text(e, "MF", P[P_MF], HEAD, GOLD, P[P_MF_ANCHOR], 0);
      return 0;
    }  // autofocus is the normal case
    if (a >= (finder ? 0x6912000 : 0x6914000) && a < 0x6917000 && top_row)
      return 0;  // movie format and time: for a moment after the start and after the shutter button is released
    if ((a == 0x68b7e08 || (finder && a == 0x68aec30) || (upright && (a == 0x68bcad0 || a == 0x68b39c8))) && t == 0) {
      char z[24];
      raw_on = 0;
      int l = digits(e, z);
      int beside = mf_at && frames - mf_at < 160 ? 52 * P[P_SK] / 28 : 0;
      if (l && l < 3) write_text(e, z, P[P_MF] + (upright ? -beside : beside), HEAD, WARNING, P[P_MF_ANCHOR], 0);
      return 0;
    }  // frames left: only below 100
    if (!MOVIE_MODE) {
      if (e->type == 13 && top_row) {  // image size and quality as one text
        if (b == 0x7f) {
          if (!LOCKED) write_text(e, "RAW", X_QUALITY, QUALITY, PHOTO_TOP, P[P_QUALITY_ANCHOR], 0);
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
          if (!LOCKED) write_text(e, q, X_QUALITY, QUALITY, PHOTO_TOP, P[P_QUALITY_ANCHOR], 0);
          raw_on = 0;
          return 0;
        }
      }
    }
    if (a == 0x6810188) return 0;  // battery in percent (info display)
    // A calm picture: lasting states that the info screen shows are left out here (only white ones; coloured ones are
    // warnings)
    if (e->type == 13 && b && is_white(rgb(e)) &&
        ((b >= 0x93 && b <= 0x9b) || (b >= 0x786 && b <= 0x78e) || (b >= 0x5c5 && b <= 0x5e2) ||
         (b >= 0x976 && b <= 0x97f) || (b >= 0x746 && b <= 0x74a) || (x < 130 && y >= 30 && y <= 130) ||
         (x >= 660 && y >= 310 && y <= 370 && e->w <= 40)))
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
              b == 0x484 || b == 0x488 ? WARNING
              : b == 0x482             ? GOLD
                                       : PHOTO_TOP);
      return 0;
    }
    return recolor(e);
  }
  screen720 = 0;
  return e;
}
