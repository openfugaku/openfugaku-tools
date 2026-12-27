// Playback: at the top frame number, rating and date; at the bottom on dark glass shutter speed, aperture, ISO,
// compensation and film simulation, in the same places as in the photo display. The info view shows everything else;
// warnings (coloured) stay.
#pragma once
#include "toolkit.h"
#include "photo.h"
static int view_x, view_k;
static u32 view_at;  // next free position at the bottom and at the top; last row at the bottom
static const s16* view_size(void) {
  screen720 = 1;
  return P = PLACES[FINDER];
}
// "2025. 8.20" -> 20.8.2025 (German) or 2025.8.20; other formats only lose their spaces
static void date(char* z) {
  char t[28];
  int l = 0, p[2], n = 0;
  for (int i = 0; z[i]; i++)
    if (z[i] != ' ') {
      if ((z[i] == '.' || z[i] == '/') && n < 2) p[n++] = l;
      t[l++] = z[i];
    }
  t[l] = 0;
  int k = 0;
  if (german() && n == 2 && p[0] == 4) {
    for (int i = p[1] + 1; i < l; i++) z[k++] = t[i];
    z[k++] = '.';
    for (int i = p[0] + 1; i < p[1]; i++) z[k++] = t[i];
    z[k++] = '.';
    for (int i = 0; i < 4; i++) z[k++] = t[i];
  } else
    for (; k < l; k++) z[k] = t[k];
  z[k] = 0;
}
static void view_bar(El* e) {
  if (!view_at || n - view_at > 90) draw(box(e, 0, BAR, OUR_W, 480 - BAR, 0, 62));
  view_at = n;
}
static void compensation(u32 b, char* z) {
  int w = (int)b - 0x330, a = w < 0 ? -w : w, k = 0;
  z[k++] = w < 0 ? '-' : '+';
  if (a >= 30) z[k++] = '1';
  z[k++] = '0' + a / 3 % 10;
  if (a % 3) {
    z[k++] = '.';
    z[k++] = a % 3 == 1 ? '3' : '7';
  }
  z[k] = 0;
}  // "+0.3"
static int is_colored(u32 c) {
  int r = c >> 16, g = c >> 8 & 255, b = c & 255, hi = r > g ? r : g, lo = r < g ? r : g;
  if (b > hi) hi = b;
  if (b < lo) lo = b;
  return hi - lo > 60;
}  // coloured symbols are warnings
static El* playback(El* e, int x, int y) {
  u32 b = e->image & 0xffffff, c = rgb(e);
  char z[28];
  view_size();
  const int right_edge = OUR_W - P[P_MARGIN], bright = is_white(c);
  photo_at = image_at = 0;
  if (e->type == 0 && y < 20) {
    if (!digits(e, z)) return 0;
    if (x < 120) {
      date(z);
      write_text(e, z, right_edge, HEAD, PHOTO_BRIGHT, 1, 0);
      return 0;
    }
    if (x < 420) {
      view_k = P[P_MARGIN] + write_text(e, z, P[P_MARGIN], HEAD, PHOTO_BRIGHT, 0, 0) + 22;
      return 0;
    }  // 2/2
    return 0;
  }  // 100-0002
  if (e->type == 0 && y >= 440) {
    if (!digits(e, z + 2)) return 0;
    view_bar(e);
    text_glow = 0;
    if (x < 140) {
      view_x = P[P_MARGIN] + write_text(e, z + 2, P[P_MARGIN], Y_PHOTO, S_PHOTO, GOLD, 0, 1) + 34;
      return 0;
    }
    if (x < 290) {
      z[0] = 'f';
      z[1] = '/';
      view_x += write_text(e, z, view_x, Y_PHOTO, S_PHOTO, PHOTO_BRIGHT, 0, 1) + 34;
      return 0;
    }
    {
      char t[28] = "ISO ";
      int k = 0;
      do t[4 + k] = z[2 + k];
      while (z[2 + k++] && k < 18);
      view_x += write_text(e, t, view_x, Y_PHOTO, S_PHOTO, PHOTO_BRIGHT, 0, 1) + 34;
      return 0;
    }
  }
  if (e->type == 13 && b) {
    if (b >= 0x2fe && b <= 0x363) {
      if (b == 0x330) return 0;
      view_bar(e);
      text_glow = 0;  // exposure compensation in thirds
      compensation(b, z);
      write_text(e, z, view_x, Y_PHOTO + (S_PHOTO - P[P_SK]) * 78 / 100, P[P_SK], GOLD, 0, 0);
      return 0;
    }
    if (b >= 0x597 && b <= 0x5aa) {
      view_bar(e);
      text_glow = 0;
      u32 id = film_name(b - 0x597);
      if (id) draw(text_element(e, id, right_edge, Y_PHOTO + (S_PHOTO - P[P_SK]) * 78 / 100, P[P_SK], FAINT, 1, 0));
      return 0;
    }
    if (b == 0x982 || b == 0x981) {
      if (view_k < P[P_MARGIN]) return 0;
      int g = b == 0x981 ? 26 : 20;
      El* k = image(e, 0xff000000 | b, view_k, P[P_YK] + (b == 0x981 ? 2 : -4), g, b == 0x981 ? 26 : 36,
                    b == 0x982 ? GOLD : PHOTO_BRIGHT);
      view_k += g + 4;
      return k;
    }                                                                    // rating stars, protection
    if (b >= 0x481 && b <= 0x488 && b != 0x484 && b != 0x488) return 0;  // battery: only when it is low
    if (bright && (y < 160 || y >= 440))
      return 0;  // symbols for transfer, card, file type, DR, white balance, prefixes of the values
  }
  if (e->type == 19 && y >= 390) return 0;  // image size in pixels
  return recolor(e);
}
// Histograms of the second view: four fields on dark glass in muted colours
static El* playback_histogram(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  view_size();
  if (e->type == 14 && b == 0x2f5) {
    El* k = copy(e);
    k->type = 13;
    k->image = 0xff000000;
    k->x += OUR_W - P[P_MARGIN] - x - e->w;
    color(k, 0);
    k->op = 58;
    return k;
  }
  if (e->type == 17) {
    static const u32 F[5] = {0xe9e4da, 0xe9e4da, 0xc4675a, 0x86a86f, 0x6d8fc4};
    El* k = copy(e);
    k->x += OUR_W - P[P_MARGIN] - x - e->w;
    color(k, F[b < 5 ? b : 0]);
    return k;
  }
  if (e->type == 13 && !b) return 0;
  if (e->type == 13 && b == 0x2e8) return 0;  // belongs to the text "Next"
  if (e->type == 15) {
    u32 id = read_text(e);
    int xr = OUR_W - P[P_MARGIN];
    if (id) {
      int w = text_width(slot_text(id), 24, 0);
      draw(text_element(e, id, xr, FINDER ? 396 : 381, 24, PHOTO_BRIGHT, 1, 0));
      draw(image(e, 0xff0002e8, xr - w - 32, FINDER ? 398 : 383, 24, 24, PHOTO_BRIGHT));
    }
    return 0;
  }
  return recolor(e);
}
// Info pages of playback: the small picture stays at the upper left, the facts beside it, the values large below. Page
// 1 with the table of the info display, page 2 with the facts about the lens. Empty rows are left out.
static int info_x, info_l;  // left edge of the facts beside the picture, and of the picture
#define VALUES_Y 230
static El* fallback;
static int fact_y;  // focal lengths of the lens if its name is missing; next row
static void fact(El* e, int fact_row, const char* t) {
  static const char* const N[2][7] = {
      {"Lens", "", "Focal length", "Color space", "Lens optimizer", "Monochrome", "WB shift"},
      {"Objektiv", "", "Brennweite", "Farbraum", "Objektivkorrektur", "Monochrom", "WB-Versatz"}};
  int y = fact_y;
  fact_y += 40;
  write_text(e, N[german()][fact_row], info_x, y + 2, 24, MUTED, 0, 0);
  if (t[0] == 'O' && german()) t = t[1] == 'N' ? "An" : "Aus";
  fit_text(e, store_text(t), OUR_W - P[P_MARGIN], y, 26, 220, PHOTO_BRIGHT, 1, 0);
}
static El* playback_info(El* e, int x, int y, int second) {
  u32 b = e->image & 0xffffff;
  char z[32];
  view_size();
  text_glow = 0;
  const int r = OUR_W - P[P_MARGIN], xe = x;
  if (FINDER) {
    x += 40;
    info_x = 280;
    info_l = 40;
    table_dx = 116;
  } else {
    info_x = 320;
    info_l = 48;
    table_dx = 125;
  }
  photo_at = image_at = 0;
  if (e->type == 13 && !b) return 0;
  if (!second && y >= 318 && y < 442 && e->type == 13) {
    table_y = 302;
    table_x = info_l;
    return info_display(e, x, y);
  }
  if (e->type == 17) {
    El* k = copy(e);
    k->x += r - xe - e->w;
    return k;
  }
  if (e->type == 13) {
    if (b >= 0x736 && b <= 0x739) {
      static const char* const W[4] = {"P", "M", "S", "A"};
      write_text(e, W[b - 0x736], r, 184, 24, FAINT, 1, 0);
      return 0;
    }  // program
    if (b >= 0x2fe && b <= 0x363 && b != 0x330) {
      compensation(b, z);
      write_text(e, z, view_x, VALUES_Y + 9, 30, GOLD, 0, 0);
      return 0;
    }
    if (b > 0xa5a && b <= 0xa5f)
      for (int i = 0; i < (int)(b - 0xa5a); i++)
        draw(image(e, 0xff000982, info_l + i * 26, 180, 20, 36, GOLD));  // stars
    if ((b >= 0x481 && b <= 0x488 && b != 0x484 && b != 0x488) || b == 0x2e8 || !is_colored(rgb(e))) return 0;
    return recolor(e);
  }
  if (e->type == 15) {
    u32 id = read_text(e);
    if (id) {
      int w = text_width(slot_text(id), 22, 0);
      draw(text_element(e, id, r, 452, 22, MUTED, 1, 0));
      draw(image(e, 0xff0002e8, r - w - 28, 454, 20, 20, MUTED));
    }
    return 0;
  }  // next, back
  if (!digits(e, z + 2)) {
    if (second && y == 90 && fallback && digits(fallback, z)) fact(e, 0, z);
    return 0;
  }
  if (e->type == 2 || e->type == 3) {  // shutter speed, aperture, ISO: in the same place on both pages
    if (x < 200) {
      view_x = info_l + write_text(e, z + 2, info_l, VALUES_Y, 42, GOLD, 0, 1) + 30;
      return 0;
    }
    if (x < 350) {
      z[0] = 'f';
      z[1] = '/';
      view_x += write_text(e, z, view_x, VALUES_Y, 42, PHOTO_BRIGHT, 0, 1) + 30;
      return 0;
    }
    char t[28] = "ISO ";
    int k = 0;
    do t[4 + k] = z[2 + k];
    while (z[2 + k++] && k < 18);
    view_x += write_text(e, t, view_x, VALUES_Y, 42, PHOTO_BRIGHT, 0, 1) + 30;
    return 0;
  }
  if (y == 448) {
    fact_y = 12;
    for (int i = 0; i < 2; i++) draw(image(e, IMAGE_DOT, OUR_W / 2 - 13 + i * 18, 460, 8, 8, i == second ? GOLD : DIM));
    return 0;
  }  // page 1/2
  if (!second) {
    char* s = z + 2;
    if (y == 175) write_text(e, s, info_x, 46, 24, FAINT, 0, 0);
    else if (x == 360) write_text(e, s, r, 46, 24, FAINT, 1, 0);
    else if (x == 470) write_text(e, s, info_l, 184, 24, FAINT, 0, 0);
    else if (x == 50) {
      int i = 0;
      while (s[i] && s[i] != ':') i++;
      while (i && s[i - 1] != ' ') i--;
      int u = i;
      while (u && s[u - 1] == ' ') u--;
      char t[32];
      int k = 0;
      for (; k < u; k++) t[k] = s[k];
      t[k] = 0;
      date(t);
      for (k = 0; t[k];) k++;
      t[k++] = ' ';
      t[k++] = ' ';
      for (; s[i] && k < 30;) t[k++] = s[i++];
      t[k] = 0;
      write_text(e, t, info_x, 12, 26, PHOTO_BRIGHT, 0, 0);
    }
    return 0;
  }
  int q = (y - 56) / 34;
  if (x == 300 || z[2] == '-') return 0;
  if (q == 0) {
    fallback = e;
    return 0;
  }
  if (q == 1) q = 0;
  if (q == 5) {
    int on = 0;
    for (char* c = z + 2; *c; c++)
      if (*c > '0' && *c <= '9') on = 1;
    if (!on) return 0;
  }
  if (q == 6) {
    static char v[24];
    if (x < 560) {
      int k = 0;
      while ((v[k] = z[2 + k]) && k < 8) k++;
      return 0;
    }
    int k = 0;
    while (v[k]) k++;
    v[k++] = ' ';
    v[k++] = ' ';
    for (int i = 2; z[i] && k < 22;) v[k++] = z[i++];
    v[k] = 0;
    for (k = 0; v[k]; k++)
      if (v[k] == ':') v[k] = ' ';
    fact(e, 6, v);
    return 0;
  }
  if (q < 7) fact(e, q, z + 2);
  return 0;
}
// Messages of playback ("No image", "Protected" ...): calm in the centre on dark glass, without white band and warning
// sign
static El* playback_message(El* e, int x, int y) {
  if (e->type == 15 && x == 160) {
    int l = wrap(e, 0, 0, 580, 32, 0, PHOTO_BRIGHT, 2);
    if (!l) return e;
    int h = l * 38 + 36, y0 = 240 - h / 2;
    screen720 = 1;
    draw(box(e, 360 - wrapped_width / 2 - 34, y0, wrapped_width + 68, h, 0, 66));
    wrap(e, 360, y0 + 17, 580, 32, 38, PHOTO_BRIGHT, 2);
    return 0;
  }
  if (e->type == 13 &&
      ((!(e->image & 0xffffff) && (e->w == 720 || (x == 110 && e->w == 50))) || (e->image & 0xffffff) == 0xf5))
    return 0;
  return recolor(e);
}
// Head of the thumbnails and counter while deleting: small, number on the left, date on the right
static El* playback_head(El* e, int x, int y) {
  char z[28];
  if (e->type != 0) return recolor(e);
  if (!digits(e, z)) return 0;
  view_size();
  const int l = P[P_MARGIN], r = OUR_W - l;
  if (y > 20) {
    text_glow = 0;
    write_text(e, z, r, HEAD, PHOTO_BRIGHT, 1, 0);
  } else if (x < 120) {
    date(z);
    write_text(e, z, r, 1, 22, FAINT, 1, 0);
  } else if (x < 420) write_text(e, z, l, 1, 22, PHOTO_BRIGHT, 0, 0);
  return 0;
}
// Footer of the questions over a picture (OK, cancel): at the left on the same dark glass as the values
static El* playback_footer(El* e, int x, int y) {
  u32 b = e->image & 0xffffff;
  view_size();
  text_glow = 0;
  int xs = P[P_MARGIN] + (x - 142) / 180 * 230;
  if (y != 448 || !e->op) return 0;
  if (e->type == 13 && !b) return x == 142 ? box(e, 0, BAR, OUR_W, 480 - BAR, 0, 62) : 0;
  if (e->type == 13) return image(e, 0xff000000 | b, xs, 441, 30, 30, FAINT);
  if (e->type == 15) {
    u32 id = read_text(e);
    if (id) fit_text(e, id, xs + 40, 440, S_HEAD, 180, PHOTO_BRIGHT, 0, 0);
    return 0;
  }
  return recolor(e);
}
