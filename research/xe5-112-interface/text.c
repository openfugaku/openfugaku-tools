// Our own type (Geist) for every text of the firmware. The firmware measures a text (0x64f921c) and then has it drawn
// into a buffer (0x64f92fc); both pass through here. Texts with characters that Geist lacks (symbols, Japanese) are
// still drawn by the firmware. Integers only: coordinates in 1/256 pixel.
#include "element.h"
typedef unsigned long long u64_;
typedef signed int s32;
typedef long long s64;
#include "font.generated.h"
#define ICON_DATA icon_data
#include "icons.generated.h"
#define NG ((int)(sizeof(GL) / sizeof(GL[0])))
#define NK ((int)(sizeof(KERN) / sizeof(KERN[0])))
int measure_firmware(const u16*, u32*);
int render_firmware(const u16*, void*, void*);
u32 text_param[13];  // last parameters of 0x64f8e8c: 0 width, 1 height, 2 style, 3 thickness, 4.. colours
int text_mute;       // 1 = only measure: the element is drawn transparent
int text_glow;       // 1 = soft dark glow around the type: readable over the live picture without bars and gradients
int text_bold;       // set by menu.c for each element: 0 regular, 1 bold
#if LOG_KEYS == 2
typedef struct {
  u32 row_of;
  u16 b, h, style, thickness, w0, h0, w1;
  s16 mx, my;
  u16 is_ours;
  u32 f0, f1, f2, advance;
  u16 s[12];
} Log;
#define LOG ((Log*)0xf3f000)
#define LOGN (*(u32*)0xf3eff0)
#endif
// Type, icons and texts lie unpacked in an image of the firmware (interface.ld, unpack.c); while they are missing the
// firmware draws by itself.
int data_ready(void);  // unpack.c
static int glyph(u32 c) {
  if (c >= 0xe100 && c < 0xe200) c -= 0xe100;
  int a = 0, b = NG - 1;
  while (a <= b) {
    int m = (a + b) >> 1;
    if (GL[m].code == c) return m;
    if (GL[m].code < c) a = m + 1;
    else b = m - 1;
  }
  return -1;
}
static int kern(u32 a, u32 b) {
  if (a >= 0xe100) a -= 0xe100;
  if (b >= 0xe100) b -= 0xe100;
  if (a > 255 || b > 255) return 0;
  u32 k = a << 8 | b;
  int l = 0, r = NK - 1;
  while (l <= r) {
    int m = (l + r) >> 1;
    u32 q = KERN[m].a << 8 | KERN[m].b;
    if (q == k) return KERN[m].v;
    if (q < k) l = m + 1;
    else r = m - 1;
  }
  return 0;
}
// Metrics: the size is chosen so that the height of lower-case letters is a whole number of pixels; capitals likewise.
// The width follows the firmware's width/height ratio, which undoes the horizontal stretching of the screen
// and shrinks step by step when a text does not fit its field.
typedef struct {
  s32 sx, sy, sg;
  int baseline, gap;
} Metrics;  // gap: extra letter spacing in 1/1000 em; 1/256 pixel per unit, 16 fraction bits
static Metrics metrics(int h, int w) {
  Metrics m;
  s32 size = h * 216;  // 0.84 of the cell height, in 1/256
  int xh = (size * 530 / 1000 + 128) >> 8;
  if (xh < 4) xh = 4;
  m.sy = (s32)((xh * 256 * 65536LL) / 530);  // unit -> 1/256 pixel, 16.16
  int gh = (int)(((s64)m.sy * 710 / 65536 + 128) >> 8);
  m.sg = (s32)((gh * 256 * 65536LL) / 710);
  if (w > h) w = h;
  if (w * 100 < h * 50) w = h * 50 / 100;
  m.sx = (s32)((s64)m.sy * w / h);
  m.baseline = (h * 78 + 50) / 100;
  m.gap = h <= 26 ? 10 : h <= 32 ? 5 : 0;
  return m;
}
static Metrics metrics_now(void) { return metrics(text_param[1], text_param[0]); }
// A run of characters without a Geist outline (symbols): its length from s, at most 11
static int symbol_run(const u16* s, u16* t) {
  int n = 0;
  while (s[n] && n < 11 && glyph(s[n]) < 0) {
    t[n] = s[n];
    n++;
  }
  t[n] = 0;
  return n;
}
static int only_symbols(const u16* s) {
  for (int i = 0; s[i]; i++)
    if (glyph(s[i]) >= 0 && s[i] != ' ' && s[i] != 0xe120) return 0;
  return 1;
}
static int width(const u16* s, const Metrics* m, int bold, int with_symbols) {
  s64 b = 0;
  int extra = 0;
  for (int i = 0; s[i]; i++) {
    if (i > 200) return -1;
    int g = glyph(s[i]);
    if (g < 0) {
      u16 t[12];
      u32 mw[3] = {0, 0, 0};
      if (!with_symbols) return -1;
      int n = symbol_run(s + i, t);
      if (!measure_firmware(t, mw)) return -1;
      extra += mw[0];
      i += n - 1;
      continue;
    }
    b += GL[g].width[bold];
    if (s[i + 1]) b += kern(s[i], s[i + 1]) + m->gap;
  }
  return (int)((b * m->sx / 65536 + 255) >> 8) + extra;
}
int text_advance(const u16* s, int h, int w, int bold) {
  Metrics m = metrics(h, w);
  int b = width(s, &m, bold != 0, 0);
  return b < 0 ? -1 : b + 2;
}
// Line icons: a text of the single character 0xee00 + number of the drawing (icons.py). Each pixel gets its coverage
// from the distance to the nearest line, so ends and corners are round and all strokes equally strong.
#define IS_ICON(s) ((s)[0] >= 0xee00 && (s)[0] < 0xef00)
static const u16 ONE_A[2] = {'A', 0};
static u32 root(u32 v) {
  u32 r = 0, b = 1u << 20;
  while (b > v) b >>= 2;
  while (b) {
    if (v >= r + b) {
      v -= r + b;
      r = (r >> 1) + b;
    } else r >>= 1;
    b >>= 2;
  }
  return r;
}
typedef struct {
  u32* p;
  int fact_row, B, H, w, h;
  s32 r;
} Sheet;  // points in 1/256 of the cell height; w:h undoes the stretching of the screen
static void stroke(const Sheet* b, s32 x0, s32 y0, s32 x1, s32 y1) {
  s32 rim = b->r + 128, ex = x1 - x0, ey = y1 - y0;
  s64 l = (s64)ex * ex + (s64)ey * ey;
  s32 l0 = x0 < x1 ? x0 : x1, r0 = x0 < x1 ? x1 : x0, o0 = y0 < y1 ? y0 : y1, u0 = y0 < y1 ? y1 : y0;
  int za = (o0 - rim) >> 8, zb = (u0 + rim) >> 8, sa = (int)((s64)(l0 - rim) * b->w / b->h >> 8),
      sb = (int)((s64)(r0 + rim) * b->w / b->h >> 8);
  if (za < 0) za = 0;
  if (zb >= b->H) zb = b->H - 1;
  if (sa < 0) sa = 0;
  if (sb >= b->B) sb = b->B - 1;
  for (int z = za; z <= zb; z++)
    for (int c = sa; c <= sb; c++) {
      s32 px = (s32)((s64)(c * 256 + 128) * b->h / b->w) - x0, py = z * 256 + 128 - y0;
      s64 t = (s64)px * ex + (s64)py * ey;
      if (t < 0) t = 0;
      if (t > l) t = l;
      s32 dx = px - (l ? (s32)(ex * t / l) : 0), dy = py - (l ? (s32)(ey * t / l) : 0);
      if (dx > rim || dx < -rim || dy > rim || dy < -rim) continue;
      s32 a = rim - (s32)root((u32)(dx * dx + dy * dy));
      if (a <= 0) continue;
      if (a > 255) a = 255;
      u32* q = b->p + (b->fact_row + z) * b->B + c;
      if (*q < (u32)a) *q = a;
    }
}
static void icon(int row_of, Sheet* b) {
  const unsigned char* d = icon_data;
  while (row_of > 0) {
    if (*d++ == 255) row_of--;
  }
  s32 q = b->h * 256, x = 0, y = 0, sx = 0, sy = 0;
  int kind = 251;
  b->r = q / 30;
  if (b->r < 170) b->r = 170;  // 1.6 of 24 grid units, at least 1.3 pixels
#define PU(i) ((s32)d[i] * q / 240)
  for (;;) {
    if (*d >= 250) {
      int k = *d++;
      if (k == 255) return;
      if (k == 254) {
        b->r = b->r * 23 / 32;
        if (b->r < 140) b->r = 140;
      } else if (k == 253) stroke(b, x, y, sx, sy);
      else if (k == 250) {
        x = sx = PU(0);
        y = sy = PU(1);
        d += 2;
        kind = 251;
      } else kind = k;
      continue;
    }
    if (kind == 251) {
      s32 nx = PU(0), ny = PU(1);
      d += 2;
      stroke(b, x, y, nx, ny);
      x = nx;
      y = ny;
      continue;
    }
    s32 v[6];
    for (int i = 0; i < 6; i++) v[i] = PU(i);
    d += 6;
    s32 ax = x, ay = y;
    for (int j = 1; j <= 8; j++) {
      int u = 8 - j, A = u * u * u, B = 3 * u * u * j, C = 3 * u * j * j, D = j * j * j;
      s32 nx = (ax * A + v[0] * B + v[2] * C + v[4] * D) >> 9, ny = (ay * A + v[1] * B + v[3] * C + v[5] * D) >> 9;
      stroke(b, x, y, nx, ny);
      x = nx;
      y = ny;
    }
  }
}
#define GLOW (text_glow ? 2 : 0)
int text_measure(const u16* s, u32* off) {
  if (!data_ready()) return 0;
  if (s && off && IS_ICON(s)) {
    if (!measure_firmware(ONE_A, off)) return 0;
    off[0] = text_param[0] + 1 + 2 * GLOW;
    off[2] = off[0] * off[1];
    return 1;
  }
  if (!s || !s[0] || !off || only_symbols(s)) return 0;
  Metrics m = metrics_now();
  int b = width(s, &m, text_bold != 0, 1);
  if (b <= 0) return 0;
  if (!measure_firmware(s, off)) return 0;
  int d = text_glow ? 2 : text_param[2] ? text_param[3] : 0;
  off[0] = b + 2 * d + 2;
  off[2] = off[0] * off[1];
  return 1;
}
// Area accumulator: a band of ZH rows; each edge adds its exact area
#define ZW 128
#define ZH 16
// scratch space at the end of the firmware's text buffer (0x8708000, 0x4b000 bytes): saves 8 KB of our little room
#define CELLS 0x2300
static s32 (*const cell)[ZW + 2] = (s32 (*)[ZW + 2])(0x8708000UL + 0x4b000 - 0x2080);
static int band;
// points of the current character, unpacked from the bit stream (font.py): x, y, flag
static s16 (*const points)[3] = (s16 (*)[3])(0x8708000UL + 0x4b000 - CELLS);
static int point_count;
_Static_assert(MAX_POINTS * 6 <= CELLS - 0x2080, "Punkte");
static u32 bits(u32* q, int n) {
  u32 v = 0;
  for (; n--; ++*q) v = v << 1 | (PB[*q >> 3] >> (7 - (*q & 7)) & 1);
  return v;
}
static s32 delta(u32* q) {
  if (!bits(q, 1)) return 0;
  int n = bits(q, 1) ? 11 : SHORT;
  return (s32)(bits(q, n) << (32 - n)) >> (32 - n);
}
static void load_glyph(int g, int bold) {
  const Glyph* G = &GL[g];
  u32 q = (u32)G->stream * 8;
  s32 x = 0, y = 0;
  point_count = G->count;
  for (int i = 0; i < point_count; i++) {
    int k = bits(&q, 2), j = G->start + i;
    x += delta(&q);
    y += delta(&q);
    int d = bold && j < DKN;
    points[i][0] = x + (d ? DK[j][0] : 0);
    points[i][1] = y + (d ? DK[j][1] : 0);
    points[i][2] = k;
  }
}
static void edge(s32 x0, s32 y0, s32 x1, s32 y1) {
  if (y0 == y1) return;
  int v = 1;
  if (y0 > y1) {
    s32 t = y0;
    y0 = y1;
    y1 = t;
    t = x0;
    x0 = x1;
    x1 = t;
    v = -1;
  }
  s32 at_top = band * 256, at_bottom = at_top + ZH * 256;
  if (y1 <= at_top || y0 >= at_bottom) return;
  s64 dx = x1 - x0, dy = y1 - y0;
  s32 ya = y0 < at_top ? at_top : y0, ye = y1 > at_bottom ? at_bottom : y1;
  s32 xa = x0 + (s32)(dx * (ya - y0) / dy);
  while (ya < ye) {
    int r = ya >> 8;
    s32 yb = (r + 1) * 256;
    if (yb > ye) yb = ye;
    s32 xb = (yb == y1) ? x1 : x0 + (s32)(dx * (yb - y0) / dy);
    s32 l = xa < xb ? xa : xb, q = xa < xb ? xb : xa;
    s32 h = yb - ya;
    if (l < 0) l = 0;
    if (q < 0) q = 0;
    if (l > ZW * 256 - 1) l = ZW * 256 - 1;
    if (q > ZW * 256 - 1) q = ZW * 256 - 1;
    s32* z = cell[r - band];
    int cl = l >> 8, cq = q >> 8;
    if (cl == cq) {
      s32 f = (l & 255) + (q & 255);
      z[cl] += v * h * (512 - f);
      z[cl + 1] += v * h * f;
    } else {
      s32 w = q - l, path = 0, hh = 0;
      for (int c = cl; c <= cq; c++) {
        s32 a = c == cl ? (l & 255) : 0, b = c == cq ? (q & 255) : 256;
        path += b - a;
        s32 hn = (s32)((s64)h * path / w);
        s32 t = hn - hh;
        hh = hn;
        z[c] += v * t * (512 - a - b);
        z[c + 1] += v * t * (a + b);
      }
    }
    ya = yb;
    xa = xb;
  }
}
static void arc(s32 x, s32 y, s32 px, s32 py, s32 ex, s32 ey) {
  s32 ax = x - 2 * px + ex, ay = y - 2 * py + ey, d = (ax < 0 ? -ax : ax) + (ay < 0 ? -ay : ay);
  int n = 1;
  while (d > 40 && n < 16) {
    d >>= 2;
    n <<= 1;
  }
  s32 vx = x, vy = y;
  for (int j = 1; j <= n; j++) {
    s32 nx = ex, ny = ey;
    if (j < n) {
      int u = n - j;
      nx = (s32)(((s64)u * u * x + 2 * (s64)u * j * px + (s64)j * j * ex) / (n * n));
      ny = (s32)(((s64)u * u * y + 2 * (s64)u * j * py + (s64)j * j * ey) / (n * n));
    }
    edge(vx, vy, nx, ny);
    vx = nx;
    vy = ny;
  }
}
static void outline(int g, const Metrics* m, s32 ox, s32 oy) {
  const Glyph* G = &GL[g];
  u32 c = G->code;
  s32 sy = (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '%' || c == '&' ? m->sg : m->sy;
  s32 x = 0, y = 0, qx = 0, qy = 0;
  int open_window = 0;
  for (int i = 0; i < point_count; i++) {
    int k = points[i][2];
    s32 ux = points[i][0], uy = points[i][1];
    s32 px = ox + (s32)(((s64)ux * m->sx) >> 16), py = oy - (s32)(((s64)uy * sy) >> 16);
    if (k == 0) {
      x = px;
      y = py;
      open_window = 0;
      continue;
    }
    if (k == 2) {
      if (open_window) {
        s32 hx = (qx + px) / 2, hy = (qy + py) / 2;
        arc(x, y, qx, qy, hx, hy);
        x = hx;
        y = hy;
      }
      qx = px;
      qy = py;
      open_window = 1;
      continue;
    }
    if (open_window) arc(x, y, qx, qy, px, py);
    else edge(x, y, px, py);
    x = px;
    y = py;
    open_window = 0;
  }
}
// The left edge of every letter falls on a whole pixel, so all stems are equally strong
static s32 rasterize(const Metrics* m, s32 pen) {
  if (!point_count) return 0;
  s32 l = 9999;
  for (int i = 0; i < point_count; i++)
    if (points[i][0] < l) l = points[i][0];
  s32 q = pen + (s32)(((s64)l * m->sx) >> 16);
  return ((q + 128) & ~255) - q;
}
static u32 mix(u32 a, u32 b, u32 t) { return (a * (255 - t) + b * t + 127) / 255; }
static u32 mix_color(u32 p, u32 q, u32 t) {
  return mix(p >> 24, q >> 24, t) << 24 | mix(p >> 16 & 255, q >> 16 & 255, t) << 16 |
         mix(p >> 8 & 255, q >> 8 & 255, t) << 8 | mix(p & 255, q & 255, t);
}
static u32 swap(u32 v) {
  return v >> 24 | (v >> 8 & 0xff00) | (v << 8 & 0xff0000) | v << 24;
}  // parameter ABGR -> pixel RGBA
typedef struct {
  u32 capacity, _;
  u32* target;
  u32 mx, my;
} Target;
int text_render(const u16* s, Target* z, void* x2) {
  if (!data_ready()) return 0;
  if (text_mute) return 1;
  if (!s || !s[0] || !z || !z->target) return 0;
  int drawing = IS_ICON(s);
  if (!drawing && only_symbols(s)) return 0;
  Metrics m = metrics_now();
  int bold = text_bold != 0, b = drawing ? 0 : width(s, &m, bold, 1);
  if (b <= 0 && !drawing) return 0;
  int style = text_param[2] != 0, soft = text_glow, d = soft ? 2 : style ? text_param[3] : 0, W = b + 2 * d + 2;
  u32 mw[3];
  if (!measure_firmware(drawing ? ONE_A : s, mw)) return 0;
  if (drawing) {
    style = 0;
    d = soft ? 2 : 0;
    W = text_param[0] + 1 + 2 * d;
  }
  int H = mw[1], B = W, Hg = H + z->my;  // line length = measured width
  if ((u32)B * (u32)Hg * 4 > z->capacity ||
      ((u64)z->target >= 0x8708000UL && (u64)z->target + (u32)B * (u32)Hg * 4 > 0x8708000UL + 0x4b000 - CELLS &&
       (u64)z->target < 0x8708000UL + 0x4b000))
    return 0;
  // The firmware draws symbols one by one into the second half of its text buffer (0x4b000 bytes from 0x8708000)
  struct {
    int i, n, x, w;
  } sy[6];
  int ns = 0;
  u32* scratch = (u32*)(0x8708000UL + 0x25800);
  if (!drawing) {
    s32 x = (1 + d) * 256;
    for (int i = 0; s[i]; i++) {
      int g = glyph(s[i]);
      if (g < 0) {
        u16 t[12];
        u32 q[3] = {0, 0, 0};
        int n = symbol_run(s + i, t);
        if (ns == 6 || !measure_firmware(t, q)) return 0;
        sy[ns].i = i;
        sy[ns].n = n;
        sy[ns].x = x >> 8;
        sy[ns].w = q[0];
        ns++;
        x += q[0] * 256;
        i += n - 1;
        continue;
      }
      x += (s32)(((s64)GL[g].width[bold] * m.sx) >> 16);
      if (s[i + 1]) x += (s32)(((s64)(kern(s[i], s[i + 1]) + m.gap) * m.sx) >> 16);
    }
  }
  if (ns && ((u64)z->target != 0x8708000UL || (u32)B * (u32)Hg * 4 > 0x25800)) return 0;
  u32* p = z->target;
  u32 f = swap(style ? text_param[6] : text_param[4]), k = swap(text_param[4]);
  int o = z->my;
  // pass 1: coverage of the letters into the lowest byte
  u32 baseline = p[0];
  for (int i = 0; i < B * Hg; i++) p[i] = 0;
  s32 pen = (1 + d) * 256;
  int js = 0;
  if (drawing) {
    Sheet bl = {p + d, o, B, H, (int)text_param[0], (int)text_param[1], 0};
    icon(s[0] & 255, &bl);
  } else
    for (int i = 0; s[i]; i++) {
      int g = glyph(s[i]);
      if (g < 0) {
        pen += sy[js].w * 256;
        i += sy[js].n - 1;
        js++;
        continue;
      }
      load_glyph(g, bold);
      s32 place = pen + rasterize(&m, pen), ox = place & 255;
      int ix = place >> 8;
      for (band = 0; band < H; band += ZH) {
        for (int a = 0; a < ZH; a++)
          for (int c = 0; c < ZW + 2; c++) cell[a][c] = 0;
        outline(g, &m, ox + 8 * 256, (m.baseline) * 256);
        for (int a = 0; a < ZH && band + a < H; a++) {
          s32 sum = 0;
          u32* q = p + (o + band + a) * B;
          for (int c = 0; c < ZW; c++) {
            sum += cell[a][c];
            int xx = ix + c - 8;
            if (xx < 0 || xx >= W) continue;
            s32 t = sum < 0 ? -sum : sum;
            t = t >= 131072 ? 255 : (t * 255 + 65536) >> 17;
            if (t) {
              u32 n = q[xx] + t;
              q[xx] = n > 255 ? 255 : n;
            }
          }
        }
      }
      pen += (s32)(((s64)GL[g].width[bold] * m.sx) >> 16);
      if (s[i + 1]) pen += (s32)(((s64)(kern(s[i], s[i + 1]) + m.gap) * m.sx) >> 16);
    }
  // pass 2: rim around the letters (only with style 1, for example over the live picture)
  // soft glow: two moving averages over five pixels (horizontal to bit 8, vertical to bit 16)
  if (soft) {
    for (int y = 0; y < Hg; y++) {
      u32* q = p + y * B;
      u32 g = (q[0] & 255) + (W > 1 ? q[1] & 255 : 0);
      for (int x = 0; x < W; x++) {
        if (x + 2 < W) g += q[x + 2] & 255;
        if (x > 2) g -= q[x - 3] & 255;
        q[x] |= (g / 5) << 8;
      }
    }
    for (int x = 0; x < W; x++) {
      u32* q = p + x;
      u32 g = (q[0] >> 8 & 255) + (Hg > 1 ? q[B] >> 8 & 255 : 0);
      for (int y = 0; y < Hg; y++) {
        if (y + 2 < Hg) g += q[(y + 2) * B] >> 8 & 255;
        if (y > 2) g -= q[(y - 3) * B] >> 8 & 255;
        u32 v = g / 4;
        q[y * B] |= (v > 150 ? 150 : v) << 16;
      }
    }
  } else if (d) {
    int r = d > 3 ? 3 : d;
    for (int y = 0; y < Hg; y++)
      for (int x = 0; x < W; x++) {
        u32 g = 0;
        for (int a = -r; a <= r; a++)
          for (int c = -r; c <= r; c++) {
            if (a * a + c * c > r * r + 1) continue;
            int yy = y + a, xx = x + c;
            if (yy < 0 || yy >= Hg || xx < 0 || xx >= W) continue;
            u32 v = p[yy * B + xx] & 255;
            if (v > g) g = v;
          }
        p[y * B + x] |= g << 8;
      }
  }
  // pass 3: colour
  for (int i = 0; i < B * Hg; i++) {
    u32 c = p[i] & 255, r = p[i] >> (soft ? 16 : 8) & 255, v = (f & ~255u) | mix(0, f & 255, c);
    if (soft) {
      u32 a = c + r * (255 - c) / 255;
      v = a ? (mix_color(0, f, c * 255 / a) & ~255u) | mix(0, f & 255, a) : 0;
    } else if (style) {
      u32 rr = r > c ? r : c;
      v = (mix_color(k, f, c) & ~255u) | mix(0, k & 255, rr);
    }
    if (baseline & 255) v = mix_color(baseline, (v & ~255u) | 255, v & 255);
    p[i] = v;
  }
  for (int j = 0; j < ns; j++) {
    u16 t[12];
    symbol_run(s + sy[j].i, t);
    int w = sy[j].w;
    if (w <= 0 || (u32)(w + 1) * (H + 1) * 4 > 0x25800) continue;
    for (int i = 0; i < (w + 1) * (H + 1); i++) scratch[i] = f & ~255u;
    Target h = {0x25800, 0, scratch, 0, 0};
    if (!render_firmware(t, &h, x2)) continue;
    for (int y = 0; y < H; y++)
      for (int x = 0; x < w && sy[j].x + x < B; x++) p[(o + y) * B + sy[j].x + x] = scratch[y * w + x];
  }
  return 1;
}
#if LOG_KEYS == 2
int text_render_log(const u16* s, Target* z, void* x2) {
  Log* l = &LOG[LOGN % 124];
  l->row_of = ++LOGN;
  l->b = text_param[0];
  l->h = text_param[1];
  l->style = text_param[2];
  l->thickness = text_param[3];
  l->f0 = text_param[4];
  l->f1 = text_param[5];
  l->f2 = text_param[6];
  u32 mw[3] = {0, 0, 0};
  measure_firmware(s, mw);
  l->w0 = mw[0];
  l->h0 = mw[1];
  Metrics m = metrics_now();
  l->w1 = width(s, &m, 0, 1);
  l->mx = z ? z->mx : 0;
  l->my = z ? z->my : 0;
  l->advance = z && z->target ? z->target[0] : 0;
  int i = 0;
  for (; i < 12 && s[i]; i++) l->s[i] = s[i];
  for (; i < 12; i++) l->s[i] = 0;
  int r = text_render(s, z, x2);
  l->is_ours = r;
  return r;
}
#endif
