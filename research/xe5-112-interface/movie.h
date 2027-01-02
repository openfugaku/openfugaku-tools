// Movie mode, in the photo display: at the top right the format and the time that is left, while recording the time of
// the take beside a red dot. Codec, container and media are choices of the menu and stay out of the picture.
#pragma once
#define MOVIE_MODE (*(volatile u32*)0x29e5bc0 == 0x2d)  // the drive mode
#define RECORDING 0xe5533d
static u32 take_at;  // when the time of a take was last drawn
#define TAKE_RUNS (take_at && frames - take_at < 160)
static int movie_time(char* z, const char* t, int whole) {  // " 1h14m02s" -> "1h 14m" or "1:14:02"
  int n[3] = {0, 0, 0}, i = 0, k = 0;
  for (; *t && i < 3; t++) {
    if (*t >= '0' && *t <= '9') n[i] = n[i] * 10 + *t - '0';
    else if (*t == 'h' || *t == 'm' || *t == 's') i++;
  }
  if (i < 3) return 0;
  for (int p = n[0] ? 0 : 1; p < (whole ? 3 : n[0] ? 2 : 3); p++) {
    if (k && !whole) z[k++] = ' ';
    if (n[p] >= 100) z[k++] = '0' + n[p] / 100;
    if (n[p] >= 10 || k || whole) z[k++] = '0' + n[p] / 10 % 10;
    z[k++] = '0' + n[p] % 10;
    if (!whole) z[k++] = "hms"[p];
    else if (p < 2) z[k++] = ':';
  }
  z[k] = 0;
  return k;
}
// 0 = drawn or left out, 1 = not of the movie display
static int movie_display(El* e, u32 a, u32 b, int t, int x, int y) {
  static const char* const SIZES[15] = {"4.6K",   "4.8K", "DCI 8K", "8K",  "6.2K",  "5.4K",   "5.8K", "DCI 4K",
                                        "DCI HQ", "4K",   "4K HQ",  "FHD", "4K LP", "FHD LP", "HD"};
  static const char* const RATES[17] = {"2x",  "4x",     "",    "8x",  "10x",    "240", "200", "120",   "100",
                                        "60p", "59.94p", "50p", "30p", "29.97p", "25p", "24p", "23.98p"};
  static u32 size, rate;
  const int finder = FINDER;
  if (e->type == 13) {
    if (b >= 0x24c && b <= 0x25a) {
      size = b;
      rate = 0;
      return 0;
    }
    if (b >= 0x25b && b <= 0x26b) {
      if (!rate || rate >= 0x260) rate = b;  // the factor of slow motion says more than its rate
      return 0;
    }
    if ((b >= 0x5b1 && b <= 0x5b4) || (b >= 0x5f0 && b <= 0x5f8) || (b >= 0x53a && b <= 0x53c) || b == 0x78f ||
        b == 0x790 || b == 0x73a || b == 0x785 || (b >= 0x6a0 && b <= 0x6a3) || (b >= 0x6da && b <= 0x6dc))
      return 0;
    if (!b && (rgb(e) == 0xff0000 || rgb(e) == 0xcc0000) && (e->w <= 16 || e->h <= 16)) {
      const int w = P[P_W], h = P[P_H];  // frame while recording: a fine line
      El* k = e->w < e->h ? box(e, x > w / 2 ? w - 4 : 0, 0, 4, h, RECORDING, 80)
                          : box(e, 0, y > h / 2 ? h - 4 : 0, w, 4, RECORDING, 80);
      draw(k);
      return 0;
    }
    if (a >= 0x690d000 && a < 0x6912000) {  // sound level
      u32 c = rgb(e);
      if (c != 0xe8a800 && (c & 0xffff) != 0xffff && (c & 0xffff) != 0xcccc) return 1;
      if (c >> 16 == 0xff || c >> 16 == 0xcc) return 1;
      El* k = copy(e);
      color(k, c == 0xe8a800 ? GOLD : PHOTO_BRIGHT);
      draw(k);
      return 0;
    }
  }
  if (e->type == 19 && a >= 0x690d000 && a < 0x6912000) return 0;             // L, R
  if (e->type == 14 && (b == 0x6b5 || (b >= 0x6c3 && b <= 0x6c7))) return 0;  // red dot, touch area
  if (t == 0 && a >= (finder ? 0x6912000 : 0x6914000) && a < 0x6917000) {
    char s[24], z[48];
    int k = 0, take = y >= (UPRIGHT ? 40 : 20), i = 0;
    if (!digits(e, s)) return 0;
    if (!take && TAKE_RUNS) return 0;
    if (!take)
      while (i < 2) {
        const char* w = i++ ? rate ? RATES[rate - 0x25b] : "" : size ? SIZES[size - 0x24c] : "";
        while (*w) z[k++] = *w++;
        z[k++] = ' ';
      }
    if (!take) z[k++] = ' ';
    if (!movie_time(z + k, s, take)) return 0;
    int w =
        write_text(e, z, P[P_QUALITY], P[P_YQUALITY], P[P_SK], take ? RECORDING : PHOTO_TOP, P[P_QUALITY_ANCHOR], 0);
    if (take) {
      int d = 14 * P[P_SK] / 28;
      take_at = frames;
      draw(image(e, IMAGE_DOT, P[P_QUALITY_ANCHOR] ? P[P_QUALITY] - w - d - 10 : P[P_QUALITY] + w + 10,
                 P[P_YQUALITY] + (P[P_SK] * 78 / 100 - d) / 2 + 1, d, d, RECORDING));
    }
    return 0;
  }
  return 1;
}
