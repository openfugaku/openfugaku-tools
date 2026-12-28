// Info display (DISP): status at the top, program, shutter speed, aperture and ISO large in the middle, a table without
// boxes below. The name small and quiet, the value below it; five columns of 125 pixels leave room for long values. 720
// x 480.
#pragma once
#include "toolkit.h"
#include "photo.h"
static const char* const INFO_NAME[16] = {"DR", "WB", "Film", "Grain", "AE",  "High",    "Shadow", "Color", "Sharp",
                                          0,    "NR", "CCR",  "CCB",   "SSK", "Clarity", "FL"};  // images 0x9e4-0x9f3
static int table_x, table_dx, table_y;                // left edge, column width, first row
#define TABLE_Y(y) (table_y + ((y) - 316) / 42 * 50)  // rows of the table
static El* info_display(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  screen720 = 1;
  info_on = 1;
  if (e->type == 14) return e;
  if (e->type == 13 && b == 0) {
    if (e->w == 720) return e;  // black background
    if (e->h == 2 || e->w == 2) {
      El* k = copy(e);
      color(k, DIM);
      return k;
    }  // picture area
    if (e->w == 240 || e->w == 0 || e->op == 0) return e;
    if (y >= 300 || (x == 55 && e->w == 56)) return 0;  // grey boxes
    return recolor(e);
  }
  if (e->type == 13) {
    if (b >= 0x9e4 && b <= 0x9f3) {
      const char* w = INFO_NAME[b - 0x9e4];
      int l = 0;
      if (w) {
        while (w[l]) l++;
        draw(text_element(e, store_text_n(w, l), table_x + (x - 56) / 125 * table_dx, TABLE_Y(y), 19, MUTED, 0, 0));
      }
      return 0;
    }
    if (b == 0x9e3) return 0;  // box of the histogram
    if (b >= 0x736 && b <= 0x739) {
      static const char* const P[4] = {"P", "M", "S", "A"};
      write_text(e, P[b - 0x736], 56, 249, S_INFO, GOLD, 0, 1);
      return 0;
    }
    if (b == 0x1c5 || b == 0x1c6 || b == 0x2f6 || b == 0x2f8 || b == 0x2fc)
      return 0;  // dial symbols, S.S., F, exposure compensation
    if (b >= 0x590 && b <= 0x593) {
      static const char* const A[4] = {"MF", "AF-C", "AF-S", "AF-S"};
      write_text(e, A[b - 0x590], 56, 177, S_HEAD, FAINT, 0, 0);
      return 0;
    }
    if (y >= 260 && y < 290 && e->w == 50) {
      write_text(e, "ISO", 472, 264, S_HEAD, FAINT, 0, 0);
      return 0;
    }
    if (b >= 0x480 && b <= 0x488) {
      static const u8 V[9] = {100, 0, 100, 100, 0, 80, 60, 40, 20};
      battery(e, 630, middle_of(13, S_HEAD), 28, V[b - 0x480],
              b == 0x484 || b == 0x488 ? WARNING
              : b == 0x482             ? GOLD
                                       : PHOTO_BRIGHT);
      return 0;
    }
    if (b >= 0x9a1 && b <= 0x9a6) {
      char g[2] = "S";
      g[0] = "SMLSML"[b - 0x9a1];
      write_text(e, g, 318, 13, S_HEAD, FAINT, 0, 0);
      if (b < 0x9a4) write_text(e, "+ RAW", 368, 13, S_HEAD, FAINT, 0, 0);
      return 0;
    }  // image size, quality
    if (b >= 0x9ab && b <= 0x9ae) {
      static const char* const Q[4] = {"S", "F", "N", "HEIF"};
      write_text(e, Q[b - 0x9ab], 344, 13, S_HEAD, FAINT, 0, 0);
      return 0;
    }
    if (b >= 0xab0 && b <= 0xac8 && y == 39) return 0;  // movie format
    if (y >= 320 && e->w == 60) {
      const int xt = table_x + (x - 106) / 125 * table_dx;
      int l;
      const char* w = name(NAMES_INFO, b, &l);
      if (w) {
        fit_text(e, store_text_n(w, l), xt, TABLE_Y(y) + 18, S_FIELD + 2, table_dx - 8,
                 locked(rgb(e)) ? DIM : PHOTO_BRIGHT, 0, 0);
        return 0;
      }
      El* k = recolor(e);
      if (!k) return 0;
      if (k == e) k = copy(e);
      k->x += xt - 12 - (e->x + e->x2);
      k->y += TABLE_Y(y) + 15 - y;
      return k;
    }
    return recolor(e);
  }
  if (e->type == 0) {
    char z[28];
    if (!digits(e, z)) return 0;
    if (x < 400 && y == 42) return 0;  // movie time
    if (y == 42) {
      write_text(e, z, 664, 45, S_HEAD, PHOTO_BRIGHT, 1, 0);
      return 0;
    }
  }
  if (e->type == 4) return 0;  // battery in percent
  if (e->type == 1) {
    char z[28];
    int l = digits(e, z + 2);
    if (!l) return 0;
    u32 c = photo_color(e);
    char* s = z + 2;
    if (y < 230) {
      for (int i = 0; i < l; i++)
        if (s[i] == '?') s[i] = 0xb1;
      write_text(e, s, 664, 188, 40, PHOTO_BRIGHT, 1, 0);
      return 0;
    }
    if (x < 300) {
      int fraction = 1;
      for (int i = 0; i < l; i++)
        if (!((s[i] >= '0' && s[i] <= '9') || s[i] == '.')) fraction = 0;
      if (fraction) {
        s = z;
        z[0] = '1';
        z[1] = '/';
      }
      write_text(e, s, 112, 249, S_INFO, shutter_color(c), 0, 1);
      return 0;
    }
    if (x < 470) {
      s = z;
      z[0] = 'f';
      z[1] = '/';
      write_text(e, s, 320, 249, S_INFO, c, 0, 1);
      return 0;
    }
    write_text(e, s, 664, 249, S_INFO, c, 1, 1);
    return 0;
  }
  return recolor(e);
}
